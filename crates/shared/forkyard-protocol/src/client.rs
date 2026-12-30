//! GUI-side cache and command client. Dropping this object only disconnects a viewer.
mod changes;
mod terminal_input;
use crate::{
    Wake, activity,
    agent::ChatState,
    backend::{connection, *},
    terminal::{ConsoleView, TerminalCursor, TerminalKey, TerminalState},
};
use anyhow::{Context, Result, ensure};
use changes::Changes;
use forkyard_core::{AgentPreset, ProjectId, Provider, SessionId, Workspace};
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
use terminal_input::TerminalInput;
pub use terminal_input::{BackendDisconnected, TerminalInputNotice};
use uuid::Uuid;

#[derive(Clone)]
pub struct Rpc {
    pub id: Uuid,
    root: PathBuf,
    endpoint: Arc<Mutex<Endpoint>>,
    online: Arc<AtomicBool>,
}
impl Rpc {
    pub fn call<T: DeserializeOwned>(&self, command: Command) -> Result<T> {
        ensure!(
            self.online.load(Ordering::Acquire),
            "Backend disconnected. Wait for it to reconnect before making changes"
        );
        let endpoint = self
            .endpoint
            .lock()
            .map_err(|_| anyhow::anyhow!("Backend unavailable"))?
            .clone();
        let response=connection::exchange_typed(&endpoint,self.id,Uuid::new_v4(),command)
            .context("Connection interrupted. Check the current state before retrying; the command may have completed")?;
        response.result.map_err(anyhow::Error::msg)
    }
    pub fn connected(&self) -> bool {
        self.online.load(Ordering::Acquire)
    }
    fn watch(
        &self,
        sessions: Vec<SessionId>,
        terminals: Vec<TerminalCursor>,
        workspace: Option<WorkspaceVersion>,
    ) -> Result<Snapshot> {
        let endpoint = connection::read_endpoint(&self.root)?;
        let response = connection::exchange_typed(
            &endpoint,
            self.id,
            Uuid::new_v4(),
            Command::Watch {
                sessions,
                terminals,
                workspace,
            },
        )?;
        response.result.map_err(anyhow::Error::msg)
    }
}
#[derive(Default)]
struct Subscriptions {
    sessions: HashMap<SessionId, Instant>,
    terminals: HashMap<TerminalKey, (Instant, TerminalCursor)>,
}
type Watches = Arc<Mutex<Subscriptions>>;

