pub mod dashboard;
pub mod disk_space;
mod dock_badge;
pub mod extensions;
pub(crate) mod folder_picker;
mod git_overview;
mod history;
mod links;
pub mod navigation;
pub mod open_in;
pub mod panes;
pub mod sidebar;
mod toast;
pub(crate) mod update;
mod window_capture;

use crate::{
    project::{
        add::{AddAction, ProjectAddDialog},
        branch_picker::{ProjectBranchAction, ProjectBranchDialog},
        deletion::ProjectDeletionDialog,
        icon::{Icons, dialog::ProjectIconDialog},
        rename::ProjectRenameDialog,
    },
    session::{
        activity,
        form::{FormAction, NewSessionDialog},
        import::ImportDialog,
        management::{SessionAction, SessionCommand, SessionDialog},
    },
    settings::{SettingsAction, SettingsDialog, SettingsPage, view::ViewSettings},
    shared::{
        controller::{Controller, SessionRequest},
        theme,
    },
};
use anyhow::{Context, Result, ensure};
use dashboard::Dashboard;
use dock_badge::DockBadge;
use eframe::egui::{self, RichText};
use folder_picker::FolderPicker;
use forkyard_core::{
    ProjectId, Provider, SessionId, SessionKind, SessionRole, SessionStatus, TodoKind, TodoOwner,
};
use links::{LinkedTodo, ProjectChoice, ProjectPrompt};
use navigation::{Action, QuickSwitcher};
use panes::{PaneBehavior, PaneLayouts, ViewRegistry, WorkspaceView};
use std::{
    collections::HashSet,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};
use toast::{Notice, Toast};

pub struct ForkyardApp {
    controller: Controller,
    layout_path: PathBuf,
    _layout_lock: std::fs::File,
    layouts: PaneLayouts,
    history: history::History,
    registry: ViewRegistry,
    selected_project: Option<ProjectId>,
    preview: Option<crate::preview::PreviewProfile>,
    sidebar_preview: Option<sidebar::preview::Gallery>,
    dashboard: Dashboard,
    extensions: extensions::Host,
    project_page: crate::project::page::ProjectPage,
    git_overview: git_overview::GitOverview,
    dock_badge: DockBadge,
    disk_space: disk_space::DiskSpace,
    app_update: update::AppUpdate,
    session_host: crate::settings::session_host::SessionHost,
    view_settings: ViewSettings,
    terminal_toast: Toast,
    notice_toast: Toast,
    notice: Option<Notice>,
    quick_switcher: QuickSwitcher,
    folder_picker: FolderPicker,
    dialog_error: Option<String>,
    session_dialog: Option<SessionDialog>,
    import: Option<ImportDialog>,
    focus_dialog: bool,
    project_add: ProjectAddDialog,
    show_folders: bool,
    folder_path: String,
    new_session: Option<NewSessionDialog>,
    settings_dialog: Option<SettingsDialog>,
    merge_queue: Option<crate::project::merge_queue::MergeQueueDialog>,
    project_branches: Option<ProjectBranchDialog>,
    project_deletion: Option<ProjectDeletionDialog>,
    project_rename: Option<ProjectRenameDialog>,
    project_icon: Option<ProjectIconDialog>,
    project_icons: Icons,
    /// Todos from a link that wait for the user to choose their project.
    /// `close_dialogs` leaves them, so that opening another dialog can't lose them.
    todo_project: Option<ProjectPrompt>,
    last_provider: Provider,
    /// The preset the last session was started with, if it was one.
    last_preset: Option<String>,
    last_layout_save: Instant,
    layout_snapshot: String,
    archive_closures: HashSet<SessionId>,
    window_capture: window_capture::WindowCapture,
    /// Set while this GUI runs out of sight; see `preview::hidden`.
    hidden: Option<crate::preview::hidden::HiddenWindow>,
    /// The hidden GUI is quitting to make way for a visible one.
    reveal: bool,
    /// A session whose seen mark failed; not retried while it stays in view.
    seen_failed: Option<SessionId>,
}

