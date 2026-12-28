//! Removal of registered linked checkouts. Branches are retained.
use super::{common_dir, git, git_output, located_checkout};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    ffi::OsStr,
    path::{Path, PathBuf},
    sync::OnceLock,
};

#[derive(Clone, Debug, Default)]
pub struct Worktree {
    pub path: PathBuf,
    pub branch: Option<String>,
    pub head: Option<String>,
    pub locked: bool,
}

/// Resolve existing ancestors too, so /var and /private/var agree after removal.
pub fn resolved_path(path: &Path) -> PathBuf {
    for ancestor in path.ancestors() {
        if let Ok(resolved) = ancestor.canonicalize() {
            return resolved.join(path.strip_prefix(ancestor).unwrap());
        }
    }
    path.to_path_buf()
}

pub fn list(repository: &Path) -> Result<Vec<Worktree>> {
    let output = git(repository, ["worktree", "list", "--porcelain", "-z"])?;
    let mut result = vec![];
    let mut entry = Worktree::default();
    for field in output.split('\0') {
        if field.is_empty() {
            if !entry.path.as_os_str().is_empty() {
                result.push(std::mem::take(&mut entry));
            }
        } else if let Some(path) = field.strip_prefix("worktree ") {
            entry.path = path.into();
        } else if let Some(head) = field.strip_prefix("HEAD ") {
            // Git reports an all-zero object ID for an unborn branch.
            entry.head = (!head.bytes().all(|byte| byte == b'0')).then(|| head.to_owned());
        } else if let Some(branch) = field.strip_prefix("branch refs/heads/") {
            entry.branch = Some(branch.into());
        } else if field == "locked" || field.starts_with("locked ") {
            entry.locked = true;
        }
    }
    Ok(result)
}

/// A repository's registered checkouts, read once so that several of them can
/// be checked without asking Git for the same list each time.
pub struct Registry {
    repository: PathBuf,
    worktrees: Vec<Worktree>,
    resolved: Vec<PathBuf>,
    common_dir: OnceLock<Result<PathBuf, String>>,
}

impl Registry {
    pub fn read(repository: &Path) -> Result<Self> {
        let worktrees = list(repository)?;
        Ok(Self {
            repository: repository.to_path_buf(),
            resolved: worktrees.iter().map(|w| resolved_path(&w.path)).collect(),
            worktrees,
            common_dir: OnceLock::new(),
        })
    }

    pub fn worktrees(&self) -> &[Worktree] {
        &self.worktrees
    }

    /// The registration of the checkout at `path`, however the path is spelled.
    pub fn find(&self, path: &Path) -> Option<&Worktree> {
        let path = resolved_path(path);
        let index = self.resolved.iter().position(|known| *known == path)?;
        self.worktrees.get(index)
    }

    fn common_dir(&self) -> Result<&Path> {
        self.common_dir
            .get_or_init(|| common_dir(&self.repository).map_err(|error| format!("{error:#}")))
            .as_deref()
            .map_err(|error| anyhow::anyhow!("{error}"))
    }
}

/// Check exact registration and repository identity, not merely a path prefix.
pub fn check_removable(repository: &Path, path: &Path, branch: &str) -> Result<()> {
    check_registered(&Registry::read(repository)?, path, branch)
}

fn check_registered(registry: &Registry, path: &Path, branch: &str) -> Result<()> {
    let registered = registry
        .find(path)
        .context("This checkout is no longer registered with its repository")?;
    ensure!(!registered.locked, "This worktree is locked in Git");
    ensure!(
        registered.branch.as_deref() == Some(branch),
        "The worktree branch changed; inspect it before cleanup"
    );
    let (actual, shared) =
        located_checkout(path)?.context("This folder is no longer a Git checkout")?;
    ensure!(
        actual.linked_worktree && actual.root == path.canonicalize()?,
        "Refusing to remove an original checkout or a subfolder"
    );
    ensure!(
        !actual.detached && actual.branch == branch,
        "The checkout is no longer on its managed branch"
    );
    ensure!(
        shared == registry.common_dir()?,
        "The checkout belongs to another repository"
    );
    ensure!(
        !std::env::current_exe()?.starts_with(&actual.root),
        "The running Forkyard app is inside this worktree"
    );
    // Preview can own live terminals and checkouts in other repositories. Its
    // ignored data is not disposable build output, even with explicit consent.
    match path.join(".forkyard/preview").try_exists() {
        Ok(true) => anyhow::bail!(
            "Contains a Preview workspace — review and move its data before removing this worktree"
        ),
        Ok(false) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotADirectory => {}
        Err(e) => return Err(e).context("Check for a nested Preview workspace"),
    }
    Ok(())
}