pub struct Client {
    pub workspace: Workspace,
    pub runtime: RemoteRuntime,
    pub notice: Option<String>,
    pub terminal_notice: Option<TerminalInputNotice>,
    pub opened: Vec<SessionId>,
    pub data_root: PathBuf,
    pub connection_error: Option<String>,
    pub backend_pid: u32,
    pub backend_version: String,
    pub companion_enabled: bool,
    pub pairing: PairingStatus,
    /// Window captures the backend asked this viewer to perform.
    pub screenshots: Vec<ScreenshotRequest>,
    rpc: Rpc,
    updates: Arc<Mutex<Option<Result<Snapshot, String>>>>,
    stop: Arc<AtomicBool>,
    default_worktree: bool,
    default_provider: Option<Provider>,
    default_preset: Option<String>,
    agent_presets: Vec<AgentPreset>,
    revision: u64,
    instance: Uuid,
    last_notice: Option<String>,
}
impl Client {
    pub fn connect(root: PathBuf, endpoint: Endpoint, wake: Wake) -> Result<Self> {
        let rpc = Rpc {
            id: Uuid::new_v4(),
            root: root.clone(),
            endpoint: Arc::new(Mutex::new(endpoint)),
            online: Arc::new(AtomicBool::new(true)),
        };
        let snapshot = rpc.watch(vec![], vec![], None)?;
        let mut known = held_workspace(&snapshot);
        let watches = Watches::default();
        let updates = Arc::new(Mutex::new(None));
        let stop = Arc::new(AtomicBool::new(false));
        let (refresh, refreshed) = mpsc::sync_channel(1);
        let input = TerminalInput::start(rpc.clone(), refresh, wake.clone(), stop.clone());
        let mut client = Self {
            workspace: Workspace::default(),
            runtime: RemoteRuntime::new(rpc.clone(), watches.clone(), input),
            notice: None,
            terminal_notice: None,
            opened: vec![],
            data_root: root,
            connection_error: None,
            backend_pid: 0,
            backend_version: String::new(),
            companion_enabled: false,
            pairing: PairingStatus::Closed,
            screenshots: vec![],
            rpc: rpc.clone(),
            updates: updates.clone(),
            stop: stop.clone(),
            default_worktree: true,
            default_provider: None,
            default_preset: None,
            agent_presets: vec![],
            revision: 0,
            instance: snapshot.instance,
            last_notice: None,
        };
        client.apply(snapshot);
        std::thread::spawn(move || {
            let history_interval = Duration::from_millis(150);
            let mut last_history = Instant::now() - history_interval;
            let mut changes = Changes::default();
            while !stop.load(Ordering::Acquire) {
                let refresh_started = Instant::now();
                let (mut sessions, terminals) = subscriptions(&watches);
                let interval = if terminals.is_empty() {
                    Duration::from_millis(150)
                } else {
                    Duration::from_millis(16)
                };
                // A visible terminal should not cause full chat histories to be
                // fetched at terminal refresh frequency.
                if last_history.elapsed() < history_interval {
                    sessions.clear();
                } else {
                    last_history = Instant::now();
                }
                let result = rpc
                    .watch(sessions, terminals, known)
                    .map_err(|e| format!("{e:#}"));
                if result.is_err() {
                    rpc.online.store(false, Ordering::Release);
                }
                if let Ok(snapshot) = &result
                    && let Some(version) = held_workspace(snapshot)
                {
                    known = Some(version);
                }
                let changed = changes.observe(&result);
                if let Ok(mut slot) = updates.lock() {
                    let mut result = result;
                    match (&mut result, slot.take()) {
                        (Ok(next), Some(Ok(previous))) if previous.instance == next.instance => {
                            for (id, history) in previous.histories {
                                next.histories.entry(id).or_insert(history);
                            }
                            // The viewer has not taken the workspace this reply
                            // leaves out, because it arrived in the one replaced.
                            if next.workspace.is_none() {
                                next.workspace = previous.workspace;
                            }
                        }
                        // An error replaces a workspace the viewer has not
                        // taken, so ask for it again.
                        (Err(_), Some(Ok(previous))) if previous.workspace.is_some() => {
                            known = None;
                        }
                        _ => {}
                    }
                    *slot = Some(result);
                }
                // Repainting for identical replies kept idle windows drawing at
                // the display rate. Viewers still take the latest reply on their
                // next frame, whatever causes it.
                if changed {
                    wake();
                }
                // Input acknowledgements and newly visible terminals wake this
                // immediately, instead of waiting for the next polling interval.
                // Count request/decoding time toward the frame interval too.
                let _ = refreshed.recv_timeout(interval.saturating_sub(refresh_started.elapsed()));
            }
        });
        Ok(client)
    }
    pub fn rpc(&self) -> Rpc {
        self.rpc.clone()
    }
    pub fn connected(&self) -> bool {
        self.rpc.connected() && self.connection_error.is_none()
    }
    pub fn poll(&mut self) {
        let update = self.updates.lock().ok().and_then(|mut u| u.take());
        match update {
            Some(Ok(snapshot)) => self.apply(snapshot),
            Some(Err(error)) => self.connection_error = Some(error),
            None => {}
        }
        if self.runtime.input.take_error().is_some() {
            for console in self
                .runtime
                .consoles
                .values_mut()
                .chain(self.runtime.shells.values_mut())
            {
                console.size = (0, 0);
            }
        }
        self.terminal_notice = self.runtime.input.notice();
        if let Some(notice) = &self.terminal_notice
            && let Some((key, Some(generation))) = notice.target
        {
            let consoles = if key.shell {
                &self.runtime.shells
            } else {
                &self.runtime.consoles
            };
            // A fresh live console has replaced the one whose input failed.
            if self.connected()
                && consoles
                    .get(&key.session)
                    .is_some_and(|console| console.is_alive() && console.generation != generation)
            {
                self.runtime.input.clear_notice(notice.id);
                self.terminal_notice = None;
            }
        }
    }
    fn apply(&mut self, snapshot: Snapshot) {
        if snapshot.instance == self.instance && snapshot.revision < self.revision {
            return;
        }
        if snapshot.instance != self.instance {
            self.runtime.consoles.clear();
            self.runtime.shells.clear();
            self.runtime.histories.clear();
            if let Ok(mut watches) = self.runtime.watches.lock() {
                watches.terminals.clear();
            }
        }
        if let Ok(endpoint) = connection::read_endpoint(&self.data_root)
            && endpoint.instance == snapshot.instance
            && let Ok(mut current) = self.rpc.endpoint.lock()
        {
            *current = endpoint;
            self.rpc.online.store(true, Ordering::Release);
        }
        self.instance = snapshot.instance;
        self.revision = snapshot.revision;
        self.connection_error = None;
        self.backend_pid = snapshot.pid;
        self.backend_version = snapshot.version;
        if let Some(workspace) = snapshot.workspace {
            self.workspace = workspace;
        }
        self.default_worktree = snapshot.default_worktree;
        self.default_provider = snapshot.default_provider;
        self.default_preset = snapshot.default_preset;
        self.agent_presets = snapshot.agent_presets;
        self.companion_enabled = snapshot.companion_enabled;
        self.screenshots = snapshot.screenshots;
        self.pairing = serde_json::from_value(snapshot.pairing).unwrap_or(PairingStatus::Closed);
        if snapshot.notice != self.last_notice {
            self.notice = snapshot.notice.clone();
            self.last_notice = snapshot.notice;
        }
        self.runtime.sessions = snapshot.sessions;
        self.runtime.histories.extend(snapshot.histories);
        let keys: Vec<_> = snapshot.terminals.iter().map(|t| t.key).collect();
        self.runtime.consoles.retain(|id, _| {
            keys.contains(&TerminalKey {
                session: *id,
                shell: false,
            })
        });
        self.runtime.shells.retain(|id, _| {
            keys.contains(&TerminalKey {
                session: *id,
                shell: true,
            })
        });
        for terminal in snapshot.terminals {
            let map = if terminal.key.shell {
                &mut self.runtime.shells
            } else {
                &mut self.runtime.consoles
            };
            let console = map.entry(terminal.key.session).or_insert_with(|| {
                RemoteConsole::new(
                    terminal.key,
                    terminal.generation,
                    self.rpc.clone(),
                    self.runtime.watches.clone(),
                    self.runtime.input.clone(),
                )
            });
            if console.generation != terminal.generation {
                *console = RemoteConsole::new(
                    terminal.key,
                    terminal.generation,
                    self.rpc.clone(),
                    self.runtime.watches.clone(),
                    self.runtime.input.clone(),
                );
            }
            console.alive = terminal.alive;
            console.busy = terminal.busy;
            console.owner = terminal.owner;
            console.process_id = terminal.process_id;
            if let Ok(mut state) = console.state.lock() {
                if let Some(frame) = terminal.frame {
                    frame.apply(&mut state);
                    console.revision = state.revision;
                } else if let Some(delta) = terminal.delta
                    && delta.apply(&mut state)
                {
                    console.revision = state.revision;
                }
            }
        }
    }
    fn command<T: DeserializeOwned>(&mut self, command: Command) -> Result<T> {
        let value = self.rpc.call(command)?;
        let (sessions, terminals) = subscriptions(&self.runtime.watches);
        // A failed refresh must not turn an acknowledged mutation into an apparent failure.
        // The command probably changed the workspace, so fetch it whole.
        match self.rpc.watch(sessions, terminals, None) {
            Ok(snapshot) => self.apply(snapshot),
            Err(e) => self.connection_error = Some(format!("{e:#}")),
        }
        Ok(value)
    }
    pub fn add_project(
        &mut self,
        path: &Path,
        name: &str,
        base_branch: Option<String>,
    ) -> Result<ProjectId> {
        self.command(Command::AddProject {
            path: path.into(),
            name: name.into(),
            base_branch,
        })
    }
    /// Make the folder `path` with a new Git repository, and add it as a project.
    pub fn create_project(&mut self, path: &Path, name: &str) -> Result<ProjectId> {
        self.command(Command::CreateProject {
            path: path.into(),
            name: name.into(),
        })
    }
    pub fn ensure_manager_project(&mut self) -> Result<ProjectId> {
        self.command(Command::EnsureManagerProject)
    }
    pub fn add_folder(&mut self, project: ProjectId, path: &Path) -> Result<()> {
        self.command(Command::AddFolder {
            project,
            path: path.into(),
        })
    }
    pub fn set_project_branches(
        &mut self,
        project: ProjectId,
        default: &str,
        favorites: &[String],
    ) -> Result<()> {
        self.command(Command::ProjectBranches {
            project,
            default: default.into(),
            favorites: favorites.into(),
        })
    }
    pub fn set_project_active(&mut self, project: ProjectId, active: bool) -> Result<()> {
        self.command(Command::ProjectActive { project, active })
    }
    pub fn rename_project(&mut self, project: ProjectId, name: &str) -> Result<()> {
        self.command(Command::RenameProject {
            project,
            name: name.into(),
        })
    }
    pub fn set_project_icon(
        &mut self,
        project: ProjectId,
        icon: crate::backend::NewProjectIcon,
    ) -> Result<()> {
        self.command(Command::SetProjectIcon { project, icon })
    }
    pub fn delete_project(&mut self, project: ProjectId, worktrees: Vec<PathBuf>) -> Result<()> {
        self.command(Command::DeleteProject { project, worktrees })
    }
    pub fn configure_merge_agent(
        &mut self,
        project: ProjectId,
        settings: forkyard_core::MergeAgentSettings,
    ) -> Result<()> {
        self.command(Command::ConfigureMergeAgent { project, settings })
    }
    pub fn set_merge_target(&mut self, project: ProjectId, branch: &str) -> Result<()> {
        self.command(Command::MergeTarget {
            project,
            branch: branch.into(),
        })
    }
    pub fn enqueue_merge(&mut self, id: SessionId) -> Result<()> {
        self.command(Command::EnqueueMerge(id))
    }
    pub fn retry_merge(&mut self, id: forkyard_core::IntegrationId) -> Result<()> {
        self.command(Command::RetryMerge(id))
    }
    pub fn dismiss_merge(&mut self, id: forkyard_core::IntegrationId) -> Result<()> {
        self.command(Command::DismissMerge(id))
    }
    pub fn create_session(&mut self, request: SessionRequest) -> Result<SessionId> {
        let id = self.command(Command::CreateSession(request))?;
        self.opened.push(id);
        Ok(id)
    }
    pub fn import_conversation(
        &mut self,
        conversation: &forkyard_agents::SavedConversation,
        home: &Path,
    ) -> Result<SessionId> {
        self.command(Command::ImportConversation {
            conversation: conversation.clone(),
            home: home.into(),
        })
    }
    pub fn start_session(&mut self, id: SessionId) -> Result<()> {
        self.command(Command::Start(id))
    }
    pub fn stop_session(&mut self, id: SessionId) -> Result<()> {
        self.command(Command::Stop(id))
    }
    pub fn new_terminal(&mut self, id: SessionId) -> Result<Uuid> {
        self.command(Command::NewTerminal(id))
    }
    pub fn start_terminal(&mut self, session: SessionId, terminal: Uuid) -> Result<()> {
        self.command(Command::StartTerminal { session, terminal })
    }
    pub fn close_terminal(&mut self, session: SessionId, terminal: Uuid) -> Result<()> {
        self.command(Command::CloseTerminal { session, terminal })
    }
    pub fn open_shell(&mut self, id: SessionId) -> Result<()> {
        self.command(Command::OpenShell(id))
    }
    pub fn rename_session(&mut self, session: SessionId, title: &str) -> Result<()> {
        self.command(Command::Rename {
            session,
            title: title.into(),
        })
    }
    pub fn set_session_paused(&mut self, session: SessionId, paused: bool) -> Result<()> {
        self.command(Command::Pause { session, paused })
    }
    pub fn mark_session_seen(&mut self, session: SessionId) -> Result<()> {
        self.command(Command::MarkSeen(session))
    }
    pub fn archive_session(&mut self, id: SessionId) -> Result<()> {
        self.command(Command::BeginArchive(id))
    }
    pub fn cancel_archive(&mut self, id: SessionId) -> Result<()> {
        self.command(Command::CancelArchive(id))
    }
    pub fn restore_session(&mut self, id: SessionId) -> Result<()> {
        self.command(Command::Restore(id))
    }
    pub fn delete_session(&mut self, id: SessionId) -> Result<()> {
        self.command(Command::Delete(id))
    }
    pub fn delete_session_and_worktrees(
        &mut self,
        session: SessionId,
        worktrees: Vec<PathBuf>,
    ) -> Result<()> {
        self.command(Command::DeleteSessionAndWorktrees { session, worktrees })
    }
    pub fn send_message(&mut self, session: SessionId, text: &str) -> Result<()> {
        self.command(Command::Send {
            session,
            text: text.into(),
            generation: self.runtime.chat_generation(session),
        })
    }
    pub fn answer_question(&mut self, question: Uuid, text: String) -> Result<()> {
        self.command(Command::Answer { question, text })
    }
    pub fn dismiss_question(&mut self, session: SessionId, question: Uuid) -> Result<()> {
        self.command(Command::DismissQuestion { session, question })
    }
    pub fn add_todo(
        &mut self,
        owner: forkyard_core::TodoOwner,
        kind: forkyard_core::TodoKind,
        title: &str,
        details: &str,
        images: Vec<NewTodoImage>,
    ) -> Result<Uuid> {
        self.command(Command::AddTodo {
            owner,
            kind,
            title: title.into(),
            details: details.into(),
            images,
            section: None,
        })
    }
    /// Add a todo under a section of a list, after what is filed there.
    pub fn add_todo_to_section(
        &mut self,
        owner: forkyard_core::TodoOwner,
        section: Uuid,
        title: &str,
    ) -> Result<Uuid> {
        self.command(Command::AddTodo {
            owner,
            kind: forkyard_core::TodoKind::Todo,
            title: title.into(),
            details: String::new(),
            images: vec![],
            section: Some(section),
        })
    }
    /// File a todo or a note under a section of its list, or under none, in
    /// front of another item filed there or after them all.
    pub fn place_todo(
        &mut self,
        todo: Uuid,
        section: Option<Uuid>,
        before: Option<Uuid>,
    ) -> Result<()> {
        self.command(Command::PlaceTodo {
            todo,
            section,
            before,
        })
    }
    pub fn add_todo_section(
        &mut self,
        owner: forkyard_core::TodoOwner,
        name: &str,
    ) -> Result<Uuid> {
        self.command(Command::AddTodoSection {
            owner,
            name: name.into(),
        })
    }
    pub fn rename_todo_section(&mut self, section: Uuid, name: &str) -> Result<()> {
        self.command(Command::RenameTodoSection {
            section,
            name: name.into(),
        })
    }
    pub fn move_todo_section(&mut self, section: Uuid, before: Option<Uuid>) -> Result<()> {
        self.command(Command::MoveTodoSection { section, before })
    }
    /// Take a section off its list. What was filed under it stays on the list.
    pub fn delete_todo_section(&mut self, section: Uuid) -> Result<()> {
        self.command(Command::DeleteTodoSection(section))
    }
    pub fn edit_todo(
        &mut self,
        todo: Uuid,
        title: &str,
        details: &str,
        images: TodoImageChanges,
    ) -> Result<()> {
        self.command(Command::EditTodo {
            todo,
            title: title.into(),
            details: details.into(),
            images,
        })
    }
    pub fn move_todo(&mut self, todo: Uuid, before: Option<Uuid>) -> Result<()> {
        self.command(Command::MoveTodo { todo, before })
    }
    pub fn complete_todo(&mut self, todo: Uuid, done: bool) -> Result<()> {
        self.command(Command::CompleteTodo { todo, done })
    }
    pub fn delete_todo(&mut self, todo: Uuid) -> Result<()> {
        self.command(Command::DeleteTodo(todo))
    }
    /// Move a todo from its project's list to a session's, and send the
    /// session's agent `text` about it.
    pub fn assign_todo(&mut self, todo: Uuid, session: SessionId, text: &str) -> Result<()> {
        self.command(Command::AssignTodo {
            todo,
            session,
            text: text.into(),
            generation: self.runtime.chat_generation(session),
        })
    }
    pub fn set_project_commands(
        &mut self,
        project: ProjectId,
        commands: &[forkyard_core::ProjectCommand],
        default: Option<Uuid>,
    ) -> Result<()> {
        self.command(Command::ProjectCommands {
            project,
            commands: commands.into(),
            default,
        })
    }
    /// Run a project command in a terminal tab of the session, and return the tab.
    pub fn workflow(&mut self, change: forkyard_core::workflow::Change) -> Result<()> {
        self.command(Command::Workflow(Box::new(change)))
    }
    pub fn run_command(&mut self, session: SessionId, command: Uuid) -> Result<Uuid> {
        self.command(Command::RunCommand { session, command })
    }
    pub fn default_worktree(&self) -> bool {
        self.default_worktree
    }
    pub fn default_provider(&self) -> Option<Provider> {
        self.default_provider
    }
    pub fn set_default_worktree(&mut self, value: bool) -> Result<()> {
        self.command(Command::DefaultWorktree(value))
    }
    /// Agents saved with a model and effort, in the order they are offered.
    pub fn agent_presets(&self) -> &[AgentPreset] {
        &self.agent_presets
    }
    /// The saved preset new sessions start with, in place of a bare agent.
    pub fn default_preset(&self) -> Option<&AgentPreset> {
        let name = self.default_preset.as_ref()?;
        self.agent_presets.iter().find(|p| p.name == *name)
    }
    pub fn set_agent_presets(&mut self, presets: Vec<AgentPreset>) -> Result<()> {
        self.command(Command::AgentPresets(presets))
    }
    /// Prefer an agent, or a saved preset by name: its agent is then the
    /// preferred one.
    pub fn set_session_defaults(
        &mut self,
        provider: Option<Provider>,
        preset: Option<&str>,
        worktree: Option<bool>,
    ) -> Result<()> {
        self.command(Command::SessionDefaults {
            provider,
            preset: preset.map(str::to_owned),
            worktree,
        })
    }
    pub fn set_instructions(
        &mut self,
        id: &str,
        previous: &str,
        text: &str,
    ) -> Result<instructions::Editable> {
        self.command(Command::SetInstructions {
            id: id.into(),
            previous: previous.into(),
            text: text.into(),
        })
    }
    pub fn set_guide_page(
        &mut self,
        name: &str,
        previous: Option<&guide::Content>,
        content: Option<&guide::Content>,
    ) -> Result<Vec<guide::Page>> {
        self.command(Command::SetGuidePage {
            name: name.into(),
            previous: previous.cloned(),
            content: content.cloned(),
        })
    }
    pub fn enable_companion_lan(&mut self) -> Result<()> {
        self.command(Command::EnableCompanion)
    }
    pub fn begin_pairing(&mut self) -> Result<()> {
        self.command(Command::BeginPairing)
    }
    pub fn cancel_pairing(&mut self) -> Result<()> {
        self.command(Command::CancelPairing)
    }
    pub fn is_stopping(&self, id: SessionId) -> bool {
        self.runtime.sessions.get(&id).is_some_and(|s| s.stopping)
    }
    pub fn is_starting(&self, id: SessionId) -> bool {
        self.runtime.sessions.get(&id).is_some_and(|s| s.starting)
    }
    pub fn is_reconnecting(&self, id: SessionId) -> bool {
        self.runtime
            .sessions
            .get(&id)
            .is_some_and(|s| s.reconnecting)
    }
    pub fn can_pause_session(&self, id: SessionId) -> bool {
        self.workspace
            .session(id)
            .is_ok_and(|s| activity::eligible(s) && !s.paused && !self.activity(s).working)
    }
    pub fn activity(&self, s: &forkyard_core::Session) -> activity::Activity {
        let native = self.runtime.chat_state(s.id);
        activity::activity(
            s,
            activity::Connection {
                running: self.runtime.is_running(s.id),
                starting: self.is_starting(s.id),
                reconnecting: self.is_reconnecting(s.id),
                native_phase: native.as_ref().map(|n| n.phase),
                pending_request: native.is_some_and(|n| !n.requests.is_empty()),
            },
            activity::question(&self.workspace, s.id),
        )
    }
}
impl Drop for Client {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.runtime.input.wake_worker();
    }
}
/// The workspace version a reply delivered, to name in the next Watch. Backends
/// without versions report 0 and always send the workspace.
fn held_workspace(snapshot: &Snapshot) -> Option<WorkspaceVersion> {
    (snapshot.workspace.is_some() && snapshot.workspace_version != 0).then_some(WorkspaceVersion {
        instance: snapshot.instance,
        version: snapshot.workspace_version,
    })
}

