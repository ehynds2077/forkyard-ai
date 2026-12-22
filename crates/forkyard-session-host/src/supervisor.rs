use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, mpsc},
};

use anyhow::{Context, Result, ensure};
use forkyard_agents::{AgentEvent, AgentEventKind, LaunchPlan, Transport};
use forkyard_core::{Provider, SessionId};

use crate::{EventLog, PtyConsole, codex::CodexSession, observer::start_observer};
use forkyard_protocol::{
    Wake,
    agent::{ChatState, RuntimeUpdate},
};

pub struct Supervisor {
    pub consoles: HashMap<SessionId, PtyConsole>,
    /// User-owned shells beside an agent, with independent input and lifecycle.
    pub shells: HashMap<SessionId, PtyConsole>,
    chats: HashMap<SessionId, CodexSession>,
    histories: HashMap<SessionId, Arc<Mutex<EventLog>>>,
    history_loads: HashMap<SessionId, std::thread::JoinHandle<Result<EventLog>>>,
    history_errors: HashMap<SessionId, String>,
    observers: HashMap<SessionId, Vec<std::thread::JoinHandle<()>>>,
    directory: PathBuf,
    wake: Wake,
    sender: mpsc::Sender<RuntimeUpdate>,
    receiver: mpsc::Receiver<RuntimeUpdate>,
}

impl Supervisor {
    pub fn new(directory: PathBuf, wake: Wake) -> Self {
        let (sender, receiver) = mpsc::channel();
        Self {
            consoles: HashMap::new(),
            shells: HashMap::new(),
            chats: HashMap::new(),
            histories: HashMap::new(),
            history_loads: HashMap::new(),
            history_errors: HashMap::new(),
            observers: HashMap::new(),
            directory,
            wake,
            sender,
            receiver,
        }
    }

    pub fn session_directory(&self, id: SessionId) -> PathBuf {
        self.directory.join(id.to_string())
    }

    pub fn run_directory(&self, id: SessionId) -> Result<PathBuf> {
        let path = self
            .session_directory(id)
            .join("runs")
            .join(uuid::Uuid::new_v4().to_string());
        std::fs::create_dir_all(&path)?;
        Ok(path)
    }

    /// Replay journals off the UI thread. Call again after the wake notification;
    /// a loading journal must finish before starting a writer or deleting it.
    pub fn prepare_history(&mut self, id: SessionId) -> Result<bool> {
        if self.histories.contains_key(&id) {
            return Ok(true);
        }
        if let Some(error) = self.history_errors.get(&id) {
            anyhow::bail!("{error}");
        }
        if let Some(loader) = self.history_loads.get(&id) {
            if !loader.is_finished() {
                return Ok(false);
            }
            let result = self
                .history_loads
                .remove(&id)
                .expect("history loader")
                .join()
                .unwrap_or_else(|_| Err(anyhow::anyhow!("History loader stopped unexpectedly")));
            match result {
                Ok(log) => {
                    self.histories.insert(id, Arc::new(Mutex::new(log)));
                    return Ok(true);
                }
                Err(error) => {
                    self.history_errors.insert(id, format!("{error:#}"));
                    return Err(error);
                }
            }
        }
        let directory = self.session_directory(id);
        let wake = self.wake.clone();
        self.history_loads.insert(
            id,
            std::thread::spawn(move || {
                let result = EventLog::open(&directory);
                wake();
                result
            }),
        );
        Ok(false)
    }

    pub fn history_is_loading(&self, id: SessionId) -> bool {
        self.history_loads.contains_key(&id)
    }

    /// An explicit reconnect may retry a read failure after its cause is fixed.
    pub fn retry_history(&mut self, id: SessionId) {
        self.history_errors.remove(&id);
    }

    fn log(&mut self, id: SessionId) -> Result<Arc<Mutex<EventLog>>> {
        if self.history_loads.contains_key(&id) || self.history_errors.contains_key(&id) {
            ensure!(
                self.prepare_history(id)?,
                "Session history is still loading"
            );
        }
        if !self.histories.contains_key(&id) {
            let log = EventLog::open(&self.session_directory(id))?;
            self.histories.insert(id, Arc::new(Mutex::new(log)));
        }
        Ok(self.histories[&id].clone())
    }

