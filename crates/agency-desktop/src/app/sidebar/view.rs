//! All layouts issue the same actions. Only the app applies them.
mod layouts;

use super::{
    agents, looks,
    model::{Model, ProjectRows},
    style::{self, Branch, Nav, branch_body, branch_header},
};
use crate::{
    app::{
        navigation::Action,
        panes::{ProjectFilter, WorkspaceView},
    },
    session::management::{self, SessionAction},
    settings::view::{SidebarAppearance as Style, SidebarItem, ViewSettings},
    shared::{controller::Controller, theme},
};
use agency_core::{Project, ProjectId, Session, SessionId, SessionKind, Workspace};
use eframe::egui::{self, Color32, Response, RichText, Ui, collapsing_header::CollapsingState};

pub enum Event {
    Navigate(Action),
    Search,
    Hidden(SidebarItem, bool),
    Filter(ProjectFilter),
    Archived(bool),
    Session(SessionAction),
    NewSession(ProjectId),
    ProjectActive(ProjectId, bool),
    MergeQueue(ProjectId),
    Worktrees(ProjectId),
    DeleteProject(ProjectId),
}

struct View<'a> {
    model: &'a Model<'a>,
    settings: &'a ViewSettings,
    style: Style,
    // The sample panels have no controller, so they cannot operate on a live session.
    controller: Option<&'a Controller>,
    preview: bool,
    tree_id: egui::Id,
    event: Option<Event>,
}

pub fn show(
    ui: &mut Ui,
    model: &Model<'_>,
    settings: &ViewSettings,
    style: Style,
    controller: Option<&Controller>,
    preview: bool,
) -> Option<Event> {
    style.apply(ui);
    let mut view = View {
        model,
        settings,
        style,
        controller,
        preview,
        tree_id: ui.make_persistent_id("sidebar_tree"),
        event: None,
    };
    match style {
        Style::Classic | Style::Navy => view.original(ui),
        Style::Outline => view.outline(ui),
        Style::Focus => view.focus(ui),
        Style::Current | Style::AgentMark => view.agents(ui),
    }
    view.event
}

fn dots(ui: &Ui, response: Response, color: Color32, label: &str) {
    for x in [-4.0, 0.0, 4.0] {
        ui.painter()
            .circle_filled(response.rect.center() + egui::vec2(x, 0.0), 1.2, color);
    }
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), label));
    response.on_hover_text(label);
}

