use super::*;
use forkyard_protocol::wire::{read_frame, write_frame};
use serde_json::json;
use std::net::TcpListener;

fn client(listener: &TcpListener) -> Client {
    Client {
        endpoint: Endpoint {
            protocol: VERSION,
            instance: Uuid::new_v4(),
            address: listener.local_addr().unwrap(),
            token: "test".into(),
            pid: std::process::id(),
            helper: Default::default(),
            control: String::new(),
        },
        backend: Uuid::new_v4(),
    }
}

#[test]
fn slow_tool_poll_does_not_block_the_controller_or_duplicate_claims() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut control = Control::new(client(&listener));
    let (started, entered) = mpsc::channel();
    let (release, gate) = mpsc::channel();
    let (replied, response) = mpsc::channel();
    let actor = Uuid::new_v4();
    let tool_id = Uuid::new_v4();
    let worker = std::thread::spawn(move || {
        let mut polls = 0;
        // One held query, its next poll, and the eventual tool reply.
        for _ in 0..3 {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let request: Request = read_frame(&mut stream).unwrap();
            match request.command {
                Command::Tools => {
                    polls += 1;
                    let calls = if polls == 1 {
                        started.send(()).unwrap();
                        gate.recv_timeout(Duration::from_secs(5)).unwrap();
                        vec![Tool {
                            id: tool_id,
                            actor,
                            name: "test_tool".into(),
                            arguments: json!({"value": 7}),
                            remaining_ms: 5000,
                        }]
                    } else {
                        vec![]
                    };
                    write_frame(&mut stream, &Ok::<_, String>(calls)).unwrap();
                }
                Command::ToolReply(id, result) => {
                    assert_eq!(id, tool_id);
                    assert_eq!(result, Ok(json!("done")));
                    write_frame(&mut stream, &Ok::<_, String>(())).unwrap();
                    replied.send(()).unwrap();
                }
                _ => panic!("unexpected host request"),
            }
        }
        assert_eq!(polls, 2);
    });
    assert!(control.drain().unwrap().is_empty());
    entered.recv_timeout(Duration::from_secs(2)).unwrap();
    let claimed = Instant::now();
    for _ in 0..32 {
        assert!(control.drain().unwrap().is_empty());
    }
    assert!(claimed.elapsed() < Duration::from_millis(250));
    std::thread::sleep(Duration::from_millis(100));
    release.send(()).unwrap();
    let calls = loop {
        let calls = control.drain().unwrap();
        if !calls.is_empty() {
            break calls;
        }
        assert!(claimed.elapsed() < Duration::from_secs(3));
        std::thread::sleep(Duration::from_millis(1));
    };
    assert_eq!(calls.len(), 1);
    let call = calls.into_iter().next().unwrap();
    assert_eq!(call.actor, actor);
    assert_eq!(call.tool, "test_tool");
    assert_eq!(call.arguments, json!({"value": 7}));
    assert!(call.deadline <= claimed + Duration::from_secs(5));
    call.reply.send(Ok(json!("done"))).unwrap();
    response.recv_timeout(Duration::from_secs(3)).unwrap();
    worker.join().unwrap();
}

#[test]
fn tool_results_from_a_replaced_attachment_are_discarded() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let host = client(&listener);
    let backend = host.backend;
    let worker = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let request: Request = read_frame(&mut stream).unwrap();
        assert_eq!(request.backend, backend);
        assert!(matches!(request.command, Command::Tools));
        write_frame(&mut stream, &Ok::<_, String>(Vec::<Tool>::new())).unwrap();
    });
    let mut control = Control::new(host);
    let (result, pending) = mpsc::channel();
    let (reply, old_reply) = mpsc::channel();
    result
        .send(Ok(vec![ControlCall {
            deadline: Instant::now() + Duration::from_secs(5),
            actor: Uuid::new_v4(),
            tool: "stale_tool".into(),
            arguments: Value::Null,
            reply,
        }]))
        .unwrap();
    control.pending_tools = Some((Uuid::new_v4(), pending));
    assert!(control.drain().unwrap().is_empty());
    assert!(matches!(
        old_reply.try_recv(),
        Err(mpsc::TryRecvError::Disconnected)
    ));
    worker.join().unwrap();
}
