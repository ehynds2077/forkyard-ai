use crate::{ControlServer, PtyConsole, Supervisor};
use anyhow::{Context, Result, ensure};
use forkyard_core::{SessionId, Store};
use forkyard_protocol::agent::RuntimeUpdate;
use forkyard_protocol::tools::ControlCall;
use forkyard_protocol::{
    host::*,
    service::ServiceControl,
    terminal::{TerminalFrameCache, TerminalInfo, TerminalKey},
    wire::{read_frame, write_frame},
};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    fs::{self, File, OpenOptions},
    io::{BufRead, BufReader, Seek, SeekFrom, Write},
    net::{TcpListener, TcpStream},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
use uuid::Uuid;

struct Call {
    deadline: Instant,
    request: Request,
    reply: mpsc::SyncSender<Result<Reply, String>>,
}

// Keep terminal grids typed until the connection worker writes them. Building
// a JSON Value here allocates a map per cell on the host's input dispatch thread.
#[derive(serde::Serialize)]
#[serde(untagged)]
enum Reply {
    Snapshot(Box<Snapshot>),
    Value(Value),
}
struct PendingTool {
    call: ControlCall,
    claimed: bool,
}
type Receipt = (
    Instant,
    mpsc::Receiver<Result<(), String>>,
    Option<Result<(), String>>,
);

