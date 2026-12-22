//! Restarting the persistent session host from Settings.
//!
//! The session host owns agent processes and terminals so the window and the
//! backend can restart without stopping them. Deploys therefore leave a running
//! host alone, and changes to it apply only once it restarts. Agents cannot do
//! that from inside Forkyard, because their shell belongs to the host being
//! stopped. The window runs outside it, so it stops both services and starts
//! them again from the installed app.

use crate::shared::controller::Controller;
use anyhow::{Context, Result, ensure};
use forkyard_core::{CompanionMessageStatus, SessionStatus, Workspace};
use forkyard_protocol::{
    backend::{Command, connection},
    host, launch,
};
use std::{
    path::{Path, PathBuf},
    sync::mpsc::{self, TryRecvError},
    time::{Duration, Instant, SystemTime},
};

/// How long everything must stay idle before a deferred restart begins.
const QUIET: Duration = Duration::from_secs(5);
/// How long the old services may take to exit.
const STOP_TIMEOUT: Duration = Duration::from_secs(60);

pub struct HostInfo {
    pub pid: u32,
    pub started: Option<SystemTime>,
    /// None until checked in the background.
    pub responding: Option<bool>,
    /// Whether the host runs the installed build, when that can be told.
    pub current: Option<bool>,
    build: Option<String>,
}

/// The slow part of reading a host's state: asking it, and hashing the
/// installed build, which reads tens of megabytes.
struct Check {
    responding: bool,
    installed: Option<String>,
}

pub enum Restart {
    /// Starts once nothing has been busy for [`QUIET`].
    WhenIdle {
        idle_since: Option<Instant>,
    },
    Running(mpsc::Receiver<Result<u32, String>>),
}

pub struct SessionHost {
    root: PathBuf,
    pub info: Option<Result<HostInfo, String>>,
    checking: Option<mpsc::Receiver<Check>>,
    pub restart: Option<Restart>,
    /// Work a restart would interrupt now.
    pub blockers: Vec<String>,
}

impl SessionHost {
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            info: None,
            checking: None,
            restart: None,
            blockers: vec![],
        }
    }

    /// Reads which host is running now, and checks it in the background.
    pub fn refresh(&mut self) {
        if matches!(self.restart, Some(Restart::Running(_))) {
            return;
        }
        let host = match host::Client::read(&self.root) {
            Ok(host) => host,
            Err(error) => {
                self.info = Some(Err(format!("No session host is running: {error:#}")));
                return;
            }
        };
        self.info = Some(Ok(HostInfo {
            pid: host.pid(),
            // The host records its endpoint once, when it starts.
            started: std::fs::metadata(self.root.join("session-host/endpoint.json"))
                .and_then(|metadata| metadata.modified())
                .ok(),
            responding: None,
            current: None,
            build: host.build(),
        }));
        let (sender, receiver) = mpsc::channel();
        let root = self.root.clone();
        std::thread::spawn(move || {
            let installed = std::env::current_exe()
                .ok()
                .and_then(|executable| launch::session_host_build(&root, &executable).ok())
                .flatten();
            let _ = sender.send(Check {
                responding: host.probe().is_ok(),
                installed,
            });
        });
        // A check still running for an earlier refresh is dropped with its receiver.
        self.checking = Some(receiver);
    }

    pub fn request(&mut self, when_idle: bool) {
        if matches!(self.restart, Some(Restart::Running(_))) {
            return;
        }
        if when_idle {
            self.restart = Some(Restart::WhenIdle { idle_since: None });
        } else {
            self.start();
        }
    }

    pub fn cancel(&mut self) {
        if matches!(self.restart, Some(Restart::WhenIdle { .. })) {
            self.restart = None;
        }
    }

    pub fn waiting(&self) -> bool {
        matches!(self.restart, Some(Restart::WhenIdle { .. }))
    }

    pub fn running(&self) -> bool {
        matches!(self.restart, Some(Restart::Running(_)))
    }

    /// Advances inspection and any requested restart. Returns the outcome
    /// once a restart finishes.
    pub fn poll(&mut self, controller: &Controller) -> Option<Result<String, String>> {
        if let Some(receiver) = &self.checking
            && let Ok(check) = receiver.try_recv()
        {
            if let Some(Ok(info)) = &mut self.info {
                info.responding = Some(check.responding);
                info.current = info
                    .build
                    .clone()
                    .zip(check.installed)
                    .map(|(running, installed)| running == installed);
            }
            self.checking = None;
        }
        self.blockers = blockers(&controller.workspace);
        let mut begin = false;
        let mut finished = None;
        match &mut self.restart {
            None => {}
            Some(Restart::WhenIdle { idle_since }) => {
                if !self.blockers.is_empty() {
                    *idle_since = None;
                } else if let Some(since) = idle_since {
                    begin = since.elapsed() >= QUIET;
                } else {
                    *idle_since = Some(Instant::now());
                }
            }
            Some(Restart::Running(receiver)) => match receiver.try_recv() {
                Ok(result) => {
                    finished = Some(result.map(|pid| {
                        format!(
                            "Session host restarted (PID {pid}). Agents resume their conversations as they reconnect."
                        )
                    }));
                }
                Err(TryRecvError::Disconnected) => {
                    finished = Some(Err("The session host restart stopped unexpectedly".into()));
                }
                Err(TryRecvError::Empty) => {}
            },
        }
        if begin {
            self.start();
        }
        if finished.is_some() {
            self.restart = None;
            self.info = None;
            self.refresh();
        }
        finished
    }

    fn start(&mut self) {
        let (sender, receiver) = mpsc::channel();
        let root = self.root.clone();
        std::thread::spawn(move || {
            let _ = sender.send(restart_now(&root).map_err(|e| format!("{e:#}")));
        });
        self.restart = Some(Restart::Running(receiver));
    }
}