    pub fn history(&mut self, id: SessionId) -> Result<Vec<AgentEvent>> {
        if !self.prepare_history(id)? {
            return Ok(vec![]);
        }
        Ok(self
            .log(id)?
            .lock()
            .map_err(|_| anyhow::anyhow!("History unavailable"))?
            .events
            .clone())
    }

    pub fn start(
        &mut self,
        id: SessionId,
        plan: &LaunchPlan,
        provider: Option<Provider>,
        run_directory: PathBuf,
    ) -> Result<()> {
        ensure!(
            !self.is_running(id),
            "This session already has a running console"
        );
        let log = self.log(id)?;
        if let Transport::Codex { prompt, resume_id } | Transport::CodexTui { prompt, resume_id } =
            &plan.transport
        {
            self.consoles.remove(&id);
            let chat = CodexSession::spawn(
                id,
                plan,
                prompt.clone(),
                resume_id.clone(),
                log,
                self.sender.clone(),
                self.wake.clone(),
            )?;
            self.chats.insert(id, chat);
            return Ok(());
        }
        self.chats.remove(&id);
        let sender = self.sender.clone();
        let console = PtyConsole::spawn(
            plan,
            &self.session_directory(id).join("terminal.log"),
            self.wake.clone(),
            move |success| {
                let _ = sender.send(RuntimeUpdate::Exited(id, success));
            },
        )?;
        if let Some(provider) = provider {
            let observer = start_observer(
                id,
                provider,
                run_directory,
                console.alive.clone(),
                log,
                self.sender.clone(),
                self.wake.clone(),
            );
            self.observers.entry(id).or_default().push(observer);
        }
        self.consoles.insert(id, console);
        Ok(())
    }

    pub fn is_running(&self, id: SessionId) -> bool {
        self.consoles.get(&id).is_some_and(PtyConsole::is_alive)
            || self.chats.get(&id).is_some_and(CodexSession::is_alive)
    }
    pub fn chat_state(&self, id: SessionId) -> Option<ChatState> {
        self.chats.get(&id).map(CodexSession::state)
    }
    /// Distinguishes reused provider request IDs after a reconnect.
    pub fn chat_generation(&self, id: SessionId) -> Option<uuid::Uuid> {
        self.chats.get(&id).map(|chat| chat.generation)
    }
    pub fn start_shell(&mut self, id: SessionId, cwd: &Path) -> Result<()> {
        ensure!(
            !self.shells.get(&id).is_some_and(PtyConsole::is_alive),
            "Terminal is already running"
        );
        std::fs::create_dir_all(self.session_directory(id))?;
        let console = PtyConsole::spawn(
            &forkyard_agents::shell_plan(cwd),
            &self.session_directory(id).join("shell.log"),
            self.wake.clone(),
            |_| {},
        )?;
        self.shells.insert(id, console);
        Ok(())
    }
    pub fn stop_shell(&mut self, id: SessionId) -> Result<()> {
        if let Some(console) = self.shells.get_mut(&id) {
            console.stop()?;
        }
        Ok(())
    }
    pub fn stop_shells(&mut self) {
        for console in self.shells.values_mut() {
            let _ = console.stop();
        }
    }
    pub fn running_sessions(&self) -> Vec<SessionId> {
        let mut sessions = self
            .consoles
            .keys()
            .chain(self.chats.keys())
            .copied()
            .filter(|id| self.is_running(*id))
            .collect::<Vec<_>>();
        sessions.sort();
        sessions.dedup();
        sessions
    }
    pub fn interrupt(&self, id: SessionId) -> Result<()> {
        self.chats
            .get(&id)
            .ok_or_else(|| anyhow::anyhow!("This session uses Terminal"))?
            .interrupt()
    }
    pub fn respond(
        &self,
        id: SessionId,
        request: serde_json::Value,
        result: serde_json::Value,
    ) -> Result<()> {
        self.chats
            .get(&id)
            .ok_or_else(|| anyhow::anyhow!("Chat is not connected"))?
            .respond(request, result)
    }
    pub fn send_message(&self, id: SessionId, text: &str) -> Result<()> {
        if let Some(chat) = self.chats.get(&id) {
            return chat.send(text);
        }
        self.consoles
            .get(&id)
            .ok_or_else(|| anyhow::anyhow!("Session is not running"))?
            .paste(text, true)
    }
    /// Resolves only when Codex accepts the input. A closed receipt means the
    /// handoff is uncertain; an error is an explicit provider rejection.
    pub fn send_follow_up(
        &self,
        id: SessionId,
        text: &str,
    ) -> Result<mpsc::Receiver<std::result::Result<(), String>>> {
        self.chats
            .get(&id)
            .context("Codex is not connected")?
            .send_follow_up(text)
    }

