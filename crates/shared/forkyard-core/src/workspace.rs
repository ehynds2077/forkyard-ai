//! The saved workspace that owns every record. The methods that change one
//! kind of record are next to that record's types.
use std::collections::BTreeMap;

use anyhow::{Result, bail, ensure};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    CompanionMessage, DeletedSessionWorktree, IntegrationJob, IntegrationStatus,
    ManagerNotification, Project, Session, SessionId, SessionKind, SessionRole, SessionStatus,
    SessionTerminal, SubsessionMessage, Todo, TodoKind, TodoOwner, TodoSection, UserQuestion,
};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Workspace {
    /// Session-host outbox cursor, committed atomically with applied state changes.
    #[serde(default)]
    pub runtime_checkpoint: Option<(Uuid, u64)>,
    pub schema_version: u32,
    pub projects: Vec<Project>,
    pub sessions: Vec<Session>,
    #[serde(default)]
    pub terminals: Vec<SessionTerminal>,
    /// Insertion order is queue order; completed jobs remain as history.
    pub integrations: Vec<IntegrationJob>,
    #[serde(default)]
    pub questions: Vec<UserQuestion>,
    #[serde(default)]
    pub manager_notifications: Vec<ManagerNotification>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub subsession_messages: Vec<SubsessionMessage>,
    /// Child-to-parent messages stay available for cursor-based reads.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub subsession_inbox: Vec<SubsessionMessage>,
    /// FIFO messages and recent receipts for idempotent companion submissions.
    #[serde(default)]
    pub companion_messages: Vec<CompanionMessage>,
    /// Persist cleanup intent until stopped runtimes have released their history files.
    #[serde(default)]
    pub pending_session_deletions: Vec<SessionId>,
    /// Sessions whose managed checkouts are waiting for cleanup.
    #[serde(default)]
    pub pending_worktree_cleanup: Vec<SessionId>,
    /// Checkout identities and cleanup consent outlive their owning session.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub deleted_session_worktrees: BTreeMap<SessionId, Vec<DeletedSessionWorktree>>,
    /// In the order the user sees them, across every project and session.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub todos: Vec<Todo>,
    /// The sections of every list, each list's in the order the user sees them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub todo_sections: Vec<TodoSection>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub workflows: Vec<crate::workflow::Workflow>,
}

impl Default for Workspace {
    fn default() -> Self {
        Self {
            schema_version: 1,
            runtime_checkpoint: None,
            projects: vec![],
            sessions: vec![],
            terminals: vec![],
            integrations: vec![],
            questions: vec![],
            manager_notifications: vec![],
            subsession_messages: vec![],
            subsession_inbox: vec![],
            companion_messages: vec![],
            pending_session_deletions: vec![],
            pending_worktree_cleanup: vec![],
            deleted_session_worktrees: BTreeMap::new(),
            todos: vec![],
            todo_sections: vec![],
            workflows: vec![],
        }
    }
}

impl Workspace {
    /// Whether viewers would be shown the same workspace. The runtime
    /// checkpoint only orders the backend's replay of host updates, and it
    /// advances with each of them. A new field must be compared here too.
    pub fn same_for_viewers(&self, other: &Workspace) -> bool {
        let Workspace {
            runtime_checkpoint: _,
            schema_version,
            projects,
            sessions,
            terminals,
            integrations,
            questions,
            manager_notifications,
            subsession_messages,
            subsession_inbox,
            companion_messages,
            pending_session_deletions,
            pending_worktree_cleanup,
            deleted_session_worktrees,
            todos,
            todo_sections,
            workflows,
        } = self;
        *schema_version == other.schema_version
            && *projects == other.projects
            && *sessions == other.sessions
            && *terminals == other.terminals
            && *integrations == other.integrations
            && *questions == other.questions
            && *manager_notifications == other.manager_notifications
            && *subsession_messages == other.subsession_messages
            && *subsession_inbox == other.subsession_inbox
            && *companion_messages == other.companion_messages
            && *pending_session_deletions == other.pending_session_deletions
            && *pending_worktree_cleanup == other.pending_worktree_cleanup
            && *deleted_session_worktrees == other.deleted_session_worktrees
            && *todos == other.todos
            && *todo_sections == other.todo_sections
            && *workflows == other.workflows
    }

