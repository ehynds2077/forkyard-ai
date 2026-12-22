//! The data folder of an install made before the app was renamed.
//!
//! The first start under the new name moves that folder's contents into the
//! new one. Checkouts stay where they are: an agent files its saved
//! conversation under the folder it ran in, so a session whose checkout moved
//! could not be resumed. The new folder records where they are until the last
//! of them is removed.
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    fs, io,
    path::{Path, PathBuf},
};

use crate::Workspace;

/// What the app, and so its data folder, used to be called.
pub const NAME: &str = "Agency";

const RECORD: &str = "previous-install.json";
const WORKSPACE: &str = "workspace.json";
const BACKUP: &str = "workspace.json.before-rename";
const CHECKOUTS: &str = "worktrees";
/// A running backend holds the first, and a running session host the second.
const LOCKS: [&str; 2] = ["workspace.lock", "session-host/owner.lock"];

#[derive(Serialize, Deserialize)]
struct Record {
    data_root: PathBuf,
}

/// The earlier data folder, whose `worktrees` holds the checkouts of sessions
/// from before the rename.
pub fn data_root(root: &Path) -> Option<PathBuf> {
    let record: Record = serde_json::from_slice(&fs::read(root.join(RECORD)).ok()?).ok()?;
    record.data_root.is_absolute().then_some(record.data_root)
}

/// Moves the workspace in `previous` into `root`, which has none yet. Returns
/// whether there was one to move. Safe to run again after an interruption:
/// the workspace file moves last, and until it has, the next start continues.
pub fn adopt(previous: &Path, root: &Path) -> Result<bool> {
    let source = previous.join(WORKSPACE);
    if root.join(WORKSPACE).try_exists()? || !source.try_exists()? || running(root)? {
        return Ok(false);
    }
    ensure!(
        !running(previous)?,
        "{NAME} is still running in the background, so its sessions cannot be moved to Forkyard yet. \
         Choose Stop in {NAME}'s menu bar item, or run `{} backend stop-all`, then open Forkyard again. \
         Nothing has been moved.",
        NAME.to_lowercase()
    );
    // Everything that can fail on what the workspace holds happens before
    // anything moves.
    let mut workspace: Value = serde_json::from_slice(&fs::read(&source)?)
        .with_context(|| format!("Parse {}", source.display()))?;
    let moved = [previous.to_path_buf(), resolved(previous)];
    relocate(&mut workspace, &moved, root);
    serde_json::from_value::<Workspace>(workspace.clone())
        .with_context(|| format!("Read {}", source.display()))?
        .validate()?;

    merge_into(previous, root, true)?;
    if previous.join(CHECKOUTS).try_exists()? {
        write(
            &root.join(RECORD),
            &Record {
                data_root: previous.to_path_buf(),
            },
        )?;
    }
    write(&root.join(WORKSPACE), &workspace)?;
    // The copy that was read stays as it was, next to the one that replaced it.
    fs::rename(&source, root.join(BACKUP))?;
    Ok(true)
}

/// Removes the earlier data folder while no file is left in it. It stays on
/// record: restoring one of its sessions puts the checkout back where it was.
pub fn remove_if_empty(root: &Path) -> Result<bool> {
    let Some(previous) = data_root(root) else {
        return Ok(false);
    };
    if !previous.try_exists()? || holds_files(&previous)? {
        return Ok(false);
    }
    remove_empty(&previous)?;
    Ok(true)
}

