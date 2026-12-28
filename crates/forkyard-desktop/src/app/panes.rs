use crate::{
    agent::questions,
    session::management::{self, SessionAction},
    shared::{controller::Controller, theme},
};
use anyhow::Result;
use eframe::egui;
use egui_tiles::{Container, ContainerKind, Tile, TileId, Tree, UiResponse};
use forkyard_core::{Project, ProjectId, Session, SessionId, SessionKind, SessionRole, Workspace};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap},
    path::Path,
};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SessionPane {
    pub id: uuid::Uuid,
    pub session: SessionId,
    pub view: String,
    #[serde(default)]
    pub agent_view: AgentTab,
    #[serde(default)]
    pub terminal: Option<uuid::Uuid>,
    #[serde(default)]
    pub legacy_terminal_closed: bool,
    #[serde(skip)]
    pub reveal_terminal: bool,
    #[serde(default)]
    version: u8,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentTab {
    #[default]
    Chat,
    Terminal,
}
impl SessionPane {
    pub fn new(session: SessionId, view: &str) -> Self {
        Self {
            id: uuid::Uuid::new_v4(),
            session,
            view: if matches!(view, "chat" | "agent_terminal") {
                "agent"
            } else {
                view
            }
            .into(),
            agent_view: if view == "agent_terminal" {
                AgentTab::Terminal
            } else {
                AgentTab::Chat
            },
            version: 3,
            terminal: None,
            legacy_terminal_closed: false,
            reveal_terminal: false,
        }
    }
    pub fn terminal_id(&self) -> uuid::Uuid {
        self.terminal.unwrap_or(self.session)
    }
    fn duplicate(&self) -> Self {
        Self {
            id: uuid::Uuid::new_v4(),
            ..self.clone()
        }
    }
    fn migrate(&mut self, kind: SessionKind) {
        if self.version == 0 {
            if kind == SessionKind::Agent && self.view == "terminal" {
                self.view = "agent".into();
                self.agent_view = AgentTab::Terminal;
            } else if self.view == "chat" {
                self.view = if kind == SessionKind::Agent {
                    "agent"
                } else {
                    "terminal"
                }
                .into();
            }
            self.version = 1;
        }
    }
}

pub trait SessionView {
    fn key(&self) -> &'static str;
    fn title(&self) -> &'static str;
    fn toolbar(&mut self, _: &mut egui::Ui, _: &mut Controller, _: &mut SessionPane) {}
    fn menu(&mut self, _: &mut egui::Ui, _: &mut Controller, _: &mut SessionPane) {}
    fn ui(&mut self, ui: &mut egui::Ui, controller: &mut Controller, pane: &mut SessionPane);
}

/// The tabs a session can show.
pub struct ViewRegistry {
    views: BTreeMap<String, Box<dyn SessionView>>,
    git_status: crate::session::git::SessionGit,
}
impl ViewRegistry {
    pub fn new() -> Self {
        let mut registry = Self {
            views: BTreeMap::new(),
            git_status: Default::default(),
        };
        registry.register(crate::agent::AgentView::default());
        registry.register(crate::agent::questions::QuestionsView::default());
        registry.register(crate::terminal::TerminalView::default());
        registry.register(crate::todo::TodosView::default());
        registry.register(crate::changes::ChangesView::default());
        registry
    }
    fn register(&mut self, view: impl SessionView + 'static) {
        self.views.insert(view.key().into(), Box::new(view));
    }
}

pub enum PaneAction {
    Split(TileId, SessionPane, ContainerKind),
    Close(TileId),
}
pub struct PaneBehavior<'a> {
    pub controller: &'a mut Controller,
    pub registry: &'a mut ViewRegistry,
    pub actions: &'a mut Vec<PaneAction>,
    pub session_actions: &'a mut Vec<SessionAction>,
    pub has_splits: bool,
}