/// What a restart would interrupt. Agents that are idle lose only their
/// process: their conversations resume when the new host starts.
pub fn blockers(workspace: &Workspace) -> Vec<String> {
    let mut blockers = vec![];
    for session in &workspace.sessions {
        if session.is_archived() {
            continue;
        }
        let state = match session.status {
            SessionStatus::Queued => "queued",
            SessionStatus::Provisioning => "setting up",
            SessionStatus::Running => "working",
            SessionStatus::NeedsInput => "waiting for you",
            SessionStatus::Integrating => "merging",
            _ => continue,
        };
        blockers.push(format!("{}: {state}", session.title));
    }
    let merging = workspace
        .integrations
        .iter()
        .filter(|job| job.status.is_active())
        .count();
    if merging > 0 {
        blockers.push(format!("Merge queue: {merging} in progress"));
    }
    if workspace
        .companion_messages
        .iter()
        .any(|message| message.status == CompanionMessageStatus::Queued)
    {
        blockers.push("iPhone messages are waiting for delivery".into());
    }
    if !workspace.manager_notifications.is_empty() {
        blockers.push("Manager follow-ups are queued".into());
    }
    if workspace
        .questions
        .iter()
        .any(|question| question.answer.is_some() && !question.delivered)
    {
        blockers.push("Answers are waiting for delivery".into());
    }
    blockers
}

/// Stops the backend with its host, as `forkyard backend stop-all` does, then
/// starts both from the installed app, as opening Forkyard does. Returns the new
/// host's PID. Never run this from a shell the host owns: it would stop too.
pub fn restart_now(root: &Path) -> Result<u32> {
    let backend = connection::read_endpoint(root).context("The backend is not running")?;
    let previous = host::Client::read(root).ok().map(|host| host.instance());
    connection::exchange(
        &backend,
        uuid::Uuid::new_v4(),
        uuid::Uuid::new_v4(),
        Command::Shutdown,
    )?
    .result
    .map_err(anyhow::Error::msg)
    .context("Stop the backend and session host")?;
    // Each service releases its lock as it exits. Starting while either is
    // still held would reattach to the old host or fail to own the workspace.
    let locks = [
        root.join("workspace.json"),
        root.join("session-host/owner.json"),
    ];
    let deadline = Instant::now() + STOP_TIMEOUT;
    while !locks.iter().all(|path| {
        forkyard_core::Store::new(path.clone())
            .acquire_lock()
            .is_ok()
    }) {
        ensure!(
            Instant::now() < deadline,
            "The backend or session host is still stopping. Reopen Forkyard once it has exited."
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    let name = if crate::preview::preview_profile()?.is_some() {
        "Forkyard Preview"
    } else {
        "Forkyard"
    };
    connection::ensure_running(root, &std::env::current_exe()?, name)?;
    let replaced = host::Client::read(root)?;
    ensure!(
        previous != Some(replaced.instance()),
        "The session host was not replaced"
    );
    Ok(replaced.pid())
}

#[cfg(test)]
mod tests {
    use super::*;
    use forkyard_core::{Provider, SessionRole};

    #[test]
    fn idle_work_does_not_block_a_restart_but_active_work_does() {
        let mut workspace = Workspace::default();
        let project = workspace
            .add_project("Project", std::env::temp_dir(), "main")
            .unwrap();
        let session = workspace
            .create_session(
                project,
                "Builder",
                "",
                Provider::Claude,
                SessionRole::Worker,
            )
            .unwrap();
        workspace.session_mut(session).unwrap().status = SessionStatus::Idle;
        assert!(blockers(&workspace).is_empty());

        workspace.session_mut(session).unwrap().status = SessionStatus::Running;
        assert_eq!(blockers(&workspace), ["Builder: working"]);

        let question = workspace.ask_user(session, "Ship it?".into()).unwrap();
        workspace
            .questions
            .iter_mut()
            .find(|q| q.id == question)
            .unwrap()
            .answer = Some("Yes".into());
        // Archived sessions are never busy, but an undelivered answer still is.
        workspace.session_mut(session).unwrap().status = SessionStatus::Archived;
        assert_eq!(blockers(&workspace), ["Answers are waiting for delivery"]);
    }
}
