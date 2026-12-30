use forkyard_agents::{AgentEventKind, MessageRole, shell_plan};
use forkyard_core::Provider;
use forkyard_protocol::agent::seed_observer_transcript;
use forkyard_session_host::Supervisor;
use serde_json::json;
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

#[test]
fn codex_history_appears_without_waiting_for_a_new_hook() {
    check_history(
        Provider::Codex,
        json!({"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"Saved answer from the external terminal"}]}}),
    );
}

#[test]
fn claude_history_appears_without_waiting_for_a_new_hook() {
    check_history(
        Provider::Claude,
        json!({"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"Saved answer from the external terminal"}]}}),
    );
}

fn check_history(provider: Provider, message: serde_json::Value) {
    let directory = tempfile::tempdir().unwrap();
    let transcript = directory.path().join("old-session.jsonl");
    std::fs::write(&transcript, format!("{message}\n")).unwrap();
    let mut runtime = Supervisor::new(directory.path().join("forkyard-history"), Arc::new(|| {}));
    let id = uuid::Uuid::new_v4();
    let run = runtime.run_directory(id).unwrap();
    seed_observer_transcript(&run, &transcript).unwrap();
    let mut plan = shell_plan(directory.path());
    if cfg!(windows) {
        plan.args = vec![
            "-NoLogo".into(),
            "-NoProfile".into(),
            "-Command".into(),
            "Start-Sleep -Seconds 60".into(),
        ];
    } else {
        plan.executable = "/bin/sh".into();
        plan.args = vec!["-c".into(), "while read -r line; do :; done".into()];
    }
    runtime.start(id, &plan, Some(provider), run).unwrap();
    let deadline = Instant::now() + Duration::from_secs(4);
    loop {
        if runtime.history(id).unwrap().iter().any(|event| matches!(&event.kind, AgentEventKind::Message { role: MessageRole::Assistant, text, .. } if text == "Saved answer from the external terminal")) { break; }
        assert!(
            Instant::now() < deadline,
            "Saved transcript was not observed"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    runtime.stop(id).unwrap();
    assert_eq!(
        std::fs::read_to_string(&transcript).unwrap(),
        format!("{message}\n")
    );
}