    pub fn stop(&mut self, id: SessionId) -> Result<()> {
        if let Some(chat) = self.chats.get(&id) {
            chat.stop();
        }
        if let Some(console) = self.consoles.get_mut(&id) {
            console.stop()?;
        }
        Ok(())
    }
    pub fn drain(&mut self) -> Vec<RuntimeUpdate> {
        self.drain_up_to(usize::MAX)
    }

    /// Bound work per UI frame, while shutdown can still drain all queued events.
    pub fn drain_up_to(&mut self, limit: usize) -> Vec<RuntimeUpdate> {
        let mut updates = vec![];
        let incoming = self.receiver.try_iter().take(limit).collect::<Vec<_>>();
        if incoming.len() == limit {
            (self.wake)();
        }
        for update in incoming {
            match update {
                RuntimeUpdate::AttachTerminal(id, generation, plan) => {
                    if !self
                        .chats
                        .get(&id)
                        .is_some_and(|chat| chat.accepts_terminal(generation))
                    {
                        continue;
                    }
                    let sender = self.sender.clone();
                    match PtyConsole::spawn(
                        &plan,
                        &self.session_directory(id).join("terminal.log"),
                        self.wake.clone(),
                        move |_| {
                            let _ = sender.send(RuntimeUpdate::TerminalExited(id, generation));
                        },
                    ) {
                        Ok(console) => {
                            self.consoles.insert(id, console);
                        }
                        Err(error) => {
                            if let Some(chat) = self.chats.get(&id) {
                                chat.stop();
                            }
                            updates.push(RuntimeUpdate::Event(AgentEvent {
                                id: uuid::Uuid::new_v4().to_string(),
                                session_id: id,
                                kind: AgentEventKind::Error {
                                    message: format!("Attach Codex terminal: {error:#}"),
                                },
                                raw: serde_json::Value::Null,
                            }));
                        }
                    }
                }
                RuntimeUpdate::TerminalExited(id, generation) => {
                    if let Some(chat) = self.chats.get(&id)
                        && chat.generation == generation
                    {
                        chat.stop();
                    }
                }
                RuntimeUpdate::CodexExited(id, generation) => {
                    if self
                        .chats
                        .get(&id)
                        .is_none_or(|chat| chat.generation != generation)
                    {
                        continue;
                    }
                    if let Some(console) = self.consoles.get_mut(&id) {
                        let _ = console.stop();
                    }
                    updates.push(RuntimeUpdate::Exited(id, false));
                }
                _ => updates.push(update),
            }
        }
        updates
    }

    /// Wait without blocking the UI until consoles and observers stop writing.
    /// Only Forkyard's UUID-named history directory is removed; working folders stay intact.
    pub fn delete_session_history(&mut self, id: SessionId) -> Result<bool> {
        self.stop(id)?;
        self.stop_shell(id)?;
        if self.is_running(id)
            || self
                .history_loads
                .get(&id)
                .is_some_and(|loader| !loader.is_finished())
            || self.shells.get(&id).is_some_and(PtyConsole::is_alive)
            || self
                .observers
                .get(&id)
                .is_some_and(|threads| threads.iter().any(|t| !t.is_finished()))
        {
            return Ok(false);
        }
        if let Some(threads) = self.observers.remove(&id) {
            for thread in threads {
                let _ = thread.join();
            }
        }
        self.consoles.remove(&id);
        self.shells.remove(&id);
        self.chats.remove(&id);
        self.histories.remove(&id);
        if let Some(loader) = self.history_loads.remove(&id) {
            let _ = loader.join();
        }
        self.history_errors.remove(&id);
        match std::fs::remove_dir_all(self.session_directory(id)) {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(true),
            Err(error) => Err(error.into()),
        }
    }

    pub fn record_notice(&mut self, id: SessionId, message: String) -> Result<()> {
        self.log(id)?
            .lock()
            .map_err(|_| anyhow::anyhow!("History unavailable"))?
            .append(AgentEvent {
                id: format!("forkyard:{}", uuid::Uuid::new_v4()),
                session_id: id,
                kind: AgentEventKind::Notice { message },
                raw: serde_json::Value::Null,
            })?;
        Ok(())
    }

