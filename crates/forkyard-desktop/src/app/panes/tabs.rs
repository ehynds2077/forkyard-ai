//! Which tabs are in which pane of a split session, and dragging them between
//! panes. A session's tab is in exactly one of its panes.
use super::{PaneAction, SessionPane, TABS};
use crate::{shared::theme, todo::reorder};
use eframe::egui;
use egui_tiles::{Container, ContainerKind, Tile, TileId, Tree};
use forkyard_core::{SessionId, SessionKind, Workspace};
use serde::{Deserialize, Serialize};

/// How much of a pane, from each edge, splits it when a tab is dropped there.
const EDGE: f32 = 0.25;
/// The least a dropped tab may leave each side of a split.
const LEAST: egui::Vec2 = egui::vec2(220.0, 160.0);

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Tab {
    pub view: String,
    /// The shell this tab shows. A `terminal` tab without one is the shell of
    /// an old session that was itself a terminal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal: Option<uuid::Uuid>,
}

impl Tab {
    pub fn view(view: &str) -> Self {
        Self {
            view: view.into(),
            terminal: None,
        }
    }
    pub fn terminal(id: uuid::Uuid) -> Self {
        Self {
            view: "terminal".into(),
            terminal: Some(id),
        }
    }
    pub fn title(&self) -> &'static str {
        match self.view.as_str() {
            "agent" => "Agent",
            "questions" => "Questions",
            "diff" => "Changes",
            "todos" => "Todos",
            _ => "Terminal",
        }
    }
    /// The usual order of tabs. Terminals follow the rest as they were opened.
    fn rank(&self) -> usize {
        ["agent", "questions", "diff", "todos"]
            .iter()
            .position(|view| *view == self.view)
            .unwrap_or(4 + usize::from(self.terminal.is_some()))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
    Top,
    Bottom,
}

/// Where a tab can be moved to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// Into a pane, where the tab usually goes in its row.
    Pane(TileId),
    /// Into a pane's row, before the tab that is there now.
    Row(TileId, usize),
    /// Into a new pane at one side of a pane.
    Beside(TileId, Side),
}

impl SessionPane {
    pub(super) fn shown(&self) -> Tab {
        Tab {
            view: self.view.clone(),
            terminal: self.terminal.filter(|_| self.view == "terminal"),
        }
    }

    pub(super) fn show(&mut self, tab: &Tab) {
        self.view = tab.view.clone();
        if tab.view == "terminal" {
            self.terminal = tab.terminal;
        }
    }

    /// Take a tab out of the row. When it was the one shown, show the first.
    pub(super) fn remove(&mut self, tab: &Tab) {
        self.tabs.retain(|other| other != tab);
        if self.shown() == *tab
            && let Some(first) = self.tabs.first().cloned()
        {
            self.show(&first);
        }
    }

    fn place(&mut self, tab: Tab, at: Option<usize>) {
        let usual = || {
            self.tabs
                .iter()
                .position(|other| other.rank() > tab.rank())
                .unwrap_or(self.tabs.len())
        };
        let at = at.unwrap_or_else(usual).min(self.tabs.len());
        self.tabs.insert(at, tab);
    }
}

/// The panes on screen, from left to right and top to bottom.
fn panes(tree: &Tree<SessionPane>) -> Vec<TileId> {
    let mut tiles = tree.active_tiles();
    tiles.retain(|id| tree.tiles.get_pane(id).is_some());
    tiles
}

fn pane_mut(tree: &mut Tree<SessionPane>, id: TileId) -> Option<&mut SessionPane> {
    match tree.tiles.get_mut(id) {
        Some(Tile::Pane(pane)) => Some(pane),
        _ => None,
    }
}

fn holder(tree: &Tree<SessionPane>, tab: &Tab) -> Option<TileId> {
    panes(tree).into_iter().find(|id| {
        tree.tiles
            .get_pane(id)
            .is_some_and(|pane| pane.tabs.contains(tab))
    })
}

