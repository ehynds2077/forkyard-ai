//! Sessions: their agents, lifecycle, worktrees and terminals.
use std::path::PathBuf;

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{IntegrationStatus, ProjectFolder, ProjectId, TodoOwner, Workspace};

pub type SessionId = Uuid;

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum Provider {
    #[default]
    Codex,
    Claude,
    #[serde(rename = "opencode", alias = "open_code")]
    OpenCode,
    Pi,
    Antigravity,
}

impl Provider {
    pub fn label(self) -> &'static str {
        match self {
            Self::Codex => "Codex",
            Self::Claude => "Claude Code",
            Self::OpenCode => "OpenCode",
            Self::Pi => "Pi",
            Self::Antigravity => "Antigravity",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionRole {
    #[default]
    Worker,
    Coordinator,
    Integrator,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionStatus {
    Queued,
    Provisioning,
    Idle,
    Running,
    NeedsInput,
    ReadyToIntegrate,
    Integrating,
    Integrated,
    Interrupted,
    Failed,
    /// Also reads "completed", which workspaces saved before the merge queue may hold.
    #[serde(alias = "completed")]
    Archived,
}

impl SessionStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::Queued => "Queued",
            Self::Provisioning => "Creating worktree",
            Self::Idle => "Idle",
            Self::Running => "Working",
            Self::NeedsInput => "Needs your input",
            Self::ReadyToIntegrate => "Ready to integrate",
            Self::Integrating => "Integrating",
            Self::Integrated => "Integrated",
            Self::Interrupted => "Interrupted",
            Self::Failed => "Needs attention",
            Self::Archived => "Archived",
        }
    }

    pub fn needs_attention(self) -> bool {
        matches!(self, Self::NeedsInput | Self::Interrupted | Self::Failed)
    }

