use eframe::egui;
use forkyard_protocol::backend::worktrees::Entry;
use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::mpsc,
};
#[cfg(not(target_os = "macos"))]
use walkdir::WalkDir;

#[derive(Default)]
pub(super) struct DiskUsage {
    sizes: HashMap<PathBuf, Option<u64>>,
    /// Sizes to measure again. The last one stays on show until then.
    stale: HashSet<PathBuf>,
    updates: Option<mpsc::Receiver<(PathBuf, Option<u64>)>>,
}

impl DiskUsage {
    pub(super) fn remeasure(&mut self) {
        self.stale = self.sizes.keys().cloned().collect();
    }

    pub(super) fn forget(&mut self, path: &Path) {
        self.sizes.remove(path);
        self.stale.remove(path);
    }

    // Schedule from the current filter so a tab change or refresh never starts
    // a second walk of a large checkout alongside the first.
    pub(super) fn measure_next(
        &mut self,
        entries: &[Entry],
        all: bool,
        ctx: &egui::Context,
    ) -> bool {
        if self.measuring() {
            return true;
        }
        let Some(entry) = entries.iter().find(|e| {
            (all || e.archived || e.orphaned)
                && (!self.sizes.contains_key(&e.path) || self.stale.contains(&e.path))
        }) else {
            return false;
        };
        let path = entry.path.clone();
        let ctx = ctx.clone();
        let (send, receive) = mpsc::channel();
        self.updates = Some(receive);
        std::thread::spawn(move || {
            let bytes = allocated_bytes(&path);
            let _ = send.send((path, bytes));
            ctx.request_repaint();
        });
        true
    }

    pub(super) fn measuring(&self) -> bool {
        self.updates.is_some()
    }

    pub(super) fn poll(&mut self) -> bool {
        let Some(updates) = &self.updates else {
            return false;
        };
        match updates.try_recv() {
            Ok((path, size)) => {
                self.stale.remove(&path);
                self.sizes.insert(path, size);
            }
            Err(mpsc::TryRecvError::Empty) => return false,
            Err(mpsc::TryRecvError::Disconnected) => {}
        }
        self.updates = None;
        true
    }

    pub(super) fn sort(&self, entries: &mut [Entry]) {
        entries.sort_by_key(|e| Reverse(self.sizes.get(&e.path).copied().flatten()));
    }

    pub(super) fn label(&self, path: &Path) -> String {
        match self.sizes.get(path) {
            Some(Some(bytes)) => {
                let mut size = *bytes as f64;
                let mut unit = "B";
                for next in ["KiB", "MiB", "GiB", "TiB", "PiB", "EiB"] {
                    if size < 1024.0 {
                        break;
                    }
                    size /= 1024.0;
                    unit = next;
                }
                if size.fract() == 0.0 || size >= 100.0 {
                    format!("{size:.0} {unit}")
                } else {
                    format!("{size:.1} {unit}")
                }
            }
            None if self.measuring() => "…".into(),
            _ => "—".into(),
        }
    }
}

pub(crate) fn allocated_bytes(path: &Path) -> Option<u64> {
    let root = path.symlink_metadata().ok()?;
    if !root.is_dir() {
        return None;
    }
    #[cfg(windows)]
    if std::os::windows::fs::MetadataExt::file_attributes(&root) & 0x400 != 0 {
        return None;
    }
    directory_bytes(path)
}

#[cfg(target_os = "macos")]
fn directory_bytes(path: &Path) -> Option<u64> {
    // macOS du traverses large build directories much faster than per-entry stat calls.
    let output = std::process::Command::new("/usr/bin/du")
        .args(["-sPx", "--"])
        .arg(path)
        .env("BLOCKSIZE", "512")
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let blocks = output.stdout.split(|b| b.is_ascii_whitespace()).next()?;
    std::str::from_utf8(blocks)
        .ok()?
        .parse::<u64>()
        .ok()?
        .checked_mul(512)
}

#[cfg(not(target_os = "macos"))]
fn directory_bytes(path: &Path) -> Option<u64> {
    let mut total = 0u64;
    #[cfg(unix)]
    let mut hard_links = std::collections::HashSet::new();
    let entries = WalkDir::new(path)
        .follow_root_links(false)
        .same_file_system(true)
        .into_iter();
    #[cfg(windows)]
    let entries = entries.filter_entry(|entry| {
        use std::os::windows::fs::MetadataExt;
        // Skip junctions and other reparse points, including linked directories.
        entry
            .metadata()
            .is_ok_and(|m| m.file_attributes() & 0x400 == 0)
    });
    for entry in entries {
        let entry = entry.ok()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let metadata = entry.metadata().ok()?;
            if !metadata.is_dir()
                && metadata.nlink() > 1
                && !hard_links.insert((metadata.dev(), metadata.ino()))
            {
                continue;
            }
            total = total.checked_add(metadata.blocks().checked_mul(512)?)?;
        }
        #[cfg(windows)]
        if entry.file_type().is_file() {
            use fs2::FileExt;
            let file = std::fs::File::open(entry.path()).ok()?;
            total = total.checked_add(file.allocated_size().ok()?)?;
        }
    }
    Some(total)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::symlink};

    #[test]
    fn counts_ignored_files_and_skips_external_links_and_duplicate_inodes() {
        let temp = tempfile::tempdir().unwrap();
        let tree = temp.path().join("tree");
        fs::create_dir_all(tree.join("target")).unwrap();
        fs::write(tree.join(".gitignore"), "target/").unwrap();
        let external = temp.path().join("external");
        fs::create_dir(&external).unwrap();
        symlink(&external, tree.join("link")).unwrap();
        let initial = allocated_bytes(&tree).unwrap();
        let artifact = tree.join("target/artifact");
        fs::write(&artifact, vec![123; 256 * 1024]).unwrap();
        fs::hard_link(&artifact, tree.join("copy")).unwrap();
        fs::write(external.join("other"), vec![123; 1024 * 1024]).unwrap();
        let measured = allocated_bytes(&tree).unwrap();
        assert!(measured > initial);
        let du = std::process::Command::new("du")
            .arg("-sk")
            .arg(&tree)
            .output()
            .unwrap();
        assert!(du.status.success());
        let output = String::from_utf8(du.stdout).unwrap();
        let kib = output
            .split_whitespace()
            .next()
            .unwrap()
            .parse::<u64>()
            .unwrap();
        assert_eq!(measured.div_ceil(1024), kib);
        assert_eq!(allocated_bytes(&temp.path().join("missing")), None);
    }
}
