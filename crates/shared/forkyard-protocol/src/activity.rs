//! Whether a session is working, waiting for the user or settled. The app and
//! the backend's counts share these rules.
use crate::agent::ChatPhase;
use forkyard_core::{Session, SessionId, SessionKind, SessionStatus, Workspace};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    Attention,
    Working,
    Ready,
    Offline,
    Paused,
    Archived,
}

impl Group {
    pub fn waiting_for_user(self) -> bool {
        matches!(self, Self::Attention | Self::Ready | Self::Offline)
    }

    pub const ALL: [Self; 5] = [
        Self::Attention,
        Self::Ready,
        Self::Working,
        Self::Offline,
        Self::Paused,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Attention => "Needs attention",
            Self::Working => "Working",
            Self::Ready => "Ready for you",
            Self::Offline => "Disconnected",
            Self::Paused => "Paused",
            Self::Archived => "Archived",
        }
    }
}

#[derive(Clone, Copy, Default)]
pub struct Connection {
    pub running: bool,
    pub reconnecting: bool,
    pub starting: bool,
    pub native_phase: Option<ChatPhase>,
    pub pending_request: bool,
}

pub struct Activity {
    pub group: Group,
    /// Activity and attention are independent: an async question need not stop work.
    pub working: bool,
    pub label: &'static str,
    pub detail: String,
    /// A stopped session the user has already looked at; nothing new.
    pub seen: bool,
}

impl Activity {
    /// Counted by the waiting badges. A stopped session the user has already
    /// seen is not waiting for them.
    pub fn waiting_for_user(&self) -> bool {
        !self.working && !self.seen && self.group.waiting_for_user()
    }
}

pub fn activity(session: &Session, connection: Connection, question: Option<&str>) -> Activity {
    use Group::*;
    use SessionStatus as Status;
    let (group, label, detail) = if session.is_archived() {
        (Archived, "Archived", "This session is archived.".into())
    } else if session.kind == SessionKind::Terminal {
        if connection.running {
            (Working, "Shell running", "This terminal is open.".into())
        } else {
            (
                Offline,
                "Shell stopped",
                "Open this terminal to start a shell.".into(),
            )
        }
    } else if session.paused {
        (
            Paused,
            "Paused",
            "Set aside for now. New activity will bring this session back.".into(),
        )
    } else if let Some(question) = question {
        (Attention, "Question for you", question.to_owned())
    } else if connection.pending_request {
        (
            Attention,
            "Needs input",
            "Open the session to answer a question or review a permission request.".into(),
        )
    } else if session.status == Status::Failed || connection.native_phase == Some(ChatPhase::Failed)
    {
        (
            Attention,
            "Needs attention",
            session
                .last_error
                .clone()
                .unwrap_or_else(|| "Open this session to review the error and reconnect.".into()),
        )
    } else if session.status == Status::Queued {
        (Working, "Queued", "Waiting for this agent to start.".into())
    } else if session.status == Status::Provisioning {
        (
            Working,
            "Setting up",
            "Creating this agent’s working folder.".into(),
        )
    } else if session.status == Status::Integrating {
        (Working, "Integrating", "Integration is in progress.".into())
    } else if connection.reconnecting {
        (
            Working,
            "Reconnecting",
            "Returning to the saved conversation.".into(),
        )
    } else if !connection.running || connection.native_phase == Some(ChatPhase::Stopped) {
        (
            Offline,
            "Disconnected",
            "Open this session to resume its conversation.".into(),
        )
    } else if connection.native_phase == Some(ChatPhase::NeedsInput)
        || (connection.native_phase.is_none() && session.status == Status::NeedsInput)
    {
        (
            Attention,
            "Needs input",
            "Open the agent terminal to respond and continue.".into(),
        )
    } else if (connection.native_phase.is_none() && connection.starting)
        || connection.native_phase == Some(ChatPhase::Starting)
    {
        (
            Working,
            "Starting",
            "Open the terminal to check setup and the agent’s prompt.".into(),
        )
    } else if connection.native_phase == Some(ChatPhase::Working)
        || (connection.native_phase.is_none() && session.status == Status::Running)
    {
        (
            Working,
            "Working",
            "The agent is working on your request.".into(),
        )
    } else if session.status == Status::ReadyToIntegrate {
        (
            Ready,
            "Ready to review",
            "Open the session to review its changes.".into(),
        )
    } else {
        (Ready, "Ready", "Ready for your next message.".into())
    };
    let working = group == Working
        || (group == Attention
            && connection.running
            && session.status != Status::Failed
            && (connection.native_phase == Some(ChatPhase::Working)
                || (connection.native_phase.is_none() && session.status == Status::Running)));
    let label = if working && group == Attention {
        "Working · Needs input"
    } else {
        label
    };
    Activity {
        group,
        working,
        label,
        detail,
        seen: session.seen && group == Ready && !working,
    }
}

pub fn question(workspace: &Workspace, id: SessionId) -> Option<&str> {
    workspace
        .questions
        .iter()
        .find(|q| q.from_session == id && q.is_pending())
        .map(|q| q.text.as_str())
}

pub fn eligible(session: &Session) -> bool {
    session.kind == SessionKind::Agent && !session.is_archived()
}

/// Dashboard cards and aggregate badges only include active projects.
/// Session activity and lifecycle checks still cover inactive projects.
pub fn dashboard_eligible(workspace: &Workspace, session: &Session) -> bool {
    eligible(session)
        && workspace
            .projects
            .iter()
            .any(|project| project.id == session.project_id && !project.inactive)
}

