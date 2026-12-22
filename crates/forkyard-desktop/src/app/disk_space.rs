use std::{
    fs::{self, File},
    io::{self, ErrorKind, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::mpsc,
    time::Duration,
};

const MIB: u64 = 1024 * 1024;
const LOW_SPACE: u64 = 5 * 1024 * MIB;
const HOST_STOPPED: &str = "Low disk space stopped the session host. After freeing space on the Forkyard data volume, restart this workspace’s Forkyard backend to reconnect your terminals.";

pub struct DiskSpace {
    updates: mpsc::Receiver<Option<String>>,
    pub warning: Option<String>,
}

impl DiskSpace {
    pub fn watch(root: PathBuf) -> Self {
        let (tx, updates) = mpsc::sync_channel(1);
        // Keep checking even when neither service can answer the viewer.
        std::thread::spawn(move || {
            while tx.send(warning(&root)).is_ok() {
                std::thread::sleep(Duration::from_secs(5));
            }
        });
        Self {
            updates,
            warning: None,
        }
    }

    pub fn poll(&mut self) {
        if let Ok(warning) = self.updates.try_recv() {
            self.warning = warning;
        }
    }
}

fn low_space(available: u64) -> Option<String> {
    (available < LOW_SPACE).then(|| format!(
        "Low disk space. {} MiB available on the Forkyard data volume. Free up space so Forkyard can keep saving your sessions.",
        available / MIB
    ))
}

fn warning(root: &Path) -> Option<String> {
    if host_stopped_on_full_disk(root).unwrap_or(false) {
        return Some(HOST_STOPPED.into());
    }
    low_space(fs2::available_space(root).ok()?)
}

fn is_disk_full(kind: ErrorKind) -> bool {
    matches!(kind, ErrorKind::StorageFull | ErrorKind::QuotaExceeded)
}

// Rust's service error output includes the native error number even when
// the OS localizes the message. Only use the final cause of the latest error.
fn logged_disk_full(message: &str) -> bool {
    message
        .trim_end()
        .lines()
        .last()
        .and_then(|line| line.strip_suffix(')'))
        .and_then(|line| line.rsplit_once("(os error "))
        .and_then(|(_, code)| code.parse().ok())
        .is_some_and(|code| is_disk_full(io::Error::from_raw_os_error(code).kind()))
}

fn host_stopped_on_full_disk(root: &Path) -> io::Result<bool> {
    if root.join("session-host/endpoint.json").try_exists()? {
        return Ok(false);
    }
    // A backend publishes its endpoint after attaching to a healthy host.
    // Ignore failures older than that, including when a later host exits normally.
    let started = fs::metadata(root.join("backend/endpoint.json"))?.modified()?;
    let mut log = File::open(root.join("session-host/service.log"))?;
    let metadata = log.metadata()?;
    if metadata.modified()? < started {
        return Ok(false);
    }
    let mut tail = Vec::new();
    let start = metadata.len().saturating_sub(4096);
    log.seek(SeekFrom::Start(start))?;
    log.take(4096).read_to_end(&mut tail)?;
    let text = String::from_utf8_lossy(&tail);
    let last = text.trim_end().lines().last().unwrap_or_default();
    let fatal = last.starts_with("Error: ")
        || (last.starts_with(char::is_whitespace) && text.contains("\nCaused by:\n"));
    Ok(fatal && logged_disk_full(last))
}

pub fn startup_error(root: &Path, error: anyhow::Error) -> anyhow::Error {
    if error.chain().any(|cause| {
        cause
            .downcast_ref::<io::Error>()
            .is_some_and(|e| is_disk_full(e.kind()))
    }) || logged_disk_full(&format!("{error:#}"))
    {
        error.context(
            "Low disk space. Free up space on the Forkyard data volume and try opening Forkyard again.",
        )
    } else if let Some(message) = warning(root) {
        error.context(message)
    } else {
        error
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::SystemTime;

    #[cfg(unix)]
    const DISK_FULL_CODE: i32 = 28;
    #[cfg(windows)]
    const DISK_FULL_CODE: i32 = 112;

    #[test]
    fn warns_below_threshold_and_clears_on_recovery() {
        assert!(low_space(0).unwrap().contains("0 MiB available"));
        assert!(low_space(LOW_SPACE - 1).is_some());
        assert!(low_space(LOW_SPACE).is_none());
    }

    #[test]
    fn identifies_only_the_current_hosts_disk_full_exit() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir(root.join("backend")).unwrap();
        fs::create_dir(root.join("session-host")).unwrap();
        let backend = File::create(root.join("backend/endpoint.json")).unwrap();
        let log = root.join("session-host/service.log");
        let full = format!("Error: {}\n", io::Error::from_raw_os_error(DISK_FULL_CODE));
        fs::write(&log, &full).unwrap();
        backend
            .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(100))
            .unwrap();
        assert_eq!(warning(root).as_deref(), Some(HOST_STOPPED));
        fs::write(root.join("session-host/endpoint.json"), "{}").unwrap();
        assert!(!host_stopped_on_full_disk(root).unwrap());
        fs::remove_file(root.join("session-host/endpoint.json")).unwrap();
        fs::write(
            &log,
            format!("{full}Error: permission denied (os error 13)\n"),
        )
        .unwrap();
        assert!(!host_stopped_on_full_disk(root).unwrap());
        fs::write(&log, full).unwrap();
        File::options()
            .write(true)
            .open(log)
            .unwrap()
            .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(10))
            .unwrap();
        assert!(!host_stopped_on_full_disk(root).unwrap());
    }

    #[test]
    fn startup_explains_disk_full_and_preserves_the_original_cause() {
        let root = tempfile::tempdir().unwrap();
        let error = anyhow::Error::new(io::Error::from_raw_os_error(DISK_FULL_CODE))
            .context("Save endpoint");
        let message = format!("{:#}", startup_error(root.path(), error));
        assert!(message.starts_with("Low disk space"));
        assert!(message.contains("Save endpoint"));
    }
}
