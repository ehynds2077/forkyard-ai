use crate::controller::Controller;
use forkyard_core::{ProjectId, Session, SessionId, SessionKind, SessionStatus};
use forkyard_protocol::{
    activity::{Activity, Connection, activity, dashboard_eligible, eligible, question},
    agent::ChatPhase,
};

fn connection(controller: &Controller, id: SessionId) -> Connection {
    let native = controller.runtime.chat_state(id);
    Connection {
        running: controller.runtime.is_running(id),
        reconnecting: controller.is_reconnecting(id),
        starting: controller.is_starting(id),
        native_phase: native.as_ref().map(|state| state.phase),
        pending_request: native.is_some_and(|state| !state.requests.is_empty()),
    }
}

/// Shared by the dashboard, sidebar, chat header, and Dock badge.
pub fn for_session(controller: &Controller, session: &Session) -> Activity {
    activity(
        session,
        connection(controller, session.id),
        question(&controller.workspace, session.id),
    )
}

pub fn waiting_count(controller: &Controller) -> usize {
    controller
        .workspace
        .sessions
        .iter()
        .filter(|session| {
            dashboard_eligible(&controller.workspace, session)
                && for_session(controller, session).waiting_for_user()
        })
        .count()
}

pub fn working_count(controller: &Controller, project: Option<ProjectId>) -> usize {
    controller
        .workspace
        .sessions
        .iter()
        .filter(|session| {
            project.map_or_else(
                || dashboard_eligible(&controller.workspace, session),
                |id| eligible(session) && session.project_id == id,
            ) && for_session(controller, session).working
        })
        .count()
}

/// Called by the control loop only after a successful runtime poll. A failed
/// host poll leaves tool calls queued, rather than returning cached idle state.
pub fn workspace_activity(controller: &Controller, caller: SessionId) -> serde_json::Value {
    use forkyard_core::{CompanionMessageStatus, IntegrationStatus};
    use serde_json::json;
    let workspace = &controller.workspace;
    let mut blockers = Vec::new();
    let sessions: Vec<_> = workspace.sessions.iter().filter(|s| !s.is_archived()).map(|s| {
        let connection = connection(controller, s.id);
        let questions = workspace.questions.iter().filter(|q| q.from_session == s.id && q.is_pending()).count();
        let activity = activity(s, connection, question(workspace, s.id));
        let reason = if controller.is_stopping(s.id) {
            Some("Session is stopping")
        } else if controller.runtime.history_is_loading(s.id) {
            Some("Session history is loading")
        } else {
            host_upgrade_blocker(s, connection)
        };
        if let Some(reason) = reason {
            blockers.push(json!({"session_id":s.id,"title":s.title,"is_self":s.id == caller,"reason":reason}));
        }
        json!({"session_id":s.id,"project_id":s.project_id,"title":s.title,
            "is_self":s.id == caller,"provider":s.provider,"kind":s.kind,
            "status":s.status,"connected":connection.running,"phase":connection.native_phase,
            "working":connection.running && (connection.native_phase == Some(ChatPhase::Working)
                || (connection.native_phase.is_none() && s.status == SessionStatus::Running)),
            "activity":activity.label,"paused":s.paused,"pending_questions":questions,
            "pending_native_request":connection.pending_request,"host_upgrade_blocker":reason})
    }).collect();
    // Auxiliary shells are independent of agent turns; an idle agent does not
    // tell us whether its terminal command can safely be interrupted.
    for (id, shell) in &controller.runtime.shells {
        if shell.is_alive() {
            blockers.push(
                json!({"session_id":workspace.terminal_owner(*id),"terminal_id":id,"reason":"Auxiliary shell is open; activity is unknown"}),
            );
        }
    }
    let integrations: Vec<_> = workspace
        .integrations
        .iter()
        .filter(|j| {
            !matches!(
                j.status,
                IntegrationStatus::Landed | IntegrationStatus::Blocked
            )
        })
        .collect();
    for job in &integrations {
        blockers.push(json!({"session_id":job.session_id,"reason":"Integration has pending work"}));
    }
    for message in &workspace.companion_messages {
        if !matches!(
            message.status,
            CompanionMessageStatus::Sent | CompanionMessageStatus::Cancelled
        ) {
            blockers.push(json!({"session_id":message.session_id,"reason":"Follow-up delivery is pending or uncertain"}));
        }
    }
    for notification in &workspace.manager_notifications {
        blockers.push(
            json!({"session_id":notification.manager,"reason":"Manager notification is queued"}),
        );
    }
    for question in &workspace.questions {
        if question.answer.is_some() && !question.delivered && !question.dismissed {
            blockers.push(json!({"session_id":question.from_session,"reason":"Question answer is awaiting delivery"}));
        }
    }
    if !workspace.pending_session_deletions.is_empty() {
        blockers.push(json!({"reason":"Session cleanup is pending"}));
    }
    json!({"caller_session_id":caller,"sessions":sessions,
        "backend_pid":std::process::id(),"host_instance":controller.runtime.host.instance(),
        "all_idle":blockers.is_empty(),"host_upgrade_blockers":blockers,
        "note":"Read-only observation. Idle means between turns, not task completion. Recheck every session immediately before a host upgrade; this result does not reserve an idle window."})
}

