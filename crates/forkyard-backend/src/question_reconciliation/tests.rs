use super::*;
use forkyard_core::{Provider, SessionRole};
use serde_json::json;
use std::{fs::OpenOptions, io::Write, path::PathBuf};

fn fixture() -> (tempfile::TempDir, Workspace, SessionId, Uuid) {
    let directory = tempfile::tempdir().unwrap();
    let mut workspace = Workspace::default();
    let project = workspace
        .add_project("Project", directory.path().into(), "")
        .unwrap();
    let session = workspace
        .create_session(project, "Agent", "", Provider::Codex, SessionRole::Worker)
        .unwrap();
    let question = workspace.ask_user(session, "Continue?".into()).unwrap();
    std::fs::create_dir_all(journal(directory.path(), session).parent().unwrap()).unwrap();
    (directory, workspace, session, question)
}

fn journal(root: &Path, session: SessionId) -> PathBuf {
    root.join("sessions")
        .join(session.to_string())
        .join("events.jsonl")
}

pub(crate) fn receipt(session: SessionId, question: Uuid) -> AgentEvent {
    event(
        session,
        AgentEventKind::ToolFinished {
            id: format!("tool-{question}"),
            success: true,
            output: json!({"type":"mcpToolCall", "server":"forkyard", "tool":"ask_user", "result":{
                "content":[{"type":"text", "text":json!({"question_id":question,"status":"forwarded"}).to_string()}]
            }}),
        },
    )
}

pub(crate) fn event(session: SessionId, kind: AgentEventKind) -> AgentEvent {
    AgentEvent {
        id: Uuid::new_v4().to_string(),
        session_id: session,
        kind,
        raw: Value::Null,
    }
}

pub(crate) fn message(session: SessionId, id: &str, text: &str) -> AgentEvent {
    event(
        session,
        AgentEventKind::Message {
            id: id.into(),
            role: MessageRole::User,
            text: text.into(),
            append: false,
        },
    )
}

pub(crate) fn append(root: &Path, session: SessionId, events: &[AgentEvent]) {
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(journal(root, session))
        .unwrap();
    for event in events {
        serde_json::to_writer(&mut file, event).unwrap();
        file.write_all(b"\n").unwrap();
    }
}

#[test]
fn existing_chat_reply_retires_the_exact_question_and_retries_until_saved() {
    let (directory, mut workspace, session, question) = fixture();
    let other = workspace
        .ask_user(session, "Not asked in this history".into())
        .unwrap();
    append(
        directory.path(),
        session,
        &[
            message(session, "initial", "Do the task"),
            receipt(session, question),
            message(session, "reply", "yes"),
        ],
    );
    let mut reconciler = QuestionReconciler::default();
    for _ in 0..2 {
        assert_eq!(
            reconciler.scan(directory.path(), &workspace).unwrap(),
            HashSet::from([question])
        );
    }
    workspace.questions[0].dismissed = true;
    assert!(
        reconciler
            .scan(directory.path(), &workspace)
            .unwrap()
            .is_empty()
    );
    assert!(
        workspace
            .questions
            .iter()
            .find(|q| q.id == other)
            .unwrap()
            .is_pending()
    );
}

#[test]
fn restart_assistant_output_and_replayed_user_messages_preserve_unanswered_questions() {
    let (directory, workspace, session, question) = fixture();
    let first = message(session, "initial", "Do the task");
    append(
        directory.path(),
        session,
        &[
            first.clone(),
            receipt(session, question),
            event(
                session,
                AgentEventKind::Message {
                    id: "assistant".into(),
                    role: MessageRole::Assistant,
                    text: "Waiting for your answer".into(),
                    append: false,
                },
            ),
            event(
                session,
                AgentEventKind::SessionStarted {
                    provider_session_id: "thread".into(),
                    transcript: None,
                },
            ),
            first,
            receipt(session, question),
        ],
    );
    for _ in 0..2 {
        assert!(
            QuestionReconciler::default()
                .scan(directory.path(), &workspace)
                .unwrap()
                .is_empty()
        );
    }
    append(
        directory.path(),
        session,
        &[message(session, "reply", "yes")],
    );
    assert_eq!(
        QuestionReconciler::default()
            .scan(directory.path(), &workspace)
            .unwrap(),
        HashSet::from([question])
    );
}

#[test]
fn older_chat_replays_cannot_close_a_new_question() {
    let (directory, mut workspace, session, first) = fixture();
    let reply = message(session, "reply", "yes");
    append(
        directory.path(),
        session,
        &[receipt(session, first), reply.clone()],
    );
    let mut reconciler = QuestionReconciler::default();
    assert_eq!(
        reconciler.scan(directory.path(), &workspace).unwrap(),
        HashSet::from([first])
    );
    workspace.questions[0].dismissed = true;
    let second = workspace.ask_user(session, "And this?".into()).unwrap();
    append(
        directory.path(),
        session,
        &[receipt(session, second), receipt(session, first), reply],
    );
    assert!(
        reconciler
            .scan(directory.path(), &workspace)
            .unwrap()
            .is_empty()
    );
    assert_eq!(reconciler.cursors[&session].open, HashSet::from([second]));
}

