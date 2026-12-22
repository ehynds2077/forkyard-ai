//! The backend's side of the session host, which owns every agent and terminal.
//! Nothing here holds a process, so dropping it stops nothing.
use anyhow::Result;
use forkyard_agents::{AgentEvent, LaunchPlan};
use forkyard_core::{Provider, SessionId};
use forkyard_protocol::agent::ChatState;
use forkyard_protocol::agent::RuntimeUpdate;
use forkyard_protocol::host::*;
use forkyard_protocol::terminal::{TerminalCursor, TerminalKey, TerminalState};
use forkyard_protocol::tools::ControlCall;
use serde_json::Value;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};
use uuid::Uuid;

/// The sessions the host runs, as of the last poll.
pub struct Runtime {
    pub host: Client,
    /// Agent terminals.
    pub consoles: HashMap<SessionId, Terminal>,
    /// The terminals people opened beside an agent.
    pub shells: HashMap<SessionId, Terminal>,
    states: HashMap<SessionId, State>,
    checkpoint: u64,
    directory: PathBuf,
}
impl Runtime {
    /// `directory` is where each session keeps its history.
    pub fn new(directory: PathBuf, host: Client) -> Self {
        Self {
            host,
            consoles: HashMap::new(),
            shells: HashMap::new(),
            states: HashMap::new(),
            checkpoint: 0,
            directory,
        }
    }
    pub fn session_directory(&self, id: SessionId) -> PathBuf {
        self.directory.join(id.to_string())
    }
    /// A new folder for the files of one launch.
    pub fn run_directory(&self, id: SessionId) -> Result<PathBuf> {
        let path = self
            .session_directory(id)
            .join("runs")
            .join(Uuid::new_v4().to_string());
        std::fs::create_dir_all(&path)?;
        Ok(path)
    }
    pub fn helper(&self) -> Result<PathBuf> {
        // Tool definitions belong to the controller build. A compatible host
        // may be older and need not restart when backend tools are added.
        // The backend's immutable executable remains available after restart;
        // existing agents retain their own launch-time helper and host token.
        Ok(std::env::current_exe()?)
    }
    pub fn refresh(
        &mut self,
        offset: u64,
        mut sessions: Vec<SessionId>,
    ) -> Result<Vec<(u64, RuntimeUpdate)>> {
        let mut terminals = vec![];
        for (shell, consoles) in [(false, &self.consoles), (true, &self.shells)] {
            for (id, console) in consoles {
                if let Ok(state) = console.state.lock() {
                    terminals.push(TerminalCursor {
                        key: TerminalKey {
                            session: *id,
                            shell,
                        },
                        generation: console.generation,
                        revision: state.revision,
                        supports_deltas: true,
                    });
                }
            }
        }
        sessions.sort();
        sessions.dedup();
        let snapshot: Snapshot = self.host.call(Command::Poll {
            offset,
            terminals,
            sessions,
        })?;
        self.states = snapshot.states;
        self.checkpoint = offset;
        self.consoles.retain(|id, _| {
            snapshot
                .terminals
                .iter()
                .any(|t| !t.key.shell && t.key.session == *id)
        });
        self.shells.retain(|id, _| {
            snapshot
                .terminals
                .iter()
                .any(|t| t.key.shell && t.key.session == *id)
        });
        for terminal in snapshot.terminals {
            let consoles = if terminal.key.shell {
                &mut self.shells
            } else {
                &mut self.consoles
            };
            if consoles
                .get(&terminal.key.session)
                .is_none_or(|c| c.generation != terminal.generation)
            {
                consoles.insert(
                    terminal.key.session,
                    Terminal {
                        generation: terminal.generation,
                        process_id: terminal.process_id,
                        state: Arc::new(Mutex::new(TerminalState::new(30, 100))),
                        alive: false,
                        host: self.host.clone(),
                        key: terminal.key,
                    },
                );
            }
            let console = consoles.get_mut(&terminal.key.session).unwrap();
            console.alive = terminal.alive;
            if let Ok(mut state) = console.state.lock() {
                if let Some(frame) = terminal.frame {
                    frame.apply(&mut state);
                } else if let Some(delta) = terminal.delta {
                    delta.apply(&mut state);
                }
            }
        }
        Ok(snapshot.updates)
    }
    pub fn is_running(&self, id: SessionId) -> bool {
        self.states.get(&id).is_some_and(|s| s.running)
    }
    pub fn chat_state(&self, id: SessionId) -> Option<ChatState> {
        self.states.get(&id).and_then(|s| s.chat.clone())
    }
    pub fn chat_generation(&self, id: SessionId) -> Option<Uuid> {
        self.states.get(&id).and_then(|s| s.generation)
    }
    pub fn history_is_loading(&self, id: SessionId) -> bool {
        self.states.get(&id).is_some_and(|s| s.loading)
    }
    pub fn running_sessions(&self) -> Vec<SessionId> {
        self.states
            .iter()
            .filter(|(_, s)| s.running)
            .map(|(id, _)| *id)
            .collect()
    }
    pub fn prepare_history(&mut self, id: SessionId) -> Result<bool> {
        self.host.call(Command::PrepareHistory(id))
    }
    pub fn retry_history(&mut self, id: SessionId) {
        let _: Result<()> = self.host.call(Command::RetryHistory(id));
    }
    pub fn history(&mut self, id: SessionId) -> Result<Vec<AgentEvent>> {
        self.host.call(Command::History(id))
    }
    pub fn record_notice(&mut self, id: SessionId, text: String) -> Result<()> {
        self.host.call(Command::Notice(id, text))
    }
    pub fn delete_session_history(&mut self, id: SessionId) -> Result<bool> {
        self.host.call(Command::DeleteHistory(id))
    }
    pub fn start(
        &mut self,
        id: SessionId,
        plan: &LaunchPlan,
        provider: Option<Provider>,
        directory: PathBuf,
    ) -> Result<()> {
        self.host.call::<()>(Command::Start {
            id,
            plan: plan.clone(),
            provider,
            directory,
        })?;
        // Starting succeeded even if the following snapshot is unavailable.
        // Never turn a lost snapshot into a second launch attempt.
        self.states.insert(
            id,
            State {
                running: true,
                chat: None,
                generation: None,
                loading: false,
                input_reason: None,
            },
        );
        let _ = self.refresh(self.checkpoint, self.states.keys().copied().collect());
        Ok(())
    }
    pub fn start_shell(&mut self, id: SessionId, cwd: &Path) -> Result<()> {
        self.host.call::<()>(Command::StartShell(id, cwd.into()))?;
        let mut ids = self.states.keys().copied().collect::<Vec<_>>();
        ids.push(id);
        let _ = self.refresh(self.checkpoint, ids);
        Ok(())
    }
    pub fn stop(&mut self, id: SessionId) -> Result<()> {
        self.host.call(Command::Stop(id))
    }
    pub fn stop_shell(&mut self, id: SessionId) -> Result<()> {
        self.host.call(Command::StopShell(id))
    }
    pub fn stop_shells(&mut self) {
        let _: Result<()> = self.host.call(Command::StopShells);
    }
    pub fn send_message(&self, id: SessionId, text: &str) -> Result<()> {
        self.host.call(Command::Send(
            id,
            self.chat_generation(id)
                .or_else(|| self.consoles.get(&id).map(|c| c.generation)),
            text.into(),
        ))
    }
    pub fn interrupt(&self, id: SessionId) -> Result<()> {
        self.host
            .call(Command::Interrupt(id, self.chat_generation(id)))
    }
    pub fn respond(&self, id: SessionId, request: Value, result: Value) -> Result<()> {
        self.host.call(Command::Respond(
            id,
            self.chat_generation(id),
            request,
            result,
        ))
    }
    pub fn send_follow_up(
        &self,
        id: SessionId,
        text: &str,
    ) -> Result<mpsc::Receiver<Result<(), String>>> {
        let receipt: Uuid =
            self.host
                .call(Command::FollowUp(id, self.chat_generation(id), text.into()))?;
        let host = self.host.clone();
        // Dropping the sender without a result signals uncertain delivery.
        let (send, receive) = mpsc::channel();
        std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(90);
            while Instant::now() < deadline {
                match host.call::<Option<Result<(), String>>>(Command::Receipt(receipt)) {
                    // Not a rejection: sending it again could deliver it twice.
                    Ok(Some(Err(error))) if error == ACKNOWLEDGEMENT_LOST => return,
                    Ok(Some(result)) => {
                        let _ = send.send(result);
                        return;
                    }
                    Ok(None) => std::thread::sleep(Duration::from_millis(20)),
                    Err(_) => return,
                }
            }
        });
        Ok(receive)
    }
}