pub struct Host {
    runtime: Supervisor,
    control: ControlServer,
    endpoint: Endpoint,
    root: PathBuf,
    _lock: File,
    active: Arc<AtomicBool>,
    calls: mpsc::Receiver<Call>,
    backend: Option<Uuid>,
    tools: HashMap<Uuid, PendingTool>,
    receipts: HashMap<Uuid, Receipt>,
    seen: HashSet<Uuid>,
    journal: File,
    journal_base: u64,
    stopped: bool,
    backend_status: Option<(Instant, forkyard_protocol::service::Status)>,
    terminal_frames: TerminalFrameCache,
}
impl Host {
    pub fn bind(root: &Path) -> Result<Self> {
        fs::create_dir_all(root.join("session-host"))?;
        let lock = Store::new(root.join("session-host/owner.json")).acquire_lock()?;
        let control = ControlServer::start_with_timeout(Arc::new(|| {}), Duration::from_secs(60))?;
        let listener = TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let endpoint = Endpoint {
            protocol: VERSION,
            instance: Uuid::new_v4(),
            address: listener.local_addr()?,
            token: format!("{}{}", Uuid::new_v4(), Uuid::new_v4()),
            pid: std::process::id(),
            helper: std::env::current_exe()?,
            control: control.address.clone(),
        };
        let active = Arc::new(AtomicBool::new(true));
        let (send, calls) = mpsc::sync_channel::<Call>(64);
        let alive = active.clone();
        let expected = endpoint.clone();
        std::thread::spawn(move || {
            let count = Arc::new(AtomicUsize::new(0));
            while alive.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((mut stream, peer)) => {
                        if !peer.ip().is_loopback() || count.load(Ordering::Acquire) >= 32 {
                            continue;
                        }
                        count.fetch_add(1, Ordering::AcqRel);
                        let count = count.clone();
                        let expected = expected.clone();
                        let send = send.clone();
                        std::thread::spawn(move || {
                            let _ = connection(&mut stream, &expected, &send);
                            count.fetch_sub(1, Ordering::AcqRel);
                        });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(2))
                    }
                    Err(_) => break,
                }
            }
        });
        let directory = root.join("session-host/events");
        fs::create_dir_all(&directory)?;
        // Old instances cannot own live transports after their OS lock releases.
        // Their outboxes are not conversation history and are never replayed by
        // a new host instance; do not retain abandoned copies of tool answers.
        for entry in fs::read_dir(&directory)? {
            let path = entry?.path();
            if path.extension().is_some_and(|ext| ext == "jsonl")
                && path
                    .file_stem()
                    .and_then(|stem| stem.to_str())
                    .is_some_and(|stem| Uuid::parse_str(stem).is_ok())
            {
                fs::remove_file(path)?;
            }
        }
        let journal = OpenOptions::new()
            .create_new(true)
            .read(true)
            .append(true)
            .open(directory.join(format!("{}.jsonl", endpoint.instance)))?;
        save_endpoint(root, &endpoint)?;
        Ok(Self {
            runtime: Supervisor::new(root.join("sessions"), Arc::new(|| {})),
            control,
            endpoint,
            root: root.into(),
            _lock: lock,
            active,
            calls,
            backend: None,
            tools: HashMap::new(),
            receipts: HashMap::new(),
            seen: HashSet::new(),
            journal,
            journal_base: 0,
            stopped: false,
            backend_status: None,
            terminal_frames: TerminalFrameCache::default(),
        })
    }
    pub fn run(mut self, status: ServiceControl) -> Result<()> {
        let mut last_contact = Instant::now();
        while !self.stopped && !status.stop.load(Ordering::Acquire) {
            for mut update in self.runtime.drain_up_to(256) {
                // Conversation text is already journaled by Supervisor. Only controller
                // state transitions need replay through this durable, bounded-memory outbox.
                let keep = match &update {
                    RuntimeUpdate::Event(event) => matches!(
                        event.kind,
                        forkyard_agents::AgentEventKind::SessionStarted { .. }
                            | forkyard_agents::AgentEventKind::TurnStarted
                            | forkyard_agents::AgentEventKind::TurnFinished { .. }
                            | forkyard_agents::AgentEventKind::ToolStarted { .. }
                            | forkyard_agents::AgentEventKind::ToolFinished { .. }
                            | forkyard_agents::AgentEventKind::NeedsInput { .. }
                            | forkyard_agents::AgentEventKind::Error { .. }
                    ),
                    _ => true,
                };
                if keep {
                    if let RuntimeUpdate::Event(event) = &mut update {
                        event.raw = Value::Null;
                        match &mut event.kind {
                            forkyard_agents::AgentEventKind::ToolStarted { input, .. } => {
                                *input = Value::Null
                            }
                            forkyard_agents::AgentEventKind::ToolFinished { output, .. } => {
                                *output = Value::Null
                            }
                            _ => {}
                        }
                    }
                    serde_json::to_writer(&mut self.journal, &update)?;
                    self.journal.write_all(b"\n")?;
                }
            }
            self.journal.flush()?;
            while let Ok(call) = self.control.calls.try_recv() {
                self.tools.insert(
                    Uuid::new_v4(),
                    PendingTool {
                        call,
                        claimed: false,
                    },
                );
            }
            self.tools
                .retain(|_, tool| tool.call.deadline > Instant::now());
            self.receipts.retain(|_, (created, receiver, result)| {
                if result.is_none() {
                    match receiver.try_recv() {
                        Ok(value) => *result = Some(value),
                        Err(mpsc::TryRecvError::Disconnected) => {
                            *result = Some(Err(ACKNOWLEDGEMENT_LOST.into()))
                        }
                        Err(mpsc::TryRecvError::Empty) => {}
                    }
                }
                created.elapsed() < Duration::from_secs(120)
            });
            for _ in 0..64 {
                let Ok(call) = self.calls.try_recv() else {
                    break;
                };
                last_contact = Instant::now();
                let result = if call.deadline <= Instant::now() {
                    Err("Host request expired before execution".into())
                } else {
                    self.execute(call.request).map_err(|e| format!("{e:#}"))
                };
                let _ = call.reply.send(result);
            }
            if let Ok(mut state) = status.status.lock() {
                if let Some((received, value)) = &self.backend_status
                    && received.elapsed() < Duration::from_secs(1)
                {
                    *state = value.clone();
                } else {
                    state.running = self.runtime.running_sessions().len();
                    state.working = self
                        .runtime
                        .running_sessions()
                        .iter()
                        .filter(|id| {
                            self.runtime.chat_state(**id).is_some_and(|s| {
                                s.phase == forkyard_protocol::agent::ChatPhase::Working
                            })
                        })
                        .count();
                    state.attention = self.tools.len();
                    state.clients = 0;
                    state.error = Some("Backend disconnected; sessions remain running".into());
                }
            }
            // A missed heartbeat alone does not mean the backend is gone.
            // It owns workspace.lock from before it attaches until it exits.
            if let Some(_viewers) = status.idle_preview(&self.root, &mut last_contact)
                && let Ok(_workspace) = Store::new(self.root.join("workspace.json")).acquire_lock()
                && self.runtime.running_sessions().is_empty()
                && !self.runtime.shells.values().any(|shell| shell.is_alive())
                && self.tools.is_empty()
                && self
                    .receipts
                    .values()
                    .all(|(_, _, result)| result.is_some())
                && self.journal.metadata().is_ok_and(|m| m.len() == 0)
            {
                drop(self);
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        // Release the workspace controller too, without waiting on a controller
        // that may itself be waiting for this host's shutdown acknowledgement.
        if let Ok(endpoint) = forkyard_protocol::backend::connection::read_endpoint(&self.root)
            && let Ok(mut stream) =
                TcpStream::connect_timeout(&endpoint.address, Duration::from_millis(200))
        {
            let _ = stream.set_write_timeout(Some(Duration::from_millis(200)));
            let _ = write_frame(
                &mut stream,
                &forkyard_protocol::backend::Request {
                    protocol: forkyard_protocol::backend::VERSION,
                    instance: endpoint.instance,
                    token: endpoint.token,
                    client: Uuid::new_v4(),
                    id: Uuid::new_v4(),
                    command: forkyard_protocol::backend::Command::Detach,
                },
            );
        }
        for id in self.runtime.running_sessions() {
            self.runtime.stop(id)?;
        }
        self.runtime.stop_shells();
        Ok(())
    }
    fn execute(&mut self, request: Request) -> Result<Reply> {
        let command = request.command;
        if !matches!(command, Command::Ping | Command::Attach | Command::Shutdown) {
            ensure!(
                self.backend == Some(request.backend),
                "Backend attachment changed; reconnect before continuing"
            );
        }
        if !matches!(
            command,
            Command::Ping
                | Command::Poll { .. }
                | Command::History(_)
                | Command::Receipt(_)
                | Command::Tools
                | Command::Status(_)
        ) {
            ensure!(
                self.seen.len() < 1_000_000,
                "Host request ledger is full; schedule a host update"
            );
            ensure!(
                self.seen.insert(request.id),
                "Request already handled; mutation was not repeated"
            );
        }
        match command {
            Command::Ping => {}
            Command::Status(status) => self.backend_status = Some((Instant::now(), status)),
            Command::Attach => {
                if self.backend != Some(request.backend) {
                    self.seen.clear(); // Previous attachments are fenced before command execution.
                    self.tools.retain(|_, tool| {
                        if tool.claimed { let _ = tool.call.reply.send(Err("Backend restarted while handling this tool. Completion is uncertain; inspect state before retrying".into())); false } else { true }
                    });
                }
                self.backend = Some(request.backend);
            }
            Command::Poll {
                offset,
                terminals,
                sessions,
            } => {
                let mut states = HashMap::new();
                for id in sessions.into_iter().chain(self.runtime.running_sessions()) {
                    states.insert(
                        id,
                        State {
                            running: self.runtime.is_running(id),
                            chat: self.runtime.chat_state(id),
                            generation: self.runtime.chat_generation(id),
                            loading: self.runtime.history_is_loading(id),
                            input_reason: None,
                        },
                    );
                }
                let mut frames = vec![];
                for (shell, consoles) in [
                    (false, &self.runtime.consoles),
                    (true, &self.runtime.shells),
                ] {
                    for (id, console) in consoles {
                        let key = TerminalKey {
                            session: *id,
                            shell,
                        };
                        let state = console
                            .state
                            .lock()
                            .map_err(|_| anyhow::anyhow!("Terminal unavailable"))?;
                        let cursor = terminals.iter().find(|c| c.key == key);
                        let (frame, delta) =
                            self.terminal_frames
                                .capture(key, console.generation, &state, cursor);
                        frames.push(TerminalInfo {
                            key,
                            generation: console.generation,
                            alive: console.is_alive(),
                            // Only the backend knows which tabs ran a command.
                            busy: false,
                            process_id: console.process_id,
                            owner: None,
                            frame,
                            delta,
                        });
                    }
                }
                self.terminal_frames.retain(&frames);
                let length = self.journal.metadata()?.len();
                ensure!(
                    offset >= self.journal_base && offset <= self.journal_base + length,
                    "Invalid runtime checkpoint"
                );
                // The requested offset is the backend's atomically saved cursor.
                // Once caught up, reclaim the outbox while keeping logical offsets
                // monotonic across controller restarts in this host instance.
                if length > 0 && offset == self.journal_base + length {
                    self.journal.set_len(0)?;
                    self.journal_base = offset;
                }
                let mut reader = BufReader::new(self.journal.try_clone()?);
                reader.seek(SeekFrom::Start(offset - self.journal_base))?;
                let mut updates = vec![];
                let mut position = offset;
                for _ in 0..64 {
                    let mut line = String::new();
                    let count = reader.read_line(&mut line)?;
                    if count == 0 {
                        break;
                    }
                    position += count as u64;
                    updates.push((position, serde_json::from_str(&line)?));
                    if position - offset > 1024 * 1024 {
                        break;
                    }
                }
                return Ok(Reply::Snapshot(Box::new(Snapshot {
                    states,
                    terminals: frames,
                    updates,
                })));
            }
            Command::Start {
                id,
                plan,
                provider,
                directory,
            } => self.runtime.start(id, &plan, provider, directory)?,
            Command::Stop(id) => self.runtime.stop(id)?,
            Command::StartShell(id, cwd) => self.runtime.start_shell(id, &cwd)?,
            Command::StopShell(id) => self.runtime.stop_shell(id)?,
            Command::StopShells => self.runtime.stop_shells(),
            Command::PrepareHistory(id) => {
                return Ok(Reply::Value(json!(self.runtime.prepare_history(id)?)));
            }
            Command::RetryHistory(id) => self.runtime.retry_history(id),
            Command::History(id) => {
                return Ok(Reply::Value(serde_json::to_value(
                    self.runtime.history(id)?,
                )?));
            }
            Command::Notice(id, text) => self.runtime.record_notice(id, text)?,
            Command::DeleteHistory(id) => {
                return Ok(Reply::Value(json!(
                    self.runtime.delete_session_history(id)?
                )));
            }
            Command::Send(id, generation, text) => {
                self.check_generation(id, generation)?;
                self.runtime.send_message(id, &text)?;
            }
            Command::FollowUp(id, generation, text) => {
                self.check_generation(id, generation)?;
                ensure!(
                    self.receipts.len() < 256,
                    "Too many pending input acknowledgements"
                );
                let receipt = self.runtime.send_follow_up(id, &text)?;
                let key = Uuid::new_v4();
                self.receipts.insert(key, (Instant::now(), receipt, None));
                return Ok(Reply::Value(json!(key)));
            }
            Command::Receipt(id) => {
                return Ok(Reply::Value(serde_json::to_value(
                    &self
                        .receipts
                        .get(&id)
                        .context("Input receipt expired; delivery is uncertain")?
                        .2,
                )?));
            }
            Command::Interrupt(id, generation) => {
                self.check_generation(id, generation)?;
                self.runtime.interrupt(id)?;
            }
            Command::Respond(id, generation, request, response) => {
                self.check_generation(id, generation)?;
                self.runtime.respond(id, request, response)?;
            }
            Command::Write(key, generation, bytes) => {
                self.console(key, generation)?.write(&bytes)?
            }
            Command::Paste(key, generation, text, submit) => {
                self.console(key, generation)?.paste(&text, submit)?
            }
            Command::Resize(key, generation, rows, cols) => {
                self.console(key, generation)?.resize(rows, cols)?
            }
            Command::Authorize(id) => return Ok(Reply::Value(json!(self.control.authorize(id)))),
            Command::Revoke(id) => self.control.revoke(id),
            Command::Tools => {
                let mut calls = vec![];
                for (id, pending) in &mut self.tools {
                    if pending.claimed || pending.call.deadline <= Instant::now() {
                        continue;
                    }
                    pending.claimed = true;
                    calls.push(Tool {
                        id: *id,
                        actor: pending.call.actor,
                        name: pending.call.tool.clone(),
                        arguments: pending.call.arguments.clone(),
                        remaining_ms: pending
                            .call
                            .deadline
                            .saturating_duration_since(Instant::now())
                            .as_millis() as u64,
                    });
                }
                return Ok(Reply::Value(serde_json::to_value(calls)?));
            }
            Command::ToolReply(id, result) => {
                if let Some(pending) = self.tools.remove(&id) {
                    let _ = pending.call.reply.send(result);
                }
            }
            Command::Shutdown => self.stopped = true,
        }
        Ok(Reply::Value(Value::Null))
    }
    fn check_generation(&self, id: SessionId, generation: Option<Uuid>) -> Result<()> {
        ensure!(
            self.runtime.chat_generation(id).or_else(|| self
                .runtime
                .consoles
                .get(&id)
                .map(|c| c.generation))
                == generation,
            "Agent connection changed; input was not sent"
        );
        Ok(())
    }
    fn console(&mut self, key: TerminalKey, generation: Uuid) -> Result<&mut PtyConsole> {
        let map = if key.shell {
            &mut self.runtime.shells
        } else {
            &mut self.runtime.consoles
        };
        let console = map
            .get_mut(&key.session)
            .context("Terminal is unavailable")?;
        ensure!(
            console.generation == generation,
            "Terminal changed; input was not sent"
        );
        Ok(console)
    }
}
impl Drop for Host {
    fn drop(&mut self) {
        self.active.store(false, Ordering::Release);
        if Client::read(&self.root).is_ok_and(|client| client.instance() == self.endpoint.instance)
        {
            let _ = fs::remove_file(self.root.join("session-host/endpoint.json"));
        }
    }
}
fn connection(
    stream: &mut TcpStream,
    expected: &Endpoint,
    sender: &mpsc::SyncSender<Call>,
) -> Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    stream.set_write_timeout(Some(Duration::from_secs(5)))?;
    let request: Request = read_frame(stream)?;
    ensure!(
        request.protocol == VERSION
            && request.instance == expected.instance
            && request.token == expected.token,
        "Invalid session host capability"
    );
    let (reply, receive) = mpsc::sync_channel(1);
    sender
        .try_send(Call {
            request,
            reply,
            deadline: Instant::now() + Duration::from_secs(5),
        })
        .map_err(|_| anyhow::anyhow!("Session host is busy"))?;
    write_frame(stream, &receive.recv_timeout(Duration::from_secs(5))?)
}
