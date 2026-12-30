use super::*;
use crate::test_support::TestController;
use forkyard_core::{AdditionalWorktree, Provider, SessionRole, SessionStatus, Store};
use std::time::{Duration, Instant};

fn command(path: &Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(path)
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}
fn repository(path: &Path) {
    std::fs::create_dir_all(path).unwrap();
    command(path, &["init", "-b", "main"]);
    command(path, &["config", "user.name", "Forkyard test"]);
    command(path, &["config", "user.email", "test@example.invalid"]);
    command(path, &["config", "commit.gpgsign", "false"]);
    std::fs::write(path.join("app.txt"), "base").unwrap();
    std::fs::write(path.join(".gitignore"), "ignored/\n").unwrap();
    command(path, &["add", "."]);
    command(path, &["commit", "-m", "Base"]);
}
fn fixture(root: &Path) -> (TestController, SessionId, ManagedWorktree) {
    let repo = root.join("repository");
    repository(&repo);
    let data = root.join("data with spaces");
    let mut workspace = Workspace::default();
    let project = workspace
        .add_project("Project", repo.clone(), "main")
        .unwrap();
    let id = workspace
        .create_session(project, "Feature", "", Provider::Codex, SessionRole::Worker)
        .unwrap();
    let worktree =
        forkyard_git::provision_worktree(&repo, "main", &fresh(&data.join("worktrees"), &repo), id)
            .unwrap();
    let session = workspace.session_mut(id).unwrap();
    session.worktree = Some(worktree.clone());
    session.working_directory = Some(worktree.path.clone());
    session.status = SessionStatus::Idle;
    let store = Store::new(data.join("workspace.json"));
    store.save(&workspace).unwrap();
    let controller = TestController::new(store, workspace, &data).unwrap();
    (controller, id, worktree)
}
/// Another archived session whose checkout is still in the fixture's repository.
fn archived(controller: &mut Controller, title: &str) -> ManagedWorktree {
    let project = controller.workspace.projects[0].id;
    let repo = controller.workspace.projects[0].repository.clone();
    let id = controller
        .workspace
        .create_session(project, title, "", Provider::Codex, SessionRole::Worker)
        .unwrap();
    let tree = forkyard_git::provision_worktree(
        &repo,
        "main",
        &fresh(&controller.data_root.join("worktrees"), &repo),
        id,
    )
    .unwrap();
    let session = controller.workspace.session_mut(id).unwrap();
    session.worktree = Some(tree.clone());
    session.working_directory = Some(tree.path.clone());
    session.status = SessionStatus::Idle;
    controller.workspace.archive_session(id).unwrap();
    tree
}
fn settle(controller: &mut Controller) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        controller.poll();
        if controller.workspace.pending_worktree_cleanup.is_empty()
            && controller.worktree_cleanup.is_none()
        {
            break;
        }
        assert!(Instant::now() < deadline, "cleanup did not finish");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn archive_removes_clean_worktree_preserves_commits_and_restore_recreates_it() {
    let root = tempfile::tempdir().unwrap();
    let (mut controller, id, tree) = fixture(root.path());
    std::fs::write(tree.path.join("feature.txt"), "unmerged feature").unwrap();
    command(&tree.path, &["add", "."]);
    command(&tree.path, &["commit", "-m", "Feature"]);
    let head = command(&tree.path, &["rev-parse", "HEAD"]);
    controller.archive_session(id).unwrap();
    assert!(controller.workspace.pending_worktree_cleanup.contains(&id));
    settle(&mut controller);
    assert!(!tree.path.exists());
    let repository = &controller.workspace.projects[0].repository;
    assert_eq!(command(repository, &["rev-parse", &tree.branch]), head);
    assert!(controller.workspace.session(id).unwrap().is_archived());
    assert!(
        Store::new(controller.data_root.join("workspace.json"))
            .load()
            .unwrap()
            .pending_worktree_cleanup
            .is_empty()
    );
    controller.restore_session(id).unwrap();
    assert_eq!(
        std::fs::read_to_string(tree.path.join("feature.txt")).unwrap(),
        "unmerged feature"
    );
    assert_eq!(command(&tree.path, &["rev-parse", "HEAD"]), head);
    assert_eq!(
        controller.workspace.session(id).unwrap().status,
        SessionStatus::Idle
    );
    assert!(!controller.runtime.is_running(id));
}

/// A session started before the app was renamed: its checkout is in the
/// earlier data folder, on a branch the earlier app named.
#[test]
fn a_session_from_before_the_rename_keeps_its_checkout_and_is_cleaned_up_like_any_other() {
    let root = tempfile::tempdir().unwrap();
    let home = root.path().canonicalize().unwrap();
    let repo = home.join("repository");
    repository(&repo);
    let previous = home.join(forkyard_core::previous_install::NAME);
    let data = home.join("Forkyard");
    let mut workspace = Workspace::default();
    let project = workspace
        .add_project("Project", repo.clone(), "main")
        .unwrap();
    let id = workspace
        .create_session(project, "Feature", "", Provider::Codex, SessionRole::Worker)
        .unwrap();
    let mut tree = forkyard_git::provision_worktree(
        &repo,
        "main",
        &fresh(&previous.join("worktrees"), &repo),
        id,
    )
    .unwrap();
    let name = forkyard_git::session_branch_name(&tree.branch).unwrap();
    let branch = format!("agency/{name}");
    command(&repo, &["branch", "-m", &tree.branch, &branch]);
    let owner = |key: &str| format!("branch.{branch}.{key}");
    command(&repo, &["config", "--unset", &owner("forkyardSession")]);
    command(&repo, &["config", &owner("agencySession"), &id.to_string()]);
    tree.branch = branch.clone();
    let session = workspace.session_mut(id).unwrap();
    session.worktree = Some(tree.clone());
    session.working_directory = Some(tree.path.clone());
    session.status = SessionStatus::Idle;
    Store::new(previous.join("workspace.json"))
        .save(&workspace)
        .unwrap();

    assert!(forkyard_core::previous_install::adopt(&previous, &data).unwrap());
    let store = Store::new(data.join("workspace.json"));
    let workspace = store.load().unwrap();
    assert_eq!(
        workspace.session(id).unwrap().worktree.as_ref(),
        Some(&tree),
        "the checkout stays where its agent knows it"
    );
    let mut controller = TestController::new(store, workspace, &data).unwrap();
    let listed = list(&controller.workspace, &data, &HashSet::new());
    assert_eq!(listed.errors, Vec::<String>::new());
    let [entry] = listed.entries.as_slice() else {
        panic!("{:?}", listed.entries);
    };
    assert_eq!((&entry.path, entry.orphaned), (&tree.path, false));
    assert_eq!(
        managed_id(&controller.workspace, &data, &tree.path).unwrap(),
        id
    );

    let head = command(&tree.path, &["rev-parse", "HEAD"]);
    controller.archive_session(id).unwrap();
    settle(&mut controller);
    assert!(!tree.path.exists());
    assert!(
        !previous.exists(),
        "the earlier data folder goes with its last checkout"
    );
    assert_eq!(command(&repo, &["rev-parse", &branch]), head);

    // Restoring it puts the checkout back where it was, still managed.
    controller.restore_session(id).unwrap();
    assert_eq!(command(&tree.path, &["rev-parse", "HEAD"]), head);
    assert_eq!(
        managed_id(&controller.workspace, &data, &tree.path).unwrap(),
        id
    );
    // New sessions get their checkouts in the new folder.
    let next = controller
        .workspace
        .create_session(project, "Next", "", Provider::Codex, SessionRole::Worker)
        .unwrap();
    let fresh_tree = forkyard_git::provision_worktree(
        &repo,
        "main",
        &fresh(&data.join("worktrees"), &repo),
        next,
    )
    .unwrap();
    assert!(fresh_tree.path.starts_with(data.join("worktrees")));
    assert!(fresh_tree.branch.starts_with("forkyard/"));
}

