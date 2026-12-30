//! Inventory and asynchronous cleanup of Forkyard-owned worktrees.
mod deletion;
use crate::controller::Controller;
use anyhow::{Context, Result, ensure};
pub(crate) use deletion::{
    preview_project_deletion, preview_session_deletion, queue_deleted_worktrees,
};
use forkyard_core::{
    ManagedWorktree, ProjectFolder, Provider, SessionId, SessionRole, SessionStatus, Workspace,
};
use forkyard_git::worktree_cleanup as git;
use forkyard_protocol::backend::worktrees::{
    DeletionPreview, Entry, Inventory, WorktreeDisposition, WorktreeRef,
};
use std::{
    collections::{BTreeMap, HashSet, VecDeque},
    path::{Component, Path, PathBuf},
    sync::mpsc,
};

pub(crate) struct Cleanup {
    pub paths: Vec<PathBuf>,
    kind: CleanupKind,
    receiver: mpsc::Receiver<Result<()>>,
}

#[derive(Clone, Copy)]
enum CleanupKind {
    Archive(SessionId),
    Delete(SessionId),
    Manual { delete_ignored: bool },
}

impl CleanupKind {
    fn session(self) -> Option<SessionId> {
        match self {
            Self::Archive(id) | Self::Delete(id) => Some(id),
            Self::Manual { .. } => None,
        }
    }
}

pub(crate) struct BulkScan {
    session: SessionId,
    receiver: mpsc::Receiver<Inventory>,
}

/// Checkouts the user chose to remove in Settings while another cleanup was
/// running, and what went wrong since they began asking.
#[derive(Default)]
pub(crate) struct ManualRemovals {
    waiting: VecDeque<(PathBuf, bool)>,
    failures: Vec<String>,
}

/// Reserve just the cleanup targets, not the repository roots granted for Git
/// metadata. This also prevents a restored session racing an agent's removal.
pub(crate) fn bulk_references_changed(previous: &Workspace, next: &Workspace) -> bool {
    if !next.sessions.iter().any(|s| s.bulk_worktree_cleanup) {
        return false;
    }
    // Runtime messages and status updates must not perform filesystem scans.
    fn references(workspace: &Workspace) -> (Vec<PathBuf>, Vec<(SessionId, bool)>) {
        let mut paths = workspace
            .projects
            .iter()
            .flat_map(|p| p.folders().into_iter().map(|f| f.path))
            .collect::<Vec<_>>();
        for session in &workspace.sessions {
            if session.bulk_worktree_cleanup {
                paths.extend(session.worktree_cleanup_paths.clone());
            } else if !session.is_archived() {
                paths.extend(workspace.working_folders(session.id).unwrap_or_default());
                paths.extend(session.worktree.iter().map(|w| w.path.clone()));
                paths.extend(
                    session
                        .additional_worktrees
                        .iter()
                        .map(|w| w.worktree.path.clone()),
                );
            }
        }
        let lifecycle = workspace
            .sessions
            .iter()
            .filter(|s| s.bulk_worktree_cleanup)
            .map(|s| (s.id, s.is_archived()))
            .collect();
        (paths, lifecycle)
    }
    references(previous) != references(next)
}

pub(crate) fn check_bulk_reservations(
    workspace: &Workspace,
    live: &HashSet<SessionId>,
) -> Result<()> {
    let paths = workspace
        .sessions
        .iter()
        .filter(|s| s.bulk_worktree_cleanup && (!s.is_archived() || live.contains(&s.id)))
        .flat_map(|s| s.worktree_cleanup_paths.iter().cloned())
        .collect::<Vec<_>>();
    if paths.is_empty() {
        return Ok(());
    }
    let mut others = workspace.clone();
    others.sessions.retain(|s| !s.bulk_worktree_cleanup);
    check_references(&others, &paths)
        .context("Archive the bulk cleanup session before using one of its worktrees")
}

fn bulk_candidate(
    workspace: &Workspace,
    root: &Path,
    live: &HashSet<SessionId>,
    entry: &Entry,
) -> bool {
    (entry.archived || entry.orphaned)
        && entry.path.is_dir()
        && managed_path(root, &normalized(&entry.path)).is_some()
        && check_references(workspace, std::slice::from_ref(&entry.path)).is_ok()
        && check_live_references(workspace, live, &entry.path).is_ok()
        && managed_id(workspace, root, &entry.path).map_or(true, |id| !live.contains(&id))
}

fn normalized(path: &Path) -> PathBuf {
    git::resolved_path(path)
}

/// The data folder whose `worktrees` holds `path`. That is this workspace's,
/// unless the checkout was made before the app was renamed and stayed in the
/// data folder it was made in.
fn home_of(root: &Path, path: &Path) -> PathBuf {
    forkyard_core::previous_install::data_root(root)
        .filter(|previous| {
            path.starts_with(previous.join("worktrees"))
                || path.starts_with(normalized(previous).join("worktrees"))
        })
        .unwrap_or_else(|| root.to_path_buf())
}

