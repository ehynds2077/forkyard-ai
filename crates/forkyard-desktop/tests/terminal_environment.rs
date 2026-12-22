#![cfg(unix)]

use anyhow::{Result, ensure};
use forkyard_core::{Provider, SessionKind, SessionRole, SessionStatus, Store, Workspace};
use forkyard_protocol::backend::{Command, connection};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::Command as Process,
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

const FORKYARD: &str = env!("CARGO_BIN_EXE_forkyard");

#[test]
fn merge_queue_lands_checks_and_deploys_without_an_agent() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let root = directory.path().canonicalize()?;
    std::os::unix::fs::symlink(FORKYARD, root.join("forkyard"))?;
    let provider = root.join("codex");
    fs::write(&provider, include_str!("fixtures/merge_provider.py"))?;
    fs::set_permissions(&provider, fs::Permissions::from_mode(0o700))?;
    ensure!(
        Process::new(&provider).arg("setup").status()?.success(),
        "Prepare fixture repo"
    );
    let store = Store::new(root.join("workspace.json"));
    let mut workspace = Workspace::default();
    let project = workspace.add_project("Queue", root.join("repo"), "main")?;
    let deployment = root.join("deployment");
    workspace
        .projects
        .iter_mut()
        .find(|p| p.id == project)
        .unwrap()
        .merge_agent = forkyard_core::MergeAgentSettings {
        check_command: "git rev-parse --verify HEAD".into(),
        deployment: forkyard_core::DeploymentMode::Command,
        deploy_command: format!(
            "printf %s \"$FORKYARD_DEPLOY_COMMIT\" > '{}'",
            deployment.display()
        ),
        verify_command: format!("test -s '{}'", deployment.display()),
        ..Default::default()
    };
    let source =
        workspace.create_session(project, "Feature", "", Provider::Codex, SessionRole::Worker)?;
    let session = workspace.session_mut(source)?;
    session.working_directory = Some(root.join("topic"));
    session.status = SessionStatus::Idle;
    store.save(&workspace)?;

    let _services = TestServices(&root);
    let mut paths = vec![root.clone()];
    paths.extend(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    ));
    let start = Process::new(FORKYARD)
        .args(["backend", "start", "--data-dir"])
        .arg(&root)
        .env("PATH", std::env::join_paths(paths)?)
        .output()?;
    ensure!(
        start.status.success(),
        "{}",
        String::from_utf8_lossy(&start.stderr)
    );
    connection::exchange(
        &connection::read_endpoint(&root)?,
        Uuid::new_v4(),
        Uuid::new_v4(),
        Command::EnqueueMerge(source),
    )?
    .result
    .map_err(anyhow::Error::msg)?;

    let deadline = Instant::now() + Duration::from_secs(25);
    loop {
        if let Ok(error) = fs::read_to_string(root.join("fixture-error")) {
            anyhow::bail!("{error}");
        }
        let snapshot = store.load()?;
        let job = &snapshot.integrations[0];
        ensure!(
            job.status != forkyard_core::IntegrationStatus::Blocked,
            "{:?}",
            job.last_error
        );
        ensure!(
            !snapshot
                .sessions
                .iter()
                .any(|s| s.role == SessionRole::Integrator),
            "A clean merge must not start a repair agent"
        );
        if job.status == forkyard_core::IntegrationStatus::Landed {
            assert_eq!(
                fs::read_to_string(root.join("deployment"))?,
                job.source_commit
            );
            assert!(!snapshot.session(source)?.is_archived());
            assert!(root.join("topic/.git").exists());
            break;
        }
        ensure!(
            Instant::now() < deadline,
            "Queue did not settle: {:?}",
            job.status
        );
        thread::sleep(Duration::from_millis(30));
    }
    Ok(())
}

struct TestServices<'a>(&'a Path);

impl Drop for TestServices<'_> {
    fn drop(&mut self) {
        let result = Process::new(FORKYARD)
            .args(["backend", "stop-all", "--data-dir"])
            .arg(self.0)
            .output();
        if !result.is_ok_and(|out| out.status.success())
            && let Ok(host) = forkyard_protocol::host::Client::read(self.0)
        {
            let _ = host.shutdown();
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline
            && (self.0.join("backend/endpoint.json").exists()
                || self.0.join("session-host/endpoint.json").exists())
        {
            thread::sleep(Duration::from_millis(20));
        }
    }
}

#[test]
fn automation_no_color_does_not_reach_hosted_terminal() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let root = directory.path();
    let mut workspace = Workspace::default();
    let project = workspace.add_project("Color test", root.to_owned(), "")?;
    let id = workspace.create_session(
        project,
        "Terminal",
        "",
        Provider::Codex,
        SessionRole::Worker,
    )?;
    let session = workspace.session_mut(id)?;
    session.kind = SessionKind::Terminal;
    session.status = SessionStatus::Idle;
    Store::new(root.join("workspace.json")).save(&workspace)?;

    // Read the variable in the PTY child, independently of login-shell startup files.
    let shell = root.join("probe-shell");
    fs::write(
        &shell,
        r#"#!/bin/sh
test -t 0 && test -t 1 || exit 1
printf 'NO_COLOR=%s\n' "${NO_COLOR+present}" > result.tmp && mv result.tmp result
"#,
    )?;
    fs::set_permissions(&shell, fs::Permissions::from_mode(0o700))?;
    let _services = TestServices(root);
    let start = Process::new(FORKYARD)
        .args(["backend", "start", "--data-dir"])
        .arg(root)
        .env("NO_COLOR", "1")
        .env("FORKYARD_SHELL", &shell)
        .output()?;
    ensure!(
        start.status.success(),
        "{}",
        String::from_utf8_lossy(&start.stderr)
    );

    connection::exchange(
        &connection::read_endpoint(root)?,
        Uuid::new_v4(),
        Uuid::new_v4(),
        Command::Start(id),
    )?
    .result
    .map_err(anyhow::Error::msg)?;
    let deadline = Instant::now() + Duration::from_secs(10);
    while !root.join("result").exists() {
        ensure!(
            Instant::now() < deadline,
            "Hosted terminal did not report its environment"
        );
        thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(fs::read_to_string(root.join("result"))?, "NO_COLOR=\n");
    Ok(())
}
