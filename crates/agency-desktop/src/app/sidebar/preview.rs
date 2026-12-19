//! Local design comparison for development previews. Sample data is never saved.
use super::{
    model::Model,
    view::{self, Event},
};
use crate::{
    app::{
        navigation::Action,
        panes::{PaneLayouts, WorkspaceView},
    },
    session::activity::{Activity, Group},
    settings::view::{SidebarAppearance as Style, ViewSettings},
    shared::theme,
};
use agency_core::{ProjectId, Provider, Session, SessionId, SessionRole, SessionStatus, Workspace};
use eframe::egui::{self, Align, Layout, RichText, Ui, vec2};

pub struct Gallery {
    pub(crate) compare: bool,
    width: Option<f32>,
    workspace: Workspace,
    layouts: PaneLayouts,
    selected_project: Option<ProjectId>,
    active: Option<SessionId>,
    settings: ViewSettings,
    hint: bool,
}

impl Gallery {
    pub fn new(compare: bool) -> Self {
        let mut workspace = sample_workspace();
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
            width: Some(256.0),
            hint: false,
            layouts: PaneLayouts::default(),
            selected_project: Some(workspace.projects[0].id),
            active: Some(workspace.sessions[2].id),
            workspace,
            settings: ViewSettings::default(),
        }
    }

    pub fn show(&mut self, ui: &mut Ui, style: &mut Style, enabled: bool) -> bool {
        if !enabled {
            return false;
        }
        if !self.compare {
            egui::Panel::top("sidebar_preview")
                .frame(
                    egui::Frame::new()
                        .fill(theme::SURFACE)
                        .inner_margin(egui::Margin::symmetric(12, 5)),
                )
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        theme::badge(ui, "Preview", theme::AMBER);
                        if ui.button("Compare sidebars").clicked() {
                            self.compare = true;
                        }
                        ui.separator();
                        for choice in Style::ALL {
                            ui.selectable_value(style, choice, choice.label());
                        }
                    });
                });
            return false;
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
            .frame(egui::Frame::new().inner_margin(22).fill(theme::CANVAS))
            .show(ui, |ui| {
                let gap = 32.0;
                let count = Style::DESIGNS.len() as f32;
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
                    "Choose a layout to use workspace actions. The sample projects stay here."
                } else {
                    "Select a sample session to see it in both layouts."
                };
                ui.label(RichText::new(subtitle).color(theme::MUTED));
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
                        for (i, design) in Style::DESIGNS.into_iter().enumerate() {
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
                                        ui.label(RichText::new(design.label()).size(18.0).strong());
                                        ui.with_layout(
                                            Layout::right_to_left(Align::Center),
                                            |ui| {
                                                if ui
                                                    .button(format!("Try {}", design.label()))
                                                    .clicked()
                                                {
                                                    *style = design;
                                                    self.compare = false;
                                                }
                                            },
                                        );
                                    });
                                    ui.add_space(5.0);
                                    design
                                        .frame()
                                        .corner_radius(12)
                                        .stroke(egui::Stroke::new(
                                            1.0,
                                            egui::Color32::from_white_alpha(16),
                                        ))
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
            "Agency",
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
