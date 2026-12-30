use crate::controller::{BackgroundQuery, Controller};
use anyhow::{Context, Result, ensure};
use forkyard_core::{SessionId, Store, Workspace};
use forkyard_protocol::{
    activity,
    backend::{connection, *},
    service::{ServiceControl, Status},
    terminal::{TerminalCursor, TerminalFrameCache, TerminalInfo, TerminalKey},
    wire::{read_frame, write_frame},
};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    fs::File,
    io::Write,
    net::{TcpListener, TcpStream},
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
use uuid::Uuid;

struct Call {
    request: Request,
    reply: mpsc::SyncSender<Response<Reply>>,
}

// Serialize snapshots on the connection worker, directly from their typed
// representation. Building a Value tree here would block input dispatch on
// the controller thread and allocate a map for every terminal cell.
#[derive(Serialize)]
#[serde(untagged)]
enum Reply {
    Snapshot(Box<Snapshot>),
    Value(Value),
}
pub struct Server {
    pub controller: Controller,
    pub endpoint: Endpoint,
    calls: mpsc::Receiver<Call>,
    active: Arc<AtomicBool>,
    accept_thread: Option<std::thread::JoinHandle<()>>,
    _lock: File,
    revision: u64,
    owners: HashMap<TerminalKey, Uuid>,
    terminal_frames: TerminalFrameCache,
    clients: HashMap<Uuid, Instant>,
    seen: HashSet<(Uuid, Uuid)>,
    replies: HashMap<(Uuid, Uuid), (String, Result<Value, String>)>,
    reply_order: VecDeque<(Uuid, Uuid)>,
    screenshots: HashMap<Uuid, PendingScreenshot>,
    /// The workspace last versioned for viewers, so polls that name it can
    /// skip resending an unchanged workspace.
    viewer_workspace: Option<(u64, Workspace)>,
}

/// How long a capture may wait for a viewer before the request fails.
const SCREENSHOT_TIMEOUT: Duration = Duration::from_secs(15);