/// The pane used last, or the first one.
fn used(tree: &Tree<SessionPane>) -> Option<TileId> {
    let last = |id: &TileId| tree.tiles.get_pane(id).map_or(0, |pane| pane.used);
    panes(tree).into_iter().rev().max_by_key(last)
}

/// Remember that the user turned to a pane, so new tabs open there.
pub(super) fn touch(tree: &mut Tree<SessionPane>, id: TileId) {
    let last = panes(tree)
        .iter()
        .filter_map(|id| tree.tiles.get_pane(id))
        .map(|pane| pane.used)
        .max()
        .unwrap_or(0);
    if let Some(pane) = pane_mut(tree, id) {
        pane.used = last + 1;
    }
}

/// Show a tab in the pane that has it, or in the pane used last when it has
/// only just been opened.
pub(super) fn bring_up<'a>(
    tree: &'a mut Tree<SessionPane>,
    tab: &Tab,
) -> Option<&'a mut SessionPane> {
    let id = holder(tree, tab).or_else(|| used(tree))?;
    touch(tree, id);
    let pane = pane_mut(tree, id)?;
    // A pane that was never shown gets its tabs when it is.
    if !pane.tabs.is_empty() && !pane.tabs.contains(tab) {
        pane.place(tab.clone(), None);
    }
    pane.show(tab);
    Some(pane)
}

/// Every tab the session has now, in the usual order.
fn session_tabs(tree: &mut Tree<SessionPane>, workspace: &Workspace, id: SessionId) -> Vec<Tab> {
    let shell = workspace
        .session(id)
        .is_ok_and(|session| session.kind == SessionKind::Terminal);
    let mut tabs: Vec<_> = if shell {
        // Existing standalone terminal sessions remain readable, but all newly
        // created shells are tabs owned by the selected session.
        let closed = tree
            .tiles
            .tiles()
            .any(|tile| matches!(tile, Tile::Pane(pane) if pane.legacy_terminal_closed));
        for tile in tree.tiles.tiles_mut() {
            if let Tile::Pane(pane) = tile {
                pane.legacy_terminal_closed = closed;
            }
        }
        let own = (!closed).then_some("terminal");
        ["diff"].into_iter().chain(own).map(Tab::view).collect()
    } else {
        ["agent", "questions", "diff", "todos"]
            .map(Tab::view)
            .into()
    };
    tabs.extend(
        workspace
            .session_terminals(id)
            .map(|terminal| Tab::terminal(terminal.id)),
    );
    tabs
}

/// Bring the panes up to date with the tabs the session has: each is in one
/// pane, and no pane is without any. Splits saved when every pane had all the
/// tabs keep the one each was showing, and the first pane takes the rest.
pub(super) fn sync(tree: &mut Tree<SessionPane>, workspace: &Workspace, session: SessionId) {
    let all = session_tabs(tree, workspace, session);
    let shown = panes(tree);
    let hidden: Vec<_> = tree
        .tiles
        .iter()
        .filter(|(id, tile)| matches!(tile, Tile::Pane(_)) && !shown.contains(id))
        .map(|(id, _)| *id)
        .collect();
    let mut left = all.clone();
    for id in &shown {
        let Some(pane) = pane_mut(tree, *id) else {
            continue;
        };
        if pane.tabs.is_empty() {
            // Old layouts named the terminal view without saying which one.
            if pane.shown() == Tab::view("terminal")
                && !all.contains(&pane.shown())
                && let Some(first) = all.iter().find(|tab| tab.terminal.is_some())
            {
                pane.show(first);
            }
            pane.tabs = vec![pane.shown()];
        }
        pane.tabs.retain(|tab| {
            let free = left.iter().position(|other| other == tab);
            free.map(|at| left.remove(at)).is_some()
        });
    }
    if let Some(pane) = used(tree).and_then(|id| pane_mut(tree, id)) {
        let order = |tab: &Tab| all.iter().position(|other| other == tab);
        for tab in left {
            let later = pane
                .tabs
                .iter()
                .position(|other| order(other) > order(&tab));
            pane.place(tab, Some(later.unwrap_or(usize::MAX)));
        }
    }
    for id in &shown {
        if let Some(pane) = pane_mut(tree, *id)
            && !pane.tabs.contains(&pane.shown())
        {
            let next = pane.tabs.first().cloned();
            if let Some(next) = next {
                pane.show(&next);
            }
        }
    }
    for id in hidden {
        tree.remove_recursively(id);
    }
    remove_empty(tree);
}