    pub fn can_transition_to(self, next: Self) -> bool {
        use SessionStatus::*;
        matches!(
            (self, next),
            (Queued, Provisioning)
                | (Provisioning, Idle | Interrupted | Failed)
                | (Idle, Running | NeedsInput | Interrupted | Failed | Archived)
                | (
                    Running,
                    NeedsInput | ReadyToIntegrate | Interrupted | Failed | Idle
                )
                | (NeedsInput, Running | Idle | Interrupted | Failed)
                | (ReadyToIntegrate, Integrating | Running | Archived)
                | (
                    Integrating,
                    Integrated | ReadyToIntegrate | Interrupted | Failed
                )
                | (Integrated, Archived)
                | (
                    Interrupted | Failed,
                    Provisioning | Idle | Running | ReadyToIntegrate | Archived
                )
                | (Queued, Archived)
        )
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionKind {
    #[default]
    Agent,
    Terminal,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AdditionalWorktree {
    pub repository: PathBuf,
    pub worktree: ManagedWorktree,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DeletedSessionWorktree {
    pub repository: PathBuf,
    pub worktree: ManagedWorktree,
    /// Older viewers only confirmed removal of clean checkouts.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub discard_local_files: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ManagedWorktree {
    pub path: PathBuf,
    pub branch: String,
    pub base_commit: String,
}

/// Where an imported conversation came from.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ImportedSession {
    /// The folder its agent keeps its data in.
    pub home: PathBuf,
    pub transcript: Option<PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Session {
    /// Saved as `codex_options` before other agents took a model.
    #[serde(
        default,
        alias = "codex_options",
        skip_serializing_if = "Option::is_none"
    )]
    pub model_options: Option<ModelOptions>,
    /// A temporary review in an existing checkout; never owns it for cleanup.
    #[serde(default)]
    pub worktree_review: bool,
    #[serde(default)]
    pub bulk_worktree_cleanup: bool,
    #[serde(default)]
    pub worktree_cleanup_paths: Vec<PathBuf>,
    /// The user asked this agent to prepare and then archive its session.
    #[serde(default)]
    pub archive_requested: bool,
    #[serde(default)]
    pub archive_prompt_pending: bool,
    /// The agent confirmed cleanup; the controller archives after the tool reply is returned.
    #[serde(default)]
    pub archive_ready: bool,
    #[serde(default)]
    pub archive_summary: Option<String>,
    pub id: SessionId,
    pub project_id: ProjectId,
    pub title: String,
    pub prompt: String,
    /// Only new, automatically titled sessions may accept an initial agent name.
    /// Missing in older workspaces: preserve their existing names.
    #[serde(default)]
    pub initial_name_pending: bool,
    /// The agent runs Forkyard's commands from its shell. Missing in older
    /// workspaces: agents in those sessions were told to use MCP tools, and
    /// keep them.
    #[serde(default)]
    pub cli_commands: bool,
    pub provider: Provider,
    pub role: SessionRole,
    pub status: SessionStatus,
    pub worktree: Option<ManagedWorktree>,
    pub provider_session_id: Option<String>,
    pub last_error: Option<String>,
    /// Connection intent, independent of whether the agent is busy or idle.
    /// Cleared by an explicit stop, process exit, or failed reconnect.
    #[serde(default)]
    pub resume_on_startup: bool,
    /// The user has acknowledged this session and set it aside. This does not
    /// change its process, conversation, or integration lifecycle.
    #[serde(default)]
    pub paused: bool,
    /// The user has looked at this session since its last new activity, so a
    /// stopped agent is shown as settled rather than new. Cleared by new work.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub seen: bool,
    #[serde(default)]
    pub archived_from: Option<SessionStatus>,
    /// Saved as `imported_codex` before other agents could be imported from.
    #[serde(default, alias = "imported_codex")]
    pub imported: Option<ImportedSession>,
    #[serde(default)]
    pub kind: SessionKind,
    #[serde(default)]
    pub additional_worktrees: Vec<AdditionalWorktree>,
    #[serde(default)]
    pub working_directory: Option<PathBuf>,
    #[serde(default)]
    pub parent_session_id: Option<SessionId>,
    /// Delegated by a worker and integrated through that worker's branch.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub subsession: bool,
    #[serde(default)]
    pub folders: Vec<ProjectFolder>,
}

impl Session {
    /// Archived sessions are excluded from live agent and terminal operations.
    pub fn is_archived(&self) -> bool {
        self.status == SessionStatus::Archived
    }

    pub fn can_auto_resume(&self) -> bool {
        self.resume_on_startup
            && self.kind == SessionKind::Agent
            && self
                .provider_session_id
                .as_ref()
                .is_some_and(|id| !id.trim().is_empty())
            && matches!(
                self.status,
                SessionStatus::Idle
                    | SessionStatus::Running
                    | SessionStatus::NeedsInput
                    | SessionStatus::Interrupted
            )
    }
}

pub const MAX_ACTIVE_SUBSESSIONS: usize = 5;

/// The model and effort an agent is launched with. Each is the name its own
/// CLI takes, so a new model or level needs no change here; `None` leaves the
/// CLI's configured default.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ModelOptions {
    pub model: Option<String>,
    pub reasoning_effort: Option<String>,
}

impl ModelOptions {
    /// From names kept as text, where an empty one leaves the CLI's default.
    /// `None` when both do.
    pub fn named(model: &str, reasoning_effort: &str) -> Option<Self> {
        let chosen = |value: &str| (!value.is_empty()).then(|| value.to_owned());
        let options = Self {
            model: chosen(model),
            reasoning_effort: chosen(reasoning_effort),
        };
        (options != Self::default()).then_some(options)
    }

