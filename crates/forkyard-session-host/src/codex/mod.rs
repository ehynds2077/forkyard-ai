//! A persistent Codex app-server connection. The UI never writes to a TUI or
//! waits for a provider response on its render thread.
mod endpoint;

use std::{
    collections::{HashMap, HashSet},
    io::{BufRead, BufReader, Read, Write},
    process::{Child, ChildStdin, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use forkyard_agents::{AgentEvent, AgentEventKind, LaunchPlan, MessageRole, Transport};
use forkyard_core::SessionId;
use serde_json::{Value, json};

use crate::EventLog;
use endpoint::{LocalEndpoint, LocalSocket};
use forkyard_protocol::{
    Wake,
    agent::{ChatPhase, ChatRequest, ChatState, RuntimeUpdate},
};

enum Input {
    Message(String),
    FollowUp(String, mpsc::Sender<std::result::Result<(), String>>),
    Interrupt,
    Respond(Value, Value),
    Stop,
    Wire(Value),
    Closed(String),
}

pub(crate) struct CodexSession {
    pub generation: uuid::Uuid,
    sender: mpsc::Sender<Input>,
    state: Arc<Mutex<ChatState>>,
    alive: Arc<AtomicBool>,
    stopping: AtomicBool,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl CodexSession {
    pub fn spawn(
        id: SessionId,
        plan: &LaunchPlan,
        prompt: String,
        resume_id: Option<String>,
        log: Arc<Mutex<EventLog>>,
        updates: mpsc::Sender<RuntimeUpdate>,
        wake: Wake,
    ) -> Result<Self> {
        let remote = matches!(plan.transport, Transport::CodexTui { .. });
        let endpoint = if remote {
            Some(LocalEndpoint::new()?)
        } else {
            None
        };
        let mut server_plan = plan.clone();
        let terminal_plan = endpoint.as_ref().map(|endpoint| {
            let mut terminal = plan.clone();
            endpoint.configure(&mut server_plan, &mut terminal);
            if let Some(id) = &resume_id {
                terminal.args.extend(["resume".into(), id.into()]);
            }
            if !prompt.is_empty() {
                terminal.args.extend(["--".into(), prompt.clone().into()]);
            }
            terminal.transport = Transport::Pty;
            terminal
        });
        let mut command = server_plan.command()?;
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        let mut child = command.spawn().context(
            "Start Codex. Install the Codex CLI and sign in with `codex login`, then retry",
        )?;
        let stdin = child.stdin.take().context("Open Codex input")?;
        let stdout = child.stdout.take().context("Open Codex output")?;
        let stderr = child.stderr.take().context("Open Codex diagnostics")?;
        let (sender, receiver) = mpsc::channel();
        let reader_sender = sender.clone();
        if !remote {
            std::thread::spawn(move || {
                let mut reader = BufReader::new(stdout);
                loop {
                    let mut line = String::new();
                    match reader.by_ref().take(16 * 1024 * 1024).read_line(&mut line) {
                        Ok(0) => {
                            let _ = reader_sender.send(Input::Closed("Codex disconnected".into()));
                            break;
                        }
                        Ok(_) if line.ends_with('\n') => match serde_json::from_str(&line) {
                            Ok(value) => {
                                if reader_sender.send(Input::Wire(value)).is_err() {
                                    break;
                                }
                            }
                            Err(error) => {
                                let _ = reader_sender.send(Input::Closed(format!(
                                    "Invalid Codex response: {error}"
                                )));
                                break;
                            }
                        },
                        Ok(_) => {
                            let _ = reader_sender.send(Input::Closed(
                                "Codex response exceeded 16 MiB or was incomplete".into(),
                            ));
                            break;
                        }
                        Err(error) => {
                            let _ = reader_sender.send(Input::Closed(error.to_string()));
                            break;
                        }
                    }
                }
            });
        } else {
            drop(stdout);
        }
        // Drain stderr so diagnostics cannot block the provider. Keep a bounded
        // tail for startup failures; never put the entire environment in logs.
        let diagnostics = Arc::new(Mutex::new(Vec::new()));
        let tail = diagnostics.clone();
        std::thread::spawn(move || {
            let mut reader = stderr;
            let mut bytes = [0u8; 4096];
            while let Ok(count) = reader.read(&mut bytes) {
                if count == 0 {
                    break;
                }
                if let Ok(mut tail) = tail.lock() {
                    tail.extend_from_slice(&bytes[..count]);
                    let excess = tail.len().saturating_sub(8192);
                    tail.drain(..excess);
                }
            }
        });
        let state = Arc::new(Mutex::new(ChatState {
            server_pid: Some(child.id()),
            usage: None,
            phase: ChatPhase::Starting,
            requests: vec![],
            can_steer: false,
        }));
        let alive = Arc::new(AtomicBool::new(true));
        let mut session = Self {
            generation: uuid::Uuid::new_v4(),
            sender,
            state: state.clone(),
            alive: alive.clone(),
            stopping: AtomicBool::new(false),
            worker: None,
        };
        let cwd = plan.cwd.clone();
        let generation = session.generation;
        session.worker = Some(std::thread::spawn(move || {
            let mut connection = Connection {
                id,
                generation,
                wire: if remote {
                    Wire::Connecting
                } else {
                    Wire::Stdio(stdin)
                },
                state,
                log,
                updates,
                wake,
                next_id: 1,
                pending: HashMap::new(),
                message_receipts: HashMap::new(),
                thread: String::new(),
                turn: None,
                messages: HashMap::new(),
                async_questions: AsyncQuestions::default(),
                replaying_history: false,
                resolved_requests: HashMap::new(),
                command_output: HashMap::new(),
                prompt,
                resume_id,
                cwd,
                interrupt_pending: false,
                last_snapshot: Instant::now(),
                following_tui: remote,
                terminal_plan,
                retry_attach: None,
                empty_rollout_since: None,
            };
            let result = connection.run(receiver, &mut child, endpoint.as_ref());
            let _ = connection.flush_command_output();
            if let Err(error) = result {
                let tail = diagnostics
                    .lock()
                    .map(|b| String::from_utf8_lossy(&b).trim().to_owned())
                    .unwrap_or_default();
                let message = if tail.is_empty() {
                    format!("{error:#}")
                } else {
                    format!("{error:#}\n{tail}")
                };
                let _ = connection.emit(AgentEventKind::Error { message });
                connection.phase(ChatPhase::Failed);
            } else {
                connection.phase(ChatPhase::Stopped);
            }
            terminate(&mut child);
            drop(connection.wire);
            drop(endpoint);
            alive.store(false, Ordering::Release);
            let _ = connection
                .updates
                .send(RuntimeUpdate::CodexExited(id, generation));
            (connection.wake)();
        }));
        Ok(session)
    }

    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Acquire)
    }
    pub fn accepts_terminal(&self, generation: uuid::Uuid) -> bool {
        self.generation == generation && self.is_alive() && !self.stopping.load(Ordering::Acquire)
    }
    pub fn state(&self) -> ChatState {
        self.state.lock().expect("chat state").clone()
    }
    pub fn send(&self, text: &str) -> Result<()> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| anyhow::anyhow!("Chat unavailable"))?;
        ensure!(
            self.is_alive() && state.phase == ChatPhase::Ready,
            "Wait for Codex to finish, or stop its response before sending another message"
        );
        self.sender.send(Input::Message(text.into()))?;
        state.phase = ChatPhase::Working;
        Ok(())
    }
    pub fn interrupt(&self) -> Result<()> {
        self.sender.send(Input::Interrupt)?;
        Ok(())
    }
    pub fn send_follow_up(
        &self,
        text: &str,
    ) -> Result<mpsc::Receiver<std::result::Result<(), String>>> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| anyhow::anyhow!("Chat unavailable"))?;
        ensure!(
            self.is_alive() && !self.stopping.load(Ordering::Acquire),
            "Codex is disconnected"
        );
        ensure!(
            state.phase == ChatPhase::Ready || state.can_steer,
            "Codex is not ready for a follow-up"
        );
        let (sender, receiver) = mpsc::channel();
        self.sender.send(Input::FollowUp(text.into(), sender))?;
        state.phase = ChatPhase::Working;
        state.can_steer = false;
        Ok(receiver)
    }

    pub fn respond(&self, id: Value, result: Value) -> Result<()> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| anyhow::anyhow!("Chat unavailable"))?;
        let request = state
            .requests
            .iter_mut()
            .find(|r| r.id == id && !r.responding)
            .context("This request has already been resolved or submitted")?;
        validate_response(request, &result)?;
        self.sender.send(Input::Respond(id, result))?;
        request.responding = true;
        Ok(())
    }
    pub fn stop(&self) {
        self.stopping.store(true, Ordering::Release);
        let _ = self.sender.send(Input::Stop);
    }
}

