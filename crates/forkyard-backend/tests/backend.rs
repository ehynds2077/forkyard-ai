use forkyard_backend::server::Server;
use forkyard_core::{Provider, SessionKind, SessionRole, Store, Workspace};
use forkyard_protocol::{
    backend::{connection, *},
    client::Client,
    service::ServiceControl,
    terminal::{TerminalCursor, TerminalKey},
};
use forkyard_session_host::HostThread;
use std::{
    path::Path,
    sync::{Arc, atomic::Ordering},
    time::{Duration, Instant},
};
use uuid::Uuid;

/// The test owns the host, so binding never starts one of its own.
fn host(root: &Path) -> HostThread {
    HostThread::start(root, ServiceControl::default()).unwrap()
}
fn bind(root: &Path) -> anyhow::Result<Server> {
    Server::bind(root, &std::env::current_exe()?)
}

struct Fixture {
    _host: HostThread,
    dir: tempfile::TempDir,
    endpoint: Endpoint,
    control: ServiceControl,
    worker: Option<std::thread::JoinHandle<anyhow::Result<()>>>,
    session: Uuid,
    question: Uuid,
    control_address: String,
    control_token: String,
}
impl Fixture {
    fn new() -> Self {
        Self::with_session(|_| {})
    }
    /// The same, with its session changed before the backend starts.
    fn with_session(prepare: impl FnOnce(&mut forkyard_core::Session)) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut workspace = Workspace::default();
        let project = workspace
            .add_project("Test", dir.path().into(), "")
            .unwrap();
        let session = workspace
            .create_session(
                project,
                "Persistent agent",
                "",
                Provider::Claude,
                SessionRole::Worker,
            )
            .unwrap();
        let question = workspace
            .ask_user(session, "Which approach?".into())
            .unwrap();
        prepare(workspace.session_mut(session).unwrap());
        Store::new(dir.path().join("workspace.json"))
            .save(&workspace)
            .unwrap();
        let host = host(dir.path());
        let mut server = bind(dir.path()).unwrap();
        let mut plan = forkyard_agents::shell_plan(dir.path());
        #[cfg(unix)]
        {
            plan.executable = "/bin/sh".into();
            plan.args=vec!["-c".into(),"printf 'ready\\n'; while IFS= read -r line; do printf 'received:%s\\n' \"$line\"; done".into()];
        }
        #[cfg(windows)]
        {
            plan.executable = "cmd.exe".into();
            plan.args = vec!["/Q".into()];
        }
        let run = server.controller.runtime.run_directory(session).unwrap();
        server
            .controller
            .runtime
            .start(session, &plan, None, run)
            .unwrap();
        let control_address = server.controller.control.address.clone();
        let control_token = server.controller.control.authorize(session).unwrap();
        let endpoint = server.endpoint.clone();
        let control = ServiceControl::default();
        let cloned = control.clone();
        let worker = std::thread::spawn(move || server.run(cloned));
        Self {
            _host: host,
            dir,
            endpoint,
            control,
            worker: Some(worker),
            session,
            question,
            control_address,
            control_token,
        }
    }
    fn client(&self) -> Client {
        Client::connect(
            self.dir.path().into(),
            self.endpoint.clone(),
            Arc::new(|| {}),
        )
        .unwrap()
    }
    fn request(&self, client: Uuid, id: Uuid, command: Command) -> Response {
        connection::exchange(&self.endpoint, client, id, command).unwrap()
    }
    fn snapshot(&self) -> Snapshot {
        serde_json::from_value(
            self.request(
                Uuid::new_v4(),
                Uuid::new_v4(),
                Command::Watch {
                    sessions: vec![self.session],
                    terminals: vec![TerminalCursor {
                        key: TerminalKey {
                            session: self.session,
                            shell: false,
                        },
                        generation: Uuid::nil(),
                        revision: 0,
                        supports_deltas: false,
                    }],
                    workspace: None,
                },
            )
            .result
            .unwrap(),
        )
        .unwrap()
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.control.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            worker.join().unwrap().unwrap();
        }
    }
}
fn eventually(mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !condition() {
        assert!(Instant::now() < deadline, "timed out");
        std::thread::sleep(Duration::from_millis(30));
    }
}

#[test]
fn dropping_an_idle_server_releases_its_blocked_listener() {
    let dir = tempfile::tempdir().unwrap();
    let _host = host(dir.path());
    let server = bind(dir.path()).unwrap();
    let address = server.endpoint.address;
    drop(server);
    assert!(std::net::TcpStream::connect_timeout(&address, Duration::from_millis(100)).is_err());
    assert!(connection::read_endpoint(dir.path()).is_err());
    // The same workspace can start another backend, once no program that another
    // test is starting still holds a copy of the released lock.
    eventually(|| bind(dir.path()).is_ok());
}

#[test]
fn fragmented_requests_and_backpressured_snapshots_are_transferred_completely() {
    use std::{io::Write, net::TcpStream};

    let dir = tempfile::tempdir().unwrap();
    let _host = host(dir.path());
    let mut server = bind(dir.path()).unwrap();
    // Exceed a socket's send buffer without relying on terminal output timing.
    let name = "snapshot contents ".repeat(256 * 1024);
    server
        .controller
        .workspace
        .add_project(&name, dir.path().into(), "")
        .unwrap();
    let endpoint = server.endpoint.clone();
    let control = ServiceControl::default();
    let worker_control = control.clone();
    let worker = std::thread::spawn(move || server.run(worker_control));
    let result = (|| -> anyhow::Result<()> {
        let mut stream = TcpStream::connect(endpoint.address)?;
        stream.set_read_timeout(Some(Duration::from_secs(5)))?;
        stream.set_write_timeout(Some(Duration::from_secs(5)))?;
        let request = Request {
            protocol: VERSION,
            instance: endpoint.instance,
            token: endpoint.token,
            client: Uuid::new_v4(),
            id: Uuid::new_v4(),
            command: Command::Watch {
                sessions: vec![],
                terminals: vec![],
                workspace: None,
            },
        };
        let body = serde_json::to_vec(&request)?;
        let header = (body.len() as u64).to_be_bytes();
        // Give the accept loop time to read an incomplete header, then body.
        stream.write_all(&header[..3])?;
        std::thread::sleep(Duration::from_millis(100));
        stream.write_all(&header[3..])?;
        stream.write_all(&body[..10])?;
        std::thread::sleep(Duration::from_millis(100));
        stream.write_all(&body[10..])?;
        // Keep the receiver idle while the server fills its send buffer.
        std::thread::sleep(Duration::from_millis(200));
        let response: Response = forkyard_protocol::wire::read_frame(&mut stream)?;
        let snapshot: Snapshot =
            serde_json::from_value(response.result.map_err(anyhow::Error::msg)?)?;
        assert_eq!(snapshot.workspace.as_ref().unwrap().projects[0].name, name);
        Ok(())
    })();
    control.stop.store(true, Ordering::Release);
    worker.join().unwrap().unwrap();
    result.unwrap();
}