fn running(root: &Path) -> io::Result<bool> {
    for lock in LOCKS {
        let file = match fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(root.join(lock))
        {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        match file.try_lock() {
            Ok(()) => file.unlock()?,
            Err(fs::TryLockError::WouldBlock) => return Ok(true),
            Err(fs::TryLockError::Error(error)) => return Err(error),
        }
    }
    Ok(false)
}

fn resolved(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

/// Points saved paths at where their folders went. A value changes only when
/// it is wholly a path to something inside the earlier folder, so text that
/// mentions one is left alone, and so is every checkout.
fn relocate(value: &mut Value, previous: &[PathBuf], root: &Path) {
    match value {
        Value::String(text) => {
            let path = Path::new(text.as_str());
            if !path.is_absolute() {
                return;
            }
            let moved = previous
                .iter()
                .find_map(|previous| path.strip_prefix(previous).ok())
                .filter(|rest| !rest.starts_with(CHECKOUTS))
                .map(|rest| root.join(rest));
            // An interrupted move may already have taken it to the new folder.
            if let Some(moved) = moved.filter(|moved| path.exists() || moved.exists())
                && let Some(moved) = moved.to_str()
            {
                *text = moved.to_owned();
            }
        }
        Value::Array(items) => {
            for item in items {
                relocate(item, previous, root);
            }
        }
        Value::Object(fields) => {
            for field in fields.values_mut() {
                relocate(field, previous, root);
            }
        }
        _ => {}
    }
}

/// Moves what is in `from` into `to` without replacing anything already
/// there. A folder present on both sides is merged the same way.
fn merge_into(from: &Path, to: &Path, top: bool) -> Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let name = entry.file_name();
        if name == ".DS_Store" || (top && (name == CHECKOUTS || name == WORKSPACE)) {
            continue;
        }
        let (source, target) = (entry.path(), to.join(&name));
        match fs::symlink_metadata(&target) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                fs::rename(&source, &target)
                    .with_context(|| format!("Move {} to {}", source.display(), target.display()))?
            }
            Err(error) => return Err(error.into()),
            Ok(existing) if existing.is_dir() && entry.file_type()?.is_dir() => {
                merge_into(&source, &target, false)?;
                let _ = fs::remove_dir(&source);
            }
            // What is already in the new folder wins, and the other stays put.
            Ok(_) => {}
        }
    }
    Ok(())
}

fn write(path: &Path, value: &impl Serialize) -> Result<()> {
    let folder = path.parent().context("A data file needs a folder")?;
    let mut pending = tempfile::NamedTempFile::new_in(folder)?;
    serde_json::to_writer_pretty(&mut pending, value)?;
    pending.as_file().sync_all()?;
    pending
        .persist(path)
        .with_context(|| format!("Save {}", path.display()))?;
    Ok(())
}