/// Where `path` is inside a managed `worktrees` folder, if it is in one.
fn managed_path(root: &Path, path: &Path) -> Option<PathBuf> {
    let home = home_of(root, path);
    path.strip_prefix(home.join("worktrees"))
        .or_else(|_| path.strip_prefix(normalized(&home).join("worktrees")))
        .ok()
        .map(Path::to_path_buf)
}
fn overlaps(a: &Path, b: &Path) -> bool {
    let (a, b) = (normalized(a), normalized(b));
    a.starts_with(&b) || b.starts_with(&a)
}

fn check_live_references(
    workspace: &Workspace,
    live: &HashSet<SessionId>,
    path: &Path,
) -> Result<()> {
    for id in live {
        if workspace.session(*id).is_ok() {
            ensure!(
                !workspace
                    .working_folders(*id)?
                    .iter()
                    .any(|folder| overlaps(folder, path)),
                "An agent or terminal is still using this worktree"
            );
        }
    }
    Ok(())
}

/// The session that owns a checkout in Forkyard's managed worktree folder.
fn managed_id(workspace: &Workspace, root: &Path, path: &Path) -> Result<SessionId> {
    owner(workspace, root, path, None)
}

fn owner(
    workspace: &Workspace,
    root: &Path,
    path: &Path,
    branch: Option<&str>,
) -> Result<SessionId> {
    if let Some(id) = managed_layout(root, path)? {
        return Ok(id);
    }
    if let Some(id) = recorded_owner(workspace, path) {
        return Ok(id);
    }
    // Provisioning can stop after Git creates the worktree but before Forkyard
    // records it. The session branch still names the owner.
    let branch = match branch {
        Some(branch) => branch.to_owned(),
        None => forkyard_git::checkout(path)
            .ok()
            .flatten()
            .map(|c| c.branch)
            .unwrap_or_default(),
    };
    forkyard_git::branch_session(path, &branch)
        .context("This worktree does not belong to a Forkyard session")
}

/// Whether a checkout's branch is one Forkyard created for this session.
fn session_branch(workspace: &Workspace, id: SessionId, path: &Path, branch: &str) -> bool {
    let recorded = workspace
        .sessions
        .iter()
        .filter(|s| s.id == id)
        .flat_map(|s| {
            s.worktree
                .iter()
                .chain(s.additional_worktrees.iter().map(|w| &w.worktree))
        })
        .chain(
            workspace
                .deleted_session_worktrees
                .get(&id)
                .into_iter()
                .flatten()
                .map(|t| &t.worktree),
        )
        .any(|tree| tree.branch == branch);
    let name = forkyard_git::session_branch_name(branch);
    recorded
        || name == Some(id.to_string().as_str())
        || (name.is_some() && forkyard_git::branch_session(path, branch) == Some(id))
}

fn recorded_owner(workspace: &Workspace, path: &Path) -> Option<SessionId> {
    let records = || {
        workspace
            .sessions
            .iter()
            .flat_map(|s| {
                s.worktree
                    .iter()
                    .chain(s.additional_worktrees.iter().map(|w| &w.worktree))
                    .map(|w| (s.id, &w.path))
            })
            .chain(
                workspace
                    .deleted_session_worktrees
                    .iter()
                    .flat_map(|(id, trees)| trees.iter().map(|t| (*id, &t.worktree.path))),
            )
    };
    records()
        .find(|(_, p)| *p == path)
        .map(|(id, _)| id)
        .or_else(|| {
            let path = normalized(path);
            records()
                .find(|(_, p)| normalized(p) == path)
                .map(|(id, _)| id)
        })
}