#[test]
fn viewers_disconnect_and_reconnect_without_stopping_processes_or_tools() {
    let fixture = Fixture::new();
    let mut first = fixture.client();
    let mut second = fixture.client();
    let pid = first.runtime.consoles[&fixture.session].process_id.unwrap();
    first
        .rename_session(fixture.session, "Renamed from one viewer")
        .unwrap();
    eventually(|| {
        second.poll();
        second.workspace.session(fixture.session).unwrap().title == "Renamed from one viewer"
    });
    drop(first);
    drop(second);
    // The manager/worker tool endpoint must continue making progress with no GUI.
    let result = forkyard_protocol::tools::control_request(
        &fixture.control_address,
        &fixture.control_token,
        "report_progress",
        serde_json::json!({"message":"Still working with every GUI closed"}),
    )
    .unwrap();
    assert!(result.is_object());
    let third = fixture.client();
    assert_eq!(
        third.runtime.consoles[&fixture.session].process_id,
        Some(pid)
    );
    assert!(third.runtime.is_running(fixture.session));
    let snapshot = fixture.snapshot();
    assert!(
        snapshot.histories[&fixture.session]
            .events
            .iter()
            .any(|e| serde_json::to_string(e).unwrap().contains("Still working"))
    );
    assert!(
        bind(fixture.dir.path()).is_err(),
        "only backend owns workspace"
    );
}

#[test]
fn terminal_delivery_warning_clears_on_recovery_without_overwriting_other_notices() {
    use forkyard_protocol::terminal::ConsoleView;

    let fixture = Fixture::new();
    let mut viewer = fixture.client();
    viewer.notice = Some("An unrelated notice".into());
    let console = &viewer.runtime.consoles[&fixture.session];
    console.state();
    let pid = console.process_id;
    fixture
        .request(
            Uuid::new_v4(),
            Uuid::new_v4(),
            Command::TerminalClaim(TerminalKey {
                session: fixture.session,
                shell: false,
            }),
        )
        .result
        .unwrap();
    console.write(b"must_not_deliver\n").unwrap();
    eventually(|| {
        viewer.poll();
        viewer.terminal_notice.is_some()
    });
    assert!(
        viewer
            .terminal_notice
            .as_ref()
            .unwrap()
            .message
            .contains("Pending input was discarded")
    );
    assert_eq!(viewer.notice.as_deref(), Some("An unrelated notice"));
    viewer.runtime.consoles[&fixture.session].claim().unwrap();
    viewer.runtime.consoles[&fixture.session]
        .write(b"recovered\n")
        .unwrap();
    eventually(|| {
        viewer.poll();
        viewer.terminal_notice.is_none()
    });
    assert_eq!(viewer.runtime.consoles[&fixture.session].process_id, pid);
    assert_eq!(viewer.notice.as_deref(), Some("An unrelated notice"));
    eventually(|| {
        viewer.poll();
        viewer.runtime.consoles[&fixture.session]
            .state()
            .lock()
            .unwrap()
            .contents()
            .contains("recovered")
    });
    let state = viewer.runtime.consoles[&fixture.session]
        .state()
        .lock()
        .unwrap();
    assert!(!state.contents().contains("must_not_deliver"));
}

#[test]
fn terminal_recovers_without_a_sticky_disconnect_notice_or_replayed_input() {
    use forkyard_protocol::terminal::ConsoleView;

    let fixture = Fixture::new();
    let mut viewer = fixture.client();
    let pid = viewer.runtime.consoles[&fixture.session].process_id;
    viewer.runtime.consoles[&fixture.session].state();
    viewer.notice = Some("An unrelated notice".into());

    // Interrupt discovery without stopping the backend or its terminal process.
    let endpoint = fixture.dir.path().join("backend/endpoint.json");
    let unavailable = endpoint.with_extension("unavailable");
    std::fs::rename(&endpoint, &unavailable).unwrap();
    eventually(|| {
        viewer.poll();
        !viewer.connected() && viewer.connection_error.is_some()
    });
    let console = viewer.runtime.consoles.get_mut(&fixture.session).unwrap();
    console.resize(24, 80).unwrap();
    let error = console.write(b"must_not_replay\n").unwrap_err();
    assert!(error.is::<forkyard_protocol::client::BackendDisconnected>());

    std::fs::rename(&unavailable, &endpoint).unwrap();
    eventually(|| {
        viewer.poll();
        viewer.connected()
    });
    assert!(viewer.connection_error.is_none());
    assert_eq!(viewer.notice.as_deref(), Some("An unrelated notice"));
    let console = viewer.runtime.consoles.get_mut(&fixture.session).unwrap();
    assert_eq!(console.process_id, pid);
    console.resize(24, 80).unwrap();
    console.write(b"after_reconnect\n").unwrap();
    eventually(|| {
        viewer.poll();
        let state = viewer.runtime.consoles[&fixture.session]
            .state()
            .lock()
            .unwrap();
        assert!(!state.contents().contains("must_not_replay"));
        state.contents().contains("after_reconnect")
    });
    assert_eq!(viewer.notice.as_deref(), Some("An unrelated notice"));
}

#[test]
fn repeated_mutations_are_deduplicated_and_questions_have_one_answer() {
    let fixture = Fixture::new();
    let client = Uuid::new_v4();
    let id = Uuid::new_v4();
    let command = Command::AddProject {
        path: fixture.dir.path().into(),
        name: "Second".into(),
        base_branch: None,
    };
    let first = fixture.request(client, id, command.clone()).result.unwrap();
    assert_eq!(first, fixture.request(client, id, command).result.unwrap());
    assert!(
        fixture
            .request(client, id, Command::Stop(fixture.session))
            .result
            .is_err()
    );
    let a = fixture.client();
    let b = fixture.client();
    a.rpc()
        .call::<()>(Command::Answer {
            question: fixture.question,
            text: "First".into(),
        })
        .unwrap();
    assert!(
        b.rpc()
            .call::<()>(Command::Answer {
                question: fixture.question,
                text: "Late second answer".into()
            })
            .is_err()
    );
    let snapshot = fixture.snapshot();
    assert_eq!(
        snapshot
            .workspace
            .as_ref()
            .unwrap()
            .questions
            .iter()
            .find(|q| q.id == fixture.question)
            .unwrap()
            .answer
            .as_deref(),
        Some("First")
    );
}

#[test]
fn incompatible_or_unauthenticated_viewers_cannot_replace_or_control_backend() {
    let fixture = Fixture::new();
    let pid = fixture.snapshot().terminals[0].process_id;
    let mut endpoint = fixture.endpoint.clone();
    endpoint.protocol = VERSION + 1;
    assert!(
        connection::exchange(&endpoint, Uuid::new_v4(), Uuid::new_v4(), Command::Shutdown).is_err()
    );
    let mut endpoint = fixture.endpoint.clone();
    endpoint.token = "wrong".into();
    assert!(
        connection::exchange(&endpoint, Uuid::new_v4(), Uuid::new_v4(), Command::Shutdown).is_err()
    );
    let mut endpoint = fixture.endpoint.clone();
    endpoint.instance = Uuid::new_v4();
    assert!(
        connection::exchange(&endpoint, Uuid::new_v4(), Uuid::new_v4(), Command::Shutdown).is_err()
    );
    assert_eq!(fixture.snapshot().terminals[0].process_id, pid);
}