impl Drop for CodexSession {
    fn drop(&mut self) {
        self.stop();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

type MessageReceipt = (
    mpsc::Sender<std::result::Result<(), String>>,
    Option<String>,
);

struct Connection {
    id: SessionId,
    generation: uuid::Uuid,
    wire: Wire,
    state: Arc<Mutex<ChatState>>,
    log: Arc<Mutex<EventLog>>,
    updates: mpsc::Sender<RuntimeUpdate>,
    wake: Wake,
    next_id: u64,
    pending: HashMap<u64, (String, Instant, Option<String>)>,
    message_receipts: HashMap<u64, MessageReceipt>,
    thread: String,
    turn: Option<String>,
    messages: HashMap<String, String>,
    async_questions: AsyncQuestions,
    replaying_history: bool,
    resolved_requests: HashMap<String, Option<Value>>,
    command_output: HashMap<String, CommandOutput>,
    prompt: String,
    resume_id: Option<String>,
    cwd: std::path::PathBuf,
    interrupt_pending: bool,
    last_snapshot: Instant,
    following_tui: bool,
    terminal_plan: Option<LaunchPlan>,
    retry_attach: Option<Instant>,
    empty_rollout_since: Option<Instant>,
}

enum Wire {
    Stdio(ChildStdin),
    Connecting,
    Socket(Box<LocalSocket>),
}

struct CommandOutput {
    text: String,
    last_emit: Instant,
    dirty: bool,
}

#[derive(Default)]
struct AsyncQuestions {
    pending: HashMap<String, String>,
    seen_questions: HashSet<String>,
    seen_messages: HashSet<String>,
}

impl AsyncQuestions {
    fn asked(&mut self, source: String, text: String) {
        if self.seen_questions.insert(source.clone()) {
            self.pending.insert(source, text);
        }
    }

    fn merge_live(&mut self, live: Self) {
        // A live question may arrive before the resume snapshot. Historical
        // user messages must only retire prompts present in that history.
        for (source, text) in live.pending {
            self.asked(source, text);
        }
        self.seen_questions.extend(live.seen_questions);
        self.seen_messages.extend(live.seen_messages);
    }

    fn user_message(&mut self, id: &str, text: &str) -> Vec<String> {
        if id.is_empty() || text.trim().is_empty() || !self.seen_messages.insert(id.into()) {
            return vec![];
        }
        // Forkyard answers one question at a time. Other input supersedes the
        // preceding async prompt, just as continuing the conversation in Codex
        // does. Retire it as dismissed, never fabricate an answer from free text.
        let forkyard_question = text
            .strip_prefix("User answer to question ")
            .and_then(|reply| reply.split_once(":\n"))
            .filter(|(id, _)| uuid::Uuid::parse_str(id).is_ok())
            .and_then(|(_, reply)| reply.split_once("\n\nAnswer: "))
            .map(|(question, _)| question);
        let mut closed = vec![];
        self.pending.retain(|source, question| {
            let close = forkyard_question.is_none_or(|answered| answered == question);
            if close {
                closed.push(source.clone());
            }
            !close
        });
        closed
    }
}

impl Connection {
    fn write(&mut self, value: Value) -> Result<()> {
        match &mut self.wire {
            Wire::Stdio(stdin) => {
                serde_json::to_writer(&mut *stdin, &value)?;
                stdin.write_all(b"\n")?;
                stdin.flush()?;
            }
            Wire::Socket(socket) => {
                socket.send(tungstenite::Message::Text(value.to_string().into()))?
            }
            Wire::Connecting => bail!("Codex is still connecting"),
        }
        Ok(())
    }
    fn request(&mut self, method: &str, params: Value) -> Result<()> {
        let id = self.next_id;
        self.next_id += 1;
        self.pending.insert(
            id,
            (
                method.into(),
                Instant::now(),
                params["threadId"].as_str().map(str::to_owned),
            ),
        );
        self.write(json!({"id":id,"method":method,"params":params}))
    }
    fn phase(&self, phase: ChatPhase) {
        if let Ok(mut state) = self.state.lock() {
            state.phase = phase;
            state.can_steer = false;
            if matches!(phase, ChatPhase::Failed | ChatPhase::Stopped) {
                state.requests.clear();
            }
        }
        (self.wake)();
    }
    fn emit(&self, kind: AgentEventKind) -> Result<()> {
        let event = AgentEvent {
            id: format!("codex:{}", uuid::Uuid::new_v4()),
            session_id: self.id,
            kind,
            raw: Value::Null,
        };
        self.log
            .lock()
            .map_err(|_| anyhow::anyhow!("History unavailable"))?
            .append(event.clone())?;
        let _ = self.updates.send(RuntimeUpdate::Event(event));
        (self.wake)();
        Ok(())
    }
    fn start_turn(&mut self, text: String) -> Result<()> {
        self.request(
            "turn/start",
            json!({"threadId":self.thread,"input":[{"type":"text","text":text}]}),
        )?;
        self.phase(ChatPhase::Working);
        if !self.following_tui {
            self.emit(AgentEventKind::Message {
                id: uuid::Uuid::new_v4().to_string(),
                role: MessageRole::User,
                text,
                append: false,
            })?;
        }
        self.emit(AgentEventKind::TurnStarted)
    }
    fn follow_up(
        &mut self,
        text: String,
        receipt: mpsc::Sender<std::result::Result<(), String>>,
    ) -> Result<()> {
        if self.interrupt_pending
            || self
                .pending
                .values()
                .any(|(method, _, _)| method == "turn/interrupt" || method == "turn/start")
            || !self.state.lock().expect("chat state").requests.is_empty()
        {
            let _ = receipt.send(Err("Codex is changing turns or waiting for input".into()));
            (self.wake)();
            return Ok(());
        }
        let id = self.next_id;
        let turn = self.turn.clone();
        self.message_receipts.insert(id, (receipt, turn.clone()));
        if let Some(turn) = turn {
            self.request("turn/steer", json!({"threadId":self.thread,"expectedTurnId":turn,"input":[{"type":"text","text":text}]}))?;
        } else {
            // The previous turn may have completed after the UI's last snapshot.
            self.start_turn(text)?;
        }
        Ok(())
    }

    fn update_steering_state(&self) {
        let mut state = self.state.lock().expect("chat state");
        let can_steer = state.phase == ChatPhase::Working
            && self.turn.is_some()
            && state.requests.is_empty()
            && !self.interrupt_pending
            && !self
                .pending
                .values()
                .any(|(method, _, _)| method == "turn/interrupt" || method == "turn/start");
        let changed = state.can_steer != can_steer;
        state.can_steer = can_steer;
        drop(state);
        if changed {
            (self.wake)();
        }
    }

    fn run(
        &mut self,
        receiver: mpsc::Receiver<Input>,
        child: &mut Child,
        endpoint: Option<&LocalEndpoint>,
    ) -> Result<()> {
        if let Some(endpoint) = endpoint {
            let deadline = Instant::now() + Duration::from_secs(15);
            let stream = loop {
                if matches!(receiver.try_recv(), Ok(Input::Stop)) {
                    return Ok(());
                }
                if let Some(status) = child.try_wait()? {
                    bail!("Codex app-server exited ({status}); update the Codex CLI and retry");
                }
                match endpoint.connect_stream() {
                    Ok(stream) => break stream,
                    Err(error) if Instant::now() >= deadline => {
                        return Err(error).context(
                            "Connect to Codex app-server; update the Codex CLI and retry",
                        );
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(20)),
                }
            };
            self.wire = Wire::Socket(Box::new(endpoint.handshake(stream)?));
        }
        self.request("initialize", json!({"clientInfo":{"name":"forkyard","title":"Forkyard","version":env!("CARGO_PKG_VERSION")},"capabilities":{"experimentalApi":true}}))?;
        loop {
            match receiver.recv_timeout(Duration::from_millis(if self.following_tui {
                10
            } else {
                100
            })) {
                Ok(Input::Stop) | Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
                Ok(Input::Closed(reason)) => bail!(
                    "{reason}. Resume to reconnect; check `codex login` if authentication failed."
                ),
                Ok(Input::Message(text)) => self.start_turn(text)?,
                Ok(Input::FollowUp(text, receipt)) => self.follow_up(text, receipt)?,
                Ok(Input::Interrupt) => {
                    self.interrupt_pending = true;
                    self.interrupt_turn()?;
                }
                Ok(Input::Respond(id, result)) => {
                    let request = self
                        .state
                        .lock()
                        .expect("chat state")
                        .requests
                        .iter()
                        .find(|r| r.id == id)
                        .cloned();
                    if let Some(request) = request {
                        validate_response(&request, &result)?;
                        self.write(json!({"id":id,"result":result}))?;
                        if request.method == "item/tool/requestUserInput" {
                            let (question, answer) = question_history(&request, &result);
                            let _ = self
                                .updates
                                .send(RuntimeUpdate::QuestionAnswered(self.id, question, answer));
                        }
                        self.resolve(&id)?;
                    }
                }
                Ok(Input::Wire(value)) => self.handle(value)?,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
            for _ in 0..128 {
                let Wire::Socket(socket) = &mut self.wire else {
                    break;
                };
                match socket.read() {
                    Ok(tungstenite::Message::Text(text)) => {
                        self.handle(serde_json::from_str(&text)?)?
                    }
                    Ok(tungstenite::Message::Close(_)) => bail!("Codex app-server disconnected"),
                    Ok(_) => {}
                    Err(tungstenite::Error::Io(error))
                        if matches!(
                            error.kind(),
                            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                        ) =>
                    {
                        break;
                    }
                    Err(error) => return Err(error.into()),
                }
            }
            if self
                .retry_attach
                .is_some_and(|deadline| Instant::now() >= deadline)
            {
                self.retry_attach = None;
                self.request("thread/resume", json!({"threadId":self.thread}))?;
            }
            let mut snapshots = vec![];
            for (id, output) in &mut self.command_output {
                if output.dirty && output.last_emit.elapsed() >= Duration::from_millis(100) {
                    output.dirty = false;
                    output.last_emit = Instant::now();
                    snapshots.push(AgentEventKind::ToolOutput {
                        id: id.clone(),
                        output: output.text.clone(),
                    });
                }
            }
            for snapshot in snapshots {
                self.emit(snapshot)?;
            }
            let expired: Vec<_> = self
                .message_receipts
                .keys()
                .filter(|id| {
                    self.pending
                        .get(id)
                        .is_some_and(|(_, since, _)| since.elapsed() > Duration::from_secs(60))
                })
                .copied()
                .collect();
            for id in expired {
                self.pending.remove(&id);
                self.message_receipts.remove(&id);
                self.emit(AgentEventKind::Notice { message: "Could not confirm follow-up delivery. Check the conversation before sending it again.".into() })?;
            }
            if let Some((method, _, _)) = self
                .pending
                .values()
                .find(|(_, since, _)| since.elapsed() > Duration::from_secs(60))
            {
                bail!("Codex did not respond to {method} within 60 seconds. Resume to retry.");
            }
            self.update_steering_state();
            if let Some(status) = child.try_wait()? {
                bail!("Codex exited ({status})");
            }
        }
    }
    fn resolve(&mut self, id: &Value) -> Result<()> {
        // Resolution can race a replayed request on a shared app-server.
        let mut state = self.state.lock().expect("chat state");
        self.resolved_requests
            .entry(id.to_string())
            .or_insert_with(|| {
                state
                    .requests
                    .iter()
                    .find(|r| &r.id == id)
                    .map(|r| r.params.clone())
            });
        let existed = state.requests.iter().any(|r| &r.id == id);
        if !existed {
            return Ok(());
        }
        state.requests.retain(|r| &r.id != id);
        if state.requests.is_empty() {
            state.phase = if self.turn.is_some() {
                ChatPhase::Working
            } else {
                ChatPhase::Ready
            };
        }
        let working = existed && state.requests.is_empty() && self.turn.is_some();
        let ready = existed && state.requests.is_empty() && self.turn.is_none();
        drop(state);
        if working {
            self.emit(AgentEventKind::TurnStarted)?;
        } else if ready {
            let _ = self.updates.send(RuntimeUpdate::Ready(self.id));
        }
        (self.wake)();
        Ok(())
    }
    fn interrupt_turn(&mut self) -> Result<()> {
        if self.interrupt_pending
            && let Some(turn) = &self.turn
        {
            self.request(
                "turn/interrupt",
                json!({"threadId":self.thread,"turnId":turn}),
            )?;
            self.interrupt_pending = false;
        }
        Ok(())
    }
    fn flush_command_output(&mut self) -> Result<()> {
        for (id, output) in std::mem::take(&mut self.command_output) {
            if output.dirty {
                self.emit(AgentEventKind::ToolOutput {
                    id,
                    output: output.text,
                })?;
            }
        }
        Ok(())
    }
    fn handle(&mut self, value: Value) -> Result<()> {
        if let Some(method) = value["method"].as_str() {
            let params = &value["params"];
            if let Some(thread) = params["threadId"].as_str()
                && !self.thread.is_empty()
                && thread != self.thread
            {
                return Ok(());
            }
            if let Some(id) = value.get("id") {
                match method {
                    "item/commandExecution/requestApproval"
                    | "item/fileChange/requestApproval"
                    | "item/permissions/requestApproval"
                    | "item/tool/requestUserInput" => {
                        if self
                            .resolved_requests
                            .get(&id.to_string())
                            .is_some_and(|resolved| {
                                resolved.as_ref().is_none_or(|resolved| resolved == params)
                            })
                        {
                            return Ok(());
                        }
                        self.resolved_requests.remove(&id.to_string());
                        let mut state = self.state.lock().expect("chat state");
                        if !state.requests.iter().any(|r| &r.id == id) {
                            state.requests.push(ChatRequest {
                                id: id.clone(),
                                method: method.into(),
                                params: params.clone(),
                                responding: false,
                            });
                        }
                        drop(state);
                        self.phase(ChatPhase::NeedsInput);
                        self.emit(AgentEventKind::NeedsInput {
                            reason: "Codex needs input. Open Questions, or review approvals in the agent terminal or Chat."
                                .into(),
                        })?;
                    }
                    _ => {
                        if self.following_tui {
                            self.emit(AgentEventKind::NeedsInput {
                                reason: format!(
                                    "Complete this Codex request in Agent → Terminal ({method})."
                                ),
                            })?;
                            return Ok(());
                        }
                        self.write(json!({"id":id,"error":{"code":-32601,"message":format!("Forkyard does not yet support {method}")}}))?;
                        self.emit(AgentEventKind::Notice { message: format!("Codex requested an unsupported interaction ({method}). The request was declined; you can stop this response and try a different task.") })?;
                    }
                }
                return Ok(());
            }
            match method {
                "thread/started" if self.following_tui && interactive_thread(&params["thread"]) => {
                    let thread = string(&params["thread"], "id");
                    if !thread.is_empty() && thread != self.thread {
                        if !self.thread.is_empty() {
                            self.request("thread/unsubscribe", json!({"threadId":self.thread}))?;
                        }
                        self.thread = thread;
                        self.state.lock().expect("chat state").usage = None;
                        self.retry_attach = None;
                        self.empty_rollout_since = None;
                        self.turn = None;
                        self.async_questions = AsyncQuestions::default();
                        self.state.lock().expect("chat state").requests.clear();
                        self.phase(ChatPhase::Ready);
                        let _ = self.updates.send(RuntimeUpdate::Ready(self.id));
                        self.request("thread/resume", json!({"threadId":self.thread}))?;
                    }
                }
                "turn/started" => {
                    // IDs can be reused by a later request. Keep known payloads
                    // to reject old replays; expire unknown resolution races.
                    self.resolved_requests.retain(|_, params| params.is_some());
                    self.turn = params["turn"]["id"].as_str().map(str::to_owned);
                    self.phase(ChatPhase::Working);
                    self.emit(AgentEventKind::TurnStarted)?;
                    self.interrupt_turn()?;
                }
                "thread/tokenUsage/updated"
                    if !self.thread.is_empty() && params["threadId"] == self.thread =>
                {
                    let usage = forkyard_agents::usage::codex_context(&params["tokenUsage"]);
                    if usage.reported() {
                        self.state.lock().expect("chat state").usage = Some(usage);
                        (self.wake)();
                    }
                }
                "thread/status/changed" => {
                    // Codex knows whether outstanding requests actually block
                    // its turn. A pending nonblocking request can coexist with work.
                    if let Some(phase) = active_phase(&params["status"]) {
                        self.phase(phase);
                    }
                }
                "item/agentMessage/delta" => {
                    let id = string(params, "itemId");
                    let text = self.messages.entry(id.clone()).or_default();
                    text.push_str(&string(params, "delta"));
                    if self.last_snapshot.elapsed() >= Duration::from_millis(50) {
                        let text = text.clone();
                        self.emit(AgentEventKind::Message {
                            id,
                            role: MessageRole::Assistant,
                            text,
                            append: false,
                        })?;
                        self.last_snapshot = Instant::now();
                    }
                }
                "item/commandExecution/outputDelta" => {
                    let id = string(params, "itemId");
                    let buffer = self
                        .command_output
                        .entry(id)
                        .or_insert_with(|| CommandOutput {
                            text: String::new(),
                            last_emit: Instant::now() - Duration::from_millis(100),
                            dirty: false,
                        });
                    buffer.dirty = true;
                    let output = &mut buffer.text;
                    output.push_str(&string(params, "delta"));
                    // Bound an active command's cached output while retaining a
                    // UTF-8-safe tail. The final provider item remains authoritative.
                    if output.len() > 1024 * 1024 {
                        let mut trim = output.len() - 1024 * 1024;
                        while !output.is_char_boundary(trim) {
                            trim += 1;
                        }
                        output.drain(..trim);
                    }
                }
                "item/started" | "item/completed" => {
                    let item = &params["item"];
                    let id = string(item, "id");
                    let kind = string(item, "type");
                    let completed = method == "item/completed";
                    if kind == "userMessage" && completed {
                        let text = item["content"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(|part| part["text"].as_str())
                            .collect::<Vec<_>>()
                            .join("\n");
                        let closed = self.async_questions.user_message(&id, &text);
                        if !closed.is_empty() {
                            let _ = self
                                .updates
                                .send(RuntimeUpdate::QuestionsClosed(self.id, closed));
                        }
                        self.emit(AgentEventKind::Message {
                            id,
                            role: MessageRole::User,
                            text,
                            append: false,
                        })?;
                    } else if kind == "agentMessage" && completed {
                        // request_user_input_async completes immediately and publishes
                        // an agentMessage carrying structured questions. There is no
                        // server request ID to answer; keep these in Forkyard's durable
                        // question inbox and deliver replies as subsequent user input.
                        if item["delivery"] == "async" && !id.is_empty() {
                            for (index, question) in item["questions"]
                                .as_array()
                                .into_iter()
                                .flatten()
                                .enumerate()
                            {
                                if let Some(title) =
                                    question["title"].as_str().filter(|s| !s.trim().is_empty())
                                {
                                    let options = question["options"]
                                        .as_array()
                                        .into_iter()
                                        .flatten()
                                        .filter_map(Value::as_str)
                                        .map(str::to_owned)
                                        .collect();
                                    let thread =
                                        params["threadId"].as_str().unwrap_or(&self.thread);
                                    let source = json!([thread, id, index]).to_string();
                                    self.async_questions.asked(source.clone(), title.into());
                                    let _ = self.updates.send(RuntimeUpdate::QuestionAsked(
                                        self.id,
                                        source,
                                        title.into(),
                                        options,
                                        self.replaying_history,
                                    ));
                                }
                            }
                        }
                        self.emit(AgentEventKind::Message {
                            id: id.clone(),
                            role: MessageRole::Assistant,
                            text: string(item, "text"),
                            append: false,
                        })?;
                        self.messages.remove(&id);
                    } else if matches!(
                        kind.as_str(),
                        "commandExecution"
                            | "fileChange"
                            | "mcpToolCall"
                            | "webSearch"
                            | "dynamicToolCall"
                    ) {
                        self.emit(AgentEventKind::ToolStarted {
                            id: id.clone(),
                            name: tool_label(&kind).into(),
                            input: item.clone(),
                        })?;
                        if completed {
                            self.command_output.remove(&id);
                            self.emit(AgentEventKind::ToolFinished {
                                id,
                                success: !matches!(
                                    item["status"].as_str(),
                                    Some("failed" | "declined")
                                ),
                                output: item.clone(),
                            })?;
                        }
                    }
                }
                "turn/completed" => {
                    self.flush_command_output()?;
                    self.turn = None;
                    self.interrupt_pending = false;
                    self.messages.clear();
                    if matches!(
                        params["turn"]["status"].as_str(),
                        Some("interrupted" | "failed")
                    ) {
                        self.state.lock().expect("chat state").requests.clear();
                    }
                    self.emit(AgentEventKind::TurnFinished { summary: None })?;
                    match params["turn"]["status"].as_str() {
                        Some("failed") => self.emit(AgentEventKind::Error {
                            message: params["turn"]["error"]["message"]
                                .as_str()
                                .unwrap_or("Codex could not complete this response. Try again.")
                                .into(),
                        })?,
                        Some("interrupted") => self.emit(AgentEventKind::Notice {
                            message: "Response stopped. You can send another message.".into(),
                        })?,
                        _ => {}
                    }
                    let pending = !self.state.lock().expect("chat state").requests.is_empty();
                    self.phase(if pending {
                        ChatPhase::NeedsInput
                    } else {
                        ChatPhase::Ready
                    });
                }
                "serverRequest/resolved" => self.resolve(&params["requestId"])?,
                "error" => {
                    let message = params["error"]["message"]
                        .as_str()
                        .unwrap_or("Codex reported an error")
                        .to_owned();
                    self.emit(AgentEventKind::Notice { message })?;
                }
                _ => {}
            }
            return Ok(());
        }
        let Some(id) = value["id"].as_u64() else {
            return Ok(());
        };
        let Some((method, _, thread)) = self.pending.remove(&id) else {
            return Ok(());
        };
        let receipt = self.message_receipts.remove(&id);
        let acknowledged_message = receipt.is_some();
        if self.following_tui && thread.as_ref().is_some_and(|thread| thread != &self.thread) {
            return Ok(());
        }
        if let Some(error) = value.get("error") {
            if self.following_tui && method == "thread/resume" {
                let text = error["message"].as_str().unwrap_or_default();
                // Codex persists a new TUI conversation on its first turn.
                // The rollout can exist before its metadata is flushed. Neither
                // startup race should terminate the server (and its terminal).
                let empty_rollout = text.contains("failed to read session metadata ")
                    && text.contains(": rollout at ")
                    && text.ends_with(" is empty");
                let retry_empty = empty_rollout
                    && self
                        .empty_rollout_since
                        .get_or_insert_with(Instant::now)
                        .elapsed()
                        < Duration::from_secs(60);
                if text.contains("no rollout found") || retry_empty {
                    // Subscribe again without restarting the TUI or replaying
                    // its prompt. Pending native questions are replayed on attach.
                    self.retry_attach = Some(Instant::now() + Duration::from_millis(250));
                    return Ok(());
                }
            }
            let message = format!(
                "Codex {method}: {}",
                error["message"].as_str().unwrap_or("Request failed")
            );
            if let Some((sender, _)) = receipt {
                let _ = sender.send(Err(message.clone()));
            }
            if matches!(
                method.as_str(),
                "initialize" | "thread/start" | "thread/resume"
            ) {
                bail!("{message}");
            }
            if method == "turn/start" {
                self.turn = None;
                self.interrupt_pending = false;
                self.emit(AgentEventKind::TurnFinished { summary: None })?;
            }
            if acknowledged_message || method == "turn/steer" {
                // A rejected follow-up must not fail the agent's active turn.
                self.emit(AgentEventKind::Notice { message })?;
            } else {
                self.emit(AgentEventKind::Error { message })?;
            }
            if method == "turn/start" {
                self.phase(ChatPhase::Ready);
            }
            return Ok(());
        }
        if let Some((sender, expected_turn)) = receipt {
            let accepted = match expected_turn {
                Some(turn) => value["result"]["turnId"].as_str() == Some(turn.as_str()),
                None => value["result"]["turn"]["id"].as_str().is_some(),
            };
            if accepted {
                let _ = sender.send(Ok(()));
            }
            // An invalid/missing acknowledgement drops the sender: delivery is
            // uncertain and must never be replayed automatically.
            drop(sender);
            (self.wake)();
        }
        match method.as_str() {
            "initialize" => {
                self.write(json!({"method":"initialized"}))?;
                if let Some(plan) = self.terminal_plan.take() {
                    let _ = self.updates.send(RuntimeUpdate::AttachTerminal(
                        self.id,
                        self.generation,
                        plan,
                    ));
                    (self.wake)();
                    if let Some(id) = &self.resume_id {
                        self.thread = id.clone();
                        self.request("thread/resume", json!({"threadId":id}))?;
                    }
                    return Ok(());
                }
                // Keep approvals interactive in Forkyard and preserve the workspace
                // sandbox. Do not bypass trust by granting unrestricted access.
                let mut params = json!({"cwd":self.cwd,"approvalPolicy":"on-request","sandbox":"workspace-write"});
                if let Some(id) = &self.resume_id {
                    params["threadId"] = json!(id);
                    self.request("thread/resume", params)?;
                } else {
                    self.request("thread/start", params)?;
                }
            }
            "thread/start" | "thread/resume" => {
                self.thread = value["result"]["thread"]["id"]
                    .as_str()
                    .context("Codex did not return a conversation ID")?
                    .into();
                self.emit(AgentEventKind::SessionStarted {
                    provider_session_id: self.thread.clone(),
                    transcript: None,
                })?;
                if self.following_tui {
                    self.retry_attach = None;
                    self.empty_rollout_since = None;
                    self.turn = None;
                    let live_questions = std::mem::take(&mut self.async_questions);
                    self.replaying_history = true;
                    for turn in value["result"]["thread"]["turns"]
                        .as_array()
                        .into_iter()
                        .flatten()
                    {
                        for item in turn["items"].as_array().into_iter().flatten() {
                            self.handle(json!({"method":"item/completed","params":{"threadId":self.thread,"item":item}}))?;
                        }
                        if turn["status"] == "inProgress" {
                            self.turn = turn["id"].as_str().map(str::to_owned);
                        }
                    }
                    self.replaying_history = false;
                    self.async_questions.merge_live(live_questions);
                    if self.turn.is_some() {
                        let phase = active_phase(&value["result"]["thread"]["status"])
                            .unwrap_or_else(|| {
                                if self.state.lock().expect("chat state").requests.is_empty() {
                                    ChatPhase::Working
                                } else {
                                    ChatPhase::NeedsInput
                                }
                            });
                        self.phase(phase);
                        self.emit(AgentEventKind::TurnStarted)?;
                    } else {
                        self.phase(ChatPhase::Ready);
                        let _ = self.updates.send(RuntimeUpdate::Ready(self.id));
                    }
                    return Ok(());
                }
                if !self.prompt.is_empty() {
                    let prompt = std::mem::take(&mut self.prompt);
                    self.start_turn(prompt)?;
                } else {
                    let _ = self.updates.send(RuntimeUpdate::Ready(self.id));
                    self.phase(ChatPhase::Ready);
                }
            }
            "turn/start" => {
                if self.turn.is_none() {
                    self.turn = value["result"]["turn"]["id"].as_str().map(str::to_owned);
                }
                self.interrupt_turn()?;
            }
            _ => {}
        }
        Ok(())
    }
}

fn string(value: &Value, key: &str) -> String {
    value[key].as_str().unwrap_or_default().into()
}

fn active_phase(status: &Value) -> Option<ChatPhase> {
    if status["type"] != "active" {
        return None;
    }
    let blocked = status["activeFlags"]
        .as_array()?
        .iter()
        .any(|flag| flag == "waitingOnApproval" || flag == "waitingOnUserInput");
    Some(if blocked {
        ChatPhase::NeedsInput
    } else {
        ChatPhase::Working
    })
}

fn interactive_thread(thread: &Value) -> bool {
    thread["ephemeral"] != true
        && thread["parentThreadId"].is_null()
        && !thread["source"].is_object()
        && thread["threadSource"]
            .as_str()
            .is_none_or(|source| source == "user")
}

fn tool_label(kind: &str) -> &str {
    match kind {
        "commandExecution" => "Run command",
        "fileChange" => "Edit files",
        "mcpToolCall" => "Use tool",
        "webSearch" => "Search the web",
        _ => "Tool",
    }
}

fn validate_response(request: &ChatRequest, result: &Value) -> Result<()> {
    match request.method.as_str() {
        "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => {
            ensure!(
                matches!(
                    result["decision"].as_str(),
                    Some("accept" | "decline" | "cancel")
                ),
                "Invalid approval decision"
            );
        }
        "item/permissions/requestApproval" => {
            ensure!(
                result["scope"] == "turn"
                    && (result["permissions"] == json!({})
                        || result["permissions"] == request.params["permissions"]),
                "Invalid permission grant"
            );
        }
        "item/tool/requestUserInput" => {
            let questions = request.params["questions"]
                .as_array()
                .context("Missing questions")?;
            ensure!(!questions.is_empty(), "Missing questions");
            for question in questions {
                let id = question["id"].as_str().context("Missing question ID")?;
                let answers = result["answers"][id]["answers"]
                    .as_array()
                    .context("Answer every question before sending")?;
                ensure!(
                    !answers.is_empty()
                        && answers
                            .iter()
                            .all(|a| a.as_str().is_some_and(|s| !s.trim().is_empty())),
                    "Answer every question before sending"
                );
            }
        }
        _ => bail!("Unsupported request"),
    }
    Ok(())
}

fn question_history(request: &ChatRequest, result: &Value) -> (String, String) {
    let mut questions = vec![];
    let mut answers = vec![];
    for question in request.params["questions"].as_array().into_iter().flatten() {
        let id = question["id"].as_str().unwrap_or_default();
        let text = question["question"].as_str().unwrap_or_default();
        questions.push(text);
        let answer = if question["isSecret"] == true {
            "[Private answer]".into()
        } else {
            result["answers"][id]["answers"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(", ")
        };
        answers.push(format!("{text}\n{answer}"));
    }
    (questions.join("\n\n"), answers.join("\n\n"))
}

fn terminate(child: &mut Child) {
    #[cfg(windows)]
    if child.try_wait().ok().flatten().is_none() {
        forkyard_agents::terminate_tree(child.id());
    }
    #[cfg(unix)]
    {
        use nix::{
            sys::signal::{Signal, killpg},
            unistd::Pid,
        };
        let group = Pid::from_raw(child.id() as i32);
        let _ = killpg(group, Signal::SIGTERM);
        let deadline = Instant::now() + Duration::from_millis(500);
        while Instant::now() < deadline {
            if child.try_wait().ok().flatten().is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = killpg(group, Signal::SIGKILL);
    }
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(test)]
mod tests {
    use super::*;

    const EMPTY_ROLLOUT: &str = "failed to read thread: thread-store internal error: failed to read session metadata /tmp/rollout.jsonl: rollout at /tmp/rollout.jsonl is empty";

    fn attaching_connection() -> (tempfile::TempDir, Connection) {
        let directory = tempfile::tempdir().unwrap();
        let (updates, _) = mpsc::channel();
        let connection = Connection {
            id: uuid::Uuid::new_v4(),
            generation: uuid::Uuid::new_v4(),
            // Any attempted prompt replay or other write will fail the test.
            wire: Wire::Connecting,
            state: Arc::new(Mutex::new(ChatState {
                server_pid: None,
                usage: None,
                phase: ChatPhase::Working,
                requests: vec![],
                can_steer: false,
            })),
            log: Arc::new(Mutex::new(EventLog::open(directory.path()).unwrap())),
            updates,
            wake: Arc::new(|| {}),
            next_id: 2,
            pending: HashMap::new(),
            message_receipts: HashMap::new(),
            thread: "new-thread".into(),
            turn: Some("first-turn".into()),
            messages: HashMap::new(),
            async_questions: AsyncQuestions::default(),
            replaying_history: false,
            resolved_requests: HashMap::new(),
            command_output: HashMap::new(),
            prompt: "The TUI already submitted this task".into(),
            resume_id: None,
            cwd: directory.path().into(),
            interrupt_pending: false,
            last_snapshot: Instant::now(),
            following_tui: true,
            terminal_plan: None,
            retry_attach: None,
            empty_rollout_since: None,
        };
        (directory, connection)
    }

    fn attach_response(connection: &mut Connection, response: Value) -> Result<()> {
        connection.pending.insert(
            1,
            (
                "thread/resume".into(),
                Instant::now(),
                Some(connection.thread.clone()),
            ),
        );
        connection.handle(response)
    }

    #[test]
    fn context_updates_only_apply_to_the_attached_thread() {
        let (_dir, mut connection) = attaching_connection();
        connection.thread = "active".into();
        for (thread, expected) in [("other", None), ("active", Some(800)), ("old", Some(800))] {
            connection.handle(json!({"method":"thread/tokenUsage/updated","params":{"threadId":thread,"tokenUsage":{"last":{"totalTokens":800}}}})).unwrap();
            assert_eq!(
                connection
                    .state
                    .lock()
                    .unwrap()
                    .usage
                    .as_ref()
                    .and_then(|usage| usage.tokens),
                expected
            );
        }
    }

    #[test]
    fn tui_attach_retries_until_rollout_metadata_is_flushed_without_replaying_prompt() {
        let (_directory, mut connection) = attaching_connection();
        for message in [
            "no rollout found for thread new-thread",
            EMPTY_ROLLOUT,
            EMPTY_ROLLOUT,
        ] {
            attach_response(
                &mut connection,
                json!({"id":1,"error":{"code":-32603,"message":message}}),
            )
            .expect("A startup persistence race must not terminate Codex");
            assert!(connection.retry_attach.is_some());
            assert_eq!(connection.thread, "new-thread");
            assert_eq!(connection.turn.as_deref(), Some("first-turn"));
            assert_eq!(connection.state.lock().unwrap().phase, ChatPhase::Working);
            assert!(connection.log.lock().unwrap().events.is_empty());
        }
        attach_response(
            &mut connection,
            json!({"id":1,"result":{"thread":{
                "id":"new-thread", "status":{"type":"active","activeFlags":[]},
                "turns":[{"id":"first-turn","status":"inProgress","items":[{
                    "id":"prompt", "type":"userMessage", "content":[{"text":"The TUI already submitted this task"}]
                }]}]
            }}}),
        )
        .unwrap();
        assert!(connection.retry_attach.is_none());
        assert!(connection.empty_rollout_since.is_none());
        assert_eq!(connection.turn.as_deref(), Some("first-turn"));
        assert_eq!(connection.state.lock().unwrap().phase, ChatPhase::Working);
        assert!(connection.log.lock().unwrap().events.iter().any(|event| matches!(
            &event.kind,
            AgentEventKind::SessionStarted { provider_session_id, .. } if provider_session_id == "new-thread"
        )));
    }

    #[test]
    fn tui_attach_does_not_hide_permanent_or_unrelated_errors() {
        for message in [
            "Thread not found",
            "Please sign in",
            "failed to read session metadata /tmp/rollout.jsonl: permission denied",
            "failed to read session metadata /tmp/rollout.jsonl: invalid JSON",
            "The response is empty",
        ] {
            let (_directory, mut connection) = attaching_connection();
            assert!(
                attach_response(
                    &mut connection,
                    json!({"id":1,"error":{"code":-32603,"message":message}}),
                )
                .is_err()
            );
            assert!(connection.retry_attach.is_none());
        }
        let (_directory, mut connection) = attaching_connection();
        connection.empty_rollout_since = Some(Instant::now() - Duration::from_secs(61));
        let error = attach_response(
            &mut connection,
            json!({"id":1,"error":{"code":-32603,"message":EMPTY_ROLLOUT}}),
        )
        .unwrap_err();
        assert!(error.to_string().contains(EMPTY_ROLLOUT));
        assert!(connection.retry_attach.is_none());
    }

    #[test]
    fn empty_rollout_retry_is_specific_to_tui_attachment() {
        let (_directory, mut connection) = attaching_connection();
        connection.following_tui = false;
        assert!(
            attach_response(
                &mut connection,
                json!({"id":1,"error":{"code":-32603,"message":EMPTY_ROLLOUT}}),
            )
            .is_err()
        );
        assert!(connection.retry_attach.is_none());
    }

    #[test]
    fn provider_status_distinguishes_working_from_blocking_input() {
        assert_eq!(
            active_phase(&json!({"type":"active","activeFlags":[]})),
            Some(ChatPhase::Working)
        );
        for flag in ["waitingOnApproval", "waitingOnUserInput"] {
            assert_eq!(
                active_phase(&json!({"type":"active","activeFlags":[flag]})),
                Some(ChatPhase::NeedsInput)
            );
        }
        assert_eq!(active_phase(&json!({"type":"idle"})), None);
        assert_eq!(active_phase(&json!({"type":"active"})), None);
    }

    #[test]
    fn repeated_user_notifications_do_not_close_newer_async_questions() {
        let mut questions = AsyncQuestions::default();
        questions
            .pending
            .insert("old".into(), "Old question".into());
        assert_eq!(questions.user_message("reply", "Continue"), ["old"]);
        questions
            .pending
            .insert("new".into(), "New question".into());
        assert!(questions.user_message("reply", "Continue").is_empty());
        assert!(questions.pending.contains_key("new"));
    }

    #[test]
    fn resume_history_does_not_dismiss_questions_that_arrived_live() {
        let mut live = AsyncQuestions::default();
        live.asked("old".into(), "Old question".into());
        live.asked("new".into(), "New question".into());
        let mut history = AsyncQuestions::default();
        history.asked("old".into(), "Old question".into());
        assert_eq!(history.user_message("old-reply", "Continue"), ["old"]);
        history.merge_live(live);
        assert_eq!(history.pending.len(), 1);
        assert!(history.pending.contains_key("new"));
        history.asked("old".into(), "Old question".into());
        assert!(!history.pending.contains_key("old"));
    }

    #[test]
    fn only_user_threads_can_replace_the_attached_conversation() {
        assert!(interactive_thread(
            &json!({"source":"vscode","threadSource":"user","ephemeral":false})
        ));
        assert!(!interactive_thread(
            &json!({"source":"vscode","threadSource":"thread_title","ephemeral":true})
        ));
        assert!(!interactive_thread(
            &json!({"source":{"subAgent":"review"},"threadSource":"user"})
        ));
        assert!(!interactive_thread(
            &json!({"parentThreadId":"parent","threadSource":"user"})
        ));
    }

    #[test]
    fn saved_question_history_redacts_private_answers() {
        let request = ChatRequest {
            id: json!(1),
            method: "item/tool/requestUserInput".into(),
            responding: false,
            params: json!({"questions":[{"id":"choice","question":"Which option?"},{"id":"private","question":"Private detail?","isSecret":true}]}),
        };
        let result =
            json!({"answers":{"choice":{"answers":["A"]},"private":{"answers":["hidden value"]}}});
        validate_response(&request, &result).unwrap();
        let (_, answer) = question_history(&request, &result);
        assert!(answer.contains("Which option?\nA"));
        assert!(answer.contains("[Private answer]"));
        assert!(!answer.contains("hidden value"));
    }
}