impl egui_tiles::Behavior<SessionPane> for PaneBehavior<'_> {
    fn tab_title_for_pane(&mut self, pane: &SessionPane) -> egui::WidgetText {
        self.registry
            .views
            .get(&pane.view)
            .map(|view| view.title())
            .unwrap_or("View")
            .into()
    }
    fn pane_ui(
        &mut self,
        ui: &mut egui::Ui,
        tile_id: TileId,
        pane: &mut SessionPane,
    ) -> UiResponse {
        let shell = self
            .controller
            .workspace
            .session(pane.session)
            .is_ok_and(|s| s.kind == SessionKind::Terminal);
        let terminals = self
            .controller
            .workspace
            .session_terminals(pane.session)
            .cloned()
            .collect::<Vec<_>>();
        if shell
            && pane.legacy_terminal_closed
            && pane.view == "terminal"
            && pane.terminal.is_none()
        {
            pane.view = "diff".into();
        }
        if pane.view == "terminal" {
            if pane.terminal.is_none() && !shell {
                pane.terminal = terminals.first().map(|tab| tab.id);
            }
            if pane
                .terminal
                .map_or(!shell, |id| !terminals.iter().any(|tab| tab.id == id))
            {
                pane.view = if shell { "diff" } else { "agent" }.into();
                pane.terminal = None;
            }
        }
        ui.push_id(pane.id, |ui| {
            self.registry.git_status.rpc = Some(self.controller.rpc());
            self.registry
                .git_status
                .panel(ui, &self.controller.workspace, pane.session, pane.id);
            tab_strip(ui, |ui| {
                let tabs_width = (ui.available_width() - 150.0).max(100.0);
                ui.allocate_ui_with_layout(
                    egui::vec2(tabs_width, TABS),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        egui::ScrollArea::horizontal()
                            .id_salt("session_tabs")
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                ui.spacing_mut().item_spacing.x = TAB_GAP;
                                // As tall as a tab from the start: a row that grows
                                // to fit one would push its tabs off the rule.
                                let row = egui::vec2(ui.available_size_before_wrap().x, TABS);
                                let across = egui::Layout::left_to_right(egui::Align::Center);
                                ui.allocate_ui_with_layout(row, across, |ui| {
                                    for (key, title) in [
                                        ("agent", "Agent"),
                                        ("questions", "Questions"),
                                        ("diff", "Changes"),
                                        ("todos", "Todos"),
                                    ] {
                                        if shell && key != "diff" {
                                            continue;
                                        }
                                        let pending = if key == "questions" {
                                            questions::pending_count(
                                                &self.controller.workspace,
                                                pane.session,
                                            ) + questions::native_count(
                                                self.controller,
                                                pane.session,
                                            )
                                        } else {
                                            0
                                        };
                                        let count = if key == "todos" {
                                            crate::todo::open_count(
                                                &self.controller.workspace,
                                                forkyard_core::TodoOwner::Session(pane.session),
                                            )
                                        } else {
                                            pending
                                        };
                                        let (response, _) = session_tab(
                                            ui,
                                            key,
                                            title,
                                            count,
                                            pane.view == key,
                                            false,
                                            pending > 0,
                                        );
                                        if response.clicked() {
                                            pane.view = key.into();
                                        }
                                    }
                                    // Existing standalone terminal sessions remain readable, but
                                    // all newly created shells are tabs owned by the selected session.
                                    if shell && !pane.legacy_terminal_closed {
                                        let (response, close) = session_tab(
                                            ui,
                                            "legacy_terminal",
                                            "Terminal",
                                            0,
                                            pane.view == "terminal" && pane.terminal.is_none(),
                                            true,
                                            false,
                                        );
                                        if response.clicked() {
                                            pane.view = "terminal".into();
                                            pane.terminal = None;
                                        }
                                        if close {
                                            match self.controller.stop_session(pane.session) {
                                                Ok(()) => {
                                                    pane.legacy_terminal_closed = true;
                                                    if pane.terminal.is_none() {
                                                        pane.view = "diff".into();
                                                    }
                                                }
                                                Err(error) => {
                                                    self.controller.notice =
                                                        Some(format!("{error:#}"))
                                                }
                                            }
                                        }
                                    }
                                    for tab in &terminals {
                                        let selected = pane.view == "terminal"
                                            && pane.terminal == Some(tab.id);
                                        let (response, close) = session_tab(
                                            ui, tab.id, &tab.title, 0, selected, true, false,
                                        );
                                        // A project command still going in this tab.
                                        let response = if tab.command.is_some()
                                            && self
                                                .controller
                                                .runtime
                                                .shells
                                                .get(&tab.id)
                                                .is_some_and(|shell| shell.is_running_command())
                                        {
                                            ui.painter().circle_filled(
                                                egui::pos2(
                                                    response.rect.left() + TAB_GAP / 2.0 - 7.0,
                                                    response.rect.center().y,
                                                ),
                                                2.5,
                                                theme::live(),
                                            );
                                            response
                                                .on_hover_text(format!("{} is running", tab.title))
                                        } else {
                                            response
                                        };
                                        if selected && pane.reveal_terminal {
                                            response.scroll_to_me(Some(egui::Align::Max));
                                        }
                                        if response.clicked() {
                                            pane.view = "terminal".into();
                                            pane.terminal = Some(tab.id);
                                        }
                                        if close {
                                            match self
                                                .controller
                                                .close_terminal(pane.session, tab.id)
                                            {
                                                Ok(()) if selected => {
                                                    pane.view =
                                                        if shell { "diff" } else { "agent" }.into();
                                                    pane.terminal = None;
                                                }
                                                Ok(()) => {}
                                                Err(error) => {
                                                    self.controller.notice =
                                                        Some(format!("{error:#}"))
                                                }
                                            }
                                        }
                                    }
                                    pane.reveal_terminal = false;
                                });
                            });
                    },
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let (more, _) = theme::menu_button(
                        egui::Button::new("")
                            .min_size(egui::vec2(30.0, 28.0))
                            .frame_when_inactive(false),
                    )
                    .ui(ui, |ui| {
                        ui.set_width(220.0);
                        if let Ok(session) = self.controller.workspace.session(pane.session) {
                            if let Some(action) = management::menu(ui, session, self.controller) {
                                self.session_actions.push(action);
                            }
                            ui.separator();
                        }
                        if let Ok(folders) = self.controller.workspace.working_folders(pane.session)
                            && !folders.is_empty()
                        {
                            ui.menu_button("Folder", |ui| {
                                ui.set_width(300.0);
                                for folder in &folders {
                                    let path = folder.display().to_string();
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(&path)
                                                .small()
                                                .color(theme::subtle()),
                                        )
                                        .truncate(),
                                    )
                                    .on_hover_text(&path);
                                    if ui.button("Copy folder path").clicked() {
                                        ui.ctx().copy_text(path);
                                        ui.close();
                                    }
                                }
                            });
                        }
                        if let Some(view) = self.registry.views.get_mut(&pane.view) {
                            view.menu(ui, self.controller, pane);
                        }
                        if self.has_splits && ui.button("Close this split").clicked() {
                            self.actions.push(PaneAction::Close(tile_id));
                            ui.close();
                        }
                        ui.menu_button("Split", |ui| {
                            if ui.button("Split right").clicked() {
                                self.actions.push(PaneAction::Split(
                                    tile_id,
                                    pane.duplicate(),
                                    ContainerKind::Horizontal,
                                ));
                                ui.close();
                            }
                            if ui.button("Split below").clicked() {
                                self.actions.push(PaneAction::Split(
                                    tile_id,
                                    pane.duplicate(),
                                    ContainerKind::Vertical,
                                ));
                                ui.close();
                            }
                        });
                    });
                    crate::shared::art::Icon::MORE.paint(
                        ui,
                        more.rect.center(),
                        16.15,
                        if more.hovered() {
                            theme::title()
                        } else {
                            theme::subtle()
                        },
                    );
                    more.widget_info(|| {
                        egui::WidgetInfo::labeled(
                            egui::Role::Button,
                            ui.is_enabled(),
                            "Session actions",
                        )
                    });
                    more.on_hover_text("Session actions");
                    if let Some(view) = self.registry.views.get_mut(&pane.view) {
                        view.toolbar(ui, self.controller, pane);
                    }
                });
            });
            let terminal = pane.view == "terminal"
                || (pane.view == "agent" && pane.agent_view == AgentTab::Terminal);
            // What is read lines up with the tabs. A terminal runs to the edge.
            let inset = if ui.available_width() >= 560.0 {
                32
            } else {
                12
            };
            egui::Frame::new()
                .inner_margin(if terminal {
                    egui::Margin::ZERO
                } else {
                    egui::Margin::symmetric(inset, 14)
                })
                .show(ui, |ui| {
                    if let Some(view) = self.registry.views.get_mut(&pane.view) {
                        view.ui(ui, self.controller, pane);
                    } else {
                        ui.label("This view is unavailable. Choose another view above.");
                    }
                });
        });
        UiResponse::None
    }
    fn gap_width(&self, _: &egui::Style) -> f32 {
        4.0
    }
    fn min_size(&self) -> f32 {
        220.0
    }
    fn simplification_options(&self) -> egui_tiles::SimplificationOptions {
        egui_tiles::SimplificationOptions::default()
    }
}

/// The height of a row of tabs, and the room between two of them.
const TABS: f32 = 48.0;
pub(crate) const TAB_GAP: f32 = 28.0;
/// The room between a tab's name and the count that follows it.
const COUNT_GAP: f32 = 6.0;

