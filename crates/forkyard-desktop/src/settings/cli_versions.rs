//! On-demand CLI inventory. Never run provider commands on the UI thread.
use std::{
    io::{Read, Seek},
    process::{Command, Stdio},
    sync::mpsc,
    time::{Duration, Instant},
};

use forkyard_core::Provider;

pub struct CliVersion {
    pub provider: Provider,
    pub version: Option<Result<String, String>>,
}

impl CliVersion {
    pub fn update_command(&self) -> &'static str {
        forkyard_agents::adapter(self.provider).update_command()
    }
}

pub struct CliVersions {
    pub rows: Vec<CliVersion>,
    receiver: mpsc::Receiver<(Provider, Result<String, String>)>,
}

impl CliVersions {
    pub fn new() -> Self {
        let (sender, receiver) = mpsc::channel();
        let rows = forkyard_agents::adapters()
            .iter()
            .map(|adapter| {
                let provider = adapter.provider();
                let sender = sender.clone();
                std::thread::spawn(move || {
                    // Use the same executable resolution and Windows wrapper
                    // handling as actual sessions, but never start an agent.
                    let mut plan =
                        forkyard_agents::terminal_plan(provider, &std::env::temp_dir(), "");
                    plan.args = vec!["--version".into()];
                    let result = plan
                        .command()
                        .map_err(|_| "Could not prepare version check".to_owned())
                        .and_then(|mut command| read_version(&mut command, Duration::from_secs(3)));
                    let _ = sender.send((provider, result));
                });
                CliVersion {
                    provider,
                    version: None,
                }
            })
            .collect();
        Self { rows, receiver }
    }

    /// Returns whether checks are still pending.
    pub fn poll(&mut self) -> bool {
        for (provider, version) in self.receiver.try_iter() {
            if let Some(row) = self.rows.iter_mut().find(|row| row.provider == provider) {
                row.version = Some(version);
            }
        }
        self.rows.iter().any(|row| row.version.is_none())
    }
}

fn read_version(command: &mut Command, timeout: Duration) -> Result<String, String> {
    // A file avoids pipe deadlocks and inherited pipe handles. Read only a
    // bounded amount, even if an unexpected executable emits excessive output.
    let mut output = tempfile::tempfile().map_err(|_| "Could not capture version".to_owned())?;
    let stdout = output
        .try_clone()
        .map_err(|_| "Could not capture version".to_owned())?;
    let mut child = command
        .stdin(Stdio::null())
        .stdout(stdout)
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => "Not installed".to_owned(),
            _ => "Could not start version check".to_owned(),
        })?;
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break,
            Ok(Some(_)) => return Err("Version check failed".into()),
            Ok(None) if started.elapsed() < timeout => {
                std::thread::sleep(Duration::from_millis(25));
            }
            result => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(if result.is_err() {
                    "Version check failed"
                } else {
                    "Version check timed out"
                }
                .into());
            }
        }
    }
    output
        .rewind()
        .map_err(|_| "Could not read version".to_owned())?;
    let mut bytes = vec![];
    output
        .take(4096)
        .read_to_end(&mut bytes)
        .map_err(|_| "Could not read version".to_owned())?;
    String::from_utf8_lossy(&bytes)
        .lines()
        .map(str::trim)
        .find(|line| line.chars().any(|c| c.is_ascii_digit()))
        .map(|line| line.chars().filter(|c| !c.is_control()).take(120).collect())
        .ok_or_else(|| "Version unavailable".into())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn version_probe_handles_success_missing_failure_and_timeout() {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "printf 'codex-cli 0.163.0\\n'"]);
        assert_eq!(
            read_version(&mut command, Duration::from_secs(1)).unwrap(),
            "codex-cli 0.163.0"
        );
        let directory = tempfile::tempdir().unwrap();
        assert_eq!(
            read_version(
                &mut Command::new(directory.path().join("missing")),
                Duration::from_secs(1)
            )
            .unwrap_err(),
            "Not installed"
        );
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "exit 1"]);
        assert_eq!(
            read_version(&mut command, Duration::from_secs(1)).unwrap_err(),
            "Version check failed"
        );
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "exec sleep 10"]);
        let started = Instant::now();
        assert_eq!(
            read_version(&mut command, Duration::from_millis(50)).unwrap_err(),
            "Version check timed out"
        );
        assert!(started.elapsed() < Duration::from_secs(2));
    }
}