impl View<'_> {
    fn send(&mut self, event: Event) {
        self.event = Some(event);
    }

    fn navigate(&mut self, action: Action) {
        self.send(Event::Navigate(action));
    }

    fn selected(&self, nav: Nav) -> bool {
        match nav {
            Nav::Dashboard => self.model.layouts.view == WorkspaceView::Dashboard,
            Nav::Tab(SidebarItem::Git) => self.model.layouts.view == WorkspaceView::Git,
            Nav::Tab(SidebarItem::Manager) => self.model.manager_selected(),
        }
    }

    fn nav_action(&mut self, nav: Nav, response: Response) {
        if response.clicked() {
            self.navigate(match nav {
                Nav::Dashboard => Action::Dashboard,
                Nav::Tab(SidebarItem::Git) => Action::Git,
                Nav::Tab(SidebarItem::Manager) => Action::Manager,
            });
        }
        if let Some((item, hidden)) = sidebar_items_menu(&response, self.settings) {
            self.send(Event::Hidden(item, hidden));
        }
    }

    fn workspace_tools(&mut self, ui: &mut Ui) {
        let command = if cfg!(target_os = "macos") {
            "⌘"
        } else {
            "Ctrl+"
        };
        let muted = self.style.muted();
        let (response, _) = theme::menu_button(
            egui::Button::new("")
                .min_size(egui::vec2(28.0, 28.0))
                .frame_when_inactive(false),
        )
        .ui(ui, |ui| {
            ui.set_min_width(200.0);
            if ui
                .add(egui::Button::new("Search").shortcut_text(format!("{command}K")))
                .clicked()
            {
                ui.close();
                self.send(Event::Search);
            }
            ui.separator();
            if ui
                .add(egui::Button::new("New session…").shortcut_text(format!("{command}N")))
                .clicked()
            {
                ui.close();
                self.navigate(Action::NewAgent);
            }
            if self.style == Style::Focus {
                ui.separator();
                if ui
                    .add(egui::Button::new("Settings…").shortcut_text(format!("{command},")))
                    .clicked()
                {
                    ui.close();
                    self.navigate(Action::Settings);
                }
            }
        });
        if self.style.has_agents() {
            agents::Icon::MORE.paint(ui, response.rect.center());
            response.widget_info(|| {
                egui::WidgetInfo::labeled(egui::Role::Button, true, "Workspace actions")
            });
            response.on_hover_text("Workspace actions");
        } else {
            dots(ui, response, muted, "Workspace actions");
        }
        if self.style == Style::Focus {
            return;
        }
        // Right to left: the gear sits just left of the actions button.
        let outline = self.style == Style::Outline;
        let gear = ui.add(
            egui::Button::new("")
                .min_size(egui::vec2(
                    if outline { ui.available_width() } else { 28.0 },
                    28.0,
                ))
                .frame_when_inactive(false),
        );
        let center = if outline {
            gear.rect.left_center() + egui::vec2(14.0, 0.0)
        } else {
            gear.rect.center()
        };
        if self.style.has_agents() {
            agents::Icon::SETTINGS.paint(ui, center);
        } else {
            theme::paint_gear(ui.painter(), center, muted);
        }
        if outline {
            ui.painter().text(
                center + egui::vec2(17.0, 0.0),
                egui::Align2::LEFT_CENTER,
                "Settings",
                egui::FontId::proportional(13.5),
                muted,
            );
        }
        gear.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), "Settings")
        });
        if gear
            .on_hover_text(format!("Settings ({command},)"))
            .clicked()
        {
            self.navigate(Action::Settings);
        }
    }

    fn project_tools(&mut self, ui: &mut Ui) {
        let muted = self.style.muted();
        let visible = !self.style.is_new() || ui.rect_contains_pointer(ui.max_rect());
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let add = match self.style {
                Style::Classic => ui.add(egui::Button::new("+").frame(false)),
                Style::Navy => style::add_button(ui, true),
                _ => looks::add(ui, self.style, true, true),
            };
            if add.on_hover_text("Add project").clicked() {
                self.navigate(Action::NewProject);
            }
            let (response, _) = theme::menu_button(
                egui::Button::new("")
                    .min_size(egui::vec2(24.0, 28.0))
                    .selected(
                        self.model.layouts.show_archived_sessions
                            || self.model.layouts.project_filter != ProjectFilter::Active,
                    )
                    .frame_when_inactive(false),
            )
            .ui(ui, |ui| {
                self.project_filters(ui);
            });
            let ink = if visible
                || response.has_focus()
                || response.hovered()
                || self.model.layouts.show_archived_sessions
                || self.model.layouts.project_filter != ProjectFilter::Active
            {
                muted
            } else {
                Color32::TRANSPARENT
            };
            dots(ui, response, ink, "Project options");
        });
    }

    fn project_filters(&mut self, ui: &mut Ui) {
        ui.set_min_width(165.0);
        ui.label(RichText::new("Show projects").small().color(theme::MUTED));
        for filter in [
            ProjectFilter::Active,
            ProjectFilter::Inactive,
            ProjectFilter::All,
        ] {
            let mut selected = self.model.layouts.project_filter == filter;
            if ui.checkbox(&mut selected, filter.label()).clicked() {
                self.send(Event::Filter(filter));
                ui.close();
            }
        }
        ui.separator();
        let label = if self.model.layouts.show_archived_sessions {
            "Hide archived"
        } else {
            "Show archived"
        };
        if ui.button(label).clicked() {
            self.send(Event::Archived(!self.model.layouts.show_archived_sessions));
            ui.close();
        }
    }

    fn managers(&mut self, ui: &mut Ui) {
        let model = self.model;
        if self.settings.is_hidden(SidebarItem::Manager) || model.managers.is_empty() {
            return;
        }
        egui::ScrollArea::vertical()
            .id_salt("manager_sessions")
            .max_height((ui.available_height() * 0.3).max(60.0))
            .show(ui, |ui| {
                if matches!(self.style, Style::Outline | Style::Focus) {
                    ui.label(
                        RichText::new("Managers")
                            .size(12.0)
                            .color(self.style.muted()),
                    );
                    for session in &model.managers {
                        self.session(ui, session, false);
                    }
                } else {
                    ui.indent("manager_sessions", |ui| {
                        for session in &model.managers {
                            self.session(ui, session, true);
                        }
                    });
                }
            });
    }

    fn projects(&mut self, ui: &mut Ui) {
        let model = self.model;
        egui::ScrollArea::vertical()
            .id_salt("projects_and_sessions")
            .auto_shrink([false, false])
            .min_scrolled_height(0.0)
            .show(ui, |ui| {
                self.style.project_list(ui);
                let muted = self.style.muted();
                if !model.has_projects {
                    if self.style == Style::Classic {
                        ui.add_space(6.0);
                        ui.label(RichText::new("No projects yet").color(muted));
                        ui.add_space(2.0);
                        ui.label(
                            RichText::new("Add a folder to bring your work together.")
                                .size(12.0)
                                .color(muted),
                        );
                    } else {
                        egui::Frame::new()
                            .inner_margin(egui::Margin::symmetric(6, 10))
                            .show(ui, |ui| {
                                ui.label(
                                    RichText::new("No projects yet").color(looks::text(self.style)),
                                );
                                if ui.link("Add a folder").clicked() {
                                    self.navigate(Action::NewProject);
                                }
                            });
                    }
                } else if model.projects.iter().all(|p| p.project.miscellaneous) {
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(format!(
                            "No {} projects",
                            model.layouts.project_filter.label().to_lowercase()
                        ))
                        .color(muted),
                    );
                    if ui.link("Show all projects").clicked() {
                        self.send(Event::Filter(ProjectFilter::All));
                    }
                    ui.add_space(6.0);
                }
                for (index, rows) in model.projects.iter().enumerate() {
                    looks::group_spacing(ui, self.style, index);
                    if rows.project.miscellaneous {
                        ui.label(RichText::new("Miscellaneous").size(12.0).color(muted));
                        self.sessions(ui, rows, None);
                        continue;
                    }
                    self.project(ui, rows);
                }
            });
    }

    fn project_action(&mut self, response: Response, rows: &ProjectRows<'_>) {
        let project = rows.project;
        let response = response.on_hover_text(format!(
            "{}\n{}\n{} sessions · {} working\nOpen the project's page",
            project.name,
            project.repository.display(),
            rows.count,
            if self.style.has_agents() {
                rows.working_children
            } else {
                rows.working
            }
        ));
        if response.clicked() {
            self.navigate(Action::Project(project.id));
        }
        if let Some(controller) = self.controller {
            theme::context_menu(&response).show(|ui| {
                if let Some(event) = project_menu(ui, project, &controller.workspace) {
                    self.send(event);
                }
            });
        }
    }

    fn project(&mut self, ui: &mut Ui, rows: &ProjectRows<'_>) {
        let project = rows.project;
        let selected = rows.selected;
        let on_project_page = selected && self.model.active.is_none();
        let mut state = CollapsingState::load_with_default_open(
            ui.ctx(),
            self.tree_id.with(project.id),
            selected,
        );
        let header = branch_header(
            ui,
            &mut state,
            self.style,
            Branch::Project {
                rows,
                selected: on_project_page,
            },
            |ui| {
                let visible = ui.rect_contains_pointer(ui.available_rect_before_wrap());
                let response = if self.style.is_new() {
                    looks::project(ui, self.style, rows)
                } else {
                    super::legacy::project(ui, self.style, rows, on_project_page)
                };
                self.project_action(response, rows);
                if !self.style.is_new() {
                    if rows.working > 0 {
                        theme::working_indicator(ui)
                            .on_hover_text(format!("{} working in {}", rows.working, project.name));
                    } else {
                        ui.allocate_exact_size(egui::vec2(8.0, 14.0), egui::Sense::hover());
                    }
                }
                let add = match self.style {
                    Style::Classic => ui.add_sized(
                        [26.0, 26.0],
                        egui::Button::new("+").frame_when_inactive(false),
                    ),
                    Style::Navy => style::add_button(ui, false),
                    _ => looks::add(ui, self.style, false, visible),
                };
                if self.style.has_agents() && !visible && !add.hovered() && !add.has_focus() {
                    ui.painter().text(
                        add.rect.center(),
                        egui::Align2::CENTER_CENTER,
                        rows.count,
                        agents::font(12., false),
                        self.style.muted(),
                    );
                }
                if add
                    .on_hover_text(format!("New session in {}", project.name))
                    .clicked()
                {
                    self.send(Event::NewSession(project.id));
                }
            },
        );
        branch_body(ui, &mut state, self.style, &header, |ui| {
            if rows.count == 0 {
                let label = if self.model.layouts.show_archived_sessions {
                    "No sessions yet"
                } else {
                    "No active sessions"
                };
                ui.label(RichText::new(label).small().color(self.style.muted()));
            }
            self.sessions(ui, rows, None);
            if self.style.has_agents() {
                ui.add_space(5.0);
            }
        });
    }

    fn sessions(&mut self, ui: &mut Ui, rows: &ProjectRows<'_>, parent: Option<SessionId>) {
        let Some(sessions) = rows.children.get(&parent) else {
            return;
        };
        for session in sessions {
            let id = Some(session.id);
            if rows.children.contains_key(&id) {
                let mut state = CollapsingState::load_with_default_open(
                    ui.ctx(),
                    self.tree_id.with(("subsessions", session.id)),
                    true,
                );
                let header = branch_header(ui, &mut state, self.style, Branch::Subsessions, |ui| {
                    self.session(ui, session, false)
                });
                branch_body(ui, &mut state, self.style, &header, |ui| {
                    self.sessions(ui, rows, id)
                });
            } else {
                self.session(ui, session, parent.is_some());
            }
        }
    }

    fn session(&mut self, ui: &mut Ui, session: &Session, guide: bool) {
        let appearance = self.style;
        let active = self.model.active == Some(session.id);
        let activity = &self.model.activity[&session.id];
        ui.push_id(session.id, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let actions_visible = !appearance.is_new()
                    || ui.rect_contains_pointer(ui.available_rect_before_wrap());
                let response = if appearance.is_new() {
                    looks::session(ui, appearance, session, active)
                } else {
                    super::legacy::session(ui, appearance, session, activity, active)
                };
                if guide && appearance.has_agents() {
                    let center = response.rect.left_center();
                    ui.painter().vline(
                        center.x - 11.,
                        center.y - 11.0..=center.y + 11.0,
                        egui::Stroke::new(1., Color32::from_white_alpha(44)),
                    );
                }
                let response = response.on_hover_text(format!(
                    "{}\n{} — {}\n{}",
                    session.title,
                    if session.kind == SessionKind::Terminal {
                        "Shell"
                    } else {
                        session.provider.label()
                    },
                    activity.label,
                    activity.detail
                ));
                if response.double_clicked() {
                    self.send(Event::Session(SessionAction::Rename(session.id)));
                } else if response.clicked() {
                    self.navigate(Action::Session(session.id));
                }
                theme::context_menu(&response).show(|ui| self.session_menu(ui, session));
                ui.scope(|ui| {
                    ui.spacing_mut().button_padding = egui::vec2(5.0, 3.0);
                    ui.spacing_mut().interact_size.y = 24.0;
                    let (response, _) = theme::menu_button(
                        egui::Button::new("")
                            .min_size(egui::vec2(24.0, 24.0))
                            .frame_when_inactive(false),
                    )
                    .ui(ui, |ui| self.session_menu(ui, session));
                    let ink = if actions_visible || response.has_focus() {
                        appearance.muted()
                    } else {
                        looks::activity(ui, appearance, response.rect.center(), activity);
                        Color32::TRANSPARENT
                    };
                    dots(ui, response, ink, &format!("Actions for {}", session.title));
                });
            });
        });
    }

    fn session_menu(&mut self, ui: &mut Ui, session: &Session) {
        if let Some(controller) = self.controller {
            if let Some(action) = management::menu(ui, session, controller) {
                self.send(Event::Session(action));
            }
        } else {
            ui.label("Sample session");
        }
    }
}