/// The row of tabs over a session or a project's page, with a rule under it.
/// `contents` are laid out left to right.
pub(crate) fn tab_strip(ui: &mut egui::Ui, contents: impl FnOnce(&mut egui::Ui)) {
    // A narrow split keeps its tabs close to the edge.
    let inset = if ui.available_width() >= 560.0 {
        32
    } else {
        12
    };
    let strip = egui::Frame::new()
        .fill(theme::canvas())
        .inner_margin(egui::Margin::symmetric(inset, 0))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.spacing_mut().item_spacing = egui::vec2(6.0, 2.0);
            ui.spacing_mut().button_padding = egui::vec2(7.0, 3.0);
            ui.spacing_mut().interact_size.y = 26.0;
            // The row is as tall as its tabs from the start, so they sit on the rule.
            ui.allocate_ui_with_layout(
                egui::vec2(ui.available_width(), TABS),
                egui::Layout::left_to_right(egui::Align::Center),
                contents,
            );
        })
        .response
        .rect;
    ui.painter().hline(
        strip.x_range(),
        strip.bottom() - 0.5,
        egui::Stroke::new(1.0, theme::edge()),
    );
}

/// One tab of a row of tabs. `count` is how many of something it holds,
/// which follows its name, more quietly, when there are any.
pub(crate) fn session_tab(
    ui: &mut egui::Ui,
    id: impl std::hash::Hash + std::fmt::Debug,
    label: &str,
    count: usize,
    selected: bool,
    closable: bool,
    attention: bool,
) -> (egui::Response, bool) {
    ui.push_id(id, |ui| {
        let color = if attention {
            theme::wait()
        } else if selected {
            theme::accent()
        } else {
            theme::subtle()
        };
        let font = theme::font(
            14.0,
            if selected {
                theme::Weight::Semibold
            } else {
                theme::Weight::Medium
            },
        );
        let galley = ui.painter().layout_no_wrap(label.into(), font, color);
        // What needs the user is counted in the colour that says so.
        let counted = (count > 0).then(|| {
            let color = if attention {
                theme::wait()
            } else {
                theme::dim()
            };
            let font = theme::font(14.0, theme::Weight::Medium);
            ui.painter().layout_no_wrap(count.to_string(), font, color)
        });
        let name_width = galley.size().x;
        let width = name_width
            + counted
                .as_ref()
                .map_or(0.0, |count| COUNT_GAP + count.size().x)
            + if closable { 22.0 } else { 0.0 };
        let (rect, _) = ui.allocate_exact_size(egui::vec2(width, TABS), egui::Sense::hover());
        let mut select_rect = rect;
        if closable {
            select_rect.max.x -= 22.0;
        }
        let response = ui.interact(
            // The room between two tabs belongs to them, half each.
            select_rect.expand2(egui::vec2(if closable { 0.0 } else { TAB_GAP / 2.0 }, 0.0)),
            ui.scope_id().with("select"),
            egui::Sense::click(),
        );
        let spoken = match count {
            0 => label.to_owned(),
            count => format!("{label} ({count})"),
        };
        response.widget_info(|| {
            egui::WidgetInfo::selected(egui::Role::Tab, ui.is_enabled(), selected, &spoken)
        });
        let color = if response.hovered() && !selected && !attention {
            theme::title()
        } else {
            color
        };
        if selected {
            ui.painter().hline(
                rect.left()..=rect.left() + name_width,
                rect.bottom() - 1.0,
                egui::Stroke::new(2.0, theme::yellow()),
            );
        }
        ui.painter().galley_with_override_text_color(
            egui::pos2(rect.left(), rect.center().y - galley.size().y / 2.0),
            galley,
            color,
        );
        if let Some(count) = counted {
            let at = egui::pos2(
                rect.left() + name_width + COUNT_GAP,
                rect.center().y - count.size().y / 2.0,
            );
            ui.painter().galley(at, count, theme::dim());
        }
        let close = if closable {
            let close_rect = egui::Rect::from_center_size(
                egui::pos2(rect.right() - 9.0, rect.center().y),
                egui::vec2(18.0, 24.0),
            );
            let close = ui
                .put(close_rect, egui::Button::new("×").frame(false))
                .on_hover_text(format!("Close {label}"));
            close.widget_info(|| {
                egui::WidgetInfo::labeled(
                    egui::Role::Button,
                    ui.is_enabled(),
                    format!("Close {label}"),
                )
            });
            close.clicked()
        } else {
            false
        };
        (response, close)
    })
    .inner
}

fn new_session_tree(session: SessionId, view: &str) -> Tree<SessionPane> {
    let mut tree = Tree::new_tabs(
        egui::Id::unique(("session", session)),
        vec![SessionPane::new(session, view)],
    );
    tree.simplify(&egui_tiles::SimplificationOptions::default());
    tree
}

