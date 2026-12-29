//! The sidebar's one layout. It only reports what was asked for: the app acts.
mod runs;
use super::model::{Model, ProjectRows};
use crate::{
    app::{
        extensions::Builtin,
        navigation::Action,
        panes::{ProjectFilter, WorkspaceView},
    },
    project::icon,
    session::{
        activity::Activity,
        management::{self, SessionAction},
    },
    settings::view::{ProjectTree, SidebarItem, ViewSettings},
    shared::{
        art::{self, Agent, Icon},
        controller::Controller,
        factory,
        theme::{self, Weight},
    },
};
use eframe::egui::{
    self, Align, Align2, Layout, Pos2, Rect, Response, RichText, Sense, Ui,
    collapsing_header::CollapsingState, pos2, vec2,
};
use forkyard_core::{Project, ProjectId, Session, SessionId, SessionKind, Workspace};

pub enum Event {
    Navigate(Action),
    Search,
    Hidden(SidebarItem, bool),
    Filter(ProjectFilter),
    Archived(bool),
    Session(SessionAction),
    NewSession(ProjectId),
    ProjectActive(ProjectId, bool),
    RenameProject(ProjectId),
    ProjectIcon(ProjectId),
    MergeQueue(ProjectId),
    Worktrees(ProjectId),
    DeleteProject(ProjectId),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Nav {
    Dashboard,
    Favorite(Builtin),
    Tab(SidebarItem),
}

/// The space left and right of every row.
const PAD: f32 = 14.0;
/// The width of a project's icon.
const ICON: f32 = 18.0;
/// Below this height the project tree gets the room the factory would take.
const SCENE_FROM: f32 = 560.0;
const NAV_HEIGHT: f32 = 36.0;

struct View<'a> {
    model: &'a Model<'a>,
    settings: &'a ViewSettings,
    tree: ProjectTree,
    // The sample panels have no controller, so they cannot operate on a live session.
    controller: Option<&'a Controller>,
    preview: bool,
    tree_id: egui::Id,
    /// The project whose sessions can be given the todo being dragged.
    todo_from: Option<ProjectId>,
    event: Option<Event>,
}

pub fn show(
    ui: &mut Ui,
    model: &Model<'_>,
    settings: &ViewSettings,
    tree: ProjectTree,
    controller: Option<&Controller>,
    preview: bool,
) -> Option<Event> {
    ui.visuals_mut().interact_cursor = Some(egui::CursorIcon::PointingHand);
    let mut view = View {
        model,
        settings,
        tree,
        controller,
        preview,
        tree_id: ui.make_persistent_id("sidebar_tree"),
        todo_from: crate::todo::dragged_to_sessions_of(ui.ctx()),
        event: None,
    };
    view.layout(ui);
    view.event
}

/// Lays `body` out in `rect`, wherever the rows around it have got to.
fn region(ui: &mut Ui, rect: Rect, layout: Layout, body: impl FnOnce(&mut Ui)) {
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(layout));
    child.set_clip_rect(ui.clip_rect().intersect(rect));
    child.set_min_size(rect.size());
    body(&mut child);
}

/// A row as wide as the sidebar allows.
fn row(ui: &mut Ui, height: f32, sense: Sense) -> (Rect, Response) {
    ui.allocate_exact_size(vec2(ui.available_width(), height), sense)
}

fn hot(response: &Response) -> bool {
    response.hovered() || response.has_focus()
}

/// One line of text that ends in an ellipsis where `rect` does.
fn line(ui: &Ui, rect: Rect, text: &str, font: egui::FontId, color: egui::Color32) {
    if rect.width() < 4.0 {
        return;
    }
    let galley = theme::one_line(ui, text, font, color, rect.width());
    let origin = rect.left_center() - vec2(0.0, galley.size().y * 0.5);
    ui.painter()
        .with_clip_rect(rect.expand2(vec2(0.0, 4.0)))
        .galley(origin, galley, color);
}