fn host_upgrade_blocker(session: &Session, connection: Connection) -> Option<&'static str> {
    use SessionStatus as Status;
    if connection.reconnecting || connection.starting {
        return Some("Session is starting or reconnecting");
    }
    if matches!(
        session.status,
        Status::Queued | Status::Provisioning | Status::Integrating
    ) {
        return Some("Session has queued or background work");
    }
    if connection.pending_request {
        return Some("Native input or approval is pending");
    }
    if !connection.running {
        return if session.resume_on_startup
            || matches!(session.status, Status::Running | Status::NeedsInput)
        {
            Some("Expected session connection is unavailable")
        } else {
            None
        };
    }
    if session.kind == SessionKind::Terminal {
        return Some("Terminal is open; activity is unknown");
    }
    // Pausing and unanswered asynchronous questions do not change turn activity.
    match connection.native_phase {
        Some(ChatPhase::Ready) => None,
        Some(ChatPhase::Working) => Some("Agent is working"),
        Some(ChatPhase::Starting) => Some("Agent is starting"),
        Some(ChatPhase::NeedsInput) => Some("Agent is waiting for input"),
        Some(ChatPhase::Failed | ChatPhase::Stopped) => Some("Agent connection needs attention"),
        None if matches!(
            session.status,
            Status::Idle | Status::ReadyToIntegrate | Status::Integrated
        ) =>
        {
            None
        }
        None => Some("Agent is busy or its activity is uncertain"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TestController;
    use forkyard_core::{Provider, SessionRole, Workspace};
    use forkyard_protocol::activity::Group;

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
    fn host_idle_checks_do_not_confuse_attention_or_pause_with_turn_activity() {
        let mut session = session();
        session.status = SessionStatus::NeedsInput;
        session.paused = true;
        let mut connection = Connection {
            running: true,
            native_phase: Some(ChatPhase::Working),
            ..Default::default()
        };
        assert_eq!(
            host_upgrade_blocker(&session, connection),
            Some("Agent is working")
        );
        connection.native_phase = Some(ChatPhase::Ready);
        assert_eq!(host_upgrade_blocker(&session, connection), None);
        connection.pending_request = true;
        assert!(host_upgrade_blocker(&session, connection).is_some());
        connection.pending_request = false;
        session.kind = SessionKind::Terminal;
        assert!(host_upgrade_blocker(&session, connection).is_some());
        session.kind = SessionKind::Agent;
        connection.running = false;
        session.status = SessionStatus::Idle;
        session.resume_on_startup = true;
        assert!(host_upgrade_blocker(&session, connection).is_some());
        session.resume_on_startup = false;
        assert_eq!(host_upgrade_blocker(&session, connection), None);
        for status in [
            SessionStatus::Queued,
            SessionStatus::Provisioning,
            SessionStatus::Integrating,
        ] {
            session.status = status;
            assert!(host_upgrade_blocker(&session, connection).is_some());
        }
    }

    #[cfg(unix)]
    #[test]
    fn waiting_counts_sessions_once_and_clears_when_work_resumes_or_is_archived() {
        use forkyard_core::Store;

        let directory = tempfile::tempdir().unwrap();
        let mut workspace = Workspace::default();
        let project = workspace
            .add_project("Project", directory.path().into(), "")
            .unwrap();
        let mut ids = vec![];
        for (title, status, kind) in [
            ("working", SessionStatus::Running, SessionKind::Agent),
            ("ready", SessionStatus::Idle, SessionKind::Agent),
            ("question", SessionStatus::NeedsInput, SessionKind::Agent),
            ("stopped", SessionStatus::Interrupted, SessionKind::Agent),
            ("error", SessionStatus::Failed, SessionKind::Agent),
            ("archived", SessionStatus::Archived, SessionKind::Agent),
            ("shell", SessionStatus::Idle, SessionKind::Terminal),
            ("setup", SessionStatus::Provisioning, SessionKind::Agent),
            ("queued", SessionStatus::Queued, SessionKind::Agent),
            (
                "integrating",
                SessionStatus::Integrating,
                SessionKind::Agent,
            ),
            (
                "reconnecting",
                SessionStatus::Interrupted,
                SessionKind::Agent,
            ),
        ] {
            let id = workspace
                .create_session(project, title, "", Provider::Codex, SessionRole::Worker)
                .unwrap();
            let session = workspace.session_mut(id).unwrap();
            session.status = status;
            session.kind = kind;
            if title == "reconnecting" {
                session.provider_session_id = Some("saved-session".into());
                session.resume_on_startup = true;
            }
            ids.push(id);
        }
        workspace.ask_user(ids[2], "First question".into()).unwrap();
        workspace
            .ask_user(ids[2], "Another question".into())
            .unwrap();
        workspace
            .ask_user(ids[5], "Old question in an archive".into())
            .unwrap();
        let mut controller = TestController::new(
            Store::new(directory.path().join("workspace.json")),
            workspace,
            directory.path(),
        )
        .unwrap();
        for id in ids[..3].iter().chain(std::iter::once(&ids[6])) {
            let mut plan = forkyard_agents::shell_plan(directory.path());
            plan.executable = "/bin/sh".into();
            plan.args = vec!["-c".into(), "while read -r line; do :; done".into()];
            let run = controller.runtime.run_directory(*id).unwrap();
            controller.runtime.start(*id, &plan, None, run).unwrap();
        }
        assert_eq!(waiting_count(&controller), 4);
        assert_eq!(working_count(&controller, None), 5);
        assert_eq!(working_count(&controller, Some(project)), 5);
        controller.set_project_active(project, false).unwrap();
        assert_eq!(waiting_count(&controller), 0);
        assert_eq!(working_count(&controller, None), 0);
        // Explicit project views and lifecycle checks still see ongoing work.
        assert_eq!(working_count(&controller, Some(project)), 5);
        assert!(controller.runtime.is_running(ids[0]));
        let activity = workspace_activity(&controller, ids[0]);
        assert!(
            activity["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .any(|s| { s["session_id"].as_str() == Some(ids[0].to_string().as_str()) })
        );
        controller.set_project_active(project, true).unwrap();
        assert_eq!(waiting_count(&controller), 4);
        assert_eq!(working_count(&controller, None), 5);
        // A stopped session the user has already seen no longer counts, but a
        // stale seen mark does not hide a disconnected one.
        for id in [ids[1], ids[3]] {
            controller.workspace.session_mut(id).unwrap().seen = true;
        }
        assert_eq!(waiting_count(&controller), 3);
        for id in [ids[1], ids[3]] {
            controller.workspace.session_mut(id).unwrap().seen = false;
        }
        assert_eq!(waiting_count(&controller), 4);
        assert_eq!(
            for_session(&controller, controller.workspace.session(ids[1]).unwrap()).group,
            Group::Ready
        );
        assert_eq!(
            for_session(&controller, controller.workspace.session(ids[2]).unwrap()).group,
            Group::Attention
        );
        // An unanswered async question must not hide ongoing work or permit pause.
        controller.workspace.session_mut(ids[2]).unwrap().status = SessionStatus::Running;
        assert_eq!(waiting_count(&controller), 3);
        assert_eq!(working_count(&controller, Some(project)), 6);
        assert!(!controller.can_pause_session(ids[2]));
        for question in &mut controller.workspace.questions {
            if question.from_session == ids[2] {
                question.answer = Some("Continue".into());
            }
        }
        controller.workspace.session_mut(ids[2]).unwrap().status = SessionStatus::Running;
        assert_eq!(waiting_count(&controller), 3);
        assert_eq!(working_count(&controller, None), 6);
        controller.workspace.session_mut(ids[1]).unwrap().status = SessionStatus::Running;
        assert_eq!(waiting_count(&controller), 2);
        assert_eq!(working_count(&controller, None), 7);
        for id in [ids[3], ids[4]] {
            controller.workspace.session_mut(id).unwrap().status = SessionStatus::Archived;
        }
        assert_eq!(waiting_count(&controller), 0);
        controller.workspace.session_mut(ids[0]).unwrap().paused = true;
        assert_eq!(working_count(&controller, None), 6);
        let other = controller
            .workspace
            .add_project("Other", directory.path().join("other"), "")
            .unwrap();
        let id = controller
            .workspace
            .create_session(
                other,
                "Setting up",
                "",
                Provider::Codex,
                SessionRole::Worker,
            )
            .unwrap();
        controller.workspace.session_mut(id).unwrap().status = SessionStatus::Provisioning;
        assert_eq!(working_count(&controller, None), 7);
        assert_eq!(working_count(&controller, Some(project)), 6);
        assert_eq!(working_count(&controller, Some(other)), 1);
        controller.set_project_active(project, false).unwrap();
        assert_eq!(working_count(&controller, None), 1);
        assert_eq!(working_count(&controller, Some(project)), 6);
        controller.set_project_active(other, false).unwrap();
        assert_eq!(working_count(&controller, None), 0);
        controller.set_project_active(project, true).unwrap();
        assert_eq!(working_count(&controller, None), 6);
    }
}