fn remove_empty(tree: &mut Tree<SessionPane>) {
    let empty: Vec<_> = panes(tree)
        .into_iter()
        .filter(|id| {
            tree.tiles
                .get_pane(id)
                .is_some_and(|pane| pane.tabs.is_empty())
        })
        .collect();
    for id in empty {
        tree.remove_recursively(id);
    }
    tree.simplify(&egui_tiles::SimplificationOptions::default());
}

pub(super) fn move_tab(tree: &mut Tree<SessionPane>, tab: &Tab, place: Place) {
    let Some(from) = holder(tree, tab) else {
        return;
    };
    let (Place::Pane(to) | Place::Row(to, _) | Place::Beside(to, _)) = place;
    if tree.tiles.get_pane(&to).is_none() {
        return;
    }
    let Some(source) = pane_mut(tree, from) else {
        return;
    };
    let before = source.tabs.iter().position(|other| other == tab);
    // The new pane would be all that is left of the old one.
    if from == to && matches!(place, Place::Beside(..)) && source.tabs.len() < 2 {
        return;
    }
    let agent_view = source.agent_view;
    let mut moved = SessionPane {
        id: uuid::Uuid::new_v4(),
        tabs: vec![tab.clone()],
        ..source.clone()
    };
    moved.show(tab);
    source.remove(tab);
    let to = match place {
        Place::Beside(to, side) => {
            let Some(original) = tree.tiles.remove(to) else {
                return;
            };
            let original = tree.tiles.insert_new(original);
            let moved = tree.tiles.insert_pane(moved);
            let (kind, children) = match side {
                Side::Left => (ContainerKind::Horizontal, vec![moved, original]),
                Side::Right => (ContainerKind::Horizontal, vec![original, moved]),
                Side::Top => (ContainerKind::Vertical, vec![moved, original]),
                Side::Bottom => (ContainerKind::Vertical, vec![original, moved]),
            };
            tree.tiles
                .insert(to, Tile::Container(Container::new(kind, children)));
            moved
        }
        Place::Pane(to) | Place::Row(to, _) => {
            let at = match place {
                // Taking the tab out moved the ones after it.
                Place::Row(_, at) if from == to && before.is_some_and(|before| before < at) => {
                    Some(at - 1)
                }
                Place::Row(_, at) => Some(at),
                _ => None,
            };
            if let Some(pane) = pane_mut(tree, to) {
                pane.place(tab.clone(), at);
                pane.show(tab);
                if tab.view == "agent" {
                    pane.agent_view = agent_view;
                }
            }
            to
        }
    };
    touch(tree, to);
    remove_empty(tree);
}

pub(super) fn close_split(tree: &mut Tree<SessionPane>, id: TileId) {
    let all = panes(tree);
    let Some(at) = all.iter().position(|pane| *pane == id) else {
        return;
    };
    let Some(to) = at.checked_sub(1).or(Some(1)).and_then(|at| all.get(at)) else {
        return;
    };
    let Some(closed) = pane_mut(tree, id).map(|pane| pane.clone()) else {
        return;
    };
    if let Some(pane) = pane_mut(tree, *to) {
        for tab in closed.tabs {
            if tab.view == "agent" {
                pane.agent_view = closed.agent_view;
            }
            pane.place(tab, None);
        }
        pane.legacy_terminal_closed |= closed.legacy_terminal_closed;
    }
    touch(tree, *to);
    tree.remove_recursively(id);
    tree.simplify(&egui_tiles::SimplificationOptions::default());
}

/// The tab being dragged.
struct DraggedTab {
    session: SessionId,
    tab: Tab,
    label: String,
}

