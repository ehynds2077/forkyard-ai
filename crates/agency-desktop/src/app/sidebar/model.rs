//! One snapshot of the workspace per frame, independent of sidebar appearance.
use crate::{
    app::{
        dashboard,
        panes::{PaneLayouts, WorkspaceView},
    },
    session::activity::{self, Activity},
};
use agency_core::{Project, ProjectId, Session, SessionId, SessionRole, Workspace};
use eframe::egui::Color32;
use std::collections::{HashMap, HashSet};

pub struct ProjectRows<'a> {
    pub project: &'a Project,
    pub color: Color32,
    /// Working agents across the project, including coordinators in Manager.
    pub working: usize,
    /// Rows with a spinner, including nested sessions even when their branch is closed.
    pub working_children: usize,
    pub count: usize,
    pub selected: bool,
    pub children: HashMap<Option<SessionId>, Vec<&'a Session>>,
}

pub struct Model<'a> {
    pub layouts: &'a PaneLayouts,
    pub current_project: Option<ProjectId>,
    pub active: Option<SessionId>,
    pub has_projects: bool,
    pub projects: Vec<ProjectRows<'a>>,
    pub managers: Vec<&'a Session>,
    pub activity: HashMap<SessionId, Activity>,
    pub waiting: usize,
    pub working: usize,
}

impl<'a> Model<'a> {
    pub fn new(
        workspace: &'a Workspace,
        layouts: &'a PaneLayouts,
        selected: Option<ProjectId>,
        active: Option<SessionId>,
        mut activity_for: impl FnMut(&Session) -> Activity,
    ) -> Self {
        let current_project = selected;
        let selected = selected.filter(|_| layouts.view == WorkspaceView::Project);
        let mut model = Self {
            layouts,
            current_project,
            active: active.filter(|_| selected.is_some()),
            has_projects: workspace.projects.iter().any(Project::is_user_project),
            projects: Vec::new(),
            managers: Vec::new(),
            activity: HashMap::new(),
            waiting: 0,
            working: 0,
        };
        let colors = dashboard::project_colors(&workspace.projects);
        let mut working = HashMap::<ProjectId, usize>::new();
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
            if activity::eligible(session) && activity.working {
                *working.entry(session.project_id).or_default() += 1;
            }
            // Counts are workspace-wide, even when the project list is filtered.
            if activity::dashboard_eligible(workspace, session) {
                model.working += usize::from(activity.working);
                model.waiting += usize::from(activity.waiting_for_user());
            }
            if session.role == SessionRole::Coordinator
                || manager_projects.contains(&session.project_id)
            {
                model.managers.push(session);
            }
            model.activity.insert(session.id, activity);
        }
        model.managers.sort_by_key(|s| (s.is_archived(), s.paused));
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
            let visible: HashSet<_> = rows.iter().map(|s| s.id).collect();
            let mut children = HashMap::<_, Vec<_>>::new();
            let mut working_children = 0;
            for session in rows {
                working_children += usize::from(model.activity[&session.id].working);
                // A visible child whose parent is filtered out becomes a root.
                let parent = session.parent_session_id.filter(|id| {
                    !project.miscellaneous && session.subsession && visible.contains(id)
                });
                children.entry(parent).or_default().push(session);
            }
            model.projects.push(ProjectRows {
                project,
                selected: selected == Some(project.id),
                color: colors[&project.id],
                working: working.get(&project.id).copied().unwrap_or_default(),
                working_children,
                count,
                children,
            });
        }
        model.projects.sort_by_key(|p| p.project.miscellaneous);
        model
    }

    pub fn focused_project(&self) -> Option<&ProjectRows<'a>> {
        self.projects
            .iter()
            .find(|rows| Some(rows.project.id) == self.current_project)
            .or_else(|| self.projects.first())
    }

    pub fn manager_selected(&self) -> bool {
        self.managers.iter().any(|s| Some(s.id) == self.active)
    }
}
