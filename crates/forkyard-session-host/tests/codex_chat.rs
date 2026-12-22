use forkyard_agents::{AgentEventKind, MessageRole, Transport, shell_plan};
use forkyard_core::Provider;
use forkyard_protocol::agent::ChatPhase;
use forkyard_protocol::agent::RuntimeUpdate;
use forkyard_session_host::Supervisor;
use serde_json::{Value, json};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

struct Fixture {
    runtime: Supervisor,
    id: uuid::Uuid,
    directory: tempfile::TempDir,
}
impl Fixture {
    fn new(prompt: &str, resume: Option<&str>) -> Self {
        let directory = tempfile::tempdir().unwrap();
        let script = directory.path().join("server.py");
        std::fs::write(&script, include_str!("fixtures/codex_server.py")).unwrap();
        let mut plan = shell_plan(directory.path());
        plan.executable = if cfg!(windows) { "python" } else { "python3" }.into();
        plan.args = vec!["-u".into(), script.into_os_string()];
        plan.transport = Transport::Codex {
            prompt: prompt.into(),
            resume_id: resume.map(str::to_owned),
        };
        let id = uuid::Uuid::new_v4();
        let mut runtime = Supervisor::new(directory.path().join("sessions"), Arc::new(|| {}));
        let run = runtime.run_directory(id).unwrap();
        runtime
            .start(id, &plan, Some(Provider::Codex), run)
            .unwrap();
        Self {
            runtime,
            id,
            directory,
        }
    }
    fn wait(&mut self, phase: ChatPhase) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if self.runtime.chat_state(self.id).unwrap().phase == phase {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "Expected {phase:?}, got {:?}",
                self.runtime.chat_state(self.id)
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    fn send(&mut self, text: &str) {
        self.runtime.send_message(self.id, text).unwrap();
    }
    fn requests(&self) -> Vec<Value> {
        std::fs::read_to_string(self.directory.path().join("requests.jsonl"))
            .unwrap()
            .lines()
            .map(|s| serde_json::from_str(s).unwrap())
            .collect()
    }
    fn contains_reply(&mut self, expected: &str) -> bool {
        self.runtime.history(self.id).unwrap().iter().any(|e| matches!(&e.kind, AgentEventKind::Message { role: MessageRole::Assistant, text, .. } if text == expected))
    }
}

#[test]
fn starts_streams_follows_up_and_resumes_a_persistent_conversation() {
    let mut f = Fixture::new("hello", None);
    f.wait(ChatPhase::Ready);
    // Ready follows thread creation; wait for the initial turn to finish too.
    let deadline = Instant::now() + Duration::from_secs(5);
    while !f.contains_reply("Hello") {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    f.wait(ChatPhase::Ready);
    f.send("follow-up");
    f.wait(ChatPhase::Ready);
    let requests = f.requests();
    assert_eq!(
        requests
            .iter()
            .filter(|r| r["method"] == "turn/start")
            .count(),
        2
    );
    assert!(
        requests
            .iter()
            .filter(|r| r["method"] == "turn/start")
            .all(|r| r["params"]["threadId"] == "thread-42")
    );
    assert!(f.runtime.drain().iter().any(|u| matches!(u, RuntimeUpdate::Event(e) if matches!(&e.kind, AgentEventKind::SessionStarted { provider_session_id, .. } if provider_session_id == "thread-42"))));
    let mut resumed = Fixture::new("", Some("thread-42"));
    resumed.wait(ChatPhase::Ready);
    assert!(
        resumed
            .requests()
            .iter()
            .any(|r| r["method"] == "thread/resume")
    );
    assert!(
        !resumed
            .requests()
            .iter()
            .any(|r| r["method"] == "turn/start")
    );
}

#[test]
fn approval_decline_allow_and_questions_round_trip_without_automatic_consent() {
    let mut f = Fixture::new("", None);
    f.wait(ChatPhase::Ready);
    for decision in ["decline", "accept"] {
        f.send("approve");
        f.wait(ChatPhase::NeedsInput);
        let request = f.runtime.chat_state(f.id).unwrap().requests[0].clone();
        assert!(!f.requests().iter().any(|r| r.get("result").is_some()));
        f.runtime
            .respond(f.id, request.id, json!({"decision":decision}))
            .unwrap();
        f.wait(ChatPhase::Ready);
        assert!(f.contains_reply(decision));
        // Reset only the fixture's protocol capture, not session history.
        std::fs::write(f.directory.path().join("requests.jsonl"), "").unwrap();
    }
    f.send("ask");
    f.wait(ChatPhase::NeedsInput);
    assert!(
        f.runtime
            .respond(f.id, json!("approval-7"), json!({"answers":{}}))
            .is_err()
    );
    assert_eq!(
        f.runtime.chat_state(f.id).unwrap().phase,
        ChatPhase::NeedsInput
    );
    f.runtime
        .respond(
            f.id,
            json!("approval-7"),
            json!({"answers":{"choice":{"answers":["A"]}}}),
        )
        .unwrap();
    assert!(
        f.runtime
            .respond(
                f.id,
                json!("approval-7"),
                json!({"answers":{"choice":{"answers":["B"]}}})
            )
            .is_err()
    );
    f.wait(ChatPhase::Ready);
    assert!(f.contains_reply("A"));
    f.send("permissions");
    f.wait(ChatPhase::NeedsInput);
    f.runtime
        .respond(
            f.id,
            json!("approval-7"),
            json!({"permissions":{},"scope":"turn"}),
        )
        .unwrap();
    f.wait(ChatPhase::Ready);
    assert!(f.contains_reply("permissions resolved"));
}

#[test]
fn interrupt_keeps_the_connection_and_errors_do_not_leave_chat_busy() {
    let mut f = Fixture::new("", None);
    f.wait(ChatPhase::Ready);
    f.send("wait");
    // Wait for the peer to acknowledge the turn, not just the local send state.
    let deadline = Instant::now() + Duration::from_secs(5);
    while !f.requests().iter().any(|r| r["method"] == "turn/start") {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    std::thread::sleep(Duration::from_millis(30));
    assert!(f.runtime.send_message(f.id, "not yet").is_err());
    f.runtime.interrupt(f.id).unwrap();
    f.wait(ChatPhase::Ready);
    assert!(f.runtime.is_running(f.id));
    f.send("fail");
    f.wait(ChatPhase::Ready);
    assert!(f.runtime.history(f.id).unwrap().iter().any(|e| matches!(&e.kind, AgentEventKind::Error { message } if message.contains("Please sign in"))));
    f.send("unsupported");
    f.wait(ChatPhase::Ready);
    assert!(f.contains_reply("unsupported request declined"));
    f.runtime.stop(f.id).unwrap();
    f.wait(ChatPhase::Stopped);
}

#[test]
fn native_follow_up_targets_the_active_turn_without_starting_or_interrupting_it() {
    let mut f = Fixture::new("", None);
    f.wait(ChatPhase::Ready);
    f.send("wait");
    let deadline = Instant::now() + Duration::from_secs(5);
    while !f.runtime.chat_state(f.id).unwrap().can_steer {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    let started = f
        .runtime
        .history(f.id)
        .unwrap()
        .iter()
        .filter(|e| matches!(e.kind, AgentEventKind::TurnStarted))
        .count();
    let receipt = f
        .runtime
        .send_follow_up(f.id, "Please focus on the iPhone")
        .unwrap();
    assert_eq!(
        receipt.recv_timeout(Duration::from_secs(5)).unwrap(),
        Ok(())
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    while !f.runtime.history(f.id).unwrap().iter().any(|e| matches!(&e.kind, AgentEventKind::Message { role: MessageRole::User, text, .. } if text == "Please focus on the iPhone")) {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        f.runtime.chat_state(f.id).unwrap().phase,
        ChatPhase::Working
    );
    assert_eq!(
        f.runtime
            .history(f.id)
            .unwrap()
            .iter()
            .filter(|e| matches!(e.kind, AgentEventKind::TurnStarted))
            .count(),
        started
    );
    let requests = f.requests();
    let steer = requests
        .iter()
        .find(|r| r["method"] == "turn/steer")
        .unwrap();
    assert_eq!(steer["params"]["threadId"], "thread-42");
    assert_eq!(steer["params"]["expectedTurnId"], "1");
    assert_eq!(
        requests
            .iter()
            .filter(|r| r["method"] == "turn/start")
            .count(),
        1
    );
    assert!(!requests.iter().any(|r| r["method"] == "turn/interrupt"));
}

#[test]
fn follow_up_never_answers_or_bypasses_a_native_approval() {
    let mut f = Fixture::new("", None);
    f.wait(ChatPhase::Ready);
    f.send("approve");
    f.wait(ChatPhase::NeedsInput);
    assert!(f.runtime.send_follow_up(f.id, "continue").is_err());
    assert!(
        !f.requests()
            .iter()
            .any(|r| r["method"] == "turn/steer" || r.get("result").is_some())
    );
    assert_eq!(f.runtime.chat_state(f.id).unwrap().requests.len(), 1);
}

#[test]
fn startup_and_connection_failures_are_visible() {
    let mut f = Fixture::new("", Some("bad-thread"));
    f.wait(ChatPhase::Failed);
    assert!(f.runtime.history(f.id).unwrap().iter().any(|e| matches!(&e.kind, AgentEventKind::Error { message } if message.contains("Thread not found"))));
    let mut f = Fixture::new("", None);
    f.wait(ChatPhase::Ready);
    f.send("disconnect");
    f.wait(ChatPhase::Failed);
    assert!(
        f.runtime
            .history(f.id)
            .unwrap()
            .iter()
            .any(|e| matches!(e.kind, AgentEventKind::Error { .. }))
    );
}

#[test]
fn native_questions_remain_answerable_after_a_nonblocking_turn_completes() {
    let mut f = Fixture::new("ask-async", None);
    f.wait(ChatPhase::NeedsInput);
    let deadline = Instant::now() + Duration::from_secs(5);
    while !f
        .runtime
        .history(f.id)
        .unwrap()
        .iter()
        .any(|e| matches!(e.kind, AgentEventKind::TurnFinished { .. }))
    {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(f.runtime.chat_state(f.id).unwrap().requests.len(), 1);
    f.runtime
        .respond(
            f.id,
            json!("approval-7"),
            json!({"answers":{"choice":{"answers":["A"]}}}),
        )
        .unwrap();
    f.wait(ChatPhase::Ready);
    assert!(f.runtime.chat_state(f.id).unwrap().requests.is_empty());
}

#[test]
fn answered_native_questions_do_not_reappear_after_a_late_request_replay() {
    let mut f = Fixture::new("ask-replay", None);
    let deadline = Instant::now() + Duration::from_secs(5);
    while !f.contains_reply("Answered in terminal") {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    f.wait(ChatPhase::Ready);
    assert!(f.runtime.chat_state(f.id).unwrap().requests.is_empty());
    // A later turn may legitimately use the same JSON-RPC request ID again.
    f.send("ask");
    f.wait(ChatPhase::NeedsInput);
    assert_eq!(f.runtime.chat_state(f.id).unwrap().requests.len(), 1);
}

#[test]
fn async_questions_keep_working_and_follow_up_input_retires_the_right_prompts() {
    let mut f = Fixture::new("ask-message-working", None);
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut questions = vec![];
    while questions.len() < 3 {
        questions.extend(f.runtime.drain().into_iter().filter_map(|u| match u {
            RuntimeUpdate::QuestionAsked(_, source, text, _, false) => Some((source, text)),
            _ => None,
        }));
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        f.runtime.chat_state(f.id).unwrap().phase,
        ChatPhase::Working
    );
    let answer = format!(
        "User answer to question {}:\nProject name?\n\nAnswer: Companion",
        uuid::Uuid::new_v4()
    );
    let receipt = f.runtime.send_follow_up(f.id, &answer).unwrap();
    assert!(
        receipt
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .is_ok()
    );
    let mut closed = vec![];
    while closed.is_empty() {
        for update in f.runtime.drain() {
            if let RuntimeUpdate::QuestionsClosed(_, sources) = update {
                closed.extend(sources);
            }
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(closed, vec![questions[1].0.clone()]);
    assert_eq!(
        f.runtime.chat_state(f.id).unwrap().phase,
        ChatPhase::Working
    );
    f.runtime
        .send_follow_up(f.id, "finish-follow-ups")
        .unwrap()
        .recv_timeout(Duration::from_secs(5))
        .unwrap()
        .unwrap();
    f.wait(ChatPhase::Ready);
    let mut rest: Vec<_> = f
        .runtime
        .drain()
        .into_iter()
        .filter_map(|u| match u {
            RuntimeUpdate::QuestionsClosed(_, sources) => Some(sources),
            _ => None,
        })
        .flatten()
        .collect();
    rest.sort();
    let mut expected = vec![questions[0].0.clone(), questions[2].0.clone()];
    expected.sort();
    assert_eq!(rest, expected);
}

#[test]
fn command_output_is_visible_while_the_agent_is_still_working() {
    let mut f = Fixture::new("stream-command", None);
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let history = f.runtime.history(f.id).unwrap();
        if history.iter().any(|event| matches!(&event.kind, AgentEventKind::ToolOutput { id, output } if id == "command-1" && output == "first line\nsecond line\n")) { break; }
        assert!(
            Instant::now() < deadline,
            "Command output was buffered until completion"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        f.runtime.chat_state(f.id).unwrap().phase,
        ChatPhase::Working
    );
    f.runtime.interrupt(f.id).unwrap();
    f.wait(ChatPhase::Ready);
    let log = forkyard_session_host::EventLog::open(&f.runtime.session_directory(f.id)).unwrap();
    assert_eq!(
        log.events
            .iter()
            .filter(|e| matches!(e.kind, AgentEventKind::ToolOutput { .. }))
            .count(),
        1
    );
}

#[test]
fn user_shell_input_and_lifecycle_are_independent_of_the_agent() {
    let mut f = Fixture::new("", None);
    f.wait(ChatPhase::Ready);
    f.runtime.start_shell(f.id, f.directory.path()).unwrap();
    assert!(f.runtime.start_shell(f.id, f.directory.path()).is_err());
    let shell = &f.runtime.shells[&f.id];
    shell
        .paste(
            if cfg!(windows) {
                "Write-Output 'shell-only-check'"
            } else {
                "printf 'shell-only-check\\n'"
            },
            true,
        )
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if shell
            .state
            .lock()
            .unwrap()
            .contents()
            .contains("shell-only-check")
        {
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(f.runtime.consoles.is_empty());
    assert!(!f.runtime.history(f.id).unwrap().iter().any(|e| matches!(&e.kind, AgentEventKind::Message { text, .. } if text.contains("shell-only-check"))));
    f.runtime.stop_shell(f.id).unwrap();
    assert_eq!(f.runtime.chat_state(f.id).unwrap().phase, ChatPhase::Ready);
    let deadline = Instant::now() + Duration::from_secs(5);
    while f.runtime.shells[&f.id].is_alive() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    f.runtime.start_shell(f.id, f.directory.path()).unwrap();
    f.runtime.stop(f.id).unwrap();
    f.wait(ChatPhase::Stopped);
    assert!(
        f.runtime.shells[&f.id].is_alive(),
        "Disconnecting the agent stopped the user's shell"
    );
    f.runtime.stop_shells();
}
