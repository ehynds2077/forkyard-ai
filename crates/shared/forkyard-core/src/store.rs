use std::{
    fs,
    io::{BufWriter, Write},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};

use crate::Workspace;

/// Atomic snapshots for the initial, single-process desktop foundation.
/// A multi-process supervisor will need transactional storage and leases.
pub struct Store {
    path: PathBuf,
}

impl Store {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Keep the returned handle alive for the process lifetime. OS locks release
    /// on exit or crash, so a leftover lock file never blocks the next launch.
    pub fn acquire_lock(&self) -> Result<fs::File> {
        let parent = self
            .path
            .parent()
            .context("State path needs a parent directory")?;
        fs::create_dir_all(parent)?;
        let lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.path.with_extension("lock"))?;
        lock.try_lock()
            .context("Another Forkyard instance is using this workspace")?;
        Ok(lock)
    }

    pub fn load(&self) -> Result<Workspace> {
        let bytes = match fs::read(&self.path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Workspace::default());
            }
            Err(error) => {
                return Err(error).with_context(|| format!("Read {}", self.path.display()));
            }
        };
        let workspace: Workspace = serde_json::from_slice(&bytes).with_context(|| {
            format!(
                "Parse {}. The file has been preserved.",
                self.path.display()
            )
        })?;
        workspace.validate()?;
        Ok(workspace)
    }

    pub fn save(&self, workspace: &Workspace) -> Result<()> {
        workspace.validate()?;
        let parent = self
            .path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .context("State path needs a parent directory")?;
        fs::create_dir_all(parent)?;
        let mut pending = tempfile::NamedTempFile::new_in(parent)?;
        // JSON emits many small writes. Buffer them before syncing the atomic
        // snapshot so saving a session status does not stall the UI on syscalls.
        {
            let mut writer = BufWriter::new(&mut pending);
            serde_json::to_writer_pretty(&mut writer, workspace)?;
            writer.write_all(b"\n")?;
            writer.flush()?;
        }
        pending.as_file().sync_all()?;
        pending
            .persist(&self.path)
            .with_context(|| format!("Save {}", self.path.display()))?;
        #[cfg(unix)]
        fs::File::open(parent)?.sync_all()?;
        Ok(())
    }
}