impl ForkyardApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        data_root: PathBuf,
        endpoint: forkyard_protocol::backend::Endpoint,
        register_viewer: bool,
        hidden: bool,
    ) -> Result<Self> {
        theme::install(&cc.egui_ctx);
        let context = cc.egui_ctx.clone();
        let wake: forkyard_protocol::Wake = Arc::new(move || context.request_repaint());
        let layout_root = crate::shared::paths::data_root()?;
        let preview = crate::preview::preview_profile()?;
        let viewer = preview
            .as_ref()
            .map(|p| p.source_root.display().to_string())
            .unwrap_or_else(|| "production".into());
        let viewer_root = layout_root.join("viewers").join(format!(
            "{:016x}",
            viewer
                .bytes()
                .fold(0xcbf29ce484222325_u64, |h, b| (h ^ u64::from(b))
                    .wrapping_mul(0x100000001b3))
        ));
        std::fs::create_dir_all(&viewer_root)?;
        let (layout_path, layout_lock) = (0..32)
            .find_map(|slot| {
                let path = viewer_root.join(format!("panes-{slot}.json"));
                forkyard_core::Store::new(path.clone())
                    .acquire_lock()
                    .ok()
                    .map(|lock| (path, lock))
            })
            .context("Too many Forkyard viewers are open")?;
        // A second window gets its own layout; a restarted viewer restores its last layout.
        let controller = Controller::connect(data_root, endpoint, wake)?;
        if register_viewer {
            controller
                .rpc()
                .call::<()>(forkyard_protocol::backend::Command::RegisterViewer {
                    executable: std::env::current_exe()?,
                })?;
        }
        let workspace = &controller.workspace;
        let source = if layout_path.exists() {
            layout_path.clone()
        } else {
            layout_root.join("panes.json")
        };
        let mut layouts = PaneLayouts::load(&source)
            .context("Read pane layout. Existing layout was preserved.")?;
        layouts.migrate(workspace);
        // Sections deleted since the window was last open have nothing to fold.
        layouts
            .folded_todo_sections
            .retain(|id| workspace.todo_sections.iter().any(|s| s.id == *id));
        crate::todo::set_folded_sections(&cc.egui_ctx, layouts.folded_todo_sections.clone());
        if workspace.projects.is_empty() && layouts.view == WorkspaceView::Project {
            layouts.view = WorkspaceView::Dashboard;
        }
        let selected_project = layouts
            .selected_project
            .filter(|id| workspace.projects.iter().any(|p| p.id == *id))
            .or_else(|| {
                workspace
                    .projects
                    .iter()
                    .find(|p| p.is_user_project())
                    .map(|p| p.id)
            })
            .or_else(|| workspace.projects.first().map(|p| p.id));
        let layout_snapshot = serde_json::to_string(&layouts)?;
        let project_icons = Icons::new(controller.data_root.clone(), &cc.egui_ctx);
        let hidden = hidden
            .then(|| crate::preview::hidden::HiddenWindow::claim(&controller.data_root))
            .transpose()?;
        Ok(Self {
            disk_space: disk_space::DiskSpace::watch(controller.data_root.clone()),
            app_update: update::AppUpdate::watch(
                &controller.data_root,
                register_viewer && preview.is_none(),
            ),
            session_host: crate::settings::session_host::SessionHost::new(
                controller.data_root.clone(),
            ),
            view_settings: ViewSettings::load(&controller.data_root),
            sidebar_preview: (cfg!(debug_assertions) && preview.is_some())
                .then(|| sidebar::preview::Gallery::new(workspace.projects.is_empty())),
            controller,
            layout_path,
            _layout_lock: layout_lock,
            layouts,
            history: Default::default(),
            registry: ViewRegistry::new(),
            selected_project,
            preview,
            dashboard: Dashboard::default(),
            extensions: Default::default(),
            project_page: Default::default(),
            git_overview: Default::default(),
            dock_badge: DockBadge::default(),
            terminal_toast: Toast::default(),
            notice_toast: Toast::default(),
            notice: None,
            quick_switcher: QuickSwitcher::default(),
            folder_picker: FolderPicker::new(hidden.is_none()),
            dialog_error: None,
            session_dialog: None,
            import: None,
            focus_dialog: false,
            project_add: Default::default(),
            show_folders: false,
            folder_path: String::new(),
            new_session: None,
            settings_dialog: None,
            merge_queue: None,
            project_branches: None,
            project_deletion: None,
            project_rename: None,
            project_icon: None,
            project_icons,
            todo_project: None,
            last_provider: Provider::default(),
            last_preset: None,
            last_layout_save: Instant::now(),
            layout_snapshot,
            archive_closures: HashSet::new(),
            window_capture: Default::default(),
            hidden,
            reveal: false,
            seen_failed: None,
        })
    }

    /// A stopped session on screen in the focused window has been seen.
    fn mark_visible_session_seen(&mut self, ctx: &egui::Context) {
        if self
            .sidebar_preview
            .as_ref()
            .is_some_and(|gallery| gallery.compare)
        {
            return;
        }
        let visible = self
            .selected_project
            .filter(|_| self.layouts.view == WorkspaceView::Project)
            .and_then(|project| self.layouts.active_session(project))
            .filter(|_| ctx.input(|i| i.focused) && self.controller.connected());
        let unseen = visible.filter(|id| {
            self.controller
                .workspace
                .session(*id)
                .is_ok_and(|session| activity::for_session(&self.controller, session).unseen())
        });
        let Some(id) = unseen else {
            self.seen_failed = None;
            return;
        };
        if self.seen_failed != Some(id) && self.controller.mark_session_seen(id).is_err() {
            self.seen_failed = Some(id);
        }
    }

    fn open_session(&mut self, id: SessionId) {
        if self
            .controller
            .workspace
            .session(id)
            .is_ok_and(|s| s.status == SessionStatus::Archived)
        {
            self.session_action(SessionAction::InspectArchive(id));
            return;
        }
        if let Ok(session) = self.controller.workspace.session(id) {
            self.layouts.view = WorkspaceView::Project;
            self.selected_project = Some(session.project_id);
            self.layouts.open(
                session.project_id,
                id,
                if session.kind == SessionKind::Terminal {
                    "terminal"
                } else {
                    "agent_terminal"
                },
            );
        }
    }

    /// Show the project's own page, not the session last open in it.
    fn open_project(&mut self, id: ProjectId) {
        self.layouts.view = WorkspaceView::Project;
        self.selected_project = Some(id);
        self.layouts.open_project_page(id);
    }

    fn normal_project(&self) -> Option<ProjectId> {
        self.controller
            .workspace
            .projects
            .iter()
            .find(|p| p.is_user_project() && Some(p.id) == self.selected_project)
            .or_else(|| {
                self.controller
                    .workspace
                    .projects
                    .iter()
                    .find(|p| p.is_user_project())
            })
            .map(|p| p.id)
    }

    fn manager(&mut self) {
        if let Some(id) = self
            .controller
            .workspace
            .sessions
            .iter()
            .find(|s| s.role == SessionRole::Coordinator && !s.is_archived())
            .map(|s| s.id)
        {
            self.open_session(id);
        } else {
            match self.controller.ensure_manager_project() {
                Ok(project) => self.open_new_session(project, SessionRole::Coordinator),
                Err(error) => self.controller.notice = Some(format!("{error:#}")),
            }
        }
    }

    fn new_agent(&mut self) {
        if let Some(project) = self.normal_project() {
            self.open_new_session(project, SessionRole::Worker);
        } else {
            self.add_project_dialog();
        }
    }

    fn open_new_session(&mut self, project: ProjectId, role: SessionRole) {
        self.close_dialogs();
        let rpc = self.controller.rpc();
        // The preset Settings names. With no preference there, the one last
        // started in this window, as for the agent.
        let preset = match self.controller.default_preset() {
            Some(preset) => Some(preset.name.as_str()),
            None if self.controller.default_provider().is_none() => self.last_preset.as_deref(),
            None => None,
        };
        self.new_session = Some(
            NewSessionDialog::new(
                project,
                role,
                self.controller.default_provider(),
                self.last_provider,
                self.controller.default_worktree(),
            )
            .with_models(model_loader(rpc))
            .with_presets(self.controller.agent_presets(), preset),
        );
    }

    /// Adds the todos in a `forkyard://` link to the projects it names, and asks
    /// where to put the others.
    fn open_link(&mut self, link: &str) -> Result<()> {
        let workspace = &self.controller.workspace;
        ensure!(
            workspace.projects.iter().any(|p| p.is_user_project()),
            "Add a project to Forkyard first, then send the todo again"
        );
        let mut placed = vec![];
        let mut unplaced = vec![];
        for todo in links::parse(link)? {
            match todo.project(workspace) {
                Some(project) => placed.push((project, todo)),
                None => unplaced.push(todo),
            }
        }
        if !unplaced.is_empty() {
            let prompt = self.todo_project.get_or_insert_default();
            prompt.todos.extend(unplaced);
        }
        self.add_linked_todos(placed)
    }

    /// Adds todos from a link, and says where they went.
    fn add_linked_todos(&mut self, todos: Vec<(ProjectId, LinkedTodo)>) -> Result<()> {
        let mut added = Vec::<(ProjectId, usize)>::new();
        for (project, todo) in todos {
            self.controller.add_todo(
                TodoOwner::Project(project),
                TodoKind::Todo,
                &todo.title,
                &todo.details,
                vec![],
            )?;
            match added.iter_mut().find(|(id, _)| *id == project) {
                Some((_, count)) => *count += 1,
                None => added.push((project, 1)),
            }
        }
        let added = added
            .iter()
            .filter_map(|(id, count)| {
                let projects = &self.controller.workspace.projects;
                let name = &projects.iter().find(|p| p.id == *id)?.name;
                let todos = if *count == 1 { "todo" } else { "todos" };
                Some(format!("{count} {todos} to {name}"))
            })
            .collect::<Vec<_>>();
        if !added.is_empty() {
            self.controller.notice = Some(format!("Added {}", added.join(", ")));
        }
        Ok(())
    }

    fn new_terminal(&mut self) {
        let Some(project) = self.selected_project else {
            return;
        };
        let Some(session) = self.layouts.active_session(project) else {
            return;
        };
        match self.controller.new_terminal(session) {
            Ok(terminal) => {
                self.layouts.view = WorkspaceView::Project;
                self.layouts.focus_terminal(project, session, terminal);
            }
            Err(error) => self.controller.notice = Some(format!("{error:#}")),
        }
    }

    fn update_view_settings(&mut self, update: impl FnOnce(&mut ViewSettings)) -> bool {
        let mut next = self.view_settings.clone();
        update(&mut next);
        match next.save(&self.controller.data_root) {
            Ok(()) => {
                self.view_settings = next;
                true
            }
            Err(error) => {
                self.controller.notice = Some(format!("{error:#}"));
                false
            }
        }
    }

    /// Open a folder in an app, which the toolbar's Open button then opens in
    /// until another is chosen.
    fn open_folder(&mut self, editor: open_in::Editor, folder: &std::path::Path) {
        if let Err(error) = editor.open(folder) {
            self.controller.notice = Some(format!("{error:#}"));
            return;
        }
        if self.view_settings.open_with() != editor {
            self.update_view_settings(|view| view.set_open_with(editor));
        }
    }

    /// Start one of the project's commands in the session on screen, and show its tab.
    fn run_command(&mut self, command: uuid::Uuid) {
        let Some(project) = self.selected_project else {
            return;
        };
        let Some(session) = self.layouts.active_session(project) else {
            return;
        };
        match self.controller.run_command(session, command) {
            Ok(terminal) => {
                self.layouts.view = WorkspaceView::Project;
                self.layouts.focus_terminal(project, session, terminal);
            }
            Err(error) => self.controller.notice = Some(format!("{error:#}")),
        }
    }

    fn close_dialogs(&mut self) {
        self.import = None;
        self.session_dialog = None;
        self.project_add.open = false;
        self.show_folders = false;
        self.new_session = None;
        self.settings_dialog = None;
        self.merge_queue = None;
        self.project_branches = None;
        self.project_deletion = None;
        self.project_rename = None;
        self.project_icon = None;
        self.dialog_error = None;
        self.focus_dialog = false;
    }

    /// Opens the import dialog, for one conversation when `forkyard open` asked
    /// for it.
    fn import_session(
        &mut self,
        ctx: &egui::Context,
        request: Option<crate::cli::open::OpenRequest>,
    ) {
        let rpc = self.controller.rpc();
        let dialog = match request {
            Some(request) => {
                ImportDialog::from(rpc, request.provider, request.home, request.id, ctx)
            }
            None => ImportDialog::new(rpc, ctx),
        };
        self.close_dialogs();
        self.quick_switcher.open = false;
        self.import = Some(dialog);
    }

    fn import_conversation(&mut self, conversation: &forkyard_agents::SavedConversation) {
        let Some(dialog) = &mut self.import else {
            return;
        };
        let Some(home) = dialog.home(conversation) else {
            return;
        };
        match self.controller.import_conversation(conversation, &home) {
            Ok(id) => {
                self.close_dialogs();
                self.open_session(id);
            }
            Err(error) => dialog.error = Some(format!("{error:#}")),
        }
    }

    fn session_action(&mut self, action: SessionAction) {
        if let SessionAction::Enqueue(id) = action {
            match self.controller.enqueue_merge(id) {
                Ok(()) => {
                    if let Ok(session) = self.controller.workspace.session(id) {
                        self.show_merge_queue(session.project_id);
                    }
                }
                Err(error) => self.controller.notice = Some(format!("{error:#}")),
            }
            return;
        }
        if let SessionAction::SetPaused(id, paused) = action {
            if let Err(error) = self.controller.set_session_paused(id, paused) {
                self.controller.notice = Some(format!("{error:#}"));
            }
            return;
        }
        if let SessionAction::Archive(id) = action {
            self.close_dialogs();
            self.quick_switcher.open = false;
            match self.controller.archive_session(id) {
                Ok(()) => {
                    self.archive_closures.insert(id);
                }
                Err(error) => self.controller.notice = Some(format!("{error:#}")),
            }
            return;
        }
        if let SessionAction::CancelArchive(id) = action {
            self.archive_closures.remove(&id);
            if let Err(error) = self.controller.cancel_archive(id) {
                self.controller.notice = Some(format!("{error:#}"));
            }
            return;
        }
        let id = match action {
            SessionAction::Rename(id)
            | SessionAction::Archive(id)
            | SessionAction::CancelArchive(id)
            | SessionAction::Restore(id)
            | SessionAction::Delete(id)
            | SessionAction::InspectArchive(id)
            | SessionAction::SetPaused(id, _)
            | SessionAction::Enqueue(id) => id,
        };
        let Ok(session) = self.controller.workspace.session(id).cloned() else {
            return;
        };
        if matches!(action, SessionAction::Restore(_)) {
            self.session_command(SessionCommand::Restore(id));
        } else {
            self.close_dialogs();
            self.quick_switcher.open = false;
            self.session_dialog = Some(SessionDialog::new(action, &session, self.controller.rpc()));
        }
    }

    fn session_command(&mut self, command: SessionCommand) {
        let (result, close_session, restore) = match command {
            SessionCommand::Rename(id, name) => {
                (self.controller.rename_session(id, &name), None, None)
            }
            SessionCommand::Archive(id) => (self.controller.archive_session(id), Some(id), None),
            SessionCommand::Restore(id) => (self.controller.restore_session(id), None, Some(id)),
            SessionCommand::Delete(id, worktrees) => (
                self.controller.delete_session_and_worktrees(id, worktrees),
                Some(id),
                None,
            ),
        };
        match result {
            Ok(()) => {
                self.close_dialogs();
                if let Some(id) = close_session {
                    self.layouts.close_session(id);
                }
                if let Some(id) = restore {
                    self.open_session(id);
                }
                if let Err(error) = self.save_layout() {
                    self.controller.notice = Some(format!("Save layout: {error:#}"));
                }
            }
            Err(error) => {
                if let Some(dialog) = &mut self.session_dialog {
                    dialog.error = Some(format!("{error:#}"));
                } else {
                    self.controller.notice = Some(format!("{error:#}"));
                }
            }
        }
    }

    fn add_project_dialog(&mut self) {
        self.close_dialogs();
        self.project_add.open(&self.controller.workspace);
    }

    /// Shows the project the dialog added, or why it could not.
    fn project_added(&mut self, result: Result<ProjectId>) {
        match result {
            Ok(id) => {
                self.selected_project = Some(id);
                self.layouts.view = WorkspaceView::Project;
                self.project_add = Default::default();
            }
            Err(error) => self.project_add.error = Some(format!("{error:#}")),
        }
    }

    fn folders_dialog(&mut self) {
        self.close_dialogs();
        self.show_folders = true;
        self.focus_dialog = true;
    }

    fn update_action(&mut self, action: update::release::Action) {
        use update::release::Action;
        if matches!(action, Action::Install | Action::RefreshBackend) {
            let workspace = &self.controller.workspace;
            let busy = workspace
                .integrations
                .iter()
                .any(|job| job.status.is_active())
                || workspace.sessions.iter().any(|session| {
                    matches!(
                        session.status,
                        SessionStatus::Provisioning | SessionStatus::Integrating
                    )
                });
            if busy || !self.controller.connected() || self.session_host.restart.is_some() {
                self.notice = Some(Notice::new(if busy {
                    "Wait for session setup and merges to finish before updating.".into()
                } else {
                    "Wait for Forkyard’s services to reconnect before updating.".into()
                }));
                return;
            }
            if let Err(error) = self.save_layout() {
                self.notice = Some(Notice::new(format!(
                    "Save layout before updating: {error:#}"
                )));
                return;
            }
        }
        if let Err(error) = self.app_update.releases.act(action) {
            self.notice = Some(Notice::new(format!("{error:#}")));
        }
    }

    /// An externally installed build takes precedence over an online update.
    fn update_banner(&mut self, ui: &mut egui::Ui) {
        let installing = self.app_update.releases.installing();
        let installed = self.app_update.pending().filter(|_| !installing);
        let release = self.app_update.releases.view();
        let (title, detail, button) = if let Some(build) = installed {
            (
                "Forkyard was updated".to_owned(),
                format!(
                    "Restart to use build {}. Agents and terminals keep running.",
                    build.short()
                ),
                Some("Restart"),
            )
        } else if release.notify && (installing || self.app_update.available.is_none()) {
            (
                release.title,
                release.detail,
                release.button.map(|(label, _)| label),
            )
        } else {
            return;
        };
        let mut clicked = false;
        let mut later = false;
        egui::Panel::top("app_update")
            .frame(
                egui::Frame::new()
                    .fill(theme::select())
                    .inner_margin(egui::Margin::symmetric(16, 6)),
            )
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    if installing {
                        theme::working_indicator(ui);
                    } else {
                        theme::dot(
                            ui,
                            if installed.is_none() && release.warning {
                                theme::wait()
                            } else {
                                theme::accent()
                            },
                        );
                    }
                    ui.label(RichText::new(title).strong());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if let Some(label) = button {
                            later = ui.button("Later").clicked();
                            clicked = ui
                                .add(theme::primary(label).min_size(egui::vec2(0.0, 26.0)))
                                .clicked();
                        }
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            ui.add(
                                egui::Label::new(RichText::new(&detail).color(theme::subtle()))
                                    .truncate(),
                            )
                            .on_hover_text(detail);
                        });
                    });
                });
            });
        if later {
            if installed.is_some() {
                self.app_update.dismiss();
            } else {
                self.app_update.releases.dismiss();
            }
        } else if clicked && installed.is_some() {
            match update::relaunch_installed() {
                Ok(()) => ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close),
                Err(error) => self.notice = Some(Notice::new(format!("{error:#}"))),
            }
        } else if clicked && let Some((_, action)) = release.button {
            self.update_action(action);
        }
    }

    /// Keeps a requested session-host restart visible after Settings closes.
    fn session_host_banner(&mut self, ui: &mut egui::Ui) {
        let host = &self.session_host;
        if !host.waiting() && !host.running() {
            return;
        }
        let detail = if host.running() {
            "Restarting the backend and session host…".to_owned()
        } else if host.blockers.is_empty() {
            "Everything is idle. Restarting in a few seconds.".to_owned()
        } else {
            format!(
                "Restarts when idle. Waiting for {}.",
                host.blockers.join("; ")
            )
        };
        let waiting = host.waiting();
        let mut cancel = false;
        egui::Panel::top("session_host_restart")
            .frame(
                egui::Frame::new()
                    .fill(theme::select())
                    .inner_margin(egui::Margin::symmetric(16, 6)),
            )
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    theme::working_indicator(ui);
                    ui.label(RichText::new("Session host restart").strong());
                    if waiting {
                        cancel = ui.small_button("Cancel").clicked();
                    }
                    ui.add(
                        egui::Label::new(RichText::new(detail).color(theme::subtle())).truncate(),
                    );
                });
            });
        if cancel {
            self.session_host.cancel();
        }
    }

    fn new_settings_dialog(&mut self) -> SettingsDialog {
        self.session_host.refresh();
        SettingsDialog::new(
            self.controller.default_provider(),
            self.controller.default_worktree(),
            self.view_settings.clone(),
        )
        .with_presets(
            self.controller.agent_presets(),
            self.controller.default_preset(),
        )
    }

    fn open_settings(&mut self) {
        self.close_dialogs();
        self.quick_switcher.open = false;
        self.settings_dialog = Some(self.new_settings_dialog());
    }

    /// Views `forkyard screenshot --view` can open: `dashboard`, `settings[:PAGE]`
    /// and `merge-queue:PROJECT` (project name, case-insensitive).
    fn open_capture_view(&mut self, view: &str) -> Result<()> {
        let (kind, argument) = view.split_once(':').unwrap_or((view, ""));
        match kind {
            "dashboard" => self.close_dialogs(),
            "settings" => {
                self.open_settings();
                if !argument.is_empty()
                    && let Some(dialog) = &mut self.settings_dialog
                {
                    dialog.page = SettingsPage::parse(argument).with_context(|| {
                        format!("Unknown settings page {argument:?}; use general, view, agents, instructions, worktrees, iphone, host or about")
                    })?;
                }
            }
            "merge-queue" => {
                let project = self
                    .controller
                    .workspace
                    .projects
                    .iter()
                    .find(|p| p.name.eq_ignore_ascii_case(argument.trim()))
                    .map(|p| p.id)
                    .with_context(|| format!("No project named {argument:?}"))?;
                self.show_merge_queue(project);
            }
            _ => anyhow::bail!(
                "Unknown view {view:?}; use dashboard, settings[:PAGE] or merge-queue:PROJECT"
            ),
        }
        if let Some(gallery) = &mut self.sidebar_preview {
            gallery.compare = false;
        }
        Ok(())
    }

    fn show_merge_queue(&mut self, project: ProjectId) {
        self.close_dialogs();
        self.merge_queue = self
            .controller
            .workspace
            .projects
            .iter()
            .find(|p| p.id == project)
            .map(crate::project::merge_queue::MergeQueueDialog::new)
            .map(|dialog| dialog.with_models(model_loader(self.controller.rpc())));
    }

    fn worktree_defaults(&mut self, id: ProjectId) {
        self.close_dialogs();
        self.project_branches = self
            .controller
            .workspace
            .projects
            .iter()
            .find(|p| p.id == id)
            .map(ProjectBranchDialog::new);
    }

    /// Deletes the project and drops what this window remembered about it.
    fn delete_project(&mut self, id: ProjectId, worktrees: Vec<PathBuf>) {
        let sessions: Vec<_> = self
            .controller
            .workspace
            .sessions
            .iter()
            .filter(|session| session.project_id == id)
            .map(|session| session.id)
            .collect();
        if let Err(error) = self.controller.delete_project(id, worktrees) {
            if let Some(dialog) = &mut self.project_deletion {
                dialog.error = Some(format!("{error:#}"));
            }
            return;
        }
        self.close_dialogs();
        for session in sessions {
            self.layouts.close_session(session);
        }
        self.layouts.focused_sessions.remove(&id);
        if self.selected_project == Some(id) {
            self.selected_project = self.normal_project();
            if self.layouts.view == WorkspaceView::Project {
                self.layouts.view = WorkspaceView::Dashboard;
            }
        }
        if let Err(error) = self.save_layout() {
            self.controller.notice = Some(format!("Save layout: {error:#}"));
        }
    }

    fn navigate(&mut self, direction: history::Direction) {
        use history::Location;
        match self.history.step(direction) {
            Some(Location::Dashboard) => self.layouts.view = WorkspaceView::Dashboard,
            Some(Location::Git) => self.layouts.view = WorkspaceView::Git,
            Some(Location::Extension(id, project)) => {
                self.layouts.view = WorkspaceView::Extension(id);
                if id == extensions::Builtin::ProjectOverview {
                    self.selected_project = project;
                }
            }
            Some(Location::Project(id, tab)) => {
                self.open_project(id);
                self.project_page.tab = tab;
            }
            Some(Location::WorkflowRun(id)) => self.open_workflow_run(id),
            Some(Location::Session(id)) => self.open_session(id),
            None => {}
        }
    }

    fn open_workflow_run(&mut self, id: uuid::Uuid) {
        if let Some(w) = self
            .controller
            .workspace
            .workflows
            .iter()
            .find(|w| w.runs.iter().any(|r| r.id == id))
        {
            self.selected_project = Some(w.project);
            self.layouts.view = WorkspaceView::WorkflowRun(id);
        }
    }

    fn handle_action(&mut self, action: Action, ctx: &egui::Context) {
        match action {
            Action::Dashboard => self.layouts.view = WorkspaceView::Dashboard,
            Action::Git => self.layouts.view = WorkspaceView::Git,
            Action::WorkflowRun(id) => self.open_workflow_run(id),
            Action::Extension(id) => self.layouts.view = WorkspaceView::Extension(id),
            Action::MergeQueue(project) => self.show_merge_queue(project),
            Action::Project(id) => self.open_project(id),
            Action::Session(id) => self.open_session(id),
            Action::AgentTerminal(id) => {
                self.open_session(id);
                if let Ok(session) = self.controller.workspace.session(id)
                    && !session.is_archived()
                {
                    self.layouts.focus_agent_terminal(session.project_id, id);
                }
            }
            Action::NewProject => self.add_project_dialog(),
            Action::NewAgent => self.new_agent(),
            Action::NewTerminal => self.new_terminal(),
            Action::Manager => self.manager(),
            Action::ImportSession => self.import_session(ctx, None),
            Action::Settings => self.open_settings(),
        }
    }

    fn dialog_open(&self) -> bool {
        self.project_add.open
            || self.session_dialog.is_some()
            || self.import.is_some()
            || self.show_folders
            || self.new_session.is_some()
            || self.settings_dialog.is_some()
            || self.merge_queue.is_some()
            || self.project_branches.is_some()
            || self.project_deletion.is_some()
            || self.project_rename.is_some()
            || self.project_icon.is_some()
    }

    fn shortcuts(&mut self, ctx: &egui::Context) {
        if self.dialog_open() || self.todo_project.is_some() || self.folder_picker.is_open() {
            return;
        }
        let search = egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::K);
        if ctx.input_mut(|i| i.consume_shortcut(&search)) {
            self.quick_switcher.toggle();
        }
        if self.quick_switcher.open {
            return;
        }
        for (modifiers, key, action) in [
            (
                egui::Modifiers {
                    shift: true,
                    ..egui::Modifiers::COMMAND
                },
                egui::Key::D,
                Action::Dashboard,
            ),
            (
                egui::Modifiers {
                    shift: true,
                    ..egui::Modifiers::COMMAND
                },
                egui::Key::N,
                Action::NewProject,
            ),
            (egui::Modifiers::COMMAND, egui::Key::N, Action::NewAgent),
            (egui::Modifiers::COMMAND, egui::Key::T, Action::NewTerminal),
            (egui::Modifiers::COMMAND, egui::Key::Comma, Action::Settings),
        ] {
            if ctx.input_mut(|i| i.consume_shortcut(&egui::KeyboardShortcut::new(modifiers, key))) {
                self.handle_action(action, ctx);
                break;
            }
        }
    }

    fn toolbar(&mut self, ui: &mut egui::Ui) {
        let project = self
            .controller
            .workspace
            .projects
            .iter()
            .find(|p| Some(p.id) == self.selected_project)
            .cloned();
        ui.spacing_mut().button_padding = egui::vec2(8.0, 3.0);
        ui.spacing_mut().interact_size.y = 30.0;
        ui.spacing_mut().item_spacing.x = 2.0;
        let open = open_in::OpenButton::new(ui, self.view_settings.open_with());
        // Leave room for Terminal, the overflow menu and the breadcrumb icon,
        // even at the minimum window width with the sidebar fully expanded.
        let available = ui.available_width() - 150.0 - open.width();
        let run_limit = available - 40.0 - ui.spacing().item_spacing.x;
        // A session's project commands are run from here. The project's own
        // page lists them instead, under Commands.
        let run = project
            .as_ref()
            .filter(|project| {
                project.is_user_project() && self.layouts.active_session(project.id).is_some()
            })
            .map(|project| crate::project::commands::RunButton::new(ui, project, run_limit));
        ui.horizontal_centered(|ui| {
            let run_width = run
                .as_ref()
                .map_or(0.0, |run| run.width() + ui.spacing().item_spacing.x);
            let title_width = (available - run_width).max(40.0);
            let name = project
                .as_ref()
                .map(|p| p.name.as_str())
                .unwrap_or("Workspace");
            let session = project
                .as_ref()
                .and_then(|project| self.layouts.active_session(project.id))
                .and_then(|id| self.controller.workspace.session(id).ok());
            let title = session
                .map(|session| format!("{name} / {}", session.title))
                .unwrap_or_else(|| name.to_owned());
            let manager = project.as_ref().is_some_and(|project| project.manager);
            let label = breadcrumb(
                ui,
                title_width,
                manager,
                name,
                session.map(|session| session.title.as_str()),
            );
            if let Some(project) = project {
                label.on_hover_text(format!("{title}\n{}", project.repository.display()));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if let Some(session) = self.layouts.active_session(project.id) {
                        self.session_menu(ui, project.id, session);
                    } else if project.is_user_project() {
                        panes::more_menu(ui, "Project actions", |ui| {
                            ui.set_max_width(340.0);
                            ui.label(project.repository.display().to_string());
                            if ui.button("Copy folder path").clicked() {
                                ui.ctx().copy_text(project.repository.display().to_string());
                                ui.close();
                            }
                            if ui.button("Manage folders…").clicked() {
                                self.folders_dialog();
                                ui.close();
                            }
                            if let Some(event) =
                                sidebar::project_menu(ui, &project, &self.controller.workspace)
                            {
                                self.sidebar_action(event, ui.ctx());
                            }
                        });
                    }
                    let session = self
                        .layouts
                        .active_session(project.id)
                        .and_then(|id| self.controller.workspace.session(id).ok());
                    let can_open = session.is_some_and(|s| {
                        !s.is_archived() && s.status != forkyard_core::SessionStatus::Provisioning
                    });
                    if ui
                        .add_enabled_ui(can_open, |ui| {
                            let label = theme::one_line(
                                ui,
                                "Terminal",
                                egui::TextStyle::Button.resolve(ui.style()),
                                theme::title(),
                                f32::INFINITY,
                            );
                            let tool = theme::split_button(ui, "new_terminal", &label, false);
                            crate::shared::art::Icon::TERMINAL.paint(
                                ui,
                                tool.icon,
                                theme::SPLIT_ICON,
                                if ui.is_enabled() {
                                    theme::body()
                                } else {
                                    theme::faint()
                                },
                            );
                            tool.main.widget_info(|| {
                                egui::WidgetInfo::labeled(
                                    egui::Role::Button,
                                    ui.is_enabled(),
                                    "New terminal",
                                )
                            });
                            tool.main
                        })
                        .inner
                        .on_hover_text(if can_open {
                            "Open a terminal tab in this session’s working folder"
                        } else {
                            "Select a ready session to open a terminal tab"
                        })
                        .clicked()
                    {
                        self.new_terminal();
                    }
                    let folder =
                        open_in::folder(&self.controller.workspace, &self.layouts, &project);
                    if let Some(editor) = open.show(ui, &folder) {
                        self.open_folder(editor, &folder);
                    }
                    if let Some(run) = run
                        && let Some(session) = self.layouts.active_session(project.id)
                    {
                        use crate::project::commands::RunAction;
                        let running = crate::project::commands::running(
                            &self.controller,
                            project.id,
                            Some(session),
                        );
                        match run.show(ui, &project, &running, can_open) {
                            Some(RunAction::Run(command)) => self.run_command(command),
                            Some(RunAction::Show(terminal)) => {
                                self.layouts.view = WorkspaceView::Project;
                                self.layouts.focus_terminal(project.id, session, terminal);
                            }
                            Some(RunAction::Stop(terminal)) => {
                                if let Err(error) =
                                    self.controller.close_terminal(session, terminal)
                                {
                                    self.controller.notice = Some(format!("{error:#}"));
                                }
                            }
                            Some(RunAction::Edit) => {
                                self.open_project(project.id);
                                self.project_page.open_commands();
                            }
                            None => {}
                        }
                    }
                });
            }
        });
    }

    /// The open session's menu. While it has one pane, that pane's actions are
    /// here too.
    fn session_menu(&mut self, ui: &mut egui::Ui, project: ProjectId, session: SessionId) {
        let mut actions = vec![];
        let mut session_action = None;
        panes::more_menu(ui, "Session actions", |ui| {
            ui.set_width(220.0);
            session_action = panes::session_menu(ui, session, &self.controller);
            if let Some(tree) = self.layouts.sessions.get_mut(&session)
                && let Some(id) = panes::only_pane(tree)
                && let Some(egui_tiles::Tile::Pane(pane)) = tree.tiles.get_mut(id)
            {
                PaneBehavior {
                    has_splits: false,
                    controller: &mut self.controller,
                    registry: &mut self.registry,
                    actions: &mut actions,
                }
                .pane_menu(ui, id, pane);
            }
        });
        for action in actions {
            self.layouts.apply(project, action);
        }
        if let Some(action) = session_action {
            self.session_action(action);
        }
    }

    /// Shown when there is no project to show, and for the manager's and the
    /// cleanup sessions' folders. A project of the user's has its own page.
    fn welcome(&mut self, ui: &mut egui::Ui) {
        let project = self.selected_project;
        let manager = self
            .controller
            .workspace
            .projects
            .iter()
            .any(|p| Some(p.id) == project && p.manager);
        let miscellaneous = self
            .controller
            .workspace
            .projects
            .iter()
            .any(|p| Some(p.id) == project && p.miscellaneous);
        let recent_sessions = self
            .controller
            .workspace
            .sessions
            .iter()
            .rev()
            .filter(|session| Some(session.project_id) == project && !session.is_archived())
            .take(5)
            .cloned()
            .collect::<Vec<_>>();
        let has_sessions = !recent_sessions.is_empty();
        egui::ScrollArea::vertical()
            .id_salt("welcome")
            .show(ui, |ui| {
                let width = ui.available_width();
                let content_width = width.min(570.0);
                let top = (ui.available_height() * 0.17).clamp(36.0, 120.0);
                ui.add_space(top);
                ui.horizontal(|ui| {
                    ui.add_space(((width - content_width) * 0.5).max(0.0));
                    ui.vertical(|ui| {
                        ui.set_width(content_width);
                        theme::brand_mark(ui, 52.0);
                        ui.add_space(22.0);
                        ui.label(
                            RichText::new(if manager {
                                "Manager"
                            } else if miscellaneous {
                                "Miscellaneous"
                            } else {
                                "A home for your agents."
                            })
                            .size(32.0)
                            .strong(),
                        );
                        ui.add_space(3.0);
                        ui.label(RichText::new(if manager {
                        "Coordinate work across your projects from one conversation."
                    } else if miscellaneous {
                        "Cleanup sessions live here. Start one from Settings > Worktrees."
                    } else {
                        "Your projects, conversations, and terminals. One focused workspace."
                    }).size(15.0).color(theme::subtle()));
                        ui.add_space(23.0);
                        ui.horizontal(|ui| {
                            if manager {
                                if ui.add(theme::primary("Open manager")).clicked() {
                                    self.manager();
                                }
                            } else if miscellaneous {
                                if ui.button("Settings").clicked() {
                                    self.close_dialogs();
                                    let mut dialog = self.new_settings_dialog();
                                    dialog.page = SettingsPage::Worktrees;
                                    self.settings_dialog = Some(dialog);
                                }
                            } else if ui.add(theme::primary("+ Add a project")).clicked() {
                                self.add_project_dialog();
                            }
                        });
                        ui.add_space(34.0);
                        ui.separator();
                        ui.add_space(16.0);
                        if has_sessions {
                            ui.label(
                                RichText::new("Continue a session")
                                    .small()
                                    .color(theme::subtle()),
                            );
                            ui.add_space(4.0);
                            for session in &recent_sessions {
                                let response = ui.add_sized(
                                    [ui.available_width(), 40.0],
                                    egui::Button::new(&session.title)
                                        .right_text(
                                            RichText::new(session.status.label())
                                                .small()
                                                .color(theme::subtle()),
                                        )
                                        .frame_when_inactive(false)
                                        .truncate(),
                                );
                                if response.clicked() {
                                    self.open_session(session.id);
                                }
                            }
                        } else {
                            let agents = format!("Work with {}.", agent_names());
                            for (icon, title, description) in [
                                (
                                    theme::FeatureIcon::Agents,
                                    "Your tools, together",
                                    agents.as_str(),
                                ),
                                (
                                    theme::FeatureIcon::Worktree,
                                    "Room to work in parallel",
                                    "Give each agent its own Git worktree.",
                                ),
                                (
                                    theme::FeatureIcon::Terminal,
                                    "Every view of the work",
                                    "Keep conversations, terminals, and diffs side by side.",
                                ),
                            ] {
                                ui.horizontal(|ui| {
                                    theme::feature_icon(ui, icon);
                                    ui.vertical(|ui| {
                                        ui.label(RichText::new(title).size(13.0).strong());
                                        ui.label(
                                            RichText::new(description)
                                                .size(12.0)
                                                .color(theme::subtle()),
                                        );
                                    });
                                });
                                ui.add_space(7.0);
                            }
                        }
                    });
                });
            });
    }

    fn dialogs(&mut self, ctx: &egui::Context) {
        if self.project_add.open {
            match self.project_add.show(
                ctx,
                self.folder_picker.is_open(),
                &self.controller.workspace,
            ) {
                Some(AddAction::Choose(target, initial)) => {
                    self.folder_picker.open(target, initial, ctx);
                }
                Some(AddAction::Add {
                    path,
                    name,
                    base_branch,
                }) => {
                    let result = folder_picker::folder_path(&path)
                        .and_then(|path| self.controller.add_project(&path, &name, base_branch));
                    self.project_added(result);
                }
                Some(AddAction::Create { path, name }) => {
                    let result = self.controller.create_project(&path, &name);
                    self.project_added(result);
                }
                Some(AddAction::Close) => self.close_dialogs(),
                None => {}
            }
        }
        if self.show_folders {
            let response = theme::modal(ctx, "project_folders_dialog").show(ctx, |ui| {
                ui.set_width(480.0);
                dialog_heading(
                    ui,
                    "Project folders",
                    "Folder changes apply to new sessions.",
                );
                if let Some(project) = self
                    .controller
                    .workspace
                    .projects
                    .iter()
                    .find(|p| Some(p.id) == self.selected_project)
                    .cloned()
                {
                    egui::ScrollArea::vertical()
                        .id_salt("project_folder_list")
                        .max_height(230.0)
                        .show(ui, |ui| {
                            for folder in project.folders() {
                                egui::Frame::new()
                                    .fill(theme::inset())
                                    .corner_radius(7)
                                    .inner_margin(12.0)
                                    .show(ui, |ui| {
                                        ui.set_min_width(ui.available_width());
                                        ui.add(
                                            egui::Label::new(folder.path.display().to_string())
                                                .wrap(),
                                        );
                                        ui.label(
                                            RichText::new(
                                                folder
                                                    .target_branch
                                                    .map(|b| format!("Branch: {b}"))
                                                    .unwrap_or_else(|| "Shared folder".into()),
                                            )
                                            .small()
                                            .color(theme::subtle()),
                                        );
                                    });
                            }
                        });
                    ui.add_space(14.0);
                    ui.label("Add another folder");
                    ui.horizontal(|ui| {
                        let width = (ui.available_width() - 130.0).max(150.0);
                        let edit = ui.add(
                            egui::TextEdit::singleline(&mut self.folder_path)
                                .hint_text("/path/to/folder or ~/folder")
                                .desired_width(width),
                        );
                        if self.focus_dialog {
                            edit.request_focus();
                            self.focus_dialog = false;
                        }
                        if edit.changed() {
                            self.dialog_error = None;
                        }
                        if ui
                            .add_enabled(
                                !self.folder_picker.is_open(),
                                egui::Button::new("Choose folder…"),
                            )
                            .clicked()
                        {
                            self.folder_picker.open(
                                folder_picker::Target::Folder(project.id),
                                folder_picker::folder_path(&self.folder_path)
                                    .ok()
                                    .or(Some(project.repository)),
                                ctx,
                            );
                        }
                    });
                    form_error(ui, &self.dialog_error);
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(
                                !self.folder_path.trim().is_empty(),
                                theme::primary("Add folder"),
                            )
                            .clicked()
                        {
                            let result = folder_picker::folder_path(&self.folder_path)
                                .and_then(|path| self.controller.add_folder(project.id, &path));
                            match result {
                                Ok(()) => {
                                    self.folder_path.clear();
                                    self.dialog_error = None;
                                }
                                Err(error) => self.dialog_error = Some(format!("{error:#}")),
                            }
                        }
                        if ui.button("Done").clicked() {
                            ui.close();
                        }
                    });
                }
            });
            if response.should_close() {
                self.close_dialogs();
            }
        }
        if let Some(dialog) = &mut self.new_session {
            // A preset saved or removed in another window shows here too.
            dialog.set_presets(self.controller.agent_presets());
            match dialog.show(ctx, &self.controller.workspace) {
                Some(FormAction::Start) => {
                    let result = dialog
                        .project
                        .context("Select a project")
                        .and_then(|project| {
                            self.controller.create_session(SessionRequest {
                                model_options: dialog.model_options(),
                                project_id: project,
                                title: dialog.title.trim().into(),
                                prompt: dialog.prompt.trim().into(),
                                provider: dialog.provider,
                                kind: SessionKind::Agent,
                                role: dialog.role,
                                isolated: dialog.role == SessionRole::Worker && dialog.isolated,
                                base_branch: dialog.base_branch(),
                                parent: None,
                                todo: dialog
                                    .todo_to_give(&self.controller.workspace)
                                    .map(|todo| todo.id),
                            })
                        });
                    match result {
                        Ok(_) => {
                            self.last_provider = dialog.provider;
                            self.last_preset = dialog.preset().map(|preset| preset.name.clone());
                            self.close_dialogs();
                        }
                        Err(error) => dialog.error = Some(format!("{error:#}")),
                    }
                }
                Some(FormAction::SavePresets(presets)) => {
                    let saved = self.controller.set_agent_presets(presets);
                    // What was saved, or what still is when it was not.
                    dialog.set_presets(self.controller.agent_presets());
                    if let Err(error) = saved {
                        dialog.error = Some(format!("{error:#}"));
                    }
                }
                Some(FormAction::Cancel) => self.close_dialogs(),
                None => {}
            }
        }
        if let Some(dialog) = &mut self.project_branches {
            match dialog.show(ctx) {
                Some(ProjectBranchAction::Save) => {
                    match self.controller.set_project_branches(
                        dialog.project,
                        &dialog.default,
                        &dialog.favorites,
                    ) {
                        Ok(()) => self.close_dialogs(),
                        Err(error) => dialog.error = Some(format!("{error:#}")),
                    }
                }
                Some(ProjectBranchAction::Cancel) => self.close_dialogs(),
                None => {}
            }
        }
        if let Some(dialog) = &mut self.project_deletion {
            let project = dialog.project;
            match dialog.show(ctx) {
                (Some(worktrees), _) => self.delete_project(project, worktrees),
                (None, true) => self.close_dialogs(),
                (None, false) => {}
            }
        }
        if let Some(dialog) = &mut self.project_rename {
            match dialog.show(ctx) {
                (_, true) => self.close_dialogs(),
                (Some(name), false) => {
                    match self.controller.rename_project(dialog.project, &name) {
                        Ok(()) => self.close_dialogs(),
                        Err(error) => dialog.error = Some(format!("{error:#}")),
                    }
                }
                (None, false) => {}
            }
        }
        if let Some(dialog) = &mut self.project_icon {
            match dialog.show(ctx) {
                (_, true) => self.close_dialogs(),
                (Some(icon), false) => {
                    match self.controller.set_project_icon(dialog.project, icon) {
                        Ok(()) => self.close_dialogs(),
                        Err(error) => dialog.error = Some(format!("{error:#}")),
                    }
                }
                (None, false) => {}
            }
        }
        if let Some(dialog) = &mut self.merge_queue
            && dialog.show(ctx, &mut self.controller)
        {
            self.merge_queue = None;
        }
        if let Some(dialog) = &mut self.settings_dialog {
            match dialog.show(
                ctx,
                &self.controller,
                self.last_provider,
                &self.session_host,
                &self.app_update.releases,
            ) {
                Some(SettingsAction::Update(action)) => self.update_action(action),
                Some(SettingsAction::OpenSession(id)) => {
                    self.controller.opened.push(id);
                    self.close_dialogs();
                }
                Some(SettingsAction::EnableCompanion) => {
                    if let Err(error) = self.controller.enable_companion_lan() {
                        dialog.error = Some(format!("{error:#}"));
                    } else {
                        dialog.error = None;
                    }
                }
                Some(SettingsAction::BeginPairing) => match self.controller.begin_pairing() {
                    Ok(()) => {
                        dialog.error = None;
                    }
                    Err(error) => dialog.error = Some(format!("{error:#}")),
                },
                Some(SettingsAction::CancelPairing) => {
                    dialog.error = self
                        .controller
                        .cancel_pairing()
                        .err()
                        .map(|error| format!("{error:#}"));
                }
                Some(SettingsAction::Save) => {
                    match dialog.save(&mut self.controller, &mut self.view_settings) {
                        Ok(()) => {
                            self.view_settings.publish(ctx);
                            self.close_dialogs();
                        }
                        Err(error) => dialog.error = Some(format!("{error:#}")),
                    }
                }
                Some(SettingsAction::RestartHost { when_idle }) => {
                    self.session_host.request(when_idle);
                }
                Some(SettingsAction::CancelHostRestart) => self.session_host.cancel(),
                Some(SettingsAction::Cancel) => self.close_dialogs(),
                None => {}
            }
        }
    }

    fn save_layout(&mut self) -> Result<()> {
        self.layouts.selected_project = self.selected_project;
        let current = serde_json::to_string(&self.layouts)?;
        if current != self.layout_snapshot {
            self.layouts.save(&self.layout_path)?;
            self.layout_snapshot = current;
        }
        self.last_layout_save = Instant::now();
        Ok(())
    }
}