struct PendingScreenshot {
    path: std::path::PathBuf,
    view: Option<String>,
    input: Vec<ScreenshotInput>,
    requested: Instant,
    error: Option<Option<String>>,
}
impl Server {
    /// Takes over the workspace in `root`, with its running session host or
    /// with a new one started from `executable`.
    pub fn bind(root: &Path, executable: &Path) -> Result<Self> {
        std::fs::create_dir_all(root)?;
        let store = Store::new(root.join("workspace.json"));
        let lock = store.acquire_lock().context("The workspace already has an owner. Close a legacy Forkyard app before starting its backend")?;
        let mut workspace = store.load()?;
        let _ = forkyard_core::previous_install::remove_if_empty(root);
        let host = forkyard_protocol::host::ensure_running(root, executable)?;
        let continuous = workspace
            .runtime_checkpoint
            .is_some_and(|(id, _)| id == host.instance());
        let sessions = workspace.sessions.clone();
        if workspace.recover_after_restart() {
            if continuous {
                for session in &mut workspace.sessions {
                    if let Some(previous) = sessions.iter().find(|s| s.id == session.id)
                        && !matches!(
                            previous.status,
                            forkyard_core::SessionStatus::Provisioning
                                | forkyard_core::SessionStatus::Integrating
                        )
                    {
                        *session = previous.clone();
                    }
                }
            }
            store.save(&workspace)?;
        }
        let active = Arc::new(AtomicBool::new(true));
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let endpoint = Endpoint {
            protocol: VERSION,
            capabilities: CAPABILITIES
                .iter()
                .copied()
                .chain([
                    PROJECT_ACTIVITY_CAPABILITY,
                    MERGE_QUEUE_CAPABILITY,
                    MECHANICAL_MERGE_QUEUE_CAPABILITY,
                    SCREENSHOT_CAPABILITY,
                    SCREENSHOT_INPUT_CAPABILITY,
                    TERMINAL_TABS_CAPABILITY,
                    SESSION_WORKTREE_DELETION_CAPABILITY,
                    PROJECT_DELETION_CAPABILITY,
                    PROJECT_RENAME_CAPABILITY,
                    PROJECT_ICON_CAPABILITY,
                    PROJECT_CREATION_CAPABILITY,
                    PROJECT_BASE_CAPABILITY,
                    WORKTREE_LIST_CAPABILITY,
                    WORKTREE_INSPECT_CAPABILITY,
                    DEFAULT_AGENT_CAPABILITY,
                    AGENT_PRESETS_CAPABILITY,
                    INSTRUCTIONS_CAPABILITY,
                    SESSION_SEEN_CAPABILITY,
                    TODOS_CAPABILITY,
                    TODO_IMAGES_AND_ORDER_CAPABILITY,
                    TODO_ASSIGNMENT_CAPABILITY,
                    TODO_NEW_SESSION_CAPABILITY,
                    TODO_SECTIONS_CAPABILITY,
                    MERGE_TARGET_CAPABILITY,
                    PROJECT_COMMANDS_CAPABILITY,
                    GIT_OVERVIEW_CAPABILITY,
                    GIT_PROJECT_FILTER_CAPABILITY,
                    CHANGES_CAPABILITY,
                    CHANGE_COMPARISON_CAPABILITY,
                ])
                .map(str::to_owned)
                .collect(),
            instance: Uuid::new_v4(),
            address: listener.local_addr()?,
            token: format!("{}{}", Uuid::new_v4(), Uuid::new_v4()),
            pid: std::process::id(),
            version: env!("CARGO_PKG_VERSION").into(),
        };
        let controller = Controller::new(store, workspace, root.into(), host, Arc::new(|| {}))?;
        let (sender, calls) = mpsc::sync_channel::<Call>(64);
        let alive = active.clone();
        let expected = endpoint.clone();
        connection::save_endpoint(root, &endpoint)?;
        // Block until a connection arrives rather than adding up to 10 ms to
        // every keystroke and subsequent screen request. Drop wakes accept.
        let accept_thread = std::thread::spawn(move || {
            let count = Arc::new(AtomicUsize::new(0));
            while alive.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((mut stream, peer)) => {
                        if !alive.load(Ordering::Acquire) {
                            break;
                        }
                        if !peer.ip().is_loopback() || count.load(Ordering::Acquire) >= 32 {
                            continue;
                        }
                        count.fetch_add(1, Ordering::AcqRel);
                        let count = count.clone();
                        let sender = sender.clone();
                        let expected = expected.clone();
                        std::thread::spawn(move || {
                            let _ = handle_connection(&mut stream, &expected, &sender);
                            count.fetch_sub(1, Ordering::AcqRel);
                        });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
        });
        Ok(Self {
            controller,
            endpoint,
            calls,
            active,
            accept_thread: Some(accept_thread),
            _lock: lock,
            revision: 0,
            owners: HashMap::new(),
            terminal_frames: TerminalFrameCache::default(),
            clients: HashMap::new(),
            seen: HashSet::new(),
            replies: HashMap::new(),
            reply_order: VecDeque::new(),
            screenshots: HashMap::new(),
            viewer_workspace: None,
        })
    }
    pub fn run(mut self, control: ServiceControl) -> Result<()> {
        let mut last_status = Instant::now();
        let mut last_client = last_status;
        let poll_interval = Duration::from_millis(20);
        let mut last_poll = Instant::now() - poll_interval;
        let mut refresh_requested = false;
        loop {
            let mut queued = self.calls.try_recv().ok();
            let input_waiting = queued.as_ref().is_some_and(|call| {
                matches!(
                    call.request.command,
                    Command::TerminalWrite { .. } | Command::TerminalPaste { .. }
                )
            });
            // Deliver an already queued key before fetching another old screen.
            // Bound deferral even if a client keeps sending rejected input.
            if refresh_requested
                || (last_poll.elapsed() >= poll_interval
                    && (!input_waiting || last_poll.elapsed() >= poll_interval * 2))
            {
                // Runtime refresh is part of this interval, not an extra delay
                // before it. Large terminal snapshots can take a whole frame.
                last_poll = Instant::now();
                self.controller.poll();
                self.revision += 1;
                refresh_requested = false;
            }
            self.clients
                .retain(|_, last| last.elapsed() < Duration::from_secs(3));
            self.owners
                .retain(|_, owner| self.clients.contains_key(owner));
            for index in 0..32 {
                // Wake for input instead of sleeping through incoming keys.
                // Keep periodic runtime polling even under sustained traffic.
                let call = if index == 0 {
                    queued.take().or_else(|| {
                        self.calls
                            .recv_timeout(poll_interval.saturating_sub(last_poll.elapsed()))
                            .ok()
                    })
                } else {
                    self.calls.try_recv().ok()
                };
                let Some(call) = call else {
                    break;
                };
                last_client = Instant::now();
                self.clients.insert(call.request.client, last_client);
                self.revision += 1;
                if let Some(query) = self.background_query(&call.request.command) {
                    let instance = self.endpoint.instance;
                    let revision = self.revision;
                    std::thread::spawn(move || {
                        let result = query
                            .and_then(|work| work())
                            .map(Reply::Value)
                            .map_err(|e| format!("{e:#}"));
                        let _ = call.reply.send(Response {
                            instance,
                            revision,
                            result,
                        });
                    });
                    continue;
                }
                let shutdown = matches!(call.request.command, Command::Shutdown);
                let detach = matches!(call.request.command, Command::Detach);
                let result = self.execute(&call.request);
                let refresh_after_input = result.is_ok()
                    && matches!(
                        call.request.command,
                        Command::TerminalWrite { .. } | Command::TerminalPaste { .. }
                    );
                let stop = shutdown && result.is_ok();
                let detached = detach && result.is_ok();
                let _ = call.reply.send(Response {
                    instance: self.endpoint.instance,
                    revision: self.revision,
                    result,
                });
                if stop {
                    control.stop.store(true, Ordering::Release);
                }
                if detached {
                    return Ok(());
                }
                if refresh_after_input {
                    // A viewer wakes on the input acknowledgement. Refresh
                    // before serving its next Watch instead of returning the
                    // pre-keystroke screen and adding another polling cycle.
                    refresh_requested = true;
                    break;
                }
            }
            if let Ok(mut status) = control.status.lock() {
                use crate::session_activity;
                *status = Status {
                    running: self.controller.runtime.running_sessions().len(),
                    working: self
                        .controller
                        .workspace
                        .sessions
                        .iter()
                        .filter(|s| {
                            activity::eligible(s)
                                && session_activity::for_session(&self.controller, s).working
                        })
                        .count(),
                    attention: session_activity::waiting_count(&self.controller),
                    clients: self.clients.len(),
                    error: self.controller.notice.clone(),
                };
                if last_status.elapsed() >= Duration::from_millis(250) {
                    let _ = self.controller.runtime.host.publish_status(status.clone());
                    last_status = Instant::now();
                }
            }
            if control.stop.load(Ordering::Acquire) {
                self.controller.shutdown()?;
                self.controller.runtime.host.shutdown()?;
                return Ok(());
            }
            if let Some(_viewers) =
                control.idle_preview(&self.controller.data_root, &mut last_client)
                && self.controller.preview_can_close()
            {
                // Detach only. The host independently checks its live processes
                // and outbox before exiting, including after a backend crash.
                drop(self);
                return Ok(());
            }
        }
    }
    fn execute(&mut self, request: &Request) -> Result<Reply, String> {
        if let Command::Watch {
            sessions,
            terminals,
            workspace,
        } = &request.command
        {
            self.owners.retain(|key, owner| {
                *owner != request.client || terminals.iter().any(|c| c.key == *key)
            });
            return self
                .snapshot(sessions, terminals, *workspace)
                .map(|snapshot| Reply::Snapshot(Box::new(snapshot)))
                .map_err(|e| format!("{e:#}"));
        }
        let cache = !matches!(
            request.command,
            Command::Watch { .. }
                | Command::Changes { .. }
                | Command::ChangeBranches { .. }
                | Command::Diff { .. }
                | Command::Checkout { .. }
                | Command::Conversations { .. }
                | Command::AgentModels { .. }
                | Command::ScreenshotStatus(_)
        );
        let key = (request.client, request.id);
        let fingerprint = serde_json::to_string(&request.command).map_err(|e| e.to_string())?;
        if cache {
            if let Some((previous, result)) = self.replies.get(&key) {
                return if previous == &fingerprint {
                    result.clone().map(Reply::Value)
                } else {
                    Err("Request ID was reused for a different command".into())
                };
            }
            if !self.seen.insert(key) {
                return Err(
                    "This request has already been processed; refresh before continuing".into(),
                );
            }
        }
        let result = self
            .command(request.client, &request.command)
            .map_err(|e| format!("{e:#}"));
        if cache {
            self.replies.insert(key, (fingerprint, result.clone()));
            self.reply_order.push_back(key);
            if self.reply_order.len() > 1024 {
                self.replies.remove(&self.reply_order.pop_front().unwrap());
            }
        }
        result.map(Reply::Value)
    }
    fn console(&self, key: TerminalKey) -> Result<&crate::session_host::Terminal> {
        let map = if key.shell {
            &self.controller.runtime.shells
        } else {
            &self.controller.runtime.consoles
        };
        map.get(&key.session)
            .context("Terminal is no longer available")
    }
    fn check_terminal(&mut self, client: Uuid, key: TerminalKey, generation: Uuid) -> Result<()> {
        ensure!(
            self.console(key)?.generation == generation,
            "This terminal was restarted. Refresh before sending input"
        );
        let owner = self.owners.entry(key).or_insert(client);
        ensure!(
            *owner == client,
            "Another viewer controls this terminal. Click Take control first"
        );
        Ok(())
    }
    fn check_generation(&self, session: SessionId, generation: Option<Uuid>) -> Result<()> {
        ensure!(
            self.controller.runtime.chat_generation(session) == generation,
            "This agent connection changed. Refresh before continuing"
        );
        Ok(())
    }
    fn command(&mut self, client: Uuid, command: &Command) -> Result<Value> {
        match command {
            Command::RegisterViewer { executable } => {
                ensure!(
                    executable.is_absolute() && executable.is_file(),
                    "Viewer executable is unavailable"
                );
                let directory = self.controller.data_root.join("backend");
                let mut pending = tempfile::NamedTempFile::new_in(&directory)?;
                serde_json::to_writer(&mut pending, executable)?;
                pending.flush()?;
                pending.persist(directory.join("viewer.json"))?;
            }
            Command::Watch { .. } => unreachable!("Watch is handled before mutation dispatch"),
            Command::AddProject {
                path,
                name,
                base_branch,
            } => {
                return Ok(json!(self.controller.add_project_with_base(
                    path,
                    name,
                    base_branch.as_deref()
                )?));
            }
            Command::CreateProject { path, name } => {
                return Ok(json!(self.controller.create_project(path, name)?));
            }
            Command::AddFolder { project, path } => self.controller.add_folder(*project, path)?,
            Command::ProjectBranches {
                project,
                default,
                favorites,
            } => {
                self.controller
                    .set_project_branches(*project, default, favorites)?;
            }
            Command::ConfigureMergeAgent { project, settings } => self
                .controller
                .configure_merge_agent(*project, settings.clone())?,
            Command::MergeTarget { project, branch } => {
                self.controller.set_merge_target(*project, branch)?
            }
            Command::EnqueueMerge(id) => {
                self.controller.enqueue_merge(*id, String::new())?;
            }
            Command::RetryMerge(id) => self.controller.retry_merge(*id)?,
            Command::DismissMerge(id) => self.controller.dismiss_merge(*id)?,
            Command::RequestScreenshot { path, view, input } => {
                ensure!(path.is_absolute(), "Screenshot path must be absolute");
                self.screenshots
                    .retain(|_, s| s.requested.elapsed() < SCREENSHOT_TIMEOUT * 4);
                let id = Uuid::new_v4();
                self.screenshots.insert(
                    id,
                    PendingScreenshot {
                        path: path.clone(),
                        view: view.clone(),
                        input: input.clone(),
                        requested: Instant::now(),
                        error: None,
                    },
                );
                return Ok(json!(id));
            }
            Command::ScreenshotStatus(id) => {
                let shot = self
                    .screenshots
                    .get(id)
                    .context("Unknown or expired screenshot request")?;
                let state = match &shot.error {
                    Some(error) => ScreenshotState {
                        done: true,
                        error: error.clone(),
                    },
                    None if shot.requested.elapsed() > SCREENSHOT_TIMEOUT => ScreenshotState {
                        done: true,
                        error: Some(
                            "No Forkyard window answered. Open the Forkyard app for this workspace and retry"
                                .into(),
                        ),
                    },
                    None => ScreenshotState {
                        done: false,
                        error: None,
                    },
                };
                return Ok(json!(state));
            }
            Command::CompleteScreenshot { id, error } => {
                if let Some(shot) = self.screenshots.get_mut(id)
                    && shot.error.is_none()
                {
                    shot.error = Some(error.clone());
                }
            }
            Command::ProjectActive { project, active } => {
                self.controller.set_project_active(*project, *active)?;
            }
            Command::RenameProject { project, name } => {
                self.controller.rename_project(*project, name)?;
            }
            Command::SetProjectIcon { project, icon } => {
                self.controller.set_project_icon(*project, icon)?;
            }
            Command::DeleteProject { project, worktrees } => {
                self.controller.delete_project(*project, worktrees)?
            }
            Command::Workflow(change) => self.controller.workflow((**change).clone())?,
            Command::CreateSession(request) => {
                return Ok(json!(self.controller.create_session(request.clone())?));
            }
            Command::EnsureManagerProject => {
                return Ok(json!(self.controller.ensure_manager_project()?));
            }
            Command::ImportConversation { conversation, home } => {
                return Ok(json!(
                    self.controller.import_conversation(conversation, home)?
                ));
            }
            Command::Start(id) => self.controller.start_session(*id)?,
            Command::Stop(id) => self.controller.stop_session(*id)?,
            Command::OpenShell(id) => self.controller.open_shell(*id)?,
            Command::NewTerminal(id) => return Ok(json!(self.controller.new_terminal(*id)?)),
            Command::StartTerminal { session, terminal } => {
                self.controller.start_terminal(*session, *terminal)?
            }
            Command::CloseTerminal { session, terminal } => {
                self.controller.close_terminal(*session, *terminal)?
            }
            Command::StopShell(id) => self.controller.runtime.stop_shell(*id)?,
            Command::Rename { session, title } => {
                self.controller.rename_session(*session, title)?
            }
            Command::Pause { session, paused } => {
                self.controller.set_session_paused(*session, *paused)?
            }
            Command::MarkSeen(id) => self.controller.mark_session_seen(*id)?,
            Command::Archive(id) => self.controller.archive_session(*id)?,
            Command::BeginArchive(id) => self.controller.begin_archive(*id)?,
            Command::CancelArchive(id) => self.controller.cancel_archive(*id)?,
            Command::Restore(id) => self.controller.restore_session(*id)?,
            Command::Delete(id) => self.controller.delete_session(*id)?,
            Command::DeleteSessionAndWorktrees { session, worktrees } => self
                .controller
                .delete_session_with_worktrees(*session, Some(worktrees))?,
            Command::RemoveWorktree {
                path,
                delete_ignored,
            } => self.controller.remove_worktree(path, *delete_ignored)?,
            Command::CleanupWorktrees { provider } => {
                return Ok(json!(self.controller.cleanup_worktrees_with_ai(*provider)?));
            }
            Command::ReviewWorktree {
                path,
                repository,
                provider,
            } => {
                return Ok(json!(
                    self.controller
                        .review_worktree(path, repository, *provider)?
                ));
            }
            Command::Send {
                session,
                text,
                generation,
            } => {
                self.check_generation(*session, *generation)?;
                self.controller.send_message(*session, text)?;
            }
            Command::Interrupt {
                session,
                generation,
            } => {
                self.check_generation(*session, *generation)?;
                self.controller.runtime.interrupt(*session)?;
            }
            Command::Answer { question, text } => {
                self.controller.answer_question(*question, text.clone())?
            }
            Command::DismissQuestion { session, question } => {
                self.controller.dismiss_question(*session, *question)?;
            }
            Command::AddTodo {
                owner,
                kind,
                title,
                details,
                images,
                section,
            } => {
                return Ok(json!(
                    self.controller
                        .add_todo_in(*owner, *section, *kind, title, details, images)?
                ));
            }
            Command::EditTodo {
                todo,
                title,
                details,
                images,
            } => self.controller.edit_todo(*todo, title, details, images)?,
            Command::MoveTodo { todo, before } => self.controller.move_todo(*todo, *before)?,
            Command::CompleteTodo { todo, done } => self.controller.complete_todo(*todo, *done)?,
            Command::DeleteTodo(todo) => self.controller.delete_todo(*todo)?,
            Command::PlaceTodo {
                todo,
                section,
                before,
            } => self.controller.place_todo(*todo, *section, *before)?,
            Command::AddTodoSection { owner, name } => {
                return Ok(json!(self.controller.add_todo_section(*owner, name)?));
            }
            Command::RenameTodoSection { section, name } => {
                self.controller.rename_todo_section(*section, name)?
            }
            Command::MoveTodoSection { section, before } => {
                self.controller.move_todo_section(*section, *before)?
            }
            Command::DeleteTodoSection(section) => self.controller.delete_todo_section(*section)?,
            Command::AssignTodo {
                todo,
                session,
                text,
                generation,
            } => {
                self.check_generation(*session, *generation)?;
                self.controller.assign_todo(*todo, *session, text)?;
            }
            Command::ProjectCommands {
                project,
                commands,
                default,
            } => self
                .controller
                .set_project_commands(*project, commands, *default)?,
            Command::RunCommand { session, command } => {
                return Ok(json!(self.controller.run_command(*session, *command)?));
            }
            Command::Respond {
                session,
                generation,
                request,
                response,
            } => {
                self.check_generation(*session, Some(*generation))?;
                ensure!(
                    self.controller
                        .runtime
                        .chat_state(*session)
                        .is_some_and(|s| s
                            .requests
                            .iter()
                            .any(|r| r.id == *request && !r.responding)),
                    "This question was already answered or is no longer pending"
                );
                self.controller
                    .runtime
                    .respond(*session, request.clone(), response.clone())?;
            }
            Command::DefaultWorktree(value) => self.controller.set_default_worktree(*value)?,
            Command::SessionDefaults {
                provider,
                preset,
                worktree,
            } => {
                self.controller
                    .set_session_defaults(*provider, preset.as_deref(), *worktree)?;
            }
            Command::AgentPresets(presets) => {
                self.controller.set_agent_presets(presets.clone())?;
            }
            Command::Instructions => return Ok(json!(self.controller.instructions()?)),
            Command::SetInstructions { id, previous, text } => {
                return Ok(json!(self.controller.set_instructions(id, previous, text)?));
            }
            Command::SetGuidePage {
                name,
                previous,
                content,
            } => {
                return Ok(json!(self.controller.set_guide_page(
                    name,
                    previous.as_ref(),
                    content.as_ref()
                )?));
            }
            Command::EnableCompanion => self.controller.enable_companion_lan()?,
            Command::BeginPairing => self
                .controller
                .companion
                .as_ref()
                .context("Enable local discovery first")?
                .begin_pairing()?,
            Command::CancelPairing => {
                if let Some(s) = &self.controller.companion {
                    s.cancel_pairing();
                }
            }
            Command::TerminalClaim(key) => {
                self.console(*key)?;
                self.owners.insert(*key, client);
            }
            Command::TerminalWrite {
                key,
                bytes,
                generation,
            } => {
                ensure!(bytes.len() <= 64 * 1024, "Terminal input too large");
                self.check_terminal(client, *key, *generation)?;
                self.console(*key)?.write(bytes)?;
            }
            Command::TerminalPaste {
                key,
                text,
                submit,
                generation,
            } => {
                ensure!(text.len() <= 1024 * 1024, "Paste too large");
                self.check_terminal(client, *key, *generation)?;
                self.console(*key)?.paste(text, *submit)?;
            }
            Command::TerminalResize {
                key,
                rows,
                cols,
                generation,
            } => {
                if self.owners.get(key).is_some_and(|owner| *owner != client) {
                    return Ok(Value::Null);
                }
                self.check_terminal(client, *key, *generation)?;
                let map = if key.shell {
                    &mut self.controller.runtime.shells
                } else {
                    &mut self.controller.runtime.consoles
                };
                map.get_mut(&key.session)
                    .context("Terminal closed")?
                    .resize(*rows, *cols)?;
            }
            Command::Shutdown | Command::Detach => {}
            Command::Conversations { .. }
            | Command::AgentModels { .. }
            | Command::Changes { .. }
            | Command::ChangeBranches { .. }
            | Command::Diff { .. }
            | Command::Checkout { .. }
            | Command::GitOverview { .. }
            | Command::PreviewSessionDeletion(_)
            | Command::PreviewProjectDeletion(_)
            | Command::ListWorktrees
            | Command::InspectWorktrees { .. }
            | Command::Worktrees => {
                anyhow::bail!("Query must run off the controller thread")
            }
        }
        Ok(Value::Null)
    }
    fn background_query(&self, command: &Command) -> Option<Result<BackgroundQuery>> {
        match command {
            Command::PreviewSessionDeletion(id) => {
                let id = *id;
                let workspace = self.controller.workspace.clone();
                let root = self.controller.data_root.clone();
                let live = self.controller.live_worktree_sessions();
                Some(Ok(Box::new(move || {
                    Ok(serde_json::to_value(
                        crate::worktrees::preview_session_deletion(workspace, &root, live, id)?,
                    )?)
                })))
            }
            Command::PreviewProjectDeletion(id) => {
                let id = *id;
                let workspace = self.controller.workspace.clone();
                let root = self.controller.data_root.clone();
                let live = self.controller.live_worktree_sessions();
                Some(Ok(Box::new(move || {
                    Ok(serde_json::to_value(
                        crate::worktrees::preview_project_deletion(workspace, &root, live, id)?,
                    )?)
                })))
            }
            Command::GitOverview {
                references,
                fetch,
                projects,
            } => {
                let workspace = self.controller.workspace.clone();
                let references = references.clone();
                let fetch = fetch.clone();
                let projects = projects.clone();
                Some(Ok(Box::new(move || {
                    Ok(serde_json::to_value(forkyard_git::overview::scan(
                        &workspace,
                        &references,
                        fetch.as_deref(),
                        projects.as_ref(),
                    ))?)
                })))
            }
            Command::ListWorktrees | Command::Worktrees | Command::InspectWorktrees { .. } => {
                let command = command.clone();
                let workspace = self.controller.workspace.clone();
                let root = self.controller.data_root.clone();
                let live = self.controller.live_worktree_sessions();
                let removing = self.controller.removing_worktrees();
                let busy = !removing.is_empty() || !workspace.pending_worktree_cleanup.is_empty();
                let message = self.controller.worktree_cleanup_notice.clone();
                Some(Ok(Box::new(move || {
                    let mut inventory = match command {
                        Command::ListWorktrees => crate::worktrees::list(&workspace, &root, &live),
                        Command::InspectWorktrees { mut worktrees } => {
                            // One being removed is reported as that. Its files
                            // are not read while they go.
                            worktrees.retain(|w| !removing.contains(&w.path));
                            crate::worktrees::inspect(&workspace, &root, &live, &worktrees)
                        }
                        _ => crate::worktrees::scan(&workspace, &root, &live),
                    };
                    inventory.busy = busy;
                    inventory.message = message;
                    inventory.removing = Some(removing);
                    Ok(json!(inventory))
                })))
            }
            Command::Conversations { provider, home, id } => Some(
                self.controller
                    .conversations_query(*provider, home, id.clone()),
            ),
            Command::AgentModels { provider } => {
                Some(self.controller.model_catalog_query(*provider))
            }
            Command::Diff { session, folder }
            | Command::ChangeBranches { session, folder }
            | Command::Changes {
                session, folder, ..
            } => Some((|| {
                let folders = self.controller.workspace.working_folders(*session)?;
                let path = folders
                    .get(*folder)
                    .context("Folder is no longer available")?
                    .clone();
                let session = self.controller.workspace.session(*session)?;
                let base = if *folder == 0 {
                    session.worktree.as_ref().map(|w| w.base_commit.clone())
                } else {
                    session
                        .additional_worktrees
                        .iter()
                        .find(|w| w.worktree.path == path)
                        .map(|w| w.worktree.base_commit.clone())
                };
                let work: BackgroundQuery = match command {
                    Command::ChangeBranches { .. } => Box::new(move || {
                        Ok(serde_json::to_value(
                            forkyard_git::changes::BranchRefs::read(&path)?,
                        )?)
                    }),
                    Command::Changes {
                        patch, comparison, ..
                    } => {
                        let patch = patch.clone();
                        let comparison = comparison.clone();
                        Box::new(move || match patch {
                            Some(request) => Ok(serde_json::to_value(
                                forkyard_git::changes::patch_for_comparison(
                                    &path,
                                    base.as_deref(),
                                    &comparison,
                                    &request,
                                )?,
                            )?),
                            None => {
                                Ok(serde_json::to_value(forkyard_git::changes::inventory_for(
                                    &path,
                                    base.as_deref(),
                                    &comparison,
                                )?)?)
                            }
                        })
                    }
                    _ => Box::new(move || {
                        Ok(json!(forkyard_git::diff_snapshot(&path, base.as_deref())?))
                    }),
                };
                Ok(work)
            })()),
            Command::Checkout { path } => {
                let path = path.clone();
                Some(Ok(Box::new(move || {
                    Ok(serde_json::to_value(forkyard_git::checkout(&path)?)?)
                })))
            }
            _ => None,
        }
    }
    fn snapshot(
        &mut self,
        watched: &[SessionId],
        cursors: &[TerminalCursor],
        known: Option<WorkspaceVersion>,
    ) -> Result<Snapshot> {
        ensure!(
            watched.len() <= 128 && cursors.len() <= 128,
            "Too many subscriptions"
        );
        let mut histories = HashMap::new();
        for id in watched {
            if self.controller.workspace.session(*id).is_err() {
                continue;
            }
            let (events, error) = match self.controller.runtime.history(*id) {
                Ok(events) => (events, None),
                Err(e) => (vec![], Some(format!("{e:#}"))),
            };
            histories.insert(*id, History { events, error });
        }
        let mut sessions = HashMap::new();
        for s in &self.controller.workspace.sessions {
            sessions.insert(
                s.id,
                SessionState {
                    running: self.controller.runtime.is_running(s.id),
                    starting: self.controller.is_starting(s.id),
                    stopping: self.controller.is_stopping(s.id),
                    reconnecting: self.controller.is_reconnecting(s.id),
                    chat: self.controller.runtime.chat_state(s.id),
                    generation: self.controller.runtime.chat_generation(s.id),
                    history_loading: self.controller.runtime.history_is_loading(s.id),
                    input_reason: None,
                },
            );
        }
        let mut terminals = Vec::new();
        for (shell, map) in [
            (false, &self.controller.runtime.consoles),
            (true, &self.controller.runtime.shells),
        ] {
            for (id, console) in map {
                let key = TerminalKey {
                    session: *id,
                    shell,
                };
                let cursor = cursors.iter().find(|c| c.key == key);
                let (frame, delta) = if let Some(cursor) = cursor {
                    let state = console
                        .state
                        .lock()
                        .map_err(|_| anyhow::anyhow!("Terminal unavailable"))?;
                    self.terminal_frames
                        .capture(key, console.generation, &state, Some(cursor))
                } else {
                    (None, None)
                };
                terminals.push(TerminalInfo {
                    key,
                    generation: console.generation,
                    alive: console.is_alive(),
                    busy: shell && self.controller.command_is_running(*id),
                    process_id: console.process_id,
                    owner: self.owners.get(&key).copied(),
                    frame,
                    delta,
                });
            }
        }
        self.terminal_frames.retain(&terminals);
        let pairing = self
            .controller
            .companion
            .as_ref()
            .map(|s| json!(s.pairing_status()))
            .unwrap_or(json!("closed"));
        // Comparing is far cheaper than encoding and decoding the whole
        // workspace for every poll; it changes a few times a minute.
        let version = match &self.viewer_workspace {
            Some((version, sent)) if sent.same_for_viewers(&self.controller.workspace) => *version,
            previous => {
                let version = previous.as_ref().map_or(1, |(version, _)| version + 1);
                self.viewer_workspace = Some((version, self.controller.workspace.clone()));
                version
            }
        };
        let current = WorkspaceVersion {
            instance: self.endpoint.instance,
            version,
        };
        let workspace = (known != Some(current)).then(|| self.controller.workspace.clone());
        Ok(Snapshot {
            instance: self.endpoint.instance,
            revision: self.revision,
            pid: self.endpoint.pid,
            version: self.endpoint.version.clone(),
            workspace,
            workspace_version: current.version,
            sessions,
            histories,
            terminals,
            default_worktree: self.controller.default_worktree(),
            default_provider: self.controller.default_provider(),
            default_preset: self.controller.default_preset().map(str::to_owned),
            agent_presets: self.controller.agent_presets().to_vec(),
            companion_enabled: self
                .controller
                .companion
                .as_ref()
                .is_some_and(|s| s.lan_address.is_some()),
            pairing,
            notice: self.controller.notice.clone(),
            screenshots: self
                .screenshots
                .iter()
                .filter(|(_, s)| s.error.is_none() && s.requested.elapsed() < SCREENSHOT_TIMEOUT)
                .map(|(id, s)| ScreenshotRequest {
                    id: *id,
                    path: s.path.clone(),
                    view: s.view.clone(),
                    input: s.input.clone(),
                })
                .collect(),
        })
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        self.active.store(false, Ordering::Release);
        // Wake the blocked accept so the thread exits and the listener closes
        // before drop returns. A single short connect can time out on a busy
        // machine, leaving the listener open; retry for a while instead.
        if let Some(thread) = self.accept_thread.take() {
            let deadline = Instant::now() + Duration::from_secs(3);
            let woke = loop {
                if thread.is_finished()
                    || TcpStream::connect_timeout(
                        &self.endpoint.address,
                        Duration::from_millis(250),
                    )
                    .is_ok()
                {
                    break true;
                }
                if Instant::now() >= deadline {
                    break false;
                }
            };
            if woke {
                let _ = thread.join();
            }
        }
        let path = self.controller.data_root.join("backend/endpoint.json");
        if connection::read_endpoint(&self.controller.data_root)
            .is_ok_and(|e| e.instance == self.endpoint.instance)
        {
            let _ = std::fs::remove_file(path);
        }
    }
}
fn handle_connection(
    stream: &mut TcpStream,
    expected: &Endpoint,
    sender: &mpsc::SyncSender<Call>,
) -> Result<()> {
    // macOS/BSD accepted sockets inherit the listener's nonblocking flag.
    // Each connection has its own worker: read_exact/write_all must wait for
    // fragmented requests and send-buffer space instead of dropping frames.
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    stream.set_write_timeout(Some(Duration::from_secs(5)))?;
    let request: Request = read_frame(stream)?;
    ensure!(
        request.token == expected.token,
        "Unauthorized backend connection"
    );
    let error = if request.protocol != VERSION {
        Some(format!(
            "This GUI uses protocol {}, but the running backend uses {}. Use a compatible GUI or explicitly update the backend",
            request.protocol, VERSION
        ))
    } else if request.instance != expected.instance {
        Some("Backend restarted. Reconnect before continuing".into())
    } else {
        None
    };
    if let Some(error) = error {
        return write_frame(
            stream,
            &Response::<Value> {
                instance: expected.instance,
                revision: 0,
                result: Err(error),
            },
        );
    }
    let timeout = request.command.response_timeout();
    let (reply, receiver) = mpsc::sync_channel(1);
    sender
        .try_send(Call { request, reply })
        .map_err(|_| anyhow::anyhow!("Backend is busy"))?;
    let response = receiver.recv_timeout(timeout)?;
    write_frame(stream, &response)
}
