//! Notices when a newer Forkyard build has been installed over the running app.
//!
//! Deploys replace the app on disk and restart the backend, but the open window
//! keeps running the code it started with. Rather than quitting the window under
//! the user, the app offers a restart when its executable has been replaced by a
//! different build.

#[cfg(target_os = "macos")]
mod macos;
pub(crate) mod release;

use anyhow::{Context, Result, ensure};
use forkyard_protocol::{backend::connection, host};
use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc,
    time::{Duration, Instant, SystemTime},
};

const CHECK_EVERY: Duration = Duration::from_secs(15);

/// The installed build differs from the running one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Installed {
    pub commit: String,
    /// Identifies the exact source a build came from, including uncommitted edits.
    pub source_id: String,
}

impl Installed {
    /// Whether this is a different build from the running app.
    fn differs_from_running(&self) -> bool {
        if self.source_id.is_empty() {
            self.commit != env!("FORKYARD_BUILD_COMMIT")
        } else {
            self.source_id != env!("FORKYARD_BUILD_SOURCE_ID")
        }
    }

    pub fn short(&self) -> &str {
        &self.commit[..self.commit.len().min(7)]
    }
}

pub struct AppUpdate {
    pub releases: release::Releases,
    updates: mpsc::Receiver<Installed>,
    pub available: Option<Installed>,
    dismissed: Option<Installed>,
}

impl AppUpdate {
    pub fn watch(root: &Path, primary: bool) -> Self {
        let (tx, updates) = mpsc::sync_channel(1);
        if let Ok(executable) = std::env::current_exe() {
            std::thread::spawn(move || {
                let mut last = fingerprint(&executable);
                loop {
                    std::thread::sleep(CHECK_EVERY);
                    let now = fingerprint(&executable);
                    if now.is_none() || now == last {
                        // Missing mid-install, or unchanged.
                        continue;
                    }
                    last = now;
                    if let Ok(installed) = installed_build(&executable)
                        && tx.send(installed).is_err()
                    {
                        return;
                    }
                }
            });
        }
        Self {
            releases: release::Releases::new(root, primary),
            updates,
            available: None,
            dismissed: None,
        }
    }

    pub fn poll(&mut self) {
        while let Ok(installed) = self.updates.try_recv() {
            self.available = installed.differs_from_running().then_some(installed);
        }
    }

    /// The banner to show, unless this build was dismissed with "Later".
    pub fn pending(&self) -> Option<&Installed> {
        self.available
            .as_ref()
            .filter(|available| self.dismissed.as_ref() != Some(*available))
    }

    pub fn dismiss(&mut self) {
        self.dismissed = self.available.clone();
    }
}

/// Identifies the file at `path`; changes when the app is reinstalled.
fn fingerprint(path: &Path) -> Option<(SystemTime, u64, u64)> {
    let metadata = std::fs::metadata(path).ok()?;
    #[cfg(unix)]
    let inode = std::os::unix::fs::MetadataExt::ino(&metadata);
    #[cfg(not(unix))]
    let inode = 0;
    Some((metadata.modified().ok()?, metadata.len(), inode))
}

fn installed_build(executable: &Path) -> Result<Installed> {
    let mut child = Command::new(executable)
        .arg("--build-info")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let deadline = Instant::now() + Duration::from_secs(10);
    while child.try_wait()?.is_none() {
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            anyhow::bail!("The installed app did not report its build");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let output = child.wait_with_output()?;
    parse_build_info(&output.stdout)
}

fn parse_build_info(stdout: &[u8]) -> Result<Installed> {
    let info: serde_json::Value = serde_json::from_slice(stdout)?;
    let commit = info["commit"]
        .as_str()
        .filter(|c| !c.is_empty())
        .context("Build info has no commit")?;
    Ok(Installed {
        commit: commit.into(),
        source_id: info["source_id"].as_str().unwrap_or_default().into(),
    })
}

/// What to reopen: the `.app` bundle on macOS, otherwise the executable.
fn launch_target(executable: &Path) -> PathBuf {
    executable
        .ancestors()
        .find(|p| p.extension().is_some_and(|e| e == "app"))
        .map_or_else(|| executable.to_owned(), Path::to_owned)
}

/// Starts a helper that waits for this process to exit and then opens the
/// installed app again. The caller closes the window afterwards.
pub fn relaunch(target: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let open = if cfg!(target_os = "macos") && target.extension().is_some_and(|e| e == "app") {
            r#"exec /usr/bin/open "$1""#
        } else {
            r#"exec "$1" </dev/null >/dev/null 2>&1"#
        };
        Command::new("/bin/sh")
            .arg("-c")
            .arg(format!(
                r#"while kill -0 "$0" 2>/dev/null; do sleep 0.1; done; {open}"#
            ))
            .arg(std::process::id().to_string())
            .arg(target)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            // Outlive the app it is restarting.
            .process_group(0)
            .spawn()
            .context("Could not schedule the restart")?;
    }
    #[cfg(not(unix))]
    {
        Command::new(target)
            .stdin(Stdio::null())
            .spawn()
            .context("Could not reopen Forkyard")?;
    }
    Ok(())
}

