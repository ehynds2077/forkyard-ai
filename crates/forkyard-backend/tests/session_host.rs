//! The backend and its session host as the separate processes they are.
use forkyard_backend::{server::Server, session_host::Runtime};
use forkyard_core::{Provider, SessionKind, SessionRole, Store, Workspace};
use forkyard_protocol::{
    backend::{Command as BackendCommand, Snapshot, connection},
    host::{Client, Command, Tool},
    launch,
    service::ServiceControl,
};
use forkyard_session_host::Host;
use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    process::{Child, Command as Process, Stdio},
    time::{Duration, Instant},
};
use uuid::Uuid;

// The test harness doubles as a disposable host/backend executable. These are
// separate OS processes so killing the controller genuinely tests ownership.
#[test]
#[ignore = "subprocess fixture, invoked by persistent-host tests"]
fn process_fixture() {
    let Ok(root) = std::env::var("FORKYARD_HOST_TEST_ROOT") else {
        return;
    };
    let root = Path::new(&root);
    if std::env::var("FORKYARD_HOST_TEST_ROLE").unwrap() == "host" {
        Host::bind(root)
            .unwrap()
            .run(ServiceControl::default())
            .unwrap();
    } else {
        Server::bind(root, &std::env::current_exe().unwrap())
            .unwrap()
            .run(ServiceControl::default())
            .unwrap();
    }
}
/// Generous: the merge queue runs the whole workspace suite on a busy machine.
fn wait(mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !ready() {
        assert!(Instant::now() < deadline, "timed out");
        std::thread::sleep(Duration::from_millis(20));
    }
}
fn spawn(root: &Path, role: &str) -> Child {
    let log = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(root.join(format!("{role}.log")))
        .unwrap();
    Process::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "process_fixture", "--nocapture"])
        .env("FORKYARD_HOST_TEST_ROOT", root)
        .env("FORKYARD_HOST_TEST_ROLE", role)
        .stdin(Stdio::null())
        .stdout(log.try_clone().unwrap())
        .stderr(log)
        .spawn()
        .unwrap()
}
struct Fixture {
    directory: tempfile::TempDir,
    host: Child,
    backend: Option<Child>,
    id: Uuid,
}
impl Fixture {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let mut workspace = Workspace::default();
        let project = workspace
            .add_project("Fixture", directory.path().into(), "")
            .unwrap();
        let id = workspace
            .create_session(
                project,
                "Survives restarts",
                "",
                Provider::Codex,
                SessionRole::Worker,
            )
            .unwrap();
        workspace.session_mut(id).unwrap().kind = SessionKind::Terminal;
        workspace.session_mut(id).unwrap().status = forkyard_core::SessionStatus::Idle;
        Store::new(directory.path().join("workspace.json"))
            .save(&workspace)
            .unwrap();
        let host = spawn(directory.path(), "host");
        wait(|| Client::read(directory.path()).is_ok_and(|c| c.probe().is_ok()));
        Self {
            directory,
            host,
            backend: None,
            id,
        }
    }
    fn client(&self) -> Client {
        Client::read(self.directory.path()).unwrap()
    }
    fn start_backend(&mut self) {
        let mut backend = spawn(self.directory.path(), "backend");
        wait(|| {
            if let Some(exit) = backend.try_wait().unwrap() {
                panic!(
                    "backend exited {exit}: {}",
                    fs::read_to_string(self.directory.path().join("backend.log")).unwrap()
                );
            }
            connection::read_endpoint(self.directory.path()).is_ok_and(|e| e.pid == backend.id())
        });
        self.backend = Some(backend);
    }
    fn request(&self, command: BackendCommand) -> Value {
        let endpoint = connection::read_endpoint(self.directory.path()).unwrap();
        connection::exchange(&endpoint, Uuid::new_v4(), Uuid::new_v4(), command)
            .unwrap()
            .result
            .unwrap()
    }
    fn snapshot(&self) -> Snapshot {
        serde_json::from_value(self.request(BackendCommand::Watch {
            sessions: vec![self.id],
            terminals: vec![forkyard_protocol::terminal::TerminalCursor {
                key: forkyard_protocol::terminal::TerminalKey {
                    session: self.id,
                    shell: false,
                },
                generation: Uuid::nil(),
                revision: u64::MAX,
                supports_deltas: false,
            }],
            workspace: None,
        }))
        .unwrap()
    }
    fn stop_backend(&mut self, crash: bool) {
        if crash {
            self.backend.as_mut().unwrap().kill().unwrap();
        } else {
            self.request(BackendCommand::Detach);
        }
        let mut backend = self.backend.take().unwrap();
        wait(|| backend.try_wait().unwrap().is_some());
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        if let Some(mut child) = self.backend.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        if let Ok(client) = Client::read(self.directory.path()) {
            let _ = client.shutdown();
        }
        let deadline = Instant::now() + Duration::from_secs(3);
        while self.host.try_wait().ok().flatten().is_none() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = self.host.kill();
        let _ = self.host.wait();
    }
}