/// Makes a tab something to drag. It fades in its row while it is held.
pub(super) fn drag_source(
    ui: &egui::Ui,
    response: egui::Response,
    session: SessionId,
    tab: &Tab,
    label: &str,
) -> egui::Response {
    let response = response.interact(egui::Sense::click_and_drag());
    if response.drag_started_by(egui::PointerButton::Primary)
        || reorder::quick_drag_origin(ui).is_some_and(|pos| response.interact_rect.contains(pos))
    {
        egui::DragAndDrop::set_payload(
            ui.ctx(),
            DraggedTab {
                session,
                tab: tab.clone(),
                label: label.into(),
            },
        );
    }
    if egui::DragAndDrop::payload::<DraggedTab>(ui.ctx()).is_some_and(|drag| drag.tab == *tab) {
        ui.painter().rect_filled(
            response.rect.shrink2(egui::vec2(0.0, 4.0)),
            0.0,
            theme::canvas().gamma_multiply(0.6),
        );
    }
    response
}

/// Where a tab let go at `pointer` goes, and what to mark to say so. Nowhere
/// when that would change nothing.
fn target(tree: &Tree<SessionPane>, tab: &Tab, pointer: egui::Pos2) -> Option<(Place, egui::Rect)> {
    let (id, rect) = panes(tree)
        .into_iter()
        .filter_map(|id| Some((id, tree.tiles.rect(id)?)))
        .find(|(_, rect)| rect.contains(pointer))?;
    let pane = tree.tiles.get_pane(&id)?;
    let own = pane.tabs.contains(tab);
    let (row, body) = rect.split_top_bottom_at_y(rect.top() + TABS);
    if row.contains(pointer) {
        let places = &pane.tab_rects;
        let at = places
            .iter()
            .filter(|place| place.center().x < pointer.x)
            .count();
        let x = places
            .get(at)
            .map(|place| place.left())
            .or(places.last().map(|place| place.right()))
            .unwrap_or(row.left())
            .clamp(row.left() + 2.0, row.right() - 2.0);
        let mark = egui::Rect::from_center_size(
            egui::pos2(x, row.center().y),
            egui::vec2(2.0, TABS - 16.0),
        );
        return Some((Place::Row(id, at), mark));
    }
    if own && pane.tabs.len() < 2 {
        return None;
    }
    let at = (pointer - body.min) / body.size();
    let wide = body.width() / 2.0 >= LEAST.x;
    let tall = body.height() / 2.0 >= LEAST.y;
    let (left, right) = body.split_left_right_at_fraction(0.5);
    let (top, bottom) = body.split_top_bottom_at_fraction(0.5);
    [
        (Side::Left, at.x, wide, left),
        (Side::Right, 1.0 - at.x, wide, right),
        (Side::Top, at.y, tall, top),
        (Side::Bottom, 1.0 - at.y, tall, bottom),
    ]
    .into_iter()
    .filter(|(_, distance, fits, _)| *fits && *distance < EDGE)
    .min_by(|a, b| a.1.total_cmp(&b.1))
    .map(|(side, _, _, half)| (Place::Beside(id, side), half))
    .or((!own).then_some((Place::Pane(id), body)))
}

/// While a tab is dragged, mark where it would go. The move, once it is let go.
pub(super) fn drop_target(
    ui: &egui::Ui,
    tree: &Tree<SessionPane>,
    session: SessionId,
) -> Option<PaneAction> {
    let drag = egui::DragAndDrop::payload::<DraggedTab>(ui.ctx())
        .filter(|drag| drag.session == session)?;
    if let Some(pointer) = ui.ctx().pointer_interact_pos() {
        reorder::paint_drag_preview(ui, pointer, 300.0, &drag.label, "");
    }
    let (pointer, released) = reorder::held_over(ui, ui.max_rect())?;
    let (place, mark) = target(tree, &drag.tab, pointer)?;
    if released {
        egui::DragAndDrop::clear_payload(ui.ctx());
        return Some(PaneAction::Move(drag.tab.clone(), place));
    }
    let painter = ui.ctx().layer_painter(egui::LayerId::new(
        egui::Order::Foreground,
        ui.scope_id().with("tab_drop"),
    ));
    if let Place::Row(..) = place {
        painter.rect_filled(mark, 1.0, theme::accent());
    } else {
        painter.rect(
            mark.shrink(4.0),
            6.0,
            theme::accent().gamma_multiply(0.14),
            egui::Stroke::new(1.5, theme::accent()),
            egui::StrokeKind::Inside,
        );
    }
    None
}