/// A disclosure triangle, pointing right when closed and down when open.
fn triangle(ui: &Ui, center: Pos2, open: f32, color: egui::Color32) {
    let turn = egui::emath::Rot2::from_angle(open * std::f32::consts::FRAC_PI_2);
    let points = [vec2(-2.0, -3.5), vec2(3.0, 0.0), vec2(-2.0, 3.5)]
        .map(|point| center + turn * point)
        .to_vec();
    ui.painter().add(egui::Shape::convex_polygon(
        points,
        color,
        egui::Stroke::NONE,
    ));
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
            Nav::Favorite(view) => self.model.layouts.view == WorkspaceView::Extension(view),
            Nav::Tab(SidebarItem::Git) => self.model.layouts.view == WorkspaceView::Git,
            Nav::Tab(SidebarItem::Manager) => self.model.manager_selected(),
        }
    }

    fn layout(&mut self, ui: &mut Ui) {
        let panel = ui.available_rect_before_wrap();
        ui.expand_to_include_rect(panel);
        let mut content = panel;
        // The factory shows the agent of the open session at its station,
        // unless it has been turned off in Settings.
        let favorites_height = self.settings.favorites().count() as f32 * (NAV_HEIGHT + 1.0);
        let room = self.settings.sidebar_factory && panel.height() >= SCENE_FROM + favorites_height;
        let actor = self.model.active.map(Agent::of);
        if let Some(agent) = actor.filter(|_| room) {
            let (rest, station) =
                content.split_top_bottom_at_y(content.bottom() - factory::STATION_HEIGHT);
            content = rest;
            factory::station(ui, station, agent);
        }
        ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(content.shrink2(vec2(PAD, 0.0)))
                .layout(Layout::top_down(Align::Min)),
            |ui| {
                ui.set_clip_rect(ui.clip_rect().intersect(content));
                ui.set_min_size(ui.max_rect().size());
                ui.spacing_mut().item_spacing = vec2(0.0, 1.0);
                self.brand(ui);
                self.navigation(ui);
                self.managers(ui);
                let (divider, _) = row(ui, 33.0, Sense::hover());
                ui.painter().hline(
                    divider.x_range().shrink(8.0),
                    divider.center().y,
                    egui::Stroke::new(1.0, theme::edge()),
                );
                self.heading(ui);
                self.projects(ui);
            },
        );
    }

    fn brand(&mut self, ui: &mut Ui) {
        let (rect, _) = row(ui, 82.0, Sense::hover());
        let tools = 60.0;
        let mark = Rect::from_min_size(
            pos2(rect.left() + 6.0, rect.center().y - 18.0),
            vec2(43.0, 36.0),
        );
        art::mark(ui, mark);
        let room = rect.right() - tools - mark.right() - 8.0;
        let word = |text: &str, color| {
            ui.painter()
                .layout_job(egui::text::LayoutJob::single_section(
                    text.to_owned(),
                    egui::TextFormat {
                        font_id: theme::font(23.0, Weight::Bold),
                        color,
                        extra_letter_spacing: -1.05,
                        ..Default::default()
                    },
                ))
        };
        let name = word("Forkyard", theme::title());
        let suffix = word(".ai", theme::dim());
        let mut x = mark.right() + 8.0;
        if name.size().x <= room {
            let y = rect.center().y - name.size().y * 0.5;
            let width = name.size().x;
            ui.painter().galley(pos2(x, y), name, theme::title());
            x += width;
            if width + suffix.size().x <= room {
                let width = suffix.size().x;
                ui.painter().galley(pos2(x, y), suffix, theme::dim());
                x += width;
            }
        }
        if self.preview && rect.right() - tools - x >= 66.0 {
            region(
                ui,
                Rect::from_min_max(pos2(x + 8.0, rect.top()), rect.right_bottom()),
                Layout::left_to_right(Align::Center),
                |ui| theme::badge(ui, "Preview", theme::wait()),
            );
        }
        let tools = Rect::from_min_max(pos2(rect.right() - tools, rect.top()), rect.max);
        region(ui, tools, Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            self.workspace_tools(ui);
        });
    }

    fn workspace_tools(&mut self, ui: &mut Ui) {
        let command = if cfg!(target_os = "macos") {
            "⌘"
        } else {
            "Ctrl+"
        };
        let button = || {
            egui::Button::new("")
                .min_size(vec2(30.0, 34.0))
                .frame_when_inactive(false)
        };
        let ink = |response: &Response| {
            if hot(response) {
                theme::title()
            } else {
                theme::subtle()
            }
        };
        let (more, _) = theme::menu_button(button()).ui(ui, |ui| {
            ui.set_min_width(200.0);
            if ui
                .add(egui::Button::new("Search").shortcut_text(format!("{command}K")))
                .clicked()
            {
                ui.close();
                self.send(Event::Search);
            }
            for extension in Builtin::ALL {
                if ui.button(extension.title()).clicked() {
                    ui.close();
                    self.navigate(Action::Extension(extension));
                }
            }
            ui.separator();
            if ui
                .add(egui::Button::new("New session…").shortcut_text(format!("{command}N")))
                .clicked()
            {
                ui.close();
                self.navigate(Action::NewAgent);
            }
            if ui.button("Add project…").clicked() {
                ui.close();
                self.navigate(Action::NewProject);
            }
            ui.separator();
            ui.menu_button("Show projects", |ui| self.project_filters(ui));
        });
        Icon::MORE.paint(ui, more.rect.center(), 16.15, ink(&more));
        more.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Button, true, "Workspace actions")
        });
        more.on_hover_text("Workspace actions");
        let gear = ui.add(button());
        Icon::SETTINGS.paint(ui, gear.rect.center(), 16.15, ink(&gear));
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

    fn navigation(&mut self, ui: &mut Ui) {
        let favorites = self.settings.favorites().map(Nav::Favorite);
        let tabs = SidebarItem::ALL
            .into_iter()
            .filter(|item| !self.settings.is_hidden(*item))
            .map(Nav::Tab);
        for nav in std::iter::once(Nav::Dashboard).chain(favorites).chain(tabs) {
            let (label, tooltip) = match nav {
                Nav::Dashboard => (
                    "Dashboard",
                    dashboard_tooltip(self.model.working, &self.model.waiting_titles),
                ),
                Nav::Favorite(view) => (view.title(), view.description().to_owned()),
                Nav::Tab(item) => (
                    item.label(),
                    format!("{} — {}", item.label(), item.description()),
                ),
            };
            let selected = self.selected(nav);
            let response = self.nav_row(ui, nav, label, selected);
            if nav == Nav::Dashboard {
                ui.add_space(3.0);
            }
            response.widget_info(|| {
                egui::WidgetInfo::selected(egui::Role::Button, true, selected, label)
            });
            let response = response.on_hover_text(tooltip);
            if response.clicked() {
                self.navigate(match nav {
                    Nav::Dashboard => Action::Dashboard,
                    Nav::Favorite(view) => Action::Extension(view),
                    Nav::Tab(SidebarItem::Git) => Action::Git,
                    Nav::Tab(SidebarItem::Manager) => Action::Manager,
                });
            }
            if let Some((item, hidden)) = sidebar_items_menu(&response, self.settings) {
                self.send(Event::Hidden(item, hidden));
            }
        }
    }

    fn nav_row(&self, ui: &mut Ui, nav: Nav, label: &str, selected: bool) -> Response {
        let dashboard = nav == Nav::Dashboard;
        let (rect, response) = row(
            ui,
            if dashboard { 42.0 } else { NAV_HEIGHT },
            Sense::click(),
        );
        let hot = hot(&response);
        if selected {
            ui.painter().rect_filled(rect, 7, theme::select());
        } else if hot {
            ui.painter().rect_filled(rect, 7, theme::hover());
        }
        let (ink, icon_ink) = if selected {
            (theme::accent(), theme::accent())
        } else if hot {
            (theme::title(), theme::title())
        } else {
            (theme::body(), theme::subtle())
        };
        let center = rect.left_center() + vec2(20.5, 0.);
        match nav {
            Nav::Dashboard => Icon::DASHBOARD.paint(ui, center, 17.0, icon_ink),
            Nav::Favorite(_) => art::star(ui, center, 18.0, icon_ink, true),
            Nav::Tab(SidebarItem::Git) => Icon::BRANCH.paint(ui, center, 15.2, icon_ink),
            Nav::Tab(SidebarItem::Manager) => Icon::MANAGER.paint(ui, center, 16.15, icon_ink),
        }
        let mut title = rect;
        title.min.x += 40.0;
        title.max.x -= 12.0;
        let weight = if selected {
            Weight::Semibold
        } else {
            Weight::Medium
        };
        let font = theme::font(14.0, weight);
        if dashboard {
            let name = ui
                .painter()
                .layout_no_wrap(label.to_owned(), font.clone(), ink)
                .size()
                .x;
            title.max.x = dashboard_badges(
                ui,
                title,
                name,
                self.settings.dashboard_badge_size,
                self.model.working,
                self.model.waiting,
            ) - 8.0;
        }
        line(ui, title, label, font, ink);
        response
    }

    fn managers(&mut self, ui: &mut Ui) {
        let model = self.model;
        if self.settings.is_hidden(SidebarItem::Manager) || model.managers.is_empty() {
            return;
        }
        egui::ScrollArea::vertical()
            .id_salt("manager_sessions")
            .max_height((ui.available_height() * 0.3).max(66.0))
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                for session in &model.managers {
                    self.session(ui, session, 0, None);
                }
            });
    }

    fn heading(&mut self, ui: &mut Ui) {
        let (rect, _) = row(ui, 36.0, Sense::hover());
        let filter = self.model.layouts.project_filter;
        let add = Rect::from_center_size(
            pos2(rect.right() - 9.0 - 12.0, rect.center().y),
            vec2(24.0, 26.0),
        );
        let filter_button = add.translate(vec2(-26.0, 0.0));
        let label = Rect::from_min_max(
            pos2(rect.left() + 9.0, rect.top()),
            pos2(filter_button.left() - 4.0, rect.bottom()),
        );
        let mut title = theme::label_job(&format!("{} projects", filter.label()), theme::dim());
        title.wrap = egui::text::TextWrapping::truncate_at_width(label.width());
        let galley = ui.painter().layout_job(title);
        ui.painter().galley(
            pos2(label.left(), label.center().y - galley.size().y * 0.5),
            galley,
            theme::dim(),
        );

        let filters = ui.interact(
            filter_button,
            ui.scope_id().with("project_filters"),
            Sense::click(),
        );
        let open = egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&filters));
        if hot(&filters) || open {
            ui.painter().rect_filled(filter_button, 6, theme::hover());
        }
        // The accent says the list is not the usual one.
        let filtered = self.model.layouts.show_archived_sessions || filter != ProjectFilter::Active;
        let ink = if filtered {
            theme::accent()
        } else if hot(&filters) || open {
            theme::title()
        } else {
            theme::subtle()
        };
        Icon::FILTER.paint(ui, filter_button.center(), 16.15, ink);
        filters.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), "Filter projects")
        });
        theme::popup_menu(&filters).show(|ui| self.project_filters(ui));
        filters.on_hover_text("Filter projects and sessions");

        let response = ui.interact(add, ui.scope_id().with("add_project"), Sense::click());
        if hot(&response) {
            ui.painter().rect_filled(add, 6, theme::hover());
        }
        let ink = if hot(&response) {
            theme::title()
        } else {
            theme::subtle()
        };
        Icon::ADD.paint(ui, add.center(), 16.15, ink);
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), "Add project")
        });
        if response.on_hover_text("Add project").clicked() {
            self.navigate(Action::NewProject);
        }
    }

    fn project_filters(&mut self, ui: &mut Ui) {
        ui.set_min_width(165.0);
        ui.label(
            RichText::new("Show projects")
                .small()
                .color(theme::subtle()),
        );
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

    fn projects(&mut self, ui: &mut Ui) {
        let model = self.model;
        egui::ScrollArea::vertical()
            .id_salt("projects_and_sessions")
            .auto_shrink([false, false])
            .min_scrolled_height(0.0)
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                let note = |ui: &mut Ui, text: &str| {
                    ui.horizontal(|ui| {
                        ui.add_space(10.0);
                        ui.label(RichText::new(text).size(13.0).color(theme::subtle()));
                    });
                };
                if !model.has_projects {
                    ui.add_space(8.0);
                    note(ui, "No projects yet");
                    ui.horizontal(|ui| {
                        ui.add_space(10.0);
                        if ui.link("Add a project").clicked() {
                            self.navigate(Action::NewProject);
                        }
                    });
                } else if model.projects.iter().all(|p| p.project.miscellaneous) {
                    ui.add_space(8.0);
                    note(
                        ui,
                        &format!(
                            "No {} projects",
                            model.layouts.project_filter.label().to_lowercase()
                        ),
                    );
                    ui.horizontal(|ui| {
                        ui.add_space(10.0);
                        if ui.link("Show all projects").clicked() {
                            self.send(Event::Filter(ProjectFilter::All));
                        }
                    });
                    ui.add_space(8.0);
                }
                for rows in &model.projects {
                    if rows.project.miscellaneous {
                        let (rect, _) = row(ui, 30.0, Sense::hover());
                        let galley = ui
                            .painter()
                            .layout_job(theme::label_job("Miscellaneous", theme::dim()));
                        ui.painter().galley(
                            pos2(rect.left() + 10.0, rect.center().y - galley.size().y * 0.5),
                            galley,
                            theme::dim(),
                        );
                        self.sessions(ui, rows, None, 0);
                        continue;
                    }
                    self.project(ui, rows);
                }
                ui.add_space(12.0);
            });
    }

    fn project(&mut self, ui: &mut Ui, rows: &ProjectRows<'_>) {
        let project = rows.project;
        let on_page = rows.selected && self.model.active.is_none();
        let mut state = CollapsingState::load_with_default_open(
            ui.ctx(),
            self.tree_id.with(project.id),
            rows.selected,
        );
        let (rect, _) = row(ui, 39.0, Sense::hover());
        let hovered = ui.rect_contains_pointer(rect);
        // A todo held over its folded project unfolds it, to reach a session.
        // Let go on the project's own row, it starts a new one.
        if hovered && !state.is_open() && self.todo_from == Some(project.id) {
            state.set_open(true);
        }
        let toggle = Rect::from_min_size(
            pos2(rect.left() + 10.0, rect.center().y - 10.0),
            vec2(20.0, 20.0),
        );
        let slot = Rect::from_center_size(
            pos2(rect.right() - 10.0 - 8.0, rect.center().y),
            vec2(24.0, 26.0),
        );
        let name = Rect::from_min_max(
            pos2(toggle.right() + 9.0, rect.top() + 0.5),
            pos2(slot.left() - 2.0, rect.bottom() - 0.5),
        );
        let title = ui.interact(
            name,
            ui.scope_id().with(("project", project.id)),
            Sense::click(),
        );
        title.widget_info(|| {
            let mut label = project.name.clone();
            if rows.merge_step.is_some() {
                label.push_str(", merge in progress");
            }
            egui::WidgetInfo::selected(egui::Role::Button, true, rows.selected, label)
        });
        let surface = rect.shrink2(vec2(0.0, 2.0));
        // A todo dragged off the project's list starts a session when dropped here.
        crate::todo::project_row(ui, project.id, surface);
        if on_page {
            ui.painter().rect_filled(surface, 7, theme::select());
        } else if hot(&title) {
            ui.painter().rect_filled(surface, 7, theme::hover());
        }

        let hint = "Expand or collapse project sessions";
        let fold = ui.interact(toggle.expand(4.0), state.id(), Sense::click());
        if fold.clicked() {
            state.toggle(ui);
        }
        fold.widget_info(|| {
            egui::WidgetInfo::selected(egui::Role::Button, true, state.is_open(), hint)
        });
        let open = state.openness(ui.ctx());
        if hot(&fold) {
            ui.painter()
                .rect_filled(toggle.expand(3.0), 6, theme::hover());
        }
        let icon_ink = if hot(&fold) {
            theme::title()
        } else {
            theme::subtle()
        };
        match self.tree {
            ProjectTree::Classic => triangle(ui, toggle.center(), open, icon_ink),
            ProjectTree::Refined if open >= 0.5 => {
                Icon::FOLDER_OPEN.paint(ui, toggle.center(), 17.0, icon_ink)
            }
            ProjectTree::Refined => Icon::FOLDER.paint(ui, toggle.center(), 16.0, icon_ink),
        }
        fold.on_hover_text(hint);

        let mut text = name;
        if let Some(icon) = self.model.icons.and_then(|icons| icons.get(project.id)) {
            let place = Rect::from_center_size(
                pos2(text.left() + ICON * 0.5, rect.center().y),
                vec2(ICON, ICON),
            );
            let tint = if project.inactive { 130 } else { 255 };
            icon::paint(ui, icon, place, egui::Color32::from_white_alpha(tint));
            text.min.x += ICON + 8.0;
        }
        if rows.working_children > 0 {
            art::working(ui, pos2(text.right() - 6.5, rect.center().y), 11.9);
            text.max.x -= 13.0 + 6.0;
        }
        if rows.merge_step.is_some() {
            art::merging(ui, pos2(text.right() - 8.0, rect.center().y));
            text.max.x -= 16.0 + 6.0;
        }
        if project.inactive {
            text.max.x = ui
                .painter()
                .text(
                    text.right_center(),
                    Align2::RIGHT_CENTER,
                    "Inactive",
                    theme::mono_medium(11.0),
                    theme::dim(),
                )
                .left()
                - 6.0;
        }
        let ink = if on_page {
            theme::accent()
        } else if project.inactive {
            theme::subtle()
        } else {
            theme::title()
        };
        line(
            ui,
            text,
            &project.name,
            theme::font(14.0, Weight::Medium),
            ink,
        );
        self.project_action(title, rows);

        // The count gives way to the button that adds a session.
        let add = ui.interact(
            slot,
            ui.scope_id().with(("new_session", project.id)),
            Sense::click(),
        );
        if hovered || hot(&add) {
            if hot(&add) {
                ui.painter().rect_filled(slot, 6, theme::hover());
            }
            let ink = if hot(&add) {
                theme::title()
            } else {
                theme::subtle()
            };
            Icon::ADD.paint(ui, slot.center(), 16.15, ink);
        } else {
            ui.painter().text(
                slot.center(),
                Align2::CENTER_CENTER,
                rows.count,
                theme::mono_medium(12.0),
                theme::subtle(),
            );
        }
        add.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), "New session")
        });
        if add
            .on_hover_text(format!("New session in {}", project.name))
            .clicked()
        {
            self.send(Event::NewSession(project.id));
        }

        state.show_body_unindented(ui, |ui| {
            if rows.count == 0 && rows.runs.is_empty() {
                let label = if self.model.layouts.show_archived_sessions {
                    "No sessions yet"
                } else {
                    "No active sessions"
                };
                let (rect, _) = row(ui, 28.0, Sense::hover());
                ui.painter().text(
                    pos2(rect.left() + 43.0, rect.center().y),
                    Align2::LEFT_CENTER,
                    label,
                    theme::font(13.0, Weight::Regular),
                    theme::dim(),
                );
            }
            for run in rows.runs.iter().filter(|r| !r.past) {
                self.run_row(ui, rows, run);
            }
            self.sessions(ui, rows, None, 0);
            self.past_runs(ui, rows);
            ui.add_space(6.0);
        });
    }

    fn project_action(&mut self, response: Response, rows: &ProjectRows<'_>) {
        let project = rows.project;
        let mut hint = format!(
            "{}\n{}\n{} sessions · {} working",
            project.name,
            project.repository.display(),
            rows.count,
            rows.working_children
        );
        if let Some(step) = rows.merge_step {
            hint.push_str("\nMerge queue · ");
            hint.push_str(if step.is_empty() { "In progress" } else { step });
        }
        hint.push_str("\nOpen the project's page");
        let response = response.on_hover_text(hint);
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

    fn sessions(
        &mut self,
        ui: &mut Ui,
        rows: &ProjectRows<'_>,
        parent: Option<SessionId>,
        depth: usize,
    ) {
        let Some(sessions) = rows.children.get(&parent) else {
            return;
        };
        for session in sessions {
            self.session_branch(ui, rows, session, depth);
        }
    }

    fn session_branch(
        &mut self,
        ui: &mut Ui,
        rows: &ProjectRows<'_>,
        session: &Session,
        depth: usize,
    ) {
        let id = Some(session.id);
        if rows.children.contains_key(&id) {
            let mut state = CollapsingState::load_with_default_open(
                ui.ctx(),
                self.tree_id.with(("subsessions", session.id)),
                true,
            );
            self.session(ui, session, depth, Some(&mut state));
            state.show_body_unindented(ui, |ui| self.sessions(ui, rows, id, depth + 1));
        } else {
            self.session(ui, session, depth, None);
        }
    }

    /// One session's row. `branch` is the state of its subsessions, when it
    /// has any: the row then starts with the control that folds them.
    fn session(
        &mut self,
        ui: &mut Ui,
        session: &Session,
        depth: usize,
        branch: Option<&mut CollapsingState>,
    ) {
        let active = self.model.active == Some(session.id);
        let activity = &self.model.activity[&session.id];
        let member = self.model.members.get(&session.id);
        let display = if let Some(m) = member
            && (session.title.eq_ignore_ascii_case("agent")
                || session.title == m.node.session_title())
        {
            m.node.display_title()
        } else {
            std::borrow::Cow::Borrowed(session.title.as_str())
        };
        let (rect, _) = row(ui, if member.is_some() { 47. } else { 33. }, Sense::hover());
        let hovered = ui.rect_contains_pointer(rect);
        let column = Rect::from_min_size(
            pos2(rect.left() + 13.0 + 20.0 * depth as f32, rect.top()),
            vec2(21.0, rect.height()),
        );
        let link = Rect::from_min_max(
            pos2(column.right(), rect.top() + 1.0),
            pos2(rect.right(), rect.bottom() - 1.0),
        );
        let slot = Rect::from_center_size(
            pos2(link.right() - 5.0 - 12.0, link.center().y),
            vec2(24.0, 24.0),
        );
        match branch {
            Some(state) => {
                let hint = "Expand or collapse subsessions";
                let fold = ui.interact(
                    Rect::from_center_size(column.center(), vec2(20.0, 24.0)),
                    state.id(),
                    Sense::click(),
                );
                if fold.clicked() {
                    state.toggle(ui);
                }
                fold.widget_info(|| {
                    egui::WidgetInfo::selected(egui::Role::Button, true, state.is_open(), hint)
                });
                if hot(&fold) {
                    ui.painter().rect_filled(fold.rect, 6, theme::hover());
                }
                let ink = if hot(&fold) {
                    theme::title()
                } else {
                    theme::subtle()
                };
                match self.tree {
                    ProjectTree::Classic => {
                        triangle(ui, column.center(), state.openness(ui.ctx()), ink)
                    }
                    ProjectTree::Refined => Icon::FILES.paint(ui, column.center(), 13.6, ink),
                }
                fold.on_hover_text(hint);
            }
            None => {
                ui.painter().vline(
                    column.center().x,
                    column.y_range(),
                    egui::Stroke::new(1.0, theme::edge()),
                );
            }
        }
        // A todo dragged off the project's list can be dropped here.
        crate::todo::session_row(ui, session.id, link);
        let title = Rect::from_min_max(link.min, pos2(slot.left() - 2.0, link.bottom()));
        let response = ui.interact(
            title,
            ui.scope_id().with(("session", session.id)),
            Sense::click(),
        );
        let status_label = activity.status_label();
        response.widget_info(|| {
            egui::WidgetInfo::selected(
                egui::Role::Button,
                true,
                active,
                format!("{display}, {status_label}"),
            )
        });
        if active {
            ui.painter().rect_filled(link, 6, theme::select());
        } else if hot(&response) || hovered {
            ui.painter().rect_filled(link, 6, theme::hover());
        }
        let label = if session.is_archived() {
            session.status.label()
        } else if session.paused {
            "Paused"
        } else {
            ""
        };
        let mut text = title;
        text.min.x += 9.0;
        // A word takes the status slot and whatever more it needs.
        let worded = !label.is_empty() && link.width() > 150.0;
        if worded && !hovered {
            text.max.x = ui
                .painter()
                .text(
                    pos2(link.right() - 9.0, link.center().y),
                    Align2::RIGHT_CENTER,
                    label,
                    theme::mono_medium(11.0),
                    theme::dim(),
                )
                .left()
                - 7.0;
        }
        let ink = if active {
            theme::accent()
        } else if hot(&response) || hovered {
            theme::title()
        } else {
            theme::subtle()
        };
        let branch = session.worktree.as_ref().map_or("", |w| w.branch.as_str());
        if let Some(m) = member {
            let mut detail = m
                .node
                .preset
                .as_deref()
                .or_else(|| {
                    session
                        .model_options
                        .as_ref()
                        .and_then(|m| m.model.as_deref())
                })
                .unwrap_or(session.provider.label())
                .to_owned();
            if m.node.kind == forkyard_core::workflow::Kind::Worktree {
                detail = "Worktree".into();
            }
            if m.attempt > 1 {
                detail.push_str(&format!(" · Try {}", m.attempt));
            }
            if !branch.is_empty() {
                detail.push_str(" · ");
                detail.push_str(branch);
            }
            line(
                ui,
                text.translate(vec2(0., 9.)),
                &detail,
                theme::font(11., Weight::Regular),
                theme::dim(),
            );
            text = text.translate(vec2(0., -8.));
        }
        line(ui, text, &display, theme::font(13.0, Weight::Regular), ink);
        let response = response.on_hover_text(format!(
            "{}\n{} — {status_label}\n{}{}",
            display,
            if session.kind == SessionKind::Terminal {
                "Shell"
            } else {
                session.provider.label()
            },
            activity.detail,
            if member.is_some() && !branch.is_empty() {
                format!("\n{branch}")
            } else {
                String::new()
            }
        ));
        if response.double_clicked() {
            self.send(Event::Session(SessionAction::Rename(session.id)));
        } else if response.clicked() {
            self.navigate(Action::Session(session.id));
        }
        theme::context_menu(&response).show(|ui| self.session_menu(ui, session));

        // At rest the slot shows what the agent is doing; under the pointer,
        // the session's actions.
        // A child of its own: the button must not move the rows below it.
        let mut corner = ui.new_child(
            egui::UiBuilder::new()
                .id_salt(("session_actions", session.id))
                .max_rect(slot)
                .layout(Layout::centered_and_justified(egui::Direction::LeftToRight)),
        );
        corner.spacing_mut().interact_size.y = slot.height();
        corner.spacing_mut().button_padding = vec2(0.0, 0.0);
        let (actions, _) = theme::menu_button(
            egui::Button::new("")
                .min_size(slot.size())
                .frame_when_inactive(false),
        )
        .ui(&mut corner, |ui| self.session_menu(ui, session));
        let name = format!("Actions for {display}");
        actions.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &name));
        if hovered || actions.has_focus() {
            let ink = if hot(&actions) {
                theme::title()
            } else {
                theme::subtle()
            };
            Icon::MORE.paint(ui, slot.center(), 15.3, ink);
        } else if !worded {
            status(ui, slot.center(), activity);
        }
        actions.on_hover_text(name);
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