fn preview_control() -> ServiceControl {
    ServiceControl {
        preview_idle_timeout: Some(Duration::from_millis(100)),
        ..Default::default()
    }
}

#[test]
fn unused_preview_detaches_and_its_host_exits_after_the_last_viewer() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let viewer = forkyard_protocol::service::preview_viewer(root).unwrap();
    let host = forkyard_session_host::HostThread::start(root, preview_control()).unwrap();
    let backend = Server::bind(root, &std::env::current_exe().unwrap()).unwrap();
    let worker = std::thread::spawn(move || backend.run(preview_control()));
    std::thread::sleep(Duration::from_millis(300));
    assert!(!worker.is_finished());
    Client::read(root).unwrap().probe().unwrap();
    drop(viewer);
    wait(|| worker.is_finished());
    worker.join().unwrap().unwrap();
    wait(|| !root.join("session-host/endpoint.json").exists());
    host.stop().unwrap();
    assert!(!root.join("backend/endpoint.json").exists());
}

#[cfg(unix)]
#[test]
fn preview_keeps_an_open_shell_even_without_a_viewer_or_backend() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let viewer = forkyard_protocol::service::preview_viewer(root).unwrap();
    let host = forkyard_session_host::HostThread::start(root, preview_control()).unwrap();
    let mut server = Server::bind(root, &std::env::current_exe().unwrap()).unwrap();
    let client = server.controller.runtime.host.clone();
    let id = Uuid::new_v4();
    server.controller.runtime.start_shell(id, root).unwrap();
    let endpoint = server.endpoint.clone();
    let worker = std::thread::spawn(move || server.run(preview_control()));
    drop(viewer);
    std::thread::sleep(Duration::from_millis(300));
    assert!(!worker.is_finished());
    connection::exchange(
        &endpoint,
        Uuid::new_v4(),
        Uuid::new_v4(),
        BackendCommand::Detach,
    )
    .unwrap()
    .result
    .unwrap();
    worker.join().unwrap().unwrap();
    std::thread::sleep(Duration::from_millis(300));
    client.call::<()>(Command::StopShell(id)).unwrap();
    host.stop().unwrap();
}

#[test]
#[cfg(unix)]
fn terminal_process_and_outage_output_survive_detach_and_backend_crash() {
    let mut fixture = Fixture::new();
    fixture.start_backend();
    fixture.request(BackendCommand::Start(fixture.id));
    wait(|| !fixture.snapshot().terminals.is_empty());
    let terminal = fixture.snapshot().terminals.remove(0);
    for crash in [false, true] {
        let marker = fixture.directory.path().join(format!("outage-{crash}"));
        fixture.request(BackendCommand::TerminalPaste {
            key: terminal.key,
            generation: terminal.generation,
            text: format!(
                "sleep 0.5; printf '\\162\\145\\163\\164\\141\\162\\164-output\\n'; touch '{}'",
                marker.display().to_string().replace('\'', "'\\''")
            ),
            submit: true,
        });
        fixture.stop_backend(crash);
        assert!(fixture.host.try_wait().unwrap().is_none());
        // Wait for evidence that the shell wrote while the backend was down;
        // shell startup and loaded CI machines can exceed a fixed 800 ms sleep.
        wait(|| marker.exists());
        fixture.start_backend();
        let after = fixture.snapshot().terminals.remove(0);
        assert_eq!(after.process_id, terminal.process_id);
        assert_eq!(after.generation, terminal.generation);
        assert!(after.alive);
        let mut screen = forkyard_protocol::terminal::TerminalState::new(30, 100);
        after.frame.unwrap().apply(&mut screen);
        assert!(
            screen.contents().contains("restart-output"),
            "{}",
            screen.contents()
        );
    }
    fixture.request(BackendCommand::Shutdown);
    wait(|| fixture.host.try_wait().unwrap().is_some());
}