#[test]
fn terminal_ownership_and_connection_generation_prevent_stale_input() {
    let fixture = Fixture::new();
    let snapshot = fixture.snapshot();
    let console = &snapshot.terminals[0];
    let key = console.key;
    let generation = console.generation;
    let first = Uuid::new_v4();
    let second = Uuid::new_v4();
    fixture
        .request(first, Uuid::new_v4(), Command::TerminalClaim(key))
        .result
        .unwrap();
    assert!(
        fixture
            .request(
                second,
                Uuid::new_v4(),
                Command::TerminalWrite {
                    key,
                    generation,
                    bytes: b"blocked\n".into()
                }
            )
            .result
            .is_err()
    );
    fixture
        .request(second, Uuid::new_v4(), Command::TerminalClaim(key))
        .result
        .unwrap();
    fixture
        .request(
            second,
            Uuid::new_v4(),
            Command::TerminalWrite {
                key,
                generation,
                bytes: b"accepted\n".into(),
            },
        )
        .result
        .unwrap();
    assert!(
        fixture
            .request(
                second,
                Uuid::new_v4(),
                Command::TerminalWrite {
                    key,
                    generation: Uuid::new_v4(),
                    bytes: b"stale\n".into()
                }
            )
            .result
            .is_err()
    );
    #[cfg(unix)]
    eventually(|| {
        fixture.snapshot().terminals[0]
            .frame
            .as_ref()
            .is_some_and(|frame| {
                let mut state = forkyard_protocol::terminal::TerminalState::new(30, 100);
                frame.clone().apply(&mut state);
                state.contents().contains("received:accepted")
            })
    });

    // Moving away from a terminal releases this viewer's ownership even on
    // the direct snapshot path, so another viewer can type immediately.
    fixture
        .request(
            second,
            Uuid::new_v4(),
            Command::Watch {
                sessions: vec![],
                terminals: vec![],
                workspace: None,
            },
        )
        .result
        .unwrap();
    fixture
        .request(
            first,
            Uuid::new_v4(),
            Command::TerminalWrite {
                key,
                generation,
                bytes: b"released\n".into(),
            },
        )
        .result
        .unwrap();
}

#[test]
fn backend_shutdown_is_explicit_and_stale_viewers_do_not_restart_it() {
    let mut fixture = Fixture::new();
    let mut viewer = fixture.client();
    viewer.rpc().call::<()>(Command::Shutdown).unwrap();
    fixture.worker.take().unwrap().join().unwrap().unwrap();
    eventually(|| {
        viewer.poll();
        !viewer.connected()
    });
    assert!(!fixture.dir.path().join("backend/endpoint.json").exists());
    assert!(
        viewer
            .rpc()
            .call::<()>(Command::Start(fixture.session))
            .is_err()
    );
}

#[test]
fn session_creation_from_api_uses_backend_and_is_shared() {
    let fixture = Fixture::new();
    let mut a = fixture.client();
    let mut b = fixture.client();
    let project = a.workspace.projects[0].id;
    let id = a
        .create_session(SessionRequest {
            model_options: None,
            project_id: project,
            title: "Terminal".into(),
            prompt: "".into(),
            provider: Provider::Claude,
            kind: SessionKind::Terminal,
            role: SessionRole::Worker,
            isolated: false,
            base_branch: None,
            parent: None,
            todo: None,
        })
        .unwrap();
    eventually(|| {
        b.poll();
        b.workspace.session(id).is_ok()
    });
    a.stop_session(id).unwrap();
}

#[test]
fn a_session_started_for_a_todo_has_the_todo_from_the_start() {
    use forkyard_core::{TodoKind, TodoOwner};
    let fixture = Fixture::new();
    let mut a = fixture.client();
    let mut b = fixture.client();
    let project = a.workspace.projects[0].id;
    let list = TodoOwner::Project(project);
    let todo = a
        .add_todo(list, TodoKind::Todo, "Fix the sidebar", "", vec![])
        .unwrap();
    let note = a
        .add_todo(list, TodoKind::Note, "Uses egui", "", vec![])
        .unwrap();
    let request = |todo| SessionRequest {
        model_options: None,
        project_id: project,
        title: "Sidebar".into(),
        prompt: "Fix the sidebar".into(),
        provider: Provider::Claude,
        kind: SessionKind::Terminal,
        role: SessionRole::Worker,
        isolated: false,
        base_branch: None,
        parent: None,
        todo: Some(todo),
    };

    // A backend that would start the session and leave the todo is not asked to.
    let mut older = fixture.endpoint.clone();
    older
        .capabilities
        .retain(|capability| capability != "todo_new_session_v1");
    let error = connection::exchange(
        &older,
        Uuid::new_v4(),
        Uuid::new_v4(),
        Command::CreateSession(request(todo)),
    )
    .err()
    .unwrap();
    assert!(
        error
            .to_string()
            .contains("Update the Forkyard backend to start a session with a todo")
    );

    // No session is started for what it cannot be given, such as a note.
    let sessions = a.workspace.sessions.len();
    let error = a.create_session(request(note)).unwrap_err();
    assert!(format!("{error:#}").contains("The new session could not be given the todo"));
    assert_eq!(a.workspace.sessions.len(), sessions);
    assert_eq!(a.workspace.todos(list).count(), 2);

    let id = a.create_session(request(todo)).unwrap();
    let mine = TodoOwner::Session(id);
    assert_eq!(
        a.workspace.todos(mine).map(|t| t.id).collect::<Vec<_>>(),
        [todo]
    );
    eventually(|| {
        b.poll();
        b.workspace.session(id).is_ok() && b.workspace.todos(mine).count() == 1
    });
    let persisted = Store::new(fixture.dir.path().join("workspace.json"))
        .load()
        .unwrap();
    assert_eq!(persisted.todos(mine).count(), 1);
    assert_eq!(
        persisted.todos(list).map(|t| t.id).collect::<Vec<_>>(),
        [note]
    );
    a.stop_session(id).unwrap();
}

#[test]
fn chat_replies_reconcile_saved_questions_in_all_viewers_without_stopping_the_agent() {
    use std::io::Write;
    let fixture = Fixture::new();
    let mut a = fixture.client();
    let mut b = fixture.client();
    let before = fixture.snapshot();
    let terminal = &before.terminals[0];
    assert!(terminal.alive);
    let path = fixture
        .dir
        .path()
        .join("sessions")
        .join(fixture.session.to_string())
        .join("events.jsonl");
    let receipt = serde_json::json!({
        "id":"tool-event", "session_id":fixture.session, "raw":null,
        "kind":{"type":"tool_finished", "id":"ask", "success":true, "output":{
            "type":"mcpToolCall", "server":"forkyard", "tool":"ask_user",
            "result":{"content":[{"type":"text", "text":serde_json::json!({
                "question_id":fixture.question, "status":"forwarded"
            }).to_string()}]}
        }}
    });
    let reply = serde_json::json!({
        "id":"user-event", "session_id":fixture.session, "raw":null,
        "kind":{"type":"message", "id":"reply", "role":"user", "text":"yes", "append":false}
    });
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .unwrap();
    file.write_all(format!("{receipt}\n{reply}\n").as_bytes())
        .unwrap();
    eventually(|| {
        a.poll();
        b.poll();
        a.workspace.questions[0].dismissed && b.workspace.questions[0].dismissed
    });
    let saved = Store::new(fixture.dir.path().join("workspace.json"))
        .load()
        .unwrap();
    assert!(!saved.questions[0].is_pending());
    assert!(
        saved.questions[0].answer.is_none(),
        "A chat continuation is not an invented inbox answer"
    );
    assert!(fixture.client().workspace.questions[0].dismissed);
    let after = fixture.snapshot();
    assert!(after.terminals[0].alive);
    assert_eq!(after.terminals[0].generation, terminal.generation);
    assert_eq!(after.terminals[0].process_id, terminal.process_id);
}

