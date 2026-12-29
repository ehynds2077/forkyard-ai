//! Local design comparison for development previews. Sample data is never saved.
use super::{
    model::Model,
    view::{self, Event},
};
use crate::{
    app::{
        history::Controls,
        navigation::Action,
        panes::{PaneLayouts, WorkspaceView},
    },
    session::activity::{Activity, Group},
    settings::view::{ProjectTree as Style, ViewSettings},
    shared::theme,
};
use eframe::egui::{self, Align, Layout, RichText, Ui, vec2};
use forkyard_core::{
    ProjectId, Provider, Session, SessionId, SessionRole, SessionStatus, Workspace,
};

pub struct Gallery {
    pub(crate) compare: bool,
    width: Option<f32>,
    workspace: Workspace,
    layouts: PaneLayouts,
    selected_project: Option<ProjectId>,
    active: Option<SessionId>,
    settings: ViewSettings,
    hint: bool,
    /// The sample dashboard in place of the sidebars.
    dashboard: bool,
    extensions: crate::app::extensions::Host,
}

impl Gallery {
    pub fn new(compare: bool) -> Self {
        let mut workspace = sample_workspace();
        add_sample_run(&mut workspace);
        // Show several providers in the extension's distribution chart.
        workspace.sessions[1].provider = Provider::Claude;
        workspace.sessions[2].provider = Provider::Claude;
        let manager = workspace
            .create_session(
                workspace.projects[0].id,
                "Weekly planning",
                "",
                Provider::Codex,
                SessionRole::Coordinator,
            )
            .unwrap();
        workspace.session_mut(manager).unwrap().status = SessionStatus::Idle;
        Self {
            compare,
            width: Some(280.0),
            hint: false,
            dashboard: false,
            extensions: Default::default(),
            layouts: PaneLayouts::default(),
            selected_project: Some(workspace.projects[0].id),
            active: Some(workspace.sessions[2].id),
            workspace,
            settings: ViewSettings::default(),
        }
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        style: &mut Style,
        shift: &mut theme::Shift,
        enabled: bool,
    ) -> bool {
        if !enabled {
            return false;
        }
        if !self.compare {
            egui::Panel::top("sidebar_preview")
                .frame(
                    egui::Frame::new()
                        .fill(theme::surface())
                        .inner_margin(egui::Margin::symmetric(12, 5)),
                )
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        theme::badge(ui, "Preview", theme::wait());
                        if ui.button("Compare sidebars").clicked() {
                            self.compare = true;
                            self.dashboard = false;
                        }
                        if ui.button("Sample dashboard").clicked() {
                            self.compare = true;
                            self.dashboard = true;
                            self.layouts.view = WorkspaceView::Dashboard;
                        }
                        if ui.button("Sample overview").clicked() {
                            self.compare = true;
                            self.dashboard = true;
                            self.layouts.view = WorkspaceView::Extension(
                                crate::app::extensions::Builtin::ProjectOverview,
                            );
                        }
                        ui.separator();
                        for choice in Style::ALL {
                            ui.selectable_value(style, choice, choice.label());
                        }
                        ui.separator();
                        for choice in theme::Shift::ALL {
                            ui.selectable_value(shift, choice, choice.label());
                        }
                    });
                });
            return false;
        }
        if self.dashboard {
            egui::Panel::top("sample_dashboard")
                .frame(
                    egui::Frame::new()
                        .fill(theme::surface())
                        .inner_margin(egui::Margin::symmetric(12, 5)),
                )
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        let title = match self.layouts.view {
                            WorkspaceView::WorkflowRun(_) => "Sample · Workflow run".into(),
                            WorkspaceView::Extension(id) => format!("Sample · {}", id.title()),
                            _ => "Sample dashboard".to_owned(),
                        };
                        theme::badge(ui, &title, theme::wait());
                        if ui.button("Open workspace").clicked() {
                            self.compare = false;
                        }
                        ui.separator();
                        for choice in theme::Shift::ALL {
                            ui.selectable_value(shift, choice, choice.label());
                        }
                    });
                });
            // The sidebar beside it, as in the app, so the page reads as a whole.
            if !matches!(
                self.layouts.view,
                WorkspaceView::Extension(_) | WorkspaceView::WorkflowRun(_)
            ) {
                self.layouts.view = WorkspaceView::Dashboard;
            }
            let model = Model::new(
                &self.workspace,
                &self.layouts,
                self.selected_project,
                None,
                activity,
            );
            let mut event = None;
            egui::Panel::left("sample_navigation")
                .exact_size(280.0)
                .resizable(false)
                .frame(egui::Frame::new().fill(theme::sidebar()))
                .show(ui, |ui| {
                    event = view::show(ui, &model, &self.settings, *style, None, false);
                });
            egui::CentralPanel::default()
                .frame(egui::Frame::new().fill(theme::canvas()))
                .show(ui, |ui| {
                    if let WorkspaceView::WorkflowRun(id) = self.layouts.view {
                        self.extensions.sample_run(ui, id, &self.workspace);
                    } else if let WorkspaceView::Extension(id) = self.layouts.view {
                        // Sample actions must never touch the live workspace.
                        let mut navigation = Controls::default();
                        navigation.favorite = Some(self.settings.is_favorite(id));
                        self.extensions.show_sample(
                            ui,
                            id,
                            &self.workspace,
                            &mut self.selected_project,
                            &mut navigation,
                            activity,
                        );
                        if let Some(favorite) = navigation.favorite
                            && favorite != self.settings.is_favorite(id)
                        {
                            self.settings.set_favorite(id, favorite);
                        }
                    } else {
                        crate::app::dashboard::sample(ui, &self.workspace, activity);
                    }
                });
            if let Some(event) = event {
                self.apply(event);
            }
            return true;
        }
        let model = Model::new(
            &self.workspace,
            &self.layouts,
            self.selected_project,
            self.active,
            activity,
        );
        let mut event = None;
        egui::CentralPanel::default()
            .frame(egui::Frame::new().inner_margin(22).fill(theme::canvas()))
            .show(ui, |ui| {
                let gap = 32.0;
                let count = Style::ALL.len() as f32;
                let fit = ((ui.available_width() - gap * (count - 1.0)) / count)
                    .clamp(200.0, 360.0)
                    .floor();
                let mut width = self.width.unwrap_or(fit);
                ui.horizontal(|ui| {
                    ui.heading("Compare sidebars");
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.button("Open workspace").clicked() {
                            self.compare = false;
                        }
                        if ui.selectable_label(self.width.is_none(), "Fit").clicked() {
                            self.width = None;
                        }
                        // A nested left-to-right layout keeps the slider direction natural.
                        ui.allocate_ui_with_layout(
                            vec2(225.0, 30.0),
                            Layout::left_to_right(Align::Center),
                            |ui| {
                                ui.label("Width");
                                if ui
                                    .add(
                                        egui::Slider::new(&mut width, 200.0..=360.0)
                                            .integer()
                                            .suffix(" pt"),
                                    )
                                    .changed()
                                {
                                    self.width = Some(width);
                                }
                            },
                        );
                    });
                });
                let subtitle = if self.hint {
                    "Choose a tree to use workspace actions. The sample projects stay here."
                } else {
                    "Select a sample session to see it in both trees."
                };
                ui.label(RichText::new(subtitle).color(theme::subtle()));
                ui.add_space(12.0);
                egui::ScrollArea::horizontal()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let height = ui.available_height().max(300.0);
                        let left = ((ui.available_width() - width * count - gap * (count - 1.0))
                            * 0.5)
                            .max(0.0)
                            .floor();
                        let start = ui.next_widget_position() + vec2(left, 0.0);
                        for (i, design) in Style::ALL.into_iter().enumerate() {
                            let origin = start + vec2((gap + width) * i as f32, 0.0);
                            let rect = egui::Rect::from_min_size(origin, vec2(width, height));
                            ui.scope_builder(
                                egui::UiBuilder::new()
                                    .id_salt(design)
                                    .max_rect(rect)
                                    .layout(Layout::top_down(Align::Min)),
                                |ui| {
                                    ui.set_clip_rect(ui.clip_rect().intersect(rect));
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            RichText::new(design.label())
                                                .font(theme::font(16.0, theme::Weight::Semibold))
                                                .color(theme::title()),
                                        );
                                        ui.with_layout(
                                            Layout::right_to_left(Align::Center),
                                            |ui| {
                                                if ui
                                                    .add(theme::primary(&format!(
                                                        "Try {}",
                                                        design.label()
                                                    )))
                                                    .clicked()
                                                {
                                                    *style = design;
                                                    self.compare = false;
                                                }
                                            },
                                        );
                                    });
                                    ui.add_space(5.0);
                                    egui::Frame::new()
                                        .fill(theme::sidebar())
                                        .stroke(egui::Stroke::new(1.0, theme::edge()))
                                        .show(ui, |ui| {
                                            ui.set_min_size(ui.available_size());
                                            if let Some(action) = view::show(
                                                ui,
                                                &model,
                                                &self.settings,
                                                design,
                                                None,
                                                false,
                                            ) {
                                                event = Some(action);
                                            }
                                        });
                                },
                            );
                        }
                    });
            });
        if let Some(event) = event {
            self.apply(event);
        }
        true
    }

    fn apply(&mut self, event: Event) {
        self.hint = false;
        match event {
            Event::Navigate(Action::Dashboard) => self.layouts.view = WorkspaceView::Dashboard,
            Event::Navigate(Action::WorkflowRun(id)) => {
                self.layouts.view = WorkspaceView::WorkflowRun(id);
                self.dashboard = true;
            }
            Event::Navigate(Action::Extension(id)) => {
                self.layouts.view = WorkspaceView::Extension(id)
            }
            Event::Navigate(Action::Git) => self.layouts.view = WorkspaceView::Git,
            Event::Navigate(Action::Project(id)) => {
                self.layouts.view = WorkspaceView::Project;
                self.selected_project = Some(id);
                self.active = None;
            }
            Event::Navigate(Action::Session(id)) => {
                self.layouts.view = WorkspaceView::Project;
                self.selected_project = Some(self.workspace.session(id).unwrap().project_id);
                self.active = Some(id);
            }
            Event::Hidden(item, hidden) => self.settings.set_hidden(item, hidden),
            Event::Filter(filter) => self.layouts.project_filter = filter,
            Event::Archived(show) => self.layouts.show_archived_sessions = show,
            _ => self.hint = true,
        }
    }
}