/// Settings compares these to tell whether a restart would update the host.
#[test]
fn hosts_report_the_build_a_restart_would_start() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let installed = Path::new("/usr/bin/true");
    assert_eq!(launch::session_host_build(root, installed).unwrap(), None);
    // Starting Forkyard pins the backend, which then pins its host from itself.
    let backend = launch::pin_executable(root, installed, "backend").unwrap();
    let helper = launch::pin_executable(root, &backend, "session-host").unwrap();
    let mut host = Client {
        endpoint: forkyard_protocol::host::Endpoint {
            protocol: forkyard_protocol::host::VERSION,
            instance: Uuid::new_v4(),
            address: "127.0.0.1:9".parse().unwrap(),
            token: String::new(),
            pid: 1,
            helper,
            control: String::new(),
        },
        backend: Uuid::new_v4(),
    };
    assert!(host.build().is_some());
    assert_eq!(
        host.build(),
        launch::session_host_build(root, installed).unwrap()
    );
    // A host run straight from a build directory is not pinned.
    host.endpoint.helper = installed.into();
    assert_eq!(host.build(), None);
}

#[test]
fn new_agents_use_current_backend_helpers_with_an_older_live_host() {
    let mut fixture = Fixture::new();
    let mut client = fixture.client();
    let host_instance = client.instance();
    // The host may have been launched by a build without newer MCP tools.
    client.endpoint.helper = fixture.directory.path().join("older-host-executable");
    let runtime = Runtime::new(fixture.directory.path().join("sessions"), client);
    assert_eq!(runtime.helper().unwrap(), std::env::current_exe().unwrap());
    assert_eq!(runtime.host.instance(), host_instance);
    assert!(fixture.host.try_wait().unwrap().is_none());
    // Dropping a backend facade still must not stop or replace the host.
    drop(runtime);
    fixture.client().probe().unwrap();
}

#[test]
#[cfg(unix)]
fn hosted_terminal_typing_round_trips_through_the_viewer() {
    typing_round_trip(true);
}

#[test]
#[cfg(unix)]
fn hosted_terminal_typing_preserves_populated_scrollback() {
    typing_round_trip(false);
}