pub fn project_menu(ui: &mut Ui, project: &Project, workspace: &Workspace) -> Option<Event> {
    let label = if project.inactive {
        "Mark active"
    } else {
        "Mark inactive"
    };
    let id = project.id;
    let event = if ui
        .button(label)
        .on_hover_text("Changes sidebar visibility. Sessions and running agents are unaffected.")
        .clicked()
    {
        Event::ProjectActive(id, project.inactive)
    } else {
        ui.separator();
        if ui.button("Merge queue…").clicked() {
            Event::MergeQueue(id)
        } else if ui.button("Worktree defaults…").clicked() {
            Event::Worktrees(id)
        } else {
            ui.separator();
            let blocked = workspace
                .check_project_removal(id)
                .err()
                .map(|error| format!("{error:#}"));
            if !ui
                .add_enabled(
                    blocked.is_none(),
                    egui::Button::new(RichText::new("Delete project…").color(theme::RED)),
                )
                .on_disabled_hover_text(blocked.unwrap_or_default())
                .clicked()
            {
                return None;
            }
            Event::DeleteProject(id)
        }
    };
    ui.close();
    Some(event)
}

/// Right-clicking a sidebar tab lists the tabs that can be hidden. Returns the
/// tab that was switched and whether it is now hidden.
pub fn sidebar_items_menu(
    tab: &egui::Response,
    settings: &ViewSettings,
) -> Option<(SidebarItem, bool)> {
    let mut toggled = None;
    theme::context_menu(tab).show(|ui| {
        ui.set_min_width(165.0);
        ui.label(RichText::new("Show in sidebar").small().color(theme::MUTED));
        for item in SidebarItem::ALL {
            let mut shown = !settings.is_hidden(item);
            if ui.checkbox(&mut shown, item.label()).clicked() {
                toggled = Some((item, !shown));
                ui.close();
            }
        }
    });
    toggled
}
