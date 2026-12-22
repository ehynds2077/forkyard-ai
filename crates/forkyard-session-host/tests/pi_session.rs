use forkyard_agents::{AgentEventKind, MessageRole, shell_plan};
use forkyard_core::Provider;
use forkyard_protocol::tools::tool_definitions;
use forkyard_session_host::{EventLog, Supervisor};
use serde_json::json;
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

#[test]
fn pi_observation_discovers_transcripts_and_replays_without_duplicate_messages() {
    let directory = tempfile::tempdir().unwrap();
    let transcript = directory.path().join("pi-session.jsonl");
    let user = json!({"type":"message","id":"user-1","message":{"role":"user","content":[{"type":"text","text":"Fix the bug"}]}});
    let assistant = json!({"type":"message","id":"assistant-1","message":{"role":"assistant","content":[{"type":"text","text":"Fixed it"}]}});
    std::fs::write(&transcript, format!("{user}\n")).unwrap();
    let mut runtime = Supervisor::new(directory.path().join("history"), Arc::new(|| {}));
    let id = uuid::Uuid::new_v4();
    for attempt in 0..2 {
        let run = runtime.run_directory(id).unwrap();
        std::fs::create_dir_all(run.join("inbox")).unwrap();
        // Pi intentionally uses a different native field from Claude. The
        // observer discovers this transcript through the adapter contract.
        let prefix = if attempt == 0 { "first" } else { "second" };
        let hook = json!({"type":"session_start","session_file":transcript});
        std::fs::write(
            run.join(format!("inbox/{prefix}-0001.json")),
            hook.to_string(),
        )
        .unwrap();
        std::fs::write(
            run.join(format!("inbox/{prefix}-0002.json")),
            json!({"type":"agent_start"}).to_string(),
        )
        .unwrap();
        if attempt == 1 {
            std::fs::write(
                run.join(format!("inbox/{prefix}-0003.json")),
                json!({"type":"agent_settled"}).to_string(),
            )
            .unwrap();
        }
        let mut plan = shell_plan(directory.path());
        if cfg!(windows) {
            plan.args = [
                "-NoLogo",
                "-NoProfile",
                "-Command",
                "Start-Sleep -Seconds 60",
            ]
            .map(Into::into)
            .into();
        } else {
            plan.executable = "/bin/sh".into();
            plan.args = ["-c", "while read -r line; do :; done"]
                .map(Into::into)
                .into();
        }
        runtime
            .start(id, &plan, Some(Provider::Pi), run.clone())
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        if attempt == 0 {
            loop {
                let history = runtime.history(id).unwrap();
                if history.iter().any(|event| matches!(&event.kind, AgentEventKind::Message { role: MessageRole::User, text, .. } if text == "Fix the bug")) {
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "Pi user message was not observed"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
            let first_delta = json!({"type":"message_update","forkyardMessageId":"pi-stream:assistant-1","assistantMessageEvent":{"type":"text_delta","delta":"Fixed "}});
            let second_delta = json!({"type":"message_update","forkyardMessageId":"pi-stream:assistant-1","assistantMessageEvent":{"type":"text_delta","delta":"it"}});
            std::fs::write(run.join("inbox/first-0003.json"), first_delta.to_string()).unwrap();
            std::fs::write(run.join("inbox/first-0004.json"), second_delta.to_string()).unwrap();
            use std::io::Write as _;
            std::fs::OpenOptions::new()
                .append(true)
                .open(&transcript)
                .unwrap()
                .write_all(format!("{assistant}\n").as_bytes())
                .unwrap();
            std::fs::write(
                run.join("inbox/first-0005.json"),
                json!({"type":"agent_settled"}).to_string(),
            )
            .unwrap();
        }
        let settled = run.join(format!("observed/{prefix}-0003.json"));
        let streamed_settled = run.join(format!("observed/{prefix}-0005.json"));
        loop {
            let history = runtime.history(id).unwrap();
            let assistant_seen = history.iter().any(|event| matches!(&event.kind, AgentEventKind::Message { role: MessageRole::Assistant, text, .. } if text == "Fixed it"));
            let done = if attempt == 0 {
                streamed_settled.exists() && assistant_seen
            } else {
                settled.exists() && assistant_seen
            };
            if done {
                assert!(history.iter().any(|event| matches!(&event.kind, AgentEventKind::SessionStarted { provider_session_id, .. } if provider_session_id == &transcript.to_string_lossy())));
                break;
            }
            assert!(Instant::now() < deadline, "Pi events were not observed");
            std::thread::sleep(Duration::from_millis(10));
        }
        runtime.stop(id).unwrap();
        while runtime.is_running(id) {
            assert!(Instant::now() < deadline, "Pi fixture did not stop");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    let history = EventLog::open(&runtime.session_directory(id)).unwrap();
    let messages: Vec<_> = history
        .events
        .iter()
        .filter(|event| matches!(event.kind, AgentEventKind::Message { .. }))
        .collect();
    assert_eq!(
        messages.len(),
        2,
        "Streaming plus the final transcript must remain one assistant message"
    );
    assert!(matches!(
        &messages[1].kind,
        AgentEventKind::Message { id, text, append: false, .. }
            if id == "pi-stream:assistant-1" && text == "Fixed it"
    ));
    assert_eq!(
        std::fs::read_to_string(transcript).unwrap(),
        format!("{user}\n{assistant}\n")
    );
}

#[test]
fn manager_provider_choices_follow_the_adapter_registry() {
    let definitions = tool_definitions(true);
    let create = definitions
        .iter()
        .find(|tool| tool["name"] == "create_session")
        .unwrap();
    let providers = &create["inputSchema"]["properties"]["provider"]["enum"];
    assert_eq!(
        *providers,
        json!(
            forkyard_agents::adapters()
                .iter()
                .map(|adapter| adapter.provider())
                .collect::<Vec<_>>()
        )
    );
    assert!(providers.as_array().unwrap().contains(&json!("pi")));
    assert!(
        !tool_definitions(false)
            .iter()
            .any(|tool| tool["name"] == "create_session")
    );
}