/// Accept only Forkyard's layouts, never arbitrary user folders. Older layouts
/// name the session in the path; readable ones (`<repository>/<name>`) return
/// `None` and are owned through Forkyard's records or the session branch.
fn managed_layout(root: &Path, path: &Path) -> Result<Option<SessionId>> {
    let root = &home_of(root, path);
    let relative = path
        .strip_prefix(root.join("worktrees"))
        .or_else(|_| path.strip_prefix(normalized(root).join("worktrees")))
        .context("This folder is outside Forkyard's managed worktrees")?;
    let parts = relative
        .components()
        .map(|c| match c {
            Component::Normal(p) => p.to_str().context("Invalid worktree path"),
            _ => anyhow::bail!("Invalid worktree path"),
        })
        .collect::<Result<Vec<_>>>()?;
    let uuid = |part: &str| part.parse::<uuid::Uuid>().is_ok();
    let id = match parts.as_slice() {
        [index, project, session] if index.parse::<usize>().is_ok() && uuid(project) => {
            Some(session.parse().context("Invalid worktree session")?)
        }
        // Older Forkyard checkouts.
        [project, session] if uuid(project) && uuid(session) => Some(session.parse()?),
        [repository, name]
            if !repository.starts_with('.') && !name.starts_with('.') && !uuid(name) =>
        {
            None
        }
        _ if relative.components().any(|p| p.as_os_str() == ".forkyard") => anyhow::bail!(
            "Belongs to a separate Preview workspace — review it there before cleanup"
        ),
        _ => anyhow::bail!("This folder does not match Forkyard's worktree layout"),
    };
    let mut current = root.join("worktrees");
    // Reject redirection through symlinks, including missing descendant paths.
    for part in std::iter::once(None).chain(relative.components().map(Some)) {
        if let Some(part) = part {
            current.push(part);
        }
        match std::fs::symlink_metadata(&current) {
            Ok(meta) => ensure!(
                !meta.file_type().is_symlink(),
                "Worktree path contains a symbolic link"
            ),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(id)
}

pub(crate) fn check_references(workspace: &Workspace, paths: &[PathBuf]) -> Result<()> {
    for path in paths {
        for project in &workspace.projects {
            ensure!(
                !project.folders().iter().any(|f| overlaps(&f.path, path)),
                "This checkout is registered as a project folder"
            );
        }
        for session in workspace.sessions.iter().filter(|s| !s.is_archived()) {
            let mut folders = workspace.working_folders(session.id)?;
            folders.extend(session.worktree.iter().map(|w| w.path.clone()));
            folders.extend(
                session
                    .additional_worktrees
                    .iter()
                    .map(|w| w.worktree.path.clone()),
            );
            ensure!(
                !folders.iter().any(|folder| overlaps(folder, path)),
                "In use by session: {}",
                session.title
            );
        }
    }
    Ok(())
}

fn session_worktrees(
    workspace: &Workspace,
    id: SessionId,
) -> Result<Vec<(PathBuf, ManagedWorktree)>> {
    let session = workspace.session(id)?;
    let project = workspace
        .projects
        .iter()
        .find(|p| p.id == session.project_id)
        .context("Project not found")?;
    let mut trees = vec![];
    if let Some(tree) = &session.worktree {
        let repository = session
            .folders
            .first()
            .map(|f| &f.path)
            .unwrap_or(&project.repository);
        trees.push((repository.clone(), tree.clone()));
    }
    trees.extend(
        session
            .additional_worktrees
            .iter()
            .map(|w| (w.repository.clone(), w.worktree.clone())),
    );
    Ok(trees)
}

/// Scan each repository once. Its label is a fallback for orphaned worktrees.
fn repositories(workspace: &Workspace) -> BTreeMap<PathBuf, String> {
    let mut repositories = BTreeMap::new();
    for project in &workspace.projects {
        for folder in project.folders() {
            if folder.target_branch.is_some() {
                repositories
                    .entry(folder.path)
                    .and_modify(|name| *name = "Shared repository".to_owned())
                    .or_insert_with(|| project.name.clone());
            }
        }
    }
    for session in &workspace.sessions {
        if let Ok(trees) = session_worktrees(workspace, session.id) {
            for (repo, _) in trees {
                repositories
                    .entry(repo)
                    .or_insert_with(|| "Session repository".into());
            }
        }
    }
    repositories
}

/// What Forkyard's records say about one managed checkout. Its files are not
/// read here: `inspection_pending` says they still have to be.
fn entry(
    workspace: &Workspace,
    root: &Path,
    live: &HashSet<SessionId>,
    repository: &Path,
    project: &str,
    tree: &git::Worktree,
) -> Entry {
    let owner = owner(workspace, root, &tree.path, tree.branch.as_deref());
    let session = owner
        .as_ref()
        .ok()
        .and_then(|id| workspace.session(*id).ok());
    let branch = tree
        .branch
        .clone()
        .unwrap_or_else(|| "Detached HEAD".into());
    let check = || -> Result<()> {
        let id = *owner.as_ref().map_err(|e| anyhow::anyhow!("{e:#}"))?;
        ensure!(
            session_branch(workspace, id, &tree.path, &branch),
            "This branch is not the session's managed branch"
        );
        ensure!(
            !live.contains(&id),
            "An agent or terminal is still using this worktree"
        );
        ensure!(
            session.is_none_or(|s| s.is_archived()),
            "This session is still active"
        );
        Ok(())
    };
    let blocked = check().err().map(|error| format!("{error:#}"));
    let preview = managed_path(root, &tree.path)
        .is_some_and(|relative| relative.components().any(|c| c.as_os_str() == ".forkyard"));
    Entry {
        repository: repository.to_path_buf(),
        path: tree.path.clone(),
        project: session
            .and_then(|s| workspace.projects.iter().find(|p| p.id == s.project_id))
            .map_or_else(|| project.to_owned(), |p| p.name.clone()),
        session: session.map(|s| s.title.clone()),
        branch,
        archived: session.is_some_and(|s| s.is_archived()),
        orphaned: session.is_none(),
        inspection_pending: blocked.is_none(),
        blocked,
        ignored_paths: vec![],
        preview,
    }
}

/// Managed worktrees with the registrations they were read from, which the
/// checks of their files then reuse.
struct Listing {
    inventory: Inventory,
    registries: BTreeMap<PathBuf, git::Registry>,
}

/// List the managed worktrees of `repositories`: all of them, or only the
/// `wanted` paths.
fn listing(
    workspace: &Workspace,
    root: &Path,
    live: &HashSet<SessionId>,
    repositories: BTreeMap<PathBuf, String>,
    wanted: Option<&HashSet<PathBuf>>,
) -> Listing {
    let mut inventory = Inventory::default();
    let mut registries = BTreeMap::new();
    let mut seen = HashSet::new();
    for (repository, project) in repositories {
        let registry = match git::Registry::read(&repository) {
            Ok(registry) => registry,
            Err(error) => {
                inventory
                    .errors
                    .push(format!("{}: {error:#}", repository.display()));
                continue;
            }
        };
        for tree in registry.worktrees() {
            if managed_path(root, &tree.path).is_none() {
                continue;
            }
            let path = normalized(&tree.path);
            if wanted.is_some_and(|wanted| !wanted.contains(&path)) || !seen.insert(path) {
                continue;
            }
            inventory
                .entries
                .push(entry(workspace, root, live, &repository, &project, tree));
        }
        registries.insert(repository, registry);
    }
    inventory.entries.sort_by(|a, b| {
        (!a.orphaned, !a.archived, &a.project, &a.path).cmp(&(
            !b.orphaned,
            !b.archived,
            &b.project,
            &b.path,
        ))
    });
    Listing {
        inventory,
        registries,
    }
}

pub fn list(workspace: &Workspace, root: &Path, live: &HashSet<SessionId>) -> Inventory {
    listing(workspace, root, live, repositories(workspace), None).inventory
}

fn inspect_entry(
    workspace: &Workspace,
    live: &HashSet<SessionId>,
    registries: &BTreeMap<PathBuf, git::Registry>,
    entry: &Entry,
) -> Result<(Option<String>, Vec<String>)> {
    check_references(workspace, std::slice::from_ref(&entry.path))?;
    check_live_references(workspace, live, &entry.path)?;
    let registry = registries
        .get(&entry.repository)
        .context("Could not verify this worktree's repository registration")?;
    if let Some(reason) = git::inspect_registered(registry, &entry.path, &entry.branch)? {
        return Ok((Some(reason), vec![]));
    }
    let paths = git::ignored_paths(&entry.path).context("Cannot inspect local files")?;
    Ok((None, paths))
}

/// Read the files of every listed worktree that nothing else already blocks.
fn inspect_pending(
    workspace: &Workspace,
    live: &HashSet<SessionId>,
    mut listing: Listing,
) -> Inventory {
    let registries = &listing.registries;
    let mut candidates: Vec<_> = listing
        .inventory
        .entries
        .iter_mut()
        .filter(|e| e.inspection_pending)
        .collect();
    // Bound concurrent Git processes and filesystem walks across large workspaces.
    let chunk_size = candidates.len().div_ceil(4).max(1);
    std::thread::scope(|scope| {
        for chunk in candidates.chunks_mut(chunk_size) {
            scope.spawn(move || {
                for entry in chunk {
                    (entry.blocked, entry.ignored_paths) =
                        inspect_entry(workspace, live, registries, entry)
                            .unwrap_or_else(|error| (Some(format!("{error:#}")), vec![]));
                    entry.inspection_pending = false;
                }
            });
        }
    });
    listing.inventory
}

pub fn scan(workspace: &Workspace, root: &Path, live: &HashSet<SessionId>) -> Inventory {
    let listing = listing(workspace, root, live, repositories(workspace), None);
    inspect_pending(workspace, live, listing)
}

/// Check only the worktrees a viewer names, so that it can fill in a long list
/// a few rows at a time and look again at one it asked to remove. One that its
/// repository no longer registers is left out of the answer.
pub fn inspect(
    workspace: &Workspace,
    root: &Path,
    live: &HashSet<SessionId>,
    worktrees: &[WorktreeRef],
) -> Inventory {
    let mut repositories = repositories(workspace);
    repositories.retain(|repository, _| worktrees.iter().any(|w| w.repository == *repository));
    let wanted = worktrees.iter().map(|w| normalized(&w.path)).collect();
    let listing = listing(workspace, root, live, repositories, Some(&wanted));
    inspect_pending(workspace, live, listing)
}

fn clean(
    workspace: &Workspace,
    root: &Path,
    live: &HashSet<SessionId>,
    paths: &[PathBuf],
    kind: CleanupKind,
) -> Result<()> {
    if let CleanupKind::Delete(id) = kind {
        let [path] = paths else {
            anyhow::bail!("Expected one deleted worktree")
        };
        let tree = workspace
            .deleted_session_worktrees
            .get(&id)
            .into_iter()
            .flatten()
            .find(|t| t.worktree.path == *path)
            .context("Missing deleted worktree identity")?;
        // A successful Git removal can precede a crash before its receipt is saved.
        if !deletion::worktree_present(root, id, &tree.repository, &tree.worktree)? {
            return Ok(());
        }
        if tree.discard_local_files {
            return git::remove_with_local_files(&tree.repository, path, &tree.worktree.branch);
        }
        return git::remove(&tree.repository, path, &tree.worktree.branch, false);
    }
    let delete_ignored = matches!(
        kind,
        CleanupKind::Manual {
            delete_ignored: true
        }
    );
    // Find these checkouts in their repositories. No other worktree's files
    // are read: removing one must not wait on a scan of them all.
    let wanted = paths.iter().map(|path| normalized(path)).collect();
    let inventory = listing(
        workspace,
        root,
        live,
        repositories(workspace),
        Some(&wanted),
    )
    .inventory;
    let mut failures = vec![];
    for path in paths {
        let result = (|| {
            managed_id(workspace, root, path)?;
            let entry = inventory
                .entries
                .iter()
                .find(|e| normalized(&e.path) == normalized(path));
            // A repeated archive cleanup can follow a successful removal whose
            // acknowledgement was interrupted by a backend restart.
            if !path.exists() && entry.is_none() && inventory.errors.is_empty() {
                return Ok(());
            }
            let entry =
                entry.context("Could not verify this worktree's repository registration")?;
            if let Some(reason) = &entry.blocked {
                anyhow::bail!("{reason}");
            }
            check_references(workspace, std::slice::from_ref(&entry.path))?;
            check_live_references(workspace, live, &entry.path)?;
            // Removal reads the checkout's files itself, just before it acts.
            git::remove(&entry.repository, path, &entry.branch, delete_ignored)
        })();
        if let Err(error) = result {
            failures.push(format!("{}: {error:#}", path.display()));
        }
    }
    ensure!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}

impl Controller {
    pub fn cleanup_worktrees_with_ai(&mut self, provider: Provider) -> Result<SessionId> {
        if let Some(session) = self
            .workspace
            .sessions
            .iter()
            .find(|s| s.bulk_worktree_cleanup && !s.is_archived())
        {
            // Reopening is deliberately idempotent: never start a second agent
            // on the same cleanup batch or silently replace its permissions.
            return Ok(session.id);
        }
        ensure!(
            self.bulk_worktree_scan.is_none(),
            "A cleanup scan is still finishing"
        );
        ensure!(
            self.worktree_cleanup.is_none() && self.workspace.pending_worktree_cleanup.is_empty(),
            "Wait for the current worktree cleanup to finish"
        );
        let home = self.data_root.join("maintenance");
        std::fs::create_dir_all(&home)?;
        let id = self.commit(|state| {
            let project = match state.projects.iter().find(|p| p.miscellaneous) {
                Some(project) => project.id,
                None => {
                    let id = state.add_project("Miscellaneous", home.clone(), String::new())?;
                    state.projects.iter_mut().find(|p| p.id == id).unwrap().miscellaneous = true;
                    id
                }
            };
            let id = state.create_session(project, "Worktree cleanup", "Clean up the unused worktrees listed in worktrees.json. Assess them together, remove safe disposable worktrees, and ask one batch of questions about anything that needs my decision.", provider, SessionRole::Worker)?;
            let session = state.session_mut(id)?;
            session.worktree_review = true;
            session.bulk_worktree_cleanup = true;
            session.status = SessionStatus::Provisioning;
            session.working_directory = Some(home.join(id.to_string()));
            session.folders = vec![ProjectFolder { path: home.join(id.to_string()), target_branch: None }];
            Ok(id)
        })?;
        let workspace = self.workspace.clone();
        let root = self.data_root.clone();
        let live = self.live_worktree_sessions();
        let wake = self.wake.clone();
        let (send, receiver) = mpsc::channel();
        match std::thread::Builder::new()
            .name("forkyard-bulk-worktree-scan".into())
            .spawn(move || {
                let mut inventory = scan(&workspace, &root, &live);
                inventory
                    .entries
                    .retain(|entry| bulk_candidate(&workspace, &root, &live, entry));
                let _ = send.send(inventory);
                wake();
            }) {
            Ok(_) => {
                self.bulk_worktree_scan = Some(BulkScan {
                    session: id,
                    receiver,
                })
            }
            Err(error) => self.fail(id, &error.into()),
        }
        Ok(id)
    }

    fn prepare_bulk_worktree_session(
        &mut self,
        id: SessionId,
        mut inventory: Inventory,
    ) -> Result<()> {
        ensure!(
            self.workspace.session(id)?.status == SessionStatus::Provisioning,
            "Cleanup setup was cancelled"
        );
        let live = self.live_worktree_sessions();
        // Revalidate against current state after the background Git scan.
        inventory.entries.retain(|entry| {
            bulk_candidate(&self.workspace, &self.data_root, &live, entry)
                && self.worktree_cleanup.as_ref().is_none_or(|cleanup| {
                    !cleanup.paths.iter().any(|path| overlaps(path, &entry.path))
                })
        });
        ensure!(
            !inventory.entries.is_empty(),
            "No unused worktrees are available for cleanup. {}",
            inventory.errors.join("; ")
        );
        let cwd = self.workspace.working_folders(id)?[0].clone();
        std::fs::create_dir_all(&cwd)?;
        std::fs::write(
            cwd.join("worktrees.json"),
            serde_json::to_vec_pretty(&inventory)?,
        )?;
        let mut folders = vec![ProjectFolder {
            path: cwd,
            target_branch: None,
        }];
        let mut seen = HashSet::new();
        for entry in &inventory.entries {
            for path in [&entry.path, &entry.repository] {
                let path = normalized(path);
                if seen.insert(path.clone()) {
                    folders.push(ProjectFolder {
                        path,
                        target_branch: None,
                    });
                }
            }
        }
        self.commit(|state| {
            let session = state.session_mut(id)?;
            session.folders = folders;
            session.worktree_cleanup_paths = inventory
                .entries
                .into_iter()
                .map(|e| normalized(&e.path))
                .collect();
            session.status = SessionStatus::Idle;
            Ok(())
        })
    }

    pub(crate) fn poll_bulk_worktree_scan(&mut self) {
        let Some(scan) = &self.bulk_worktree_scan else {
            return;
        };
        let result = match scan.receiver.try_recv() {
            Ok(inventory) => Ok(inventory),
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => Err(anyhow::anyhow!(
                "Worktree scan stopped. Archive this cleanup session and retry from Settings."
            )),
        };
        let id = scan.session;
        self.bulk_worktree_scan = None;
        if !self
            .workspace
            .session(id)
            .is_ok_and(|s| s.status == SessionStatus::Provisioning)
        {
            return;
        }
        if let Err(error) = result
            .and_then(|inventory| self.prepare_bulk_worktree_session(id, inventory))
            .and_then(|()| self.start_session(id))
        {
            self.fail(id, &error);
        }
    }

    fn prepare_worktree_review(
        &mut self,
        path: &Path,
        repository: &Path,
        provider: Provider,
    ) -> Result<SessionId> {
        let path = normalized(path);
        ensure!(
            managed_path(&self.data_root, &path).is_some(),
            "Choose a worktree in this Forkyard workspace"
        );
        ensure!(path.is_dir(), "The worktree no longer exists");
        if let Some(session) = self.workspace.sessions.iter().find(|s| {
            s.worktree_review
                && !s.is_archived()
                && s.working_directory
                    .as_ref()
                    .is_some_and(|p| normalized(p) == path)
        }) {
            return Ok(session.id);
        }
        check_references(&self.workspace, std::slice::from_ref(&path))?;
        if let Ok(id) = managed_id(&self.workspace, &self.data_root, &path) {
            ensure!(
                !self.live_worktree_sessions().contains(&id),
                "This worktree's terminals are still stopping"
            );
        }
        let project = self
            .workspace
            .projects
            .iter()
            .find(|p| {
                p.folders()
                    .iter()
                    .any(|f| normalized(&f.path) == normalized(repository))
            })
            .context("The worktree's repository is no longer a registered project")?
            .id;
        ensure!(
            git::list(repository)?
                .iter()
                .any(|t| normalized(&t.path) == path),
            "This worktree is no longer registered with its repository"
        );
        let checkout =
            forkyard_git::checkout(&path)?.context("The worktree is no longer a Git checkout")?;
        ensure!(
            checkout.linked_worktree && checkout.root == path,
            "Choose a linked worktree, not a project folder"
        );
        let prompt = format!(
            "Help me review this unused worktree before cleanup.\nWorktree: {}\nRepository: {}\n\nInspect Git status and ignored file paths, identify generated files versus local data worth preserving, and explain any branch, lock, or nested Preview workspace issue. Ignored does not mean disposable: databases, uploads, credentials, and Preview sessions may need to be kept. For a nested Preview, first identify its owning workspace and live processes. Give me a concise recommendation and ask before changing anything. Do not print secret file contents. Do not remove this checkout yourself. When we are done, I can archive this review session and return to Settings > Worktrees.",
            path.display(),
            repository.display()
        );
        self.commit(|state| {
            let id = state.create_session(
                project,
                "Worktree review",
                prompt,
                provider,
                SessionRole::Worker,
            )?;
            let session = state.session_mut(id)?;
            session.worktree_review = true;
            session.working_directory = Some(path.clone());
            session.folders = vec![ProjectFolder {
                path,
                target_branch: None,
            }];
            session.status = SessionStatus::Idle;
            Ok(id)
        })
    }

    pub fn review_worktree(
        &mut self,
        path: &Path,
        repository: &Path,
        provider: Provider,
    ) -> Result<SessionId> {
        let id = self.prepare_worktree_review(path, repository, provider)?;
        if !self.runtime.is_running(id)
            && let Err(error) = self.start_session(id)
        {
            self.fail(id, &error);
        }
        Ok(id)
    }

    pub(crate) fn live_worktree_sessions(&self) -> HashSet<SessionId> {
        self.runtime
            .consoles
            .iter()
            .chain(self.runtime.shells.iter())
            .filter(|(_, console)| console.is_alive())
            .map(|(id, _)| self.workspace.terminal_owner(*id))
            .chain(
                self.workspace
                    .sessions
                    .iter()
                    .filter(|s| self.runtime.is_running(s.id))
                    .map(|s| s.id),
            )
            .collect()
    }
    /// Whether these checkouts may be cleaned up as things stand, with the
    /// sessions that are still running.
    fn check_worktree_cleanup(
        &self,
        paths: &[PathBuf],
        kind: CleanupKind,
    ) -> Result<HashSet<SessionId>> {
        check_references(&self.workspace, paths)?;
        let live = self.live_worktree_sessions();
        for path in paths {
            check_live_references(&self.workspace, &live, path)?;
            let id = managed_id(&self.workspace, &self.data_root, path)?;
            ensure!(
                kind.session().is_none_or(|owner| owner == id),
                "Worktree belongs to a different session"
            );
            ensure!(
                !live.contains(&id),
                "This session's terminals are still stopping"
            );
            ensure!(
                !self.workspace.session(id).is_ok_and(|s| !s.is_archived()),
                "Archive this session before removing its worktree"
            );
        }
        Ok(live)
    }
    fn start_worktree_cleanup(&mut self, paths: Vec<PathBuf>, kind: CleanupKind) -> Result<()> {
        ensure!(
            self.worktree_cleanup.is_none(),
            "Another worktree cleanup is in progress"
        );
        let live = self.check_worktree_cleanup(&paths, kind)?;
        let workspace = self.workspace.clone();
        let root = self.data_root.clone();
        let worker_paths = paths.clone();
        let (sender, receiver) = mpsc::channel();
        let wake = self.wake.clone();
        std::thread::Builder::new()
            .name("forkyard-worktree-cleanup".into())
            .spawn(move || {
                let _ = sender.send(clean(&workspace, &root, &live, &worker_paths, kind));
                wake();
            })?;
        self.worktree_cleanup = Some(Cleanup {
            paths,
            kind,
            receiver,
        });
        Ok(())
    }
    /// Remove a checkout the user chose in Settings. One chosen while another
    /// cleanup runs waits its turn, so several can be chosen in a row.
    pub fn remove_worktree(&mut self, path: &Path, delete_ignored: bool) -> Result<()> {
        let kind = CleanupKind::Manual { delete_ignored };
        let paths = vec![path.to_path_buf()];
        if self.worktree_cleanup.is_none() {
            self.start_worktree_cleanup(paths, kind)?;
            self.worktree_removals.failures.clear();
            self.worktree_cleanup_notice = None;
            return Ok(());
        }
        ensure!(
            !self
                .removing_worktrees()
                .iter()
                .any(|removing| overlaps(removing, path)),
            "This worktree is already being removed"
        );
        self.check_worktree_cleanup(&paths, kind)?;
        self.worktree_removals
            .waiting
            .push_back((path.to_path_buf(), delete_ignored));
        Ok(())
    }
    /// The checkouts a cleanup is removing now and those waiting their turn:
    /// the user's own choices, then sessions archived or deleted whose
    /// terminals are still stopping.
    pub(crate) fn removing_worktrees(&self) -> Vec<PathBuf> {
        let workspace = &self.workspace;
        let pending = workspace.pending_worktree_cleanup.iter().flat_map(|id| {
            match workspace.deleted_session_worktrees.get(id) {
                Some(trees) => trees.iter().map(|t| t.worktree.path.clone()).collect(),
                None if workspace.session(*id).is_ok_and(|s| s.is_archived()) => {
                    session_worktrees(workspace, *id)
                        .map(|trees| trees.into_iter().map(|(_, tree)| tree.path).collect())
                        .unwrap_or_default()
                }
                None => vec![],
            }
        });
        let mut removing: Vec<PathBuf> = vec![];
        for path in self
            .worktree_cleanup
            .iter()
            .flat_map(|cleanup| cleanup.paths.iter().cloned())
            .chain(
                self.worktree_removals
                    .waiting
                    .iter()
                    .map(|(path, _)| path.clone()),
            )
            .chain(pending)
        {
            if !removing.contains(&path) {
                removing.push(path);
            }
        }
        removing
    }
    /// Say how a cleanup ended. While the user's own removals follow one
    /// another, an earlier failure stays in what Settings shows.
    fn report_worktree_cleanup(&mut self, result: Result<()>) {
        let message = match result {
            Ok(()) => "Worktree cleanup complete. Git branches were kept.".to_owned(),
            Err(error) => {
                self.worktree_removals.failures.push(format!("{error:#}"));
                format!("Worktree retained: {error:#}. Review Worktrees in Settings.")
            }
        };
        self.worktree_cleanup_notice = Some(if self.worktree_removals.failures.is_empty() {
            message.clone()
        } else {
            format!(
                "Worktree retained: {}. Review Worktrees in Settings.",
                self.worktree_removals.failures.join("\n")
            )
        });
        self.notice = Some(message);
    }
    fn finish_worktree_cleanup(&mut self, id: SessionId, paths: &[PathBuf]) -> Result<()> {
        self.commit(|state| {
            if let Some(trees) = state.deleted_session_worktrees.get_mut(&id) {
                trees.retain(|tree| !paths.contains(&tree.worktree.path));
                if !trees.is_empty() {
                    return Ok(());
                }
                state.deleted_session_worktrees.remove(&id);
            }
            state.pending_worktree_cleanup.retain(|p| *p != id);
            Ok(())
        })
    }
    pub(crate) fn poll_worktree_cleanup(&mut self) -> Result<()> {
        if let Some(cleanup) = &self.worktree_cleanup {
            let result = match cleanup.receiver.try_recv() {
                Ok(result) => result,
                Err(mpsc::TryRecvError::Empty) => return Ok(()),
                Err(mpsc::TryRecvError::Disconnected) => Err(anyhow::anyhow!(
                    "Cleanup worker stopped; inspect Worktrees in Settings"
                )),
            };
            // An archive already in flight cannot acknowledge a later confirmed delete.
            let superseded = matches!(cleanup.kind, CleanupKind::Archive(id)
                if self.workspace.deleted_session_worktrees.contains_key(&id));
            if !superseded {
                if let Some(id) = cleanup.kind.session() {
                    self.finish_worktree_cleanup(id, &cleanup.paths.clone())?;
                }
                self.report_worktree_cleanup(result);
            }
            self.worktree_cleanup = None;
            // That may have been the last checkout an earlier install left.
            let _ = forkyard_core::previous_install::remove_if_empty(&self.data_root);
        }
        // What the user asked for in Settings goes before archives that wait.
        while let Some((path, delete_ignored)) = self.worktree_removals.waiting.pop_front() {
            let kind = CleanupKind::Manual { delete_ignored };
            match self.start_worktree_cleanup(vec![path.clone()], kind) {
                Ok(()) => return Ok(()),
                Err(error) => {
                    self.report_worktree_cleanup(Err(error.context(path.display().to_string())))
                }
            }
        }
        let live = self.live_worktree_sessions();
        if let Some(id) = self
            .workspace
            .pending_worktree_cleanup
            .iter()
            .find(|id| {
                !live.contains(id)
                    && !self
                        .workspace
                        .pending_session_deletions
                        .iter()
                        .any(|pending| self.workspace.terminal_owner(*pending) == **id)
            })
            .copied()
        {
            let (paths, kind) = if let Some(tree) = self
                .workspace
                .deleted_session_worktrees
                .get(&id)
                .and_then(|trees| trees.first())
            {
                (vec![tree.worktree.path.clone()], CleanupKind::Delete(id))
            } else if self.workspace.session(id).is_ok_and(|s| s.is_archived()) {
                (
                    session_worktrees(&self.workspace, id)?
                        .into_iter()
                        .map(|(_, w)| w.path)
                        .collect(),
                    CleanupKind::Archive(id),
                )
            } else {
                (vec![], CleanupKind::Archive(id))
            };
            if paths.is_empty() {
                self.finish_worktree_cleanup(id, &paths)?;
                return Ok(());
            }
            self.worktree_removals.failures.clear();
            self.worktree_cleanup_notice = None;
            if let Err(error) = self.start_worktree_cleanup(paths.clone(), kind) {
                self.finish_worktree_cleanup(id, &paths)?;
                self.worktree_cleanup_notice = Some(format!("Worktree retained: {error:#}"));
                self.notice = self.worktree_cleanup_notice.clone();
            }
        }
        Ok(())
    }
    pub(crate) fn restorable_worktrees(
        &self,
        id: SessionId,
    ) -> Result<Vec<(PathBuf, ManagedWorktree)>> {
        let trees = session_worktrees(&self.workspace, id)?;
        ensure!(
            !self.live_worktree_sessions().contains(&id),
            "This session's terminals are still stopping"
        );
        for (_, tree) in &trees {
            ensure!(
                !self
                    .workspace
                    .sessions
                    .iter()
                    .any(|s| s.bulk_worktree_cleanup
                        && (!s.is_archived() || self.runtime.is_running(s.id))
                        && s.worktree_cleanup_paths
                            .iter()
                            .any(|p| overlaps(p, &tree.path))),
                "Archive the bulk cleanup session before restoring this worktree"
            );
            if let Some(cleanup) = &self.worktree_cleanup {
                ensure!(
                    !cleanup.paths.iter().any(|p| overlaps(p, &tree.path)),
                    "Worktree cleanup is still running; restore again in a moment"
                );
            }
            if !tree.path.exists() {
                ensure!(
                    managed_id(&self.workspace, &self.data_root, &tree.path)? == id,
                    "Unexpected managed worktree path"
                );
            }
        }
        Ok(trees)
    }
}

#[cfg(test)]
mod tests;