#[cfg(test)]
mod tests {
    use super::*;
    use forkyard_core::{Provider, SessionRole};

    fn session() -> Session {
        let mut workspace = Workspace::default();
        let project = workspace
            .add_project("Project", "/tmp/project".into(), "")
            .unwrap();
        let id = workspace
            .create_session(project, "Agent", "", Provider::Codex, SessionRole::Worker)
            .unwrap();
        workspace.session(id).unwrap().clone()
    }

    #[test]
    fn activity_uses_live_connection_and_prioritizes_questions() {
        let mut session = session();
        session.status = SessionStatus::Running;
        let offline = Connection::default();
        let connected = Connection {
            running: true,
            ..offline
        };
        assert_eq!(activity(&session, offline, None).group, Group::Offline);
        assert_eq!(activity(&session, connected, None).group, Group::Working);
        assert_eq!(
            activity(&session, connected, Some("Which branch?")).group,
            Group::Attention
        );
        assert_eq!(
            activity(&session, offline, Some("Which branch?")).group,
            Group::Attention
        );
        session.status = SessionStatus::NeedsInput;
        assert_eq!(activity(&session, connected, None).group, Group::Attention);
        session.status = SessionStatus::Idle;
        assert_eq!(activity(&session, connected, None).group, Group::Ready);
        assert_eq!(activity(&session, offline, None).group, Group::Offline);
        assert_eq!(
            activity(
                &session,
                Connection {
                    reconnecting: true,
                    ..offline
                },
                None
            )
            .label,
            "Reconnecting"
        );
        assert_eq!(
            activity(
                &session,
                Connection {
                    starting: true,
                    ..connected
                },
                None
            )
            .label,
            "Starting"
        );
        session.status = SessionStatus::Failed;
        assert_eq!(activity(&session, offline, None).group, Group::Attention);
        session.status = SessionStatus::Interrupted;
        assert_eq!(activity(&session, offline, None).group, Group::Offline);
    }

    #[test]
    fn native_readiness_and_pending_requests_override_a_live_working_process() {
        let mut session = session();
        session.status = SessionStatus::Running;
        let mut connection = Connection {
            running: true,
            starting: true,
            native_phase: Some(ChatPhase::Ready),
            ..Default::default()
        };
        let ready = activity(&session, connection, None);
        assert_eq!(ready.label, "Ready");
        assert_eq!(ready.group, Group::Ready);
        assert!(ready.group.waiting_for_user());

        connection.native_phase = Some(ChatPhase::Working);
        assert_eq!(activity(&session, connection, None).group, Group::Working);
        assert!(
            !activity(&session, connection, None)
                .group
                .waiting_for_user()
        );
        // A nonblocking question may still be pending while its turn continues.
        connection.pending_request = true;
        let waiting = activity(&session, connection, None);
        assert_eq!(waiting.label, "Working · Needs input");
        assert_eq!(waiting.group, Group::Attention);
        assert!(waiting.working);
        assert!(!waiting.waiting_for_user());

        connection.native_phase = Some(ChatPhase::NeedsInput);
        let blocked = activity(&session, connection, Some("Which branch?"));
        assert!(!blocked.working);
        assert!(blocked.waiting_for_user());
        connection.native_phase = Some(ChatPhase::Working);
        let nonblocking = activity(&session, connection, Some("Which branch?"));
        assert!(nonblocking.working);
        assert!(!nonblocking.waiting_for_user());
        assert_eq!(nonblocking.detail, "Which branch?");

        connection.pending_request = false;
        connection.native_phase = Some(ChatPhase::Starting);
        assert!(
            !activity(&session, connection, None)
                .group
                .waiting_for_user()
        );
        session.status = SessionStatus::Archived;
        connection.pending_request = true;
        assert_eq!(
            activity(&session, connection, Some("Old question")).group,
            Group::Archived
        );
    }

    #[test]
    fn seen_only_settles_a_stopped_session() {
        let mut session = session();
        session.status = SessionStatus::Idle;
        session.seen = true;
        let mut connection = Connection {
            running: true,
            native_phase: Some(ChatPhase::Ready),
            ..Default::default()
        };
        let ready = activity(&session, connection, None);
        assert!(ready.seen);
        assert!(!ready.waiting_for_user());
        connection.native_phase = Some(ChatPhase::Working);
        assert!(!activity(&session, connection, None).seen);
        connection.native_phase = Some(ChatPhase::NeedsInput);
        let blocked = activity(&session, connection, None);
        assert!(!blocked.seen);
        assert!(blocked.waiting_for_user());
        let offline = activity(&session, Connection::default(), None);
        assert_eq!(offline.group, Group::Offline);
        assert!(offline.waiting_for_user());
    }

    #[test]
    fn paused_sessions_remain_visible_but_do_not_request_attention() {
        let mut session = session();
        session.paused = true;
        for status in [
            SessionStatus::Idle,
            SessionStatus::Interrupted,
            SessionStatus::Failed,
            SessionStatus::NeedsInput,
        ] {
            session.status = status;
            assert!(eligible(&session));
            for connection in [
                Connection::default(),
                Connection {
                    running: true,
                    native_phase: Some(ChatPhase::Ready),
                    ..Default::default()
                },
            ] {
                let activity = activity(&session, connection, Some("Acknowledged question"));
                assert_eq!(activity.group, Group::Paused);
                assert!(!activity.group.waiting_for_user());
            }
        }
        session.status = SessionStatus::Archived;
        assert!(!eligible(&session));
        assert_eq!(
            activity(&session, Connection::default(), None).group,
            Group::Archived
        );
    }
}
