//! Git operations use argument arrays and never interpolate a shell command.
pub mod changes;
pub mod overview;
pub mod worktree_cleanup;
mod worktree_names;
use std::{
    ffi::OsStr,
    path::{Path, PathBuf},
    process::{Command, Output},
};
pub use worktree_names::{repository_folder, worktree_locations};

use anyhow::{Context, Result, ensure};
use forkyard_core::{ManagedWorktree, SessionId};

#[derive(Clone, Debug)]
pub struct Repository {
    pub root: PathBuf,
    pub target_branch: String,
    pub head_commit: String,
}

/// The checkout on disk, independent of Forkyard's saved integration target.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Checkout {
    pub root: PathBuf,
    pub branch: String,
    pub detached: bool,
    pub linked_worktree: bool,
}

/// The Git directory shared by the original checkout and all its linked worktrees.
pub fn common_dir(path: &Path) -> Result<PathBuf> {
    let directory = git(
        path,
        ["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )?;
    Path::new(directory.trim_end_matches(['\r', '\n']))
        .canonicalize()
        .context("Locate the shared Git directory")
}

pub fn checkout(path: &Path) -> Result<Option<Checkout>> {
    Ok(located_checkout(path)?.map(|(checkout, _)| checkout))
}

/// A checkout with the Git directory it shares with its repository, both read
/// in one Git call: cleanup asks this of every worktree it lists.
pub(crate) fn located_checkout(path: &Path) -> Result<Option<(Checkout, PathBuf)>> {
    let output = git_output(
        path,
        [
            "rev-parse",
            "--path-format=absolute",
            "--show-toplevel",
            "--absolute-git-dir",
            "--git-common-dir",
        ],
    )?;
    if !output.status.success()
        && String::from_utf8_lossy(&output.stderr).contains("not a git repository")
    {
        return Ok(None);
    }
    let text = git_text(output)?;
    let mut lines = text.lines();
    let mut located = |what: &str| -> Result<PathBuf> {
        let line = lines
            .next()
            .with_context(|| format!("Git did not report {what}"))?;
        Path::new(line)
            .canonicalize()
            .with_context(|| format!("Locate {what}"))
    };
    let root = located("the checkout")?;
    let git_dir = located("the Git directory")?;
    let common_dir = located("the shared Git directory")?;
    // symbolic-ref also works before the first commit. Only detached HEAD
    // needs a commit hash; never substitute the configured target branch.
    let head = git_output(&root, ["symbolic-ref", "--quiet", "--short", "HEAD"])?;
    let detached = head.status.code() == Some(1);
    let branch = if detached {
        git(&root, ["rev-parse", "--short", "HEAD"])?
    } else {
        git_text(head)?
    };
    let checkout = Checkout {
        root,
        branch: branch.trim().to_owned(),
        detached,
        linked_worktree: git_dir != common_dir,
    };
    Ok(Some((checkout, common_dir)))
}

impl Repository {
    pub fn discover(path: &Path) -> Result<Self> {
        let path = path
            .canonicalize()
            .with_context(|| format!("Open {}", path.display()))?;
        let root = git(&path, ["rev-parse", "--show-toplevel"])?;
        let root = PathBuf::from(root.trim()).canonicalize()?;
        let git_dir = git(&root, ["rev-parse", "--absolute-git-dir"])?;
        let common_dir = common_dir(&root)?;
        ensure!(
            Path::new(git_dir.trim()).canonicalize()? == common_dir,
            "Register the repository's original checkout, not a linked worktree. This keeps one integration queue per repository."
        );
        let target_branch = git(&root, ["symbolic-ref", "--quiet", "--short", "HEAD"])
            .context("Open a repository with a local branch checked out; detached HEAD needs an explicit target")?;
        let head_commit = git(&root, ["rev-parse", "--verify", "HEAD^{commit}"])
            .context("The repository needs an initial commit")?;
        Ok(Self {
            root,
            target_branch: target_branch.trim().to_owned(),
            head_commit: head_commit.trim().to_owned(),
        })
    }
}

/// Make the folder `path`, and its parents, with a new repository in it.
/// Worktrees need a commit to start from, so it gets an empty one.
pub fn create_repository(path: &Path) -> Result<()> {
    ensure!(path.is_absolute(), "The new folder's path must be absolute");
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).with_context(|| format!("Create {}", parent.display()))?;
    }
    // Fails when anything is there, so what is removed below is only our own.
    std::fs::create_dir(path).map_err(|error| match error.kind() {
        std::io::ErrorKind::AlreadyExists => {
            anyhow::anyhow!("{} already exists", path.display())
        }
        _ => anyhow::Error::new(error).context(format!("Create {}", path.display())),
    })?;
    initialize(path).inspect_err(|_| {
        let _ = std::fs::remove_dir_all(path);
    })
}

fn initialize(path: &Path) -> Result<()> {
    // Git's own fallback is "master", and it prints advice about it.
    let configured = git(path, ["config", "--get", "init.defaultBranch"]).unwrap_or_default();
    let branch = match configured.trim() {
        "" => "main",
        branch => branch,
    };
    git(path, ["init", "--initial-branch", branch])?;
    git(
        path,
        [
            "commit",
            "--allow-empty",
            "--no-verify",
            "--no-gpg-sign",
            "-m",
            "Initial commit",
        ],
    )?;
    Ok(())
}

/// Local and already-fetched remote branches, excluding symbolic remote HEADs.
/// Reading this catalog never contacts a remote or changes the checkout.
pub fn branches(repository: &Path) -> Result<Vec<String>> {
    if checkout(repository)?.is_none() {
        return Ok(vec![]);
    }
    let mut branches = changes::BranchRefs::read(repository)?
        .names
        .iter()
        .filter_map(|reference| {
            reference
                .strip_prefix("refs/heads/")
                .or_else(|| reference.strip_prefix("refs/remotes/"))
                .map(str::to_owned)
        })
        .collect::<Vec<_>>();
    branches.sort();
    branches.dedup();
    Ok(branches)
}