pub fn inspect(repository: &Path, path: &Path, branch: &str) -> Result<Option<String>> {
    inspect_registered(&Registry::read(repository)?, path, branch)
}

/// [`inspect`] against registrations already read, for checking many checkouts.
pub fn inspect_registered(
    registry: &Registry,
    path: &Path,
    branch: &str,
) -> Result<Option<String>> {
    check_registered(registry, path, branch)?;
    // A single untracked directory already blocks removal. Listing every file
    // inside large build directories adds work without changing this decision.
    let dirty = !git(
        path,
        [
            "--no-optional-locks",
            "status",
            "--porcelain=v1",
            "--untracked-files=normal",
        ],
    )?
    .is_empty();
    Ok(dirty
        .then(|| "Local changes or untracked files — commit or move them before removing".into()))
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct LocalFiles {
    pub changed: Vec<String>,
    pub untracked: Vec<String>,
    pub ignored: Vec<String>,
    pub omitted: usize,
}

/// Summarize directories such as target/ and limit the paths sent to the viewer.
pub fn local_files(path: &Path) -> Result<LocalFiles> {
    let output = git_output(
        path,
        [
            "--no-optional-locks",
            "status",
            "--porcelain=v1",
            "-z",
            "--no-renames",
            "--untracked-files=normal",
            "--ignored=matching",
            "--ignore-submodules=none",
        ],
    )?;
    ensure!(
        output.status.success(),
        "Git: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    let mut files = LocalFiles::default();
    for record in output.stdout.split(|b| *b == 0).filter(|r| !r.is_empty()) {
        let (status, name) = record
            .split_at_checked(3)
            .context("Invalid Git status entry")?;
        let group = match status {
            b"?? " => &mut files.untracked,
            b"!! " => &mut files.ignored,
            _ => &mut files.changed,
        };
        if group.len() < 20 {
            group.push(String::from_utf8_lossy(name).into_owned());
        } else {
            files.omitted += 1;
        }
    }
    Ok(files)
}

pub fn ignored_paths(path: &Path) -> Result<Vec<String>> {
    Ok(git(
        path,
        [
            "ls-files",
            "--others",
            "--ignored",
            "--exclude-standard",
            "--directory",
            "-z",
        ],
    )?
    .split('\0')
    .filter(|p| !p.is_empty())
    .map(str::to_owned)
    .collect())
}

pub fn remove(repository: &Path, path: &Path, branch: &str, delete_ignored: bool) -> Result<()> {
    if let Some(reason) = inspect(repository, path, branch)? {
        anyhow::bail!("{reason}");
    }
    ensure!(
        delete_ignored || ignored_paths(path)?.is_empty(),
        "Ignored local files — review them and explicitly confirm their deletion"
    );
    // No force, no recursive filesystem removal, and no branch deletion.
    git(
        repository,
        [
            OsStr::new("worktree"),
            OsStr::new("remove"),
            path.as_os_str(),
        ],
    )?;
    Ok(())
}

/// The user confirmed deletion of the session and all files in its worktrees.
pub fn remove_with_local_files(repository: &Path, path: &Path, branch: &str) -> Result<()> {
    check_removable(repository, path, branch)?;
    git(
        repository,
        [
            OsStr::new("worktree"),
            OsStr::new("remove"),
            OsStr::new("--force"),
            OsStr::new("--"),
            path.as_os_str(),
        ],
    )?;
    Ok(())
}

pub fn restore(repository: &Path, path: &Path, branch: &str) -> Result<()> {
    ensure!(!path.exists(), "The checkout already exists");
    ensure!(
        !list(repository)?
            .iter()
            .any(|w| resolved_path(&w.path) == resolved_path(path)),
        "Git still registers this missing checkout; repair it before restoring"
    );
    git(
        repository,
        [
            OsStr::new("worktree"),
            OsStr::new("add"),
            path.as_os_str(),
            OsStr::new(branch),
        ],
    )?;
    Ok(())
}