    pub fn validate(&self) -> Result<()> {
        if let Some(model) = &self.model {
            ensure!(
                !model.is_empty()
                    && model.len() <= 128
                    && !model.starts_with('-')
                    && !model.chars().any(char::is_whitespace)
                    && !model.chars().any(char::is_control),
                "Enter a model ID"
            );
        }
        if let Some(effort) = &self.reasoning_effort {
            ensure!(
                effort.starts_with(|c: char| c.is_ascii_lowercase())
                    && effort.len() <= 32
                    && effort.chars().all(|c| c.is_ascii_lowercase()
                        || c.is_ascii_digit()
                        || c == '_'
                        || c == '-'),
                "Unknown effort level"
            );
        }
        Ok(())
    }
}

/// As many presets as are kept. The New session dialog lists them all.
pub const MAX_AGENT_PRESETS: usize = 24;

/// An agent, model and effort saved under a name, to start a session with in
/// one choice. The model and effort are as the agent's CLI names them; an
/// empty one leaves the CLI's default.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentPreset {
    pub name: String,
    pub provider: Provider,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reasoning_effort: String,
}

impl AgentPreset {
    /// What the agent is started with, or `None` to leave its defaults.
    pub fn options(&self) -> Option<ModelOptions> {
        ModelOptions::named(&self.model, &self.reasoning_effort)
    }

    /// Whether this starts the same agent the same way as `other`, whatever
    /// either is called.
    pub fn same_choice(&self, other: &Self) -> bool {
        (self.provider, &self.model, &self.reasoning_effort)
            == (other.provider, &other.model, &other.reasoning_effort)
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(
            !self.name.is_empty()
                && self.name == self.name.trim()
                && self.name.chars().count() <= 40
                && !self.name.chars().any(char::is_control),
            "Name the preset in 40 characters or fewer"
        );
        self.options().map_or(Ok(()), |options| options.validate())
    }

    /// Checks a whole list, as it is saved: each preset, and that no two
    /// share a name.
    pub fn validate_all(presets: &[Self]) -> Result<()> {
        ensure!(
            presets.len() <= MAX_AGENT_PRESETS,
            "Forkyard keeps up to {MAX_AGENT_PRESETS} presets"
        );
        for (index, preset) in presets.iter().enumerate() {
            preset.validate()?;
            ensure!(
                !presets[..index]
                    .iter()
                    .any(|other| other.name == preset.name),
                "Two presets are named “{}”",
                preset.name
            );
        }
        Ok(())
    }
}

/// A user-owned shell within a session, separate from its agent process.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SessionTerminal {
    pub id: Uuid,
    pub session: SessionId,
    pub title: String,
    #[serde(default)]
    pub closed: bool,
    /// The project command this tab was opened to run. Running the command
    /// again replaces the tab.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<Uuid>,
}

impl Workspace {
    pub fn primary_terminal(&self, session: SessionId) -> Uuid {
        self.session_terminals(session)
            .next()
            .map_or(session, |tab| tab.id)
    }

    pub fn terminal_owner(&self, terminal: Uuid) -> SessionId {
        self.terminals
            .iter()
            .find(|tab| tab.id == terminal)
            .map_or(terminal, |tab| tab.session)
    }

    pub fn session_terminals(&self, session: SessionId) -> impl Iterator<Item = &SessionTerminal> {
        self.terminals
            .iter()
            .filter(move |tab| tab.session == session && !tab.closed)
    }

    pub fn create_session(
        &mut self,
        project_id: ProjectId,
        title: impl Into<String>,
        prompt: impl Into<String>,
        provider: Provider,
        role: SessionRole,
    ) -> Result<SessionId> {
        ensure!(
            self.projects.iter().any(|p| p.id == project_id),
            "Project not found"
        );
        let title = title.into();
        let prompt = prompt.into();
        ensure!(!title.trim().is_empty(), "Give the session a title");
        let id = Uuid::new_v4();
        let folders = self
            .projects
            .iter()
            .find(|p| p.id == project_id)
            .expect("project checked")
            .folders();
        self.sessions.push(Session {
            model_options: None,
            worktree_review: false,
            bulk_worktree_cleanup: false,
            worktree_cleanup_paths: vec![],
            archive_requested: false,
            archive_prompt_pending: false,
            archive_ready: false,
            archive_summary: None,
            id,
            project_id,
            title,
            prompt,
            initial_name_pending: false,
            cli_commands: true,
            provider,
            role,
            status: SessionStatus::Queued,
            worktree: None,
            provider_session_id: None,
            last_error: None,
            resume_on_startup: false,
            paused: false,
            seen: false,
            archived_from: None,
            imported: None,
            kind: SessionKind::Agent,
            additional_worktrees: vec![],
            working_directory: None,
            parent_session_id: None,
            subsession: false,
            folders,
        });
        Ok(id)
    }