fn subscriptions(watches: &Watches) -> (Vec<SessionId>, Vec<TerminalCursor>) {
    if let Ok(mut w) = watches.lock() {
        w.sessions
            .retain(|_, time| time.elapsed() < Duration::from_secs(5));
        w.terminals
            .retain(|_, (time, _)| time.elapsed() < Duration::from_secs(2));
        (
            w.sessions.keys().copied().collect(),
            w.terminals.values().map(|(_, c)| c.clone()).collect(),
        )
    } else {
        (vec![], vec![])
    }
}

pub struct RemoteRuntime {
    pub consoles: HashMap<SessionId, RemoteConsole>,
    pub shells: HashMap<SessionId, RemoteConsole>,
    sessions: HashMap<SessionId, SessionState>,
    histories: HashMap<SessionId, History>,
    rpc: Rpc,
    watches: Watches,
    input: TerminalInput,
}
impl RemoteRuntime {
    fn new(rpc: Rpc, watches: Watches, input: TerminalInput) -> Self {
        Self {
            consoles: HashMap::new(),
            shells: HashMap::new(),
            sessions: HashMap::new(),
            histories: HashMap::new(),
            rpc,
            watches,
            input,
        }
    }
    pub fn is_running(&self, id: SessionId) -> bool {
        self.sessions.get(&id).is_some_and(|s| s.running)
    }
    pub fn chat_state(&self, id: SessionId) -> Option<ChatState> {
        self.sessions.get(&id).and_then(|s| s.chat.clone())
    }
    pub fn chat_generation(&self, id: SessionId) -> Option<Uuid> {
        self.sessions.get(&id).and_then(|s| s.generation)
    }
    pub fn history(&mut self, id: SessionId) -> Result<Vec<forkyard_agents::AgentEvent>> {
        if let Ok(mut w) = self.watches.lock() {
            w.sessions.insert(id, Instant::now());
        }
        let Some(history) = self.histories.get(&id) else {
            return Ok(vec![]);
        };
        if let Some(error) = &history.error {
            anyhow::bail!("{error}");
        }
        Ok(history.events.clone())
    }
    pub fn history_is_loading(&self, id: SessionId) -> bool {
        !self.histories.contains_key(&id)
            || self.sessions.get(&id).is_some_and(|s| s.history_loading)
    }
    pub fn input_reason(&mut self, id: SessionId) -> Result<Option<String>> {
        Ok(self
            .history(id)?
            .iter()
            .rev()
            .find_map(|event| match &event.kind {
                forkyard_agents::AgentEventKind::NeedsInput { reason } => {
                    Some(reason.chars().take(600).collect())
                }
                _ => None,
            }))
    }
    pub fn interrupt(&self, session: SessionId) -> Result<()> {
        self.rpc.call(Command::Interrupt {
            session,
            generation: self.chat_generation(session),
        })
    }
    pub fn respond(&self, session: SessionId, request: Value, response: Value) -> Result<()> {
        self.rpc.call(Command::Respond {
            session,
            generation: self
                .chat_generation(session)
                .context("Session disconnected")?,
            request,
            response,
        })
    }
    pub fn stop_shell(&self, id: SessionId) -> Result<()> {
        self.rpc.call(Command::StopShell(id))
    }
}