#[test]
fn inbox_answers_and_worker_notifications_do_not_dismiss_other_questions() {
    let (directory, mut workspace, session, first) = fixture();
    let second = workspace.ask_user(session, "And this?".into()).unwrap();
    append(
        directory.path(),
        session,
        &[
            receipt(session, first),
            receipt(session, second),
            message(
                session,
                "answer",
                &format!("User answer to question {first}:\nContinue?\n\nAnswer: yes"),
            ),
            message(
                session,
                "progress",
                &format!("Worker {}: Completed a step", Uuid::new_v4()),
            ),
            message(
                session,
                "turn",
                &format!("Worker {} finished a turn. Done", Uuid::new_v4()),
            ),
            message(
                session,
                "question",
                &format!("Worker {} needs input: Which one?", Uuid::new_v4()),
            ),
        ],
    );
    let mut reconciler = QuestionReconciler::default();
    assert_eq!(
        reconciler.scan(directory.path(), &workspace).unwrap(),
        HashSet::from([first])
    );
    append(
        directory.path(),
        session,
        &[message(session, "chat", "Continue with both")],
    );
    assert_eq!(
        reconciler.scan(directory.path(), &workspace).unwrap(),
        HashSet::from([first, second])
    );
}

#[test]
fn unrelated_tools_failed_calls_foreign_sessions_and_provider_questions_are_ignored() {
    let (directory, mut workspace, session, question) = fixture();
    let mut wrong_tool = receipt(session, question);
    if let AgentEventKind::ToolFinished { output, .. } = &mut wrong_tool.kind {
        output["tool"] = json!("something_else");
    }
    let mut failed = receipt(session, question);
    if let AgentEventKind::ToolFinished { success, .. } = &mut failed.kind {
        *success = false;
    }
    append(
        directory.path(),
        session,
        &[
            wrong_tool,
            failed,
            receipt(Uuid::new_v4(), question),
            message(session, "reply", "yes"),
        ],
    );
    assert!(
        QuestionReconciler::default()
            .scan(directory.path(), &workspace)
            .unwrap()
            .is_empty()
    );
    workspace.questions[0].source = Some("provider-question".into());
    append(
        directory.path(),
        session,
        &[
            receipt(session, question),
            message(session, "another-reply", "yes"),
        ],
    );
    assert!(
        QuestionReconciler::default()
            .scan(directory.path(), &workspace)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn questions_asked_from_the_shell_are_tracked_like_tool_calls() {
    let scan = |input: Value, output: fn(String) -> Value| {
        let (directory, workspace, session, question) = fixture();
        let printed = serde_json::to_string_pretty(&json!({
            "question_id": question,
            "status": "forwarded",
            "instruction": "Finish this turn to receive the answer."
        }))
        .unwrap();
        append(
            directory.path(),
            session,
            &[
                event(
                    session,
                    AgentEventKind::ToolStarted {
                        id: "call".into(),
                        name: "Bash".into(),
                        input,
                    },
                ),
                event(
                    session,
                    AgentEventKind::ToolFinished {
                        id: "call".into(),
                        success: true,
                        output: output(format!("{printed}\n")),
                    },
                ),
                message(session, "reply", "yes"),
            ],
        );
        let closed = QuestionReconciler::default()
            .scan(directory.path(), &workspace)
            .unwrap();
        (closed, question)
    };
    // Claude Code's Bash tool, then a shell tool that records an argument
    // list and the combined output.
    let (closed, question) = scan(
        json!({"command": "forkyard ask-user \"Continue?\"", "description": "Ask"}),
        |printed| json!({"stdout": printed, "stderr": "", "interrupted": false}),
    );
    assert_eq!(closed, HashSet::from([question]));
    let (closed, question) = scan(
        json!({"command": ["/bin/zsh", "-lc", "forkyard ask-manager 'Continue?'"]}),
        |printed| json!({"aggregated_output": printed, "exit_code": 0}),
    );
    assert_eq!(closed, HashSet::from([question]));
    // Another command that happens to print a receipt asked nothing.
    let (closed, _) = scan(
        json!({"command": "cat receipt.json"}),
        |printed| json!({"stdout": printed}),
    );
    assert!(closed.is_empty());
}

#[test]
fn normalized_tool_start_and_result_pair_supports_other_providers() {
    let (directory, workspace, session, question) = fixture();
    append(
        directory.path(),
        session,
        &[
            event(
                session,
                AgentEventKind::ToolStarted {
                    id: "call".into(),
                    name: "mcp__forkyard__ask_user".into(),
                    input: json!({"question":"Continue?"}),
                },
            ),
            event(
                session,
                AgentEventKind::ToolFinished {
                    id: "call".into(),
                    success: true,
                    output: json!({"question_id":question,"status":"forwarded"}),
                },
            ),
            message(session, "reply", "yes"),
        ],
    );
    assert_eq!(
        QuestionReconciler::default()
            .scan(directory.path(), &workspace)
            .unwrap(),
        HashSet::from([question])
    );
}

#[test]
fn incomplete_records_and_large_history_are_read_incrementally_without_changing_the_journal() {
    let (directory, workspace, session, question) = fixture();
    let path = journal(directory.path(), session);
    append(
        directory.path(),
        session,
        &[
            event(
                session,
                AgentEventKind::Notice {
                    message: "x".repeat(READ_BUDGET as usize + 10),
                },
            ),
            receipt(session, question),
        ],
    );
    let reply = serde_json::to_vec(&message(session, "reply", "yes")).unwrap();
    let mut file = OpenOptions::new().append(true).open(&path).unwrap();
    file.write_all(&reply[..reply.len() / 2]).unwrap();
    let mut reconciler = QuestionReconciler::default();
    for _ in 0..3 {
        assert!(
            reconciler
                .scan(directory.path(), &workspace)
                .unwrap()
                .is_empty()
        );
    }
    file.write_all(&reply[reply.len() / 2..]).unwrap();
    assert!(
        reconciler
            .scan(directory.path(), &workspace)
            .unwrap()
            .is_empty()
    );
    file.write_all(b"\n").unwrap();
    let bytes = std::fs::read(&path).unwrap();
    assert_eq!(
        reconciler.scan(directory.path(), &workspace).unwrap(),
        HashSet::from([question])
    );
    assert_eq!(bytes, std::fs::read(&path).unwrap());
}