#[test]
fn project_activity_is_shared_and_persisted_without_stopping_sessions() {
    let fixture = Fixture::new();
    let mut a = fixture.client();
    let mut b = fixture.client();
    let project = a.workspace.projects[0].id;
    let before = fixture.snapshot();
    let terminal = &before.terminals[0];
    assert!(terminal.alive);
    for active in [false, true] {
        a.set_project_active(project, active).unwrap();
        eventually(|| {
            b.poll();
            b.workspace.projects[0].inactive != active
        });
        let persisted = Store::new(fixture.dir.path().join("workspace.json"))
            .load()
            .unwrap();
        assert_eq!(persisted.projects[0].inactive, !active);
        assert!(!persisted.session(fixture.session).unwrap().is_archived());
        assert!(!persisted.questions[0].dismissed);
        let after = fixture.snapshot();
        assert!(after.terminals[0].alive);
        assert_eq!(after.terminals[0].process_id, terminal.process_id);
        assert_eq!(after.terminals[0].generation, terminal.generation);
    }
    assert!(a.set_project_active(Uuid::new_v4(), false).is_err());

    let mut incompatible = fixture.endpoint.clone();
    incompatible
        .capabilities
        .retain(|capability| capability != "project_activity_v1");
    let error = connection::exchange(
        &incompatible,
        Uuid::new_v4(),
        Uuid::new_v4(),
        Command::ProjectActive {
            project,
            active: false,
        },
    )
    .err()
    .unwrap();
    assert!(error.to_string().contains("Update the Forkyard backend"));
    // Ordinary commands still work, so users can update an older backend.
    assert!(
        connection::exchange(
            &incompatible,
            Uuid::new_v4(),
            Uuid::new_v4(),
            Command::Watch {
                sessions: vec![],
                terminals: vec![],
                workspace: None,
            },
        )
        .unwrap()
        .result
        .is_ok()
    );
}

#[test]
fn a_renamed_project_is_shared_and_persisted_and_its_sessions_go_on() {
    let fixture = Fixture::new();
    let mut a = fixture.client();
    let mut b = fixture.client();
    let project = a.workspace.projects[0].id;
    let folder = a.workspace.projects[0].repository.clone();
    let before = fixture.snapshot();
    let terminal = &before.terminals[0];
    assert!(terminal.alive);

    // A backend from before projects could be renamed is not asked to.
    let mut incompatible = fixture.endpoint.clone();
    incompatible
        .capabilities
        .retain(|capability| capability != "project_rename_v1");
    let error = connection::exchange(
        &incompatible,
        Uuid::new_v4(),
        Uuid::new_v4(),
        Command::RenameProject {
            project,
            name: "Back office".into(),
        },
    )
    .err()
    .unwrap();
    assert!(
        error
            .to_string()
            .contains("Update the Forkyard backend to rename projects")
    );

    a.rename_project(project, " Back office ").unwrap();
    assert_eq!(a.workspace.projects[0].name, "Back office");
    eventually(|| {
        b.poll();
        b.workspace.projects[0].name == "Back office"
    });
    let persisted = Store::new(fixture.dir.path().join("workspace.json"))
        .load()
        .unwrap();
    assert_eq!(persisted.projects[0].name, "Back office");
    assert_eq!(persisted.projects[0].repository, folder);
    assert_eq!(
        persisted.session(fixture.session).unwrap().project_id,
        project
    );
    let after = fixture.snapshot();
    assert!(after.terminals[0].alive);
    assert_eq!(after.terminals[0].process_id, terminal.process_id);
    assert_eq!(after.terminals[0].generation, terminal.generation);

    // A name the backend refuses changes nothing.
    let error = a.rename_project(project, "  ").unwrap_err();
    assert!(format!("{error:#}").contains("Give the project a name"));
    assert_eq!(a.workspace.projects[0].name, "Back office");
    assert!(a.rename_project(Uuid::new_v4(), "Nowhere").is_err());
}

#[test]
fn a_projects_icon_is_shared_and_kept_with_the_workspace() {
    use forkyard_core::ProjectIcon;
    use forkyard_protocol::backend::NewProjectIcon;
    let fixture = Fixture::new();
    let mut a = fixture.client();
    let mut b = fixture.client();
    let project = a.workspace.projects[0].id;
    assert_eq!(a.workspace.projects[0].icon, ProjectIcon::Automatic);

    let mut older = fixture.endpoint.clone();
    older.capabilities.retain(|c| c != "project_icon_v1");
    let command = Command::SetProjectIcon {
        project,
        icon: NewProjectIcon::Hidden,
    };
    let error = connection::exchange(&older, Uuid::new_v4(), Uuid::new_v4(), command)
        .err()
        .unwrap();
    assert!(error.to_string().contains("Update the Forkyard backend"));

    let png = b"\x89PNG\r\n\x1a\nicon".to_vec();
    a.set_project_icon(project, NewProjectIcon::Image(png.clone()))
        .unwrap();
    eventually(|| {
        b.poll();
        matches!(b.workspace.projects[0].icon, ProjectIcon::Image(_))
    });
    let saved = Store::new(fixture.dir.path().join("workspace.json"))
        .load()
        .unwrap();
    let ProjectIcon::Image(id) = saved.projects[0].icon else {
        panic!("The icon was not saved");
    };
    let path = ProjectIcon::image_path(id, fixture.dir.path());
    assert_eq!(std::fs::read(path).unwrap(), png);

    // An icon the backend refuses changes nothing.
    for refused in [
        NewProjectIcon::Image(b"text".to_vec()),
        NewProjectIcon::File("icon.png".into()),
    ] {
        assert!(a.set_project_icon(project, refused).is_err());
    }
    assert_eq!(a.workspace.projects[0].icon, ProjectIcon::Image(id));
}