#[cfg(test)]
mod tests {
    use super::super::{AgentTab, new_session_tree};
    use super::*;

    fn session(terminals: usize) -> (Workspace, SessionId, Vec<Tab>) {
        let mut workspace = Workspace::default();
        let project = workspace
            .add_project("Project", std::env::temp_dir(), "")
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
        let shells = (0..terminals)
            .map(|_| Tab::terminal(open_terminal(&mut workspace, session)))
            .collect();
        (workspace, session, shells)
    }

    fn open_terminal(workspace: &mut Workspace, session: SessionId) -> uuid::Uuid {
        let id = uuid::Uuid::new_v4();
        workspace.terminals.push(
            serde_json::from_value(serde_json::json!({
                "id": id, "session": session, "title": "Terminal", "number": 1
            }))
            .unwrap(),
        );
        id
    }

    /// Each pane's row, with the tab it shows marked.
    fn rows(tree: &Tree<SessionPane>) -> Vec<Vec<String>> {
        panes(tree)
            .iter()
            .map(|id| {
                let pane = tree.tiles.get_pane(id).unwrap();
                pane.tabs
                    .iter()
                    .map(|tab| {
                        let mark = if *tab == pane.shown() { "*" } else { "" };
                        format!("{}{mark}", tab.title())
                    })
                    .collect()
            })
            .collect()
    }

    fn kind(tree: &Tree<SessionPane>) -> Option<ContainerKind> {
        match tree.tiles.get(tree.root?)? {
            Tile::Container(container) => Some(container.kind()),
            Tile::Pane(_) => None,
        }
    }

    #[test]
    fn a_tab_moves_to_a_new_pane_on_the_side_it_is_dropped() {
        for (side, expected, first) in [
            (Side::Left, ContainerKind::Horizontal, true),
            (Side::Right, ContainerKind::Horizontal, false),
            (Side::Top, ContainerKind::Vertical, true),
            (Side::Bottom, ContainerKind::Vertical, false),
        ] {
            let (workspace, id, _) = session(0);
            let mut tree = new_session_tree(id, "agent_terminal");
            sync(&mut tree, &workspace, id);
            assert_eq!(rows(&tree), [["Agent*", "Questions", "Changes", "Todos"]]);
            let pane = panes(&tree)[0];
            move_tab(&mut tree, &Tab::view("agent"), Place::Beside(pane, side));
            sync(&mut tree, &workspace, id);
            let mut wanted = vec![vec!["Questions*", "Changes", "Todos"], vec!["Agent*"]];
            if first {
                wanted.reverse();
            }
            assert_eq!(rows(&tree), wanted, "{side:?}");
            assert_eq!(kind(&tree), Some(expected));
            let agent = holder(&tree, &Tab::view("agent")).unwrap();
            assert_eq!(
                tree.tiles.get_pane(&agent).unwrap().agent_view,
                AgentTab::Terminal,
                "The agent's own view goes with it"
            );
            // It is alone there, so it cannot split its own pane again.
            let before = serde_json::to_value(&tree).unwrap();
            move_tab(&mut tree, &Tab::view("agent"), Place::Beside(agent, side));
            assert_eq!(serde_json::to_value(&tree).unwrap(), before);
            // Taking a pane's last tab away closes the pane.
            let other = holder(&tree, &Tab::view("diff")).unwrap();
            move_tab(&mut tree, &Tab::view("agent"), Place::Pane(other));
            assert_eq!(rows(&tree), [["Agent*", "Questions", "Changes", "Todos"]]);
        }
    }