pub fn relaunch_installed() -> Result<()> {
    relaunch(&launch_target(&std::env::current_exe()?))
}

/// Only the workspace backend may be replaced. The independent host keeps
/// existing agents, terminals and approvals alive across the change.
fn backend_ready(root: &Path, target: &str) -> Result<uuid::Uuid> {
    let endpoint = connection::read_endpoint(root)?;
    ensure!(
        endpoint
            .capabilities
            .iter()
            .any(|c| c == "persistent_sessions_v1")
            && semver::Version::parse(&endpoint.version)? < semver::Version::parse(target)?,
        "The running backend cannot be updated to this version"
    );
    let host = host::Client::read(root)?;
    host.probe()?;
    Ok(host.instance())
}

fn refresh_backend(
    root: &Path,
    executable: &Path,
    target: &str,
    previous: uuid::Uuid,
) -> Result<()> {
    let result = Command::new(executable)
        .args(["backend", "restart", "--data-dir"])
        .arg(root)
        .output()
        .context("Start the new backend")?;
    ensure!(
        result.status.success(),
        "Backend restart failed. {}",
        String::from_utf8_lossy(&result.stderr).trim()
    );
    let endpoint = connection::read_endpoint(root)?;
    ensure!(
        endpoint.version == target,
        "The backend did not restart on Forkyard {target}"
    );
    let current = host::Client::read(root)?;
    ensure!(
        current.instance() == previous,
        "The session host changed during the update"
    );
    current.probe()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_commit_from_build_info() {
        let info = br#"{"branch":"","commit":"5b304c5826baa49b","dirty":false}"#;
        let installed = parse_build_info(info).unwrap();
        assert_eq!(installed.short(), "5b304c5");
        assert!(parse_build_info(br#"{"commit":""}"#).is_err());
        let running = parse_build_info(
            format!(
                r#"{{"commit":"{}","source_id":"{}"}}"#,
                env!("FORKYARD_BUILD_COMMIT"),
                env!("FORKYARD_BUILD_SOURCE_ID")
            )
            .as_bytes(),
        )
        .unwrap();
        assert!(!running.differs_from_running());
        let rebuilt = Installed {
            source_id: "other source".into(),
            ..running
        };
        assert!(rebuilt.differs_from_running());
    }

    #[test]
    fn reopens_the_bundle_on_macos_and_the_binary_elsewhere() {
        assert_eq!(
            launch_target(Path::new(
                "/Applications/Forkyard.app/Contents/MacOS/forkyard"
            )),
            PathBuf::from("/Applications/Forkyard.app")
        );
        assert_eq!(
            launch_target(Path::new("/usr/local/bin/forkyard")),
            PathBuf::from("/usr/local/bin/forkyard")
        );
    }

    #[test]
    fn later_hides_only_the_dismissed_build() {
        let (_tx, updates) = mpsc::sync_channel(1);
        let mut update = AppUpdate {
            releases: release::Releases::new(Path::new("."), false),
            updates,
            available: Some(Installed {
                commit: "aaaaaaa1".into(),
                source_id: "a".into(),
            }),
            dismissed: None,
        };
        assert!(update.pending().is_some());
        update.dismiss();
        assert!(update.pending().is_none());
        update.available = Some(Installed {
            commit: "bbbbbbb2".into(),
            source_id: "b".into(),
        });
        assert_eq!(update.pending().unwrap().short(), "bbbbbbb");
    }

    #[test]
    fn notices_a_replaced_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("forkyard");
        std::fs::write(&path, "old").unwrap();
        let before = fingerprint(&path);
        std::fs::remove_file(&path).unwrap();
        std::fs::write(&path, "a newer build").unwrap();
        assert_ne!(fingerprint(&path), before);
    }
}