#[test]
fn todo_images_and_order_are_shared_and_need_a_backend_that_keeps_them() {
    use forkyard_core::{MAX_TODO_IMAGE_BYTES, TodoKind, TodoOwner};
    use forkyard_protocol::backend::NewTodoImage;
    let fixture = Fixture::new();
    let mut a = fixture.client();
    let mut b = fixture.client();
    let list = TodoOwner::Project(a.workspace.projects[0].id);
    // Two of the largest images fit in one command.
    let images = ["a.png", "b.png"].map(|name| {
        let mut data = b"\x89PNG\r\n\x1a\n".to_vec();
        data.resize(MAX_TODO_IMAGE_BYTES, 7);
        NewTodoImage {
            name: name.into(),
            data,
        }
    });
    let first = a
        .add_todo(list, TodoKind::Todo, "First", "", images.to_vec())
        .unwrap();
    let second = a
        .add_todo(list, TodoKind::Todo, "Second", "", vec![])
        .unwrap();
    a.move_todo(second, Some(first)).unwrap();
    eventually(|| {
        b.poll();
        let todos = b.workspace.todos(list).map(|todo| todo.id);
        todos.eq([second, first])
    });
    let saved = &b.workspace.todos[1].images;
    assert_eq!(saved.len(), 2);
    let file = saved[1].path(fixture.dir.path());
    assert!(std::fs::read(file).unwrap() == images[1].data);

    let mut older = fixture.endpoint.clone();
    older
        .capabilities
        .retain(|capability| capability != "todo_images_and_order_v1");
    let send = |command| connection::exchange(&older, Uuid::new_v4(), Uuid::new_v4(), command);
    let edit = |images| Command::EditTodo {
        todo: second,
        title: "Renamed".into(),
        details: String::new(),
        images,
    };
    let remove = forkyard_protocol::backend::TodoImageChanges {
        add: vec![],
        remove: vec![Uuid::new_v4()],
    };
    for refused in [
        edit(remove),
        Command::MoveTodo {
            todo: second,
            before: None,
        },
    ] {
        let error = send(refused).err().unwrap();
        assert!(error.to_string().contains("Update the Forkyard backend"));
    }
    // Text alone can still be edited.
    assert!(send(edit(Default::default())).unwrap().result.is_ok());
}

#[test]
fn todo_sections_are_shared_and_persisted_and_need_a_backend_that_keeps_them() {
    use forkyard_core::{TodoKind, TodoOwner};
    let fixture = Fixture::new();
    let mut a = fixture.client();
    let mut b = fixture.client();
    let list = TodoOwner::Project(a.workspace.projects[0].id);
    let loose = a
        .add_todo(list, TodoKind::Todo, "Loose", "", vec![])
        .unwrap();
    let keys = a
        .add_todo(list, TodoKind::Todo, "Rotate the keys", "", vec![])
        .unwrap();
    let infra = a.add_todo_section(list, "Infrastructure").unwrap();
    let urgent = a.add_todo_section(list, "Urgent").unwrap();
    a.place_todo(keys, Some(infra), None).unwrap();
    let ci = a.add_todo_to_section(list, infra, "Move CI").unwrap();
    a.place_todo(ci, Some(infra), Some(keys)).unwrap();
    a.rename_todo_section(infra, "Infra").unwrap();
    a.move_todo_section(urgent, Some(infra)).unwrap();
    let outline = |workspace: &forkyard_core::Workspace| {
        let sections = workspace
            .todo_sections(list)
            .map(|section| section.name.clone())
            .collect::<Vec<_>>();
        let todos = workspace
            .todos_by_section(list)
            .iter()
            .map(|todo| {
                (
                    todo.id,
                    workspace.todo_section_name(todo).map(str::to_owned),
                )
            })
            .collect::<Vec<_>>();
        (sections, todos)
    };
    let filed = Some("Infra".to_owned());
    let expected = (
        vec!["Urgent".to_owned(), "Infra".to_owned()],
        vec![(loose, None), (ci, filed.clone()), (keys, filed)],
    );
    eventually(|| {
        b.poll();
        outline(&b.workspace) == expected
    });
    let saved = Store::new(fixture.dir.path().join("workspace.json"))
        .load()
        .unwrap();
    assert_eq!(outline(&saved), expected);

    // A name the list has already is refused, and nothing is added.
    let error = b.add_todo_section(list, "urgent").unwrap_err();
    assert!(error.to_string().contains("already has a section"));
    // Deleting a section keeps what was filed under it.
    b.delete_todo_section(infra).unwrap();
    eventually(|| {
        a.poll();
        outline(&a.workspace)
            == (
                vec!["Urgent".to_owned()],
                vec![(loose, None), (ci, None), (keys, None)],
            )
    });

    let mut older = fixture.endpoint.clone();
    older
        .capabilities
        .retain(|capability| capability != "todo_sections_v1");
    let send = |command| connection::exchange(&older, Uuid::new_v4(), Uuid::new_v4(), command);
    let add = |section| Command::AddTodo {
        owner: list,
        kind: TodoKind::Todo,
        title: "Later".into(),
        details: String::new(),
        images: vec![],
        section,
    };
    for refused in [
        add(Some(urgent)),
        Command::PlaceTodo {
            todo: keys,
            section: Some(urgent),
            before: None,
        },
        Command::AddTodoSection {
            owner: list,
            name: "Someday".into(),
        },
        Command::RenameTodoSection {
            section: urgent,
            name: "Now".into(),
        },
        Command::MoveTodoSection {
            section: urgent,
            before: None,
        },
        Command::DeleteTodoSection(urgent),
    ] {
        let error = send(refused).err().unwrap();
        assert!(error.to_string().contains("Update the Forkyard backend"));
    }
    // A todo in no section can still be added.
    assert!(send(add(None)).unwrap().result.is_ok());
}

#[cfg(unix)]
#[test]
fn a_todo_given_to_a_session_moves_to_its_list_and_reaches_its_agent() {
    use forkyard_core::{SessionStatus, TodoKind, TodoOwner};
    // An agent that has stopped, and so takes a message.
    let fixture = Fixture::with_session(|session| session.status = SessionStatus::Idle);
    let mut a = fixture.client();
    let mut b = fixture.client();
    let list = TodoOwner::Project(a.workspace.projects[0].id);
    let todo = a
        .add_todo(list, TodoKind::Todo, "Fix the sidebar", "", vec![])
        .unwrap();
    let assign = || Command::AssignTodo {
        todo,
        session: fixture.session,
        text: "Take a look at this task: Fix the sidebar".into(),
        generation: None,
    };

    // A backend from before todos could be handed over is not asked to.
    let mut older = fixture.endpoint.clone();
    older
        .capabilities
        .retain(|capability| capability != "todo_assignment_v1");
    let error = connection::exchange(&older, Uuid::new_v4(), Uuid::new_v4(), assign())
        .err()
        .unwrap();
    assert!(error.to_string().contains("Update the Forkyard backend"));
    // Nor is an agent that was replaced since the viewer last looked.
    let stale = Command::AssignTodo {
        todo,
        session: fixture.session,
        text: "Stale".into(),
        generation: Some(Uuid::new_v4()),
    };
    let refused = fixture.request(Uuid::new_v4(), Uuid::new_v4(), stale);
    assert!(refused.result.is_err());
    eventually(|| {
        b.poll();
        b.workspace.todos(list).count() == 1
    });

    a.assign_todo(
        todo,
        fixture.session,
        "Take a look at this task: Fix the sidebar",
    )
    .unwrap();
    let own = TodoOwner::Session(fixture.session);
    assert!(a.workspace.todos(own).any(|item| item.id == todo));
    eventually(|| {
        b.poll();
        b.workspace.todos(own).any(|item| item.id == todo) && b.workspace.todos(list).count() == 0
    });
    eventually(|| {
        fixture.snapshot().terminals[0]
            .frame
            .as_ref()
            .is_some_and(|frame| {
                let mut state = forkyard_protocol::terminal::TerminalState::new(30, 100);
                frame.clone().apply(&mut state);
                state
                    .contents()
                    .contains("received:Take a look at this task: Fix the sidebar")
            })
    });
}