#[test]
fn deleting_a_session_removes_its_clean_checkout_after_restart_and_keeps_the_branch() {
    let root = tempfile::tempdir().unwrap();
    let (mut controller, id, tree) = fixture(root.path());
    let head = command(&tree.path, &["rev-parse", "HEAD"]);
    controller.delete_session(id).unwrap();
    let data = controller.data_root.clone();
    drop(controller);
    let store = Store::new(data.join("workspace.json"));
    let workspace = store.load().unwrap();
    assert!(workspace.session(id).is_err());
    let mut controller = TestController::new(store, workspace, &data).unwrap();
    settle(&mut controller);
    assert!(
        !tree.path.exists(),
        "deleting a session left its clean checkout on disk"
    );
    let repo = &controller.workspace.projects[0].repository;
    assert_eq!(command(repo, &["rev-parse", &tree.branch]), head);
    assert_eq!(git::list(repo).unwrap().len(), 1);
}

#[test]
fn legacy_delete_retains_ignored_files_but_cleans_the_sessions_other_repository() {
    let root = tempfile::tempdir().unwrap();
    let (mut controller, id, tree) = fixture(root.path());
    let repo = root.path().join("other repo");
    repository(&repo);
    let second = forkyard_git::provision_worktree(
        &repo,
        "main",
        &fresh(&controller.data_root.join("worktrees"), &repo),
        id,
    )
    .unwrap();
    controller
        .workspace
        .session_mut(id)
        .unwrap()
        .additional_worktrees
        .push(AdditionalWorktree {
            repository: repo.clone(),
            worktree: second.clone(),
        });
    std::fs::create_dir(tree.path.join("ignored")).unwrap();
    let local = tree.path.join("ignored/local.db");
    std::fs::write(&local, "keep").unwrap();
    // Deleting an archive before its queued cleanup runs must preserve both targets.
    controller.archive_session(id).unwrap();
    controller.delete_session(id).unwrap();
    controller.poll_worktree_cleanup().unwrap();
    assert!(
        controller.worktree_cleanup.is_none(),
        "wait for runtime deletion to finish"
    );
    // This is the saved format from before Delete could discard local files.
    let data = controller.data_root.clone();
    drop(controller);
    let store = Store::new(data.join("workspace.json"));
    assert!(
        !std::fs::read_to_string(store.path())
            .unwrap()
            .contains("discard_local_files")
    );
    let workspace = store.load().unwrap();
    let mut controller = TestController::new(store, workspace, &data).unwrap();
    settle(&mut controller);
    assert_eq!(std::fs::read_to_string(local).unwrap(), "keep");
    assert!(!second.path.exists());
    assert_eq!(git::list(&repo).unwrap().len(), 1);
    assert!(
        Store::new(controller.data_root.join("workspace.json"))
            .load()
            .unwrap()
            .deleted_session_worktrees
            .is_empty()
    );
}

#[test]
fn confirmed_delete_previews_and_removes_dirty_worktrees_after_restart() {
    let root = tempfile::tempdir().unwrap();
    let (mut controller, id, first) = fixture(root.path());
    let project = controller.workspace.projects[0].clone();
    let repo = root.path().join("other repo");
    repository(&repo);
    let second = forkyard_git::provision_worktree(
        &repo,
        "main",
        &fresh(&controller.data_root.join("worktrees"), &repo),
        id,
    )
    .unwrap();
    controller
        .workspace
        .session_mut(id)
        .unwrap()
        .additional_worktrees
        .push(AdditionalWorktree {
            repository: repo.clone(),
            worktree: second.clone(),
        });
    std::fs::write(first.path.join("app.txt"), "changed").unwrap();
    std::fs::write(first.path.join("staged.txt"), "staged").unwrap();
    command(&first.path, &["add", "staged.txt"]);
    std::fs::write(first.path.join("my draft.txt"), "draft").unwrap();
    std::fs::create_dir(first.path.join("ignored")).unwrap();
    std::fs::write(first.path.join("ignored/local.db"), "local data").unwrap();
    std::fs::write(second.path.join(".forkyard"), "local file").unwrap();
    let preview = preview_session_deletion(
        controller.workspace.clone(),
        &controller.data_root,
        HashSet::from([id]),
        id,
    )
    .unwrap();
    let [a, b] = preview.as_slice() else {
        panic!("expected both worktrees")
    };
    let (WorktreeDisposition::Remove(Ok(one)), WorktreeDisposition::Remove(Ok(two))) =
        (&a.disposition, &b.disposition)
    else {
        panic!("unexpected preview: {preview:?}")
    };
    assert_eq!(one.changed, ["app.txt", "staged.txt"]);
    assert_eq!(one.untracked, ["my draft.txt"]);
    assert_eq!(one.ignored, ["ignored/"]);
    assert_eq!(two.untracked, [".forkyard"]);
    assert!(first.path.join("ignored/local.db").is_file());
    assert!(controller.workspace.session(id).is_ok());

    controller
        .delete_session_with_worktrees(id, Some(&[a.path.clone(), b.path.clone()]))
        .unwrap();
    let data = controller.data_root.clone();
    drop(controller);
    let store = Store::new(data.join("workspace.json"));
    let saved = store.load().unwrap();
    assert!(saved.session(id).is_err());
    let mut controller = TestController::new(store, saved, &data).unwrap();
    settle(&mut controller);
    for (repository, tree) in [(project.repository, first), (repo, second)] {
        assert!(!tree.path.exists());
        assert_eq!(git::list(&repository).unwrap().len(), 1);
        assert_eq!(
            command(&repository, &["rev-parse", &tree.branch]),
            tree.base_commit
        );
        assert_eq!(
            std::fs::read_to_string(repository.join("app.txt")).unwrap(),
            "base"
        );
    }
    assert!(controller.workspace.deleted_session_worktrees.is_empty());
}

