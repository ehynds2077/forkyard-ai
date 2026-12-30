use crate::instructions;
use crate::prompts::{self, session_instructions};
use crate::session_host::{Control, Runtime};
use crate::settings::Settings;
use crate::todo_images;
use anyhow::{Context, Result, ensure};
use forkyard_agents::{
    AgentEventKind, LaunchContext, SavedConversation, UserSetup, adapter, conversation_store,
    shell_plan,
};
use forkyard_core::*;
use forkyard_protocol::Wake;
use forkyard_protocol::agent::RuntimeUpdate;
use forkyard_protocol::backend::{NewProjectIcon, NewTodoImage, TodoImageChanges};
use forkyard_protocol::tools::ControlCall;
use forkyard_protocol::{
    activity,
    backend::{
        SessionRequest,
        guide::{Content, Page},
        instructions::{Editable, Instructions},
    },
    host,
};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    sync::mpsc,
    time::{Duration, Instant},
};

struct Provisioned {
    id: SessionId,
    folders: Vec<ProjectFolder>,
    primary: Option<ManagedWorktree>,
    additional: Vec<AdditionalWorktree>,
    error: Option<String>,
}

/// Work that can take a moment, ready to run on another thread.
pub(crate) type BackgroundQuery = Box<dyn FnOnce() -> Result<serde_json::Value> + Send>;
type CompanionStartup = mpsc::Receiver<Result<Option<crate::companion::server::CompanionServer>>>;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct SubsessionInboxQuery {
    session_id: Option<SessionId>,
    after_message_id: Option<uuid::Uuid>,
    #[serde(default)]
    wait_seconds: u64,
}

struct PendingSubsessionRead {
    call: ControlCall,
    query: SubsessionInboxQuery,
    until: Instant,
}

pub struct Controller {
    pub workspace: Workspace,
    pub runtime: Runtime,
    pub control: Control,
    pub companion: Option<crate::companion::server::CompanionServer>,
    pub(crate) companion_deliveries: HashMap<uuid::Uuid, crate::companion::CompanionDelivery>,
    companion_startup: Option<CompanionStartup>,
    pub push: crate::companion::push::PushService,
    pub(crate) push_tracker: crate::companion::alerts::PushTracker,
    pub notice: Option<String>,
    pub data_root: PathBuf,
    store: Store,
    pub(crate) wake: Wake,
    pub(crate) merge_runner: crate::merge_queue::MergeRunner,
    pub(crate) worktree_cleanup: Option<crate::worktrees::Cleanup>,
    pub(crate) worktree_cleanup_notice: Option<String>,
    pub(crate) worktree_removals: crate::worktrees::ManualRemovals,
    pub(crate) bulk_worktree_scan: Option<crate::worktrees::BulkScan>,
    sender: mpsc::Sender<Provisioned>,
    receiver: mpsc::Receiver<Provisioned>,
    stopping: HashSet<SessionId>,
    pending_resume: VecDeque<SessionId>,
    awaiting_session_start: HashSet<SessionId>,
    pub(crate) archive_finalize_after: HashMap<SessionId, Instant>,
    pending_subsession_reads: Vec<PendingSubsessionRead>,
    pub(crate) workflow_checks: Vec<crate::workflow::Check>,
    pub(crate) workflow_tasks: Vec<crate::workflow::Task>,
    /// Project commands waiting for the shell they are to be typed into.
    pub(crate) command_runs: Vec<crate::run_commands::PendingRun>,
    pub(crate) command_activity: crate::run_commands::CommandActivity,
    settings: Settings,
    defer_save: bool,
    question_reconciler: crate::question_reconciliation::QuestionReconciler,
}

impl Controller {
    pub fn new(
        store: Store,
        mut workspace: Workspace,
        data_root: PathBuf,
        host: host::Client,
        wake: Wake,
    ) -> Result<Self> {
        let (legacy_inbox, prompts): (Vec<_>, Vec<_>) =
            std::mem::take(&mut workspace.subsession_messages)
                .into_iter()
                .partition(|message| {
                    workspace.session(message.sender).is_ok_and(|sender| {
                        sender.subsession && sender.parent_session_id == Some(message.recipient)
                    })
                });
        let migrated_inbox = !legacy_inbox.is_empty();
        workspace.subsession_messages = prompts;
        workspace.subsession_inbox.splice(..0, legacy_inbox);
        if crate::manager::migrate(&mut workspace, &data_root)? || migrated_inbox {
            store.save(&workspace)?;
        }
        todo_images::sweep(&data_root, &workspace);
        let settings = Settings::load(&data_root)?;
        let control = Control::new(host.clone());
        // Bonjour needs macOS to finish launching the app (and potentially show
        // a Local Network prompt). Never wait for it before starting the UI.
        let (companion_sender, companion_startup) = mpsc::channel();
        let companion_root = data_root.clone();
        let companion_wake = wake.clone();
        std::thread::Builder::new()
            .name("forkyard-companion-start".into())
            .spawn(move || {
                let result = crate::companion::server::CompanionServer::from_directory(
                    &companion_root,
                    companion_wake.clone(),
                );
                let _ = companion_sender.send(result);
                companion_wake();
            })?;
        let runtime = Runtime::new(data_root.join("sessions"), host);
        let (sender, receiver) = mpsc::channel();
        let pending_resume = workspace
            .sessions
            .iter()
            .filter(|s| {
                s.can_auto_resume() && !s.archive_ready && s.role != SessionRole::Integrator
            })
            .map(|s| s.id)
            .collect();
        let archive_finalize_after = workspace
            .sessions
            .iter()
            .filter(|s| s.archive_ready && s.archive_requested && !s.is_archived())
            .map(|s| (s.id, Instant::now() + Duration::from_millis(1200)))
            .collect();
        let push = crate::companion::alerts::service(&data_root, wake.clone());
        let mut controller = Self {
            workspace,
            push,
            push_tracker: Default::default(),
            runtime,
            control,
            companion: None,
            companion_deliveries: HashMap::new(),
            companion_startup: Some(companion_startup),
            notice: None,
            data_root,
            store,
            wake,
            merge_runner: Default::default(),
            worktree_cleanup: None,
            worktree_cleanup_notice: None,
            worktree_removals: Default::default(),
            bulk_worktree_scan: None,
            sender,
            receiver,
            stopping: HashSet::new(),
            pending_resume,
            awaiting_session_start: HashSet::new(),
            archive_finalize_after,
            pending_subsession_reads: vec![],
            workflow_checks: vec![],
            workflow_tasks: vec![],
            command_runs: vec![],
            command_activity: Default::default(),
            settings,
            defer_save: false,
            question_reconciler: Default::default(),
        };
        controller.attach_host()?;
        Ok(controller)
    }

    pub fn commit<T>(&mut self, change: impl FnOnce(&mut Workspace) -> Result<T>) -> Result<T> {
        let mut next = self.workspace.clone();
        let value = change(&mut next)?;
        if crate::worktrees::bulk_references_changed(&self.workspace, &next) {
            crate::worktrees::check_bulk_reservations(&next, &self.live_worktree_sessions())?;
        }
        if let Some(cleanup) = &self.worktree_cleanup {
            crate::worktrees::check_references(&next, &cleanup.paths)?;
        }
        if !self.defer_save {
            self.store.save(&next)?;
        }
        self.workspace = next;
        Ok(value)
    }

    pub fn enable_companion_lan(&mut self) -> Result<()> {
        self.poll_companion_startup();
        ensure!(
            self.companion_startup.is_none(),
            "Local discovery is starting. Try again in a moment."
        );
        crate::companion::server::CompanionConfig::enable_lan(
            &self.data_root,
            &crate::companion::default_host_name(),
        )?;
        if let Some(server) = &mut self.companion {
            server.enable_lan(&self.data_root)?;
        } else {
            self.companion = crate::companion::server::CompanionServer::from_directory(
                &self.data_root,
                self.wake.clone(),
            )?;
        }
        Ok(())
    }