/// What is going on, at the right of Dashboard: how many agents work, in a
/// turning ring, and how many wait for the user, in a filled badge. Neither
/// is drawn at zero. Returns where they start. In a narrow sidebar the ring
/// gives way, so the row always keeps its `name`.
pub(crate) fn dashboard_badges(
    ui: &Ui,
    rect: Rect,
    name: f32,
    size: f32,
    working: usize,
    waiting: usize,
) -> f32 {
    const GAP: f32 = 6.0;
    let mut right = rect.right_center();
    if waiting > 0 {
        art::waiting_badge(ui, right, size, waiting);
        right.x -= art::badge_width(ui, size, waiting);
    }
    if working > 0 {
        let end = right - vec2(if waiting > 0 { GAP } else { 0.0 }, 0.0);
        let start = end.x - art::badge_width(ui, size, working);
        if waiting == 0 || start >= rect.left() + name + 8.0 {
            art::working_badge(ui, end, size, working);
            right.x = start;
        }
    }
    right.x
}

/// What the marks on Dashboard stand for, naming the sessions that wait.
pub(super) fn dashboard_tooltip(working: usize, waiting: &[&str]) -> String {
    const NAMED: usize = 5;
    let mut lines = vec![];
    if !waiting.is_empty() {
        lines.push(format!("{} waiting for you:", waiting.len()));
        lines.extend(waiting.iter().take(NAMED).map(|title| format!("• {title}")));
        if waiting.len() > NAMED {
            lines.push(format!("and {} more", waiting.len() - NAMED));
        }
    }
    if working > 0 {
        lines.push(format!("{working} working"));
    }
    if lines.is_empty() {
        lines.push("No agents working or waiting for you".into());
    }
    lines.join("\n")
}

fn status(ui: &Ui, center: Pos2, activity: &Activity) {
    if activity.working {
        art::working(ui, center, 12.75);
    } else if activity.waiting_for_user() {
        art::waiting(ui, center);
    } else if activity.lounging() {
        let blue = theme::lounge();
        ui.painter().circle(
            center,
            3.0,
            blue.gamma_multiply(0.16),
            egui::Stroke::new(1.0, blue.gamma_multiply(0.8)),
        );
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
        .add_enabled(project.is_user_project(), egui::Button::new("Rename…"))
        .on_disabled_hover_text("Forkyard names this project itself.")
        .clicked()
    {
        Event::RenameProject(id)
    } else if project.is_user_project() && ui.button("Change icon…").clicked() {
        Event::ProjectIcon(id)
    } else if ui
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
                    egui::Button::new(RichText::new("Delete project…").color(theme::red())),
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
        ui.label(
            RichText::new("Show in sidebar")
                .small()
                .color(theme::subtle()),
        );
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