    pub fn root(&self) -> &Path {
        &self.directory
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn finish_loading(runtime: &mut Supervisor, id: SessionId) -> Result<()> {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !runtime.prepare_history(id)? {
            assert!(Instant::now() < deadline, "history never finished loading");
            std::thread::sleep(Duration::from_millis(1));
        }
        Ok(())
    }

    #[test]
    fn asynchronous_history_preserves_saved_events_and_allows_appending() {
        let directory = tempfile::tempdir().unwrap();
        let id = SessionId::new_v4();
        let mut runtime = Supervisor::new(directory.path().into(), Arc::new(|| {}));
        let mut log = EventLog::open(&runtime.session_directory(id)).unwrap();
        log.append(AgentEvent {
            id: "saved".into(),
            session_id: id,
            kind: AgentEventKind::Notice {
                message: "Saved conversation".into(),
            },
            raw: serde_json::Value::Null,
        })
        .unwrap();
        assert!(!runtime.prepare_history(id).unwrap());
        finish_loading(&mut runtime, id).unwrap();
        runtime.record_notice(id, "New event".into()).unwrap();
        let history = runtime.history(id).unwrap();
        assert_eq!(history.len(), 2);
        assert_eq!(history[0].id, "saved");
        assert_eq!(
            EventLog::open(&runtime.session_directory(id))
                .unwrap()
                .events
                .len(),
            2
        );
    }

    #[test]
    fn pending_history_does_not_block_reads_or_race_deletion() {
        let directory = tempfile::tempdir().unwrap();
        let id = SessionId::new_v4();
        let mut runtime = Supervisor::new(directory.path().into(), Arc::new(|| {}));
        let path = runtime.session_directory(id);
        let (release, wait) = mpsc::channel();
        runtime.history_loads.insert(
            id,
            std::thread::spawn(move || {
                wait.recv().unwrap();
                EventLog::open(&path)
            }),
        );
        assert!(!runtime.prepare_history(id).unwrap());
        assert!(runtime.history(id).unwrap().is_empty());
        assert!(!runtime.delete_session_history(id).unwrap());
        release.send(()).unwrap();
        finish_loading(&mut runtime, id).unwrap();
        assert!(runtime.delete_session_history(id).unwrap());
        assert!(!runtime.session_directory(id).exists());
    }

    #[test]
    fn malformed_history_is_reported_without_replaying_or_overwriting_it() {
        let directory = tempfile::tempdir().unwrap();
        let id = SessionId::new_v4();
        let mut runtime = Supervisor::new(directory.path().into(), Arc::new(|| {}));
        std::fs::create_dir_all(runtime.session_directory(id)).unwrap();
        let path = runtime.session_directory(id).join("events.jsonl");
        std::fs::write(&path, "invalid JSON\n").unwrap();
        assert!(finish_loading(&mut runtime, id).is_err());
        assert!(runtime.history(id).is_err());
        assert!(!runtime.history_is_loading(id));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "invalid JSON\n");
        std::fs::write(path, "").unwrap();
        runtime.retry_history(id);
        finish_loading(&mut runtime, id).unwrap();
        assert!(runtime.history(id).unwrap().is_empty());
    }

    #[test]
    fn frame_batches_preserve_event_order_and_wake_for_remaining_work() {
        let directory = tempfile::tempdir().unwrap();
        let (wake, woke) = mpsc::channel();
        let mut runtime = Supervisor::new(
            directory.path().into(),
            Arc::new(move || {
                wake.send(()).unwrap();
            }),
        );
        let ids = (0..40).map(|_| SessionId::new_v4()).collect::<Vec<_>>();
        for id in &ids {
            runtime.sender.send(RuntimeUpdate::Ready(*id)).unwrap();
        }
        let first = runtime.drain_up_to(16);
        assert_eq!(first.len(), 16);
        woke.try_recv().unwrap();
        let remaining = runtime.drain();
        let actual = first
            .into_iter()
            .chain(remaining)
            .map(|update| {
                let RuntimeUpdate::Ready(id) = update else {
                    panic!("unexpected update")
                };
                id
            })
            .collect::<Vec<_>>();
        assert_eq!(actual, ids);
    }
}
