//! Host boundary for the bundled workspace views. Only the host touches
//! Forkyard's workspace, and only the renderer touches the native widgets.
mod monitor;
mod overview;
mod renderer;
#[cfg(test)]
mod tests;
mod ui;
mod workflow;

use super::{history::Controls, navigation::Action};
use crate::session::activity::{self, Activity};
use eframe::egui;
use forkyard_core::{ProjectId, Session, SessionRole, TodoKind, TodoOwner, Workspace};
use overview::{Agent, Group, Message, Snapshot};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Builtin {
    ProjectOverview,
    Performance,
    TokenUsage,
    Workflow,
}

impl Builtin {
    pub const ALL: [Self; 4] = [
        Self::ProjectOverview,
        Self::Performance,
        Self::TokenUsage,
        Self::Workflow,
    ];

    /// Stable preference key, independent of the displayed title.
    pub fn id(self) -> &'static str {
        match self {
            Self::ProjectOverview => "project_overview",
            Self::Performance => "performance",
            Self::TokenUsage => "token_usage",
            Self::Workflow => "workflow",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::Workflow => {
                "Visual workflow editor · Compose agents, commands, approvals and merges"
            }
            Self::Performance => "Dashboard · CPU, memory, processes, tools and storage",
            Self::TokenUsage => "Dashboard · Context usage and account limits",
            Self::ProjectOverview => "Built-in extension · Sessions, todos and merge queue",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::ProjectOverview => "Project overview",
            Self::Workflow => "Workflow editor",
            Self::Performance => "Performance",
            Self::TokenUsage => "Token usage",
        }
    }
}

#[derive(Default)]
pub struct Host {
    editor: renderer::workflow::Editor,
    run_page: renderer::workflow::Editor,
    monitor: monitor::Monitor,
    filter: Group,
    tree: bool,
    timeline: Timeline,
    cached: Option<(Snapshot, ui::View<Message>)>,
}

/// One bucket every ten seconds while this view is visible. Unobserved
/// buckets stay empty and no session data is written to disk.
#[derive(Default)]
struct Timeline {
    tick: Option<u64>,
    rows: std::collections::HashMap<uuid::Uuid, Vec<Option<Group>>>,
}

impl Timeline {
    fn observe(&mut self, data: &mut Snapshot, tick: u64) {
        let elapsed = tick.saturating_sub(self.tick.unwrap_or(tick)).min(30) as usize;
        self.tick = Some(tick);
        let mut next = std::collections::HashMap::with_capacity(data.sessions.len());
        for agent in &mut data.sessions {
            let mut samples = self.rows.remove(&agent.id).unwrap_or_default();
            samples.extend(std::iter::repeat_n(None, elapsed));
            if samples.is_empty() {
                samples.push(None);
            }
            samples.drain(..samples.len().saturating_sub(30));
            *samples.last_mut().unwrap() = Some(agent.group);
            agent.activity = samples.clone();
            next.insert(agent.id, samples);
        }
        self.rows = next;
    }
}

fn snapshot(
    workspace: &Workspace,
    project: Option<ProjectId>,
    activity: impl Fn(&Session) -> Activity,
) -> Snapshot {
    let projects: Vec<_> = workspace
        .projects
        .iter()
        .filter(|p| p.is_user_project() && !p.inactive)
        .map(|p| (p.id, p.name.clone()))
        .collect();
    let selected = project
        .filter(|id| projects.iter().any(|p| p.0 == *id))
        .or_else(|| projects.first().map(|p| p.0));
    let sessions = workspace
        .sessions
        .iter()
        .filter(|s| {
            Some(s.project_id) == selected
                && activity::eligible(s)
                && s.role != SessionRole::Coordinator
        })
        .map(|s| {
            let state = activity(s);
            let group = if state.waiting_for_user() {
                Group::Waiting
            } else if state.working {
                Group::Working
            } else {
                Group::Other
            };
            Agent {
                id: s.id,
                parent: s.parent_session_id,
                activity: vec![],
                title: s.title.clone(),
                provider: s.provider.label().to_owned(),
                status: state.label.to_owned(),
                group,
            }
        })
        .collect();
    let open_todos = workspace
        .todos
        .iter()
        .filter(|todo| {
            Some(todo.owner) == selected.map(TodoOwner::Project)
                && todo.kind == TodoKind::Todo
                && !todo.done
        })
        .count();
    let pending_merges = selected.map_or(0, |id| workspace.pending_merges(id));
    Snapshot {
        projects,
        selected,
        sessions,
        open_todos,
        pending_merges,
        completed: workspace
            .todos
            .iter()
            .filter(|todo| {
                Some(todo.owner) == selected.map(TodoOwner::Project)
                    && todo.kind == TodoKind::Todo
                    && todo.done
            })
            .count(),
    }
}