    pub fn session(&self, id: SessionId) -> Result<&Session> {
        self.sessions
            .iter()
            .find(|s| s.id == id)
            .ok_or_else(|| anyhow::anyhow!("Session not found"))
    }

    pub fn rename_session(&mut self, id: SessionId, title: &str) -> Result<()> {
        let title = title.trim();
        ensure!(!title.is_empty(), "Give the session a name");
        ensure!(
            !title.chars().any(char::is_control),
            "Use a single line for the session name"
        );
        let session = self.session_mut(id)?;
        session.title = title.to_owned();
        session.initial_name_pending = false;
        Ok(())
    }

    pub fn name_session_from_task(&mut self, id: SessionId, title: &str) -> Result<()> {
        let session = self.session(id)?;
        ensure!(
            session.initial_name_pending
                && session.kind == SessionKind::Agent
                && session.role == SessionRole::Worker
                && !session.is_archived(),
            "Initial session naming is closed; keep the existing name"
        );
        let title = title.trim();
        ensure!(
            (1..=3).contains(&title.split_whitespace().count()) && title.chars().count() <= 32,
            "Use a short session name: 1–3 words, at most 32 characters"
        );
        self.rename_session(id, title)
    }

    pub fn set_session_paused(&mut self, id: SessionId, paused: bool) -> Result<()> {
        if paused {
            self.check_session_removal(id)?;
        }
        let session = self.session_mut(id)?;
        ensure!(
            session.kind == SessionKind::Agent && !session.is_archived(),
            "Only unarchived agent sessions can be paused"
        );
        ensure!(
            !paused
                || !matches!(
                    session.status,
                    SessionStatus::Queued
                        | SessionStatus::Provisioning
                        | SessionStatus::Integrating
                ),
            "Wait for this session's work to finish before pausing it"
        );
        session.paused = paused;
        Ok(())
    }

    pub fn check_session_removal(&self, id: SessionId) -> Result<()> {
        let session = self.session(id)?;
        ensure!(
            !self.integrations.iter().any(|j| j.status.is_active()
                && j.merge.as_ref().is_some_and(|work| work.agent == Some(id))),
            "Stop the assigned merge agent before removing it"
        );
        ensure!(
            !matches!(
                session.status,
                SessionStatus::Provisioning | SessionStatus::Integrating
            ),
            "Wait for this session's setup or integration to finish"
        );
        ensure!(
            !self.integrations.iter().any(|job| job.session_id == id
                && (job.status == IntegrationStatus::Queued || job.status.is_active())),
            "Finish this session's queued integration first"
        );
        Ok(())
    }

    pub fn archive_session(&mut self, id: SessionId) -> Result<()> {
        self.check_session_removal(id)?;
        let session = self.session_mut(id)?;
        ensure!(!session.is_archived(), "Session is already archived");
        session.archived_from = Some(match session.status {
            SessionStatus::Running | SessionStatus::NeedsInput => SessionStatus::Idle,
            status => status,
        });
        session.status = SessionStatus::Archived;
        session.resume_on_startup = false;
        session.paused = false;
        session.archive_requested = false;
        session.archive_prompt_pending = false;
        session.archive_ready = false;
        self.release_todos(id);
        Ok(())
    }

    pub fn check_session_restore(&self, id: SessionId) -> Result<()> {
        let session = self.session(id)?;
        ensure!(session.is_archived(), "Session is not archived");
        if session.subsession
            && let Some(parent) = session.parent_session_id
        {
            self.check_subsession_capacity(parent)?;
        }
        Ok(())
    }