/// Refresh the selected base's remote before pinning its commit. Local branches
/// and working files are never moved or merged as part of provisioning.
pub fn resolve_base_branch(repository: &Path, branch: &str) -> Result<String> {
    let local = local_base_commit(repository, branch)?;
    if let Some(remote) = base_remote(repository, branch, local.is_some())? {
        return remote.fetch(repository, local.as_deref());
    }
    local.with_context(|| format!(
        "Base branch ‘{branch}’ was not found in {}. Choose an existing branch or configure its remote.",
        repository.display()
    ))
}

struct BaseRemote {
    name: String,
    branch: String,
    allow_unpublished: bool,
}

impl BaseRemote {
    fn fetch(&self, repository: &Path, local: Option<&str>) -> Result<String> {
        let fallback = if self.allow_unpublished { local } else { None };
        fetch_base_commit(repository, &self.name, &self.branch, fallback)
    }
}

fn local_base_commit(repository: &Path, branch: &str) -> Result<Option<String>> {
    let local = format!("refs/heads/{branch}");
    ensure!(
        !branch.is_empty()
            && git_output(repository, ["check-ref-format", &local])?
                .status
                .success(),
        "Invalid base branch: {branch}"
    );
    ref_commit(repository, &local)
}

// Worktree creation and the dashboard must agree on the remote source.
// Discovering that source never contacts the remote.
fn base_remote(repository: &Path, branch: &str, has_local: bool) -> Result<Option<BaseRemote>> {
    let remote_names = git(repository, ["remote"])?;
    let remotes: Vec<_> = remote_names.lines().collect();
    if has_local {
        if let Some(remote) = config_value(repository, &format!("branch.{branch}.remote"))? {
            if remote == "." {
                return Ok(None);
            }
            ensure!(
                remotes.contains(&remote.as_str()),
                "Base branch ‘{branch}’ tracks an unavailable remote ‘{remote}’"
            );
            let reference = config_value(repository, &format!("branch.{branch}.merge"))?
                .context("The base branch has a remote but no upstream branch configured")?;
            let remote_branch = reference
                .strip_prefix("refs/heads/")
                .context("The base branch upstream must be a remote branch")?;
            return Ok(Some(BaseRemote {
                name: remote,
                branch: remote_branch.to_owned(),
                allow_unpublished: false,
            }));
        }
    } else if let Some((remote, remote_branch)) = remotes
        .iter()
        .filter_map(|remote| {
            branch
                .strip_prefix(&format!("{remote}/"))
                .map(|name| (*remote, name))
        })
        .max_by_key(|(remote, _)| remote.len())
    {
        return Ok(Some(BaseRemote {
            name: remote.to_owned(),
            branch: remote_branch.to_owned(),
            allow_unpublished: false,
        }));
    }

    let remote = if remotes.contains(&"origin") {
        Some("origin")
    } else {
        ensure!(
            remotes.len() <= 1,
            "Base branch ‘{branch}’ has no upstream and this repository has multiple remotes. Choose a remote branch such as remote/{branch}."
        );
        remotes.first().copied()
    };
    Ok(remote.map(|name| BaseRemote {
        name: name.to_owned(),
        branch: branch.to_owned(),
        allow_unpublished: true,
    }))
}

fn config_value(repository: &Path, key: &str) -> Result<Option<String>> {
    let output = git_output(repository, ["config", "--get", key])?;
    if output.status.code() == Some(1) {
        Ok(None)
    } else {
        Ok(Some(git_text(output)?.trim().to_owned()))
    }
}

fn ref_commit(repository: &Path, reference: &str) -> Result<Option<String>> {
    let revision = format!("{reference}^{{commit}}");
    let output = git_output(
        repository,
        ["rev-parse", "--verify", "--end-of-options", &revision],
    )?;
    if output.status.success() {
        Ok(Some(git_text(output)?.trim().to_owned()))
    } else {
        Ok(None)
    }
}

fn fetch_base_commit(
    repository: &Path,
    remote: &str,
    branch: &str,
    local_commit: Option<&str>,
) -> Result<String> {
    let reference = format!("refs/remotes/{remote}/{branch}");
    let source = format!("refs/heads/{branch}");
    ensure!(
        git_output(repository, ["check-ref-format", &source])?
            .status
            .success(),
        "Invalid remote base branch: {branch}"
    );
    let fetch_error = || {
        format!(
            "Could not fetch the latest base ‘{remote}/{branch}’. Check that the branch exists and your Git connection and authentication work, then retry."
        )
    };
    if let Some(commit) = local_commit
        && ref_commit(repository, &reference)?.is_none()
    {
        // Only use an unpublished local branch after the remote confirms its
        // absence. Network/authentication failures must never look like absence.
        let output = git_output(
            repository,
            ["ls-remote", "--exit-code", "--heads", "--", remote, &source],
        )?;
        if output.status.code() == Some(2) {
            return Ok(commit.to_owned());
        }
        git_text(output).with_context(fetch_error)?;
    }
    // Fetch this exact branch so a deleted base fails even if a stale tracking
    // ref remains. Avoid FETCH_HEAD, shared by concurrent Git operations.
    let refspec = format!("+{source}:{reference}");
    git(
        repository,
        [
            "fetch",
            "--no-tags",
            "--no-write-fetch-head",
            "--",
            remote,
            &refspec,
        ],
    )
    .with_context(fetch_error)?;
    ref_commit(repository, &reference)?
        .with_context(|| format!("Fetched base ‘{remote}/{branch}’ does not resolve to a commit"))
}

pub fn provision_worktree(
    repository: &Path,
    base_branch: &str,
    location: &Path,
    session_id: SessionId,
) -> Result<ManagedWorktree> {
    add_worktree(repository, location, session_id, || {
        resolve_base_branch(repository, base_branch)
    })
}

