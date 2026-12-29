//! What a running backend or session host reports, and how it is told to stop.
use std::{
    fs::File,
    path::Path,
    sync::{Arc, Mutex, atomic::AtomicBool},
    time::{Duration, Instant},
};

#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct Status {
    pub running: usize,
    pub working: usize,
    pub attention: usize,
    pub clients: usize,
    pub error: Option<String>,
}
#[derive(Clone, Default)]
pub struct ServiceControl {
    pub stop: Arc<AtomicBool>,
    pub status: Arc<Mutex<Status>>,
    /// Only development Previews retire their services between uses.
    pub preview_idle_timeout: Option<Duration>,
}

impl ServiceControl {
    /// Hold through service teardown so a new window waits for the old
    /// endpoint to disappear. Retry failed checks only once per grace period.
    pub fn idle_preview(&self, root: &Path, last_contact: &mut Instant) -> Option<File> {
        let timeout = self.preview_idle_timeout?;
        if last_contact.elapsed() < timeout {
            return None;
        }
        *last_contact = Instant::now();
        forkyard_core::Store::new(root.join(VIEWER_LOCK))
            .acquire_lock()
            .ok()
    }
}

const VIEWER_LOCK: &str = "preview-viewers.lock";

/// Each Preview window holds a shared lock from before it connects until it
/// exits. A suspended viewer can miss heartbeats without losing its backend.
pub fn preview_viewer(root: &Path) -> std::io::Result<File> {
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(root.join(VIEWER_LOCK))?;
    file.lock_shared()?;
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retirement_needs_opt_in_a_full_grace_period_and_no_viewers() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut control = ServiceControl::default();
        let ago = || Instant::now() - Duration::from_secs(60);
        assert!(control.idle_preview(root, &mut ago()).is_none());
        control.preview_idle_timeout = Some(Duration::from_secs(15));
        assert!(control.idle_preview(root, &mut Instant::now()).is_none());
        let first = preview_viewer(root).unwrap();
        let second = preview_viewer(root).unwrap();
        drop(first);
        assert!(control.idle_preview(root, &mut ago()).is_none());
        drop(second);
        assert!(control.idle_preview(root, &mut ago()).is_some());
    }
}