#[test]
fn deleting_a_project_is_shared_and_stops_and_forgets_its_sessions() {
    let fixture = Fixture::new();
    let mut a = fixture.client();
    let mut b = fixture.client();
    let project = a.workspace.projects[0].id;
    let history = fixture
        .dir
        .path()
        .join("sessions")
        .join(fixture.session.to_string());
    assert!(fixture.snapshot().terminals[0].alive && history.exists());

    // A backend from before projects could be deleted is asked for neither command.
    let mut incompatible = fixture.endpoint.clone();
    incompatible
        .capabilities
        .retain(|capability| capability != "project_deletion_v1");
    for command in [
        Command::PreviewProjectDeletion(project),
        Command::DeleteProject {
            project,
            worktrees: vec![],
        },
    ] {
        let error = connection::exchange(&incompatible, Uuid::new_v4(), Uuid::new_v4(), command)
            .err()
            .unwrap();
        assert!(error.to_string().contains("Update the Forkyard backend"));
    }

    let preview: Vec<worktrees::DeletionPreview> = a
        .rpc()
        .call(Command::PreviewProjectDeletion(project))
        .unwrap();
    assert!(preview.is_empty());
    assert!(a.delete_project(Uuid::new_v4(), vec![]).is_err());
    assert_eq!(a.workspace.projects.len(), 1);

    a.delete_project(project, vec![]).unwrap();
    assert!(a.workspace.projects.is_empty() && a.workspace.sessions.is_empty());
    eventually(|| {
        b.poll();
        b.workspace.projects.is_empty()
            && b.workspace.sessions.is_empty()
            && b.workspace.questions.is_empty()
    });
    // The running agent stops, so its saved history can be removed too.
    let store = Store::new(fixture.dir.path().join("workspace.json"));
    eventually(|| {
        let saved = store.load().unwrap();
        saved.projects.is_empty() && saved.pending_session_deletions.is_empty()
    });
    assert!(!history.exists());
}

#[test]
fn a_viewer_asks_about_the_worktrees_it_names_and_hears_which_are_being_removed() {
    // The session's repository is not one Git can list, which only a scan of
    // every worktree reports.
    let fixture = Fixture::with_session(|session| {
        session.worktree = Some(forkyard_core::ManagedWorktree {
            path: "/missing/worktree".into(),
            branch: "forkyard/missing".into(),
            base_commit: String::new(),
        });
    });
    let a = fixture.client();
    let named = Command::InspectWorktrees {
        worktrees: vec![worktrees::WorktreeRef {
            repository: fixture.dir.path().join("elsewhere"),
            path: fixture.dir.path().join("worktrees/elsewhere/gone"),
        }],
    };
    let answer: worktrees::Inventory = a.rpc().call(named.clone()).unwrap();
    assert!(answer.entries.is_empty() && answer.errors.is_empty() && !answer.busy);
    assert_eq!(answer.removing, Some(vec![]));
    let listing: worktrees::Inventory = a.rpc().call(Command::ListWorktrees).unwrap();
    assert_eq!(listing.removing, Some(vec![]));
    assert_eq!(listing.errors.len(), 1);

    // A backend from before it could check by name is asked to scan them all.
    let mut older = fixture.endpoint.clone();
    older
        .capabilities
        .retain(|capability| capability != "worktree_inspect_v1");
    let reply = connection::exchange(&older, Uuid::new_v4(), Uuid::new_v4(), named).unwrap();
    let scanned: worktrees::Inventory = serde_json::from_value(reply.result.unwrap()).unwrap();
    assert_eq!(scanned.errors.len(), 1);
}

#[test]
fn watches_resend_the_workspace_only_after_it_changes() {
    let fixture = Fixture::new();
    let watch = |workspace: Option<WorkspaceVersion>| -> Snapshot {
        let reply = fixture.request(
            Uuid::new_v4(),
            Uuid::new_v4(),
            Command::Watch {
                sessions: vec![],
                terminals: vec![],
                workspace,
            },
        );
        serde_json::from_value(reply.result.unwrap()).unwrap()
    };
    let held = |snapshot: &Snapshot| WorkspaceVersion {
        instance: snapshot.instance,
        version: snapshot.workspace_version,
    };
    let first = watch(None);
    assert!(first.workspace.is_some() && first.workspace_version > 0);
    // Starting the agent may still change the workspace; wait until it settles.
    let mut known = held(&first);
    eventually(|| {
        let reply = watch(Some(known));
        known = held(&reply);
        reply.workspace.is_none()
    });
    assert!(watch(Some(known)).workspace.is_none());
    // A version from another backend instance is not this workspace.
    let elsewhere = WorkspaceVersion {
        instance: Uuid::new_v4(),
        ..known
    };
    assert!(watch(Some(elsewhere)).workspace.is_some());

    fixture
        .request(
            Uuid::new_v4(),
            Uuid::new_v4(),
            Command::DismissQuestion {
                session: fixture.session,
                question: fixture.question,
            },
        )
        .result
        .unwrap();
    let changed = watch(Some(known));
    assert!(changed.workspace_version > known.version);
    assert!(changed.workspace.unwrap().questions[0].dismissed);
}

#[test]
fn viewers_can_set_and_clear_the_default_agent_independently_of_worktrees() {
    let fixture = Fixture::new();
    let mut first = fixture.client();
    let mut second = fixture.client();
    assert_eq!(first.default_provider(), None);
    first
        .set_session_defaults(Some(Provider::OpenCode), None, None)
        .unwrap();
    eventually(|| {
        second.poll();
        second.default_provider() == Some(Provider::OpenCode)
    });
    second.set_default_worktree(false).unwrap();
    assert_eq!(second.default_provider(), Some(Provider::OpenCode));
    first.set_session_defaults(None, None, None).unwrap();
    let reopened = fixture.client();
    assert_eq!(reopened.default_provider(), None);
    assert!(!reopened.default_worktree());
    assert_eq!(
        forkyard_backend::settings::Settings::load(fixture.dir.path())
            .unwrap()
            .default_provider,
        None
    );
}