/// Fork the checked-out parent branch using its local tip, including unpublished commits.
pub fn provision_subsession_worktree(
    repository: &Path,
    parent: &ManagedWorktree,
    location: &Path,
    session_id: SessionId,
) -> Result<ManagedWorktree> {
    add_worktree(repository, location, session_id, || {
        let checkout = checkout(&parent.path)?.context("Parent worktree is not a Git checkout")?;
        ensure!(
            checkout.linked_worktree
                && !checkout.detached
                && checkout.branch == parent.branch
                && common_dir(&checkout.root)? == common_dir(repository)?,
            "Switch the parent worktree at {} back to its branch {} before creating a subsession",
            parent.path.display(),
            parent.branch
        );
        let reference = format!("refs/heads/{}", parent.branch);
        ref_commit(repository, &reference)?.context("Parent branch has no commit")
    })
}

fn add_worktree(
    repository: &Path,
    location: &Path,
    session_id: SessionId,
    resolve_commit: impl FnOnce() -> Result<String>,
) -> Result<ManagedWorktree> {
    let path = location.to_path_buf();
    ensure!(path.is_absolute(), "Managed worktree root must be absolute");
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .context("Invalid worktree name")?;
    let branch = format!("{SESSION_BRANCH_PREFIX}{name}");
    ensure!(
        !path.exists(),
        "Worktree already exists at {}. Reconcile it before retrying.",
        path.display()
    );
    ensure!(
        ref_commit(repository, &format!("refs/heads/{branch}"))?.is_none(),
        "Branch {branch} already exists. Reconcile it before retrying."
    );
    let base_commit = resolve_commit()?;
    std::fs::create_dir_all(path.parent().context("Missing worktree parent")?)?;
    create_session_branch(repository, &branch, &base_commit, session_id)?;
    if let Err(error) = git(
        repository,
        [
            OsStr::new("worktree"),
            OsStr::new("add"),
            path.as_os_str(),
            OsStr::new(&branch),
        ],
    ) {
        let _ = git(repository, ["branch", "-D", "--", &branch]);
        return Err(error);
    }
    Ok(ManagedWorktree {
        path,
        branch,
        base_commit,
    })
}

/// What a session's branch is named under: `forkyard/<name>`.
pub const SESSION_BRANCH_PREFIX: &str = "forkyard/";
const SESSION_KEY: &str = "forkyardSession";

/// Sessions started before the app was renamed have `agency/<name>` branches,
/// with their owner recorded under `agencySession`. They keep both until they
/// are archived, so these are still recognized as session branches.
const PREVIOUS_BRANCH_PREFIX: &str = "agency/";
const PREVIOUS_SESSION_KEY: &str = "agencySession";

/// A session branch's name without its prefix, or None for any other branch.
pub fn session_branch_name(branch: &str) -> Option<&str> {
    branch
        .strip_prefix(SESSION_BRANCH_PREFIX)
        .or_else(|| branch.strip_prefix(PREVIOUS_BRANCH_PREFIX))
}

/// Readable branch names do not contain the session, so the owner is recorded
/// in the branch's Git config before any checkout uses it. Deleting the branch
/// removes the record with it.
fn create_session_branch(
    repository: &Path,
    branch: &str,
    commit: &str,
    session_id: SessionId,
) -> Result<()> {
    git(repository, ["branch", "--no-track", "--", branch, commit])?;
    let key = format!("branch.{branch}.{SESSION_KEY}");
    if let Err(error) = git(repository, ["config", &key, &session_id.to_string()]) {
        let _ = git(repository, ["branch", "-D", "--", branch]);
        return Err(error);
    }
    Ok(())
}

/// The session that owns a Forkyard branch: named in older branches
/// (`forkyard/<session>`), recorded in Git config for readable ones.
pub fn branch_session(checkout: &Path, branch: &str) -> Option<SessionId> {
    if let Ok(id) = session_branch_name(branch)?.parse() {
        return Some(id);
    }
    [SESSION_KEY, PREVIOUS_SESSION_KEY].iter().find_map(|key| {
        git(
            checkout,
            ["config", "--get", &format!("branch.{branch}.{key}")],
        )
        .ok()?
        .trim()
        .parse()
        .ok()
    })
}

/// Confirm a branch can be a merge-queue target: a local branch, or one already
/// fetched from the remote the queue would publish to. Resolves the name as
/// [`merge_source`] does and never contacts a remote.
pub fn check_target_branch(repository: &Path, branch: &str) -> Result<()> {
    ensure!(
        checkout(repository)?.is_some(),
        "{} is not a Git repository",
        repository.display()
    );
    let local = local_base_commit(repository, branch)?.is_some();
    let remote = base_remote(repository, branch, local)?;
    let fetched = match &remote {
        Some(remote) if !local => ref_commit(
            repository,
            &format!("refs/remotes/{}/{}", remote.name, remote.branch),
        )?
        .is_some(),
        _ => false,
    };
    ensure!(
        local || fetched,
        "Branch ‘{branch}’ was not found in {}. Choose an existing branch, or fetch it first.",
        repository.display()
    );
    Ok(())
}

/// Capture a clean, immutable input rather than asking the integrator to merge a moving branch.
pub fn merge_source(
    repository: &Path,
    checkout: &Path,
    target: &str,
) -> Result<forkyard_core::MergeSource> {
    ensure!(
        common_dir(repository)? == common_dir(checkout)?,
        "Checkout does not belong to {}",
        repository.display()
    );
    ensure!(
        git(checkout, ["status", "--porcelain", "--untracked-files=all"])?
            .trim()
            .is_empty(),
        "Commit the intended changes in {} before queueing",
        checkout.display()
    );
    let commit = git(checkout, ["rev-parse", "--verify", "HEAD^{commit}"])?;
    let local = local_base_commit(repository, target)?;
    let destination = base_remote(repository, target, local.is_some())?;
    let (remote, local_branch, target) = match destination {
        Some(upstream) => (
            Some(upstream.name),
            local.is_some().then(|| target.to_owned()),
            upstream.branch,
        ),
        None => (None, None, target.to_owned()),
    };
    Ok(forkyard_core::MergeSource {
        repository: repository.to_owned(),
        remote,
        target,
        commit: commit.trim().to_owned(),
        local_branch,
    })
}

/// Keep the submitted object fetchable even if its original branch is amended or removed.
pub fn pin_merge_source(
    source: &forkyard_core::MergeSource,
    id: forkyard_core::IntegrationId,
) -> Result<()> {
    git(
        &source.repository,
        [
            "update-ref",
            &format!("refs/forkyard/merge-queue/{id}/{}", source.commit),
            &source.commit,
        ],
    )?;
    Ok(())
}