impl Host {
    fn update(&mut self, data: Snapshot) -> &ui::View<Message> {
        if let Some((previous, _)) = &self.cached
            && previous != &data
        {
            if previous.selected != data.selected {
                self.filter = Group::All;
            }
            self.cached = None;
        }
        &self
            .cached
            .get_or_insert_with(|| {
                let view = overview::view(&data, self.filter, self.tree);
                (data, view)
            })
            .1
    }

    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        extension: Builtin,
        controller: &mut crate::shared::controller::Controller,
        selected: &mut Option<ProjectId>,
        navigation: &mut Controls,
    ) -> Option<Action> {
        match extension {
            Builtin::Workflow => {
                let input = renderer::workflow::Input::new(
                    &controller.workspace,
                    controller.agent_presets(),
                    false,
                );
                let event = self.editor.show(ui, input, selected, navigation)?;
                self.editor.dispatch(ui, controller, event)
            }
            Builtin::ProjectOverview => {
                self.show_overview(ui, &controller.workspace, selected, navigation, |s| {
                    activity::for_session(controller, s)
                })
            }
            Builtin::Performance | Builtin::TokenUsage => {
                self.monitor.show(ui, extension, controller, navigation)
            }
        }
    }

    pub(super) fn show_run(
        &mut self,
        ui: &mut egui::Ui,
        id: uuid::Uuid,
        controller: &mut crate::shared::controller::Controller,
        navigation: &mut Controls,
    ) -> Option<Action> {
        let input = renderer::workflow::Input::new(
            &controller.workspace,
            controller.agent_presets(),
            false,
        );
        let event = self.run_page.details(ui, id, &input, navigation)?;
        self.run_page.dispatch(ui, controller, event)
    }

    pub(super) fn sample_run(&mut self, ui: &mut egui::Ui, id: uuid::Uuid, workspace: &Workspace) {
        self.run_page.details(
            ui,
            id,
            &renderer::workflow::Input::new(workspace, &[], true),
            &mut Controls::default(),
        );
    }

    pub(super) fn show_sample(
        &mut self,
        ui: &mut egui::Ui,
        id: Builtin,
        workspace: &Workspace,
        selected: &mut Option<ProjectId>,
        navigation: &mut Controls,
        activity: impl Fn(&Session) -> Activity,
    ) {
        if id == Builtin::Workflow {
            self.editor.show(
                ui,
                renderer::workflow::Input::new(workspace, &[], true).templates_only(),
                selected,
                navigation,
            );
        } else if id == Builtin::ProjectOverview {
            self.show_overview(ui, workspace, selected, navigation, activity);
        } else {
            self.monitor.sample(ui, id, &workspace.sessions, navigation);
        }
    }

    fn show_overview(
        &mut self,
        ui: &mut egui::Ui,
        workspace: &Workspace,
        selected: &mut Option<ProjectId>,
        navigation: &mut Controls,
        activity: impl Fn(&Session) -> Activity,
    ) -> Option<Action> {
        let mut data = snapshot(workspace, *selected, activity);
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        self.timeline.observe(&mut data, now / 10);
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_secs(10 - now % 10));
        let id = data.selected;
        let view = self.update(data);
        let msg = ui
            .push_id((Builtin::ProjectOverview, id), |ui| {
                renderer::show(ui, view, navigation)
            })
            .inner?;
        match msg {
            Message::Tree(enabled) => {
                self.tree = enabled;
                self.cached = None;
            }
            Message::Filter(filter) => {
                self.filter = filter;
                self.cached = None;
            }
            Message::SelectProject(project) => {
                *selected = Some(project);
                self.filter = Group::All;
            }
            Message::OpenSession(id) => return Some(Action::Session(id)),
            Message::OpenProject(id) => return Some(Action::Project(id)),
            Message::MergeQueue(id) => return Some(Action::MergeQueue(id)),
            Message::AddProject => return Some(Action::NewProject),
        }
        ui.ctx().request_repaint();
        None
    }
}

// Both entry points send mutations through the same revision-checked host.
impl renderer::workflow::Editor {
    fn dispatch(
        &mut self,
        ui: &egui::Ui,
        controller: &mut crate::shared::controller::Controller,
        event: renderer::workflow::Event,
    ) -> Option<Action> {
        match event {
            renderer::workflow::Event::Navigate(action) => Some(action),
            renderer::workflow::Event::Update(change) => {
                self.acknowledge(
                    &change,
                    controller
                        .workflow(change.clone())
                        .map_err(|e| format!("{e:#}")),
                );
                ui.ctx().request_repaint();
                None
            }
        }
    }
}
