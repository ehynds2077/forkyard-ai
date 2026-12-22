#[cfg(unix)]
use forkyard_agents::shell_plan;
use forkyard_agents::{AgentEvent, AgentEventKind};
use forkyard_protocol::tools::{control_request, serve_mcp};
use forkyard_session_host::*;
use serde_json::{Value, json};
use std::{io::BufRead, sync::Arc, time::Duration};
#[cfg(unix)]
use std::{sync::mpsc, time::Instant};

#[cfg(unix)]
#[test]
fn pty_preserves_color_tty_input_and_resize() {
    let directory = tempfile::tempdir().unwrap();
    let mut plan = shell_plan(directory.path());
    plan.executable = "/bin/sh".into();
    plan.args=vec!["-c".into(),r#"test -t 0 && printf '\033[31mtty-ready\033[0m\n'; read value; stty size; printf 'reply:%s\n' "$value""#.into()];
    let (sender, receiver) = mpsc::channel();
    let mut console = PtyConsole::spawn(
        &plan,
        &directory.path().join("terminal.log"),
        Arc::new(|| {}),
        move |success| {
            let _ = sender.send(success);
        },
    )
    .unwrap();
    console.resize(36, 110).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if console
            .state
            .lock()
            .unwrap()
            .contents()
            .contains("tty-ready")
        {
            break;
        }
        assert!(Instant::now() < deadline, "PTY output timed out");
        std::thread::sleep(Duration::from_millis(10));
    }
    let state = console.state.lock().unwrap();
    assert_eq!(
        state.term.grid()[alacritty_terminal::index::Point::new(
            alacritty_terminal::index::Line(0),
            alacritty_terminal::index::Column(0)
        )]
        .fg,
        alacritty_terminal::vte::ansi::Color::Named(alacritty_terminal::vte::ansi::NamedColor::Red)
    );
    drop(state);
    console.write(b"hello\r").unwrap();
    assert!(receiver.recv_timeout(Duration::from_secs(5)).unwrap());
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let contents = console.state.lock().unwrap().contents();
        if contents.contains("reply:hello") {
            assert!(contents.contains("36 110"));
            break;
        }
        assert!(Instant::now() < deadline, "Final output timed out");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(unix)]