    /// Preserve connection intent while marking vanished processes as interrupted.
    /// Provisioning and integration still require explicit reconciliation.
    pub fn recover_after_restart(&mut self) -> bool {
        let mut changed = false;
        for session in &mut self.sessions {
            if session.resume_on_startup && !session.can_auto_resume() {
                session.resume_on_startup = false;
                changed = true;
            }
            if matches!(
                session.status,
                SessionStatus::Provisioning
                    | SessionStatus::Running
                    | SessionStatus::NeedsInput
                    | SessionStatus::Integrating
            ) {
                session.status = SessionStatus::Interrupted;
                session.last_error = if session.can_auto_resume() {
                    None
                } else {
                    Some("Forkyard restarted. Reconnect the agent or check any interrupted setup before continuing.".into())
                };
                changed = true;
            }
        }
        for job in &mut self.integrations {
            if job.status.is_active() && job.merge.is_none() {
                job.status = IntegrationStatus::Blocked;
                job.last_error =
                    Some("Integration was interrupted; verify the target before retrying.".into());
                changed = true;
            }
        }
        changed
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.schema_version == 1,
            "Unsupported workspace schema {}",
            self.schema_version
        );
        let mut project_ids = std::collections::HashSet::new();
        for project in &self.projects {
            ensure!(project_ids.insert(project.id), "Duplicate project ID");
            ensure!(
                project.repository.is_absolute(),
                "Repository path must be absolute"
            );
            for folder in &project.additional_folders {
                ensure!(folder.path.is_absolute(), "Folder path must be absolute");
            }
        }
        let mut workflow_ids = std::collections::HashSet::new();
        for workflow in &self.workflows {
            ensure!(
                workflow_ids.insert(workflow.id) && project_ids.contains(&workflow.project),
                "Invalid project workflow"
            );
            for run in &workflow.runs {
                ensure!(
                    run.graph.nodes.len() == run.steps.len()
                        && run
                            .graph
                            .nodes
                            .iter()
                            .all(|node| run.steps.contains_key(&node.id))
                        && run
                            .graph
                            .edges
                            .iter()
                            .all(|e| run.steps.contains_key(&e.from)
                                && run.steps.contains_key(&e.to)),
                    "Invalid workflow run snapshot"
                );
            }
        }
        let mut session_ids = std::collections::HashSet::new();
        for session in &self.sessions {
            ensure!(session_ids.insert(session.id), "Duplicate session ID");
            ensure!(
                project_ids.contains(&session.project_id),
                "Session refers to a missing project"
            );
        }
        let mut job_ids = std::collections::HashSet::new();
        let mut deletion_ids = std::collections::HashSet::new();
        for id in &self.pending_session_deletions {
            ensure!(
                !session_ids.contains(id),
                "Cannot delete an existing session's history"
            );
            ensure!(deletion_ids.insert(id), "Duplicate session deletion");
        }
        let mut terminal_ids = std::collections::HashSet::new();
        for tab in &self.terminals {
            ensure!(terminal_ids.insert(tab.id), "Duplicate terminal ID");
            ensure!(
                tab.id == tab.session || !session_ids.contains(&tab.id),
                "Terminal ID conflicts with a session"
            );
            ensure!(
                session_ids.contains(&tab.session)
                    || (tab.closed && deletion_ids.contains(&tab.id)),
                "Terminal refers to a missing session"
            );
        }
        let mut active_projects = std::collections::HashSet::new();
        for job in &self.integrations {
            ensure!(job_ids.insert(job.id), "Duplicate integration ID");
            let session = self.session(job.session_id)?;
            ensure!(
                session.project_id == job.project_id,
                "Integration project mismatch"
            );
            if job.status.is_active() && !active_projects.insert(job.project_id) {
                bail!("More than one active integration for a project");
            }
        }
        for question in &self.questions {
            ensure!(
                session_ids.contains(&question.from_session),
                "Question refers to a missing session"
            );
        }
        let owned = |owner: TodoOwner| match owner {
            TodoOwner::Project(id) => project_ids.contains(&id),
            TodoOwner::Session(id) => session_ids.contains(&id),
        };
        let mut todo_ids = std::collections::HashSet::new();
        let mut sections = std::collections::HashMap::new();
        for section in &self.todo_sections {
            ensure!(todo_ids.insert(section.id), "Duplicate todo section ID");
            ensure!(
                owned(section.owner),
                "Todo section refers to a missing project or session"
            );
            sections.insert(section.id, section.owner);
        }
        for todo in &self.todos {
            ensure!(todo_ids.insert(todo.id), "Duplicate todo ID");
            ensure!(
                owned(todo.owner),
                "Todo refers to a missing project or session"
            );
            ensure!(
                todo.section
                    .is_none_or(|id| sections.get(&id) == Some(&todo.owner)),
                "Todo is in a section of another list"
            );
            ensure!(
                todo.kind == TodoKind::Todo || !todo.done,
                "A note cannot be completed"
            );
            for image in &todo.images {
                ensure!(todo_ids.insert(image.id), "Duplicate todo image ID");
            }
        }
        for notification in &self.manager_notifications {
            ensure!(
                self.session(notification.manager)?.role == SessionRole::Coordinator,
                "Notification needs a manager session"
            );
        }
        let mut message_ids = std::collections::HashSet::new();
        for message in &self.companion_messages {
            ensure!(
                message_ids.insert(message.id),
                "Duplicate companion message ID"
            );
            ensure!(
                self.session(message.session_id)?.kind == SessionKind::Agent,
                "Companion message needs an agent session"
            );
        }
        Ok(())
    }
}