#[test]
fn viewers_share_agent_presets_and_a_default_that_follows_its_preset() {
    use forkyard_core::AgentPreset;
    let preset = |name: &str, provider, model: &str, effort: &str| AgentPreset {
        name: name.into(),
        provider,
        model: model.into(),
        reasoning_effort: effort.into(),
    };
    let fixture = Fixture::new();
    let mut first = fixture.client();
    let mut second = fixture.client();
    assert!(first.agent_presets().is_empty() && first.default_preset().is_none());
    let deep = preset("Deep", Provider::Claude, "opus", "high");
    let quick = preset("Quick", Provider::Pi, "", "");
    first
        .set_agent_presets(vec![deep.clone(), quick.clone()])
        .unwrap();
    assert_eq!(first.agent_presets(), [deep.clone(), quick.clone()]);
    eventually(|| {
        second.poll();
        second.agent_presets() == [deep.clone(), quick.clone()]
    });

    // A preset can be what new sessions start with. Its agent is then the
    // default one. A name that is not saved is refused.
    second
        .set_session_defaults(None, Some("Deep"), None)
        .unwrap();
    assert_eq!(second.default_preset(), Some(&deep));
    assert_eq!(second.default_provider(), Some(Provider::Claude));
    assert!(
        second
            .set_session_defaults(None, Some("Gone"), None)
            .is_err()
    );
    assert_eq!(second.default_preset(), Some(&deep));

    // The default follows its preset to another agent, and is that agent
    // alone once the preset is removed.
    let moved = preset("Deep", Provider::Codex, "", "max");
    second
        .set_agent_presets(vec![quick.clone(), moved.clone()])
        .unwrap();
    assert_eq!(second.agent_presets(), [quick.clone(), moved.clone()]);
    assert_eq!(second.default_preset(), Some(&moved));
    assert_eq!(second.default_provider(), Some(Provider::Codex));
    second.set_agent_presets(vec![quick.clone()]).unwrap();
    assert_eq!(second.default_preset(), None);
    assert_eq!(second.default_provider(), Some(Provider::Codex));

    // A list is kept whole or not at all: no two of a name, no model for an
    // agent that cannot be started with one, nothing a session would refuse.
    for refused in [
        vec![quick.clone(), quick.clone()],
        vec![preset("Model", Provider::Pi, "some-model", "")],
        vec![preset("Effort", Provider::Antigravity, "", "high")],
        vec![preset("", Provider::Codex, "", "")],
        vec![quick.clone(), preset("Flag", Provider::Codex, "--yolo", "")],
    ] {
        assert!(first.set_agent_presets(refused).is_err());
    }
    // Choosing a plain agent again leaves the presets as they are.
    first
        .set_session_defaults(Some(Provider::OpenCode), None, None)
        .unwrap();
    let reopened = fixture.client();
    assert_eq!(reopened.agent_presets(), std::slice::from_ref(&quick));
    assert_eq!(reopened.default_preset(), None);
    assert_eq!(reopened.default_provider(), Some(Provider::OpenCode));
    let saved = forkyard_backend::settings::Settings::load(fixture.dir.path()).unwrap();
    assert_eq!(saved.agent_presets, [quick]);
    assert_eq!(saved.default_preset, None);
}

#[test]
fn viewers_edit_instructions_without_overwriting_each_other() {
    use forkyard_protocol::backend::instructions::Instructions;
    let fixture = Fixture::new();
    let mut first = fixture.client();
    let mut second = fixture.client();
    let load =
        |client: &Client| -> Instructions { client.rpc().call(Command::Instructions).unwrap() };
    let original = load(&first).yours.remove(0);
    assert_eq!(original.id, "worker");
    assert!(!load(&first).forkyard.is_empty());
    assert!(!load(&first).guide.is_empty());

    let saved = first
        .set_instructions("worker", &original.text, "- Keep replies short.")
        .unwrap();
    assert_eq!(load(&second).yours[0], saved);
    let error = second
        .set_instructions("worker", &original.text, "- Something else")
        .unwrap_err();
    assert!(format!("{error:#}").contains("changed somewhere else"));
    assert_eq!(load(&first).yours[0], saved);

    // Other settings survive, and saving them keeps the instructions.
    second.set_default_worktree(false).unwrap();
    assert_eq!(load(&first).yours[0], saved);

    // Forkyard's own text is edited the same way, by its id.
    let delegation = load(&first)
        .forkyard
        .into_iter()
        .find(|text| text.id == "forkyard/delegation")
        .unwrap();
    let edited = first
        .set_instructions(&delegation.id, &delegation.text, "Never delegate.")
        .unwrap();
    assert!(load(&second).forkyard.contains(&edited));
    assert!(first.set_instructions("forkyard/unknown", "", "x").is_err());

    // Guide pages are shared the same way.
    let notes = guide::Content {
        summary: "Before a release.".into(),
        text: "# Release notes".into(),
    };
    let pages = first
        .set_guide_page("release-notes", None, Some(&notes))
        .unwrap();
    assert_eq!(load(&second).guide, pages);
    assert_eq!(pages.last().unwrap().content, notes);
    let error = second
        .set_guide_page("release-notes", None, Some(&notes))
        .unwrap_err();
    assert!(format!("{error:#}").contains("already a guide page"));
    let pages = second
        .set_guide_page("release-notes", Some(&notes), None)
        .unwrap();
    assert!(pages.iter().all(|page| page.name != "release-notes"));

    let mut older = fixture.endpoint.clone();
    older.capabilities.retain(|c| c != INSTRUCTIONS_CAPABILITY);
    let error = connection::exchange(
        &older,
        Uuid::new_v4(),
        Uuid::new_v4(),
        Command::Instructions,
    )
    .err()
    .unwrap();
    assert!(error.to_string().contains("Update the Forkyard backend"));
}

#[test]
fn project_merge_settings_and_question_dismissal_are_shared_between_viewers() {
    let fixture = Fixture::new();
    let mut a = fixture.client();
    let mut b = fixture.client();
    let project = a.workspace.projects[0].id;
    a.set_project_branches(project, " main ", &[" release ".into(), "release".into()])
        .unwrap();
    let settings = forkyard_core::MergeAgentSettings {
        instructions: "Run the release smoke test".into(),
        ..Default::default()
    };
    a.configure_merge_agent(project, settings.clone()).unwrap();
    a.dismiss_question(fixture.session, fixture.question)
        .unwrap();
    eventually(|| {
        b.poll();
        b.workspace.projects[0].merge_agent == settings && b.workspace.questions[0].dismissed
    });
    assert_eq!(b.workspace.projects[0].favorite_base_branches, ["release"]);
    assert!(
        b.answer_question(fixture.question, "Late answer".into())
            .is_err()
    );
    drop(a);
    let persisted = Store::new(fixture.dir.path().join("workspace.json"))
        .load()
        .unwrap();
    assert_eq!(persisted.projects[0].default_base_branch, "main");
    assert!(persisted.questions[0].dismissed);

    let mut incompatible = fixture.endpoint.clone();
    incompatible
        .capabilities
        .retain(|capability| capability != "project_merge_queue_v1");
    let error = connection::exchange(
        &incompatible,
        Uuid::new_v4(),
        Uuid::new_v4(),
        Command::EnqueueMerge(fixture.session),
    );
    assert!(error.err().unwrap().to_string().contains("merge queues"));
}

