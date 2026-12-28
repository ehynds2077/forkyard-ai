//! Exercises the real installed Codex with an entirely local fake model.
//! Run: cargo test -p forkyard-session-host --test codex_remote -- --ignored --nocapture
use forkyard_agents::{AgentEventKind, Transport, terminal_plan};
use forkyard_core::Provider;
use forkyard_protocol::agent::ChatPhase;
use forkyard_protocol::agent::RuntimeUpdate;
use forkyard_session_host::Supervisor;
use serde_json::json;
use std::{
    io::{BufRead, BufReader},
    process::{Child, Command, Stdio},
    sync::Arc,
    time::{Duration, Instant},
};

struct Model(Child);
impl Drop for Model {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn wait(runtime: &mut Supervisor, id: uuid::Uuid, expected: ChatPhase) -> Vec<RuntimeUpdate> {
    let end = Instant::now() + Duration::from_secs(30);
    let mut updates = vec![];
    loop {
        updates.extend(runtime.drain());
        let state = runtime.chat_state(id).unwrap();
        // Thread status may announce input before the corresponding RPC arrives.
        if state.phase == expected
            && (expected != ChatPhase::NeedsInput || !state.requests.is_empty())
        {
            return updates;
        }
        assert!(
            Instant::now() < end,
            "Expected {expected:?}, got {:?}\nTerminal: {}\nHistory: {:?}",
            runtime.chat_state(id),
            runtime
                .consoles
                .get(&id)
                .map(|c| c.state.lock().unwrap().contents())
                .unwrap_or_default(),
            runtime.history(id)
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
#[ignore = "requires installed Codex 0.163+ and local socket permissions; no external model calls"]
fn remote_terminal_and_native_questions_share_one_resumable_conversation() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let home = root.join("codex-home");
    std::fs::create_dir(&home).unwrap();
    // Async input is gated by model capabilities, not just a feature flag.
    // Keep the fixture independent of the user's cached model catalog.
    let catalog = home.join("models.json");
    std::fs::write(&catalog, json!({"models":[{
        "slug":"gpt-5.4", "display_name":"Question fixture", "description":"Local test",
        "default_reasoning_level":"low", "supported_reasoning_levels":[{"effort":"low","description":"Test"}],
        "shell_type":"unified_exec", "visibility":"list", "supported_in_api":true, "priority":0,
        "base_instructions":"You are a local test fixture.", "support_verbosity":false,
        "default_reasoning_summary":"none", "apply_patch_tool_type":"freeform",
        "truncation_policy":{"mode":"tokens","limit":10000}, "context_window":200000,
        "experimental_supported_tools":["send_user_message_async"], "input_modalities":["text"]
    }]}).to_string()).unwrap();
    let model_script = root.join("model.py");
    std::fs::write(&model_script, include_str!("fixtures/codex_model.py")).unwrap();
    let mut model = Model(
        Command::new(if cfg!(windows) { "python" } else { "python3" })
            .arg("-u")
            .arg(model_script)
            .arg(root)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut port = String::new();
    BufReader::new(model.0.stdout.take().unwrap())
        .read_line(&mut port)
        .unwrap();
    std::fs::write(
        home.join("config.toml"),
        format!(
            r#"
model = "gpt-5.4"
model_provider = "fixture"
check_for_update_on_startup = false
model_catalog_json = {}
[model_providers.fixture]
name = "Fixture"
base_url = "http://127.0.0.1:{}/v1"
wire_api = "responses"
requires_openai_auth = false
supports_websockets = false
[features]
default_mode_request_user_input = true
send_message_to_user_async = true
enable_request_compression = false
code_mode = false
code_mode_host = false
[projects.{}]
trust_level = "trusted"
"#,
            json!(catalog.to_string_lossy()),
            port.trim(),
            json!(root.to_string_lossy())
        ),
    )
    .unwrap();
    let id = uuid::Uuid::new_v4();
    let mut runtime = Supervisor::new(root.join("sessions"), Arc::new(|| {}));
    let mut plan = terminal_plan(Provider::Codex, root, "");
    plan.env.insert("CODEX_HOME".into(), home.into_os_string());
    plan.transport = Transport::CodexTui {
        prompt: String::new(),
        resume_id: None,
    };
    let run = runtime.run_directory(id).unwrap();
    runtime
        .start(id, &plan, Some(Provider::Codex), run)
        .unwrap();
    wait(&mut runtime, id, ChatPhase::Ready);
    assert!(runtime.consoles[&id].is_alive());
    let server_pid = runtime
        .chat_state(id)
        .unwrap()
        .server_pid
        .expect("Codex process ID");
    assert_ne!(Some(server_pid), runtime.consoles[&id].process_id);
    // Empty sessions retain a working terminal; no synthetic turn is submitted.
    assert!(!root.join("model-requests.jsonl").exists());
    runtime.consoles[&id]
        .paste("Ask a question.", true)
        .unwrap();
    wait(&mut runtime, id, ChatPhase::NeedsInput);
    let request = runtime.chat_state(id).unwrap().requests[0].clone();
    assert_eq!(request.method, "item/tool/requestUserInput");
    assert_eq!(request.params["questions"][0]["options"][1]["label"], "B");
    runtime
        .respond(
            id,
            request.id,
            json!({"answers":{"choice":{"answers":["B"]}}}),
        )
        .unwrap();
    let updates = wait(&mut runtime, id, ChatPhase::Ready);
    assert!(updates.iter().any(
        |u| matches!(u, RuntimeUpdate::QuestionAnswered(_, _, answer) if answer.contains('B'))
    ));
    assert!(
        std::fs::read_to_string(root.join("model-requests.jsonl"))
            .unwrap()
            .contains(r#"\"B\""#)
    );
    let state = runtime.chat_state(id).unwrap();
    let usage = state
        .usage
        .expect("live token report for the attached conversation");
    assert_eq!(usage.tokens, Some(2));
    assert!(usage.total.is_some_and(|total| total >= 2));
    assert!(usage.capacity.is_some_and(|capacity| capacity > 0));
    let thread = runtime
        .history(id)
        .unwrap()
        .iter()
        .find_map(|event| match &event.kind {
            AgentEventKind::SessionStarted {
                provider_session_id,
                ..
            } => Some(provider_session_id.clone()),
            _ => None,
        })
        .expect("persisted conversation ID");
    runtime.send_message(id, "Ask another question.").unwrap();
    wait(&mut runtime, id, ChatPhase::NeedsInput);
    // The metadata connection can receive the question before the TUI draws it.
    // Wait for the prompt before sending a key to the real terminal.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        runtime.drain();
        let screen = runtime.consoles[&id].state.lock().unwrap().contents();
        if screen.contains("Which option?") {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "Missing question on screen: {screen}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    // Answer in the real TUI. Forkyard must clear the same native request.
    runtime.consoles[&id].write(b"\r").unwrap();
    wait(&mut runtime, id, ChatPhase::Ready);
    assert!(runtime.chat_state(id).unwrap().requests.is_empty());
    assert_eq!(runtime.running_sessions(), vec![id]);
    runtime.stop(id).unwrap();
    wait(&mut runtime, id, ChatPhase::Stopped);
    let deadline = Instant::now() + Duration::from_secs(5);
    while runtime.is_running(id) {
        runtime.drain();
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    plan.transport = Transport::CodexTui {
        prompt: String::new(),
        resume_id: Some(thread.clone()),
    };
    let run = runtime.run_directory(id).unwrap();
    runtime
        .start(id, &plan, Some(Provider::Codex), run)
        .unwrap();
    wait(&mut runtime, id, ChatPhase::Ready);
    // Successful resume, with no replay of the initial prompt.
    assert_eq!(
        std::fs::read_to_string(root.join("model-requests.jsonl"))
            .unwrap()
            .lines()
            .count(),
        4
    );
    runtime.stop(id).unwrap();
    wait(&mut runtime, id, ChatPhase::Stopped);
    let deadline = Instant::now() + Duration::from_secs(5);
    while runtime.is_running(id) {
        runtime.drain();
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    // A supplied launch task is sent once by the TUI, not also by Forkyard.
    plan.transport = Transport::CodexTui {
        prompt: "Ask on launch.".into(),
        resume_id: None,
    };
    let run = runtime.run_directory(id).unwrap();
    runtime
        .start(id, &plan, Some(Provider::Codex), run)
        .unwrap();
    wait(&mut runtime, id, ChatPhase::NeedsInput);
    assert_eq!(
        std::fs::read_to_string(root.join("model-requests.jsonl"))
            .unwrap()
            .lines()
            .count(),
        5
    );
    let request = runtime.chat_state(id).unwrap().requests[0].clone();
    runtime
        .respond(
            id,
            request.id,
            json!({"answers":{"choice":{"answers":["A"]}}}),
        )
        .unwrap();
    wait(&mut runtime, id, ChatPhase::Ready);
    // Exercise the actual async tool, which emits an agentMessage rather than
    // item/tool/requestUserInput. A mocked nonblocking native request misses this.
    runtime.send_message(id, "Ask async questions.").unwrap();
    let updates = wait(&mut runtime, id, ChatPhase::Ready);
    let questions: Vec<_> = updates
        .into_iter()
        .filter_map(|u| match u {
            RuntimeUpdate::QuestionAsked(_, source, text, options, _) => {
                Some((source, text, options))
            }
            _ => None,
        })
        .collect();
    assert_eq!(questions.len(), 3, "Async questions must reach the inbox");
    assert_eq!(questions[0].1, "Where are you answering?");
    assert_eq!(questions[0].2, ["iPhone", "Desktop", "Terminal"]);
    assert!(questions[1].2.is_empty());
    assert_ne!(questions[0].0, questions[1].0);
    assert!(runtime.chat_state(id).unwrap().requests.is_empty());
    runtime
        .send_message(
            id,
            &format!(
                "User answer to question {}:\nName a project.\n\nAnswer: Companion",
                uuid::Uuid::new_v4()
            ),
        )
        .unwrap();
    let answered = wait(&mut runtime, id, ChatPhase::Ready);
    let closed: Vec<_> = answered
        .into_iter()
        .filter_map(|u| match u {
            RuntimeUpdate::QuestionsClosed(_, sources) => Some(sources),
            _ => None,
        })
        .flatten()
        .collect();
    assert_eq!(
        closed,
        vec![questions[1].0.clone()],
        "A Forkyard reply closes only its own prompt"
    );
    assert!(
        std::fs::read_to_string(root.join("model-requests.jsonl"))
            .unwrap()
            .contains("Answer: Companion")
    );
    // Continuing directly in the Codex terminal supersedes the remaining prompts.
    runtime.consoles[&id].paste("Continue.", true).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut terminal_closed = vec![];
    while terminal_closed.len() < 2 {
        for update in runtime.drain() {
            if let RuntimeUpdate::QuestionsClosed(_, sources) = update {
                terminal_closed.extend(sources);
            }
        }
        assert!(
            Instant::now() < deadline,
            "Terminal reply did not retire async prompts"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    terminal_closed.sort();
    let mut remaining = vec![questions[0].0.clone(), questions[2].0.clone()];
    remaining.sort();
    assert_eq!(terminal_closed, remaining);
    wait(&mut runtime, id, ChatPhase::Ready);
    let async_thread = runtime
        .history(id)
        .unwrap()
        .iter()
        .rev()
        .find_map(|event| match &event.kind {
            AgentEventKind::SessionStarted {
                provider_session_id,
                ..
            } => Some(provider_session_id.clone()),
            _ => None,
        })
        .unwrap();
    runtime.stop(id).unwrap();
    wait(&mut runtime, id, ChatPhase::Stopped);
    let deadline = Instant::now() + Duration::from_secs(5);
    while runtime.is_running(id) {
        runtime.drain();
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    plan.transport = Transport::CodexTui {
        prompt: String::new(),
        resume_id: Some(async_thread),
    };
    let run = runtime.run_directory(id).unwrap();
    runtime
        .start(id, &plan, Some(Provider::Codex), run)
        .unwrap();
    let replay = wait(&mut runtime, id, ChatPhase::Ready);
    let mut closed: Vec<_> = replay
        .iter()
        .filter_map(|u| match u {
            RuntimeUpdate::QuestionsClosed(_, sources) => Some(sources.clone()),
            _ => None,
        })
        .flatten()
        .collect();
    closed.sort();
    let mut expected: Vec<_> = questions.iter().map(|q| q.0.clone()).collect();
    expected.sort();
    assert_eq!(
        closed, expected,
        "Resume reconciles later replies, not just questions"
    );
    let replayed: Vec<_> = replay
        .into_iter()
        .filter_map(|u| match u {
            RuntimeUpdate::QuestionAsked(_, source, text, options, true) => {
                Some((source, text, options))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        replayed, questions,
        "Resuming must recover the same async question identities"
    );
    runtime.stop(id).unwrap();
    wait(&mut runtime, id, ChatPhase::Stopped);
}