#[test]
fn deleting_a_project_removes_its_sessions_and_confirmed_worktrees_but_never_its_folder() {
    use forkyard_core::{IntegrationJob, IntegrationStatus, MergeSource, MergeWork, TodoOwner};
    let root = tempfile::tempdir().unwrap();
    let (mut controller, first, confirmed) = fixture(root.path());
    let project = controller.workspace.projects[0].clone();
    let (repo, data) = (project.repository.clone(), controller.data_root.clone());
    // A second session whose checkout was not confirmed, a todo, a blocked
    // submission pinned in the repository, the queue's own clone, and another
    // project that stays.
    let state = &mut controller.workspace;
    let second = state
        .create_session(
            project.id,
            "Second",
            "",
            Provider::Codex,
            SessionRole::Worker,
        )
        .unwrap();
    let kept = forkyard_git::provision_worktree(
        &repo,
        "main",
        &fresh(&data.join("worktrees"), &repo),
        second,
    )
    .unwrap();
    let session = state.session_mut(second).unwrap();
    session.worktree = Some(kept.clone());
    session.working_directory = Some(kept.path.clone());
    session.status = SessionStatus::Provisioning;
    state
        .add_todo(
            TodoOwner::Project(project.id),
            Default::default(),
            "Todo",
            "",
        )
        .unwrap();
    let source = MergeSource {
        repository: repo.clone(),
        remote: None,
        target: "main".into(),
        commit: confirmed.base_commit.clone(),
        local_branch: None,
    };
    let job = uuid::Uuid::new_v4();
    forkyard_git::pin_merge_source(&source, job).unwrap();
    state.integrations.push(IntegrationJob {
        merge: Some(MergeWork {
            sources: vec![source],
            summary: String::new(),
            state_since: 0,
            agent: None,
            result: None,
            progress: vec![],
            policy: None,
            step: String::new(),
            repair: None,
            repair_attempts: 0,
            next_poll: 0,
        }),
        id: job,
        project_id: project.id,
        session_id: first,
        source_commit: confirmed.base_commit.clone(),
        status: IntegrationStatus::Blocked,
        last_error: None,
    });
    let other = state
        .add_project("Other", root.path().join("elsewhere"), "main")
        .unwrap();
    let survivor = state
        .create_session(other, "Survivor", "", Provider::Codex, SessionRole::Worker)
        .unwrap();
    let scratch = controller.scratch_root().join(project.id.to_string());
    std::fs::create_dir_all(scratch.join("clone/target")).unwrap();
    for tree in [&confirmed, &kept] {
        std::fs::write(tree.path.join("draft.txt"), "draft").unwrap();
    }
    let pins = |repo: &Path| command(repo, &["for-each-ref", "refs/forkyard/merge-queue"]);
    assert!(!pins(&repo).is_empty());

    // A session still being set up holds the project, and nothing is stopped or removed.
    assert!(controller.delete_project(project.id, &[]).is_err());
    assert_eq!(controller.workspace.sessions.len(), 3);
    controller.workspace.session_mut(second).unwrap().status = SessionStatus::Idle;

    // Sessions that are going do not protect each other's checkouts.
    let preview = preview_project_deletion(
        controller.workspace.clone(),
        &data,
        HashSet::from([first, second]),
        project.id,
    )
    .unwrap();
    assert_eq!(
        preview.iter().map(|p| &p.path).collect::<Vec<_>>(),
        [&confirmed.path, &kept.path]
    );
    for entry in &preview {
        assert!(
            matches!(&entry.disposition, WorktreeDisposition::Remove(Ok(files)) if files.untracked == ["draft.txt"]),
            "{preview:?}"
        );
    }

    controller
        .delete_project(project.id, std::slice::from_ref(&confirmed.path))
        .unwrap();
    drop(controller);
    let store = Store::new(data.join("workspace.json"));
    let saved = store.load().unwrap();
    saved.validate().unwrap();
    assert_eq!(
        saved.projects.iter().map(|p| p.id).collect::<Vec<_>>(),
        [other]
    );
    assert_eq!(
        saved.sessions.iter().map(|s| s.id).collect::<Vec<_>>(),
        [survivor]
    );
    assert!(saved.todos.is_empty() && saved.integrations.is_empty());
    let mut controller = TestController::new(store, saved, &data).unwrap();
    settle(&mut controller);
    assert!(controller.workspace.deleted_session_worktrees.is_empty());

    // Only the confirmed checkout went; the project's folder and branches are the user's.
    assert!(!confirmed.path.exists());
    assert_eq!(
        std::fs::read_to_string(kept.path.join("draft.txt")).unwrap(),
        "draft"
    );
    assert_eq!(git::list(&repo).unwrap().len(), 2);
    for tree in [&confirmed, &kept] {
        assert_eq!(
            command(&repo, &["rev-parse", &tree.branch]),
            tree.base_commit
        );
    }
    assert_eq!(
        std::fs::read_to_string(repo.join("app.txt")).unwrap(),
        "base"
    );
    assert!(pins(&repo).is_empty());
    let deadline = Instant::now() + Duration::from_secs(10);
    while scratch.exists() {
        assert!(
            Instant::now() < deadline,
            "the queue's clone was left behind"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn confirmed_delete_supersedes_an_archive_cleanup_already_in_flight() {
    let root = tempfile::tempdir().unwrap();
    let (mut controller, id, tree) = fixture(root.path());
    std::fs::write(tree.path.join("draft.txt"), "draft").unwrap();
    controller.archive_session(id).unwrap();
    controller.poll_worktree_cleanup().unwrap();
    assert!(matches!(
        controller.worktree_cleanup.as_ref().unwrap().kind,
        CleanupKind::Archive(_)
    ));
    controller
        .delete_session_with_worktrees(id, Some(std::slice::from_ref(&tree.path)))
        .unwrap();
    settle(&mut controller);
    assert!(!tree.path.exists());
}

#[test]
fn confirmed_delete_respects_checkout_protection_before_and_after_review() {
    let root = tempfile::tempdir().unwrap();
    let (mut controller, id, tree) = fixture(root.path());
    let repo = controller.workspace.projects[0].repository.clone();
    let path = tree.path.to_str().unwrap();
    command(&repo, &["worktree", "lock", path]);
    let preview = preview_session_deletion(
        controller.workspace.clone(),
        &controller.data_root,
        HashSet::new(),
        id,
    )
    .unwrap();
    assert!(
        matches!(&preview[0].disposition, WorktreeDisposition::Keep(reason) if reason.contains("locked"))
    );
    command(&repo, &["worktree", "unlock", path]);
    controller
        .delete_session_with_worktrees(id, Some(&[]))
        .unwrap();
    settle(&mut controller);
    assert!(
        tree.path.is_dir(),
        "an unconfirmed checkout must stay on disk"
    );

    let other = tempfile::tempdir().unwrap();
    let (mut controller, id, tree) = fixture(other.path());
    let preview = preview_session_deletion(
        controller.workspace.clone(),
        &controller.data_root,
        HashSet::new(),
        id,
    )
    .unwrap();
    assert!(matches!(
        &preview[0].disposition,
        WorktreeDisposition::Remove(Ok(_))
    ));
    std::fs::create_dir_all(tree.path.join(".forkyard/preview")).unwrap();
    std::fs::write(tree.path.join("draft.txt"), "keep").unwrap();
    controller
        .delete_session_with_worktrees(id, Some(std::slice::from_ref(&tree.path)))
        .unwrap();
    settle(&mut controller);
    assert!(tree.path.join("draft.txt").is_file());
    assert!(
        controller
            .worktree_cleanup_notice
            .as_ref()
            .unwrap()
            .contains("Preview")
    );
}

#[test]
fn changes_untracked_and_ignored_files_are_retained_and_explained() {
    for (file, expected) in [
        ("app.txt", "Local changes"),
        ("draft.txt", "untracked"),
        ("ignored/secret", "Ignored local files"),
    ] {
        let root = tempfile::tempdir().unwrap();
        let (mut controller, id, tree) = fixture(root.path());
        let path = tree.path.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "keep me").unwrap();
        controller.archive_session(id).unwrap();
        settle(&mut controller);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "keep me");
        let listing = list(
            &controller.workspace,
            &controller.data_root,
            &HashSet::new(),
        );
        assert!(listing.entries[0].inspection_pending);
        assert!(listing.entries[0].ignored_paths.is_empty());
        let inventory = scan(
            &controller.workspace,
            &controller.data_root,
            &HashSet::new(),
        );
        assert!(inventory.errors.is_empty());
        assert!(!inventory.entries[0].inspection_pending);
        assert!(inventory.entries[0].archived);
        if file.starts_with("ignored/") {
            assert!(inventory.entries[0].blocked.is_none());
            assert_eq!(inventory.entries[0].ignored_paths, vec!["ignored/"]);
        } else {
            assert!(
                inventory.entries[0]
                    .blocked
                    .as_ref()
                    .unwrap()
                    .contains(expected)
            );
        }
        controller.remove_worktree(&tree.path, false).unwrap();
        settle(&mut controller);
        assert!(path.exists());
    }
}

#[test]
fn orphan_inventory_and_manual_cleanup_preserve_the_branch() {
    let root = tempfile::tempdir().unwrap();
    let (mut controller, id, tree) = fixture(root.path());
    controller.workspace.sessions.retain(|s| s.id != id);
    let inventory = scan(
        &controller.workspace,
        &controller.data_root,
        &HashSet::new(),
    );
    assert_eq!(inventory.entries.len(), 1);
    assert!(inventory.entries[0].orphaned);
    assert!(inventory.entries[0].blocked.is_none());
    controller.remove_worktree(&tree.path, false).unwrap();
    settle(&mut controller);
    assert!(!tree.path.exists());
    assert!(
        !command(
            &controller.workspace.projects[0].repository,
            &["rev-parse", &tree.branch]
        )
        .is_empty()
    );
}

#[test]
fn active_sessions_shared_subfolders_and_running_terminals_protect_worktrees() {
    let root = tempfile::tempdir().unwrap();
    let (mut controller, id, tree) = fixture(root.path());
    assert!(controller.remove_worktree(&tree.path, false).is_err());
    let project = controller.workspace.projects[0].id;
    let other = controller
        .workspace
        .create_session(project, "Shared", "", Provider::Codex, SessionRole::Worker)
        .unwrap();
    let subfolder = tree.path.join("subfolder");
    std::fs::create_dir(&subfolder).unwrap();
    controller
        .workspace
        .session_mut(other)
        .unwrap()
        .working_directory = Some(subfolder);
    controller.archive_session(id).unwrap();
    settle(&mut controller);
    assert!(tree.path.exists());
    assert!(
        controller
            .worktree_cleanup_notice
            .as_ref()
            .unwrap()
            .contains("Shared")
    );
    controller.workspace.sessions.retain(|s| s.id != other);
    let inventory = scan(
        &controller.workspace,
        &controller.data_root,
        &HashSet::from([id]),
    );
    assert!(
        inventory.entries[0]
            .blocked
            .as_ref()
            .unwrap()
            .contains("terminal")
    );
    controller.runtime.start_shell(id, &tree.path).unwrap();
    controller.workspace.pending_worktree_cleanup.push(id);
    controller.poll_worktree_cleanup().unwrap();
    assert!(controller.worktree_cleanup.is_none());
    assert!(tree.path.exists());
    controller.runtime.stop_shell(id).unwrap();
    settle(&mut controller);
    assert!(!tree.path.exists());
}

#[test]
fn cleanup_reservation_blocks_restore_and_new_references() {
    let root = tempfile::tempdir().unwrap();
    let (mut controller, id, tree) = fixture(root.path());
    controller.workspace.archive_session(id).unwrap();
    let (_send, receiver) = mpsc::channel();
    controller.worktree_cleanup = Some(Cleanup {
        paths: vec![tree.path.clone()],
        kind: CleanupKind::Archive(id),
        receiver,
    });
    assert!(controller.restore_session(id).is_err());
    let project = controller.workspace.projects[0].id;
    let before = controller.workspace.sessions.len();
    let result = controller.commit(|state| {
        let other = state.create_session(
            project,
            "New reference",
            "",
            Provider::Codex,
            SessionRole::Worker,
        )?;
        state.session_mut(other)?.working_directory = Some(tree.path.clone());
        Ok(())
    });
    assert!(result.is_err());
    assert_eq!(controller.workspace.sessions.len(), before);
    assert!(tree.path.exists());
}

#[test]
fn multiple_repository_archives_clean_only_safe_worktrees() {
    let root = tempfile::tempdir().unwrap();
    let (mut controller, id, tree) = fixture(root.path());
    let repo = root.path().join("second repo");
    repository(&repo);
    let second = forkyard_git::provision_worktree(
        &repo,
        "main",
        &fresh(&controller.data_root.join("worktrees"), &repo),
        id,
    )
    .unwrap();
    controller
        .workspace
        .session_mut(id)
        .unwrap()
        .additional_worktrees
        .push(AdditionalWorktree {
            repository: repo,
            worktree: second.clone(),
        });
    std::fs::write(second.path.join("draft.txt"), "keep").unwrap();
    controller.archive_session(id).unwrap();
    settle(&mut controller);
    assert!(!tree.path.exists());
    assert!(second.path.join("draft.txt").exists());
    controller.restore_session(id).unwrap();
    assert!(tree.path.exists());
    assert!(second.path.join("draft.txt").exists());
}

#[test]
fn locked_reassigned_and_external_checkouts_are_never_removed() {
    let root = tempfile::tempdir().unwrap();
    let (mut controller, id, tree) = fixture(root.path());
    controller.workspace.archive_session(id).unwrap();
    let repo = controller.workspace.projects[0].repository.clone();
    assert!(controller.remove_worktree(&repo, false).is_err());
    command(&repo, &["worktree", "lock", tree.path.to_str().unwrap()]);
    controller.remove_worktree(&tree.path, false).unwrap();
    settle(&mut controller);
    assert!(tree.path.exists());
    assert!(
        controller
            .worktree_cleanup_notice
            .as_ref()
            .unwrap()
            .contains("locked")
    );
    command(&repo, &["worktree", "unlock", tree.path.to_str().unwrap()]);
    command(&tree.path, &["switch", "-c", "unrelated"]);
    controller.remove_worktree(&tree.path, false).unwrap();
    settle(&mut controller);
    assert!(tree.path.exists());
    assert!(
        controller
            .worktree_cleanup_notice
            .as_ref()
            .unwrap()
            .contains("branch")
    );
}

#[cfg(unix)]
#[test]
fn symlinks_cannot_redirect_managed_cleanup() {
    let root = tempfile::tempdir().unwrap();
    let (mut controller, id, tree) = fixture(root.path());
    controller.workspace.archive_session(id).unwrap();
    let moved = root.path().join("moved");
    std::fs::rename(&tree.path, &moved).unwrap();
    std::os::unix::fs::symlink(&moved, &tree.path).unwrap();
    assert!(controller.remove_worktree(&tree.path, false).is_err());
    assert!(moved.join("app.txt").exists());
}

#[test]
fn pending_archive_cleanup_resumes_after_restart_without_sweeping_old_archives() {
    let root = tempfile::tempdir().unwrap();
    let (mut controller, id, tree) = fixture(root.path());
    controller.archive_session(id).unwrap();
    let data = controller.data_root.clone();
    drop(controller);
    let store = Store::new(data.join("workspace.json"));
    let workspace = store.load().unwrap();
    let mut controller = TestController::new(store, workspace, &data).unwrap();
    settle(&mut controller);
    assert!(!tree.path.exists());
    controller.restore_session(id).unwrap();
    controller
        .commit(|state| state.archive_session(id))
        .unwrap(); // A legacy archive, no cleanup intent.
    settle(&mut controller);
    assert!(tree.path.exists());
}

#[test]
fn explicit_ignored_deletion_preserves_branch_and_never_overrides_other_guards() {
    for file in ["ignored/cache", "app.txt", "draft.txt"] {
        let root = tempfile::tempdir().unwrap();
        let (mut controller, id, tree) = fixture(root.path());
        let file_path = tree.path.join(file);
        std::fs::create_dir_all(file_path.parent().unwrap()).unwrap();
        std::fs::write(&file_path, "local data").unwrap();
        controller.archive_session(id).unwrap();
        settle(&mut controller);
        assert!(file_path.exists());
        controller.remove_worktree(&tree.path, true).unwrap();
        settle(&mut controller);
        assert_eq!(tree.path.exists(), !file.starts_with("ignored/"));
        assert!(
            !command(
                &controller.workspace.projects[0].repository,
                &["rev-parse", &tree.branch]
            )
            .is_empty()
        );
    }
}

#[test]
fn ignored_permission_does_not_override_locks_or_new_local_changes() {
    let root = tempfile::tempdir().unwrap();
    let (mut controller, id, tree) = fixture(root.path());
    controller.workspace.archive_session(id).unwrap();
    let repo = controller.workspace.projects[0].repository.clone();
    let inventory = scan(
        &controller.workspace,
        &controller.data_root,
        &HashSet::new(),
    );
    assert!(inventory.entries[0].blocked.is_none());
    // Changes made after the UI scan must still be protected at removal time.
    std::fs::write(tree.path.join("draft.txt"), "keep").unwrap();
    controller.remove_worktree(&tree.path, true).unwrap();
    settle(&mut controller);
    assert!(tree.path.join("draft.txt").exists());
    std::fs::remove_file(tree.path.join("draft.txt")).unwrap();
    command(&repo, &["worktree", "lock", tree.path.to_str().unwrap()]);
    controller.remove_worktree(&tree.path, true).unwrap();
    settle(&mut controller);
    assert!(tree.path.exists());
}

#[test]
fn nested_preview_checkouts_and_their_parent_data_are_protected() {
    let root = tempfile::tempdir().unwrap();
    let (mut controller, id, tree) = fixture(root.path());
    controller.workspace.archive_session(id).unwrap();
    std::fs::write(tree.path.join(".gitignore"), "ignored/\n.forkyard/\n").unwrap();
    command(&tree.path, &["add", ".gitignore"]);
    command(&tree.path, &["commit", "-m", "Ignore preview data"]);
    let repo = controller.workspace.projects[0].repository.clone();
    let nested = forkyard_git::provision_worktree(
        &repo,
        "main",
        &fresh(&tree.path.join(".forkyard/preview/worktrees"), &repo),
        uuid::Uuid::new_v4(),
    )
    .unwrap();
    let inventory = scan(
        &controller.workspace,
        &controller.data_root,
        &HashSet::new(),
    );
    let parent = inventory
        .entries
        .iter()
        .find(|e| normalized(&e.path) == normalized(&tree.path))
        .unwrap();
    assert!(parent.blocked.as_ref().unwrap().contains("Preview"));
    let child = inventory
        .entries
        .iter()
        .find(|e| normalized(&e.path) == normalized(&nested.path))
        .unwrap();
    assert!(child.preview);
    assert!(child.blocked.as_ref().unwrap().contains("separate Preview"));
    controller.remove_worktree(&tree.path, true).unwrap();
    settle(&mut controller);
    assert!(nested.path.exists());
    assert!(controller.remove_worktree(&nested.path, true).is_err());
    let review = controller
        .prepare_worktree_review(&nested.path, &repo, Provider::Codex)
        .unwrap();
    assert!(
        controller
            .workspace
            .session(review)
            .unwrap()
            .worktree_review
    );
}

#[test]
fn review_reuses_existing_checkout_and_protects_it_until_archived_and_stopped() {
    let root = tempfile::tempdir().unwrap();
    let (mut controller, id, tree) = fixture(root.path());
    controller.workspace.archive_session(id).unwrap();
    let repo = controller.workspace.projects[0].repository.clone();
    let before = command(&repo, &["worktree", "list", "--porcelain"]);
    let review = controller
        .prepare_worktree_review(&tree.path, &repo, Provider::Codex)
        .unwrap();
    assert_eq!(
        controller
            .prepare_worktree_review(&tree.path, &repo, Provider::Codex)
            .unwrap(),
        review
    );
    assert_eq!(command(&repo, &["worktree", "list", "--porcelain"]), before);
    let session = controller.workspace.session(review).unwrap();
    assert!(session.worktree.is_none());
    assert!(session.worktree_review);
    assert_eq!(
        controller.workspace.working_folders(review).unwrap(),
        vec![normalized(&tree.path)]
    );
    assert!(controller.remove_worktree(&tree.path, true).is_err());
    controller.archive_session(review).unwrap();
    settle(&mut controller);
    assert!(
        tree.path.exists(),
        "Archiving a review must not own or delete the checkout"
    );
    let inventory = scan(
        &controller.workspace,
        &controller.data_root,
        &HashSet::from([review]),
    );
    assert!(
        inventory.entries[0]
            .blocked
            .as_ref()
            .unwrap()
            .contains("terminal")
    );
    controller.remove_worktree(&tree.path, false).unwrap();
    settle(&mut controller);
    assert!(!tree.path.exists());
}

#[test]
fn review_cannot_attach_during_cleanup_or_to_unregistered_folders() {
    let root = tempfile::tempdir().unwrap();
    let (mut controller, id, tree) = fixture(root.path());
    controller.workspace.archive_session(id).unwrap();
    let repo = controller.workspace.projects[0].repository.clone();
    let (_send, receiver) = mpsc::channel();
    controller.worktree_cleanup = Some(Cleanup {
        paths: vec![tree.path.clone()],
        kind: CleanupKind::Manual {
            delete_ignored: false,
        },
        receiver,
    });
    assert!(
        controller
            .prepare_worktree_review(&tree.path, &repo, Provider::Codex)
            .is_err()
    );
    assert!(
        controller
            .prepare_worktree_review(&repo, &repo, Provider::Codex)
            .is_err()
    );
    assert_eq!(controller.workspace.sessions.len(), 1);
}

fn receive_bulk_scan(controller: &mut Controller) -> (SessionId, Inventory) {
    let scan = controller.bulk_worktree_scan.take().unwrap();
    let inventory = scan.receiver.recv_timeout(Duration::from_secs(10)).unwrap();
    (scan.session, inventory)
}

#[test]
fn bulk_cleanup_spans_projects_with_stable_cwd_scoped_permissions_and_no_new_worktrees() {
    let root = tempfile::tempdir().unwrap();
    let (mut controller, old, tree) = fixture(root.path());
    controller.workspace.archive_session(old).unwrap();
    let repo = controller.workspace.projects[0].repository.clone();
    let second_repo = root.path().join("second repository");
    repository(&second_repo);
    let project = controller
        .workspace
        .add_project("Second", second_repo.clone(), "main")
        .unwrap();
    let orphan = forkyard_git::provision_worktree(
        &second_repo,
        "main",
        &fresh(&controller.data_root.join("worktrees"), &second_repo),
        uuid::Uuid::new_v4(),
    )
    .unwrap();
    let active_id = controller
        .workspace
        .create_session(project, "Active", "", Provider::Codex, SessionRole::Worker)
        .unwrap();
    let active = forkyard_git::provision_worktree(
        &second_repo,
        "main",
        &fresh(&controller.data_root.join("worktrees"), &second_repo),
        active_id,
    )
    .unwrap();
    controller
        .workspace
        .session_mut(active_id)
        .unwrap()
        .worktree = Some(active.clone());
    controller.workspace.session_mut(active_id).unwrap().status = SessionStatus::Idle;
    std::fs::write(tree.path.join("draft.txt"), "keep this draft").unwrap();
    let before = command(&repo, &["worktree", "list", "--porcelain"]);
    let id = controller
        .cleanup_worktrees_with_ai(Provider::Codex)
        .unwrap();
    assert_eq!(
        controller
            .cleanup_worktrees_with_ai(Provider::Codex)
            .unwrap(),
        id
    );
    let (_, inventory) = receive_bulk_scan(&mut controller);
    assert_eq!(inventory.entries.len(), 2);
    assert!(inventory.entries.iter().any(|e| e.blocked.is_some()));
    controller
        .prepare_bulk_worktree_session(id, inventory)
        .unwrap();
    let session = controller.workspace.session(id).unwrap().clone();
    assert!(session.worktree_review && session.bulk_worktree_cleanup);
    assert!(session.worktree.is_none() && session.additional_worktrees.is_empty());
    assert!(
        controller
            .workspace
            .projects
            .iter()
            .find(|p| p.id == session.project_id)
            .unwrap()
            .miscellaneous
    );
    let folders = controller.workspace.working_folders(id).unwrap();
    assert!(folders[0].starts_with(controller.data_root.join("maintenance")));
    assert!(folders[0].join("worktrees.json").is_file());
    assert_eq!(folders.len(), 5);
    for path in [&tree.path, &orphan.path, &repo, &second_repo] {
        assert!(folders.contains(&normalized(path)));
    }
    assert!(!folders.contains(&normalized(&active.path)));
    assert_eq!(command(&repo, &["worktree", "list", "--porcelain"]), before);
    assert!(controller.restore_session(old).is_err());
    assert!(controller.remove_worktree(&tree.path, true).is_err());
    // Same scopes flow into both providers' real launch adapters.
    for provider in [Provider::Codex, Provider::Claude] {
        let plan = forkyard_agents::adapter(provider)
            .launch(&forkyard_agents::LaunchContext {
                session_id: id,
                folders: &folders,
                prompt: &session.prompt,
                instructions: crate::prompts::WORKTREE_CLEANUP.default,
                resume_id: None,
                imported_home: None,
                helper: Path::new("/fixture/forkyard"),
                session_state_directory: root.path(),
                session_directory: root.path(),
                control_address: "127.0.0.1:1",
                control_token: "fixture",
                manager: false,
                mcp: true,
                commands: &[],
                model: None,
            })
            .unwrap();
        assert_eq!(plan.cwd, folders[0]);
        let args = plan
            .args
            .iter()
            .map(|s| s.to_string_lossy())
            .collect::<Vec<_>>();
        for path in folders.iter().skip(1) {
            assert!(args.iter().any(|arg| arg.contains(path.to_str().unwrap())));
        }
        if provider == Provider::Codex {
            assert!(
                args.iter()
                    .any(|arg| arg.starts_with("sandbox_workspace_write.writable_roots="))
            );
        }
    }
    let saved = Store::new(controller.data_root.join("workspace.json"))
        .load()
        .unwrap();
    assert_eq!(saved.working_folders(id).unwrap(), folders);
    controller.archive_session(id).unwrap();
    settle(&mut controller);
    assert!(tree.path.join("draft.txt").exists());
    controller.restore_session(old).unwrap();
    assert!(
        controller.restore_session(id).is_err(),
        "Cannot reactivate a cleanup over a restored worktree"
    );
    // An archived cleanup whose terminal is still alive keeps its reservations.
    assert!(check_bulk_reservations(&controller.workspace, &HashSet::from([id])).is_err());
}

#[test]
fn bulk_scan_revalidates_new_references_and_can_be_cancelled() {
    let root = tempfile::tempdir().unwrap();
    let (mut controller, old, _) = fixture(root.path());
    controller.workspace.archive_session(old).unwrap();
    let id = controller
        .cleanup_worktrees_with_ai(Provider::Codex)
        .unwrap();
    let (_, inventory) = receive_bulk_scan(&mut controller);
    controller.workspace.restore_session(old).unwrap();
    assert!(
        controller
            .prepare_bulk_worktree_session(id, inventory)
            .is_err()
    );
    controller.stop_session(id).unwrap();
    assert_eq!(
        controller.workspace.session(id).unwrap().status,
        SessionStatus::Interrupted
    );
    controller.workspace.archive_session(id).unwrap();
    controller.workspace.archive_session(old).unwrap();
    let next = controller
        .cleanup_worktrees_with_ai(Provider::Codex)
        .unwrap();
    assert_ne!(next, id);
    let (_, inventory) = receive_bulk_scan(&mut controller);
    controller.stop_session(next).unwrap();
    assert!(
        controller
            .prepare_bulk_worktree_session(next, inventory)
            .is_err()
    );
    assert_eq!(
        controller
            .workspace
            .projects
            .iter()
            .filter(|p| p.miscellaneous)
            .count(),
        1
    );
}

#[test]
fn bulk_candidates_include_layout_blockers_but_exclude_live_and_referenced_paths() {
    let root = tempfile::tempdir().unwrap();
    let (mut controller, old, tree) = fixture(root.path());
    controller.workspace.archive_session(old).unwrap();
    let repo = controller.workspace.projects[0].repository.clone();
    let unusual = controller.data_root.join("worktrees/legacy-folder");
    command(
        &repo,
        &[
            "worktree",
            "add",
            "-b",
            "old-branch",
            unusual.to_str().unwrap(),
            "main",
        ],
    );
    let inventory = scan(
        &controller.workspace,
        &controller.data_root,
        &HashSet::new(),
    );
    let entry = inventory
        .entries
        .iter()
        .find(|e| normalized(&e.path) == normalized(&unusual))
        .unwrap();
    assert!(entry.blocked.as_ref().unwrap().contains("layout"));
    assert!(bulk_candidate(
        &controller.workspace,
        &controller.data_root,
        &HashSet::new(),
        entry
    ));
    let owned = inventory
        .entries
        .iter()
        .find(|e| normalized(&e.path) == normalized(&tree.path))
        .unwrap();
    assert!(!bulk_candidate(
        &controller.workspace,
        &controller.data_root,
        &HashSet::from([old]),
        owned
    ));
    let review = controller
        .prepare_worktree_review(&unusual, &repo, Provider::Claude)
        .unwrap();
    assert!(!bulk_candidate(
        &controller.workspace,
        &controller.data_root,
        &HashSet::new(),
        entry
    ));
    controller.workspace.archive_session(review).unwrap();
    assert!(!bulk_candidate(
        &controller.workspace,
        &controller.data_root,
        &HashSet::from([review]),
        entry
    ));
}

fn fresh(root: &Path, repository: &Path) -> PathBuf {
    forkyard_git::worktree_locations(root, &[repository]).remove(0)
}

#[test]
fn readable_and_legacy_layouts_resolve_their_owner() {
    let root = tempfile::tempdir().unwrap();
    let (controller, id, tree) = fixture(root.path());
    let data = &controller.data_root;
    let workspace = &controller.workspace;
    // Readable layout: owned through the session's record.
    assert_eq!(managed_layout(data, &tree.path).unwrap(), None);
    assert_eq!(managed_id(workspace, data, &tree.path).unwrap(), id);
    // Legacy layouts name the session in the path.
    let (project, session) = (uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
    for legacy in [
        data.join(format!("worktrees/0/{project}/{session}")),
        data.join(format!("worktrees/{project}/{session}")),
    ] {
        assert_eq!(managed_layout(data, &legacy).unwrap(), Some(session));
    }
    for invalid in [
        data.join("worktrees/synth"),
        data.join("worktrees/synth/.hidden"),
        data.join("worktrees/synth/horse/nested"),
        root.path().join("elsewhere/synth/horse"),
    ] {
        assert!(managed_layout(data, &invalid).is_err(), "{invalid:?}");
    }
    // An unrecorded readable worktree is owned by its session branch.
    let unknown = data.join("worktrees/synth/horse-battery-magic");
    assert!(managed_id(workspace, data, &unknown).is_err());
    assert_eq!(
        forkyard_git::branch_session(data, &format!("forkyard/{session}")),
        Some(session)
    );
    assert_eq!(
        forkyard_git::branch_session(data, &format!("forkyard/{session}-x")),
        None
    );
    assert_eq!(forkyard_git::branch_session(data, "main"), None);
}

#[test]
fn only_the_worktrees_a_viewer_names_are_checked() {
    let root = tempfile::tempdir().unwrap();
    let (mut controller, id, tree) = fixture(root.path());
    controller.workspace.archive_session(id).unwrap();
    let other = archived(&mut controller, "Other");
    std::fs::write(other.path.join("draft.txt"), "keep").unwrap();
    let repository = controller.workspace.projects[0].repository.clone();
    let named = |path: &Path| WorktreeRef {
        repository: repository.clone(),
        path: path.to_path_buf(),
    };
    let inspect = |worktrees: &[WorktreeRef]| {
        inspect(
            &controller.workspace,
            &controller.data_root,
            &HashSet::new(),
            worktrees,
        )
    };

    let answer = inspect(&[named(&other.path)]);
    assert!(answer.errors.is_empty());
    let [entry] = answer.entries.as_slice() else {
        panic!("expected only the named worktree: {:?}", answer.entries)
    };
    assert_eq!(normalized(&entry.path), normalized(&other.path));
    assert!(!entry.inspection_pending);
    assert!(entry.blocked.as_ref().unwrap().contains("untracked"));

    let both = inspect(&[named(&tree.path), named(&other.path)]);
    assert_eq!(both.entries.len(), 2);
    assert!(both.entries.iter().all(|entry| !entry.inspection_pending));
    assert!(both.entries.iter().any(|entry| entry.blocked.is_none()));

    // Neither a checkout Git no longer registers nor one named with a
    // repository Forkyard does not list is answered for.
    let gone = named(&controller.data_root.join("worktrees/repository/gone"));
    let elsewhere = WorktreeRef {
        repository: root.path().join("elsewhere"),
        path: tree.path.clone(),
    };
    for unknown in [gone, elsewhere] {
        let answer = inspect(&[unknown]);
        assert!(answer.entries.is_empty() && answer.errors.is_empty());
    }
}

#[test]
fn removals_chosen_in_a_row_take_turns_and_an_earlier_failure_stays_reported() {
    let root = tempfile::tempdir().unwrap();
    let (mut controller, id, kept) = fixture(root.path());
    controller.workspace.archive_session(id).unwrap();
    let removed = archived(&mut controller, "Other");
    std::fs::write(kept.path.join("draft.txt"), "keep").unwrap();

    controller.remove_worktree(&kept.path, false).unwrap();
    controller.remove_worktree(&removed.path, false).unwrap();
    assert_eq!(
        controller.removing_worktrees(),
        [kept.path.clone(), removed.path.clone()]
    );
    let again = controller.remove_worktree(&removed.path, false);
    assert!(again.unwrap_err().to_string().contains("already"));
    settle(&mut controller);
    assert!(kept.path.join("draft.txt").exists());
    assert!(!removed.path.exists());
    assert!(controller.removing_worktrees().is_empty());
    // The second removal worked, and what Settings shows still explains the first.
    let notice = controller.worktree_cleanup_notice.clone().unwrap();
    assert!(notice.contains("Worktree retained") && notice.contains("untracked"));

    // The next removal the user starts reports only itself.
    std::fs::remove_file(kept.path.join("draft.txt")).unwrap();
    controller.remove_worktree(&kept.path, false).unwrap();
    settle(&mut controller);
    assert!(!kept.path.exists());
    let notice = controller.worktree_cleanup_notice.clone().unwrap();
    assert!(notice.contains("complete"));
}

#[test]
fn a_session_archived_with_its_terminals_still_stopping_is_reported_as_being_removed() {
    let root = tempfile::tempdir().unwrap();
    let (mut controller, id, tree) = fixture(root.path());
    controller.workspace.archive_session(id).unwrap();
    controller.workspace.pending_worktree_cleanup.push(id);
    assert_eq!(controller.removing_worktrees(), [tree.path.as_path()]);
    settle(&mut controller);
    assert!(!tree.path.exists());
    assert!(controller.removing_worktrees().is_empty());
}