#[test]
#[cfg(unix)]
fn terminal_input_round_trips_in_order() {
    use forkyard_protocol::terminal::ConsoleView;

    let fixture = Fixture::new();
    let mut viewer = fixture.client();
    eventually(|| {
        viewer.poll();
        viewer.runtime.consoles[&fixture.session]
            .state()
            .lock()
            .unwrap()
            .contents()
            .contains("ready")
    });
    let mut expected = String::new();
    let mut send_times = Vec::new();
    let mut echo_times = Vec::new();
    for byte in b"typing_latency" {
        std::thread::sleep(Duration::from_millis(25));
        let start = Instant::now();
        viewer.runtime.consoles[&fixture.session]
            .write(&[*byte])
            .unwrap();
        send_times.push(start.elapsed().as_micros());
        expected.push(*byte as char);
        let deadline = start + Duration::from_secs(5);
        loop {
            viewer.poll();
            if viewer.runtime.consoles[&fixture.session]
                .state()
                .lock()
                .unwrap()
                .contents()
                .contains(&expected)
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "terminal input was lost or reordered"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        echo_times.push(start.elapsed().as_micros());
    }
    send_times.sort_unstable();
    echo_times.sort_unstable();
    println!(
        "typing median: UI input {} us, visible echo {} us",
        send_times[send_times.len() / 2],
        echo_times[echo_times.len() / 2]
    );
}

#[test]
#[cfg(unix)]
fn idle_visible_terminals_wake_viewers_only_for_new_output() {
    use forkyard_protocol::terminal::ConsoleView;
    use std::sync::atomic::AtomicUsize;

    let fixture = Fixture::new();
    let wakes = Arc::new(AtomicUsize::new(0));
    let counter = wakes.clone();
    let mut viewer = Client::connect(
        fixture.dir.path().into(),
        fixture.endpoint.clone(),
        Arc::new(move || {
            counter.fetch_add(1, Ordering::Relaxed);
        }),
    )
    .unwrap();
    // A visible pane reads its terminal every frame, which keeps it subscribed.
    let mut draw = |viewer: &mut Client| {
        viewer.poll();
        viewer.runtime.consoles[&fixture.session]
            .state()
            .lock()
            .unwrap()
            .contents()
    };
    eventually(|| draw(&mut viewer).contains("ready"));
    let settle = |viewer: &mut Client, draw: &mut dyn FnMut(&mut Client) -> String| {
        for _ in 0..20 {
            draw(viewer);
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    settle(&mut viewer, &mut draw);

    let before = wakes.load(Ordering::Relaxed);
    settle(&mut viewer, &mut draw);
    let idle = wakes.load(Ordering::Relaxed) - before;
    assert!(
        idle <= 2,
        "an idle visible terminal woke its viewer {idle} times in one second"
    );

    // Input from another viewer, so only this viewer's Watch replies can wake it.
    let writer = Uuid::new_v4();
    let key = TerminalKey {
        session: fixture.session,
        shell: false,
    };
    let generation = viewer.runtime.consoles[&fixture.session].generation;
    fixture
        .request(writer, Uuid::new_v4(), Command::TerminalClaim(key))
        .result
        .unwrap();
    settle(&mut viewer, &mut draw);
    let before = wakes.load(Ordering::Relaxed);
    fixture
        .request(
            writer,
            Uuid::new_v4(),
            Command::TerminalWrite {
                key,
                generation,
                bytes: b"hello\n".into(),
            },
        )
        .result
        .unwrap();
    eventually(|| wakes.load(Ordering::Relaxed) > before);
    eventually(|| draw(&mut viewer).contains("received:hello"));
}

#[test]
fn terminal_tabs_survive_viewer_reconnect_and_close_independently_of_the_agent() {
    let fixture = Fixture::new();
    let mut viewer = fixture.client();
    let count = viewer.workspace.sessions.len();
    let first = viewer.new_terminal(fixture.session).unwrap();
    let second = viewer.new_terminal(fixture.session).unwrap();
    let first_pid = viewer.runtime.shells[&first].process_id;
    let second_pid = viewer.runtime.shells[&second].process_id;
    let agent_pid = viewer.runtime.consoles[&fixture.session].process_id;
    drop(viewer);
    let mut viewer = fixture.client();
    assert_eq!(viewer.workspace.sessions.len(), count);
    assert_eq!(viewer.runtime.shells[&first].process_id, first_pid);
    assert_eq!(viewer.runtime.shells[&second].process_id, second_pid);
    assert_eq!(
        viewer.workspace.session_terminals(fixture.session).count(),
        2
    );
    viewer.close_terminal(fixture.session, first).unwrap();
    eventually(|| {
        viewer.poll();
        !viewer
            .runtime
            .shells
            .get(&first)
            .is_some_and(|s| s.is_alive())
    });
    assert!(viewer.runtime.shells[&second].is_alive());
    assert!(viewer.runtime.consoles[&fixture.session].is_alive());
    assert_eq!(
        viewer.runtime.consoles[&fixture.session].process_id,
        agent_pid
    );
    assert_eq!(
        viewer.workspace.session_terminals(fixture.session).count(),
        1
    );
    viewer.close_terminal(fixture.session, second).unwrap();
}

#[test]
fn screenshot_requests_are_relayed_to_viewers_until_one_completes() {
    let fixture = Fixture::new();
    assert!(
        fixture
            .endpoint
            .capabilities
            .iter()
            .any(|c| c == SCREENSHOT_CAPABILITY)
    );
    assert!(
        fixture
            .endpoint
            .capabilities
            .iter()
            .any(|c| c == SCREENSHOT_INPUT_CAPABILITY)
    );
    let call = |command: Command| {
        fixture
            .request(Uuid::new_v4(), Uuid::new_v4(), command)
            .result
    };
    assert!(
        call(Command::RequestScreenshot {
            path: "relative.png".into(),
            view: None,
            input: vec![],
        })
        .is_err()
    );
    let path = fixture.dir.path().join("shot.png");
    let input = vec![ScreenshotInput {
        action: PointerAction::RightClick,
        x: 40.0,
        y: 220.5,
    }];
    let id: Uuid = serde_json::from_value(
        call(Command::RequestScreenshot {
            path: path.clone(),
            view: Some("merge-queue:Test".into()),
            input: input.clone(),
        })
        .unwrap(),
    )
    .unwrap();
    let status = |id| -> ScreenshotState {
        serde_json::from_value(call(Command::ScreenshotStatus(id)).unwrap()).unwrap()
    };
    assert!(!status(id).done);
    assert_eq!(
        fixture.snapshot().screenshots,
        vec![ScreenshotRequest {
            id,
            path,
            view: Some("merge-queue:Test".into()),
            input,
        }]
    );
    call(Command::CompleteScreenshot {
        id,
        error: Some("no frame".into()),
    })
    .unwrap();
    // A second viewer's late answer does not overwrite the first.
    call(Command::CompleteScreenshot { id, error: None }).unwrap();
    let state = status(id);
    assert!(state.done);
    assert_eq!(state.error.as_deref(), Some("no frame"));
    assert!(fixture.snapshot().screenshots.is_empty());
    assert!(call(Command::ScreenshotStatus(Uuid::new_v4())).is_err());
}