    pub fn restore_session(&mut self, id: SessionId) -> Result<()> {
        self.check_session_restore(id)?;
        let session = self.session_mut(id)?;
        session.status = match session.archived_from.take() {
            Some(
                status @ (SessionStatus::Queued
                | SessionStatus::Idle
                | SessionStatus::ReadyToIntegrate
                | SessionStatus::Integrated
                | SessionStatus::Interrupted
                | SessionStatus::Failed),
            ) => status,
            _ => SessionStatus::Idle,
        };
        // Restoring makes the session visible; connecting remains an explicit action.
        session.resume_on_startup = false;
        Ok(())
    }

    pub fn check_subsession_capacity(&self, parent: SessionId) -> Result<()> {
        ensure!(
            self.sessions
                .iter()
                .filter(|s| s.subsession && s.parent_session_id == Some(parent) && !s.is_archived())
                .count()
                < MAX_ACTIVE_SUBSESSIONS,
            "A worker can have at most {MAX_ACTIVE_SUBSESSIONS} unarchived subsessions"
        );
        Ok(())
    }

    pub fn delete_session(&mut self, id: SessionId) -> Result<()> {
        self.check_session_removal(id)?;
        self.release_todos(id);
        self.todos
            .retain(|todo| todo.owner != TodoOwner::Session(id));
        self.todo_sections
            .retain(|section| section.owner != TodoOwner::Session(id));
        self.sessions.retain(|session| session.id != id);
        for session in &mut self.sessions {
            if session.parent_session_id == Some(id) {
                session.parent_session_id = None;
            }
        }
        self.questions
            .retain(|question| question.from_session != id);
        self.manager_notifications
            .retain(|notification| notification.manager != id);
        self.subsession_messages
            .retain(|message| message.sender != id && message.recipient != id);
        self.subsession_inbox
            .retain(|message| message.sender != id && message.recipient != id);
        self.companion_messages
            .retain(|message| message.session_id != id);
        self.integrations.retain(|job| job.session_id != id);
        for terminal in self.terminals.iter_mut().filter(|tab| tab.session == id) {
            terminal.closed = true;
            if terminal.id != id && !self.pending_session_deletions.contains(&terminal.id) {
                self.pending_session_deletions.push(terminal.id);
            }
        }
        self.pending_session_deletions.push(id);
        Ok(())
    }

    pub fn working_folders(&self, id: SessionId) -> Result<Vec<PathBuf>> {
        let session = self.session(id)?;
        let project = self
            .projects
            .iter()
            .find(|p| p.id == session.project_id)
            .ok_or_else(|| anyhow::anyhow!("Project not found"))?;
        let primary = session
            .working_directory
            .clone()
            .or_else(|| session.worktree.as_ref().map(|w| w.path.clone()))
            .unwrap_or_else(|| project.repository.clone());
        let mut result = vec![primary];
        let folders = if session.folders.is_empty() {
            project.folders()
        } else {
            session.folders.clone()
        };
        for folder in folders.iter().skip(1) {
            if let Some(worktree) = session
                .additional_worktrees
                .iter()
                .find(|w| w.repository == folder.path)
            {
                result.push(worktree.worktree.path.clone());
            } else if !session.subsession {
                result.push(folder.path.clone());
            }
        }
        Ok(result)
    }

    pub fn session_mut(&mut self, id: SessionId) -> Result<&mut Session> {
        self.sessions
            .iter_mut()
            .find(|s| s.id == id)
            .ok_or_else(|| anyhow::anyhow!("Session not found"))
    }

    pub fn transition(&mut self, id: SessionId, next: SessionStatus) -> Result<()> {
        let session = self.session_mut(id)?;
        ensure!(
            session.status.can_transition_to(next),
            "Cannot change {} to {}",
            session.status.label(),
            next.label()
        );
        // Queue operations own these transitions and their corresponding job changes.
        ensure!(
            !matches!(next, SessionStatus::Integrating | SessionStatus::Integrated),
            "Use the integration queue to change this status"
        );
        session.status = next;
        session.last_error = None;
        Ok(())
    }
}
