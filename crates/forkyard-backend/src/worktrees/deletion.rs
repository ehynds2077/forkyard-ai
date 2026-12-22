use super::*;
use forkyard_core::DeletedSessionWorktree;

pub(super) fn worktree_present(
    root: &Path,
    id: SessionId,
    repository: &Path,
    tree: &ManagedWorktree,
) -> Result<bool> {
    let name = forkyard_git::session_branch_name(&tree.branch);
    // Readable checkouts come from the session's own record, which names
    // its branch; their names carry no session to compare.
    let owned = match managed_layout(root, &tree.path)? {
        Some(owner) => owner == id && name == Some(id.to_string().as_str()),
        None => name.is_some(),
    };
    ensure!(owned, "This checkout is not the session's managed worktree");
    Ok(tree.path.try_exists()?
        || git::list(repository)?
            .iter()
            .any(|w| normalized(&w.path) == normalized(&tree.path)))
}

pub(crate) fn preview_session_deletion(
    workspace: Workspace,
    root: &Path,
    live: HashSet<SessionId>,
    id: SessionId,
) -> Result<Vec<DeletionPreview>> {
    preview_deletion(workspace, root, live, &[id])
}

pub(crate) fn preview_project_deletion(
    workspace: Workspace,
    root: &Path,
    live: HashSet<SessionId>,
    project: forkyard_core::ProjectId,
) -> Result<Vec<DeletionPreview>> {
    let sessions: Vec<_> = workspace
        .sessions
        .iter()
        .filter(|session| session.project_id == project)
        .map(|session| session.id)
        .collect();
    preview_deletion(workspace, root, live, &sessions)
}

/// What deleting these sessions together would do to each of their checkouts.
fn preview_deletion(
    mut workspace: Workspace,
    root: &Path,
    mut live: HashSet<SessionId>,
    ids: &[SessionId],
) -> Result<Vec<DeletionPreview>> {
    let mut trees = vec![];
    for id in ids {
        for (repository, tree) in session_worktrees(&workspace, *id)? {
            trees.push((*id, repository, tree));
        }
    }
    // The owners and their terminals stop on deletion. Other references
    // still protect their checkouts.
    workspace.sessions.retain(|s| !ids.contains(&s.id));
    live.retain(|id| !ids.contains(id));
    Ok(trees
        .into_iter()
        .map(|(id, repository, tree)| {
            let inspect = || -> Result<WorktreeDisposition> {
                if !worktree_present(root, id, &repository, &tree)? {
                    return Ok(WorktreeDisposition::AlreadyRemoved);
                }
                check_references(&workspace, std::slice::from_ref(&tree.path))?;
                check_live_references(&workspace, &live, &tree.path)?;
                git::check_removable(&repository, &tree.path, &tree.branch)?;
                Ok(WorktreeDisposition::Remove(
                    git::local_files(&tree.path).map_err(|e| format!("{e:#}")),
                ))
            };
            DeletionPreview {
                disposition: inspect()
                    .unwrap_or_else(|e| WorktreeDisposition::Keep(format!("{e:#}"))),
                repository,
                path: tree.path,
            }
        })
        .collect())
}

pub(crate) fn queue_deleted_worktrees(
    workspace: &mut Workspace,
    id: SessionId,
    confirmed_worktrees: Option<&[PathBuf]>,
) -> Result<()> {
    let trees: Vec<_> = session_worktrees(workspace, id)?
        .into_iter()
        .filter(|(_, tree)| confirmed_worktrees.is_none_or(|paths| paths.contains(&tree.path)))
        .map(|(repository, worktree)| DeletedSessionWorktree {
            repository,
            worktree,
            discard_local_files: confirmed_worktrees.is_some(),
        })
        .collect();
    if !trees.is_empty() {
        workspace.deleted_session_worktrees.insert(id, trees);
        if !workspace.pending_worktree_cleanup.contains(&id) {
            workspace.pending_worktree_cleanup.push(id);
        }
    }
    Ok(())
}