pub(super) fn sample_workspace() -> Workspace {
    use SessionStatus::*;
    let mut workspace = Workspace::default();
    let projects: &[(&str, &[(&str, SessionStatus)])] = &[
        (
            "Forkyard",
            &[
                ("Sidebar refresh", Running),
                ("Settings preview", Idle),
                ("Keyboard shortcuts", NeedsInput),
                ("Release notes", Idle),
            ],
        ),
        (
            "Studio",
            &[
                ("Audio timeline", Running),
                ("Mixer presets", Idle),
                ("Import stems", Idle),
            ],
        ),
        ("Website", &[("Landing page", Running), ("Pricing", Idle)]),
        ("Mobile", &[("Search", NeedsInput)]),
        ("Docs", &[("Getting started", Idle)]),
    ];
    for (i, &(name, rows)) in projects.iter().enumerate() {
        workspace
            .add_project(name, std::env::temp_dir().join(name), "main")
            .unwrap();
        let project = ProjectId::from_u128(8 + i as u128);
        workspace.projects[i].id = project;
        for &(title, status) in rows {
            let id = workspace
                .create_session(project, title, "", Provider::Codex, SessionRole::Worker)
                .unwrap();
            let session = workspace.session_mut(id).unwrap();
            session.status = status;
            session.seen = status == Idle;
        }
    }
    let first = workspace.sessions[0].id;
    workspace.sessions[1].subsession = true;
    workspace.sessions[1].parent_session_id = Some(first);
    workspace.sessions[6].paused = true;
    workspace
}