    pub(crate) fn poll_companion_startup(&mut self) {
        let Some(receiver) = &self.companion_startup else {
            return;
        };
        let result = match receiver.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => {
                Err(anyhow::anyhow!("Companion startup stopped unexpectedly"))
            }
        };
        self.companion_startup = None;
        match result {
            Ok(server) => self.companion = server,
            Err(error) => self.notice = Some(format!("Companion connection: {error:#}")),
        }
    }

    pub fn default_worktree(&self) -> bool {
        self.settings.default_worktree
    }

    pub fn default_provider(&self) -> Option<Provider> {
        self.settings.default_provider
    }

    pub fn set_default_worktree(&mut self, enabled: bool) -> Result<()> {
        self.update_settings(|settings| settings.default_worktree = enabled)
    }

    /// The preset new sessions start with, while it is still saved.
    pub fn default_preset(&self) -> Option<&str> {
        self.settings.default_preset.as_deref()
    }

    pub fn agent_presets(&self) -> &[AgentPreset] {
        &self.settings.agent_presets
    }

    /// Set or clear what new sessions start with: an agent, or a saved preset
    /// by name, whose agent then takes the place of `provider`.
    pub fn set_session_defaults(
        &mut self,
        provider: Option<Provider>,
        preset: Option<&str>,
        worktree: Option<bool>,
    ) -> Result<()> {
        let preset = preset
            .map(|name| {
                self.settings
                    .agent_presets
                    .iter()
                    .find(|preset| preset.name == name)
                    .with_context(|| format!("There is no preset named “{name}”"))
            })
            .transpose()?
            .cloned();
        self.update_settings(|settings| {
            settings.default_provider = preset.as_ref().map(|p| p.provider).or(provider);
            settings.default_preset = preset.map(|preset| preset.name);
            if let Some(enabled) = worktree {
                settings.default_worktree = enabled;
            }
        })
    }

    /// Replace the saved presets with `presets`, in their order.
    pub fn set_agent_presets(&mut self, presets: Vec<AgentPreset>) -> Result<()> {
        AgentPreset::validate_all(&presets)?;
        for preset in &presets {
            ensure!(
                preset.options().is_none() || adapter(preset.provider).takes_model_options(),
                "Forkyard cannot choose a model for {}",
                preset.provider.label()
            );
        }
        self.update_settings(|settings| {
            // The default follows its preset to another agent, and is the
            // agent alone once the preset is gone.
            let default = settings
                .default_preset
                .take()
                .and_then(|name| presets.iter().find(|preset| preset.name == name));
            if let Some(default) = default {
                settings.default_provider = Some(default.provider);
                settings.default_preset = Some(default.name.clone());
            }
            settings.agent_presets = presets;
        })
    }

    pub fn instructions(&self) -> Result<Instructions> {
        instructions::load(&self.data_root)
    }

    /// Replace one of the texts the Instructions page lists, named by its id.
    pub fn set_instructions(&mut self, id: &str, previous: &str, text: &str) -> Result<Editable> {
        let doc = prompts::doc(id).context("Forkyard has no instructions with that name")?;
        let mut settings = Settings::load(&self.data_root)?;
        let saved = doc.save(&self.data_root, &mut settings, previous, text)?;
        settings.save(&self.data_root)?;
        self.settings = settings;
        Ok(saved)
    }

    /// Save, add or (with no `content`) remove a guide page, and return the
    /// pages as they are now.
    pub fn set_guide_page(
        &mut self,
        name: &str,
        previous: Option<&Content>,
        content: Option<&Content>,
    ) -> Result<Vec<Page>> {
        let mut settings = Settings::load(&self.data_root)?;
        crate::guide::save(&self.data_root, &mut settings, name, previous, content)?;
        settings.save(&self.data_root)?;
        self.settings = settings;
        crate::guide::pages(&self.data_root)
    }

    fn update_settings(&mut self, update: impl FnOnce(&mut Settings)) -> Result<()> {
        // Reload so saving these preferences also preserves external settings edits.
        let mut next = Settings::load(&self.data_root)?;
        update(&mut next);
        next.save(&self.data_root)?;
        self.settings = next;
        Ok(())
    }

    pub fn is_reconnecting(&self, id: SessionId) -> bool {
        self.pending_resume.contains(&id)
    }

    pub fn is_starting(&self, id: SessionId) -> bool {
        self.awaiting_session_start.contains(&id)
    }

    /// A disconnected Preview can still own work. A failed host refresh
    /// cannot tell us that it is safe to leave.
    pub(crate) fn preview_can_close(&mut self) -> bool {
        if self.poll_runtime().is_err()
            || !self.runtime.running_sessions().is_empty()
            || self.runtime.shells.values().any(|s| s.is_alive())
            || !self.pending_resume.is_empty()
            || !self.awaiting_session_start.is_empty()
            || !self.stopping.is_empty()
        {
            return false;
        }

        let w = &self.workspace;
        let deliveries = self.companion_startup.is_some()
            || self.companion.is_some()
            || !self.companion_deliveries.is_empty()
            || !self.pending_subsession_reads.is_empty()
            || !w.manager_notifications.is_empty()
            || !w.subsession_messages.is_empty()
            || w.companion_messages.iter().any(|m| {
                matches!(
                    m.status,
                    CompanionMessageStatus::Queued | CompanionMessageStatus::Uncertain
                )
            })
            || w.questions
                .iter()
                .any(|q| q.answer.is_some() && !q.delivered && !q.dismissed);
        let cleanup = self.bulk_worktree_scan.is_some()
            || self.worktree_cleanup.is_some()
            || !self.archive_finalize_after.is_empty()
            || !w.pending_session_deletions.is_empty()
            || !w.pending_worktree_cleanup.is_empty();
        let jobs = !self.command_runs.is_empty()
            || !self.workflow_checks.is_empty()
            || !self.workflow_tasks.is_empty()
            || self.merge_runner.receiver.is_some()
            || w.workflows
                .iter()
                .any(|w| w.runs.last().is_some_and(|run| run.active()))
            || w.integrations
                .iter()
                .any(|j| j.status.is_active() || j.status == IntegrationStatus::Queued)
            || w.sessions.iter().any(|s| {
                s.can_auto_resume()
                    || matches!(
                        s.status,
                        SessionStatus::Queued
                            | SessionStatus::Provisioning
                            | SessionStatus::Running
                            | SessionStatus::NeedsInput
                            | SessionStatus::Integrating
                    )
            });
        !deliveries && !cleanup && !jobs
    }

    pub fn shutdown(&mut self) -> Result<()> {
        // Capture any last conversation IDs before persisting the restart intent.
        self.poll_runtime()?;
        let running = self.runtime.running_sessions();
        self.commit(|state| {
            for id in &running {
                let Ok(session) = state.session_mut(*id) else {
                    continue;
                };
                if !session.is_archived() && session.status != SessionStatus::Failed {
                    session.status = SessionStatus::Interrupted;
                }
            }
            Ok(())
        })?;
        self.runtime.stop_shells();
        // App shutdown preserves connection intent; the Stop action clears it.
        for id in running {
            self.control.revoke(id);
            self.runtime.stop(id)?;
        }
        Ok(())
    }

    pub fn add_project(&mut self, path: &Path, name: &str) -> Result<ProjectId> {
        self.add_project_with_base(path, name, None)
    }

    pub fn add_project_with_base(
        &mut self,
        path: &Path,
        name: &str,
        base_branch: Option<&str>,
    ) -> Result<ProjectId> {
        let folder = inspect_folder(path)?;
        let target = match base_branch {
            Some(branch) => {
                let branch = branch.trim();
                let current = folder
                    .target_branch
                    .as_deref()
                    .context("Choose a Git repository with a branch and an initial commit")?;
                if branch != current {
                    forkyard_git::check_target_branch(&folder.path, branch)?;
                }
                branch.to_owned()
            }
            None => folder.target_branch.unwrap_or_default(),
        };
        let name = if name.trim().is_empty() {
            self.workspace
                .suggested_project_name(&folder.path, &target)
                .context("Give the project a name")?
        } else {
            name.trim().to_owned()
        };
        self.commit(|state| state.add_project(name, folder.path, target))
    }

    /// Make the folder `path` with a new Git repository, and add it as a project.
    pub fn create_project(&mut self, path: &Path, name: &str) -> Result<ProjectId> {
        // Checked first, so that a name in use leaves no folder behind.
        let name = self.workspace.free_project_name(name, None)?;
        forkyard_git::create_repository(path)?;
        self.add_project(path, &name).inspect_err(|_| {
            let _ = std::fs::remove_dir_all(path);
        })
    }

    pub fn add_folder(&mut self, id: ProjectId, path: &Path) -> Result<()> {
        let folder = inspect_folder(path)?;
        self.commit(|state| state.add_folder(id, folder))
    }

    pub fn set_project_branches(
        &mut self,
        id: ProjectId,
        default: &str,
        favorites: &[String],
    ) -> Result<()> {
        let project = self
            .workspace
            .projects
            .iter()
            .find(|p| p.id == id)
            .context("Project not found")?;
        let base = if default.trim().is_empty() {
            &project.target_branch
        } else {
            default
        };
        self.workspace
            .check_project_base(&project.repository, base, Some(id))?;
        self.commit(|state| {
            let project = state
                .projects
                .iter_mut()
                .find(|p| p.id == id)
                .context("Project not found")?;
            project.default_base_branch = default.trim().to_owned();
            let mut seen = HashSet::new();
            project.favorite_base_branches = favorites
                .iter()
                .map(|branch| branch.trim())
                .filter(|branch| !branch.is_empty() && seen.insert((*branch).to_owned()))
                .map(str::to_owned)
                .collect();
            Ok(())
        })
    }

    pub fn set_project_active(&mut self, id: ProjectId, active: bool) -> Result<()> {
        self.commit(|state| {
            let project = state
                .projects
                .iter_mut()
                .find(|p| p.id == id)
                .context("Project not found")?;
            ensure!(
                project.is_user_project(),
                "Only user projects can be marked active or inactive"
            );
            project.inactive = !active;
            Ok(())
        })
    }

    pub fn rename_project(&mut self, id: ProjectId, name: &str) -> Result<()> {
        self.commit(|state| state.rename_project(id, name))
    }

    /// Changes the picture beside a project's name. An image it no longer uses
    /// is removed when the backend next starts, as a todo's is.
    pub fn set_project_icon(&mut self, id: ProjectId, icon: &NewProjectIcon) -> Result<()> {
        let icon = match icon {
            NewProjectIcon::Automatic => ProjectIcon::Automatic,
            NewProjectIcon::Hidden => ProjectIcon::Hidden,
            NewProjectIcon::File(path) => ProjectIcon::File(path.clone()),
            NewProjectIcon::Image(png) => {
                ProjectIcon::Image(todo_images::save_icon(&self.data_root, png)?)
            }
        };
        self.commit(|state| state.set_project_icon(id, icon))
    }

    /// Deletes a project and, as deleting each one would, its sessions. Only
    /// the confirmed worktrees are removed along with their local files.
    pub fn delete_project(&mut self, id: ProjectId, confirmed_worktrees: &[PathBuf]) -> Result<()> {
        self.workspace.check_project_removal(id)?;
        let sessions: Vec<_> = self
            .workspace
            .sessions
            .iter()
            .filter(|session| session.project_id == id)
            .map(|session| session.id)
            .collect();
        // Blocked submissions keep their commits pinned in the user's repositories.
        let pinned: Vec<_> = self
            .workspace
            .integrations
            .iter()
            .filter(|job| job.project_id == id && !job.status.is_closed())
            .flat_map(|job| {
                let sources = job.merge.iter().flat_map(|work| work.sources.clone());
                sources.map(|source| (source, job.id))
            })
            .collect();
        // One save for the whole project, however many sessions it has.
        let before = self.workspace.clone();
        self.defer_save = true;
        let result = (|| {
            for session in &sessions {
                self.stop_session(*session)?;
                self.stop_session_terminals(*session)?;
            }
            self.commit(|state| {
                for session in &sessions {
                    crate::worktrees::queue_deleted_worktrees(
                        state,
                        *session,
                        Some(confirmed_worktrees),
                    )?;
                }
                state.delete_project(id)
            })?;
            self.store.save(&self.workspace)
        })();
        self.defer_save = false;
        if result.is_err() {
            self.workspace = before;
        }
        result?;
        for (source, job) in &pinned {
            let _ = forkyard_git::release_merge_source(source, *job);
        }
        // The queue's own clones of the project, which can hold whole builds.
        let scratch = self.scratch_root().join(id.to_string());
        std::thread::spawn(move || {
            let _ = std::fs::remove_dir_all(scratch);
        });
        Ok(())
    }

    /// How to start an agent's CLI only to ask it something. `home` is the
    /// folder it keeps its data in, when that is not the usual one.
    fn query_plan(
        &self,
        provider: Provider,
        home: Option<&Path>,
    ) -> Result<forkyard_agents::LaunchPlan> {
        let mut plan = adapter(provider).query_plan(&self.data_root);
        if let Some(home) = home {
            plan.env.insert(
                conversation_store(provider)?.variable.into(),
                home.as_os_str().into(),
            );
        }
        Settings::load(&self.data_root)?.scope_mcp_servers(provider, &mut plan, None)?;
        Ok(plan)
    }

    /// Finds the agent's saved conversations, or one by ID. Runs off the
    /// controller thread, as `model_catalog_query` does.
    pub fn conversations_query(
        &self,
        provider: Provider,
        home: &Path,
        id: Option<String>,
    ) -> Result<BackgroundQuery> {
        let plan = self.query_plan(provider, Some(home))?;
        Ok(Box::new(move || {
            let conversations = adapter(provider).list_conversations(&plan, id.as_deref())?;
            Ok(serde_json::to_value(conversations)?)
        }))
    }

    /// Asks the agent's own CLI, which can take a moment: the returned query
    /// runs off the controller thread.
    pub fn model_catalog_query(&self, provider: Provider) -> Result<BackgroundQuery> {
        ensure!(
            adapter(provider).takes_model_options(),
            "Forkyard cannot choose a model for {}",
            provider.label()
        );
        let plan = self.query_plan(provider, None)?;
        Ok(Box::new(move || {
            Ok(serde_json::to_value(adapter(provider).list_models(&plan)?)?)
        }))
    }

    /// Adds a session that continues a conversation an agent saved on its own,
    /// without starting it. Importing one again returns the session it became.
    pub fn import_conversation(
        &mut self,
        conversation: &SavedConversation,
        home: &Path,
    ) -> Result<SessionId> {
        conversation.validate()?;
        let provider = conversation.provider;
        let agent = provider.label();
        let store = conversation_store(provider)?;
        let home = home
            .canonicalize()
            .with_context(|| format!("{agent}'s data folder is unavailable"))?;
        if let Some(id) = self
            .workspace
            .sessions
            .iter()
            .find(|s| {
                s.provider == provider
                    && s.kind == SessionKind::Agent
                    && s.provider_session_id.as_deref() == Some(&conversation.id)
                    && s.imported
                        .as_ref()
                        .map(|origin| origin.home.clone())
                        .or_else(|| store.home().ok().and_then(|p| p.canonicalize().ok()))
                        == Some(home.clone())
            })
            .map(|s| s.id)
        {
            if self.workspace.session(id)?.is_archived() {
                self.restore_session(id)?;
            }
            return Ok(id);
        }
        let cwd = conversation.cwd.canonicalize().with_context(|| {
            format!(
                "Working folder is unavailable: {}",
                conversation.cwd.display()
            )
        })?;
        ensure!(
            cwd.is_dir(),
            "The session's working folder is not a directory"
        );
        let folder = inspect_folder(&cwd)?;
        // Prefer the most specific folder. When projects share it, prefer
        // the one based on the branch in this checkout.
        let project = self
            .workspace
            .projects
            .iter()
            .flat_map(|project| {
                project.folders().into_iter().filter_map(move |folder| {
                    folder.path.canonicalize().ok().map(|path| (project, path))
                })
            })
            .filter(|(_, path)| cwd.starts_with(path))
            .max_by_key(|(project, path)| {
                (
                    path.components().count(),
                    project.base_branch() == folder.target_branch.as_deref(),
                )
            })
            .map(|(project, _)| project.id);
        let title = conversation.title();
        self.commit(|state| {
            let project = match project {
                Some(project) => project,
                None => state.add_project(
                    cwd.file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_else(|| format!("{agent} project")),
                    folder.path.clone(),
                    folder.target_branch.clone().unwrap_or_default(),
                )?,
            };
            let id = state.create_session(project, title, "", provider, SessionRole::Worker)?;
            let session = state.session_mut(id)?;
            session.status = SessionStatus::Idle;
            session.provider_session_id = Some(conversation.id.clone());
            session.working_directory = Some(cwd.clone());
            // Importing never grants access to the rest of an existing multi-folder project.
            session.folders = vec![ProjectFolder {
                path: cwd,
                target_branch: None,
            }];
            session.imported = Some(ImportedSession {
                transcript: conversation
                    .path
                    .as_ref()
                    .filter(|path| path.is_absolute() && path.starts_with(&home))
                    .cloned(),
                home,
            });
            Ok(id)
        })
    }

    pub fn create_session(&mut self, request: SessionRequest) -> Result<SessionId> {
        self.create_session_with_base(request, None)
    }

    fn create_subsession(
        &mut self,
        parent: &Session,
        title: String,
        prompt: String,
    ) -> Result<SessionId> {
        ensure!(
            parent.kind == SessionKind::Agent
                && parent.role == SessionRole::Worker
                && !parent.archive_requested
                && !parent.worktree_review
                && !parent.bulk_worktree_cleanup,
            "Create subsessions from a worker doing project work"
        );
        self.workspace.check_subsession_capacity(parent.id)?;
        ensure!(!title.trim().is_empty(), "Give the subsession a title");
        ensure!(!prompt.trim().is_empty(), "Give the subsession a task");
        let primary = parent
            .worktree
            .clone()
            .context("The parent session needs a managed Git worktree to create subsessions")?;
        let folders = if parent.folders.is_empty() {
            self.workspace
                .projects
                .iter()
                .find(|p| p.id == parent.project_id)
                .context("Project not found")?
                .folders()
        } else {
            parent.folders.clone()
        };
        let mut sources = vec![(folders[0].clone(), primary)];
        for folder in folders.into_iter().skip(1) {
            if let Some(worktree) = parent
                .additional_worktrees
                .iter()
                .find(|w| w.repository == folder.path)
            {
                sources.push((folder, worktree.worktree.clone()));
            }
        }
        self.create_session_with_base(
            SessionRequest {
                model_options: parent.model_options.clone(),
                project_id: parent.project_id,
                title,
                prompt,
                provider: parent.provider,
                kind: SessionKind::Agent,
                role: SessionRole::Worker,
                isolated: true,
                base_branch: None,
                parent: Some(parent.id),
                todo: None,
            },
            Some(sources),
        )
    }

    fn create_session_with_base(
        &mut self,
        request: SessionRequest,
        subsession_base: Option<Vec<(ProjectFolder, ManagedWorktree)>>,
    ) -> Result<SessionId> {
        let SessionRequest {
            model_options,
            project_id,
            title,
            prompt,
            provider,
            kind,
            role,
            isolated,
            base_branch,
            parent,
            todo,
        } = request;
        ensure!(
            role != SessionRole::Integrator,
            "Merge agents are started by the project queue"
        );
        if let Some(options) = &model_options {
            ensure!(
                kind == SessionKind::Agent && adapter(provider).takes_model_options(),
                "Forkyard cannot choose a model for {}",
                if kind == SessionKind::Agent {
                    provider.label()
                } else {
                    "a terminal"
                }
            );
            options.validate()?;
        }
        let project_id = if role == SessionRole::Coordinator {
            self.ensure_manager_project()?
        } else {
            project_id
        };
        let project = self
            .workspace
            .projects
            .iter()
            .find(|p| p.id == project_id)
            .context("Project not found")?
            .clone();
        ensure!(
            !project.miscellaneous,
            "Start maintenance sessions from Settings"
        );
        ensure!(
            !project.manager || role == SessionRole::Coordinator,
            "Choose a project for worker sessions and terminals"
        );
        let base_branch = base_branch
            .map(|branch| branch.trim().to_owned())
            .or_else(|| project.base_branch().map(str::to_owned));
        let initial_name_pending =
            title.trim().is_empty() && kind == SessionKind::Agent && role == SessionRole::Worker;
        let folders = subsession_base.as_ref().map_or_else(
            || project.folders(),
            |sources| sources.iter().map(|(folder, _)| folder.clone()).collect(),
        );
        // One readable name per session: worktrees/<repository>/<word-word-word>.
        let locations = forkyard_git::worktree_locations(
            &self.data_root.join("worktrees"),
            &folders.iter().map(|f| f.path.as_path()).collect::<Vec<_>>(),
        );
        let title = if title.trim().is_empty() {
            let line = prompt.split_whitespace().collect::<Vec<_>>().join(" ");
            if line.is_empty() {
                format!("{} session", provider.label())
            } else {
                let mut title: String = line.chars().take(56).collect();
                if line.chars().count() > 56 {
                    title.push('…');
                }
                title
            }
        } else {
            title.trim().to_owned()
        };
        let id = self.commit(|state| {
            let id = state.create_session(project_id, title, prompt, provider, role)?;
            state.transition(id, SessionStatus::Provisioning)?;
            let session = state.session_mut(id)?;
            session.model_options = model_options;
            session.kind = kind;
            session.initial_name_pending = initial_name_pending;
            session.parent_session_id = parent;
            session.subsession = subsession_base.is_some();
            session.folders = folders.clone();
            session.working_directory = Some(if session.subsession {
                locations[0].clone()
            } else {
                project.repository.clone()
            });
            // The session has the todo from the start, or it is not started.
            if let Some(todo) = todo {
                state
                    .claim_todo(id, todo)
                    .context("The new session could not be given the todo")?;
            }
            Ok(id)
        })?;
        if isolated && kind == SessionKind::Agent && role == SessionRole::Worker {
            let sender = self.sender.clone();
            let wake = self.wake.clone();
            std::thread::spawn(move || {
                let mut outcome = Provisioned {
                    id,
                    folders,
                    primary: None,
                    additional: vec![],
                    error: None,
                };
                for (index, folder) in outcome.folders.iter_mut().enumerate() {
                    let location = &locations[index];
                    let result = if let Some(sources) = &subsession_base {
                        forkyard_git::provision_subsession_worktree(
                            &folder.path,
                            &sources[index].1,
                            location,
                            id,
                        )
                    } else {
                        // A plain folder (or an unborn repository) may have gained a
                        // usable branch since registration. Recheck on this worker
                        // thread so Git discovery never blocks the UI. Existing
                        // integration targets are validated by provision_worktree.
                        if folder.target_branch.is_none() {
                            match inspect_folder(&folder.path) {
                                Ok(refreshed) => folder.target_branch = refreshed.target_branch,
                                Err(error) => {
                                    outcome.error = Some(format!("{error:#}"));
                                    break;
                                }
                            }
                        }
                        let Some(branch) = &folder.target_branch else {
                            continue;
                        };
                        let branch = if index == 0 {
                            base_branch.as_deref().unwrap_or(branch)
                        } else {
                            branch
                        };
                        forkyard_git::provision_worktree(&folder.path, branch, location, id)
                    };
                    match result {
                        Ok(worktree) => {
                            if index == 0 {
                                outcome.primary = Some(worktree);
                            } else {
                                outcome.additional.push(AdditionalWorktree {
                                    repository: folder.path.clone(),
                                    worktree,
                                });
                            }
                        }
                        Err(error) => {
                            outcome.error = Some(format!("{error:#}"));
                            break;
                        }
                    }
                }
                let _ = sender.send(outcome);
                wake();
            });
        } else {
            self.commit(|state| state.transition(id, SessionStatus::Idle))?;
            if let Err(error) = self.start_session(id) {
                self.fail(id, &error);
            }
        }
        Ok(id)
    }

    pub fn start_session(&mut self, id: SessionId) -> Result<()> {
        self.runtime.retry_history(id);
        self.start_session_when_ready(id)
    }

    fn start_session_when_ready(&mut self, id: SessionId) -> Result<()> {
        ensure!(!self.runtime.is_running(id), "Session is already running");
        let session = self.workspace.session(id)?.clone();
        ensure!(
            !session.is_archived(),
            "Restore this session before reconnecting"
        );
        ensure!(
            session.status != SessionStatus::Provisioning,
            "The worktree is still being created"
        );
        ensure!(
            !session.subsession
                || (session.worktree.is_some()
                    && session.additional_worktrees.len() + 1 == session.folders.len()),
            "Subsession worktree setup did not finish. Review the error, then archive this subsession and create a new one."
        );
        let mut folders = self.workspace.working_folders(id)?;
        if session.role == SessionRole::Integrator {
            ensure!(
                self.assigned_merge(id)?.status.is_active(),
                "Merge assignment is closed"
            );
        }
        if session.role == SessionRole::Integrator {
            std::fs::create_dir_all(&folders[0])?;
        }
        // Successful cleanup removes secondary folders. The maintenance cwd
        // stays available so a stopped cleanup session can still be resumed.
        if session.bulk_worktree_cleanup {
            let primary = folders[0].clone();
            folders.retain(|folder| *folder == primary || folder.is_dir());
            ensure!(
                !session.worktree_cleanup_paths.is_empty(),
                "Cleanup setup was interrupted. Archive this session and start cleanup from Settings again."
            );
        }
        for folder in &folders {
            ensure!(
                folder.is_dir(),
                "Working folder is unavailable: {}",
                folder.display()
            );
        }
        if !self.runtime.prepare_history(id)? {
            if !self.pending_resume.contains(&id) {
                self.pending_resume.push_back(id);
            }
            return Ok(());
        }
        let run_directory = self.runtime.run_directory(id)?;
        let token = self.control.authorize(id)?;
        let manager = session.role == SessionRole::Coordinator;
        let prompt = if session.archive_prompt_pending {
            prompts::archive_prepare(&self.data_root)?
        } else if self
            .workspace
            .companion_messages
            .iter()
            .any(|m| m.session_id == id && m.status == CompanionMessageStatus::Queued)
            || session
                .provider_session_id
                .as_ref()
                .is_some_and(|id| !id.trim().is_empty())
        {
            String::new()
        } else {
            session.prompt.clone()
        };
        let mut instructions = session_instructions(&session, &self.data_root)?;
        if folders.len() > 1 {
            instructions.push_str(&format!(
                "\nProject folders: {}",
                folders
                    .iter()
                    .map(|p| p.display().to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        let adapter = adapter(session.provider);
        let commands = forkyard_protocol::tools::shell_commands(match session.role {
            SessionRole::Coordinator => "manager",
            SessionRole::Integrator => "integrator",
            _ => "worker",
        });
        // Tests must never touch the user's own configuration of an agent.
        if !cfg!(test) && session.kind == SessionKind::Agent {
            // What it sets up is not per launch, so it covers every kind of
            // session. Best effort: without it the agent asks before it works
            // in a worktree, or keeps Forkyard's commands in its sandbox, where
            // they say so when they fail.
            let worktrees = self.data_root.join("worktrees");
            let _ = adapter.prepare(&UserSetup {
                commands: &forkyard_protocol::tools::every_shell_command(),
                worktrees: &std::fs::canonicalize(&worktrees).unwrap_or(worktrees),
            });
        }
        let blank_agent = session.kind == SessionKind::Agent && prompt.is_empty();
        let waits_for_prompt = blank_agent && adapter.session_start_requires_prompt();
        let mut plan = if session.kind == SessionKind::Terminal {
            shell_plan(&folders[0])
        } else {
            adapter.launch(&LaunchContext {
                session_id: id,
                folders: &folders,
                prompt: &prompt,
                instructions: &instructions,
                resume_id: session.provider_session_id.as_deref(),
                imported_home: session
                    .imported
                    .as_ref()
                    .map(|origin| origin.home.as_path()),
                helper: &self.runtime.helper()?,
                session_state_directory: &self.runtime.session_directory(id),
                session_directory: &run_directory,
                control_address: &self.control.address,
                control_token: &token,
                manager,
                mcp: !session.cli_commands,
                commands: &commands,
                model: session.model_options.as_ref(),
            })?
        };
        if session.role == SessionRole::Integrator {
            plan.env.insert("FORKYARD_ROLE".into(), "integrator".into());
        }
        if let Some(transcript) = session
            .imported
            .as_ref()
            .and_then(|origin| origin.transcript.as_ref())
        {
            forkyard_protocol::agent::seed_observer_transcript(&run_directory, transcript)?;
        }
        // Once the plan names the agent's home, which says what servers it has.
        if session.kind == SessionKind::Agent {
            let project = self
                .workspace
                .projects
                .iter()
                .find(|project| project.id == session.project_id)
                .context("Project not found")?;
            Settings::load(&self.data_root)?.scope_mcp_servers(
                session.provider,
                &mut plan,
                Some(&project.repository),
            )?;
        }
        // Tests never run the user's own agent. Best effort: when it fails,
        // the agent says in the terminal what is in the way.
        if !cfg!(test)
            && session.kind == SessionKind::Agent
            && let Some(conversation) = session
                .provider_session_id
                .as_deref()
                .filter(|id| !id.trim().is_empty())
        {
            let _ = adapter.reclaim(&plan, conversation);
        }
        self.commit(|state| {
            state.transition(id, SessionStatus::Running)?;
            if waits_for_prompt {
                state.transition(id, SessionStatus::Idle)?;
            }
            let session = state.session_mut(id)?;
            session.last_error = None;
            session.resume_on_startup = session.kind == SessionKind::Agent;
            Ok(())
        })?;
        self.pending_resume.retain(|pending| *pending != id);
        self.stopping.remove(&id);
        if blank_agent && !waits_for_prompt {
            self.awaiting_session_start.insert(id);
        }
        if let Err(error) = self.runtime.start(
            id,
            &plan,
            (session.kind == SessionKind::Agent).then_some(session.provider),
            run_directory,
        ) {
            self.control.revoke(id);
            self.fail(id, &error);
            return Err(error);
        }
        if session.archive_prompt_pending {
            self.commit(|state| {
                state.session_mut(id)?.archive_prompt_pending = false;
                Ok(())
            })?;
        }
        Ok(())
    }

    pub(crate) fn fail(&mut self, id: SessionId, error: &anyhow::Error) {
        self.pending_resume.retain(|pending| *pending != id);
        self.awaiting_session_start.remove(&id);
        let message = format!("{error:#}");
        let result = self.commit(|state| {
            let session = state.session_mut(id)?;
            session.status = SessionStatus::Failed;
            session.last_error = Some(message.clone());
            session.resume_on_startup = false;
            session.paused = false;
            session.seen = false;
            Ok(())
        });
        self.notice = Some(result.err().map(|e| format!("{e:#}")).unwrap_or(message));
    }

    pub fn send_message(&mut self, id: SessionId, text: &str) -> Result<()> {
        ensure!(
            self.workspace.session(id)?.kind == SessionKind::Agent,
            "Use the Terminal pane to type shell commands"
        );
        ensure!(!text.trim().is_empty(), "Message is empty");
        let status = self.workspace.session(id)?.status;
        ensure!(
            status == SessionStatus::Running || status.can_transition_to(SessionStatus::Running),
            "This session cannot accept a message in its current state"
        );
        self.runtime.send_message(id, text)?;
        self.message_submitted(id, status)
    }

    pub(crate) fn message_submitted(&mut self, id: SessionId, status: SessionStatus) -> Result<()> {
        self.awaiting_session_start.remove(&id);
        let session = self.workspace.session(id)?;
        if status != SessionStatus::Running || session.paused || session.seen {
            self.commit(|state| {
                if status != SessionStatus::Running {
                    state.transition(id, SessionStatus::Running)?;
                }
                let session = state.session_mut(id)?;
                session.paused = false;
                session.seen = false;
                Ok(())
            })?;
        }
        Ok(())
    }

    pub fn stop_session(&mut self, id: SessionId) -> Result<()> {
        self.commit(|state| {
            let session = state.session_mut(id)?;
            session.resume_on_startup = false;
            if session.bulk_worktree_cleanup && session.status == SessionStatus::Provisioning {
                session.status = SessionStatus::Interrupted;
            }
            Ok(())
        })?;
        self.pending_resume.retain(|pending| *pending != id);
        self.awaiting_session_start.remove(&id);
        self.stopping.insert(id);
        self.control.revoke(id);
        self.runtime.stop(id)
    }

    pub(crate) fn is_stopping(&self, id: SessionId) -> bool {
        self.stopping.contains(&id)
    }

    pub fn rename_session(&mut self, id: SessionId, title: &str) -> Result<()> {
        self.commit(|state| state.rename_session(id, title))
    }

    pub fn can_pause_session(&self, id: SessionId) -> bool {
        self.workspace.session(id).is_ok_and(|session| {
            activity::eligible(session)
                && self.workspace.check_session_removal(id).is_ok()
                && !crate::session_activity::for_session(self, session).working
        })
    }

    pub fn set_session_paused(&mut self, id: SessionId, paused: bool) -> Result<()> {
        ensure!(
            !paused || self.can_pause_session(id),
            "Wait for the agent to finish working before pausing this session"
        );
        self.commit(|state| state.set_session_paused(id, paused))
    }

    /// Record that the user has looked at this session since its last activity.
    pub fn mark_session_seen(&mut self, id: SessionId) -> Result<()> {
        if self.workspace.session(id)?.seen {
            return Ok(());
        }
        self.commit(|state| {
            state.session_mut(id)?.seen = true;
            Ok(())
        })
    }

    pub fn archive_session(&mut self, id: SessionId) -> Result<()> {
        self.workspace.check_session_removal(id)?;
        self.stop_session(id)?;
        self.stop_session_terminals(id)?;
        self.commit(|state| {
            state.archive_session(id)?;
            if !state.pending_worktree_cleanup.contains(&id) {
                state.pending_worktree_cleanup.push(id);
            }
            Ok(())
        })?;
        Ok(())
    }

    pub fn begin_archive(&mut self, id: SessionId) -> Result<()> {
        self.workspace.check_session_removal(id)?;
        let session = self.workspace.session(id)?.clone();
        ensure!(!session.is_archived(), "Session is already archived");
        if session.kind != SessionKind::Agent
            || session.worktree_review
            || session.bulk_worktree_cleanup
        {
            return self.archive_session(id);
        }
        ensure!(
            !session.archive_ready,
            "This session is already finishing its archive"
        );
        if session.archive_requested {
            return Ok(());
        }
        ensure!(
            !self
                .workspace
                .questions
                .iter()
                .any(|q| q.from_session == id && q.answer.is_none() && !q.dismissed),
            "Answer or dismiss this session's open question before starting archive wrap-up"
        );
        // Read first, so an unusable edit of the request stops the archive
        // before it is recorded as started.
        let request = prompts::archive_prepare(&self.data_root)?;
        let was_running = self.runtime.is_running(id);
        self.commit(|state| {
            let session = state.session_mut(id)?;
            session.archive_requested = true;
            session.archive_prompt_pending = !was_running;
            Ok(())
        })?;
        if was_running {
            self.send_message(id, &request)?;
        } else {
            self.start_session(id)?;
        }
        Ok(())
    }

    pub fn cancel_archive(&mut self, id: SessionId) -> Result<()> {
        let session = self.workspace.session(id)?.clone();
        ensure!(session.archive_requested, "Archive wrap-up is not active");
        self.archive_finalize_after.remove(&id);
        self.commit(|state| {
            let session = state.session_mut(id)?;
            session.archive_requested = false;
            session.archive_prompt_pending = false;
            session.archive_ready = false;
            session.archive_summary = None;
            Ok(())
        })?;
        if self.runtime.is_running(id) {
            self.stop_session(id)?;
        }
        Ok(())
    }

    fn finish_archive_from_agent(&mut self, id: SessionId, summary: String) -> Result<Value> {
        let session = self.workspace.session(id)?;
        ensure!(
            session.archive_requested,
            "This session was not asked to prepare for archive"
        );
        ensure!(
            session.kind == SessionKind::Agent,
            "Only the requested agent can finish archive wrap-up"
        );
        ensure!(
            !self
                .workspace
                .questions
                .iter()
                .any(|q| q.from_session == id && q.answer.is_none() && !q.dismissed),
            "Resolve or dismiss your open user questions before finishing archive wrap-up"
        );
        self.commit(|state| {
            let session = state.session_mut(id)?;
            session.archive_ready = true;
            session.archive_summary = Some(summary.chars().take(4000).collect());
            Ok(())
        })?;
        self.archive_finalize_after
            .insert(id, Instant::now() + Duration::from_millis(1200));
        Ok(
            json!({"status":"ready_to_archive","message":"Forkyard will archive this session after this tool reply returns."}),
        )
    }

    pub fn restore_session(&mut self, id: SessionId) -> Result<()> {
        self.workspace.check_session_restore(id)?;
        let trees = self.restorable_worktrees(id)?;
        for (repository, tree) in trees {
            if !tree.path.exists() {
                forkyard_git::worktree_cleanup::restore(&repository, &tree.path, &tree.branch)?;
            }
        }
        ensure!(
            !self.runtime.is_running(id) && !self.session_terminals_running(id),
            "This session is still stopping"
        );
        self.commit(|state| {
            state.restore_session(id)?;
            state
                .pending_worktree_cleanup
                .retain(|pending| *pending != id);
            Ok(())
        })
    }

    pub fn delete_session(&mut self, id: SessionId) -> Result<()> {
        self.delete_session_with_worktrees(id, None)
    }

    pub(crate) fn delete_session_with_worktrees(
        &mut self,
        id: SessionId,
        confirmed_worktrees: Option<&[PathBuf]>,
    ) -> Result<()> {
        ensure!(
            !self.workspace.session(id)?.bulk_worktree_cleanup
                || !self.live_worktree_sessions().contains(&id),
            "Stop the cleanup session before deleting its history"
        );
        self.workspace.check_session_removal(id)?;
        self.stop_session(id)?;
        self.stop_session_terminals(id)?;
        self.commit(|state| {
            crate::worktrees::queue_deleted_worktrees(state, id, confirmed_worktrees)?;
            state.delete_session(id)
        })?;
        Ok(())
    }

    pub fn open_shell(&mut self, id: SessionId) -> Result<()> {
        let session = self.workspace.session(id)?;
        ensure!(
            !session.is_archived(),
            "Restore this session before opening a terminal"
        );
        ensure!(
            session.status != SessionStatus::Provisioning,
            "Wait for the worktree to finish preparing"
        );
        if session.kind == SessionKind::Terminal {
            return self.start_session(id);
        }
        let folders = self.workspace.working_folders(id)?;
        self.runtime.start_shell(id, &folders[0])?;
        self.adopt_legacy_terminals()?;
        self.commit(|state| {
            if let Some(tab) = state.terminals.iter_mut().find(|tab| tab.id == id) {
                tab.closed = false;
            }
            Ok(())
        })
    }

    pub fn answer_question(&mut self, id: uuid::Uuid, answer: String) -> Result<()> {
        ensure!(!answer.trim().is_empty(), "Answer is empty");
        self.commit(|state| {
            let question = state
                .questions
                .iter_mut()
                .find(|q| q.id == id)
                .context("Question not found")?;
            ensure!(question.is_pending(), "Question is no longer pending");
            question.answer = Some(answer);
            question.delivered = false;
            Ok(())
        })
    }

    fn commit_provisioned(&mut self, outcome: Provisioned) -> Result<()> {
        self.commit(|state| {
            let project_id = state.session(outcome.id)?.project_id;
            let project = state
                .projects
                .iter_mut()
                .find(|p| p.id == project_id)
                .context("Project not found")?;
            // Only fill missing metadata for the same registered folders. Do
            // not replace project edits or change older sessions' snapshots.
            for folder in &outcome.folders {
                if project.repository == folder.path && project.target_branch.is_empty() {
                    project.target_branch = folder.target_branch.clone().unwrap_or_default();
                }
                if let Some(existing) = project.additional_folders.iter_mut().find(|existing| {
                    existing.path == folder.path && existing.target_branch.is_none()
                }) {
                    existing.target_branch = folder.target_branch.clone();
                }
            }
            let session = state.session_mut(outcome.id)?;
            session.folders = outcome.folders;
            if let Some(primary) = outcome.primary {
                session.working_directory = Some(primary.path.clone());
                session.worktree = Some(primary);
            }
            session.additional_worktrees = outcome.additional;
            session.status = if outcome.error.is_some() {
                SessionStatus::Failed
            } else {
                SessionStatus::Idle
            };
            session.last_error = outcome.error;
            Ok(())
        })
    }

    pub fn add_todo(
        &mut self,
        owner: TodoOwner,
        kind: TodoKind,
        title: &str,
        details: &str,
        images: &[NewTodoImage],
    ) -> Result<uuid::Uuid> {
        self.add_todo_in(owner, None, kind, title, details, images)
    }

    /// Adds a todo or a note under a section of the list, or under none.
    pub fn add_todo_in(
        &mut self,
        owner: TodoOwner,
        section: Option<uuid::Uuid>,
        kind: TodoKind,
        title: &str,
        details: &str,
        images: &[NewTodoImage],
    ) -> Result<uuid::Uuid> {
        let files = todo_images::save(&self.data_root, images)?;
        let id = self.commit(|state| {
            let id = state.add_todo(owner, kind, title, details)?;
            state.change_todo_images(id, files.images(), &[])?;
            if section.is_some() {
                state.place_todo(id, section, None)?;
            }
            Ok(id)
        })?;
        files.keep();
        Ok(id)
    }

    pub fn edit_todo(
        &mut self,
        id: uuid::Uuid,
        title: &str,
        details: &str,
        images: &TodoImageChanges,
    ) -> Result<()> {
        let files = todo_images::save(&self.data_root, &images.add)?;
        self.commit(|state| {
            state.edit_todo(id, title, details)?;
            state.change_todo_images(id, files.images(), &images.remove)
        })?;
        files.keep();
        Ok(())
    }

    pub fn move_todo(&mut self, id: uuid::Uuid, before: Option<uuid::Uuid>) -> Result<()> {
        self.commit(|state| state.move_todo(id, before))
    }

    pub fn complete_todo(&mut self, id: uuid::Uuid, done: bool) -> Result<()> {
        self.commit(|state| state.complete_todo(id, done))
    }

    pub fn delete_todo(&mut self, id: uuid::Uuid) -> Result<()> {
        self.commit(|state| state.delete_todo(id))
    }

    pub fn place_todo(
        &mut self,
        id: uuid::Uuid,
        section: Option<uuid::Uuid>,
        before: Option<uuid::Uuid>,
    ) -> Result<()> {
        self.commit(|state| state.place_todo(id, section, before))
    }

    pub fn add_todo_section(&mut self, owner: TodoOwner, name: &str) -> Result<uuid::Uuid> {
        self.commit(|state| state.add_todo_section(owner, name))
    }

    pub fn rename_todo_section(&mut self, id: uuid::Uuid, name: &str) -> Result<()> {
        self.commit(|state| state.rename_todo_section(id, name))
    }

    pub fn move_todo_section(&mut self, id: uuid::Uuid, before: Option<uuid::Uuid>) -> Result<()> {
        self.commit(|state| state.move_todo_section(id, before))
    }

    pub fn delete_todo_section(&mut self, id: uuid::Uuid) -> Result<()> {
        self.commit(|state| state.delete_todo_section(id))
    }

    /// The user gives a session a todo from its project's list, and its agent
    /// is told to look at it. An agent that could not be told is not given it.
    pub fn assign_todo(&mut self, id: uuid::Uuid, session: SessionId, text: &str) -> Result<()> {
        self.workspace.check_todo_claim(session, id)?;
        self.send_message(session, text)?;
        self.commit(|state| state.claim_todo(session, id))
    }

    /// What `forkyard list-todos` prints: the caller's own list and its
    /// project's, without the completed todos unless they are asked for.
    fn todo_listing(&self, actor: &Session, done: bool) -> Value {
        let list = |owner| {
            self.workspace
                .todos_by_section(owner)
                .into_iter()
                .filter(|todo| done || !todo.done)
                .map(|todo| {
                    let mut value = todo_json(todo, &self.data_root);
                    if let Some(section) = self.workspace.todo_section_name(todo) {
                        value["section"] = json!(section);
                    }
                    value
                })
                .collect::<Vec<_>>()
        };
        json!({
            "session": list(TodoOwner::Session(actor.id)),
            "project": list(TodoOwner::Project(actor.project_id)),
            "instruction": "Run `forkyard claim-todo ID` to move a todo from the project's list to your session's. Only the user edits, completes and deletes todos and notes. `images` are files you can open. `section` is the heading the user filed an item under.",
        })
    }

    pub fn dismiss_question(&mut self, session: SessionId, id: uuid::Uuid) -> Result<()> {
        self.commit(|state| {
            ensure!(
                !state.session(session)?.is_archived(),
                "This session is archived"
            );
            let question = state
                .questions
                .iter_mut()
                .find(|q| q.id == id && q.from_session == session)
                .context("Question not found in this session")?;
            ensure!(
                question.answer.is_none(),
                "Question has already been answered"
            );
            // Idempotent when a phone retries after losing the acknowledgement.
            question.dismissed = true;
            Ok(())
        })
    }

    pub fn poll(&mut self) {
        while let Ok(outcome) = self.receiver.try_recv() {
            let id = outcome.id;
            let succeeded = outcome.error.is_none();
            let result = self.commit_provisioned(outcome).and_then(|()| {
                if succeeded {
                    self.start_session(id)
                } else {
                    Ok(())
                }
            });
            if let Err(error) = result {
                self.fail(id, &error);
            }
        }
        if let Err(error) = self.poll_runtime() {
            self.notice = Some(format!("Session host: {error:#}"));
            return; // Do not resume or deliver input against stale runtime state.
        }
        self.poll_command_runs();
        self.poll_workflows();
        if let Err(error) = self.poll_worktree_cleanup() {
            self.notice = Some(format!("Worktree cleanup: {error:#}"));
        }
        self.poll_bulk_worktree_scan();
        // Retry one queued connection per frame while its journal loads in the
        // background. Explicit starts use the same queue as startup reconnects.
        if let Some(id) = self.pending_resume.pop_front()
            && !self.runtime.is_running(id)
            && let Err(error) = self.start_session_when_ready(id)
        {
            self.fail(
                id,
                &error.context("Could not reconnect this agent. Use Resume to retry"),
            );
        }
        match self.control.drain() {
            Ok(calls) => {
                for call in calls {
                    self.dispatch_control_call(call);
                }
            }
            Err(error) => self.notice = Some(format!("Session tools: {error:#}")),
        }
        self.poll_subsession_reads(Instant::now());
        let ready = self
            .archive_finalize_after
            .iter()
            .filter(|(_, deadline)| **deadline <= Instant::now())
            .map(|(id, _)| *id)
            .collect::<Vec<_>>();
        for id in ready {
            self.archive_finalize_after.remove(&id);
            if self
                .workspace
                .session(id)
                .is_ok_and(|session| session.archive_ready && session.archive_requested)
                && let Err(error) = self.archive_session(id)
            {
                self.notice = Some(format!("Could not archive session: {error:#}"));
            }
        }
        if let Err(error) = self.adopt_legacy_terminals() {
            self.notice = Some(format!("Terminal tabs: {error:#}"));
        }
        self.poll_companion();
        if let Err(error) = self.reconcile_questions() {
            self.notice = Some(format!("Question history: {error:#}"));
        }
        if let Err(error) = self.deliver_companion_messages() {
            self.notice = Some(format!("Companion message queue: {error:#}"));
        }
        if let Err(error) = self.deliver_pending() {
            self.notice = Some(format!("{error:#}"));
        }
        self.poll_push();
        if let Err(error) = self.poll_merge_queue() {
            self.notice = Some(format!("Merge queue: {error:#}"));
        }
        for id in self.workspace.pending_session_deletions.clone() {
            let result = self.runtime.delete_session_history(id).and_then(|done| {
                if done {
                    self.commit(|state| {
                        state
                            .pending_session_deletions
                            .retain(|pending| *pending != id);
                        state.terminals.retain(|tab| tab.id != id);
                        Ok(())
                    })?;
                    self.stopping.remove(&id);
                }
                Ok(())
            });
            if let Err(error) = result {
                self.notice = Some(format!(
                    "Session removed, but its local history could not be deleted: {error:#}. Forkyard will retry cleanup."
                ));
            }
        }
    }

    fn attach_host(&mut self) -> Result<()> {
        self.runtime.host.attach()?;
        let instance = self.runtime.host.instance();
        if self
            .workspace
            .runtime_checkpoint
            .is_some_and(|(previous, _)| previous == instance)
        {
            // The agents are still running from before this backend started.
            self.pending_resume.clear();
        } else {
            self.commit(|state| {
                state.runtime_checkpoint = Some((instance, 0));
                Ok(())
            })?;
        }
        self.poll_runtime()
    }

    fn reconcile_questions(&mut self) -> Result<()> {
        let closed = self
            .question_reconciler
            .poll(&self.data_root, &self.workspace)?;
        if !closed.is_empty() {
            self.commit(|state| {
                for question in &mut state.questions {
                    if question.is_pending() && closed.contains(&question.id) {
                        question.dismissed = true;
                    }
                }
                Ok(())
            })?;
        }
        Ok(())
    }

    fn poll_runtime(&mut self) -> Result<()> {
        let instance = self.runtime.host.instance();
        let offset = self
            .workspace
            .runtime_checkpoint
            .filter(|(id, _)| *id == instance)
            .map_or(0, |(_, offset)| offset);
        let updates = self.runtime.refresh(
            offset,
            self.workspace.sessions.iter().map(|s| s.id).collect(),
        )?;
        self.apply_host_updates(instance, updates)
    }

    fn apply_host_updates(
        &mut self,
        instance: uuid::Uuid,
        updates: Vec<(u64, RuntimeUpdate)>,
    ) -> Result<()> {
        if updates.is_empty() {
            return Ok(());
        }
        let before = self.workspace.clone();
        self.defer_save = true;
        let result = (|| {
            for (offset, update) in updates {
                if self
                    .workspace
                    .runtime_checkpoint
                    .is_some_and(|(id, current)| id == instance && current >= offset)
                {
                    continue;
                }
                self.apply_update(update)?;
                self.workspace.runtime_checkpoint = Some((instance, offset));
            }
            self.store.save(&self.workspace)
        })();
        self.defer_save = false;
        if result.is_err() {
            self.workspace = before;
        }
        result
    }

    fn apply_update(&mut self, update: RuntimeUpdate) -> Result<()> {
        let id = match &update {
            RuntimeUpdate::Ready(id)
            | RuntimeUpdate::Exited(id, _)
            | RuntimeUpdate::AttachTerminal(id, _, _)
            | RuntimeUpdate::TerminalExited(id, _)
            | RuntimeUpdate::CodexExited(id, _)
            | RuntimeUpdate::QuestionAnswered(id, _, _)
            | RuntimeUpdate::QuestionAsked(id, _, _, _, _)
            | RuntimeUpdate::QuestionsClosed(id, _)
            | RuntimeUpdate::ObservationError(id, _) => *id,
            RuntimeUpdate::Event(event) => event.session_id,
        };
        // Shutdown notifications and hook events can arrive after archive/delete.
        if !self
            .workspace
            .session(id)
            .is_ok_and(|session| !session.is_archived())
        {
            if matches!(update, RuntimeUpdate::Exited(..)) {
                self.stopping.remove(&id);
            }
            return Ok(());
        }
        match update {
            RuntimeUpdate::AttachTerminal(..)
            | RuntimeUpdate::TerminalExited(..)
            | RuntimeUpdate::CodexExited(..) => {}
            RuntimeUpdate::QuestionAsked(id, source, text, options, replayed) => {
                // thread/resume replays messages; never reopen an answered question
                // or duplicate a still-pending one when the connection changes.
                let existing = self
                    .workspace
                    .questions
                    .iter()
                    .find(|q| q.from_session == id && q.source.as_deref() == Some(&source))
                    .map(|q| q.id);
                // Older versions saved async questions without their provider ID.
                // Bind an exact legacy match once, preserving its local resolution.
                let legacy = self
                    .workspace
                    .questions
                    .iter()
                    .find(|q| {
                        replayed && q.from_session == id && q.source.is_none() && q.text == text
                    })
                    .cloned();
                if existing.is_none() || legacy.is_some() {
                    self.commit(|state| {
                        let question = match existing.or_else(|| legacy.as_ref().map(|q| q.id)) {
                            Some(id) => id,
                            None => state.ask_user(id, text)?,
                        };
                        let saved = state
                            .questions
                            .iter_mut()
                            .find(|q| q.id == question)
                            .expect("saved question");
                        saved.source = Some(source.clone());
                        saved.options = options;
                        if let Some(legacy) = legacy
                            && legacy.id != question
                        {
                            if saved.is_pending() {
                                saved.answer = legacy.answer;
                                saved.delivered = legacy.delivered;
                                saved.dismissed = legacy.dismissed;
                            }
                            // Retain the old record as history, but don't show
                            // two pending copies or send an old answer twice.
                            let old = state
                                .questions
                                .iter_mut()
                                .find(|q| q.id == legacy.id)
                                .unwrap();
                            old.source = Some(source);
                            old.dismissed = true;
                        }
                        Ok(())
                    })?;
                }
            }
            RuntimeUpdate::QuestionsClosed(id, sources) => {
                if self.workspace.questions.iter().any(|q| {
                    q.from_session == id
                        && q.is_pending()
                        && q.source
                            .as_ref()
                            .is_some_and(|source| sources.contains(source))
                }) {
                    self.commit(|state| {
                        for question in &mut state.questions {
                            if question.from_session == id
                                && question.is_pending()
                                && question
                                    .source
                                    .as_ref()
                                    .is_some_and(|source| sources.contains(source))
                            {
                                question.dismissed = true;
                            }
                        }
                        Ok(())
                    })?;
                }
            }
            RuntimeUpdate::QuestionAnswered(id, text, answer) => {
                self.commit(|state| {
                    let question = state.ask_user(id, text)?;
                    let saved = state
                        .questions
                        .iter_mut()
                        .find(|q| q.id == question)
                        .expect("saved question");
                    saved.answer = Some(answer);
                    saved.delivered = true;
                    Ok(())
                })?;
            }
            RuntimeUpdate::Ready(id) => {
                self.awaiting_session_start.remove(&id);
                if self.runtime.is_running(id) && !self.stopping.contains(&id) {
                    self.commit(|state| {
                        state.session_mut(id)?.status = SessionStatus::Idle;
                        Ok(())
                    })?;
                }
            }
            RuntimeUpdate::Exited(id, success) => {
                self.awaiting_session_start.remove(&id);
                self.control.revoke(id);
                let stopped = self.stopping.remove(&id);
                self.commit(|state| {
                    let session = state.session_mut(id)?;
                    session.resume_on_startup = false;
                    session.status = if session.last_error.is_some() && !stopped {
                        SessionStatus::Failed
                    } else if success && !stopped {
                        SessionStatus::Idle
                    } else {
                        SessionStatus::Interrupted
                    };
                    Ok(())
                })?;
            }
            RuntimeUpdate::ObservationError(id, message) => {
                self.runtime.record_notice(id,format!("Adapter observation stopped: {message}. Agent → Terminal remains available."))?;
            }
            RuntimeUpdate::Event(event) => {
                // Messages, streaming output and usage are already persisted in
                // the event journal; they do not change the workspace snapshot.
                if !matches!(
                    event.kind,
                    AgentEventKind::SessionStarted { .. }
                        | AgentEventKind::TurnStarted
                        | AgentEventKind::ToolStarted { .. }
                        | AgentEventKind::ToolFinished { .. }
                        | AgentEventKind::TurnFinished { .. }
                        | AgentEventKind::NeedsInput { .. }
                        | AgentEventKind::Error { .. }
                ) {
                    return Ok(());
                }
                let id = event.session_id;
                let running = self.runtime.is_running(id) && !self.stopping.contains(&id);
                let chat = self.runtime.chat_state(id);
                let needs_input = chat
                    .as_ref()
                    .is_some_and(|state| !state.requests.is_empty());
                let ready_on_start = running
                    && matches!(&event.kind, AgentEventKind::SessionStarted { provider_session_id, .. } if !provider_session_id.is_empty())
                    && self.awaiting_session_start.remove(&id);
                if matches!(
                    event.kind,
                    AgentEventKind::TurnStarted
                        | AgentEventKind::ToolStarted { .. }
                        | AgentEventKind::ToolFinished { .. }
                        | AgentEventKind::TurnFinished { .. }
                        | AgentEventKind::NeedsInput { .. }
                        | AgentEventKind::Error { .. }
                ) {
                    self.awaiting_session_start.remove(&id);
                }
                let previous = self.workspace.session(id)?;
                let mut session = previous.clone();
                // Native tool items are replayed when reconnecting. A new native
                // turn (or a live hook tool event) is what reactivates a session;
                // simply reconnecting or reading old output must keep it paused.
                if matches!(event.kind, AgentEventKind::Error { .. })
                    || (running
                        && matches!(
                            event.kind,
                            AgentEventKind::TurnStarted
                                | AgentEventKind::TurnFinished { .. }
                                | AgentEventKind::NeedsInput { .. }
                        ))
                    || (running
                        && chat.is_none()
                        && matches!(
                            event.kind,
                            AgentEventKind::ToolStarted { .. }
                                | AgentEventKind::ToolFinished { .. }
                        ))
                {
                    session.paused = false;
                    // New activity is something the user has not seen yet.
                    session.seen = false;
                }
                match &event.kind {
                    AgentEventKind::SessionStarted {
                        provider_session_id,
                        ..
                    } if !provider_session_id.is_empty() => {
                        session.provider_session_id = Some(provider_session_id.clone());
                        if ready_on_start {
                            session.status = SessionStatus::Idle;
                        }
                    }
                    AgentEventKind::TurnStarted
                    | AgentEventKind::ToolStarted { .. }
                    | AgentEventKind::ToolFinished { .. }
                        if running =>
                    {
                        session.status = SessionStatus::Running;
                        session.last_error = None;
                    }
                    AgentEventKind::TurnFinished { .. } if running => {
                        // A clarification may finish a turn before its answer arrives.
                        // Otherwise, naming is limited to the initial turn, even if
                        // the agent forgot to call the tool.
                        if !needs_input
                            && !self
                                .workspace
                                .questions
                                .iter()
                                .any(|question| question.from_session == id && !question.delivered)
                        {
                            session.initial_name_pending = false;
                        }
                        session.status = if needs_input {
                            SessionStatus::NeedsInput
                        } else {
                            SessionStatus::Idle
                        };
                    }
                    AgentEventKind::NeedsInput { .. } if running => {
                        session.status = SessionStatus::NeedsInput
                    }
                    AgentEventKind::Error { message } => {
                        session.last_error = Some(message.clone());
                        session.status = SessionStatus::Failed;
                        session.resume_on_startup = false;
                    }
                    _ => {}
                }
                // Replayed events and repeated tool updates often leave these
                // fields unchanged. Preserve atomic commits only for real edits.
                if session.status != previous.status
                    || session.provider_session_id != previous.provider_session_id
                    || session.last_error != previous.last_error
                    || session.resume_on_startup != previous.resume_on_startup
                    || session.paused != previous.paused
                    || session.seen != previous.seen
                    || session.initial_name_pending != previous.initial_name_pending
                {
                    self.commit(|state| {
                        *state.session_mut(id)? = session;
                        Ok(())
                    })?;
                }
                if running
                    && matches!(event.kind, AgentEventKind::TurnFinished { .. })
                    && !needs_input
                    && self.workspace.session(id)?.role == SessionRole::Integrator
                    && !self
                        .workspace
                        .questions
                        .iter()
                        .any(|q| q.from_session == id && !q.dismissed && !q.delivered)
                    && let Ok(job) = self.assigned_merge(id)
                    && job.status == IntegrationStatus::Resolving
                {
                    self.finish_merge(
                        id,
                        job.id,
                        false,
                        "The repair agent ended its turn without reporting a result.".into(),
                    )?;
                }
                if running && self.workspace.session(id)?.kind == SessionKind::Agent {
                    self.push_tracker.event(id, &event.kind);
                }
                let session = self.workspace.session(id)?;
                if session.role == SessionRole::Worker && !session.subsession {
                    let message = match event.kind {
                        AgentEventKind::TurnFinished { summary } => Some(format!(
                            "Worker {} finished a turn. {}",
                            id,
                            summary.unwrap_or_default()
                        )),
                        AgentEventKind::NeedsInput { reason } => {
                            Some(format!("Worker {} needs input: {}", id, reason))
                        }
                        _ => None,
                    };
                    if let Some(message) = message {
                        self.notify_manager(id, message)?;
                    }
                }
            }
        }
        Ok(())
    }

    fn notify_manager(&mut self, worker: SessionId, text: String) -> Result<bool> {
        let session = self.workspace.session(worker)?;
        if session.subsession {
            let Some(parent) = session
                .parent_session_id
                .filter(|id| self.workspace.session(*id).is_ok_and(|s| !s.is_archived()))
            else {
                return Ok(false);
            };
            self.queue_subsession_message(worker, parent, text)?;
            return Ok(true);
        }
        let manager = session
            .parent_session_id
            .filter(|id| self.workspace.session(*id).is_ok_and(|s| !s.is_archived()))
            .or_else(|| {
                self.workspace
                    .sessions
                    .iter()
                    .find(|s| {
                        s.role == SessionRole::Coordinator
                            && !s.is_archived()
                            && s.project_id == session.project_id
                    })
                    .map(|s| s.id)
            })
            .or_else(|| {
                self.workspace
                    .sessions
                    .iter()
                    .find(|s| s.role == SessionRole::Coordinator && !s.is_archived())
                    .map(|s| s.id)
            });
        let Some(manager) = manager else {
            return Ok(false);
        };
        self.commit(|state| {
            state.manager_notifications.push(ManagerNotification {
                id: uuid::Uuid::new_v4(),
                manager,
                text,
            });
            Ok(())
        })?;
        Ok(true)
    }

    fn queue_subsession_message(
        &mut self,
        sender: SessionId,
        recipient: SessionId,
        text: String,
    ) -> Result<(uuid::Uuid, &'static str)> {
        let from = self.workspace.session(sender)?;
        let to = self.workspace.session(recipient)?;
        let to_parent = from.subsession && from.parent_session_id == Some(recipient);
        ensure!(
            to_parent || (to.subsession && to.parent_session_id == Some(sender)),
            "You can message only your parent worker or your direct subsessions"
        );
        ensure!(!to.is_archived(), "The recipient is archived");
        ensure!(!text.trim().is_empty(), "Message is empty");
        let id = uuid::Uuid::new_v4();
        self.commit(|state| {
            let (messages, delivery) = if to_parent {
                (&mut state.subsession_inbox, "inbox")
            } else {
                (&mut state.subsession_messages, "prompt")
            };
            messages.push(SubsessionMessage {
                id,
                sender,
                recipient,
                text,
            });
            Ok((id, delivery))
        })
    }

    fn dispatch_control_call(&mut self, call: ControlCall) {
        let now = Instant::now();
        let result = if call.deadline <= now {
            Err("Tool request expired before execution; it was not performed".into())
        } else if call.tool == "read_subsession_message" {
            match self.prepare_subsession_read(&call, now) {
                Ok((query, until, None)) if until > now => {
                    self.pending_subsession_reads.push(PendingSubsessionRead {
                        call,
                        query,
                        until,
                    });
                    return;
                }
                Ok((_, _, message)) => Ok(Self::subsession_read_result(message)),
                Err(error) => Err(format!("{error:#}")),
            }
        } else {
            self.handle_tool(&call)
                .map_err(|error| format!("{error:#}"))
        };
        let _ = call.reply.send(result);
    }

    fn prepare_subsession_read(
        &self,
        call: &ControlCall,
        now: Instant,
    ) -> Result<(SubsessionInboxQuery, Instant, Option<&SubsessionMessage>)> {
        let query: SubsessionInboxQuery = serde_json::from_value(call.arguments.clone())?;
        ensure!(
            query.wait_seconds <= 10,
            "Wait must be between 0 and 10 seconds"
        );
        let message = Self::subsession_inbox_message(&self.workspace, call.actor, &query)?;
        // Leave time for the host to relay the reply. Keep spare control connections
        // so children can still post messages while parents are waiting.
        let until = (now + Duration::from_secs(query.wait_seconds)).min(
            call.deadline
                .checked_sub(Duration::from_secs(1))
                .unwrap_or(now),
        );
        if message.is_none() && until > now {
            ensure!(
                self.pending_subsession_reads.len() < 8,
                "Too many inbox waits. Check without waiting or try again shortly"
            );
        }
        Ok((query, until, message))
    }

    fn poll_subsession_reads(&mut self, now: Instant) {
        self.pending_subsession_reads.retain(|pending| {
            if pending.call.deadline <= now {
                return false;
            }
            let result = match Self::subsession_inbox_message(
                &self.workspace,
                pending.call.actor,
                &pending.query,
            ) {
                Ok(None) if now < pending.until => return true,
                Ok(message) => Ok(Self::subsession_read_result(message)),
                Err(error) => Err(format!("{error:#}")),
            };
            let _ = pending.call.reply.send(result);
            false
        });
    }

    fn subsession_inbox_message<'a>(
        workspace: &'a Workspace,
        actor: SessionId,
        query: &SubsessionInboxQuery,
    ) -> Result<Option<&'a SubsessionMessage>> {
        let parent = workspace.session(actor)?;
        ensure!(
            parent.role == SessionRole::Worker && !parent.is_archived(),
            "This tool requires an unarchived worker session"
        );
        if let Some(child) = query.session_id {
            ensure!(
                workspace.session(child).is_ok_and(|session| {
                    session.subsession && session.parent_session_id == Some(actor)
                }),
                "You can read messages only from your direct subsessions"
            );
        }
        let inbox = &workspace.subsession_inbox;
        let start = match query.after_message_id {
            Some(id) => {
                inbox
                    .iter()
                    .position(|message| message.recipient == actor && message.id == id)
                    .context("Message cursor was not found in your inbox")?
                    + 1
            }
            None => 0,
        };
        Ok(inbox[start..].iter().find(|message| {
            message.recipient == actor
                && query.session_id.is_none_or(|child| child == message.sender)
        }))
    }

    fn subsession_read_result(message: Option<&SubsessionMessage>) -> Value {
        match message {
            Some(message) => json!({"status":"received","message":message}),
            None => json!({"status":"empty"}),
        }
    }

    fn deliver_pending(&mut self) -> Result<()> {
        for question in self.workspace.questions.clone() {
            if question.delivered
                || question.dismissed
                || question.answer.is_none()
                || !self.runtime.is_running(question.from_session)
            {
                continue;
            }
            if self.workspace.session(question.from_session)?.status != SessionStatus::Idle {
                continue;
            }
            self.send_message(
                question.from_session,
                &format!(
                    "User answer to question {}:\n{}\n\nAnswer: {}",
                    question.id,
                    question.text,
                    question.answer.as_deref().unwrap_or_default()
                ),
            )?;
            self.commit(|state| {
                state
                    .questions
                    .iter_mut()
                    .find(|q| q.id == question.id)
                    .context("Question not found")?
                    .delivered = true;
                Ok(())
            })?;
        }
        for notification in self.workspace.manager_notifications.clone() {
            if !self.runtime.is_running(notification.manager)
                || self.workspace.session(notification.manager)?.status != SessionStatus::Idle
            {
                continue;
            }
            self.send_message(notification.manager, &notification.text)?;
            self.commit(|state| {
                state
                    .manager_notifications
                    .retain(|n| n.id != notification.id);
                Ok(())
            })?;
        }
        for message in self.workspace.subsession_messages.clone() {
            let recipient = self.workspace.session(message.recipient)?;
            if recipient.status != SessionStatus::Idle
                || recipient.archive_requested
                || !self.runtime.is_running(recipient.id)
            {
                continue;
            }
            let sender = self.workspace.session(message.sender)?;
            self.send_message(
                message.recipient,
                &format!(
                    "Forkyard session message from {:?} ({}):\n\n{}",
                    sender.title, sender.id, message.text
                ),
            )?;
            self.commit(|state| {
                state
                    .subsession_messages
                    .retain(|pending| pending.id != message.id);
                Ok(())
            })?;
        }
        Ok(())
    }

    pub(crate) fn handle_tool(&mut self, call: &ControlCall) -> Result<Value> {
        let actor = self.workspace.session(call.actor)?.clone();
        ensure!(!actor.is_archived(), "Session is archived");
        let manager = actor.role == SessionRole::Coordinator;
        let a = &call.arguments;
        let string = |key: &str| -> Result<String> {
            Ok(a[key]
                .as_str()
                .with_context(|| format!("Missing {key}"))?
                .to_owned())
        };
        if actor.role == SessionRole::Integrator {
            ensure!(
                matches!(
                    call.tool.as_str(),
                    "claim_merge"
                        | "finish_merge"
                        | "list_activity"
                        | "ask_user"
                        | "dismiss_question"
                ),
                "This tool is unavailable to merge agents"
            );
        }
        match call.tool.as_str() {
            "list_activity" => {
                ensure!(
                    a.as_object().is_some_and(|args| args.is_empty()),
                    "list_activity takes no arguments"
                );
                Ok(crate::session_activity::workspace_activity(self, actor.id))
            }
            "rename_session" => {
                ensure!(
                    a.get("session_id").is_none(),
                    "Rename only your own session"
                );
                self.commit(|state| state.name_session_from_task(call.actor, &string("title")?))?;
                Ok(json!({"title": self.workspace.session(call.actor)?.title, "status": "renamed"}))
            }
            "enqueue_merge" => self.enqueue_merge(
                call.actor,
                a["summary"].as_str().unwrap_or_default().to_owned(),
            ),
            // Sent by `forkyard merge-queue status --watch` when it reports a block.
            "acknowledge_merge_block" => {
                self.acknowledge_merge_block(call.actor, string("id")?.parse()?)
            }
            "claim_merge" => self.merge_assignment(call.actor),
            "finish_merge" => self.finish_merge(
                call.actor,
                string("id")?.parse()?,
                a["resolved"]
                    .as_bool()
                    .context("Say whether the repair is resolved")?,
                string("summary")?,
            ),
            "finish_archive" => self.finish_archive_from_agent(call.actor, string("summary")?),
            "ask_user" => {
                let id = self.commit(|state| state.ask_user(call.actor, string("question")?))?;
                Ok(
                    json!({"question_id":id,"status":"forwarded","instruction":"The user will answer in Forkyard. Finish this turn to receive the answer."}),
                )
            }
            "dismiss_question" => {
                let question = string("question_id")?.parse()?;
                self.dismiss_question(call.actor, question)?;
                Ok(json!({"status":"dismissed","question_id":question}))
            }
            "list_todos" => {
                let done = match a.get("done") {
                    None => false,
                    Some(done) => done.as_bool().context("done is true or false")?,
                };
                Ok(self.todo_listing(&actor, done))
            }
            "claim_todo" if !manager => {
                let id: uuid::Uuid = string("todo_id")?.parse().context("Give the todo's ID")?;
                self.commit(|state| state.claim_todo(call.actor, id))?;
                let todo = self.workspace.todos.iter().find(|todo| todo.id == id);
                Ok(
                    json!({"status":"claimed","todo":todo.map(|todo| todo_json(todo, &self.data_root))}),
                )
            }
            "list_run_commands" if !manager => Ok(self.run_command_listing(&actor)),
            "run_command" if !manager => self.run_command_for_agent(&actor, &string("name")?),
            "stop_run_command" if !manager => self.stop_command_for_agent(&actor, &string("name")?),
            "create_subsession" if !manager => {
                let id = self.create_subsession(&actor, string("title")?, string("prompt")?)?;
                Ok(json!({"session_id":id,"status":"starting"}))
            }
            "list_subsessions" if !manager => {
                let children = self
                    .workspace
                    .sessions
                    .iter()
                    .filter(|s| s.subsession && s.parent_session_id == Some(actor.id))
                    .map(|s| {
                        json!({"session_id":s.id,"title":s.title,"status":s.status,
                        "worktree":s.worktree,"additional_worktrees":s.additional_worktrees,
                        "last_error":s.last_error,"console_running":self.runtime.is_running(s.id)})
                    })
                    .collect::<Vec<_>>();
                let parent = actor.parent_session_id.filter(|_| actor.subsession);
                Ok(json!({"parent_session_id":parent,"subsessions":children}))
            }
            "send_subsession_message" if !manager => {
                let recipient = string("session_id")?.parse()?;
                let (id, delivery) =
                    self.queue_subsession_message(actor.id, recipient, string("message")?)?;
                Ok(json!({"message_id":id,"status":"queued","delivery":delivery}))
            }
            "ask_manager" | "report_progress" if !manager => {
                let text = string(if call.tool == "ask_manager" {
                    "question"
                } else {
                    "message"
                })?;
                if !self.notify_manager(call.actor, format!("Worker {}: {}", call.actor, text))? {
                    if call.tool == "report_progress" {
                        self.runtime.record_notice(call.actor, text)?;
                        return Ok(json!({"status":"recorded"}));
                    }
                    let id = self.commit(|state| state.ask_user(call.actor, text))?;
                    return Ok(json!({"question_id":id,"status":"forwarded_to_user"}));
                }
                Ok(
                    json!({"status":"forwarded","instruction":"Finish this turn to receive a reply."}),
                )
            }
            _ if !manager => anyhow::bail!("This tool requires a manager session"),
            "list_projects" => Ok(serde_json::to_value(
                self.workspace
                    .projects
                    .iter()
                    .filter(|p| p.is_user_project())
                    .collect::<Vec<_>>(),
            )?),
            "list_sessions" => Ok(serde_json::to_value(
                self.workspace
                    .sessions
                    .iter()
                    .filter(|s| {
                        a["project_id"]
                            .as_str()
                            .is_none_or(|id| s.project_id.to_string() == id)
                    })
                    .collect::<Vec<_>>(),
            )?),
            "inspect_session" => {
                let id = string("session_id")?.parse()?;
                let session = self.workspace.session(id)?.clone();
                let events = self
                    .runtime
                    .history(id)?
                    .into_iter()
                    .rev()
                    .take(30)
                    .collect::<Vec<_>>();
                Ok(
                    json!({"session":session,"events_newest_first":events,"history_loading":self.runtime.history_is_loading(id),"console_running":self.runtime.is_running(id)}),
                )
            }
            "create_session" => {
                let provider: Provider = serde_json::from_value(a["provider"].clone())?;
                let id = self.create_session(SessionRequest {
                    model_options: a
                        .get("model_options")
                        .cloned()
                        .map(serde_json::from_value)
                        .transpose()?,
                    project_id: string("project_id")?.parse()?,
                    title: string("title")?,
                    prompt: string("prompt")?,
                    provider,
                    kind: SessionKind::Agent,
                    role: SessionRole::Worker,
                    isolated: a["isolated"]
                        .as_bool()
                        .unwrap_or(self.settings.default_worktree),
                    parent: Some(call.actor),
                    todo: None,
                    base_branch: a["base_branch"].as_str().map(str::to_owned),
                })?;
                Ok(json!({"session_id":id,"status":"starting"}))
            }
            "send_message" => {
                let id = string("session_id")?.parse()?;
                ensure!(
                    self.workspace.session(id)?.role == SessionRole::Worker,
                    "Send follow-ups to worker sessions"
                );
                self.send_message(id, &string("message")?)?;
                Ok(json!({"status":"sent"}))
            }
            "stop_session" => {
                let id = string("session_id")?.parse()?;
                ensure!(
                    self.workspace.session(id)?.role == SessionRole::Worker,
                    "Stop only worker sessions"
                );
                self.stop_session(id)?;
                Ok(json!({"status":"stopping"}))
            }
            "resume_session" => {
                let id = string("session_id")?.parse()?;
                let worker = self.workspace.session(id)?;
                ensure!(
                    worker.role == SessionRole::Worker && worker.kind == SessionKind::Agent,
                    "Resume only worker agents"
                );
                self.start_session(id)?;
                Ok(json!({"status":"started"}))
            }
            _ => anyhow::bail!("Unknown Forkyard tool"),
        }
    }
}

/// A todo as an agent reads it. Its list is implied by where it is printed.
fn todo_json(todo: &forkyard_core::Todo, data_root: &Path) -> Value {
    let mut value = json!({"id": todo.id, "kind": todo.kind, "title": todo.title});
    if !todo.details.is_empty() {
        value["details"] = json!(todo.details);
    }
    if !todo.images.is_empty() {
        value["images"] = json!(
            todo.images
                .iter()
                .map(|image| image.path(data_root))
                .collect::<Vec<_>>()
        );
    }
    if todo.done {
        value["done"] = json!(true);
    }
    value
}

fn inspect_folder(path: &Path) -> Result<ProjectFolder> {
    let path = path
        .canonicalize()
        .with_context(|| format!("Open {}", path.display()))?;
    ensure!(path.is_dir(), "Choose a directory");
    if let Ok(repository) = forkyard_git::Repository::discover(&path) {
        Ok(ProjectFolder {
            path: repository.root,
            target_branch: Some(repository.target_branch),
        })
    } else {
        Ok(ProjectFolder {
            path,
            target_branch: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TestController;

    fn test_git<const N: usize>(repository: &Path, args: [&str; N]) -> Result<String> {
        let output = std::process::Command::new("git")
            .arg("-C")
            .arg(repository)
            .args(args)
            .output()?;
        ensure!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(String::from_utf8(output.stdout)?)
    }

    fn commit_test_file(repository: &Path, contents: &str) {
        std::fs::write(repository.join("app.txt"), contents).unwrap();
        test_git(repository, ["add", "app.txt"]).unwrap();
        test_git(
            repository,
            [
                "-c",
                "user.name=Forkyard test",
                "-c",
                "user.email=forkyard@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-m",
                "Test commit",
            ],
        )
        .unwrap();
    }

    fn provision_test_session(controller: &mut Controller, project: ProjectId) -> SessionId {
        provision_test_session_from(controller, project, None)
    }

    fn provision_test_session_from(
        controller: &mut Controller,
        project: ProjectId,
        base: Option<&str>,
    ) -> SessionId {
        let id = controller
            .create_session(SessionRequest {
                model_options: None,
                project_id: project,
                title: "Isolated session".into(),
                prompt: String::new(),
                provider: Provider::Codex,
                kind: SessionKind::Agent,
                role: SessionRole::Worker,
                isolated: true,
                base_branch: base.map(str::to_owned),
                parent: None,
                todo: None,
            })
            .unwrap();
        // Exercise real background provisioning and persistence without starting
        // an external agent process or sending a prompt.
        let outcome = controller
            .receiver
            .recv_timeout(std::time::Duration::from_secs(10))
            .unwrap();
        assert_eq!(outcome.id, id);
        assert!(outcome.error.is_none(), "{:?}", outcome.error);
        controller.commit_provisioned(outcome).unwrap();
        id
    }

    #[test]
    fn subsessions_fork_local_parent_tips_and_route_messages_by_direction() {
        let directory = tempfile::tempdir().unwrap();
        let (mut controller, unrelated) = fixture(directory.path());
        let primary = directory.path().join("main-repo");
        let secondary = directory.path().join("other-repo");
        for repo in [&primary, &secondary] {
            std::fs::create_dir(repo).unwrap();
            test_git(repo, ["init", "-b", "main"]).unwrap();
            commit_test_file(repo, "original\n");
        }
        let project = controller.add_project(&primary, "Multi-repo").unwrap();
        controller.add_folder(project, &secondary).unwrap();
        let parent_id = provision_test_session(&mut controller, project);
        let parent = controller.workspace.session(parent_id).unwrap().clone();
        let parent_folders = controller.workspace.working_folders(parent_id).unwrap();
        for folder in &parent_folders {
            commit_test_file(folder, "unpublished parent commit\n");
            test_git(
                folder,
                ["remote", "add", "origin", "/unreachable-test-remote"],
            )
            .unwrap();
            std::fs::write(folder.join("untracked.txt"), "parent only").unwrap();
        }
        let (reply, _) = mpsc::channel();
        let call = |controller: &mut Controller, actor, tool: &str, arguments| {
            controller.handle_tool(&ControlCall {
                actor,
                tool: tool.into(),
                arguments,
                reply: reply.clone(),
                deadline: Instant::now() + Duration::from_secs(15),
            })
        };
        let create = |controller: &mut Controller| {
            let result = call(
                controller,
                parent_id,
                "create_subsession",
                json!({"title":"Implement feature", "prompt":"Change app.txt"}),
            )?;
            Ok::<SessionId, anyhow::Error>(serde_json::from_value(result["session_id"].clone())?)
        };
        let mut children = Vec::new();
        for _ in 0..MAX_ACTIVE_SUBSESSIONS {
            children.push(create(&mut controller).unwrap());
        }
        assert!(create(&mut controller).is_err());
        for _ in &children {
            let outcome = controller
                .receiver
                .recv_timeout(Duration::from_secs(10))
                .unwrap();
            assert!(outcome.error.is_none(), "{:?}", outcome.error);
            controller.commit_provisioned(outcome).unwrap();
        }
        let child = children[0];
        let worktrees = controller.workspace.working_folders(child).unwrap();
        assert_eq!(worktrees.len(), parent_folders.len());
        for (source, worktree) in parent_folders.iter().zip(&worktrees) {
            assert_ne!(source, worktree);
            assert_eq!(
                test_git(source, ["rev-parse", "HEAD"]).unwrap(),
                test_git(worktree, ["rev-parse", "HEAD"]).unwrap()
            );
            assert!(!worktree.join("untracked.txt").exists());
            commit_test_file(worktree, "child result\n");
            let branch = test_git(worktree, ["branch", "--show-current"]).unwrap();
            test_git(source, ["merge", "--ff-only", branch.trim()]).unwrap();
            assert_eq!(
                std::fs::read_to_string(source.join("app.txt")).unwrap(),
                "child result\n"
            );
        }
        assert_eq!(
            controller.workspace.session(child).unwrap().provider,
            parent.provider
        );
        assert_eq!(
            call(&mut controller, child, "list_subsessions", json!({})).unwrap()["parent_session_id"],
            json!(parent_id)
        );
        let list = call(&mut controller, parent_id, "list_subsessions", json!({})).unwrap();
        assert_eq!(
            list["subsessions"].as_array().unwrap().len(),
            MAX_ACTIVE_SUBSESSIONS
        );
        assert_eq!(
            list["subsessions"][0]["worktree"]["branch"],
            format!(
                "forkyard/{}",
                worktrees[0].file_name().unwrap().to_str().unwrap()
            )
        );
        for (sender, recipient, delivery) in
            [(parent_id, child, "prompt"), (child, parent_id, "inbox")]
        {
            let result = call(
                &mut controller,
                sender,
                "send_subsession_message",
                json!({"session_id":recipient, "message":"Update"}),
            )
            .unwrap();
            assert_eq!(result["status"], "queued");
            assert_eq!(result["delivery"], delivery);
        }
        assert!(
            call(
                &mut controller,
                child,
                "send_subsession_message",
                json!({"session_id":unrelated, "message":"Update"})
            )
            .is_err()
        );
        assert!(
            call(
                &mut controller,
                children[1],
                "send_subsession_message",
                json!({"session_id":child, "message":"Update"})
            )
            .is_err()
        );
        controller.deliver_pending().unwrap(); // Neither side is connected yet.
        let saved = controller.store.load().unwrap();
        assert_eq!(saved.subsession_messages.len(), 1);
        assert_eq!(saved.subsession_messages[0].recipient, child);
        assert_eq!(saved.subsession_inbox.len(), 1);
        assert_eq!(saved.subsession_inbox[0].recipient, parent_id);
        controller
            .commit(|state| state.archive_session(child))
            .unwrap();
        assert!(create(&mut controller).is_ok());
        assert!(controller.restore_session(child).is_err());
        let outcome = controller
            .receiver
            .recv_timeout(Duration::from_secs(10))
            .unwrap();
        assert!(outcome.error.is_none(), "{:?}", outcome.error);
        controller.commit_provisioned(outcome).unwrap();
    }

    #[test]
    fn projects_sharing_a_checkout_keep_their_worktrees_and_merge_targets_separate() {
        let directory = tempfile::tempdir().unwrap();
        let (mut controller, _) = fixture(directory.path());
        let repo = directory.path().join("apps");
        let nested = repo.join("src");
        std::fs::create_dir_all(&nested).unwrap();
        test_git(&repo, ["init", "-b", "web/develop"]).unwrap();
        commit_test_file(&repo, "web\n");
        test_git(&repo, ["checkout", "-b", "mobile/develop"]).unwrap();
        commit_test_file(&repo, "mobile\n");
        test_git(&repo, ["checkout", "web/develop"]).unwrap();
        let web = controller.add_project(&repo, "Web").unwrap();
        let mobile = controller
            .add_project_with_base(&nested, "", Some(" mobile/develop "))
            .unwrap();
        assert_ne!(web, mobile);
        assert!(controller.add_project(&nested, "Duplicate").is_err());
        assert!(
            controller
                .add_project_with_base(&repo, "Missing", Some("missing"))
                .is_err()
        );
        assert!(
            controller
                .set_project_branches(web, "mobile/develop", &[])
                .is_err()
        );
        assert!(controller.set_merge_target(mobile, "web/develop").is_err());
        controller
            .set_project_branches(web, "web/develop", &["web/stable".into()])
            .unwrap();

        let web_session = provision_test_session(&mut controller, web);
        let mobile_session = provision_test_session(&mut controller, mobile);
        let saved = controller.store.load().unwrap();
        let inventory = crate::worktrees::list(&saved, &controller.data_root, &HashSet::new());
        let overview = forkyard_git::overview::scan(
            &saved,
            &Default::default(),
            None,
            Some(&[web, mobile].into()),
        );
        assert_eq!(overview.repositories.len(), 2);
        assert_ne!(overview.repositories[0].id, overview.repositories[1].id);
        for (id, session, name, branch, content) in [
            (web, web_session, "Web", "web/develop", "web\n"),
            (
                mobile,
                mobile_session,
                "apps (mobile/develop)",
                "mobile/develop",
                "mobile\n",
            ),
        ] {
            let project = saved.projects.iter().find(|p| p.id == id).unwrap();
            assert_eq!(project.name, name);
            assert_eq!(project.repository, repo.canonicalize().unwrap());
            assert_eq!(project.base_branch(), Some(branch));
            assert_eq!(project.target_branch, branch);
            assert_eq!(project.favorite_base_branches.is_empty(), id == mobile);
            let tree = saved.session(session).unwrap().worktree.as_ref().unwrap();
            assert_eq!(
                std::fs::read_to_string(tree.path.join("app.txt"))
                    .unwrap()
                    .replace("\r\n", "\n"),
                content
            );
            let entry = inventory
                .entries
                .iter()
                .find(|e| e.branch == tree.branch)
                .unwrap();
            assert_eq!(entry.project, name);
            let group = overview
                .repositories
                .iter()
                .find(|r| r.name == name)
                .unwrap();
            assert_eq!(group.base, branch);
            let sessions: Vec<_> = group
                .rows
                .iter()
                .filter_map(|row| match row.key {
                    forkyard_git::overview::Reference::Session(id, _) => Some(id),
                    _ => None,
                })
                .collect();
            assert_eq!(sessions, [session]);
            controller.enqueue_merge(session, "Test".into()).unwrap();
            let job = controller.workspace.integrations.last().unwrap();
            assert_eq!(job.project_id, id);
            assert_eq!(job.merge.as_ref().unwrap().sources[0].target, branch);
        }
        assert_eq!(
            test_git(&repo, ["branch", "--show-current"])
                .unwrap()
                .trim(),
            "web/develop"
        );
    }

    #[test]
    fn project_branch_defaults_and_session_overrides_use_the_selected_commit() {
        let directory = tempfile::tempdir().unwrap();
        let (mut controller, _) = fixture(directory.path());
        let repository = directory.path().join("repo");
        std::fs::create_dir(&repository).unwrap();
        test_git(&repository, ["init", "-b", "main"]).unwrap();
        commit_test_file(&repository, "main content\n");
        test_git(&repository, ["checkout", "-b", "develop"]).unwrap();
        commit_test_file(&repository, "develop content\n");
        test_git(&repository, ["checkout", "main"]).unwrap();
        let project = controller
            .add_project(&repository, "Branch defaults")
            .unwrap();
        let original = provision_test_session(&mut controller, project);
        controller
            .set_project_branches(
                project,
                " develop ",
                &[
                    "main".into(),
                    " main ".into(),
                    "".into(),
                    "release/stable".into(),
                ],
            )
            .unwrap();
        let default = provision_test_session(&mut controller, project);
        let override_id = provision_test_session_from(&mut controller, project, Some("main"));
        let default_again = provision_test_session(&mut controller, project);
        let saved = controller.store.load().unwrap();
        let preference = saved.projects.iter().find(|p| p.id == project).unwrap();
        assert_eq!(preference.base_branch(), Some("develop"));
        assert_eq!(
            preference.favorite_base_branches,
            ["main", "release/stable"]
        );
        assert_eq!(preference.target_branch, "main");
        let mut branches = HashSet::new();
        for (id, contents) in [
            (original, "main content\n"),
            (default, "develop content\n"),
            (override_id, "main content\n"),
            (default_again, "develop content\n"),
        ] {
            let session = saved.session(id).unwrap();
            let worktree = session.worktree.as_ref().unwrap();
            assert_eq!(
                std::fs::read_to_string(worktree.path.join("app.txt")).unwrap(),
                contents
            );
            assert!(branches.insert(worktree.branch.clone()));
            assert_eq!(session.folders[0].target_branch.as_deref(), Some("main"));
        }
        assert_eq!(
            test_git(&repository, ["branch", "--show-current"])
                .unwrap()
                .trim(),
            "main"
        );

        let missing = controller
            .create_session(SessionRequest {
                model_options: None,
                project_id: project,
                title: "Invalid base".into(),
                prompt: String::new(),
                provider: Provider::Codex,
                kind: SessionKind::Agent,
                role: SessionRole::Worker,
                isolated: true,
                base_branch: Some("deleted-branch".into()),
                parent: None,
                todo: None,
            })
            .unwrap();
        let outcome = controller
            .receiver
            .recv_timeout(std::time::Duration::from_secs(10))
            .unwrap();
        assert!(outcome.error.as_ref().unwrap().contains("deleted-branch"));
        assert!(outcome.primary.is_none());
        controller.commit_provisioned(outcome).unwrap();
        assert_eq!(
            controller.workspace.session(missing).unwrap().status,
            SessionStatus::Failed
        );
        assert!(!controller.runtime.is_running(missing));
    }

    #[test]
    fn a_created_project_gets_its_own_folder_and_worktrees() {
        let directory = tempfile::tempdir().unwrap();
        let (mut controller, _) = fixture(directory.path());
        // Its parent folder is made too.
        let folder = directory.path().join("Projects").join("my-app");
        let id = controller.create_project(&folder, " My app ").unwrap();
        let project = controller.workspace.projects.last().unwrap();
        assert_eq!((project.id, project.name.as_str()), (id, "My app"));
        assert_eq!(project.repository, folder.canonicalize().unwrap());
        assert!(!project.target_branch.is_empty());
        let session = provision_test_session(&mut controller, id);
        let session = controller.workspace.session(session).unwrap();
        assert!(session.worktree.is_some());

        // A folder that is there already is left alone, and a name in use
        // makes no folder.
        let taken = directory.path().join("taken");
        std::fs::create_dir(&taken).unwrap();
        std::fs::write(taken.join("keep.txt"), "mine").unwrap();
        let error = controller.create_project(&taken, "Taken").unwrap_err();
        assert!(format!("{error:#}").contains("already exists"));
        assert!(taken.join("keep.txt").is_file());
        assert!(!taken.join(".git").exists());
        let other = directory.path().join("other");
        assert!(controller.create_project(&other, "my APP").is_err());
        assert!(!other.exists());
    }

    #[test]
    fn new_sessions_discover_repositories_and_initial_commits_added_after_registration() {
        for initialized in [false, true] {
            let directory = tempfile::tempdir().unwrap();
            let (mut controller, _) = fixture(directory.path());
            let repository = directory.path().join("new repository");
            std::fs::create_dir(&repository).unwrap();
            if initialized {
                test_git(&repository, ["init", "-b", "main"]).unwrap();
            }
            let project = controller.add_project(&repository, "New repo").unwrap();
            let before = provision_test_session(&mut controller, project);
            assert!(
                controller
                    .workspace
                    .session(before)
                    .unwrap()
                    .worktree
                    .is_none()
            );

            if !initialized {
                test_git(&repository, ["init", "-b", "main"]).unwrap();
            }
            commit_test_file(&repository, "committed content\n");
            std::fs::write(repository.join("app.txt"), "local unfinished edits\n").unwrap();
            let after = provision_test_session(&mut controller, project);
            let saved = controller.store.load().unwrap();
            let session = saved.session(after).unwrap();
            let worktree = session
                .worktree
                .as_ref()
                .expect("new repo needs a worktree");
            assert_eq!(
                std::fs::read_to_string(worktree.path.join("app.txt")).unwrap(),
                "committed content\n"
            );
            assert_eq!(
                std::fs::read_to_string(repository.join("app.txt")).unwrap(),
                "local unfinished edits\n"
            );
            assert_eq!(
                saved.working_folders(after).unwrap(),
                vec![worktree.path.clone()]
            );
            assert_eq!(session.folders[0].target_branch.as_deref(), Some("main"));
            assert_eq!(
                saved
                    .projects
                    .iter()
                    .find(|p| p.id == project)
                    .unwrap()
                    .target_branch,
                "main"
            );
            assert!(
                saved.session(before).unwrap().folders[0]
                    .target_branch
                    .is_none()
            );
            assert!(saved.session(before).unwrap().worktree.is_none());
        }
    }

    #[test]
    fn new_sessions_discover_additional_repositories_and_preserve_existing_targets() {
        let directory = tempfile::tempdir().unwrap();
        let (mut controller, _) = fixture(directory.path());
        let primary = directory.path().join("primary repo");
        let additional = directory.path().join("additional repo");
        let shared = directory.path().join("shared folder");
        for folder in [&primary, &additional, &shared] {
            std::fs::create_dir(folder).unwrap();
        }
        test_git(&primary, ["init", "-b", "main"]).unwrap();
        commit_test_file(&primary, "main content\n");
        let project = controller
            .add_project(&primary, "Multiple folders")
            .unwrap();
        controller.add_folder(project, &additional).unwrap();
        controller.add_folder(project, &shared).unwrap();
        test_git(&primary, ["checkout", "-b", "other"]).unwrap();
        commit_test_file(&primary, "other branch content\n");
        test_git(&additional, ["init", "-b", "trunk"]).unwrap();
        commit_test_file(&additional, "additional content\n");

        let id = provision_test_session(&mut controller, project);
        let saved = controller.store.load().unwrap();
        let session = saved.session(id).unwrap();
        let worktree = session.worktree.as_ref().unwrap();
        assert_eq!(
            std::fs::read_to_string(worktree.path.join("app.txt")).unwrap(),
            "main content\n"
        );
        assert_eq!(session.additional_worktrees.len(), 1);
        let extra = &session.additional_worktrees[0];
        assert_eq!(extra.repository, additional.canonicalize().unwrap());
        assert_eq!(
            std::fs::read_to_string(extra.worktree.path.join("app.txt")).unwrap(),
            "additional content\n"
        );
        assert_eq!(
            saved.working_folders(id).unwrap(),
            vec![
                worktree.path.clone(),
                extra.worktree.path.clone(),
                shared.canonicalize().unwrap(),
            ]
        );
        let project = saved.projects.iter().find(|p| p.id == project).unwrap();
        assert_eq!(project.target_branch, "main");
        assert_eq!(
            project.additional_folders[0].target_branch.as_deref(),
            Some("trunk")
        );
        assert_eq!(session.folders[1].target_branch.as_deref(), Some("trunk"));
        assert!(project.additional_folders[1].target_branch.is_none());
        assert_eq!(
            test_git(&primary, ["branch", "--show-current"])
                .unwrap()
                .trim(),
            "other"
        );
    }

    #[test]
    fn session_defaults_persist_without_changing_existing_sessions_or_on_save_failure() {
        let directory = tempfile::tempdir().unwrap();
        let (mut controller, id) = fixture(directory.path());
        let folders = controller.workspace.working_folders(id).unwrap();
        assert!(controller.default_worktree());
        controller
            .set_session_defaults(Some(Provider::Pi), None, Some(false))
            .unwrap();
        assert!(!controller.default_worktree());
        let saved = Settings::load(directory.path()).unwrap();
        assert!(!saved.default_worktree);
        assert_eq!(saved.default_provider, Some(Provider::Pi));
        assert_eq!(controller.workspace.working_folders(id).unwrap(), folders);
        assert_eq!(
            controller.workspace.session(id).unwrap().provider,
            Provider::Codex
        );

        // A failed write must leave the current preference intact.
        std::fs::remove_file(directory.path().join("settings.json")).unwrap();
        std::fs::create_dir(directory.path().join("settings.json")).unwrap();
        assert!(
            controller
                .set_session_defaults(None, None, Some(true))
                .is_err()
        );
        assert!(!controller.default_worktree());
        assert_eq!(controller.default_provider(), Some(Provider::Pi));
    }

    #[test]
    fn claude_import_remembers_the_transcript_and_reuses_the_idle_session() {
        let dir = tempfile::tempdir().unwrap();
        let (mut controller, _) = fixture(dir.path());
        let home = dir.path().join("claude home");
        let project = home.join("projects/bucket");
        let cwd = dir.path().join("nested project");
        std::fs::create_dir_all(&cwd).unwrap();
        std::fs::create_dir_all(&project).unwrap();
        let external = uuid::Uuid::new_v4().to_string();
        let transcript = project.join(format!("{external}.jsonl"));
        let user = serde_json::json!({"type":"user","sessionId":external,"cwd":cwd,
            "message":{"role":"user","content":"Fix the header"}});
        std::fs::write(&transcript, format!("{user}\n")).unwrap();
        let alias = home.join("projects").join("..");
        let query = controller
            .conversations_query(Provider::Claude, &alias, Some(external.clone()))
            .unwrap();
        let found: Vec<SavedConversation> = serde_json::from_value(query().unwrap()).unwrap();
        assert_eq!(found.len(), 1);
        let id = controller.import_conversation(&found[0], &alias).unwrap();
        assert_eq!(
            controller.import_conversation(&found[0], &home).unwrap(),
            id
        );
        assert!(!controller.runtime.is_running(id));
        assert_eq!(
            controller.workspace.working_folders(id).unwrap(),
            vec![cwd.canonicalize().unwrap()]
        );
        let saved = controller.store.load().unwrap();
        let session = saved.session(id).unwrap();
        assert_eq!(session.provider, Provider::Claude);
        assert_eq!(session.provider_session_id.as_ref(), Some(&external));
        assert!(session.prompt.is_empty());
        assert!(!session.resume_on_startup);
        let origin = session.imported.as_ref().unwrap();
        assert_eq!(origin.home, home.canonicalize().unwrap());
        assert_eq!(
            origin.transcript.as_ref(),
            Some(&transcript.canonicalize().unwrap())
        );
    }

    #[test]
    fn importing_reuses_identity_preserves_cwd_and_never_starts_an_agent() {
        let dir = tempfile::tempdir().unwrap();
        let (mut controller, _) = fixture(dir.path());
        let cwd = dir.path().join("nested project");
        let home = dir.path().join("codex home");
        std::fs::create_dir_all(&cwd).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        let conversation = SavedConversation {
            provider: Provider::Codex,
            id: uuid::Uuid::new_v4().to_string(),
            cwd: cwd.clone(),
            name: Some("External conversation".into()),
            preview: "Do not resend this task".into(),
            path: Some(home.join("sessions/rollout.jsonl")),
            updated_at: 0,
        };
        let id = controller
            .import_conversation(&conversation, &home)
            .unwrap();
        assert_eq!(
            controller
                .import_conversation(&conversation, &home)
                .unwrap(),
            id
        );
        assert_eq!(controller.workspace.projects.len(), 1);
        assert_eq!(controller.workspace.sessions.len(), 2);
        assert!(!controller.runtime.is_running(id));
        assert_eq!(
            controller.workspace.working_folders(id).unwrap(),
            vec![cwd.canonicalize().unwrap()]
        );
        let saved = controller.store.load().unwrap();
        let session = saved.session(id).unwrap();
        assert!(session.prompt.is_empty());
        assert!(!session.resume_on_startup);
        assert_eq!(
            session.provider_session_id.as_deref(),
            Some(conversation.id.as_str())
        );
        assert_eq!(
            session.imported.as_ref().unwrap().home,
            home.canonicalize().unwrap()
        );
        // Sessions imported before other agents could be are stored this way.
        assert!(serde_json::to_value(session).unwrap()["imported"].is_object());
        controller.archive_session(id).unwrap();
        assert_eq!(
            controller
                .import_conversation(&conversation, &home)
                .unwrap(),
            id
        );
        assert!(!controller.workspace.session(id).unwrap().is_archived());
        assert!(!controller.runtime.is_running(id));
    }

    #[test]
    fn importing_missing_folders_is_atomic_and_new_folders_create_projects() {
        let dir = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let (mut controller, _) = fixture(dir.path());
        let mut conversation = SavedConversation {
            provider: Provider::Codex,
            id: uuid::Uuid::new_v4().to_string(),
            cwd: dir.path().join("missing"),
            name: None,
            preview: "Saved conversation".into(),
            path: None,
            updated_at: 0,
        };
        assert!(
            controller
                .import_conversation(&conversation, dir.path())
                .is_err()
        );
        assert_eq!(controller.workspace.sessions.len(), 1);
        assert_eq!(controller.workspace.projects.len(), 1);
        conversation.cwd = other.path().into();
        let id = controller
            .import_conversation(&conversation, dir.path())
            .unwrap();
        assert_eq!(controller.workspace.projects.len(), 2);
        assert_eq!(
            controller.workspace.working_folders(id).unwrap(),
            vec![other.path().canonicalize().unwrap()]
        );
    }

    fn fixture(directory: &Path) -> (TestController, SessionId) {
        let mut state = Workspace::default();
        let project = state.add_project("Test", directory.into(), "").unwrap();
        let id = state
            .create_session(
                project,
                "Agent",
                "Initial task",
                Provider::Codex,
                SessionRole::Worker,
            )
            .unwrap();
        state.session_mut(id).unwrap().status = SessionStatus::Idle;
        state.session_mut(id).unwrap().provider_session_id = Some("saved-conversation".into());
        let controller = TestController::new(
            Store::new(directory.join("workspace.json")),
            state,
            directory,
        )
        .unwrap();
        (controller, id)
    }

    #[test]
    fn preview_retirement_preserves_background_work_and_requires_a_live_host_poll() {
        let directory = tempfile::tempdir().unwrap();
        let (mut controller, id) = fixture(directory.path());
        let deadline = Instant::now() + Duration::from_secs(5);
        while controller.companion_startup.is_some() {
            assert!(Instant::now() < deadline);
            controller.poll_companion_startup();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(controller.preview_can_close());
        controller.workspace.session_mut(id).unwrap().status = SessionStatus::Provisioning;
        assert!(!controller.preview_can_close());
        controller.workspace.session_mut(id).unwrap().status = SessionStatus::Idle;
        controller.workspace.pending_worktree_cleanup.push(id);
        assert!(!controller.preview_can_close());
        controller.workspace.pending_worktree_cleanup.clear();
        controller.runtime.host.shutdown().unwrap();
        assert!(!controller.preview_can_close());
    }

    #[test]
    fn archive_wrap_up_requires_request_and_preserves_summary_and_history() {
        let directory = tempfile::tempdir().unwrap();
        let (mut controller, id) = fixture(directory.path());
        assert!(
            controller
                .finish_archive_from_agent(id, "cleaned generated cache".into())
                .is_err()
        );
        controller
            .commit(|state| {
                state.session_mut(id)?.archive_requested = true;
                Ok(())
            })
            .unwrap();
        let result = controller
            .finish_archive_from_agent(id, "cleaned generated cache".into())
            .unwrap();
        assert_eq!(result["status"], "ready_to_archive");
        assert!(controller.workspace.session(id).unwrap().archive_ready);
        controller.archive_session(id).unwrap();
        let archived = controller.store.load().unwrap();
        let session = archived.session(id).unwrap();
        assert!(session.is_archived());
        assert_eq!(
            session.archive_summary.as_deref(),
            Some("cleaned generated cache")
        );
        assert_eq!(
            session.provider_session_id.as_deref(),
            Some("saved-conversation")
        );
    }

    #[test]
    fn agent_can_dismiss_its_unanswered_question_before_archive() {
        let directory = tempfile::tempdir().unwrap();
        let (mut controller, id) = fixture(directory.path());
        controller
            .commit(|state| {
                state.session_mut(id)?.archive_requested = true;
                Ok(())
            })
            .unwrap();
        let (reply, _) = mpsc::channel();
        let asked = controller
            .handle_tool(&ControlCall {
                deadline: Instant::now() + Duration::from_secs(15),
                actor: id,
                tool: "ask_user".into(),
                arguments: json!({"question":"Should I preserve this generated cache?"}),
                reply: reply.clone(),
            })
            .unwrap();
        let question_id = asked["question_id"].as_str().unwrap();
        assert!(
            controller
                .finish_archive_from_agent(id, "cleanup complete".into())
                .is_err()
        );

        let dismissed = controller
            .handle_tool(&ControlCall {
                deadline: Instant::now() + Duration::from_secs(15),
                actor: id,
                tool: "dismiss_question".into(),
                arguments: json!({"question_id":question_id}),
                reply,
            })
            .unwrap();

        assert_eq!(dismissed["status"], "dismissed");
        assert!(controller.workspace.questions[0].dismissed);
        assert_eq!(
            controller
                .finish_archive_from_agent(id, "cleanup complete".into())
                .unwrap()["status"],
            "ready_to_archive"
        );
    }

    #[test]
    fn runtime_checkpoint_and_workspace_changes_commit_together() {
        let directory = tempfile::tempdir().unwrap();
        let (mut controller, id) = fixture(directory.path());
        let checkpoint = controller.workspace.runtime_checkpoint;
        let instance = uuid::Uuid::new_v4();
        let updates = vec![(
            100,
            RuntimeUpdate::QuestionAnswered(id, "Question".into(), "Answer".into()),
        )];
        controller.store = Store::new(directory.path()); // Deliberate atomic-save failure.
        assert!(
            controller
                .apply_host_updates(instance, updates.clone())
                .is_err()
        );
        assert!(controller.workspace.questions.is_empty());
        assert_eq!(controller.workspace.runtime_checkpoint, checkpoint);
        controller.store = Store::new(directory.path().join("workspace.json"));
        controller
            .apply_host_updates(instance, updates.clone())
            .unwrap();
        controller.apply_host_updates(instance, updates).unwrap();
        let saved = controller.store.load().unwrap();
        assert_eq!(saved.runtime_checkpoint, Some((instance, 100)));
        assert_eq!(saved.questions.len(), 1);
    }

    #[test]
    fn journal_events_and_unchanged_session_ids_do_not_save_the_workspace() {
        let directory = tempfile::tempdir().unwrap();
        let (mut controller, id) = fixture(directory.path());
        // Any attempted snapshot write now fails: the destination is a directory.
        controller.store = Store::new(directory.path());
        for kind in [
            AgentEventKind::Notice {
                message: "Already in the journal".into(),
            },
            AgentEventKind::SessionStarted {
                provider_session_id: "saved-conversation".into(),
                transcript: None,
            },
        ] {
            controller
                .apply_update(RuntimeUpdate::Event(forkyard_agents::AgentEvent {
                    id: uuid::Uuid::new_v4().to_string(),
                    session_id: id,
                    kind,
                    raw: Value::Null,
                }))
                .unwrap();
        }
        // Actual state changes still require a durable commit, and a failed
        // save must leave the in-memory state unchanged.
        assert!(
            controller
                .apply_update(RuntimeUpdate::Event(forkyard_agents::AgentEvent {
                    id: uuid::Uuid::new_v4().to_string(),
                    session_id: id,
                    kind: AgentEventKind::Error {
                        message: "Connection failed".into()
                    },
                    raw: Value::Null,
                }))
                .is_err()
        );
        assert_eq!(
            controller.workspace.session(id).unwrap().status,
            SessionStatus::Idle
        );
        assert!(
            controller
                .workspace
                .session(id)
                .unwrap()
                .last_error
                .is_none()
        );
    }

    #[test]
    fn a_connection_queued_for_history_loading_can_be_cancelled() {
        let directory = tempfile::tempdir().unwrap();
        let (mut controller, id) = fixture(directory.path());
        controller.start_session(id).unwrap();
        assert!(controller.is_reconnecting(id));
        assert!(!controller.runtime.is_running(id));
        controller.stop_session(id).unwrap();
        controller.poll();
        assert!(!controller.is_reconnecting(id));
        assert!(!controller.runtime.is_running(id));
        assert!(
            !controller
                .store
                .load()
                .unwrap()
                .session(id)
                .unwrap()
                .resume_on_startup
        );
    }

    #[test]
    fn history_failure_stops_queued_reconnect_until_an_explicit_retry() {
        let directory = tempfile::tempdir().unwrap();
        let (mut controller, id) = fixture(directory.path());
        let history = controller
            .runtime
            .session_directory(id)
            .join("events.jsonl");
        std::fs::create_dir_all(history.parent().unwrap()).unwrap();
        std::fs::write(&history, "invalid JSON\n").unwrap();
        controller.start_session(id).unwrap();
        // Simulate the conversation pane observing the error before poll does.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while controller.runtime.history(id).is_ok() {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        controller.poll();
        assert!(!controller.is_reconnecting(id));
        assert_eq!(
            controller.workspace.session(id).unwrap().status,
            SessionStatus::Failed
        );
        controller.notice = None;
        controller.poll();
        assert!(controller.notice.is_none());
        assert!(!controller.runtime.history_is_loading(id));
        std::fs::write(history, "").unwrap();
        controller.start_session(id).unwrap();
        assert!(controller.is_reconnecting(id));
        assert!(controller.runtime.history(id).is_ok());
        controller.stop_session(id).unwrap();
    }

    #[cfg(unix)]
    fn connect_fixture(controller: &mut Controller, id: SessionId) {
        let mut plan = shell_plan(&controller.data_root);
        plan.executable = "/bin/sh".into();
        plan.args = vec![
            "-c".into(),
            "while read -r line; do printf '%s\\n' \"$line\"; done".into(),
        ];
        let run = controller.runtime.run_directory(id).unwrap();
        controller.runtime.start(id, &plan, None, run).unwrap();
        controller
            .commit(|state| {
                state.session_mut(id)?.resume_on_startup = true;
                Ok(())
            })
            .unwrap();
    }

    /// Waits for the host to end the agent, without applying what it reports.
    #[cfg(unix)]
    fn wait_until_stopped(controller: &mut Controller, id: SessionId) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let (_, reported) = controller.workspace.runtime_checkpoint.unwrap();
        while controller.runtime.is_running(id) {
            assert!(std::time::Instant::now() < deadline, "agent still running");
            std::thread::sleep(std::time::Duration::from_millis(10));
            controller.runtime.refresh(reported, vec![id]).unwrap();
        }
    }

    #[cfg(unix)]
    #[test]
    fn subsession_inbox_persists_replies_without_prompting_the_parent() {
        let directory = tempfile::tempdir().unwrap();
        let (mut controller, parent) = fixture(directory.path());
        let project = controller.workspace.session(parent).unwrap().project_id;
        let legacy_reply = uuid::Uuid::new_v4();
        let [child, sibling] = controller
            .commit(|state| {
                let mut children = Vec::new();
                for title in ["Child", "Sibling"] {
                    let id = state.create_session(
                        project,
                        title,
                        "",
                        Provider::Codex,
                        SessionRole::Worker,
                    )?;
                    let session = state.session_mut(id)?;
                    session.subsession = true;
                    session.parent_session_id = Some(parent);
                    session.status = SessionStatus::Idle;
                    children.push(id);
                }
                state.subsession_messages.extend([
                    SubsessionMessage {
                        id: legacy_reply,
                        sender: children[0],
                        recipient: parent,
                        text: "Stored by the older backend".into(),
                    },
                    SubsessionMessage {
                        id: uuid::Uuid::new_v4(),
                        sender: parent,
                        recipient: children[0],
                        text: "Start work".into(),
                    },
                ]);
                Ok([children[0], children[1]])
            })
            .unwrap();
        let saved = controller.store.load().unwrap();
        let store = Store::new(controller.store.path());
        drop(controller);
        let mut controller = TestController::new(store, saved, directory.path()).unwrap();
        assert_eq!(
            controller.store.load().unwrap().subsession_inbox[0].id,
            legacy_reply
        );

        connect_fixture(&mut controller, parent);
        connect_fixture(&mut controller, child);
        controller.deliver_pending().unwrap();
        assert_eq!(
            controller.workspace.session(parent).unwrap().status,
            SessionStatus::Idle
        );
        assert_eq!(
            controller.workspace.session(child).unwrap().status,
            SessionStatus::Running
        );

        let call = |controller: &mut Controller, actor, tool: &str, arguments| {
            let (reply, receiver) = mpsc::channel();
            controller.dispatch_control_call(ControlCall {
                actor,
                tool: tool.into(),
                arguments,
                reply,
                deadline: Instant::now() + Duration::from_secs(15),
            });
            receiver
        };
        let read = |controller: &mut Controller, actor, arguments| {
            call(controller, actor, "read_subsession_message", arguments)
        };
        let first = read(&mut controller, parent, json!({}))
            .try_recv()
            .unwrap()
            .unwrap();
        assert_eq!(first["message"]["id"], json!(legacy_reply));
        assert_eq!(first["message"]["sender"], json!(child));
        assert!(
            read(
                &mut controller,
                sibling,
                json!({"after_message_id":legacy_reply})
            )
            .try_recv()
            .unwrap()
            .is_err()
        );
        assert!(
            read(&mut controller, sibling, json!({"session_id":child}))
                .try_recv()
                .unwrap()
                .is_err()
        );

        let waiting = read(
            &mut controller,
            parent,
            json!({"session_id":child,"after_message_id":legacy_reply,"wait_seconds":10}),
        );
        assert_eq!(waiting.try_recv(), Err(mpsc::TryRecvError::Empty));
        let sibling_reply = call(
            &mut controller,
            sibling,
            "send_subsession_message",
            json!({"session_id":parent,"message":"Other assignment"}),
        )
        .try_recv()
        .unwrap()
        .unwrap();
        assert_eq!(sibling_reply["delivery"], "inbox");
        controller.poll_subsession_reads(Instant::now());
        assert_eq!(waiting.try_recv(), Err(mpsc::TryRecvError::Empty));

        let sent = call(
            &mut controller,
            child,
            "send_subsession_message",
            json!({"session_id":parent,"message":"Test passed"}),
        )
        .try_recv()
        .unwrap()
        .unwrap();
        controller.poll_subsession_reads(Instant::now());
        let received = waiting.try_recv().unwrap().unwrap();
        assert_eq!(received["message"]["id"], sent["message_id"]);
        assert_eq!(received["message"]["text"], "Test passed");
        assert_eq!(
            read(
                &mut controller,
                parent,
                json!({"session_id":child,"after_message_id":legacy_reply})
            )
            .try_recv()
            .unwrap()
            .unwrap(),
            received
        );
        let timed_wait = read(
            &mut controller,
            parent,
            json!({"after_message_id":sent["message_id"],"wait_seconds":1}),
        );
        assert_eq!(timed_wait.try_recv(), Err(mpsc::TryRecvError::Empty));
        controller.poll_subsession_reads(Instant::now() + Duration::from_secs(2));
        assert_eq!(timed_wait.try_recv().unwrap().unwrap()["status"], "empty");
        controller.deliver_pending().unwrap();
        assert_eq!(
            controller.workspace.session(parent).unwrap().status,
            SessionStatus::Idle
        );
    }

    #[cfg(unix)]
    #[test]
    fn pausing_acknowledges_a_session_without_stopping_it_and_new_work_reactivates_it() {
        let directory = tempfile::tempdir().unwrap();
        let (mut controller, id) = fixture(directory.path());
        connect_fixture(&mut controller, id);
        assert_eq!(crate::session_activity::waiting_count(&controller), 1);
        controller.set_session_paused(id, true).unwrap();
        assert!(controller.runtime.is_running(id));
        assert!(controller.store.load().unwrap().session(id).unwrap().paused);
        assert_eq!(crate::session_activity::waiting_count(&controller), 0);
        // Ready/reconnect callbacks preserve the explicit acknowledgement.
        controller.apply_update(RuntimeUpdate::Ready(id)).unwrap();
        assert!(controller.workspace.session(id).unwrap().paused);
        controller.send_message(id, "Continue").unwrap();
        assert!(!controller.workspace.session(id).unwrap().paused);
        assert!(
            controller.set_session_paused(id, true).is_err(),
            "Working agents cannot be paused"
        );
        controller
            .apply_update(RuntimeUpdate::Event(forkyard_agents::AgentEvent {
                id: "finished".into(),
                session_id: id,
                kind: AgentEventKind::TurnFinished { summary: None },
                raw: Value::Null,
            }))
            .unwrap();
        assert_eq!(crate::session_activity::waiting_count(&controller), 1);
        controller.set_session_paused(id, true).unwrap();
        controller
            .apply_update(RuntimeUpdate::Event(forkyard_agents::AgentEvent {
                id: "new-input".into(),
                session_id: id,
                kind: AgentEventKind::NeedsInput {
                    reason: "New approval".into(),
                },
                raw: Value::Null,
            }))
            .unwrap();
        assert!(!controller.workspace.session(id).unwrap().paused);
        assert_eq!(crate::session_activity::waiting_count(&controller), 1);
        controller.set_session_paused(id, true).unwrap();
        controller.shutdown().unwrap();
        assert!(controller.store.load().unwrap().session(id).unwrap().paused);
    }

    #[cfg(unix)]
    #[test]
    fn seen_sessions_stay_seen_until_new_work() {
        let directory = tempfile::tempdir().unwrap();
        let (mut controller, id) = fixture(directory.path());
        connect_fixture(&mut controller, id);
        let finish = |controller: &mut Controller, event: &str| {
            controller
                .apply_update(RuntimeUpdate::Event(forkyard_agents::AgentEvent {
                    id: event.into(),
                    session_id: id,
                    kind: AgentEventKind::TurnFinished { summary: None },
                    raw: Value::Null,
                }))
                .unwrap();
        };
        assert!(!controller.workspace.session(id).unwrap().seen);
        controller.mark_session_seen(id).unwrap();
        assert!(controller.store.load().unwrap().session(id).unwrap().seen);
        // Reconnecting is not new activity.
        controller.apply_update(RuntimeUpdate::Ready(id)).unwrap();
        assert!(controller.workspace.session(id).unwrap().seen);
        controller.send_message(id, "Continue").unwrap();
        assert!(!controller.workspace.session(id).unwrap().seen);
        finish(&mut controller, "first");
        controller.mark_session_seen(id).unwrap();
        // A finished turn is something new to look at.
        finish(&mut controller, "second");
        assert!(!controller.workspace.session(id).unwrap().seen);
        assert!(!controller.store.load().unwrap().session(id).unwrap().seen);
        controller.shutdown().unwrap();
    }

    #[test]
    fn pausing_requires_a_successful_save() {
        let directory = tempfile::tempdir().unwrap();
        let (mut controller, id) = fixture(directory.path());
        controller.store = Store::new(directory.path());
        assert!(controller.set_session_paused(id, true).is_err());
        assert!(!controller.workspace.session(id).unwrap().paused);
    }

    #[cfg(unix)]
    #[test]
    fn quitting_preserves_connection_intent_but_explicit_stop_cancels_it() {
        let directory = tempfile::tempdir().unwrap();
        let (mut controller, id) = fixture(directory.path());
        connect_fixture(&mut controller, id);
        controller.shutdown().unwrap();
        wait_until_stopped(&mut controller, id);
        let mut saved = controller.store.load().unwrap();
        assert!(saved.session(id).unwrap().can_auto_resume());
        saved.recover_after_restart();
        let store = Store::new(controller.store.path());
        drop(controller);
        let mut restarted = TestController::new(store, saved, directory.path()).unwrap();
        assert!(restarted.is_reconnecting(id));
        // A stop before this queued connection starts must cancel the restart too.
        restarted.stop_session(id).unwrap();
        restarted.poll();
        assert!(!restarted.is_reconnecting(id));
        assert!(
            !restarted
                .store
                .load()
                .unwrap()
                .session(id)
                .unwrap()
                .resume_on_startup
        );
        // Explicitly stopping an already-connected agent has the same semantics.
        connect_fixture(&mut restarted, id);
        restarted.stop_session(id).unwrap();
        restarted.shutdown().unwrap();
        assert!(
            !restarted
                .store
                .load()
                .unwrap()
                .session(id)
                .unwrap()
                .resume_on_startup
        );
    }

    #[test]
    fn failed_automatic_reconnect_is_reported_once_and_not_retried_on_restart() {
        let directory = tempfile::tempdir().unwrap();
        let (mut controller, id) = fixture(directory.path());
        controller
            .commit(|state| {
                let session = state.session_mut(id)?;
                session.resume_on_startup = true;
                session.working_directory = Some(directory.path().join("missing-folder"));
                Ok(())
            })
            .unwrap();
        let saved = controller.store.load().unwrap();
        let store = Store::new(controller.store.path());
        drop(controller);
        let mut restarted = TestController::new(store, saved, directory.path()).unwrap();
        restarted.poll();
        let session = restarted.workspace.session(id).unwrap();
        assert_eq!(session.status, SessionStatus::Failed);
        assert!(!session.resume_on_startup);
        assert!(
            session
                .last_error
                .as_ref()
                .unwrap()
                .contains("Working folder is unavailable")
        );
        assert!(!restarted.is_reconnecting(id));
        restarted.notice = None;
        restarted.poll();
        assert!(restarted.notice.is_none());
        assert!(
            !restarted
                .store
                .load()
                .unwrap()
                .session(id)
                .unwrap()
                .can_auto_resume()
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_resume_hook_marks_chat_ready_without_overriding_newer_work_or_approvals() {
        let directory = tempfile::tempdir().unwrap();
        let (mut controller, id) = fixture(directory.path());
        connect_fixture(&mut controller, id);
        fn event(controller: &mut Controller, id: SessionId, kind: AgentEventKind) {
            controller
                .apply_update(RuntimeUpdate::Event(forkyard_agents::AgentEvent {
                    id: uuid::Uuid::new_v4().to_string(),
                    session_id: id,
                    kind,
                    raw: Value::Null,
                }))
                .unwrap();
        }
        fn started() -> AgentEventKind {
            AgentEventKind::SessionStarted {
                provider_session_id: "saved-conversation".into(),
                transcript: None,
            }
        }
        controller.workspace.session_mut(id).unwrap().status = SessionStatus::Running;
        controller.awaiting_session_start.insert(id);
        event(&mut controller, id, started());
        assert_eq!(
            controller.workspace.session(id).unwrap().status,
            SessionStatus::Idle
        );
        for (newer, expected) in [
            (AgentEventKind::TurnStarted, SessionStatus::Running),
            (
                AgentEventKind::NeedsInput {
                    reason: "Approval needed".into(),
                },
                SessionStatus::NeedsInput,
            ),
        ] {
            controller.awaiting_session_start.insert(id);
            event(&mut controller, id, newer);
            event(&mut controller, id, started());
            assert_eq!(controller.workspace.session(id).unwrap().status, expected);
        }
        controller.stop_session(id).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn resumed_tool_activity_clears_attention_and_late_events_do_not_revive_stopped_agents() {
        let directory = tempfile::tempdir().unwrap();
        let (mut controller, id) = fixture(directory.path());
        connect_fixture(&mut controller, id);
        let event = |controller: &mut Controller, kind| {
            controller
                .apply_update(RuntimeUpdate::Event(forkyard_agents::AgentEvent {
                    id: uuid::Uuid::new_v4().to_string(),
                    session_id: id,
                    kind,
                    raw: Value::Null,
                }))
                .unwrap();
        };
        for progress in [
            AgentEventKind::ToolStarted {
                id: "tool".into(),
                name: "Read".into(),
                input: Value::Null,
            },
            AgentEventKind::ToolFinished {
                id: "tool".into(),
                success: true,
                output: Value::Null,
            },
        ] {
            event(
                &mut controller,
                AgentEventKind::NeedsInput {
                    reason: "Approve this command".into(),
                },
            );
            assert_eq!(
                controller.workspace.session(id).unwrap().status,
                SessionStatus::NeedsInput
            );
            assert_eq!(crate::session_activity::waiting_count(&controller), 1);
            event(&mut controller, progress);
            assert_eq!(
                controller.workspace.session(id).unwrap().status,
                SessionStatus::Running
            );
            assert_eq!(crate::session_activity::waiting_count(&controller), 0);
        }
        event(
            &mut controller,
            AgentEventKind::TurnFinished { summary: None },
        );
        assert_eq!(
            controller.workspace.session(id).unwrap().status,
            SessionStatus::Idle
        );
        controller.stop_session(id).unwrap();
        event(
            &mut controller,
            AgentEventKind::ToolStarted {
                id: "late".into(),
                name: "Read".into(),
                input: Value::Null,
            },
        );
        assert_ne!(
            controller.workspace.session(id).unwrap().status,
            SessionStatus::Running
        );
    }

    #[cfg(unix)]
    #[test]
    fn steering_running_workers_and_late_hooks_preserve_lifecycle() {
        let directory = tempfile::tempdir().unwrap();
        let mut state = Workspace::default();
        let project = state
            .add_project("Test", directory.path().into(), "")
            .unwrap();
        let worker = state
            .create_session(
                project,
                "Worker",
                "Task",
                Provider::Codex,
                SessionRole::Worker,
            )
            .unwrap();
        state.session_mut(worker).unwrap().status = SessionStatus::Running;
        let mut controller = TestController::new(
            Store::new(directory.path().join("workspace.json")),
            state,
            directory.path(),
        )
        .unwrap();
        let mut plan = shell_plan(directory.path());
        plan.executable = "/bin/sh".into();
        plan.args = vec![
            "-c".into(),
            "while read -r line; do printf '%s\\n' \"$line\"; done".into(),
        ];
        let run = controller.runtime.run_directory(worker).unwrap();
        controller.runtime.start(worker, &plan, None, run).unwrap();
        controller
            .send_message(worker, "Follow-up while running")
            .unwrap();
        assert_eq!(
            controller.workspace.session(worker).unwrap().status,
            SessionStatus::Running
        );
        controller.stop_session(worker).unwrap();
        wait_until_stopped(&mut controller, worker);
        controller
            .apply_update(RuntimeUpdate::Exited(worker, false))
            .unwrap();
        controller
            .apply_update(RuntimeUpdate::Event(forkyard_agents::AgentEvent {
                id: "late-stop".into(),
                session_id: worker,
                kind: AgentEventKind::TurnFinished { summary: None },
                raw: Value::Null,
            }))
            .unwrap();
        assert_eq!(
            controller.workspace.session(worker).unwrap().status,
            SessionStatus::Interrupted
        );
    }

    #[test]
    fn workers_cannot_use_manager_tools_and_questions_are_durable() {
        let directory = tempfile::tempdir().unwrap();
        let mut state = Workspace::default();
        let project = state
            .add_project("Test", directory.path().to_path_buf(), "")
            .unwrap();
        let worker = state
            .create_session(
                project,
                "Worker",
                "Task",
                Provider::Codex,
                SessionRole::Worker,
            )
            .unwrap();
        let mut controller = TestController::new(
            Store::new(directory.path().join("workspace.json")),
            state,
            directory.path(),
        )
        .unwrap();
        let (reply, _) = mpsc::channel();
        assert!(
            controller
                .handle_tool(&ControlCall {
                    deadline: std::time::Instant::now() + std::time::Duration::from_secs(15),
                    actor: worker,
                    tool: "list_projects".into(),
                    arguments: json!({}),
                    reply: reply.clone()
                })
                .is_err()
        );
        controller
            .handle_tool(&ControlCall {
                deadline: std::time::Instant::now() + std::time::Duration::from_secs(15),
                actor: worker,
                tool: "report_progress".into(),
                arguments: json!({"message":"Investigating"}),
                reply: reply.clone(),
            })
            .unwrap();
        assert!(controller.workspace.questions.is_empty());
        let before = serde_json::to_value(&controller.workspace).unwrap();
        let activity = controller
            .handle_tool(&ControlCall {
                deadline: std::time::Instant::now() + std::time::Duration::from_secs(15),
                actor: worker,
                tool: "list_activity".into(),
                arguments: json!({}),
                reply: reply.clone(),
            })
            .unwrap();
        assert_eq!(activity["caller_session_id"], json!(worker));
        assert_eq!(activity["sessions"][0]["is_self"], true);
        assert_eq!(activity["all_idle"], false); // Queued caller is included.
        assert_eq!(serde_json::to_value(&controller.workspace).unwrap(), before);
        assert!(activity["sessions"][0].get("prompt").is_none());
        controller
            .handle_tool(&ControlCall {
                deadline: std::time::Instant::now() + std::time::Duration::from_secs(15),
                actor: worker,
                tool: "ask_manager".into(),
                arguments: json!({"question":"Which behavior?"}),
                reply,
            })
            .unwrap();
        assert_eq!(controller.workspace.questions.len(), 1);
        assert_eq!(
            controller.store.load().unwrap().questions[0].text,
            "Which behavior?"
        );
    }

    #[test]
    fn agents_read_todos_and_claim_them_but_only_the_user_writes_them() {
        let directory = tempfile::tempdir().unwrap();
        let (mut controller, worker) = fixture(directory.path());
        let project = controller.workspace.projects[0].id;
        let manager = controller
            .commit(|state| {
                state.create_session(
                    project,
                    "Manager",
                    "",
                    Provider::Codex,
                    SessionRole::Coordinator,
                )
            })
            .unwrap();
        let backlog = TodoOwner::Project(project);
        let first = controller
            .add_todo(
                backlog,
                TodoKind::Todo,
                "Fix the sidebar",
                "Keep it narrow",
                &[],
            )
            .unwrap();
        let note = controller
            .add_todo(backlog, TodoKind::Note, "Built with egui", "", &[])
            .unwrap();
        let finished = controller
            .add_todo(backlog, TodoKind::Todo, "Shipped", "", &[])
            .unwrap();
        controller.complete_todo(finished, true).unwrap();
        let own = controller
            .add_todo(TodoOwner::Session(worker), TodoKind::Todo, "Mine", "", &[])
            .unwrap();
        let (reply, _) = mpsc::channel();
        let tool = |controller: &mut Controller, actor, tool: &str, arguments| {
            controller.handle_tool(&ControlCall {
                deadline: std::time::Instant::now() + std::time::Duration::from_secs(15),
                actor,
                tool: tool.into(),
                arguments,
                reply: reply.clone(),
            })
        };

        let before = controller.workspace.clone();
        let listing = tool(&mut controller, worker, "list_todos", json!({})).unwrap();
        assert_eq!(controller.workspace, before);
        assert_eq!(
            listing["session"],
            json!([{"id":own,"kind":"todo","title":"Mine"}])
        );
        assert_eq!(
            listing["project"],
            json!([
                {"id":first,"kind":"todo","title":"Fix the sidebar","details":"Keep it narrow"},
                {"id":note,"kind":"note","title":"Built with egui"},
            ])
        );
        let all = tool(&mut controller, worker, "list_todos", json!({"done":true})).unwrap();
        assert_eq!(
            all["project"][2],
            json!({"id":finished,"kind":"todo","title":"Shipped","done":true})
        );
        assert!(tool(&mut controller, worker, "list_todos", json!({"done":"yes"})).is_err());

        // What the user filed under a section says so, and is listed after the rest.
        let urgent = controller.add_todo_section(backlog, "Urgent").unwrap();
        controller.place_todo(first, Some(urgent), None).unwrap();
        let filed = controller
            .add_todo_in(backlog, Some(urgent), TodoKind::Todo, "Filed", "", &[])
            .unwrap();
        let listing = tool(&mut controller, worker, "list_todos", json!({})).unwrap();
        assert_eq!(
            listing["project"],
            json!([
                {"id":note,"kind":"note","title":"Built with egui"},
                {"id":first,"kind":"todo","title":"Fix the sidebar","details":"Keep it narrow","section":"Urgent"},
                {"id":filed,"kind":"todo","title":"Filed","section":"Urgent"},
            ])
        );
        controller.delete_todo(filed).unwrap();
        controller.delete_todo_section(urgent).unwrap();
        let before = controller.workspace.clone();

        for refused in [
            json!({"todo_id":note}),
            json!({"todo_id":finished}),
            json!({}),
        ] {
            assert!(tool(&mut controller, worker, "claim_todo", refused).is_err());
        }
        assert_eq!(controller.workspace, before);
        let claimed = tool(
            &mut controller,
            worker,
            "claim_todo",
            json!({"todo_id":first}),
        )
        .unwrap();
        assert_eq!(claimed["status"], "claimed");
        assert_eq!(claimed["todo"]["title"], "Fix the sidebar");
        let saved = controller.store.load().unwrap();
        assert_eq!(
            saved
                .todos(TodoOwner::Session(worker))
                .map(|todo| todo.id)
                .collect::<Vec<_>>(),
            [own, first]
        );

        // Images are listed as files the agent can open.
        let images = TodoImageChanges {
            add: vec![NewTodoImage {
                name: "Sidebar.png".into(),
                data: b"\x89PNG\r\n\x1a\nimage".to_vec(),
            }],
            remove: vec![],
        };
        controller.edit_todo(first, "Fix", "", &images).unwrap();
        let listing = tool(&mut controller, worker, "list_todos", json!({})).unwrap();
        let files = listing["session"][1]["images"].as_array().unwrap();
        assert_eq!(files.len(), 1);
        let file = Path::new(files[0].as_str().unwrap());
        assert!(file.starts_with(directory.path()));
        assert_eq!(std::fs::read(file).unwrap(), images.add[0].data);
        // An edit that is refused leaves no file behind.
        assert!(controller.edit_todo(first, " ", "", &images).is_err());
        let folder = file.parent().unwrap();
        assert_eq!(std::fs::read_dir(folder).unwrap().count(), 1);
        let saved = controller.store.load().unwrap();

        // No agent command writes, moves, completes or deletes a todo.
        for write in [
            "add_todo",
            "edit_todo",
            "move_todo",
            "complete_todo",
            "delete_todo",
        ] {
            let arguments = json!({"todo_id":first,"title":"Changed","done":true});
            assert!(tool(&mut controller, worker, write, arguments).is_err());
        }
        // A manager reads its own lists; there is no project list for it to claim from.
        let listing = tool(&mut controller, manager, "list_todos", json!({})).unwrap();
        assert_eq!(listing["session"], json!([]));
        assert!(
            tool(
                &mut controller,
                manager,
                "claim_todo",
                json!({"todo_id":note})
            )
            .is_err()
        );
        assert_eq!(controller.workspace, saved);

        // An archived session's unfinished todos go back to its project.
        controller.archive_session(worker).unwrap();
        assert_eq!(
            controller
                .workspace
                .todos(backlog)
                .filter(|todo| todo.is_open())
                .map(|todo| todo.id)
                .collect::<Vec<_>>(),
            [own, first]
        );
    }

    #[cfg(unix)]
    #[test]
    fn the_user_gives_a_session_a_todo_only_when_its_agent_is_told_of_it() {
        let directory = tempfile::tempdir().unwrap();
        let (mut controller, worker) = fixture(directory.path());
        let backlog = TodoOwner::Project(controller.workspace.projects[0].id);
        let todo = controller
            .add_todo(backlog, TodoKind::Todo, "Fix the sidebar", "", &[])
            .unwrap();
        let note = controller
            .add_todo(backlog, TodoKind::Note, "Built with egui", "", &[])
            .unwrap();
        let message = "Take a look at this task: Fix the sidebar";
        let before = controller.workspace.clone();
        // No agent is running to be told, so the todo stays on the project's list.
        let error = controller.assign_todo(todo, worker, message).unwrap_err();
        assert!(error.to_string().contains("not running"), "{error:#}");
        assert_eq!(controller.workspace, before);

        connect_fixture(&mut controller, worker);
        let before = controller.workspace.clone();
        // What the agent could not claim is not handed to it, and it is told nothing.
        for refused in [note, uuid::Uuid::new_v4()] {
            assert!(controller.assign_todo(refused, worker, message).is_err());
        }
        assert!(
            controller
                .assign_todo(todo, uuid::Uuid::new_v4(), message)
                .is_err()
        );
        assert_eq!(controller.workspace, before);
        assert_eq!(before.session(worker).unwrap().status, SessionStatus::Idle);

        controller.assign_todo(todo, worker, message).unwrap();
        let saved = controller.store.load().unwrap();
        let list = |owner| saved.todos(owner).map(|todo| todo.id).collect::<Vec<_>>();
        assert_eq!(list(TodoOwner::Session(worker)), [todo]);
        assert_eq!(list(backlog), [note]);
        // The message started the agent on it.
        assert_eq!(
            saved.session(worker).unwrap().status,
            SessionStatus::Running
        );
        // Given again after a lost reply, it stays where it is.
        controller.assign_todo(todo, worker, message).unwrap();
        assert_eq!(
            controller
                .workspace
                .todos(TodoOwner::Session(worker))
                .count(),
            1
        );
    }

    #[test]
    fn new_unnamed_workers_receive_naming_instructions_for_every_provider() {
        let directory = tempfile::tempdir().unwrap();
        let (mut controller, existing) = fixture(directory.path());
        let project = controller.workspace.session(existing).unwrap().project_id;
        for provider in forkyard_agents::adapters()
            .iter()
            .map(|adapter| adapter.provider())
        {
            for (title, prompt) in [
                (
                    "",
                    "I have a long description of the sidebar redesign that needs a short name",
                ),
                ("", ""),
                ("My chosen name", "Fix the sidebar"),
            ] {
                let id = controller
                    .create_session(SessionRequest {
                        model_options: None,
                        project_id: project,
                        title: title.into(),
                        prompt: prompt.into(),
                        provider,
                        kind: SessionKind::Agent,
                        role: SessionRole::Worker,
                        isolated: true,
                        base_branch: None,
                        parent: None,
                        todo: None,
                    })
                    .unwrap();
                // Complete provisioning without launching a real coding agent.
                let outcome = controller
                    .receiver
                    .recv_timeout(std::time::Duration::from_secs(10))
                    .unwrap();
                assert_eq!(outcome.id, id);
                controller.commit_provisioned(outcome).unwrap();
                let saved = controller.store.load().unwrap();
                let session = saved.session(id).unwrap();
                assert_eq!(session.initial_name_pending, title.is_empty());
                assert!(!session.title.is_empty());
                assert_eq!(session.prompt, prompt);
                let instructions = session_instructions(session, directory.path()).unwrap();
                assert_eq!(
                    instructions.contains("Initial session naming:"),
                    title.is_empty()
                );
                if title.is_empty() {
                    assert!(instructions.contains("wait for the first user request"));
                    assert!(instructions.contains("forkyard ask-user"));
                } else {
                    assert_eq!(session.title, title);
                    assert!(instructions.contains("Do not run `forkyard rename-session`"));
                }
            }
        }
        let existing = controller.workspace.session(existing).unwrap();
        assert!(
            !session_instructions(existing, directory.path())
                .unwrap()
                .contains("Initial session naming:")
        );
    }

    #[test]
    fn a_model_and_effort_are_saved_for_the_agents_that_take_them() {
        let directory = tempfile::tempdir().unwrap();
        let (mut controller, existing) = fixture(directory.path());
        let project = controller.workspace.session(existing).unwrap().project_id;
        let request = |provider, kind, model: &str, effort: &str| SessionRequest {
            model_options: Some(ModelOptions {
                model: Some(model.into()),
                reasoning_effort: Some(effort.into()),
            }),
            project_id: project,
            title: "Chosen model".into(),
            prompt: "Task".into(),
            provider,
            kind,
            role: SessionRole::Worker,
            isolated: true,
            base_branch: None,
            parent: None,
            todo: None,
        };
        for provider in forkyard_agents::adapters()
            .iter()
            .map(|adapter| adapter.provider())
        {
            // The level is whatever the agent's own CLI names, not a list of Forkyard's.
            let created = controller.create_session(request(
                provider,
                SessionKind::Agent,
                "fable",
                "persistent",
            ));
            if !matches!(provider, Provider::Claude | Provider::Codex) {
                let error = created.unwrap_err().to_string();
                assert!(error.contains(provider.label()), "{error}");
                assert!(
                    controller
                        .model_catalog_query(provider)
                        .err()
                        .unwrap()
                        .to_string()
                        .contains(provider.label())
                );
                continue;
            }
            let id = created.unwrap();
            // Complete provisioning without launching a real coding agent.
            let outcome = controller
                .receiver
                .recv_timeout(std::time::Duration::from_secs(10))
                .unwrap();
            controller.commit_provisioned(outcome).unwrap();
            let saved = controller.store.load().unwrap();
            let options = saved.session(id).unwrap().model_options.clone().unwrap();
            assert_eq!(options.model.as_deref(), Some("fable"));
            assert_eq!(options.reasoning_effort.as_deref(), Some("persistent"));
            // Workspaces and older viewers know the choice by its first name.
            let stored = serde_json::to_value(saved.session(id).unwrap()).unwrap();
            assert_eq!(stored["model_options"]["model"], "fable");
        }
        let sessions = controller.workspace.sessions.len();
        for (kind, model, effort) in [
            (SessionKind::Terminal, "fable", "high"),
            (SessionKind::Agent, "--dangerously-skip-permissions", "high"),
            (SessionKind::Agent, "two words", "high"),
            (SessionKind::Agent, "fable", "--resume"),
            (SessionKind::Agent, "fable", "High"),
        ] {
            assert!(
                controller
                    .create_session(request(Provider::Claude, kind, model, effort))
                    .is_err(),
                "{kind:?} {model} {effort}"
            );
        }
        assert_eq!(controller.workspace.sessions.len(), sessions);
    }

    #[test]
    fn rename_tool_is_scoped_persisted_and_atomic() {
        let directory = tempfile::tempdir().unwrap();
        let (mut controller, worker) = fixture(directory.path());
        controller
            .workspace
            .session_mut(worker)
            .unwrap()
            .initial_name_pending = true;
        let project = controller.workspace.session(worker).unwrap().project_id;
        let other = controller
            .workspace
            .create_session(
                project,
                "Other worker",
                "",
                Provider::Codex,
                SessionRole::Worker,
            )
            .unwrap();
        let (reply, _) = mpsc::channel();
        let mut call = ControlCall {
            deadline: std::time::Instant::now() + std::time::Duration::from_secs(60),
            actor: worker,
            tool: "rename_session".into(),
            arguments: json!({"title":"Sidebar redesign", "session_id":other}),
            reply,
        };
        assert!(controller.handle_tool(&call).is_err());
        assert_eq!(
            controller.workspace.session(other).unwrap().title,
            "Other worker"
        );
        call.arguments = json!({"title":"Sidebar redesign"});
        controller.store = Store::new(directory.path()); // Force a failed save.
        assert!(controller.handle_tool(&call).is_err());
        assert_eq!(controller.workspace.session(worker).unwrap().title, "Agent");
        assert!(
            controller
                .workspace
                .session(worker)
                .unwrap()
                .initial_name_pending
        );
        controller.store = Store::new(directory.path().join("workspace.json"));
        assert_eq!(
            controller.handle_tool(&call).unwrap()["title"],
            "Sidebar redesign"
        );
        let saved = controller.store.load().unwrap();
        assert_eq!(saved.session(worker).unwrap().title, "Sidebar redesign");
        assert!(!saved.session(worker).unwrap().initial_name_pending);
        assert!(
            !session_instructions(saved.session(worker).unwrap(), directory.path())
                .unwrap()
                .contains("Initial session naming:")
        );
        assert!(controller.handle_tool(&call).is_err());
        controller.rename_session(worker, "User's choice").unwrap();
        assert!(controller.handle_tool(&call).is_err());
        assert_eq!(
            controller.workspace.session(worker).unwrap().title,
            "User's choice"
        );
    }

    #[cfg(unix)]
    #[test]
    fn initial_naming_expires_after_the_first_turn_but_allows_clarification() {
        for clarify in [false, true] {
            let directory = tempfile::tempdir().unwrap();
            let (mut controller, worker) = fixture(directory.path());
            controller
                .workspace
                .session_mut(worker)
                .unwrap()
                .initial_name_pending = true;
            connect_fixture(&mut controller, worker);
            let (reply, _) = mpsc::channel();
            if clarify {
                controller
                    .handle_tool(&ControlCall {
                        actor: worker,
                        tool: "ask_user".into(),
                        arguments: json!({"question":"What would you like to work on?"}),
                        deadline: std::time::Instant::now() + std::time::Duration::from_secs(60),
                        reply: reply.clone(),
                    })
                    .unwrap();
            }
            controller
                .apply_update(RuntimeUpdate::Event(forkyard_agents::AgentEvent {
                    id: uuid::Uuid::new_v4().to_string(),
                    session_id: worker,
                    kind: AgentEventKind::TurnFinished { summary: None },
                    raw: Value::Null,
                }))
                .unwrap();
            assert_eq!(
                controller
                    .store
                    .load()
                    .unwrap()
                    .session(worker)
                    .unwrap()
                    .initial_name_pending,
                clarify
            );
            if clarify {
                controller
                    .commit(|state| {
                        state.questions[0].answer = Some("The iOS app".into());
                        state.questions[0].delivered = true;
                        Ok(())
                    })
                    .unwrap();
            }
            let result = controller.handle_tool(&ControlCall {
                deadline: std::time::Instant::now() + std::time::Duration::from_secs(60),
                actor: worker,
                tool: "rename_session".into(),
                arguments: json!({"title":"iOS app"}),
                reply,
            });
            assert_eq!(result.is_ok(), clarify);
            assert!(
                !controller
                    .workspace
                    .session(worker)
                    .unwrap()
                    .initial_name_pending
            );
        }
    }

    #[test]
    fn async_questions_are_durable_and_replay_does_not_reopen_answers() {
        let directory = tempfile::tempdir().unwrap();
        let (mut controller, id) = fixture(directory.path());
        let update = RuntimeUpdate::QuestionAsked(
            id,
            "thread/item/0".into(),
            "Which device?".into(),
            vec!["iPhone".into(), "Desktop".into()],
            false,
        );
        controller.apply_update(update.clone()).unwrap();
        controller.apply_update(update.clone()).unwrap();
        assert_eq!(controller.workspace.questions.len(), 1);
        let question = controller.workspace.questions[0].id;
        assert_eq!(
            controller.store.load().unwrap().questions[0].options,
            ["iPhone", "Desktop"]
        );
        controller
            .answer_question(question, "iPhone".into())
            .unwrap();
        assert!(
            controller
                .answer_question(question, "Desktop".into())
                .is_err()
        );
        // Load the persisted state as on relaunch, then replay the provider item.
        controller.workspace = controller.store.load().unwrap();
        controller.apply_update(update).unwrap();
        assert_eq!(controller.workspace.questions.len(), 1);
        assert_eq!(
            controller.workspace.questions[0].answer.as_deref(),
            Some("iPhone")
        );
        controller
            .apply_update(RuntimeUpdate::QuestionAsked(
                id,
                "thread/item/1".into(),
                "Project name?".into(),
                vec![],
                false,
            ))
            .unwrap();
        assert_eq!(controller.workspace.questions.len(), 2);
    }

    #[test]
    fn new_async_question_does_not_inherit_a_legacy_answer() {
        let directory = tempfile::tempdir().unwrap();
        let (mut controller, id) = fixture(directory.path());
        let legacy = controller
            .workspace
            .ask_user(id, "Which device?".into())
            .unwrap();
        controller
            .answer_question(legacy, "Desktop".into())
            .unwrap();
        controller
            .apply_update(RuntimeUpdate::QuestionAsked(
                id,
                "thread/new/0".into(),
                "Which device?".into(),
                vec![],
                false,
            ))
            .unwrap();
        assert_eq!(controller.workspace.questions.len(), 2);
        assert!(controller.workspace.questions[1].is_pending());
        assert!(controller.workspace.questions[0].source.is_none());
    }

    #[test]
    fn provider_replay_adopts_legacy_answers_and_dismissals() {
        for answered in [true, false] {
            let directory = tempfile::tempdir().unwrap();
            let (mut controller, id) = fixture(directory.path());
            let legacy = controller
                .workspace
                .ask_user(id, "Which device?".into())
                .unwrap();
            if answered {
                controller
                    .answer_question(legacy, "Desktop".into())
                    .unwrap();
            } else {
                controller.dismiss_question(id, legacy).unwrap();
            }
            let update = RuntimeUpdate::QuestionAsked(
                id,
                "thread/item/0".into(),
                "Which device?".into(),
                vec!["Desktop".into()],
                true,
            );
            controller.apply_update(update.clone()).unwrap();
            controller.workspace = controller.store.load().unwrap();
            controller.apply_update(update).unwrap();
            assert_eq!(controller.workspace.questions.len(), 1);
            let question = &controller.workspace.questions[0];
            assert_eq!(question.id, legacy);
            assert!(!question.is_pending());
            assert_eq!(question.source.as_deref(), Some("thread/item/0"));
            assert_eq!(question.answer.as_deref(), answered.then_some("Desktop"));
            // The same wording in a distinct provider item is a new question.
            controller
                .apply_update(RuntimeUpdate::QuestionAsked(
                    id,
                    "thread/new/0".into(),
                    "Which device?".into(),
                    vec![],
                    false,
                ))
                .unwrap();
            assert_eq!(
                controller
                    .workspace
                    .questions
                    .iter()
                    .filter(|q| q.is_pending())
                    .count(),
                1
            );
        }
    }

    #[test]
    fn replay_reconciles_existing_legacy_duplicates_and_closes_only_superseded_questions() {
        let directory = tempfile::tempdir().unwrap();
        let (mut controller, id) = fixture(directory.path());
        let first = RuntimeUpdate::QuestionAsked(
            id,
            "thread/item/0".into(),
            "Which device?".into(),
            vec![],
            true,
        );
        let second = RuntimeUpdate::QuestionAsked(
            id,
            "thread/item/1".into(),
            "Project name?".into(),
            vec![],
            true,
        );
        controller.apply_update(first.clone()).unwrap();
        controller.apply_update(second.clone()).unwrap();
        let legacy = controller
            .workspace
            .ask_user(id, "Which device?".into())
            .unwrap();
        controller
            .answer_question(legacy, "Desktop".into())
            .unwrap();
        controller.apply_update(first.clone()).unwrap();
        assert_eq!(
            controller
                .workspace
                .questions
                .iter()
                .filter(|q| q.is_pending())
                .count(),
            1
        );
        assert_eq!(
            controller
                .workspace
                .questions
                .iter()
                .filter(|q| q.answer.is_some() && !q.dismissed && !q.delivered)
                .count(),
            1,
            "Only one answer may be queued"
        );
        let mcp = controller
            .workspace
            .ask_user(id, "Unrelated MCP question".into())
            .unwrap();
        controller
            .apply_update(RuntimeUpdate::QuestionsClosed(
                id,
                vec!["thread/item/0".into(), "thread/item/1".into()],
            ))
            .unwrap();
        controller.workspace = controller.store.load().unwrap();
        controller.apply_update(first).unwrap();
        controller.apply_update(second).unwrap();
        let pending: Vec<_> = controller
            .workspace
            .questions
            .iter()
            .filter(|q| q.is_pending())
            .collect();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].id, mcp);
        assert_eq!(
            controller.workspace.questions[0].answer.as_deref(),
            Some("Desktop")
        );
    }

    #[test]
    fn native_replies_are_saved_as_delivered_history_without_queuing_another_turn() {
        let directory = tempfile::tempdir().unwrap();
        let (mut controller, id) = fixture(directory.path());
        controller
            .apply_update(RuntimeUpdate::QuestionAnswered(
                id,
                "Which approach?".into(),
                "Second option".into(),
            ))
            .unwrap();
        let saved = controller.store.load().unwrap();
        let question = &saved.questions[0];
        assert_eq!(question.from_session, id);
        assert_eq!(question.answer.as_deref(), Some("Second option"));
        assert!(question.delivered);
        controller.deliver_pending().unwrap();
        assert!(!controller.runtime.is_running(id));
    }

    #[cfg(unix)]
    #[test]
    fn archiving_stops_both_terminals_and_ignores_late_updates_without_losing_history() {
        let directory = tempfile::tempdir().unwrap();
        let (mut controller, id) = fixture(directory.path());
        connect_fixture(&mut controller, id);
        controller
            .runtime
            .start_shell(id, directory.path())
            .unwrap();
        controller
            .runtime
            .record_notice(id, "Keep this conversation".into())
            .unwrap();
        controller.pending_resume.push_back(id);
        controller.archive_session(id).unwrap();
        assert!(!controller.is_reconnecting(id));
        assert!(controller.start_session(id).is_err());
        assert!(controller.open_shell(id).is_err());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while controller.runtime.is_running(id) || controller.runtime.shells[&id].is_alive() {
            assert!(std::time::Instant::now() < deadline);
            controller.poll();
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        for update in [
            RuntimeUpdate::Ready(id),
            RuntimeUpdate::Exited(id, true),
            RuntimeUpdate::Event(forkyard_agents::AgentEvent {
                id: "late-error".into(),
                session_id: id,
                kind: AgentEventKind::Error {
                    message: "Process stopped".into(),
                },
                raw: Value::Null,
            }),
        ] {
            controller.apply_update(update).unwrap();
        }
        controller.shutdown().unwrap();
        assert!(
            controller
                .store
                .load()
                .unwrap()
                .session(id)
                .unwrap()
                .is_archived()
        );
        assert_eq!(controller.runtime.history(id).unwrap().len(), 1);
        controller.restore_session(id).unwrap();
        let session = controller.workspace.session(id).unwrap();
        assert!(!session.resume_on_startup);
        assert_eq!(
            session.provider_session_id.as_deref(),
            Some("saved-conversation")
        );
        assert!(!controller.runtime.is_running(id));
    }

    #[cfg(unix)]
    #[test]
    fn deletion_waits_for_observers_and_removes_only_forkyard_history() {
        let directory = tempfile::tempdir().unwrap();
        let (mut controller, id) = fixture(directory.path());
        let project_file = directory.path().join("valuable-code.txt");
        std::fs::write(&project_file, "keep my changes").unwrap();
        let mut plan = shell_plan(directory.path());
        plan.executable = "/bin/sh".into();
        plan.args = vec![
            "-c".into(),
            "while read -r line; do printf '%s\\n' \"$line\"; done".into(),
        ];
        let run = controller.runtime.run_directory(id).unwrap();
        controller
            .runtime
            .start(id, &plan, Some(Provider::Codex), run)
            .unwrap();
        controller
            .runtime
            .start_shell(id, directory.path())
            .unwrap();
        controller
            .runtime
            .record_notice(id, "Remove this history".into())
            .unwrap();
        let history = controller.runtime.session_directory(id);
        controller.delete_session(id).unwrap();
        assert!(controller.store.load().unwrap().session(id).is_err());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !controller.workspace.pending_session_deletions.is_empty() {
            assert!(
                std::time::Instant::now() < deadline,
                "cleanup never finished: {:?}",
                controller.notice
            );
            controller.poll();
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        controller
            .apply_update(RuntimeUpdate::ObservationError(id, "late callback".into()))
            .unwrap();
        controller
            .apply_update(RuntimeUpdate::Exited(id, true))
            .unwrap();
        assert!(!history.exists());
        assert!(controller.notice.is_none());
        controller.poll();
        assert!(!controller.runtime.consoles.contains_key(&id));
        assert!(!controller.runtime.shells.contains_key(&id));
        assert_eq!(
            std::fs::read_to_string(project_file).unwrap(),
            "keep my changes"
        );
    }

    #[test]
    fn history_cleanup_resumes_after_restart() {
        let directory = tempfile::tempdir().unwrap();
        let (mut controller, id) = fixture(directory.path());
        controller
            .runtime
            .record_notice(id, "Pending deletion".into())
            .unwrap();
        let history = controller.runtime.session_directory(id);
        controller.delete_session(id).unwrap();
        let saved = controller.store.load().unwrap();
        assert_eq!(saved.pending_session_deletions, vec![id]);
        let store = Store::new(controller.store.path());
        drop(controller);
        let mut restarted = TestController::new(store, saved, directory.path()).unwrap();
        restarted.poll();
        assert!(!history.exists());
        assert!(
            restarted
                .store
                .load()
                .unwrap()
                .pending_session_deletions
                .is_empty()
        );
    }
}
