//! Per-window history of workspace views. Pane layouts stay with their sessions.
use super::{
    extensions::Builtin,
    panes::{PaneLayouts, WorkspaceView},
};
use crate::{
    project::page::Tab,
    shared::{art, theme},
};
use eframe::egui::{self, Rect, Sense, Stroke, Ui, vec2};
use forkyard_core::{ProjectId, SessionId, Workspace};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Location {
    Dashboard,
    Git,
    Extension(Builtin, Option<ProjectId>),
    Project(ProjectId, Tab),
    Session(SessionId),
    WorkflowRun(uuid::Uuid),
}

impl Location {
    pub(super) fn current(layouts: &PaneLayouts, selected: Option<ProjectId>, tab: Tab) -> Self {
        match layouts.view {
            WorkspaceView::WorkflowRun(id) => Self::WorkflowRun(id),
            WorkspaceView::Dashboard => Self::Dashboard,
            WorkspaceView::Git => Self::Git,
            WorkspaceView::Extension(Builtin::ProjectOverview) => {
                Self::Extension(Builtin::ProjectOverview, selected)
            }
            WorkspaceView::Extension(id) => Self::Extension(id, None),
            WorkspaceView::Project => match selected {
                Some(id) => layouts
                    .active_session(id)
                    .map_or(Self::Project(id, tab), Self::Session),
                None => Self::Dashboard,
            },
        }
    }

    fn available(self, workspace: &Workspace) -> bool {
        match self {
            Self::WorkflowRun(id) => workspace
                .workflows
                .iter()
                .any(|w| w.runs.iter().any(|r| r.id == id)),
            Self::Session(id) => workspace.session(id).is_ok_and(|s| !s.is_archived()),
            Self::Project(id, _) | Self::Extension(_, Some(id)) => {
                workspace.projects.iter().any(|p| p.id == id)
            }
            _ => true,
        }
    }

    // Remember the last project tab without making tab switches extra stops.
    fn same_view(self, other: Self) -> bool {
        match (self, other) {
            (Self::Project(a, _), Self::Project(b, _)) => a == b,
            _ => self == other,
        }
    }
}

#[derive(Default)]
pub(super) struct History {
    back: Vec<Location>,
    current: Option<Location>,
    forward: Vec<Location>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Direction {
    Back,
    Forward,
}

impl History {
    // Observe the view we actually display, including changes made by the
    // switcher, shortcuts, and sessions that finish opening asynchronously.
    pub(super) fn visit(&mut self, here: Location, workspace: &Workspace) -> Controls {
        if let Some(previous) = self.current.replace(here)
            && !here.same_view(previous)
        {
            self.forward.clear();
            if self.back.len() == 128 {
                self.back.remove(0);
            }
            self.back.push(previous);
        }
        // A session can be archived (or a project deleted) in another window.
        for stack in [&mut self.back, &mut self.forward] {
            while stack
                .last()
                .is_some_and(|next| here.same_view(*next) || !next.available(workspace))
            {
                stack.pop();
            }
        }
        Controls {
            back: !self.back.is_empty(),
            forward: !self.forward.is_empty(),
            ..Default::default()
        }
    }

    pub(super) fn step(&mut self, direction: Direction) -> Option<Location> {
        let (from, to) = match direction {
            Direction::Back => (&mut self.back, &mut self.forward),
            Direction::Forward => (&mut self.forward, &mut self.back),
        };
        let next = from.pop()?;
        to.push(self.current.replace(next)?);
        Some(next)
    }
}

pub(super) const HEIGHT: f32 = 64.0;
const TITLE_X: f32 = 115.0;

/// Drawn once per frame, in the same place above every workspace view.
#[derive(Default)]
pub(super) struct Controls {
    back: bool,
    forward: bool,
    pub(super) clicked: Option<Direction>,
    /// Only extension workspaces opt into a star in the header.
    pub(super) favorite: Option<bool>,
}

fn header_button(ui: &Ui, at: egui::Pos2, id: &str, enabled: bool) -> egui::Response {
    let rect = Rect::from_center_size(at, vec2(32., 32.));
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let response = ui.interact(rect, ui.scope_id().with(id), sense);
    if !enabled {
        return response;
    }
    if response.hovered() || response.has_focus() {
        ui.painter().rect_filled(rect, 7, theme::raised());
    }
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect,
            7,
            Stroke::new(1.5, theme::accent()),
            egui::StrokeKind::Outside,
        );
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

impl Controls {
    pub(super) fn header<R>(
        &mut self,
        ui: &mut Ui,
        right: f32,
        content: impl FnOnce(&mut Ui) -> R,
    ) -> R {
        let (bar, _) = ui.allocate_exact_size(vec2(ui.available_width(), HEIGHT), Sense::hover());
        let center = bar.left_center();
        for (direction, label, x, sign, enabled) in [
            (Direction::Back, "Back", 40., -1., self.back),
            (Direction::Forward, "Forward", 74., 1., self.forward),
        ] {
            let at = center + vec2(x, 0.);
            let response = header_button(ui, at, label, enabled);
            response.widget_info(|| {
                egui::WidgetInfo::labeled(egui::Role::Button, enabled && ui.is_enabled(), label)
            });
            let color = if !enabled {
                theme::dim().gamma_multiply(0.54)
            } else if response.hovered() || response.has_focus() {
                theme::title()
            } else {
                theme::body()
            };
            ui.painter().add(egui::Shape::line(
                vec![
                    at + vec2(-sign * 3.25, -6.5),
                    at + vec2(sign * 3.25, 0.),
                    at + vec2(-sign * 3.25, 6.5),
                ],
                Stroke::new(1.9, color),
            ));
            if enabled && response.on_hover_text(label).clicked() {
                self.clicked = Some(direction);
            }
        }
        ui.painter().vline(
            center.x + 102.5,
            center.y - 9.0..=center.y + 9.0,
            Stroke::new(1., theme::edge()),
        );
        let mut title = Rect::from_min_max(bar.min + vec2(TITLE_X, 0.), bar.max - vec2(right, 0.));
        if let Some(favorite) = &mut self.favorite {
            let response = header_button(ui, center + vec2(127., 0.), "favorite", true);
            title.min.x = response.rect.right() + 6.;
            let label = if *favorite {
                "Remove from favorites"
            } else {
                "Add to favorites in the sidebar"
            };
            response.widget_info(|| {
                egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), *favorite, label)
            });
            let ink = if *favorite || response.hovered() || response.has_focus() {
                theme::accent()
            } else {
                theme::subtle()
            };
            art::star(ui, response.rect.center(), 23., ink, *favorite);
            if response.on_hover_text(label).clicked() {
                *favorite = !*favorite;
            }
        }
        let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(title));
        content(&mut ui)
    }
}