/// Whether anything but folders and Finder's own files is inside. Files are
/// looked at before folders, so a checkout answers at once.
fn holds_files(folder: &Path) -> io::Result<bool> {
    let entries = match fs::read_dir(folder) {
        Ok(entries) => entries.collect::<io::Result<Vec<_>>>()?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    let mut folders = vec![];
    for entry in entries {
        if entry.file_type()?.is_dir() {
            folders.push(entry.path());
        } else if entry.file_name() != ".DS_Store" {
            return Ok(true);
        }
    }
    for folder in folders {
        if holds_files(&folder)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Removes a tree that [`holds_files`] found empty.
fn remove_empty(folder: &Path) -> io::Result<()> {
    let entries = match fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    for entry in entries {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            remove_empty(&entry.path())?;
        } else {
            fs::remove_file(entry.path())?;
        }
    }
    fs::remove_dir(folder)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Provider, SessionRole};
    use serde_json::json;

    struct Install {
        _directory: tempfile::TempDir,
        previous: PathBuf,
        root: PathBuf,
    }

    /// A workspace from before the rename: one session with a checkout, the
    /// manager's own folder, and a question that mentions a path in passing.
    fn install() -> Install {
        let directory = tempfile::tempdir().unwrap();
        let home = directory.path().canonicalize().unwrap();
        let (previous, root) = (home.join(NAME), home.join("Forkyard"));
        let checkout = previous.join("worktrees/site/quiet-river-stone");
        for folder in [
            &checkout,
            &previous.join("manager"),
            &previous.join("sessions/one"),
        ] {
            fs::create_dir_all(folder).unwrap();
        }
        fs::write(checkout.join(".git"), "gitdir: elsewhere").unwrap();
        fs::write(previous.join("sessions/one/events.jsonl"), "{}\n").unwrap();
        fs::write(previous.join("settings.json"), "{}").unwrap();

        let mut workspace = Workspace::default();
        let site = workspace
            .add_project("Site", home.join("site"), "main")
            .unwrap();
        workspace
            .add_project("Manager", previous.join("manager"), "")
            .unwrap();
        workspace.projects[1].manager = true;
        let session = workspace
            .create_session(
                site,
                "Fix the header",
                "",
                Provider::Claude,
                SessionRole::Worker,
            )
            .unwrap();
        workspace.session_mut(session).unwrap().working_directory = Some(checkout.clone());
        let mut saved = serde_json::to_value(&workspace).unwrap();
        saved["sessions"][0]["prompt"] = json!(format!(
            "{} is where it broke",
            previous.join("manager").display()
        ));
        saved["kept_for_a_newer_version"] = json!(true);
        fs::write(previous.join(WORKSPACE), saved.to_string()).unwrap();
        Install {
            _directory: directory,
            previous,
            root,
        }
    }

    fn saved(root: &Path) -> Value {
        serde_json::from_slice(&fs::read(root.join(WORKSPACE)).unwrap()).unwrap()
    }

    #[test]
    fn everything_moves_except_the_checkouts_sessions_still_use() {
        let Install {
            previous,
            root,
            _directory,
        } = &install();
        assert!(adopt(previous, root).unwrap());

        assert!(root.join("sessions/one/events.jsonl").is_file());
        assert!(root.join("settings.json").is_file());
        assert!(root.join("manager").is_dir());
        assert!(root.join(BACKUP).is_file());
        let checkout = previous.join("worktrees/site/quiet-river-stone");
        assert!(checkout.join(".git").is_file());
        assert_eq!(
            fs::read_dir(previous).unwrap().count(),
            1,
            "only the checkouts stay behind"
        );

        let workspace = saved(root);
        assert_eq!(
            workspace["projects"][1]["repository"],
            json!(root.join("manager"))
        );
        assert_eq!(
            workspace["sessions"][0]["working_directory"],
            json!(checkout)
        );
        assert_eq!(
            workspace["sessions"][0]["prompt"],
            json!(format!(
                "{} is where it broke",
                previous.join("manager").display()
            )),
            "text that mentions a path is not a path"
        );
        assert_eq!(workspace["kept_for_a_newer_version"], true);
        assert_eq!(data_root(root).as_deref(), Some(previous.as_path()));

        // A second start finds nothing left to do.
        assert!(!adopt(previous, root).unwrap());
    }

    #[test]
    fn nothing_moves_while_the_earlier_app_still_runs() {
        let Install {
            previous,
            root,
            _directory,
        } = &install();
        let lock = fs::File::create(previous.join("workspace.lock")).unwrap();
        lock.try_lock().unwrap();
        let error = adopt(previous, root).unwrap_err().to_string();
        assert!(error.contains("still running"), "{error}");
        assert!(!root.exists());
        assert!(previous.join("settings.json").is_file());

        lock.unlock().unwrap();
        assert!(adopt(previous, root).unwrap());
    }

    #[test]
    fn an_interrupted_move_finishes_on_the_next_start() {
        let Install {
            previous,
            root,
            _directory,
        } = &install();
        // The move stopped after some folders, and a backend start has since
        // made folders of its own.
        fs::create_dir_all(root.join("sessions")).unwrap();
        fs::rename(previous.join("settings.json"), root.join("settings.json")).unwrap();
        fs::create_dir_all(root.join("backend")).unwrap();
        fs::create_dir_all(previous.join("backend")).unwrap();
        fs::write(previous.join("backend/service.log"), "old").unwrap();
        fs::write(root.join("backend/service.log"), "new").unwrap();

        assert!(adopt(previous, root).unwrap());
        assert!(root.join("sessions/one/events.jsonl").is_file());
        assert_eq!(
            fs::read_to_string(root.join("backend/service.log")).unwrap(),
            "new",
            "nothing in the new folder is replaced"
        );
        assert!(previous.join("backend/service.log").is_file());
    }

    #[test]
    fn a_workspace_that_cannot_be_read_stays_where_it_is() {
        let Install {
            previous,
            root,
            _directory,
        } = &install();
        fs::write(previous.join(WORKSPACE), "{").unwrap();
        assert!(adopt(previous, root).is_err());
        assert!(previous.join("settings.json").is_file());
        assert!(!root.exists());
    }

    #[test]
    fn the_earlier_folder_goes_once_its_last_checkout_does() {
        let Install {
            previous,
            root,
            _directory,
        } = &install();
        adopt(previous, root).unwrap();
        fs::write(previous.join(".DS_Store"), "").unwrap();
        assert!(!remove_if_empty(root).unwrap());
        assert!(previous.is_dir());

        fs::remove_file(previous.join("worktrees/site/quiet-river-stone/.git")).unwrap();
        assert!(remove_if_empty(root).unwrap());
        assert!(!previous.exists());
        // A restored session puts its checkout back where it was.
        assert_eq!(data_root(root).as_deref(), Some(previous.as_path()));
        assert!(!remove_if_empty(root).unwrap());
    }

    #[test]
    fn a_new_install_has_nothing_to_adopt() {
        let directory = tempfile::tempdir().unwrap();
        let (previous, root) = (
            directory.path().join(NAME),
            directory.path().join("Forkyard"),
        );
        assert!(!adopt(&previous, &root).unwrap());
        assert!(!root.exists());
        assert_eq!(data_root(&root), None);
    }
}