/// Asks the backend for the models an agent's CLI offers.
fn model_loader(rpc: forkyard_protocol::client::Rpc) -> crate::session::model_picker::ModelLoader {
    std::sync::Arc::new(move |provider| {
        rpc.call(forkyard_protocol::backend::Command::AgentModels { provider })
            .map_err(|error| format!("{error:#}"))
    })
}

/// Every agent Forkyard can start, as a list to read: "Codex, Claude Code, or Pi".
fn agent_names() -> String {
    let names: Vec<_> = forkyard_agents::adapters()
        .iter()
        .map(|adapter| adapter.provider().label())
        .collect();
    match names.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{}, or {last}", rest.join(", ")),
        _ => names.concat(),
    }
}

impl eframe::App for ForkyardApp {
    fn raw_input_hook(&mut self, _: &egui::Context, raw_input: &mut egui::RawInput) {
        self.window_capture.inject(raw_input);
    }

    fn logic(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.controller.poll();
        let capture = self.window_capture.poll(ctx, &self.controller);
        for (id, view) in capture.open {
            if let Err(error) = self.open_capture_view(&view) {
                self.window_capture
                    .fail(&self.controller, id, format!("{error:#}"));
            }
        }
        if capture.close {
            self.close_dialogs();
        }
        if let Some(hidden) = &mut self.hidden {
            use crate::preview::hidden::Next;
            match hidden.tick(!self.controller.screenshots.is_empty()) {
                Next::Stay => {}
                Next::Quit => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
                Next::Reveal => {
                    self.reveal = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }
        self.project_icons.poll(ctx, &self.controller.workspace);
        self.disk_space.poll();
        self.app_update.poll();
        if let Some(target) = self.app_update.releases.poll(
            &self.controller.backend_version,
            self.app_update.available.is_some(),
        ) {
            match update::relaunch(&target) {
                Ok(()) => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
                Err(error) => {
                    self.notice = Some(Notice::new(format!(
                        "Update installed. Reopen Forkyard to finish. {error:#}"
                    )))
                }
            }
        }
        if self.app_update.releases.installing() && ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        }
        if let Some(outcome) = self.session_host.poll(&self.controller) {
            self.notice = Some(Notice::new(outcome.unwrap_or_else(|error| {
                format!("The session host was not restarted: {error}")
            })));
        }
        self.view_settings.publish(ctx);
        // Settings shows the shift being chosen before it is saved.
        theme::set_shift(
            ctx,
            self.settings_dialog
                .as_ref()
                .map_or(self.view_settings.shift, SettingsDialog::shift),
        );
        let archived = self
            .archive_closures
            .iter()
            .filter(|id| {
                self.controller
                    .workspace
                    .session(**id)
                    .is_ok_and(|session| session.is_archived())
            })
            .copied()
            .collect::<Vec<_>>();
        for id in archived {
            self.archive_closures.remove(&id);
            self.layouts.close_session(id);
            if let Err(error) = self.save_layout() {
                self.controller.notice = Some(format!("Save layout: {error:#}"));
            }
        }
        self.mark_visible_session_seen(ctx);
        self.dock_badge
            .update(activity::waiting_count(&self.controller));
        // A request to open a conversation waits for a window that can show it.
        if self.hidden.is_none() && !self.dialog_open() && self.todo_project.is_none() {
            match crate::cli::open::take_next(&self.controller.data_root) {
                Ok(Some(request)) => {
                    self.import_session(ctx, Some(request));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                }
                Ok(None) => {}
                Err(error) => self.controller.notice = Some(format!("Import a session: {error:#}")),
            }
        }
        if let Some(dialog) = &mut self.import
            && let Some(conversation) = dialog.poll()
        {
            self.import_conversation(&conversation);
        }
        if let Some((target, Some(path))) = self.folder_picker.poll() {
            match target {
                target @ (folder_picker::Target::Project | folder_picker::Target::Location)
                    if self.project_add.open =>
                {
                    self.project_add.chosen(target, path);
                }
                folder_picker::Target::Folder(id)
                    if self.show_folders && self.selected_project == Some(id) =>
                {
                    self.folder_path = path.display().to_string();
                    self.dialog_error = None;
                }
                _ => {}
            }
        }
        for link in forkyard_menubar::links::take() {
            if let Err(error) = self.open_link(&link) {
                self.controller.notice = Some(format!("Open a link: {error:#}"));
            }
        }
        if let Some(start) = crate::todo::StartSession::take(ctx) {
            self.open_new_session(start.project, SessionRole::Worker);
            if let Some(dialog) = &mut self.new_session {
                dialog.prompt = start.prompt;
                dialog.for_todo = start.todo;
            }
        }
        for id in std::mem::take(&mut self.controller.opened) {
            if self.controller.workspace.session(id).is_ok() {
                self.open_session(id);
            } else {
                // An asynchronous Settings action can finish before Watch has
                // delivered the new session. Open it after that snapshot arrives.
                self.controller.opened.push(id);
            }
        }
        // The lists fold their sections themselves; the layout remembers which.
        let folded = crate::todo::folded_sections(ctx);
        if folded != self.layouts.folded_todo_sections {
            self.layouts.folded_todo_sections = folded;
        }
        if self.last_layout_save.elapsed() > Duration::from_secs(1)
            && let Err(error) = self.save_layout()
        {
            self.controller.notice = Some(format!("Save layout: {error:#}"));
        }
        ctx.request_repaint_after(
            self.hidden
                .as_ref()
                .map_or(Duration::from_millis(200), |hidden| hidden.heartbeat()),
        );
    }

    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        let connected = self.controller.connected();
        self.update_banner(ui);
        if self.app_update.releases.installing() {
            ui.disable();
        }
        self.session_host_banner(ui);
        if let Some(warning) = &self.disk_space.warning {
            egui::Panel::top("disk_space_warning")
                .frame(
                    egui::Frame::new()
                        .fill(theme::surface())
                        .inner_margin(egui::Margin::symmetric(16, 8)),
                )
                .show(ui, |ui| {
                    ui.add(egui::Label::new(RichText::new(warning).color(theme::wait())).wrap())
                        .on_hover_text(self.controller.data_root.display().to_string());
                });
        }
        if let Some(gallery) = &mut self.sidebar_preview {
            let mut tree = self.view_settings.project_tree;
            let mut shift = self.view_settings.shift;
            let compare = gallery.show(ui, &mut tree, &mut shift, self.settings_dialog.is_none());
            if tree != self.view_settings.project_tree || shift != self.view_settings.shift {
                self.view_settings.project_tree = tree;
                self.view_settings.shift = shift;
                if let Err(error) = self.view_settings.save(&self.controller.data_root) {
                    self.controller.notice = Some(format!("{error:#}"));
                }
            }
            if compare {
                return;
            }
        }
        if connected {
            self.shortcuts(ui.ctx());
        }
        egui::Panel::left("navigation")
            .default_size(280.0)
            .size_range(220.0..=380.0)
            .frame(egui::Frame::new().fill(theme::sidebar()))
            .show(ui, |ui| {
                if !connected {
                    egui::Panel::bottom("backend_connection")
                        .frame(egui::Frame::new().inner_margin(egui::Margin::symmetric(0, 8)))
                        .show(ui, |ui| {
                            ui.colored_label(theme::wait(), "Reconnecting…");
                            let response = ui.add(
                                egui::Label::new(
                                    RichText::new(
                                        "Waiting for the backend. Input will resume automatically.",
                                    )
                                    .small()
                                    .color(theme::subtle()),
                                )
                                .wrap(),
                            );
                            if let Some(error) = &self.controller.connection_error {
                                response.on_hover_text(error);
                            }
                        });
                    ui.disable();
                }
                self.sidebar(ui);
            });
        if !connected {
            ui.disable();
        }
        let location =
            history::Location::current(&self.layouts, self.selected_project, self.project_page.tab);
        let mut navigation = self.history.visit(location, &self.controller.workspace);
        if !matches!(
            self.layouts.view,
            WorkspaceView::Extension(_) | WorkspaceView::WorkflowRun(_)
        ) {
            let bar = egui::Panel::top("workspace_toolbar")
                .exact_size(history::HEIGHT)
                .show_separator_line(false)
                .frame(egui::Frame::new().fill(theme::canvas()))
                .show(ui, |ui| match self.layouts.view {
                    WorkspaceView::Project => navigation.header(ui, 32.0, |ui| self.toolbar(ui)),
                    WorkspaceView::Dashboard => {
                        if dashboard::header(ui, &mut navigation).clicked() {
                            self.new_agent();
                        }
                    }
                    WorkspaceView::Git => navigation.header(ui, 32.0, |ui| {
                        self.git_overview
                            .header(ui, &mut self.layouts.git_project_filter);
                    }),
                    WorkspaceView::Extension(_) | WorkspaceView::WorkflowRun(_) => unreachable!(),
                })
                .response
                .rect;
            if self.layouts.view != WorkspaceView::Dashboard {
                ui.painter().hline(
                    bar.x_range(),
                    bar.bottom() - 0.5,
                    egui::Stroke::new(1.0, theme::fine()),
                );
            }
        }
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(theme::canvas()).inner_margin(
                // The dashboard and a session keep their own margins, and
                // their rules run from edge to edge.
                if self.layouts.view == WorkspaceView::Git {
                    6.0
                } else {
                    0.0
                },
            ))
            .show(ui, |ui| {
                if self.layouts.view == WorkspaceView::Git {
                    if let Some(session) = self.git_overview.show(
                        ui,
                        &self.controller,
                        &mut self.layouts.git_project_filter,
                    ) {
                        self.open_session(session);
                    }
                    return;
                }
                if let WorkspaceView::WorkflowRun(id) = self.layouts.view {
                    if let Some(action) =
                        self.extensions
                            .show_run(ui, id, &mut self.controller, &mut navigation)
                    {
                        self.handle_action(action, ui.ctx());
                    }
                    return;
                }
                if let WorkspaceView::Extension(id) = self.layouts.view {
                    navigation.favorite = Some(self.view_settings.is_favorite(id));
                    if let Some(action) = self.extensions.show(
                        ui,
                        id,
                        &mut self.controller,
                        &mut self.selected_project,
                        &mut navigation,
                    ) {
                        self.handle_action(action, ui.ctx());
                    }
                    if let Some(favorite) = navigation.favorite
                        && favorite != self.view_settings.is_favorite(id)
                    {
                        self.update_view_settings(|view| view.set_favorite(id, favorite));
                        ui.ctx().request_repaint();
                    }
                    return;
                }
                if self.layouts.view == WorkspaceView::Dashboard {
                    if let Some(action) = self.dashboard.show(ui, &mut self.controller) {
                        self.handle_action(action, ui.ctx());
                    }
                    return;
                }
                if let Some(project) = self.selected_project {
                    if self.layouts.active_session(project).is_some() {
                        self.layouts
                            .show(ui, project, &mut self.controller, &mut self.registry);
                    } else if self
                        .controller
                        .workspace
                        .projects
                        .iter()
                        .any(|p| p.id == project && p.is_user_project())
                    {
                        use crate::project::page::PageAction;
                        match self.project_page.show(ui, &mut self.controller, project) {
                            Some(PageAction::NewSession) => {
                                self.open_new_session(project, SessionRole::Worker);
                            }
                            Some(PageAction::ShowTerminal(session, terminal)) => {
                                self.open_session(session);
                                self.layouts.focus_terminal(project, session, terminal);
                            }
                            None => {}
                        }
                    } else {
                        self.welcome(ui);
                    }
                } else {
                    self.welcome(ui);
                }
            });
        if let Some(direction) = navigation.clicked {
            self.navigate(direction);
            ui.ctx().request_repaint();
        }
        self.dialogs(ui.ctx());
        if let Some(dialog) = &mut self.import {
            let (conversation, closed) = dialog.show(ui.ctx(), &self.controller.workspace);
            if closed {
                self.close_dialogs();
            } else if let Some(conversation) = conversation {
                self.import_conversation(&conversation);
            }
        }
        if let Some(dialog) = &mut self.session_dialog {
            let (command, closed) = dialog.show(ui.ctx());
            if closed {
                self.close_dialogs();
            } else if let Some(command) = command {
                self.session_command(command);
            }
        }
        if let Some(action) = self.quick_switcher.show(
            ui.ctx(),
            &self.controller.workspace,
            self.selected_project,
            self.selected_project
                .and_then(|id| self.layouts.active_session(id)),
        ) {
            self.handle_action(action, ui.ctx());
        }
        let open = self.normal_project();
        if !self.dialog_open()
            && !self.quick_switcher.open
            && let Some(prompt) = &mut self.todo_project
            && let Some(choice) = prompt.show(ui.ctx(), &self.controller.workspace, open)
        {
            let todos = std::mem::take(&mut prompt.todos);
            self.todo_project = None;
            if let ProjectChoice::Project(project) = choice {
                let todos = todos.into_iter().map(|todo| (project, todo)).collect();
                if let Err(error) = self.add_linked_todos(todos) {
                    self.controller.notice = Some(format!("Add todos: {error:#}"));
                }
            }
        }
        if let Some(message) = self.controller.notice.take() {
            self.notice = Some(Notice::new(message));
        }
        let mut top = 16.0;
        if let Some(notice) = &self.notice
            && let Some(response) = self.notice_toast.show(ui.ctx(), notice, top)
        {
            top += response.rect.height() + 8.0;
        }
        if let Some(notice) = &self.controller.terminal_notice {
            self.terminal_toast.show(
                ui.ctx(),
                &Notice {
                    id: notice.id,
                    title: "Terminal input interrupted",
                    message: notice
                        .message
                        .strip_prefix("Terminal input interrupted: ")
                        .unwrap_or(&notice.message)
                        .into(),
                    created_at: notice.created_at,
                },
                top,
            );
        }
    }

    fn on_exit(&mut self, _: Option<&eframe::glow::Context>) {
        self.dock_badge.update(0);
        let _ = self.save_layout();
        if self.reveal {
            // The visible GUI takes over this one's layout, now that it is free.
            let _ = self._layout_lock.unlock();
            if let Err(error) = crate::preview::hidden::open_visible() {
                eprintln!("Show the hidden preview: {error:#}");
            }
        }
    }
}