    #[test]
    fn a_row_keeps_the_order_tabs_are_dropped_in() {
        let (workspace, id, _) = session(0);
        let mut tree = new_session_tree(id, "agent");
        sync(&mut tree, &workspace, id);
        let pane = panes(&tree)[0];
        move_tab(&mut tree, &Tab::view("agent"), Place::Row(pane, 3));
        assert_eq!(rows(&tree), [["Questions", "Changes", "Agent*", "Todos"]]);
        move_tab(&mut tree, &Tab::view("todos"), Place::Row(pane, 0));
        let saved = serde_json::to_vec(&tree).unwrap();
        let mut tree = serde_json::from_slice(&saved).unwrap();
        sync(&mut tree, &workspace, id);
        assert_eq!(rows(&tree), [["Todos*", "Questions", "Changes", "Agent"]]);
    }

    #[test]
    fn new_terminals_open_in_the_pane_used_last_and_closed_ones_leave() {
        let (mut workspace, id, _) = session(0);
        let mut tree = new_session_tree(id, "agent");
        sync(&mut tree, &workspace, id);
        let pane = panes(&tree)[0];
        move_tab(
            &mut tree,
            &Tab::view("diff"),
            Place::Beside(pane, Side::Right),
        );
        let first = Tab::terminal(open_terminal(&mut workspace, id));
        bring_up(&mut tree, &first).unwrap();
        sync(&mut tree, &workspace, id);
        assert_eq!(
            rows(&tree),
            [
                vec!["Agent*", "Questions", "Todos"],
                vec!["Changes", "Terminal*"]
            ]
        );
        let left = panes(&tree)[0];
        touch(&mut tree, left);
        let second = Tab::terminal(open_terminal(&mut workspace, id));
        sync(&mut tree, &workspace, id);
        assert_eq!(holder(&tree, &second), Some(left));
        // One already open comes up where it is.
        bring_up(&mut tree, &Tab::view("diff")).unwrap();
        assert_eq!(rows(&tree)[1], ["Changes*", "Terminal"]);
        bring_up(&mut tree, &first).unwrap();
        workspace.terminals[0].closed = true;
        sync(&mut tree, &workspace, id);
        assert_eq!(rows(&tree)[1], ["Changes*"]);
    }

    #[test]
    fn closing_a_split_gives_its_tabs_to_the_pane_beside_it() {
        let (workspace, id, _) = session(1);
        let mut tree = new_session_tree(id, "agent");
        sync(&mut tree, &workspace, id);
        let pane = panes(&tree)[0];
        move_tab(
            &mut tree,
            &Tab::view("questions"),
            Place::Beside(pane, Side::Right),
        );
        let left = panes(&tree)[0];
        close_split(&mut tree, left);
        assert_eq!(
            rows(&tree),
            [["Agent", "Questions*", "Changes", "Todos", "Terminal"]]
        );
        let last = panes(&tree)[0];
        close_split(&mut tree, last);
        assert_eq!(panes(&tree).len(), 1, "The last pane stays");
    }

    #[test]
    fn splits_saved_with_every_tab_on_both_sides_keep_what_each_showed() {
        let (workspace, id, _) = session(1);
        for (views, expected) in [
            (
                ["agent", "diff"],
                vec![
                    vec!["Agent*", "Questions", "Todos", "Terminal"],
                    vec!["Changes*"],
                ],
            ),
            (
                ["agent", "terminal"],
                vec![
                    vec!["Agent*", "Questions", "Changes", "Todos"],
                    vec!["Terminal*"],
                ],
            ),
            (
                ["diff", "diff"],
                vec![vec!["Agent", "Questions", "Changes*", "Todos", "Terminal"]],
            ),
        ] {
            let mut tiles = egui_tiles::Tiles::default();
            let both = views.map(|view| tiles.insert_pane(SessionPane::new(id, view)));
            let root = tiles.insert_horizontal_tile(both.into());
            let mut tree = Tree::new(egui::Id::unique("old"), root, tiles);
            sync(&mut tree, &workspace, id);
            assert_eq!(rows(&tree), expected);
            let before = serde_json::to_value(&tree).unwrap();
            sync(&mut tree, &workspace, id);
            assert_eq!(serde_json::to_value(&tree).unwrap(), before);
        }
    }
}
