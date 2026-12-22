#![cfg(windows)]
use forkyard_agents::shell_plan;
use forkyard_session_host::PtyConsole;
use std::{
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

#[test]
fn conpty_accepts_input_resizes_and_stops_powershell() {
    let directory = tempfile::tempdir().unwrap();
    let mut plan = shell_plan(directory.path());
    plan.args = vec!["-NoLogo".into(), "-NoProfile".into(), "-Command".into(),
        "[Console]::WriteLine('pty-ready'); $answer = [Console]::ReadLine(); [Console]::WriteLine(('reply:' + $answer)); Start-Sleep -Seconds 60".into()];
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
    console.resize(36, 110).unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    while !console
        .state
        .lock()
        .unwrap()
        .contents()
        .contains("pty-ready")
    {
        assert!(Instant::now() < deadline, "PowerShell startup timed out");
        std::thread::sleep(Duration::from_millis(20));
    }
    console.write(b"hello\r").unwrap();
    while !console
        .state
        .lock()
        .unwrap()
        .contents()
        .contains("reply:hello")
    {
        assert!(
            Instant::now() < deadline,
            "ConPTY input did not reach PowerShell"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    console.stop().unwrap();
    receiver.recv_timeout(Duration::from_secs(10)).unwrap();
    assert!(!console.is_alive());
}