pub fn release_merge_source(
    source: &forkyard_core::MergeSource,
    id: forkyard_core::IntegrationId,
) -> Result<()> {
    git(
        &source.repository,
        [
            "update-ref",
            "-d",
            &format!("refs/forkyard/merge-queue/{id}/{}", source.commit),
            &source.commit,
        ],
    )?;
    Ok(())
}

/// True when `ancestor` is reachable from `descendant`. Unknown objects count as false.
pub fn is_ancestor(repository: &Path, ancestor: &str, descendant: &str) -> bool {
    git(
        repository,
        ["merge-base", "--is-ancestor", ancestor, descendant],
    )
    .is_ok()
}

/// Whether the submitted commit is on the registered repository's view of its target.
pub fn verify_merge_source(source: &forkyard_core::MergeSource) -> Result<()> {
    let target = if let Some(remote) = &source.remote {
        format!("refs/remotes/{remote}/{}", source.target)
    } else {
        format!("refs/heads/{}", source.target)
    };
    git(
        &source.repository,
        ["merge-base", "--is-ancestor", &source.commit, &target],
    )
    .with_context(|| {
        format!(
            "Verify that {} landed on {} in {}",
            source.commit,
            target,
            source.repository.display()
        )
    })?;
    Ok(())
}

pub fn changed_files(path: &Path) -> Result<String> {
    git(path, ["status", "--short"])
}

pub fn worktrees(repository: &Path) -> Result<String> {
    git(repository, ["worktree", "list", "--porcelain"])
}

pub fn diff_snapshot(path: &Path, base: Option<&str>) -> Result<String> {
    let diff = git(
        path,
        [
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            base.unwrap_or("HEAD"),
            "--",
        ],
    )?;
    let untracked = git(path, ["ls-files", "--others", "--exclude-standard"])?;
    if untracked.is_empty() {
        Ok(diff)
    } else {
        Ok(format!("{diff}\nUntracked files:\n{untracked}"))
    }
}

fn git<I, S>(path: &Path, args: I) -> Result<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    git_text(git_output(path, args)?)
}

fn git_output<I, S>(path: &Path, args: I) -> Result<Output>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    git_command(path)
        .args(args)
        .output()
        .context("Start Git. Is it installed and on PATH?")
}

fn git_command(path: &Path) -> Command {
    let mut command = Command::new("git");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    command
        .arg("-C")
        .arg(path)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("LC_ALL", "C");
    command
}