pub struct RemoteConsole {
    pub state: Arc<Mutex<TerminalState>>,
    pub process_id: Option<u32>,
    pub generation: Uuid,
    pub owner: Option<Uuid>,
    key: TerminalKey,
    revision: u64,
    alive: bool,
    busy: bool,
    size: (u16, u16),
    rpc: Rpc,
    watches: Watches,
    input: TerminalInput,
}
impl RemoteConsole {
    fn new(
        key: TerminalKey,
        generation: Uuid,
        rpc: Rpc,
        watches: Watches,
        input: TerminalInput,
    ) -> Self {
        Self {
            state: Arc::new(Mutex::new(TerminalState::new(30, 100))),
            process_id: None,
            generation,
            owner: None,
            key,
            revision: 0,
            alive: false,
            busy: false,
            size: (0, 0),
            rpc,
            watches,
            input,
        }
    }
    pub fn is_alive(&self) -> bool {
        self.alive && self.rpc.connected()
    }
    /// Whether the project command this tab was opened for is starting or
    /// still going.
    pub fn is_running_command(&self) -> bool {
        self.busy && self.is_alive()
    }
    pub fn controlled_elsewhere(&self) -> bool {
        self.owner.is_some_and(|owner| owner != self.rpc.id)
    }
    pub fn claim(&self) -> Result<()> {
        self.input.enqueue(Command::TerminalClaim(self.key))
    }
}
impl ConsoleView for RemoteConsole {
    fn state(&self) -> &Arc<Mutex<TerminalState>> {
        if let Ok(mut w) = self.watches.lock() {
            let previous = w.terminals.insert(
                self.key,
                (
                    Instant::now(),
                    TerminalCursor {
                        key: self.key,
                        generation: self.generation,
                        revision: self.revision,
                        supports_deltas: true,
                    },
                ),
            );
            if previous.is_none_or(|(_, cursor)| cursor.generation != self.generation) {
                self.input.refresh();
            }
        }
        &self.state
    }
    fn is_alive(&self) -> bool {
        self.is_alive()
    }
    fn write(&self, bytes: &[u8]) -> Result<()> {
        self.input.enqueue(Command::TerminalWrite {
            key: self.key,
            bytes: bytes.into(),
            generation: self.generation,
        })
    }
    fn paste(&self, text: &str, submit: bool) -> Result<()> {
        self.input.enqueue(Command::TerminalPaste {
            key: self.key,
            text: text.into(),
            submit,
            generation: self.generation,
        })
    }
    fn resize(&mut self, rows: u16, cols: u16) -> Result<()> {
        // Rendering continues while disconnected. Retry the size after recovery
        // without turning a routine layout update into a persistent error notice.
        if !self.rpc.connected() || self.controlled_elsewhere() {
            self.size = (0, 0);
            return Ok(());
        }
        if self.size != (rows, cols) {
            self.input.enqueue(Command::TerminalResize {
                key: self.key,
                rows,
                cols,
                generation: self.generation,
            })?;
            self.size = (rows, cols);
        }
        Ok(())
    }
    fn claim(&self) -> Result<()> {
        self.claim()
    }
}