#[cfg(unix)]
fn typing_round_trip(alternate: bool) {
    use alacritty_terminal::grid::Dimensions;
    use forkyard_protocol::terminal::ConsoleView;
    use std::sync::Arc;

    let mut fixture = Fixture::new();
    let host = fixture.client();
    host.attach().unwrap();
    let mut plan = forkyard_agents::shell_plan(fixture.directory.path());
    plan.executable = "/bin/sh".into();
    let screen = if alternate {
        r"printf '\033[?1049h';"
    } else {
        ""
    };
    let lines = if alternate { 50 } else { 2100 };
    plan.args = vec!["-c".into(), format!(
        "stty -echo -icanon; {screen} i=0; while [ $i -lt {lines} ]; do printf '%0130d\\r\\n' $i; i=$((i+1)); done; printf 'typing-ready:'; cat"
    ).into()];
    host.call::<Value>(Command::Start {
        id: fixture.id,
        plan,
        provider: None,
        directory: fixture.directory.path().join("typing"),
    })
    .unwrap();
    fixture.start_backend();
    let mut viewer = forkyard_protocol::client::Client::connect(
        fixture.directory.path().into(),
        connection::read_endpoint(fixture.directory.path()).unwrap(),
        Arc::new(|| {}),
    )
    .unwrap();
    wait(|| {
        viewer.poll();
        let Some(console) = viewer.runtime.consoles.get_mut(&fixture.id) else {
            return false;
        };
        console.resize(70, 180).unwrap();
        let state = console.state().lock().unwrap();
        state.term.screen_lines() == 70
            && state.term.columns() == 180
            && state.contents().contains("typing-ready:")
    });
    // Exercise the persistent host, controller, async input queue and viewer
    // polling with a populated terminal at the smaller default text size.
    let mut expected = String::from("typing-ready:");
    let mut echo_times = Vec::new();
    let keys: &[u8] = if alternate {
        b"abcdefghijklmnopqrstuvwxyz012345"
    } else {
        b"abcdefgh"
    };
    for byte in keys {
        std::thread::sleep(Duration::from_millis(25));
        let start = Instant::now();
        viewer.runtime.consoles[&fixture.id]
            .write(&[*byte])
            .unwrap();
        expected.push(*byte as char);
        loop {
            viewer.poll();
            let state = viewer.runtime.consoles[&fixture.id].state().lock().unwrap();
            if !alternate {
                assert!(state.term.grid().history_size() > 500);
            }
            if state.contents().contains(&expected) {
                break;
            }
            drop(state);
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "terminal input was lost or reordered"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        echo_times.push(start.elapsed().as_micros());
    }
    echo_times.sort_unstable();
    println!(
        "hosted typing echo (alternate={alternate}): median {} us, p95 {} us",
        echo_times[echo_times.len() / 2],
        echo_times[echo_times.len() * 95 / 100]
    );
}

#[test]
fn native_approval_and_tool_endpoint_survive_backend_downtime() {
    let mut fixture = Fixture::new();
    let host = fixture.client();
    host.attach().unwrap();
    let token: String = host.call(Command::Authorize(fixture.id)).unwrap();
    let mut plan = forkyard_agents::shell_plan(fixture.directory.path());
    plan.executable = if cfg!(windows) { "python" } else { "python3" }.into();
    plan.args = vec![
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../forkyard-session-host/tests/fixtures/codex_server.py")
            .into_os_string(),
    ];
    plan.transport = forkyard_agents::Transport::Codex {
        prompt: "ask".into(),
        resume_id: None,
    };
    host.call::<()>(Command::Start {
        id: fixture.id,
        plan,
        provider: Some(Provider::Codex),
        directory: fixture.directory.path().join("run"),
    })
    .unwrap();
    fixture.start_backend();
    wait(|| {
        fixture
            .snapshot()
            .sessions
            .get(&fixture.id)
            .and_then(|s| s.chat.as_ref())
            .is_some_and(|c| !c.requests.is_empty())
    });
    let before = fixture.snapshot().sessions.remove(&fixture.id).unwrap();
    let request = before.chat.unwrap().requests[0].id.clone();
    let outbox = fixture
        .directory
        .path()
        .join("session-host/events")
        .join(format!("{}.jsonl", host.instance()));
    wait(|| fs::metadata(&outbox).is_ok_and(|m| m.len() == 0));
    assert!(
        fixture
            .snapshot()
            .workspace
            .as_ref()
            .unwrap()
            .runtime_checkpoint
            .unwrap()
            .1
            > 0
    );
    fixture.stop_backend(true);
    let address = host.endpoint.control.clone();
    let pending = std::thread::spawn(move || {
        forkyard_protocol::tools::control_request(
            &address,
            &token,
            "ask_user",
            json!({"question":"Sent while backend is absent"}),
        )
    });
    std::thread::sleep(Duration::from_millis(200));
    assert!(!pending.is_finished());
    fixture.start_backend();
    pending.join().unwrap().unwrap();
    let after = fixture.snapshot().sessions.remove(&fixture.id).unwrap();
    assert_eq!(before.generation, after.generation);
    assert_eq!(after.chat.unwrap().requests[0].id, request);
    fixture.request(BackendCommand::Respond {
        session: fixture.id,
        generation: after.generation.unwrap(),
        request,
        response: json!({"answers":{"choice":{"answers":["A"]}}}),
    });
    wait(|| {
        fixture.snapshot().sessions[&fixture.id]
            .chat
            .as_ref()
            .is_some_and(|c| c.requests.is_empty())
    });
    assert_eq!(
        fixture
            .snapshot()
            .workspace
            .as_ref()
            .unwrap()
            .questions
            .iter()
            .filter(|q| q.text == "Sent while backend is absent")
            .count(),
        1
    );
    fixture.stop_backend(false);
    fixture.start_backend();
    assert_eq!(
        fixture
            .snapshot()
            .workspace
            .as_ref()
            .unwrap()
            .questions
            .iter()
            .filter(|q| q.text == "Sent while backend is absent")
            .count(),
        1
    );
    let log = fs::read_to_string(fixture.directory.path().join("requests.jsonl")).unwrap();
    assert_eq!(
        log.lines()
            .filter(|line| serde_json::from_str::<Value>(line).unwrap()["method"] == "initialize")
            .count(),
        1,
        "provider was restarted"
    );
}

#[test]
fn claimed_tool_is_not_reexecuted_after_backend_reattachment() {
    let fixture = Fixture::new();
    let first = fixture.client();
    first.attach().unwrap();
    let token: String = first.call(Command::Authorize(fixture.id)).unwrap();
    let address = first.endpoint.control.clone();
    let pending = std::thread::spawn(move || {
        forkyard_protocol::tools::control_request(
            &address,
            &token,
            "ask_user",
            json!({"question":"claim then disappear"}),
        )
    });
    wait(|| first.call::<Vec<Tool>>(Command::Tools).unwrap().len() == 1);
    let second = fixture.client();
    second.attach().unwrap();
    assert!(
        pending
            .join()
            .unwrap()
            .unwrap_err()
            .to_string()
            .contains("uncertain")
    );
    assert!(second.call::<Vec<Tool>>(Command::Tools).unwrap().is_empty());
    assert!(first.call::<Value>(Command::Authorize(fixture.id)).is_err());
    let mut incompatible = fixture.client();
    incompatible.endpoint.protocol += 1;
    assert!(incompatible.probe().is_err());
    assert!(second.probe().is_ok());
}

#[test]
fn deleted_session_history_is_not_recreated_by_cached_runtime_state() {
    let mut fixture = Fixture::new();
    fixture.start_backend();
    fixture.request(BackendCommand::Start(fixture.id));
    wait(|| !fixture.snapshot().terminals.is_empty());
    fixture.request(BackendCommand::Delete(fixture.id));
    let directory = fixture
        .directory
        .path()
        .join("sessions")
        .join(fixture.id.to_string());
    wait(|| !directory.exists());
    for _ in 0..10 {
        fixture.request(BackendCommand::Watch {
            sessions: vec![],
            terminals: vec![],
            workspace: None,
        });
        std::thread::sleep(Duration::from_millis(30));
    }
    assert!(!directory.exists());
}

#[test]
fn multiple_session_terminals_keep_their_processes_and_ownership_after_backend_restart() {
    let mut fixture = Fixture::new();
    fixture.start_backend();
    let first: Uuid =
        serde_json::from_value(fixture.request(BackendCommand::NewTerminal(fixture.id))).unwrap();
    let second: Uuid =
        serde_json::from_value(fixture.request(BackendCommand::NewTerminal(fixture.id))).unwrap();
    let before = fixture.snapshot();
    let first_process = before
        .terminals
        .iter()
        .find(|t| t.key.session == first && t.key.shell)
        .unwrap()
        .clone();
    let second_process = before
        .terminals
        .iter()
        .find(|t| t.key.session == second && t.key.shell)
        .unwrap()
        .clone();
    for crash in [false, true] {
        fixture.stop_backend(crash);
        assert!(fixture.host.try_wait().unwrap().is_none());
        fixture.start_backend();
        let after = fixture.snapshot();
        assert_eq!(
            after
                .workspace
                .as_ref()
                .unwrap()
                .session_terminals(fixture.id)
                .map(|tab| tab.id)
                .collect::<Vec<_>>(),
            vec![first, second]
        );
        for process in [&first_process, &second_process] {
            let reconnected = after
                .terminals
                .iter()
                .find(|t| t.key == process.key)
                .unwrap();
            assert!(reconnected.alive);
            assert_eq!(reconnected.process_id, process.process_id);
            assert_eq!(reconnected.generation, process.generation);
        }
        assert_eq!(
            after.workspace.as_ref().unwrap().sessions.len(),
            before.workspace.as_ref().unwrap().sessions.len()
        );
    }
    fixture.request(BackendCommand::CloseTerminal {
        session: fixture.id,
        terminal: first,
    });
    wait(|| {
        !fixture
            .snapshot()
            .terminals
            .iter()
            .any(|t| t.key.session == first && t.alive)
    });
    assert!(
        fixture
            .snapshot()
            .terminals
            .iter()
            .any(|t| t.key.session == second && t.alive)
    );
}