fn git_text(output: Output) -> Result<String> {
    ensure!(
        output.status.success(),
        "Git: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    String::from_utf8(output.stdout).context("Git returned a non-UTF-8 path or response")
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;
    use uuid::Uuid;

    fn fixture() -> TempDir {
        let directory = tempfile::tempdir().unwrap();
        // Spaces exercise argument handling throughout worktree creation.
        let root = directory.path().join("sample project");
        std::fs::create_dir(&root).unwrap();
        git(&root, ["init", "-b", "main"]).unwrap();
        git(&root, ["config", "user.name", "Forkyard test"]).unwrap();
        git(&root, ["config", "user.email", "forkyard@example.invalid"]).unwrap();
        git(&root, ["config", "commit.gpgsign", "false"]).unwrap();
        git(&root, ["config", "core.autocrlf", "false"]).unwrap();
        std::fs::write(root.join("app.txt"), "base\n").unwrap();
        git(&root, ["add", "app.txt"]).unwrap();
        git(&root, ["commit", "-m", "Initial"]).unwrap();
        directory
    }

    fn add_remote(fixture: &TempDir, name: &str) -> PathBuf {
        let repository = fixture.path().join("sample project");
        let remote = fixture.path().join(format!("remote {name}"));
        git(
            fixture.path(),
            [
                OsStr::new("clone"),
                repository.as_os_str(),
                remote.as_os_str(),
            ],
        )
        .unwrap();
        git(&remote, ["config", "user.name", "Forkyard test"]).unwrap();
        git(
            &remote,
            ["config", "user.email", "forkyard@example.invalid"],
        )
        .unwrap();
        git(&remote, ["config", "commit.gpgsign", "false"]).unwrap();
        git(
            &repository,
            [
                OsStr::new("remote"),
                OsStr::new("add"),
                OsStr::new(name),
                remote.as_os_str(),
            ],
        )
        .unwrap();
        remote
    }

    fn commit_file(repository: &Path, content: &str) -> String {
        std::fs::write(repository.join("app.txt"), content).unwrap();
        git(repository, ["commit", "-am", content]).unwrap();
        git(repository, ["rev-parse", "HEAD"])
            .unwrap()
            .trim()
            .to_owned()
    }

    fn fresh(root: &Path, repository: &Path) -> PathBuf {
        worktree_locations(root, &[repository]).remove(0)
    }

    fn provision(fixture: &TempDir, base: &str) -> Result<ManagedWorktree> {
        let repository = fixture.path().join("sample project");
        let location = fresh(&fixture.path().join("managed"), &repository);
        provision_worktree(&repository, base, &location, Uuid::new_v4())
    }

    #[test]
    fn overview_compares_live_session_tips_and_fetches_a_stale_base() {
        use forkyard_core::{Provider, SessionRole, Workspace};
        use overview::{Distance, Reference};

        let fixture = fixture();
        let repository = fixture.path().join("sample project");
        let remote = add_remote(&fixture, "upstream");
        git(&repository, ["fetch", "upstream"]).unwrap();
        let tree = provision(&fixture, "main").unwrap();
        git(&tree.path, ["switch", "-c", "topic"]).unwrap();
        commit_file(&tree.path, "topic");
        let latest = commit_file(&remote, "updated remote");
        let mut workspace = Workspace::default();
        let project = workspace
            .add_project("Sample", repository.clone(), "main")
            .unwrap();
        let shared = workspace
            .create_session(project, "Shared", "", Provider::Codex, SessionRole::Worker)
            .unwrap();
        let topic = workspace
            .create_session(project, "Topic", "", Provider::Codex, SessionRole::Worker)
            .unwrap();
        let topic_key = Reference::Session(topic, tree.path.canonicalize().unwrap());
        workspace.session_mut(topic).unwrap().worktree = Some(tree.clone());
        let cached = overview::scan(&workspace, &Default::default(), None, None);
        let group = &cached.repositories[0];
        assert_eq!(group.reference, Reference::Remote);
        assert_eq!(group.local_vs_remote, Some(Distance::default()));
        assert!(group.fetch_result.is_none());

        let fresh = overview::scan(&workspace, &Default::default(), Some(&group.id), None);
        let group = &fresh.repositories[0];
        assert!(group.fetch_result.as_ref().unwrap().is_ok());
        assert_eq!(
            group.local_vs_remote,
            Some(Distance {
                behind: 1,
                ahead: 0
            })
        );
        let row = group.rows.iter().find(|r| r.key == topic_key).unwrap();
        assert_eq!(row.branch, "topic");
        assert_eq!(
            row.distance,
            Some(Distance {
                behind: 1,
                ahead: 1
            })
        );
        assert_eq!(
            ref_commit(&repository, "HEAD").unwrap().unwrap(),
            tree.base_commit
        );
        assert_eq!(
            group
                .rows
                .iter()
                .find(|r| r.key == Reference::Remote)
                .unwrap()
                .commit
                .as_ref(),
            Some(&latest)
        );

        git(&tree.path, ["switch", "--detach"]).unwrap();
        let selected = [(group.id.clone(), topic_key.clone())].into();
        let compared = overview::scan(&workspace, &selected, None, None);
        let group = &compared.repositories[0];
        assert_eq!(group.reference, topic_key);
        assert_eq!(
            group
                .rows
                .iter()
                .find(|r| r.key == topic_key)
                .unwrap()
                .branch,
            "Detached HEAD"
        );
        let shared_key = Reference::Session(shared, repository.canonicalize().unwrap());
        assert_eq!(
            group
                .rows
                .iter()
                .find(|r| r.key == shared_key)
                .unwrap()
                .distance,
            Some(Distance {
                behind: 1,
                ahead: 0
            })
        );

        std::fs::rename(&remote, fixture.path().join("offline")).unwrap();
        let offline = overview::scan(&workspace, &selected, Some(&group.id), None);
        assert!(
            offline.repositories[0]
                .fetch_result
                .as_ref()
                .unwrap()
                .is_err()
        );
        assert_eq!(
            offline.repositories[0].local_vs_remote,
            group.local_vs_remote
        );
    }

    #[test]
    fn overview_lists_untracked_files_once_per_checkout_and_refreshes_after_staging() {
        use forkyard_core::{Provider, SessionRole, Workspace};
        use overview::Reference;

        let fixture = fixture();
        let root = fixture.path().join("sample project");
        add_remote(&fixture, "origin");
        let tree = provision(&fixture, "main").unwrap();
        let mut workspace = Workspace::default();
        let project = workspace
            .add_project("Sample", root.clone(), "main")
            .unwrap();
        for title in ["First", "Second"] {
            workspace
                .create_session(project, title, "", Provider::Codex, SessionRole::Worker)
                .unwrap();
        }
        let linked = workspace
            .create_session(project, "Linked", "", Provider::Codex, SessionRole::Worker)
            .unwrap();
        workspace.session_mut(linked).unwrap().worktree = Some(tree.clone());

        std::fs::write(root.join(".git/info/exclude"), "ignored*\n").unwrap();
        std::fs::write(root.join("ignored file"), "ignored").unwrap();
        std::fs::write(root.join("app.txt"), "tracked edit").unwrap();
        std::fs::create_dir(root.join("src")).unwrap();
        std::fs::write(root.join("src/new file"), "new").unwrap();
        std::fs::write(tree.path.join("first"), "").unwrap();
        std::fs::write(tree.path.join("second"), "").unwrap();
        git(&tree.path, ["switch", "--detach"]).unwrap();
        let result = overview::scan(&workspace, &Default::default(), None, None);
        let repo = &result.repositories[0];
        assert!(repo.issues.is_empty());
        assert_eq!(repo.untracked.len(), 2);
        assert_eq!(
            repo.untracked[&root.canonicalize().unwrap()].files,
            ["src/new file"]
        );
        let detached = &repo.untracked[&tree.path.canonicalize().unwrap()];
        assert!(detached.branch.is_none());
        assert_eq!(detached.files, ["first", "second"]);
        assert_eq!(repo.rows.len(), 5);
        for row in &repo.rows {
            let expected = match row.key {
                Reference::Remote => 0,
                Reference::Session(id, _) if id == linked => 2,
                _ => 1,
            };
            assert_eq!(repo.untracked_count(row), expected, "{}", row.title);
        }
        git(&root, ["add", "src/new file"]).unwrap();
        git(&root, ["switch", "-c", "other"]).unwrap();
        std::fs::write(root.join("other work"), "").unwrap();
        let result = overview::scan(&workspace, &Default::default(), None, None);
        let repo = &result.repositories[0];
        let local = repo
            .rows
            .iter()
            .find(|row| row.key == Reference::Local)
            .unwrap();
        assert_eq!(repo.untracked_count(local), 0);
        assert_eq!(
            repo.untracked[&root.canonicalize().unwrap()].files,
            ["other work"]
        );
        std::fs::remove_file(root.join("other work")).unwrap();
        git(&root, ["worktree", "add", "../base checkout", "main"]).unwrap();
        let base_checkout = fixture.path().join("base checkout");
        std::fs::write(base_checkout.join("base draft"), "").unwrap();
        let result = overview::scan(&workspace, &Default::default(), None, None);
        let repo = &result.repositories[0];
        assert_eq!(repo.untracked.len(), 2);
        assert_eq!(
            repo.untracked[&base_checkout.canonicalize().unwrap()].files,
            ["base draft"]
        );
        assert!(!repo.untracked.contains_key(&root.canonicalize().unwrap()));
    }

    #[test]
    fn overview_keeps_repositories_separate_and_reports_unavailable_folders() {
        use forkyard_core::{ProjectFolder, Provider, SessionRole, SessionStatus, Workspace};
        use overview::Reference;

        let first = fixture();
        let second = fixture();
        let root = first.path().join("sample project");
        let additional = second.path().join("sample project");
        let mut workspace = Workspace::default();
        let project = workspace
            .add_project("Sample", root.clone(), "main")
            .unwrap();
        workspace.projects[0]
            .additional_folders
            .push(ProjectFolder {
                path: additional,
                target_branch: Some("main".into()),
            });
        let mut create = |name| {
            workspace
                .create_session(project, name, "", Provider::Codex, SessionRole::Worker)
                .unwrap()
        };
        let both = create("Both");
        let archived = create("Archived");
        let missing = create("Missing");
        let preparing = create("Preparing");
        workspace.session_mut(archived).unwrap().status = SessionStatus::Archived;
        workspace.session_mut(missing).unwrap().working_directory =
            Some(first.path().join("absent"));
        workspace.session_mut(preparing).unwrap().status = SessionStatus::Provisioning;

        let result = overview::scan(&workspace, &Default::default(), None, None);
        assert_eq!(result.repositories.len(), 2);
        assert_eq!(result.unavailable.len(), 2);
        for group in &result.repositories {
            assert_eq!(group.reference, Reference::Local);
            assert!(group.remote.is_none());
            let ids: Vec<_> = group
                .rows
                .iter()
                .filter_map(|r| match r.key {
                    Reference::Session(id, _) => Some(id),
                    _ => None,
                })
                .collect();
            assert!(ids.contains(&both));
            assert!(!ids.contains(&archived) && !ids.contains(&preparing));
        }
    }

    #[test]
    fn overview_filters_projects_before_grouping_shared_repositories() {
        use forkyard_core::{ProjectFolder, Provider, SessionRole, Workspace};
        use overview::Reference;

        let first = fixture();
        let second = fixture();
        let root = first.path().join("sample project");
        let worktree = provision(&first, "main").unwrap();
        let mut workspace = Workspace::default();
        let active = workspace
            .add_project("Active", root.clone(), "main")
            .unwrap();
        let inactive = workspace
            .add_project("Inactive", second.path().join("sample project"), "main")
            .unwrap();
        workspace.projects[1].inactive = true;
        for path in [worktree.path, second.path().join("missing")] {
            workspace
                .add_folder(
                    inactive,
                    ProjectFolder {
                        path,
                        target_branch: Some("main".into()),
                    },
                )
                .unwrap();
        }
        let active_session = workspace
            .create_session(
                active,
                "Active session",
                "",
                Provider::Codex,
                SessionRole::Worker,
            )
            .unwrap();
        let inactive_session = workspace
            .create_session(
                inactive,
                "Inactive session",
                "",
                Provider::Codex,
                SessionRole::Worker,
            )
            .unwrap();
        let shared_id = common_dir(&root).unwrap();
        for (ids, show_active, show_inactive) in [
            (vec![active], true, false),
            (vec![inactive], false, true),
            (vec![active, inactive], true, true),
            (vec![], false, false),
        ] {
            let result = overview::scan(
                &workspace,
                &Default::default(),
                None,
                Some(&ids.into_iter().collect()),
            );
            assert_eq!(
                result.repositories.len(),
                usize::from(show_active || show_inactive) + usize::from(show_inactive)
            );
            assert_eq!(!result.unavailable.is_empty(), show_inactive);
            if let Some(shared) = result.repositories.iter().find(|r| r.id == shared_id) {
                assert_eq!(shared.inactive, !show_active);
                for (session, visible) in [
                    (active_session, show_active),
                    (inactive_session, show_inactive),
                ] {
                    assert_eq!(
                        shared
                            .rows
                            .iter()
                            .any(|r| matches!(r.key, Reference::Session(id, _) if id == session)),
                        visible
                    );
                }
            } else {
                assert!(!show_active && !show_inactive);
            }
            if show_inactive {
                assert!(
                    result
                        .repositories
                        .iter()
                        .find(|r| r.id != shared_id)
                        .unwrap()
                        .inactive
                );
            }
        }
    }

    #[test]
    fn branch_catalog_and_remote_bases_create_fresh_branches_without_switching_checkout() {
        let fixture = fixture();
        let repository = fixture.path().join("sample project");
        git(&repository, ["branch", "develop"]).unwrap();
        let remote = add_remote(&fixture, "origin");
        git(&remote, ["branch", "-m", "stable"]).unwrap();
        git(&repository, ["fetch", "origin"]).unwrap();
        git(
            &repository,
            [
                "symbolic-ref",
                "refs/remotes/origin/HEAD",
                "refs/remotes/origin/stable",
            ],
        )
        .unwrap();
        assert_eq!(
            branches(&repository).unwrap(),
            ["develop", "main", "origin/stable"]
        );
        let root = fixture.path().join("managed");
        let one = provision_worktree(
            &repository,
            "origin/stable",
            &fresh(&root, &repository),
            Uuid::new_v4(),
        )
        .unwrap();
        let two = provision_worktree(
            &repository,
            "origin/stable",
            &fresh(&root, &repository),
            Uuid::new_v4(),
        )
        .unwrap();
        assert_eq!(
            one.path.parent(),
            Some(root.join("sample-project").as_path())
        );
        assert_ne!(one.path, two.path);
        assert_ne!(one.branch, two.branch);
        assert_eq!(one.base_commit, two.base_commit);
        assert_eq!(
            git(&repository, ["branch", "--show-current"])
                .unwrap()
                .trim(),
            "main"
        );
        assert!(one.branch.starts_with("forkyard/"));
        for invalid in ["missing", "main~1", "main^{commit}", "--help", "main\n"] {
            let id = Uuid::new_v4();
            let location = fresh(&root, &repository);
            assert!(provision_worktree(&repository, invalid, &location, id).is_err());
            assert!(!location.exists());
            assert!(
                git(
                    &repository,
                    [
                        "show-ref",
                        "--verify",
                        &format!(
                            "refs/heads/forkyard/{}",
                            location.file_name().unwrap().to_str().unwrap()
                        )
                    ]
                )
                .is_err()
            );
        }
        let plain = tempfile::tempdir().unwrap();
        assert!(branches(plain.path()).unwrap().is_empty());
    }

    #[test]
    fn worktree_fetches_origin_and_preserves_diverged_local_commits_and_edits() {
        let fixture = fixture();
        let repository = fixture.path().join("sample project");
        let remote = add_remote(&fixture, "origin");
        git(&repository, ["fetch", "origin"]).unwrap();
        let local = commit_file(&repository, "local commit\n");
        let latest = commit_file(&remote, "latest remote\n");
        std::fs::write(repository.join("app.txt"), "unfinished\n").unwrap();
        let worktree = provision(&fixture, "main").unwrap();
        assert_eq!(worktree.base_commit, latest);
        assert_eq!(
            std::fs::read_to_string(worktree.path.join("app.txt")).unwrap(),
            "latest remote\n"
        );
        assert_eq!(
            ref_commit(&repository, "refs/heads/main").unwrap().unwrap(),
            local
        );
        assert_eq!(
            std::fs::read_to_string(repository.join("app.txt")).unwrap(),
            "unfinished\n"
        );
        assert_eq!(
            git(&repository, ["branch", "--show-current"])
                .unwrap()
                .trim(),
            "main"
        );
    }

    #[test]
    fn worktree_uses_configured_upstream_remote_and_branch() {
        let fixture = fixture();
        let repository = fixture.path().join("sample project");
        add_remote(&fixture, "origin");
        let upstream = add_remote(&fixture, "upstream");
        git(&upstream, ["branch", "-m", "release/stable"]).unwrap();
        let latest = commit_file(&upstream, "upstream commit\n");
        git(&repository, ["config", "branch.main.remote", "upstream"]).unwrap();
        git(
            &repository,
            ["config", "branch.main.merge", "refs/heads/release/stable"],
        )
        .unwrap();
        git(
            &repository,
            [
                "config",
                "remote.upstream.fetch",
                "+refs/heads/other:refs/remotes/upstream/other",
            ],
        )
        .unwrap();
        assert_eq!(provision(&fixture, "main").unwrap().base_commit, latest);
    }

    #[test]
    fn explicit_remote_base_is_fetched_even_before_it_is_in_the_catalog() {
        let fixture = fixture();
        let remote = add_remote(&fixture, "origin");
        git(&remote, ["switch", "-c", "feature/new"]).unwrap();
        let latest = commit_file(&remote, "new remote branch\n");
        assert_eq!(
            provision(&fixture, "origin/feature/new")
                .unwrap()
                .base_commit,
            latest
        );
        let newer = commit_file(&remote, "newer remote branch\n");
        assert_eq!(
            provision(&fixture, "origin/feature/new")
                .unwrap()
                .base_commit,
            newer
        );
    }

    #[test]
    fn sole_remote_and_unpublished_local_branches_are_supported() {
        let fixture = fixture();
        let repository = fixture.path().join("sample project");
        let remote = add_remote(&fixture, "upstream");
        let latest = commit_file(&remote, "latest upstream\n");
        assert_eq!(provision(&fixture, "main").unwrap().base_commit, latest);
        git(&repository, ["switch", "-c", "unpublished"]).unwrap();
        let local = commit_file(&repository, "local branch\n");
        assert_eq!(
            provision(&fixture, "unpublished").unwrap().base_commit,
            local
        );
        git(&repository, ["config", "branch.unpublished.remote", "."]).unwrap();
        git(
            &repository,
            ["config", "branch.unpublished.merge", "refs/heads/main"],
        )
        .unwrap();
        assert_eq!(
            provision(&fixture, "unpublished").unwrap().base_commit,
            local
        );
    }

    #[test]
    fn fetch_failure_does_not_create_a_worktree_or_use_cached_commits() {
        let fixture = fixture();
        let repository = fixture.path().join("sample project");
        let remote = add_remote(&fixture, "origin");
        git(&repository, ["fetch", "origin"]).unwrap();
        std::fs::rename(&remote, fixture.path().join("unavailable")).unwrap();
        let root = fixture.path().join("managed");
        for base in ["main", "origin/main"] {
            let session = Uuid::new_v4();
            let location = fresh(&root, &repository);
            let error = provision_worktree(&repository, base, &location, session).unwrap_err();
            assert!(format!("{error:#}").contains("Could not fetch the latest base"));
            assert!(!location.exists());
            assert!(
                ref_commit(
                    &repository,
                    &format!(
                        "refs/heads/forkyard/{}",
                        location.file_name().unwrap().to_str().unwrap()
                    )
                )
                .unwrap()
                .is_none()
            );
        }
    }

    #[test]
    fn deleted_upstream_is_not_replaced_with_a_stale_or_local_base() {
        let fixture = fixture();
        let repository = fixture.path().join("sample project");
        let remote = add_remote(&fixture, "origin");
        git(&repository, ["fetch", "origin"]).unwrap();
        git(&remote, ["branch", "-m", "replacement"]).unwrap();
        let error = provision(&fixture, "main").unwrap_err();
        assert!(format!("{error:#}").contains("Could not fetch the latest base"));
        assert!(provision(&fixture, "main").is_err());
        assert!(provision(&fixture, "origin/main").is_err());
        git(&repository, ["config", "branch.main.remote", "origin"]).unwrap();
        git(
            &repository,
            ["config", "branch.main.merge", "refs/heads/main"],
        )
        .unwrap();
        assert!(provision(&fixture, "main").is_err());
    }

    #[test]
    fn checkout_tracks_shared_linked_switched_and_detached_heads() {
        let fixture = fixture();
        let root = fixture.path().join("sample project");
        let shared = checkout(&root).unwrap().unwrap();
        assert_eq!(shared.branch, "main");
        assert!(!shared.linked_worktree);
        assert!(!shared.detached);
        let linked = fixture.path().join("linked checkout");
        git(
            &root,
            [
                OsStr::new("worktree"),
                OsStr::new("add"),
                OsStr::new("-b"),
                OsStr::new("feature/footer"),
                linked.as_os_str(),
            ],
        )
        .unwrap();
        let nested = linked.join("nested folder");
        std::fs::create_dir(&nested).unwrap();
        let status = checkout(&nested).unwrap().unwrap();
        assert_eq!(status.root, linked.canonicalize().unwrap());
        assert_eq!(status.branch, "feature/footer");
        assert!(status.linked_worktree);
        git(&linked, ["switch", "-c", "feature/renamed"]).unwrap();
        assert_eq!(
            checkout(&linked).unwrap().unwrap().branch,
            "feature/renamed"
        );
        git(&linked, ["checkout", "--detach"]).unwrap();
        let detached = checkout(&linked).unwrap().unwrap();
        assert!(detached.detached);
        assert!(detached.linked_worktree);
        assert_eq!(
            detached.branch,
            git(&linked, ["rev-parse", "--short", "HEAD"])
                .unwrap()
                .trim()
        );
        assert_eq!(checkout(&root).unwrap().unwrap(), shared);
    }

    #[test]
    fn checkout_detects_new_repositories_before_the_first_commit() {
        let folder = tempfile::tempdir().unwrap();
        assert!(checkout(folder.path()).unwrap().is_none());
        git(folder.path(), ["init", "-b", "main"]).unwrap();
        let status = checkout(folder.path()).unwrap().unwrap();
        assert_eq!(status.branch, "main");
        assert!(!status.detached);
        assert!(!status.linked_worktree);
        assert!(checkout(&folder.path().join("missing")).is_err());
    }

    #[test]
    fn worktree_uses_committed_base_and_leaves_local_edits_alone() {
        let fixture = fixture();
        let repository = Repository::discover(&fixture.path().join("sample project")).unwrap();
        std::fs::write(repository.root.join("app.txt"), "local unfinished work\n").unwrap();
        let worktree = provision_worktree(
            &repository.root,
            "main",
            &fresh(&fixture.path().join("managed worktrees"), &repository.root),
            Uuid::new_v4(),
        )
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(worktree.path.join("app.txt")).unwrap(),
            "base\n"
        );
        assert_eq!(
            std::fs::read_to_string(repository.root.join("app.txt")).unwrap(),
            "local unfinished work\n"
        );
        assert_eq!(worktree.base_commit, repository.head_commit);
        assert!(
            worktrees(&repository.root)
                .unwrap()
                .contains(&worktree.branch)
        );
        assert_eq!(
            git(&repository.root, ["branch", "--show-current"])
                .unwrap()
                .trim(),
            "main"
        );
    }

    #[test]
    fn existing_worktree_is_never_replaced_on_retry() {
        let fixture = fixture();
        let repository = Repository::discover(&fixture.path().join("sample project")).unwrap();
        let session = Uuid::new_v4();
        let location = fresh(&fixture.path().join("managed"), &repository.root);
        let worktree = provision_worktree(&repository.root, "main", &location, session).unwrap();
        std::fs::write(worktree.path.join("valuable.txt"), "keep me").unwrap();
        assert!(provision_worktree(&repository.root, "main", &location, session).is_err());
        assert!(worktree.path.join("valuable.txt").exists());
        assert!(Repository::discover(&worktree.path).is_err());
    }

    #[test]
    fn target_branch_must_be_local_or_already_fetched() {
        let fixture = fixture();
        let repository = fixture.path().join("sample project");
        let remote = add_remote(&fixture, "origin");
        git(&remote, ["branch", "published"]).unwrap();
        git(&remote, ["branch", "unfetched"]).unwrap();
        git(&repository, ["fetch", "origin", "published"]).unwrap();
        git(&repository, ["branch", "local-only"]).unwrap();
        for known in ["main", "local-only", "published", "origin/published"] {
            check_target_branch(&repository, known).unwrap();
        }
        for unknown in ["unfetched", "origin/unfetched", "missing", "bad name", ""] {
            assert!(
                check_target_branch(&repository, unknown).is_err(),
                "{unknown:?}"
            );
        }
        let message = format!(
            "{:#}",
            check_target_branch(&repository, "missing").unwrap_err()
        );
        assert!(message.contains("was not found"), "{message}");
        assert!(check_target_branch(fixture.path(), "main").is_err());
    }

    #[test]
    fn readable_branch_records_its_session() {
        let fixture = fixture();
        let repository = fixture.path().join("sample project");
        let location = fresh(&fixture.path().join("managed"), &repository);
        let session = Uuid::new_v4();
        let tree = provision_worktree(&repository, "main", &location, session).unwrap();
        let name = location.file_name().unwrap().to_str().unwrap();
        assert_eq!(tree.branch, format!("forkyard/{name}"));
        assert_eq!(branch_session(&tree.path, &tree.branch), Some(session));
        assert_eq!(branch_session(&repository, &tree.branch), Some(session));
        assert_eq!(branch_session(&repository, "main"), None);
        assert_eq!(
            branch_session(&repository, &format!("forkyard/{session}")),
            Some(session)
        );
        // A taken branch name is never reused for a new folder.
        std::fs::remove_dir_all(&tree.path).unwrap();
        git(&repository, ["worktree", "prune"]).unwrap();
        assert!(provision_worktree(&repository, "main", &location, Uuid::new_v4()).is_err());
    }

    #[test]
    fn a_branch_made_before_the_rename_still_names_its_session() {
        let fixture = fixture();
        let repository = fixture.path().join("sample project");
        let session = Uuid::new_v4();
        let branch = "agency/quiet-river-stone";
        git(&repository, ["branch", branch]).unwrap();
        let key = format!("branch.{branch}.agencySession");
        git(&repository, ["config", &key, &session.to_string()]).unwrap();
        assert_eq!(session_branch_name(branch), Some("quiet-river-stone"));
        assert_eq!(branch_session(&repository, branch), Some(session));
        assert_eq!(
            branch_session(&repository, &format!("agency/{session}")),
            Some(session)
        );
        assert_eq!(session_branch_name("feature/agency"), None);
    }
}