#[test]
fn terminal_delivers_escape_tab_and_control_c_as_raw_bytes() {
    let directory = tempfile::tempdir().unwrap();
    let mut plan = shell_plan(directory.path());
    plan.executable = "/bin/sh".into();
    plan.args = vec![
        "-c".into(),
        r"stty raw -echo; printf ready; od -An -tu1 -N3".into(),
    ];
    let (sender, receiver) = mpsc::channel();
    let console = PtyConsole::spawn(
        &plan,
        &directory.path().join("terminal.log"),
        Arc::new(|| {}),
        move |success| {
            let _ = sender.send(success);
        },
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !console.state.lock().unwrap().contents().contains("ready") {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    console.write(b"\x1b\t\x03").unwrap();
    assert!(receiver.recv_timeout(Duration::from_secs(5)).unwrap());
    loop {
        let output = console.state.lock().unwrap().contents();
        if output
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .contains("27 9 3")
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "Unexpected terminal bytes: {output}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(unix)]
#[test]
fn multiline_paste_uses_brackets_and_normalizes_line_endings() {
    let directory = tempfile::tempdir().unwrap();
    let mut plan = shell_plan(directory.path());
    plan.executable = "/bin/sh".into();
    plan.args = vec![
        "-c".into(),
        r"stty raw -echo; printf '\033[?2004hready'; od -An -tx1 -N15".into(),
    ];
    let console = PtyConsole::spawn(
        &plan,
        &directory.path().join("terminal.log"),
        Arc::new(|| {}),
        |_| {},
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !console.state.lock().unwrap().contents().contains("ready") {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    console.paste("a\r\nb", false).unwrap();
    loop {
        let text = console
            .state
            .lock()
            .unwrap()
            .contents()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        if text.contains("1b 5b 32 30 30 7e 61 0a 62 1b 5b 32 30 31 7e") {
            break;
        }
        assert!(Instant::now() < deadline, "Unexpected paste bytes: {text}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn long_streaming_replies_preserve_earlier_messages_after_replay() {
    let directory = tempfile::tempdir().unwrap();
    let id = uuid::Uuid::new_v4();
    let mut log = EventLog::open(directory.path()).unwrap();
    for index in 0..1005 {
        log.append(AgentEvent {
            id: index.to_string(),
            session_id: id,
            kind: AgentEventKind::Message {
                id: if index == 0 { "user" } else { "reply" }.into(),
                role: if index == 0 {
                    forkyard_agents::MessageRole::User
                } else {
                    forkyard_agents::MessageRole::Assistant
                },
                text: index.to_string(),
                append: false,
            },
            raw: Value::Null,
        })
        .unwrap();
    }
    assert_eq!(log.events.len(), 2);
    drop(log);
    let log = EventLog::open(directory.path()).unwrap();
    assert_eq!(log.events.len(), 2);
    assert!(matches!(&log.events[1].kind, AgentEventKind::Message { text, .. } if text == "1004"));
}

#[cfg(unix)]
#[test]
fn stopping_a_console_terminates_its_child_and_reaps_the_process() {
    let directory = tempfile::tempdir().unwrap();
    let mut plan = shell_plan(directory.path());
    plan.executable = "/bin/sh".into();
    plan.args = vec!["-c".into(), "printf ready; sleep 60".into()];
    let (sender, receiver) = mpsc::channel();
    let mut console = PtyConsole::spawn(
        &plan,
        &directory.path().join("terminal.log"),
        Arc::new(|| {}),
        move |_| {
            let _ = sender.send(());
        },
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    while !console.state.lock().unwrap().contents().contains("ready") {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    console.stop().unwrap();
    receiver.recv_timeout(Duration::from_secs(4)).unwrap();
    assert!(!console.is_alive());
}

#[test]
fn event_replay_is_idempotent_across_restarts() {
    let directory = tempfile::tempdir().unwrap();
    let event = AgentEvent {
        id: "hook:1".into(),
        session_id: uuid::Uuid::new_v4(),
        kind: AgentEventKind::Notice {
            message: "ready".into(),
        },
        raw: Value::Null,
    };
    let mut log = EventLog::open(directory.path()).unwrap();
    assert!(log.append(event.clone()).unwrap());
    drop(log);
    let mut log = EventLog::open(directory.path()).unwrap();
    assert!(!log.append(event).unwrap());
    assert_eq!(log.events.len(), 1);
}

#[test]
fn crash_interrupted_event_tail_does_not_destroy_completed_records() {
    let directory = tempfile::tempdir().unwrap();
    let mut log = EventLog::open(directory.path()).unwrap();
    let event = AgentEvent {
        id: "first".into(),
        session_id: uuid::Uuid::new_v4(),
        kind: AgentEventKind::Notice {
            message: "kept".into(),
        },
        raw: Value::Null,
    };
    log.append(event.clone()).unwrap();
    drop(log);
    {
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(directory.path().join("events.jsonl"))
            .unwrap();
        file.write_all(b"{unfinished").unwrap();
    }
    let mut log = EventLog::open(directory.path()).unwrap();
    assert_eq!(log.events.len(), 1);
    let mut next = event;
    next.id = "second".into();
    log.append(next).unwrap();
    drop(log);
    assert_eq!(EventLog::open(directory.path()).unwrap().events.len(), 2);
}

#[test]
fn local_control_authenticates_the_actor_and_rejects_unknown_tokens() {
    let server = ControlServer::start(Arc::new(|| {})).unwrap();
    let actor = uuid::Uuid::new_v4();
    let token = server.authorize(actor);
    let address = server.address.clone();
    let handle =
        std::thread::spawn(move || control_request(&address, &token, "list_sessions", json!({})));
    let call = server.calls.recv_timeout(Duration::from_secs(3)).unwrap();
    assert_eq!(call.actor, actor);
    call.reply.send(Ok(json!({"ok":true}))).unwrap();
    assert_eq!(handle.join().unwrap().unwrap()["ok"], true);
    assert!(control_request(&server.address, "unknown", "list_sessions", json!({})).is_err());
}

#[test]
fn mcp_initializes_and_scopes_worker_tools() {
    let input=[
        json!({"jsonrpc":"2.0","id":"discover","method":"server/discover"}),
        json!({"jsonrpc":"2.0","id":0,"method":"tools/list"}),
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}),
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
        json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"create_session","arguments":{}}}),
        json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"ask_manager","arguments":{"question":"Which module?"}}}),
        json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"rename_session","arguments":{"title":"Sidebar redesign"}}}),
        json!({"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"list_activity","arguments":{}}}),
    ].iter().map(Value::to_string).collect::<Vec<_>>().join("\n")+"\n";
    let mut output = vec![];
    serve_mcp(
        std::io::Cursor::new(input),
        &mut output,
        false,
        |name, arguments| {
            assert!(["ask_manager", "rename_session", "list_activity"].contains(&name));
            if name == "rename_session" {
                assert_eq!(arguments, json!({"title":"Sidebar redesign"}));
            }
            Ok(json!({"forwarded":true}))
        },
    )
    .unwrap();
    let mut replies = std::io::BufReader::new(output.as_slice())
        .lines()
        .map(|line| serde_json::from_str::<Value>(&line.unwrap()).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(replies.remove(0)["error"]["code"], -32601);
    assert_eq!(replies[0]["error"]["code"], -32002);
    assert_eq!(replies[1]["result"]["protocolVersion"], "2025-11-25");
    assert!(
        !replies[2]["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["name"] == "create_session")
    );
    assert_eq!(replies[3]["error"]["code"], -32602);
    assert_eq!(replies[4]["result"]["isError"], false);
    assert_eq!(replies[5]["result"]["isError"], false);
    assert_eq!(replies[6]["result"]["isError"], false);
    let activity = replies[2]["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["name"] == "list_activity")
        .unwrap();
    assert_eq!(activity["annotations"]["readOnlyHint"], true);
    let rename = replies[2]["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["name"] == "rename_session")
        .unwrap();
    assert_eq!(rename["inputSchema"]["required"], json!(["title"]));
    assert!(
        rename["inputSchema"]["properties"]
            .get("session_id")
            .is_none()
    );
}