// Version 2 was the experimental draggable view layout. Restore one button-based
// pane, retaining its visible view and the Agent chat/terminal preference.
fn restore_view_buttons(tree: &mut Tree<SessionPane>) {
    if tree
        .tiles
        .tiles()
        .any(|tile| matches!(tile, Tile::Pane(pane) if pane.version == 2))
    {
        let visible = tree.active_tiles();
        if let Some(mut pane) = visible
            .iter()
            .find_map(|id| tree.tiles.get_pane(id))
            .cloned()
        {
            if let Some(agent) = tree.tiles.tiles().find_map(|tile| match tile {
                Tile::Pane(pane) if pane.view == "agent" => Some(pane),
                _ => None,
            }) {
                pane.agent_view = agent.agent_view;
            }
            *tree = Tree::new_tabs(egui::Id::unique(("session", pane.session)), vec![pane]);
        }
    }
    for tile in tree.tiles.tiles_mut() {
        if let Tile::Pane(pane) = tile {
            pane.version = 3;
        }
    }
    tree.simplify(&egui_tiles::SimplificationOptions::default());
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectFilter {
    #[default]
    Active,
    Inactive,
    All,
}

impl ProjectFilter {
    pub fn label(self) -> &'static str {
        match self {
            Self::Active => "Active",
            Self::Inactive => "Inactive",
            Self::All => "All",
        }
    }

    pub fn includes(self, project: &forkyard_core::Project) -> bool {
        !project.manager
            && (project.miscellaneous
                || match self {
                    Self::Active => !project.inactive,
                    Self::Inactive => project.inactive,
                    Self::All => true,
                })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceView {
    #[default]
    Project,
    Dashboard,
    Git,
    Extension(super::extensions::Builtin),
    WorkflowRun(uuid::Uuid),
}

fn read_workspace_view<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<WorkspaceView, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Saved {
        View(WorkspaceView),
        Dashboard(bool),
    }
    Ok(match Saved::deserialize(deserializer)? {
        Saved::View(view) => view,
        Saved::Dashboard(true) => WorkspaceView::Dashboard,
        Saved::Dashboard(false) => WorkspaceView::Project,
    })
}

#[derive(Default, Serialize, Deserialize)]
pub struct PaneLayouts {
    // Read old project-wide layouts once, then save only session-scoped layouts.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    projects: HashMap<ProjectId, Tree<SessionPane>>,
    #[serde(default)]
    pub sessions: HashMap<SessionId, Tree<SessionPane>>,
    #[serde(default)]
    pub focused_sessions: HashMap<ProjectId, Option<SessionId>>,
    #[serde(default)]
    pub selected_project: Option<ProjectId>,
    #[serde(default, alias = "dashboard", deserialize_with = "read_workspace_view")]
    pub view: WorkspaceView,
    #[serde(default)]
    pub show_archived_sessions: bool,
    #[serde(default)]
    pub project_filter: ProjectFilter,
    #[serde(default)]
    pub git_project_filter: ProjectFilter,
    /// The sections of todo lists that are folded in this window.
    #[serde(default, skip_serializing_if = "std::collections::BTreeSet::is_empty")]
    pub folded_todo_sections: std::collections::BTreeSet<uuid::Uuid>,
}

impl PaneLayouts {
    pub fn sidebar_session_visible(&self, session: &Session) -> bool {
        !session.is_archived() || self.show_archived_sessions
    }

    pub fn sidebar_project_sessions<'a>(
        &self,
        project: &Project,
        sessions: &'a [Session],
    ) -> Option<Vec<&'a Session>> {
        let mut rows: Vec<_> = sessions
            .iter()
            .filter(|s| {
                s.project_id == project.id
                    && s.role != SessionRole::Coordinator
                    && self.sidebar_session_visible(s)
            })
            .collect();
        if project.miscellaneous && rows.is_empty() {
            return None;
        }
        rows.sort_by_key(|s| (s.is_archived(), s.paused));
        Some(rows)
    }

    pub fn active_session(&self, project: ProjectId) -> Option<SessionId> {
        self.focused_sessions
            .get(&project)
            .copied()
            .flatten()
            .filter(|session| {
                self.sessions
                    .get(session)
                    .is_some_and(|tree| !tree.is_empty())
            })
    }

    pub fn migrate(&mut self, workspace: &Workspace) {
        for (project, tree) in std::mem::take(&mut self.projects) {
            let visible = tree
                .active_tiles()
                .into_iter()
                .filter_map(|id| match tree.tiles.get(id) {
                    Some(Tile::Pane(pane)) => Some(pane.session),
                    _ => None,
                })
                .collect::<Vec<_>>();
            let selected = self
                .focused_sessions
                .get(&project)
                .copied()
                .flatten()
                .filter(|session| visible.contains(session))
                .or_else(|| visible.first().copied());
            self.focused_sessions.insert(project, selected);
            for session in tree.tiles.iter().filter_map(|(_, tile)| match tile {
                Tile::Pane(pane) => Some(pane.session),
                _ => None,
            }) {
                self.sessions.entry(session).or_insert_with(|| {
                    let mut isolated = tree.clone();
                    let removed = isolated
                        .tiles
                        .iter()
                        .filter_map(|(id, tile)| {
                            matches!(tile, Tile::Pane(pane) if pane.session != session)
                                .then_some(*id)
                        })
                        .collect::<Vec<_>>();
                    for id in removed {
                        isolated.remove_recursively(id);
                    }
                    isolated.simplify(&Default::default());
                    match isolated.root {
                        Some(root) => {
                            Tree::new(egui::Id::unique(("session", session)), root, isolated.tiles)
                        }
                        None => Tree::empty(egui::Id::unique(("session", session))),
                    }
                });
            }
        }
        self.sessions.retain(|id, tree| {
            let Ok(session) = workspace.session(*id) else {
                return false;
            };
            if session.status == forkyard_core::SessionStatus::Archived {
                return false;
            }
            for (_, tile) in tree.tiles.iter_mut() {
                if let Tile::Pane(pane) = tile {
                    pane.migrate(session.kind);
                }
            }
            restore_view_buttons(tree);
            !tree.is_empty()
        });
        let selected = self
            .selected_project
            .and_then(|project| self.active_session(project));
        for (previous, focused) in std::mem::take(&mut self.focused_sessions) {
            if let Some(id) = focused
                && self.sessions.contains_key(&id)
                && let Ok(session) = workspace.session(id)
            {
                self.focused_sessions
                    .entry(session.project_id)
                    .or_insert(Some(id));
                if self.selected_project == Some(previous) && selected == Some(id) {
                    self.selected_project = Some(session.project_id);
                }
            }
        }
        if let Some(id) = selected
            && let Ok(session) = workspace.session(id)
        {
            self.focused_sessions.insert(session.project_id, Some(id));
        }
    }

    /// Show the project itself. Its sessions keep their layouts for when one
    /// is opened again.
    pub fn open_project_page(&mut self, project: ProjectId) {
        self.focused_sessions.insert(project, None);
    }

    pub fn close_session(&mut self, session: SessionId) {
        self.focused_sessions
            .retain(|_, focused| *focused != Some(session));
        self.sessions.remove(&session);
    }

    pub fn open(&mut self, project: ProjectId, session: SessionId, view: &str) {
        self.focused_sessions.insert(project, Some(session));
        let tree = self
            .sessions
            .entry(session)
            .or_insert_with(|| new_session_tree(session, view));
        if tree.is_empty() {
            *tree = new_session_tree(session, view);
        }
    }

    pub fn focus_terminal(&mut self, project: ProjectId, session: SessionId, terminal: uuid::Uuid) {
        self.open(project, session, "agent_terminal");
        let tree = self.sessions.get_mut(&session).expect("Opened session");
        if let Some(id) = tree
            .active_tiles()
            .into_iter()
            .find(|id| tree.tiles.get_pane(id).is_some())
            && let Some(Tile::Pane(pane)) = tree.tiles.get_mut(id)
        {
            pane.view = "terminal".into();
            pane.terminal = Some(terminal);
            pane.reveal_terminal = true;
        }
    }

    pub fn focus_agent_terminal(&mut self, project: ProjectId, session: SessionId) {
        self.open(project, session, "agent_terminal");
        let tree = self.sessions.get_mut(&session).expect("Opened session");
        if let Some(id) = tree
            .active_tiles()
            .into_iter()
            .find(|id| tree.tiles.get_pane(id).is_some())
            && let Some(Tile::Pane(pane)) = tree.tiles.get_mut(id)
        {
            pane.view = "agent".into();
            pane.agent_view = AgentTab::Terminal;
        }
    }

    pub fn apply(&mut self, project: ProjectId, action: PaneAction) {
        let Some(session) = self.active_session(project) else {
            return;
        };
        let Some(tree) = self.sessions.get_mut(&session) else {
            return;
        };
        match action {
            PaneAction::Close(id) => {
                if tree
                    .tiles
                    .tiles()
                    .filter(|tile| matches!(tile, Tile::Pane(_)))
                    .count()
                    > 1
                {
                    tree.remove_recursively(id);
                    tree.simplify(&egui_tiles::SimplificationOptions::default());
                }
            }
            PaneAction::Split(id, pane, kind) => {
                let Some(original) = tree.tiles.remove(id) else {
                    return;
                };
                let original = tree.tiles.insert_new(original);
                let duplicate = tree.tiles.insert_pane(pane);
                tree.tiles.insert(
                    id,
                    Tile::Container(Container::new(kind, vec![original, duplicate])),
                );
            }
        }
    }

    pub fn load(path: &Path) -> Result<Self> {
        match std::fs::read(path) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let pending = path.with_extension("tmp");
        std::fs::write(&pending, serde_json::to_vec(self)?)?;
        std::fs::rename(pending, path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn visible_views(tree: &Tree<SessionPane>) -> Vec<&str> {
        tree.active_tiles()
            .into_iter()
            .filter_map(|id| tree.tiles.get_pane(&id).map(|pane| pane.view.as_str()))
            .collect()
    }

    fn pane_id(tree: &Tree<SessionPane>, view: &str) -> TileId {
        tree.tiles
            .iter()
            .find_map(|(id, tile)| {
                matches!(tile, Tile::Pane(pane) if pane.view == view).then_some(*id)
            })
            .unwrap()
    }
    #[test]
    fn manager_migration_moves_saved_views_and_focus_out_of_the_old_project() {
        let mut workspace = Workspace::default();
        let project = workspace
            .add_project("Project", "/tmp/project".into(), "")
            .unwrap();
        let manager = workspace
            .add_project("Manager", "/tmp/manager".into(), "")
            .unwrap();
        let session = workspace
            .create_session(
                project,
                "Manager",
                "",
                forkyard_core::Provider::Codex,
                forkyard_core::SessionRole::Coordinator,
            )
            .unwrap();
        let mut layouts = PaneLayouts {
            selected_project: Some(project),
            ..Default::default()
        };
        layouts.open(project, session, "agent_terminal");
        let original = layouts.sessions[&session]
            .tiles
            .iter()
            .find_map(|(_, tile)| {
                if let Tile::Pane(pane) = tile {
                    Some(pane.clone())
                } else {
                    None
                }
            })
            .unwrap();
        workspace.session_mut(session).unwrap().project_id = manager;
        layouts.migrate(&workspace);
        assert_eq!(layouts.active_session(project), None);
        assert_eq!(layouts.selected_project, Some(manager));
        assert_eq!(layouts.active_session(manager), Some(session));
        assert!(
            layouts.sessions[&session]
                .tiles
                .iter()
                .any(|(_, tile)| matches!(tile, Tile::Pane(pane) if *pane == original))
        );
        layouts.migrate(&workspace);
        assert_eq!(
            layouts.sessions[&session]
                .tiles
                .iter()
                .filter(|(_, tile)| matches!(tile, Tile::Pane(_)))
                .count(),
            1
        );
    }

    #[test]
    fn project_filters_restore_and_keep_miscellaneous_visible() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("panes.json");
        std::fs::write(&path, r#"{"projects":{}}"#).unwrap();
        let mut layouts = PaneLayouts::load(&path).unwrap();
        assert_eq!(layouts.project_filter, ProjectFilter::Active);
        assert_eq!(layouts.git_project_filter, ProjectFilter::Active);
        layouts.git_project_filter = ProjectFilter::Inactive;
        let mut workspace = Workspace::default();
        workspace
            .add_project("Project", directory.path().into(), "")
            .unwrap();
        let project = &mut workspace.projects[0];
        for filter in [
            ProjectFilter::Active,
            ProjectFilter::Inactive,
            ProjectFilter::All,
        ] {
            layouts.project_filter = filter;
            layouts.save(&path).unwrap();
            let saved = PaneLayouts::load(&path).unwrap();
            assert_eq!(saved.git_project_filter, ProjectFilter::Inactive);
            let restored = saved.project_filter;
            assert_eq!(restored, filter);
            project.manager = false;
            project.miscellaneous = false;
            project.inactive = false;
            assert_eq!(
                restored.includes(project),
                filter != ProjectFilter::Inactive
            );
            project.inactive = true;
            assert_eq!(restored.includes(project), filter != ProjectFilter::Active);
            project.miscellaneous = true;
            assert!(restored.includes(project));
            project.miscellaneous = false;
            project.manager = true;
            for inactive in [false, true] {
                project.inactive = inactive;
                assert!(!restored.includes(project));
            }
        }
    }

    #[test]
    fn miscellaneous_section_requires_a_visible_session() {
        let mut workspace = Workspace::default();
        let id = workspace
            .add_project("Project", std::env::temp_dir(), "")
            .unwrap();
        let row_count = |layouts: &PaneLayouts, workspace: &Workspace| {
            layouts
                .sidebar_project_sessions(&workspace.projects[0], &workspace.sessions)
                .map(|rows| rows.len())
        };
        let layouts = PaneLayouts::default();
        assert_eq!(row_count(&layouts, &workspace), Some(0));
        workspace.projects[0].miscellaneous = true;
        assert_eq!(row_count(&layouts, &workspace), None);

        let worker = workspace
            .create_session(
                id,
                "Session",
                "",
                forkyard_core::Provider::Codex,
                SessionRole::Worker,
            )
            .unwrap();
        assert_eq!(row_count(&layouts, &workspace), Some(1));
        workspace.session_mut(worker).unwrap().status = forkyard_core::SessionStatus::Archived;
        assert_eq!(row_count(&layouts, &workspace), None);
        let shown = PaneLayouts {
            show_archived_sessions: true,
            ..Default::default()
        };
        assert_eq!(row_count(&shown, &workspace), Some(1));
    }

    #[test]
    fn switching_sessions_restores_each_view_without_exposing_other_sessions() {
        let project = uuid::Uuid::new_v4();
        let first = uuid::Uuid::new_v4();
        let second = uuid::Uuid::new_v4();
        let mut layouts = PaneLayouts::default();
        assert_eq!(layouts.active_session(project), None);
        layouts.open(project, first, "questions");
        layouts.open(project, second, "terminal");
        assert_eq!(layouts.active_session(project), Some(second));
        layouts.open(project, first, "agent");
        assert_eq!(layouts.active_session(project), Some(first));
        let mut restored: PaneLayouts =
            serde_json::from_slice(&serde_json::to_vec(&layouts).unwrap()).unwrap();
        assert_eq!(restored.active_session(project), Some(first));
        for (session, expected_view) in [(first, "questions"), (second, "terminal")] {
            restored.open(project, session, "agent");
            let tree = restored.sessions.get_mut(&session).unwrap();
            tree.simplify(&egui_tiles::SimplificationOptions::default());
            assert_eq!(visible_views(tree), vec![expected_view]);
            assert!(tree.tiles.tiles().all(|tile| match tile {
                Tile::Pane(pane) => pane.session == session,
                _ => true,
            }));
        }
        restored.close_session(second);
        assert_eq!(restored.active_session(project), None);
        assert!(restored.sessions.contains_key(&first));
    }

    #[test]
    fn legacy_project_tabs_and_mixed_splits_migrate_to_isolated_session_layouts() {
        let mut workspace = Workspace::default();
        let project = workspace
            .add_project("Project", "/tmp/project".into(), "")
            .unwrap();
        let mut create = |title| {
            workspace
                .create_session(
                    project,
                    title,
                    "",
                    forkyard_core::Provider::Codex,
                    forkyard_core::SessionRole::Worker,
                )
                .unwrap()
        };
        let first = create("First");
        let second = create("Second");
        let third = create("Hidden tab");
        let mut tiles = egui_tiles::Tiles::default();
        let questions = SessionPane::new(first, "questions");
        let terminal = SessionPane::new(first, "terminal");
        let questions_id = tiles.insert_pane(questions.clone());
        let terminal_id = tiles.insert_pane(terminal.clone());
        let second_id = tiles.insert_pane(SessionPane::new(second, "agent_terminal"));
        let third_id = tiles.insert_pane(SessionPane::new(third, "diff"));
        let split = tiles.insert_horizontal_tile(vec![questions_id, terminal_id, second_id]);
        let root = tiles.insert_tab_tile(vec![split, third_id]);
        for tile in tiles.tiles_mut() {
            if let Tile::Pane(pane) = tile {
                pane.version = 1;
            }
        }
        let tree = Tree::new(egui::Id::unique("legacy"), root, tiles);
        let mut layouts = PaneLayouts::default();
        layouts.projects.insert(project, tree);
        layouts.selected_project = Some(project);
        layouts.focused_sessions.insert(project, Some(second));
        let mut layouts: PaneLayouts =
            serde_json::from_slice(&serde_json::to_vec(&layouts).unwrap()).unwrap();
        layouts.migrate(&workspace);
        assert_eq!(layouts.active_session(project), Some(second));
        assert!(layouts.projects.is_empty());
        assert_eq!(layouts.sessions.len(), 3);
        for (session, tree) in &layouts.sessions {
            assert!(tree.tiles.iter().all(|(_, tile)| match tile {
                Tile::Pane(pane) => pane.session == *session,
                _ => true,
            }));
        }
        let first_tree = &layouts.sessions[&first];
        assert!(matches!(
            first_tree.tiles.get(first_tree.root.unwrap()),
            Some(Tile::Container(Container::Linear(_)))
        ));
        let panes = first_tree
            .tiles
            .iter()
            .filter_map(|(_, tile)| match tile {
                Tile::Pane(pane) => Some(pane),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(panes.len(), 2);
        assert!(panes.contains(&&questions));
        assert!(panes.contains(&&terminal));
        let before = serde_json::to_value(&layouts).unwrap();
        assert!(before.get("projects").is_none());
        layouts.migrate(&workspace);
        assert_eq!(serde_json::to_value(&layouts).unwrap(), before);
    }

    #[test]
    fn questions_button_and_shortcut_switch_the_same_pane() {
        let directory = tempfile::tempdir().unwrap();
        let mut workspace = Workspace::default();
        let project = workspace
            .add_project("Project", directory.path().into(), "")
            .unwrap();
        let session = workspace
            .create_session(
                project,
                "Builder",
                "",
                forkyard_core::Provider::Codex,
                forkyard_core::SessionRole::Worker,
            )
            .unwrap();
        workspace
            .ask_user(session, "Which approach?".into())
            .unwrap();
        forkyard_core::Store::new(directory.path().join("workspace.json"))
            .save(&workspace)
            .unwrap();
        let _host =
            forkyard_session_host::HostThread::start(directory.path(), Default::default()).unwrap();
        let server = forkyard_backend::server::Server::bind(
            directory.path(),
            &std::env::current_exe().unwrap(),
        )
        .unwrap();
        let endpoint = server.endpoint.clone();
        let control = forkyard_protocol::service::ServiceControl::default();
        let worker_control = control.clone();
        let worker = std::thread::spawn(move || server.run(worker_control));
        let mut controller = Controller::connect(
            directory.path().into(),
            endpoint,
            std::sync::Arc::new(|| {}),
        )
        .unwrap();
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let mut registry = ViewRegistry::new();
        let mut layouts = PaneLayouts::default();
        layouts.open(project, session, "agent_terminal");
        let mut draw = |layouts: &mut PaneLayouts, controller: &mut Controller, events| {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(900.0, 640.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        let mut actions = vec![];
                        let mut behavior = PaneBehavior {
                            controller,
                            registry: &mut registry,
                            actions: &mut actions,
                            session_actions: &mut vec![],
                            has_splits: false,
                        };
                        layouts
                            .sessions
                            .get_mut(&session)
                            .unwrap()
                            .ui(&mut behavior, ui);
                        for action in actions {
                            layouts.apply(project, action);
                        }
                    });
                },
            );
            output.textures_delta.clear();
            output
        };
        let label = |output: &egui::FullOutput, expected: &str| {
            output.shapes.iter().find_map(|shape| {
                if let egui::Shape::Text(text) = &shape.shape
                    && text.galley.text() == expected
                {
                    Some(text.pos + text.galley.size() * 0.5)
                } else {
                    None
                }
            })
        };
        // A tab's name with a count just after it. Returns where the name is.
        let counted = |output: &egui::FullOutput, name: &str, count: &str| {
            let name = label(output, name)?;
            output.shapes.iter().find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == count => {
                    let at = text.pos + text.galley.size() * 0.5;
                    let after = at.x - name.x;
                    ((at.y - name.y).abs() < 4.0 && after > 0.0 && after < 80.0).then_some(name)
                }
                _ => None,
            })
        };
        let click = |pos| {
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ]
        };
        for _ in 0..2 {
            draw(&mut layouts, &mut controller, vec![]);
        }
        let output = draw(&mut layouts, &mut controller, vec![]);
        let questions =
            counted(&output, "Questions", "1").expect("Session question count on its tab");
        assert!(
            !controller.runtime.shells.contains_key(&session),
            "Hidden Terminal must not start a shell"
        );
        draw(&mut layouts, &mut controller, click(questions));
        assert_eq!(
            visible_views(&layouts.sessions[&session]),
            vec!["questions"]
        );
        let output = draw(&mut layouts, &mut controller, vec![]);
        assert!(label(&output, "Needs reply (1)").is_some());
        let agent = label(&output, "Agent").unwrap();
        draw(&mut layouts, &mut controller, click(agent));
        assert_eq!(visible_views(&layouts.sessions[&session]), vec!["agent"]);
        // The in-conversation shortcut switches the same pane to Questions.
        let output = draw(&mut layouts, &mut controller, vec![]);
        draw(
            &mut layouts,
            &mut controller,
            click(label(&output, "Answer questions (1)").unwrap()),
        );
        assert_eq!(
            visible_views(&layouts.sessions[&session]),
            vec!["questions"]
        );
        let agent_id = pane_id(&layouts.sessions[&session], "questions");
        assert_eq!(
            layouts.sessions[&session]
                .tiles
                .get_pane(&agent_id)
                .unwrap()
                .agent_view,
            AgentTab::Terminal
        );
        assert!(!controller.runtime.is_running(session));

        let mut restored: PaneLayouts =
            serde_json::from_slice(&serde_json::to_vec(&layouts).unwrap()).unwrap();
        restored.migrate(&controller.workspace);
        assert_eq!(
            visible_views(&restored.sessions[&session]),
            vec!["questions"]
        );
        assert!(matches!(
            restored.sessions[&session]
                .tiles
                .get(restored.sessions[&session].root.unwrap()),
            Some(Tile::Pane(_))
        ));
        let session_count = controller.workspace.sessions.len();
        let first = controller.new_terminal(session).unwrap();
        let second = controller.new_terminal(session).unwrap();
        layouts.focus_terminal(project, session, second);
        for _ in 0..2 {
            draw(&mut layouts, &mut controller, vec![]);
        }
        let output = draw(&mut layouts, &mut controller, vec![]);
        assert!(counted(&output, "Questions", "1").is_some());
        let labels = [
            "Agent",
            "Questions",
            "Changes",
            "Todos",
            "Terminal 1",
            "Terminal 2",
        ];
        let positions =
            labels.map(|name| label(&output, name).unwrap_or_else(|| panic!("Missing tab {name}")));
        assert!(positions.windows(2).all(|pair| pair[0].x < pair[1].x));
        assert_eq!(controller.workspace.sessions.len(), session_count);
        let close_first = label(&output, "×").expect("Terminal close button");
        draw(&mut layouts, &mut controller, click(close_first));
        assert!(
            !controller
                .workspace
                .session_terminals(session)
                .any(|tab| tab.id == first)
        );
        assert!(controller.runtime.shells[&second].is_alive());
        let tree = &layouts.sessions[&session];
        assert_eq!(
            tree.tiles.get_pane(&tree.root.unwrap()).unwrap().terminal,
            Some(second)
        );
        let encoded = serde_json::to_value(&layouts).unwrap();
        let mut saved: PaneLayouts = serde_json::from_value(encoded).unwrap();
        saved.migrate(&controller.workspace);
        let tree = &saved.sessions[&session];
        assert_eq!(
            tree.tiles.get_pane(&tree.root.unwrap()).unwrap().terminal,
            Some(second)
        );
        let output = draw(&mut layouts, &mut controller, vec![]);
        draw(
            &mut layouts,
            &mut controller,
            click(label(&output, "×").unwrap()),
        );
        let output = draw(&mut layouts, &mut controller, vec![]);
        for name in ["Agent", "Questions", "Changes", "Todos"] {
            assert!(label(&output, name).is_some());
        }
        assert!(label(&output, "×").is_none());
        assert_eq!(visible_views(&layouts.sessions[&session]), vec!["agent"]);
        // The tab counts the session's unfinished todos, and opens its list.
        for (kind, title) in [
            (forkyard_core::TodoKind::Todo, "Write the tests"),
            (forkyard_core::TodoKind::Note, "Uses egui"),
        ] {
            controller
                .add_todo(
                    forkyard_core::TodoOwner::Session(session),
                    kind,
                    title,
                    "",
                    vec![],
                )
                .unwrap();
        }
        let output = draw(&mut layouts, &mut controller, vec![]);
        let todos = counted(&output, "Todos", "1").expect("Open todo count on the tab");
        draw(&mut layouts, &mut controller, click(todos));
        assert_eq!(visible_views(&layouts.sessions[&session]), vec!["todos"]);
        let output = draw(&mut layouts, &mut controller, vec![]);
        assert!(label(&output, "Write the tests").is_some());
        assert!(label(&output, "Uses egui").is_some());
        controller.workspace.session_mut(session).unwrap().kind = SessionKind::Terminal;
        layouts.close_session(session);
        layouts.open(project, session, "terminal");
        let output = draw(&mut layouts, &mut controller, vec![]);
        assert!(label(&output, "Questions").is_none());
        assert!(label(&output, "Todos").is_none());
        control
            .stop
            .store(true, std::sync::atomic::Ordering::Release);
        worker.join().unwrap().unwrap();
    }

    #[test]
    fn opening_a_project_page_keeps_session_layouts_and_survives_restart() {
        let project = uuid::Uuid::new_v4();
        let session = uuid::Uuid::new_v4();
        let mut layouts = PaneLayouts::default();
        layouts.open(project, session, "agent_terminal");
        assert_eq!(layouts.active_session(project), Some(session));
        layouts.open_project_page(project);
        assert_eq!(layouts.active_session(project), None);
        let restored: PaneLayouts =
            serde_json::from_slice(&serde_json::to_vec(&layouts).unwrap()).unwrap();
        assert_eq!(restored.active_session(project), None);
        assert!(restored.sessions.contains_key(&session));
        layouts.open(project, session, "chat");
        assert_eq!(layouts.active_session(project), Some(session));
        assert_eq!(
            visible_views(&layouts.sessions[&session]),
            vec!["agent"],
            "Reopening the session shows the view it was left on"
        );
    }

    #[test]
    fn dashboard_navigation_reuses_panes_and_survives_restart() {
        let project = uuid::Uuid::new_v4();
        let session = uuid::Uuid::new_v4();
        let mut layouts = PaneLayouts::default();
        layouts.open(project, session, "chat");
        layouts.selected_project = Some(project);
        layouts.view = WorkspaceView::Dashboard;
        let mut restored: PaneLayouts =
            serde_json::from_slice(&serde_json::to_vec(&layouts).unwrap()).unwrap();
        assert_eq!(restored.view, WorkspaceView::Dashboard);
        assert_eq!(restored.selected_project, Some(project));
        restored.focus_agent_terminal(project, session);
        restored.focus_agent_terminal(project, session);
        let panes = restored.sessions[&session]
            .tiles
            .iter()
            .filter_map(|(_, tile)| match tile {
                Tile::Pane(pane) => Some(pane),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(panes.len(), 1);
        let agent = panes.iter().find(|pane| pane.view == "agent").unwrap();
        assert_eq!(agent.agent_view, AgentTab::Terminal);
        assert_eq!(visible_views(&restored.sessions[&session]), vec!["agent"]);
        let older: PaneLayouts = serde_json::from_value(
            serde_json::json!({"projects": {}, "selected_project": project}),
        )
        .unwrap();
        assert_eq!(older.view, WorkspaceView::Project);
        let legacy: PaneLayouts =
            serde_json::from_value(serde_json::json!({"dashboard": true})).unwrap();
        assert_eq!(legacy.view, WorkspaceView::Dashboard);
        restored.view = WorkspaceView::Git;
        let git: PaneLayouts =
            serde_json::from_value(serde_json::to_value(&restored).unwrap()).unwrap();
        assert_eq!(git.view, WorkspaceView::Git);
        let extension = WorkspaceView::Extension(crate::app::extensions::Builtin::ProjectOverview);
        restored.view = extension;
        let reopened: PaneLayouts =
            serde_json::from_value(serde_json::to_value(restored).unwrap()).unwrap();
        assert_eq!(reopened.view, extension);
        assert_eq!(reopened.selected_project, Some(project));
        assert_eq!(visible_views(&reopened.sessions[&session]), vec!["agent"]);
    }
    #[test]
    fn closing_a_session_removes_all_its_split_panes_and_keeps_other_sessions() {
        let project = uuid::Uuid::new_v4();
        let removed = uuid::Uuid::new_v4();
        let retained = uuid::Uuid::new_v4();
        let mut layouts = PaneLayouts::default();
        layouts.open(project, removed, "chat");
        let id = layouts.sessions[&removed]
            .tiles
            .iter()
            .find_map(|(id, tile)| matches!(tile, Tile::Pane(_)).then_some(*id))
            .unwrap();
        layouts.apply(
            project,
            PaneAction::Split(
                id,
                SessionPane::new(removed, "terminal"),
                ContainerKind::Horizontal,
            ),
        );
        layouts.open(project, retained, "terminal");
        layouts.close_session(removed);
        let tree = &layouts.sessions[&retained];
        let panes = tree
            .tiles
            .iter()
            .filter_map(|(_, tile)| match tile {
                Tile::Pane(pane) => Some(pane.session),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(panes, vec![retained]);
        assert!(!tree.is_empty());
        layouts.close_session(retained);
        assert!(layouts.sessions.is_empty());
    }

    #[test]
    fn loading_an_old_layout_drops_deleted_and_archived_sessions() {
        let mut state = Workspace::default();
        let project = state
            .add_project("Project", std::env::temp_dir(), "")
            .unwrap();
        let archived = state
            .create_session(
                project,
                "Archived",
                "",
                forkyard_core::Provider::Codex,
                forkyard_core::SessionRole::Worker,
            )
            .unwrap();
        state.archive_session(archived).unwrap();
        let mut layouts = PaneLayouts::default();
        layouts.projects.insert(
            project,
            Tree::new_tabs(
                egui::Id::unique("old"),
                vec![
                    SessionPane::new(archived, "chat"),
                    SessionPane::new(uuid::Uuid::new_v4(), "terminal"),
                ],
            ),
        );
        let mut restored: PaneLayouts =
            serde_json::from_slice(&serde_json::to_vec(&layouts).unwrap()).unwrap();
        restored.migrate(&state);
        assert!(restored.sessions.is_empty());
    }
    #[test]
    fn split_views_keep_session_identity_and_restore_layout() {
        let project = uuid::Uuid::new_v4();
        let session = uuid::Uuid::new_v4();
        let mut layouts = PaneLayouts::default();
        layouts.open(project, session, "chat");
        let tree = &layouts.sessions[&session];
        let id = tree
            .tiles
            .iter()
            .find_map(|(id, tile)| matches!(tile, Tile::Pane(_)).then_some(*id))
            .unwrap();
        layouts.apply(
            project,
            PaneAction::Split(
                id,
                SessionPane::new(session, "terminal"),
                ContainerKind::Horizontal,
            ),
        );
        let encoded = serde_json::to_vec(&layouts).unwrap();
        let restored: PaneLayouts = serde_json::from_slice(&encoded).unwrap();
        let panes = restored.sessions[&session]
            .tiles
            .iter()
            .filter_map(|(_, tile)| {
                if let Tile::Pane(pane) = tile {
                    Some(pane)
                } else {
                    None
                }
            })
            .collect::<Vec<_>>();
        assert_eq!(panes.len(), 2);
        assert!(panes.iter().all(|pane| pane.session == session));
        assert!(panes.iter().any(|pane| pane.view == "agent"));
        assert!(panes.iter().any(|pane| pane.view == "terminal"));
    }

    #[test]
    fn experimental_tabs_restore_to_one_button_pane_and_stay_restored() {
        let session = uuid::Uuid::new_v4();
        for split in [false, true] {
            let mut agent = SessionPane::new(session, "agent_terminal");
            agent.version = 2;
            let mut questions = SessionPane::new(session, "questions");
            questions.version = 2;
            let question_identity = questions.id;
            let mut tiles = egui_tiles::Tiles::default();
            let questions_id = tiles.insert_pane(questions);
            let agent_id = tiles.insert_pane(agent);
            let root = if split {
                let left = tiles.insert_tab_tile(vec![questions_id]);
                let right = tiles.insert_tab_tile(vec![agent_id]);
                tiles.insert_horizontal_tile(vec![left, right])
            } else {
                tiles.insert_tab_tile(vec![questions_id, agent_id])
            };
            let mut tree = Tree::new(egui::Id::unique("experiment"), root, tiles);
            restore_view_buttons(&mut tree);
            assert_eq!(tree.tiles.len(), 1);
            let pane = tree.tiles.get_pane(&tree.root.unwrap()).unwrap();
            assert_eq!(pane.id, question_identity);
            assert_eq!(pane.view, "questions");
            assert_eq!(pane.agent_view, AgentTab::Terminal);
            assert_eq!(pane.version, 3);
            let before = serde_json::to_value(&tree).unwrap();
            let mut restored: Tree<SessionPane> = serde_json::from_value(before.clone()).unwrap();
            restore_view_buttons(&mut restored);
            assert_eq!(serde_json::to_value(restored).unwrap(), before);
        }
    }

    #[test]
    fn old_layouts_distinguish_agent_terminals_from_user_shells() {
        let old = serde_json::json!({"id":uuid::Uuid::new_v4(), "session":uuid::Uuid::new_v4(), "view":"terminal"});
        let mut agent: SessionPane = serde_json::from_value(old.clone()).unwrap();
        agent.migrate(SessionKind::Agent);
        assert_eq!(agent.view, "agent");
        assert_eq!(agent.agent_view, AgentTab::Terminal);
        let mut shell: SessionPane = serde_json::from_value(old).unwrap();
        shell.migrate(SessionKind::Terminal);
        assert_eq!(shell.view, "terminal");
        // Once migrated, a deliberate switch to the user's shell stays there.
        agent.view = "terminal".into();
        let mut restored: SessionPane =
            serde_json::from_slice(&serde_json::to_vec(&agent).unwrap()).unwrap();
        restored.migrate(SessionKind::Agent);
        assert_eq!(restored.view, "terminal");
        assert_eq!(restored.agent_view, AgentTab::Terminal);
        restored.view = "agent".into();
        let split = restored.duplicate();
        assert_ne!(split.id, restored.id);
        assert_eq!(split.session, restored.session);
        assert_eq!(split.agent_view, AgentTab::Terminal);
    }
}