pub(in crate::app) fn add_sample_run(w: &mut Workspace) {
    use forkyard_core::workflow::*;
    let project = w.projects[0].id;
    let mut graph = Graph {
        version: 1,
        name: "Parallel build".into(),
        nodes: vec![],
        edges: vec![],
    };
    let mut sessions = vec![];
    for (kind, title, text, provider, x, y) in [
        (Kind::Start, "Brief", "", Provider::Codex, 0, 0),
        (
            Kind::Agent,
            "Agent",
            "Clarify the brief",
            Provider::Claude,
            1,
            0,
        ),
        (
            Kind::Agent,
            "Implement search",
            "Build a fast keyboard-driven search.",
            Provider::Codex,
            2,
            -1,
        ),
        (
            Kind::Agent,
            "Alternative design",
            "Implement another approach with fuzzy matching.",
            Provider::Claude,
            2,
            1,
        ),
        (Kind::Join, "Compare results", "", Provider::Codex, 3, 0),
        (
            Kind::Approval,
            "Choose a design",
            "Which version should we keep?",
            Provider::Codex,
            4,
            0,
        ),
    ] {
        let id = graph.nodes.len() as u32 + 1;
        let mut n = Node::new(id, kind, title, x * 216, y * 86);
        n.provider = provider;
        n.text = text.into();
        graph.nodes.push(n);
        if kind == Kind::Agent {
            let sid = w
                .create_session(project, title, text, provider, SessionRole::Worker)
                .unwrap();
            let s = w.session_mut(sid).unwrap();
            s.status = if id == 3 {
                SessionStatus::Running
            } else {
                SessionStatus::Idle
            };
            s.seen = id == 2;
            let branch = match id {
                2 => "clarify-search",
                3 => "keyboard-search",
                _ => "fuzzy-search",
            };
            s.worktree = Some(forkyard_core::ManagedWorktree {
                branch: branch.into(),
                path: std::env::temp_dir().join(branch),
                base_commit: String::new(),
            });
            sessions.push((id, sid));
        }
    }
    for (from, to) in [(1, 2), (2, 3), (2, 4), (3, 5), (4, 5), (5, 6)] {
        graph
            .connect(Edge {
                from,
                to,
                no: false,
            })
            .unwrap();
    }
    let mut run = Run::new(
        graph.clone(),
        "Add keyboard search to the project list".into(),
        0,
    );
    for (id, sid) in sessions {
        let step = run.steps.get_mut(&id).unwrap();
        step.current.session = Some(sid);
        step.phase = Phase::Running;
        if id == 2 {
            run.finish(
                id,
                true,
                "Search by name or branch. Keep the current selection when the filter clears."
                    .into(),
            );
        }
    }
    w.workflows.push(Workflow {
        id: uuid::Uuid::new_v4(),
        project,
        revision: 1,
        graph,
        runs: vec![run],
    });
}

pub(super) fn activity(session: &Session) -> Activity {
    let group = match session.status {
        SessionStatus::Running => Group::Working,
        SessionStatus::NeedsInput => Group::Attention,
        _ if session.paused => Group::Paused,
        _ => Group::Ready,
    };
    Activity {
        group,
        working: group == Group::Working,
        label: group.label(),
        detail: "Sample session".to_owned(),
        seen: session.seen,
    }
}