pub(crate) fn dialog_heading(ui: &mut egui::Ui, title: &str, description: &str) {
    ui.horizontal(|ui| {
        ui.heading(title);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui
                .add(egui::Button::new("×").frame(false))
                .on_hover_text("Close · Esc")
                .clicked()
            {
                ui.close();
            }
        });
    });
    ui.weak(description);
    ui.add_space(12.0);
}

pub(crate) fn form_error(ui: &mut egui::Ui, error: &Option<String>) {
    if let Some(error) = error {
        ui.add_space(6.0);
        ui.add(egui::Label::new(RichText::new(error).color(theme::wait())).wrap());
    }
}

/// Where the open session is: its project, or Manager, then its name. One
/// line, `width` at most, cut short at the end.
fn breadcrumb(
    ui: &mut egui::Ui,
    width: f32,
    manager: bool,
    project: &str,
    session: Option<&str>,
) -> egui::Response {
    use crate::shared::{art::Icon, theme::Weight};
    let mut job = egui::text::LayoutJob::default();
    let part = |font, color| egui::TextFormat {
        font_id: font,
        color,
        ..Default::default()
    };
    job.append(
        project,
        0.0,
        part(
            theme::font(14.0, Weight::Medium),
            if session.is_some() {
                theme::subtle()
            } else {
                theme::title()
            },
        ),
    );
    if let Some(session) = session {
        job.append(
            "/",
            10.0,
            part(theme::font(14.0, Weight::Regular), theme::faint()),
        );
        job.append(
            session,
            10.0,
            part(theme::font(14.0, Weight::Semibold), theme::title()),
        );
    }
    job.wrap.max_width = (width - 28.0).max(0.0);
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    let galley = ui.painter().layout_job(job);
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, 30.0), egui::Sense::hover());
    let icon = if manager { Icon::MANAGER } else { Icon::FOLDER };
    icon.paint(
        ui,
        egui::pos2(rect.left() + 9.0, rect.center().y),
        18.0,
        theme::subtle(),
    );
    ui.painter().galley(
        egui::pos2(rect.left() + 28.0, rect.center().y - galley.size().y / 2.0),
        galley,
        theme::title(),
    );
    response
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_welcome_names_every_agent() {
        let names = super::agent_names();
        assert!(names.starts_with("Codex, Claude Code, "), "{names}");
        assert!(names.ends_with(", or Antigravity"), "{names}");
    }
}