#[cfg(test)]
mod tests {
    use super::{Direction::*, Location::*, *};
    use forkyard_core::{Provider, SessionRole, SessionStatus};

    #[test]
    fn revisit_project_and_session_then_branch() {
        let mut workspace = Workspace::default();
        let project = workspace
            .add_project("Example", "/tmp/example".into(), "main")
            .unwrap();
        let session = workspace
            .create_session(
                project,
                "Keyboard shortcuts",
                "",
                Provider::Codex,
                SessionRole::Worker,
            )
            .unwrap();
        let mut layouts = PaneLayouts::default();
        let mut history = History::default();
        let controls = history.visit(Dashboard, &workspace);
        assert!(!controls.back && !controls.forward);
        layouts.open_project_page(project);
        for tab in [Tab::Todos, Tab::Commands] {
            history.visit(Location::current(&layouts, Some(project), tab), &workspace);
        }
        layouts.open(project, session, "agent_terminal");
        let agent = Location::current(&layouts, Some(project), Tab::Commands);
        assert_eq!(agent, Session(session));
        history.visit(agent, &workspace);
        history.visit(agent, &workspace);
        let page = Project(project, Tab::Commands);
        assert_eq!(history.step(Back), Some(page));
        let controls = history.visit(page, &workspace);
        assert!(controls.back && controls.forward);
        assert_eq!(history.step(Back), Some(Dashboard));
        assert_eq!(history.step(Back), None);
        assert_eq!(history.step(Forward), Some(page));
        assert_eq!(history.step(Forward), Some(agent));
        assert_eq!(history.step(Forward), None);
        assert_eq!(history.step(Back), Some(page));
        assert!(!history.visit(Git, &workspace).forward);
        assert_eq!(history.step(Forward), None);
        assert_eq!(history.step(Back), Some(page));
    }

    #[test]
    fn skips_archived_sessions_deleted_projects_and_repeated_views() {
        let mut workspace = Workspace::default();
        let project = workspace
            .add_project("Example", "/tmp/example".into(), "main")
            .unwrap();
        let session = workspace
            .create_session(project, "Example", "", Provider::Codex, SessionRole::Worker)
            .unwrap();
        let mut history = History::default();
        for location in [
            Dashboard,
            Git,
            Project(project, Tab::Todos),
            Git,
            Session(session),
            Extension(Builtin::Performance, None),
        ] {
            history.visit(location, &workspace);
        }
        assert_eq!(history.step(Back), Some(Session(session)));
        assert_eq!(history.step(Back), Some(Git));
        workspace.session_mut(session).unwrap().status = SessionStatus::Archived;
        workspace.projects.clear();
        let controls = history.visit(Git, &workspace);
        assert!(controls.back && controls.forward);
        assert_eq!(
            history.step(Forward),
            Some(Extension(Builtin::Performance, None))
        );
        assert_eq!(history.step(Back), Some(Git));
        assert_eq!(history.step(Back), Some(Dashboard));
    }

    #[test]
    fn keyboard_can_star_an_extension_with_history_disabled() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let mut controls = Controls {
            favorite: Some(false),
            ..Default::default()
        };
        for key in [None, Some(egui::Key::Tab), Some(egui::Key::Enter)] {
            let mut input = egui::RawInput::default();
            if let Some(key) = key {
                input.events.push(egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                });
            }
            let mut output = ctx.run_ui(input, |ui| controls.header(ui, 32., |_| ()));
            output.textures_delta.clear();
        }
        assert_eq!(controls.favorite, Some(true));
        assert_eq!(controls.clicked, None);
    }

    #[test]
    fn header_has_fixed_click_targets_and_ignores_disabled_directions() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let click = |x, back, forward| {
            let pos = egui::pos2(x, 32.);
            let mut input = egui::RawInput::default();
            input.events.push(egui::Event::PointerMoved(pos));
            for pressed in [true, false] {
                input.events.push(egui::Event::PointerButton {
                    pos,
                    pressed,
                    button: egui::PointerButton::Primary,
                    modifiers: egui::Modifiers::NONE,
                });
            }
            let mut controls = Controls {
                back,
                forward,
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                controls.header(ui, 32., |ui| {
                    assert_eq!(ui.max_rect().left(), 115.);
                    assert_eq!(ui.max_rect().center().y, 32.);
                });
            });
            output.textures_delta.clear();
            controls.clicked
        };
        click(200., true, true);
        assert_eq!(click(40., true, true), Some(Back));
        assert_eq!(click(74., true, true), Some(Forward));
        assert_eq!(click(40., false, true), None);
        assert_eq!(click(74., true, false), None);
    }
}