/// A copy of a terminal's screen. Its process belongs to the host.
pub struct Terminal {
    pub generation: Uuid,
    pub process_id: Option<u32>,
    pub state: Arc<Mutex<TerminalState>>,
    alive: bool,
    host: Client,
    key: TerminalKey,
}
impl Terminal {
    pub fn is_alive(&self) -> bool {
        self.alive
    }
    pub fn write(&self, bytes: &[u8]) -> Result<()> {
        self.host
            .call(Command::Write(self.key, self.generation, bytes.into()))
    }
    pub fn paste(&self, text: &str, submit: bool) -> Result<()> {
        self.host.call(Command::Paste(
            self.key,
            self.generation,
            text.into(),
            submit,
        ))
    }
    pub fn resize(&self, rows: u16, cols: u16) -> Result<()> {
        self.host
            .call(Command::Resize(self.key, self.generation, rows, cols))
    }
}

/// The tool calls that agents make through the host.
pub struct Control {
    host: Client,
    /// Where agents send their tool calls.
    pub address: String,
    pending_tools: Option<PendingTools>,
}
type PendingTools = (Uuid, mpsc::Receiver<Result<Vec<ControlCall>>>);
impl Control {
    pub fn new(host: Client) -> Self {
        Self {
            address: host.endpoint.control.clone(),
            host,
            pending_tools: None,
        }
    }
    pub fn authorize(&self, id: SessionId) -> Result<String> {
        self.host.call(Command::Authorize(id))
    }
    pub fn revoke(&self, id: SessionId) {
        let _: Result<()> = self.host.call(Command::Revoke(id));
    }
    pub fn drain(&mut self) -> Result<Vec<ControlCall>> {
        let result = match &self.pending_tools {
            Some((backend, receiver)) if *backend == self.host.backend => match receiver.try_recv()
            {
                Ok(result) => result,
                Err(mpsc::TryRecvError::Empty) => return Ok(vec![]),
                Err(mpsc::TryRecvError::Disconnected) => {
                    Err(anyhow::anyhow!("Session tool polling stopped"))
                }
            },
            _ => Ok(vec![]),
        };
        let (send, receive) = mpsc::channel();
        // Claim tools off the controller thread: a slow or empty tool query
        // must not delay terminal writes or screen snapshots. Keep just one
        // query in flight and discard results from a replaced attachment.
        self.pending_tools = Some((self.host.backend, receive));
        let host = self.host.clone();
        std::thread::spawn(move || {
            let _ = send.send(Self::fetch_tools(&host));
        });
        result
    }
    fn fetch_tools(host: &Client) -> Result<Vec<ControlCall>> {
        let requested = Instant::now();
        let calls: Vec<Tool> = host.call(Command::Tools)?;
        Ok(calls
            .into_iter()
            .map(|tool| {
                let (reply, receiver) = mpsc::channel();
                let host = host.clone();
                std::thread::spawn(move || {
                    if let Ok(result) =
                        receiver.recv_timeout(Duration::from_millis(tool.remaining_ms))
                    {
                        let _: Result<()> = host.call(Command::ToolReply(tool.id, result));
                    }
                });
                ControlCall {
                    deadline: requested + Duration::from_millis(tool.remaining_ms),
                    actor: tool.actor,
                    tool: tool.name,
                    arguments: tool.arguments,
                    reply,
                }
            })
            .collect())
    }
}

#[cfg(test)]
mod tests;
