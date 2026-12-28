//! One snapshot of the workspace per frame, independent of sidebar appearance.
use crate::{
    app::panes::{PaneLayouts, WorkspaceView},
    project::icon::Icons,
    session::activity::{self, Activity},
};
use forkyard_core::workflow::{Node, Run};
use forkyard_core::{Project, ProjectId, Session, SessionId, SessionRole, Workspace};
use std::collections::{HashMap, HashSet};

pub struct RunRow<'a> {
    pub run: &'a Run,
    pub agents: Vec<&'a Session>,
    pub working: bool,
    pub waiting: bool,
    pub past: bool,
}

pub struct Member<'a> {
    pub node: &'a Node,
    pub attempt: usize,
}

pub struct ProjectRows<'a> {
    pub runs: Vec<RunRow<'a>>,
    pub project: &'a Project,
    /// Rows with a spinner, including nested sessions even when their branch is closed.
    pub working_children: usize,
    /// The queue runs independently of the project's visible sessions.
    pub merge_step: Option<&'a str>,
    pub count: usize,
    pub selected: bool,
    pub children: HashMap<Option<SessionId>, Vec<&'a Session>>,
}

pub struct Model<'a> {
    pub layouts: &'a PaneLayouts,
    pub active: Option<SessionId>,
    pub has_projects: bool,
    pub projects: Vec<ProjectRows<'a>>,
    pub members: HashMap<SessionId, Member<'a>>,
    pub managers: Vec<&'a Session>,
    pub activity: HashMap<SessionId, Activity>,
    pub waiting: usize,
    /// The titles of the sessions counted in `waiting`.
    pub waiting_titles: Vec<&'a str>,
    pub working: usize,
    /// The projects' icons, once they have been read.
    pub icons: Option<&'a Icons>,
}

impl<'a> Model<'a> {
    pub fn new(
        workspace: &'a Workspace,
        layouts: &'a PaneLayouts,
        selected: Option<ProjectId>,
        active: Option<SessionId>,
        mut activity_for: impl FnMut(&Session) -> Activity,
    ) -> Self {
        let selected = selected.filter(|_| layouts.view == WorkspaceView::Project);
        let mut model = Self {
            layouts,
            active: active.filter(|_| selected.is_some()),
            has_projects: workspace.projects.iter().any(Project::is_user_project),
            projects: Vec::new(),
            members: HashMap::new(),
            managers: Vec::new(),
            activity: HashMap::new(),
            waiting: 0,
            waiting_titles: Vec::new(),
            working: 0,
            icons: None,
        };
        let manager_projects: HashSet<_> = workspace
            .projects
            .iter()
            .filter(|p| p.manager)
            .map(|p| p.id)
            .collect();
        for session in &workspace.sessions {
            if !layouts.sidebar_session_visible(session) {
                continue;
            }
            let activity = activity_for(session);
            // Counts are workspace-wide, even when the project list is filtered.
            if activity::dashboard_eligible(workspace, session) {
                model.working += usize::from(activity.working);
                if activity.waiting_for_user() {
                    model.waiting += 1;
                    model.waiting_titles.push(&session.title);
                }
            }
            if session.role == SessionRole::Coordinator
                || manager_projects.contains(&session.project_id)
            {
                model.managers.push(session);
            }
            model.activity.insert(session.id, activity);
        }
        model.managers.sort_by_key(|s| (s.is_archived(), s.paused));
        // At most one merge runs per project. Scan the queue history once per frame.
        let merging: HashMap<_, _> = workspace
            .integrations
            .iter()
            .filter(|job| job.status.is_active())
            .filter_map(|job| Some((job.project_id, job.merge.as_ref()?.step.trim())))
            .collect();
        for project in workspace
            .projects
            .iter()
            .filter(|p| layouts.project_filter.includes(p))
        {
            let Some(rows) = layouts.sidebar_project_sessions(project, &workspace.sessions) else {
                continue;
            };
            if project.miscellaneous
                && rows
                    .iter()
                    .any(|s| Some(s.id) == model.active && s.is_archived())
            {
                model.active = None;
            }
            let count = rows.len();
            let visible: HashMap<_, _> = rows.iter().map(|&s| (s.id, s)).collect();
            let mut runs = Vec::new();
            for workflow in workspace
                .workflows
                .iter()
                .filter(|w| w.project == project.id)
            {
                for run in workflow.runs.iter().rev() {
                    let mut agents = Vec::new();
                    let mut working = false;
                    let mut waiting = false;
                    for (node, attempt, id) in run.agents() {
                        let Some(&session) = visible.get(&id) else {
                            continue;
                        };
                        if session.subsession || model.members.contains_key(&id) {
                            continue;
                        }
                        model.members.insert(id, Member { node, attempt });
                        let activity = &model.activity[&id];
                        working |= activity.working;
                        waiting |= activity.waiting_for_user();
                        agents.push(session);
                    }
                    let active = run.active();
                    if active || !agents.is_empty() {
                        runs.push(RunRow {
                            run,
                            agents,
                            working,
                            waiting,
                            past: !active && !working && !waiting,
                        });
                    }
                }
            }
            runs.sort_by_key(|row| std::cmp::Reverse(row.run.started));
            let mut children = HashMap::<_, Vec<_>>::new();
            let mut working_children = 0;
            for session in rows {
                working_children += usize::from(model.activity[&session.id].working);
                if model.members.contains_key(&session.id) {
                    continue;
                }
                // A visible child whose parent is filtered out becomes a root.
                let parent = session.parent_session_id.filter(|id| {
                    !project.miscellaneous && session.subsession && visible.contains_key(id)
                });
                children.entry(parent).or_default().push(session);
            }
            model.projects.push(ProjectRows {
                runs,
                project,
                selected: selected == Some(project.id),
                working_children,
                merge_step: merging.get(&project.id).copied(),
                count,
                children,
            });
        }
        model.projects.sort_by_key(|p| p.project.miscellaneous);
        model
    }

    pub fn manager_selected(&self) -> bool {
        self.managers.iter().any(|s| Some(s.id) == self.active)
    }
}
