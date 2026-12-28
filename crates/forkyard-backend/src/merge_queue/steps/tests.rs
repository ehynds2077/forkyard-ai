use super::*;

struct Fixture {
    root: tempfile::TempDir,
    repository: PathBuf,
    worker: PathBuf,
    remote: PathBuf,
    other: PathBuf,
}

fn identity(path: &Path) {
    git(path, &["config", "user.name", "Forkyard tests"]).unwrap();
    git(path, &["config", "user.email", "test@example.invalid"]).unwrap();
    git(path, &["config", "commit.gpgsign", "false"]).unwrap();
}

fn commit(path: &Path, name: &str, content: &str) -> String {
    std::fs::write(path.join(name), content).unwrap();
    git(path, &["add", "."]).unwrap();
    git(path, &["commit", "-q", "-m", name]).unwrap();
    git(path, &["rev-parse", "HEAD"]).unwrap()
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let remote = root.path().join("remote.git");
        git(
            root.path(),
            &[
                "init",
                "-q",
                "--bare",
                "--initial-branch=main",
                remote.to_str().unwrap(),
            ],
        )
        .unwrap();
        let repository = root.path().join("original");
        git(
            root.path(),
            &[
                "clone",
                "-q",
                remote.to_str().unwrap(),
                repository.to_str().unwrap(),
            ],
        )
        .unwrap();
        identity(&repository);
        commit(&repository, "base.txt", "base\n");
        git(&repository, &["push", "-q", "origin", "main"]).unwrap();
        let worker = root.path().join("worker");
        git(
            &repository,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "feature",
                worker.to_str().unwrap(),
                "main",
            ],
        )
        .unwrap();
        let other = root.path().join("other");
        git(
            root.path(),
            &[
                "clone",
                "-q",
                remote.to_str().unwrap(),
                other.to_str().unwrap(),
            ],
        )
        .unwrap();
        identity(&other);
        Self {
            root,
            repository,
            worker,
            remote,
            other,
        }
    }

    fn scratch(&self) -> PathBuf {
        self.root.path().join("scratch")
    }

    fn item(&self, commit: &str, check: &str) -> IntegrationJob {
        let policy = MergeAgentSettings {
            check_command: check.into(),
            ..Default::default()
        };
        IntegrationJob {
            id: uuid::Uuid::new_v4(),
            project_id: uuid::Uuid::nil(),
            session_id: uuid::Uuid::new_v4(),
            source_commit: commit.into(),
            status: IntegrationStatus::Queued,
            last_error: None,
            merge: Some(MergeWork {
                sources: vec![MergeSource {
                    repository: self.repository.clone(),
                    remote: Some("origin".into()),
                    target: "main".into(),
                    commit: commit.into(),
                    local_branch: Some("main".into()),
                }],
                summary: "Feature".into(),
                state_since: 0,
                agent: None,
                result: None,
                progress: vec![],
                policy: Some(policy),
                step: String::new(),
                repair: None,
                repair_attempts: 0,
                next_poll: 0,
            }),
        }
    }

    fn advance(&self, name: &str, content: &str) -> String {
        git(&self.other, &["pull", "-q", "--ff-only"]).unwrap();
        let sha = commit(&self.other, name, content);
        git(&self.other, &["push", "-q", "origin", "main"]).unwrap();
        sha
    }

    fn head(&self) -> String {
        git(&self.remote, &["rev-parse", "main"]).unwrap()
    }

    fn show(&self, path: &str) -> Option<String> {
        git(&self.remote, &["show", &format!("main:{path}")]).ok()
    }

    fn run(&self, job: &mut IntegrationJob) {
        run(job, &self.scratch(), &mut |_| Ok(())).unwrap();
    }
}

fn status(job: &IntegrationJob) -> IntegrationStatus {
    job.status
}

#[test]
fn fast_forward_lands_the_exact_commit() {
    let f = Fixture::new();
    let sha = commit(&f.worker, "feature.txt", "feature\n");
    let mut job = f.item(&sha, "test -f feature.txt");
    f.run(&mut job);
    assert_eq!(status(&job), IntegrationStatus::Landed);
    assert_eq!(f.head(), sha);
    // The registered repository's tracking ref sees the landing.
    assert!(forkyard_git_contains(&f.repository, &sha));
}

fn forkyard_git_contains(repository: &Path, sha: &str) -> bool {
    git(
        repository,
        &[
            "merge-base",
            "--is-ancestor",
            sha,
            "refs/remotes/origin/main",
        ],
    )
    .is_ok()
}

#[test]
fn advanced_target_is_merged_checked_and_published_without_force() {
    let f = Fixture::new();
    let sha = commit(&f.worker, "feature.txt", "feature\n");
    let theirs = f.advance("other.txt", "other\n");
    let mut job = f.item(&sha, "test -f feature.txt && test -f other.txt");
    f.run(&mut job);
    assert_eq!(status(&job), IntegrationStatus::Landed);
    let head = f.head();
    assert_eq!(git(&f.remote, &["rev-parse", "main^1"]).unwrap(), theirs);
    assert_eq!(git(&f.remote, &["rev-parse", "main^2"]).unwrap(), sha);
    let landed = job.merge.as_ref().unwrap().progress[0].landed.clone();
    assert_eq!(landed.as_deref(), Some(head.as_str()));
    let message = git(&f.remote, &["log", "-1", "--format=%B", "main"]).unwrap();
    assert!(message.contains(&format!("Source-Commit: {sha}")));
}

/// A regression that once broke a project's main: a child commit queued on top of
/// unsubmitted (or blocked) work must carry that work with it, never drop it.
#[test]
fn stacked_commit_lands_with_its_ancestors_contents() {
    let f = Fixture::new();
    let parent = commit(&f.worker, "renamed.txt", "rename\n");
    let child = commit(&f.worker, "child.txt", "child\n");
    f.advance("other.txt", "other\n");
    let mut job = f.item(&child, "true");
    f.run(&mut job);
    assert_eq!(status(&job), IntegrationStatus::Landed);
    assert_eq!(f.show("renamed.txt").as_deref(), Some("rename"));
    assert_eq!(f.show("child.txt").as_deref(), Some("child"));
    assert!(git(&f.remote, &["merge-base", "--is-ancestor", &parent, "main"]).is_ok());
}

#[test]
fn already_landed_commit_is_reconciled_without_pushing() {
    let f = Fixture::new();
    let sha = commit(&f.worker, "feature.txt", "feature\n");
    git(&f.worker, &["push", "-q", "origin", "HEAD:main"]).unwrap();
    let later = f.advance("later.txt", "later\n");
    let mut job = f.item(&sha, "false");
    f.run(&mut job);
    assert_eq!(status(&job), IntegrationStatus::Landed);
    assert_eq!(f.head(), later);
    let landed = job.merge.as_ref().unwrap().progress[0].landed.clone();
    assert_eq!(landed.as_deref(), Some(sha.as_str()));
}

#[test]
fn failing_check_never_publishes_and_asks_for_repair() {
    let f = Fixture::new();
    let sha = commit(&f.worker, "feature.txt", "feature\n");
    let before = f.head();
    let mut job = f.item(&sha, "echo boom >&2; exit 3");
    f.run(&mut job);
    assert_eq!(status(&job), IntegrationStatus::Resolving);
    assert_eq!(f.head(), before);
    let repair = job.merge.as_ref().unwrap().repair.clone().unwrap();
    assert_eq!(repair.kind, MergeRepairKind::CheckFailed);
    assert!(repair.detail.contains("boom"));
}

#[test]
fn check_that_dirties_the_tree_is_not_trusted() {
    let f = Fixture::new();
    let sha = commit(&f.worker, "feature.txt", "feature\n");
    let mut job = f.item(&sha, "echo changed > feature.txt");
    f.run(&mut job);
    assert_eq!(status(&job), IntegrationStatus::Resolving);
    assert_ne!(f.head(), sha);
}

#[test]
fn conflict_is_reported_with_paths_and_target_is_untouched() {
    let f = Fixture::new();
    let sha = commit(&f.worker, "base.txt", "worker\n");
    let theirs = f.advance("base.txt", "theirs\n");
    let mut job = f.item(&sha, "true");
    f.run(&mut job);
    assert_eq!(status(&job), IntegrationStatus::Resolving);
    assert_eq!(f.head(), theirs);
    let repair = job.merge.as_ref().unwrap().repair.clone().unwrap();
    assert_eq!(repair.kind, MergeRepairKind::Conflict);
    assert_eq!(repair.paths, vec!["base.txt".to_owned()]);
}

#[test]
fn source_session_fix_is_picked_up_from_a_new_submission() {
    // The worker merges main, resolves, and re-queues; the new commit fast-forwards.
    let f = Fixture::new();
    commit(&f.worker, "base.txt", "worker\n");
    f.advance("base.txt", "theirs\n");
    git(&f.worker, &["fetch", "-q", "origin"]).unwrap();
    let _ = git(&f.worker, &["merge", "-q", "origin/main"]);
    std::fs::write(f.worker.join("base.txt"), "both\n").unwrap();
    git(&f.worker, &["commit", "-qam", "resolve"]).unwrap();
    let fixed = git(&f.worker, &["rev-parse", "HEAD"]).unwrap();
    let mut job = f.item(&fixed, "grep -q both base.txt");
    f.run(&mut job);
    assert_eq!(status(&job), IntegrationStatus::Landed);
    assert_eq!(f.head(), fixed);
}

#[test]
fn agent_conflict_resolution_is_verified_then_checked() {
    let f = Fixture::new();
    let sha = commit(&f.worker, "base.txt", "worker\n");
    f.advance("base.txt", "theirs\n");
    let mut job = f.item(&sha, "grep -q both base.txt");
    f.run(&mut job);
    let dir = job.merge.as_ref().unwrap().progress[0]
        .worktree
        .clone()
        .unwrap();
    std::fs::write(dir.join("base.txt"), "both\n").unwrap();
    job.merge
        .as_mut()
        .unwrap()
        .repair
        .as_mut()
        .unwrap()
        .agent_resolved = true;
    f.run(&mut job);
    assert_eq!(status(&job), IntegrationStatus::Landed);
    assert_eq!(f.show("base.txt").as_deref(), Some("both"));
    assert_eq!(git(&f.remote, &["rev-parse", "main^2"]).unwrap(), sha);
}

#[test]
fn agent_resolution_may_not_touch_unconflicted_files() {
    let f = Fixture::new();
    let sha = commit(&f.worker, "base.txt", "worker\n");
    f.advance("base.txt", "theirs\n");
    f.advance("untouched.txt", "keep\n");
    let before = f.head();
    let mut job = f.item(&sha, "true");
    f.run(&mut job);
    let dir = job.merge.as_ref().unwrap().progress[0]
        .worktree
        .clone()
        .unwrap();
    std::fs::write(dir.join("base.txt"), "both\n").unwrap();
    std::fs::write(dir.join("untouched.txt"), "sneaky\n").unwrap();
    job.merge
        .as_mut()
        .unwrap()
        .repair
        .as_mut()
        .unwrap()
        .agent_resolved = true;
    let error = run(&mut job, &f.scratch(), &mut |_| Ok(())).unwrap_err();
    assert!(
        format!("{error:#}").contains("outside the conflicts"),
        "{error:#}"
    );
    assert_eq!(f.head(), before);
}

#[test]
fn agent_check_fix_is_committed_on_top_and_rechecked() {
    let f = Fixture::new();
    let sha = commit(&f.worker, "feature.txt", "feature\n");
    let mut job = f.item(&sha, "test -f fixed.txt");
    f.run(&mut job);
    assert_eq!(status(&job), IntegrationStatus::Resolving);
    let dir = job.merge.as_ref().unwrap().progress[0]
        .worktree
        .clone()
        .unwrap();
    std::fs::write(dir.join("fixed.txt"), "ok\n").unwrap();
    job.merge
        .as_mut()
        .unwrap()
        .repair
        .as_mut()
        .unwrap()
        .agent_resolved = true;
    f.run(&mut job);
    assert_eq!(status(&job), IntegrationStatus::Landed);
    assert_eq!(git(&f.remote, &["rev-parse", "main^"]).unwrap(), sha);
    assert_eq!(f.show("fixed.txt").as_deref(), Some("ok"));
}

#[test]
fn target_race_rebuilds_and_rechecks_on_the_new_target() {
    let f = Fixture::new();
    let sha = commit(&f.worker, "feature.txt", "feature\n");
    let mut job = f.item(&sha, "test -f feature.txt");
    let mut raced = None;
    run(&mut job, &f.scratch(), &mut |j| {
        if raced.is_none() && j.merge.as_ref().unwrap().step == "Publishing the checked commit" {
            raced = Some(f.advance("racing.txt", "late\n"));
        }
        Ok(())
    })
    .unwrap();
    assert_eq!(status(&job), IntegrationStatus::Landed);
    assert_eq!(
        git(&f.remote, &["rev-parse", "main^1"]).unwrap(),
        raced.unwrap()
    );
    assert_eq!(f.show("racing.txt").as_deref(), Some("late"));
    assert_eq!(f.show("feature.txt").as_deref(), Some("feature"));
}

#[test]
fn persistence_failure_stops_before_publishing() {
    let f = Fixture::new();
    let sha = commit(&f.worker, "feature.txt", "feature\n");
    let before = f.head();
    let mut job = f.item(&sha, "true");
    let error = run(&mut job, &f.scratch(), &mut |j| {
        ensure!(j.status != IntegrationStatus::ReadyToLand, "disk full");
        Ok(())
    })
    .unwrap_err();
    assert!(format!("{error:#}").contains("disk full"));
    assert_eq!(f.head(), before);
}

#[test]
fn missing_check_command_refuses_to_run() {
    let f = Fixture::new();
    let sha = commit(&f.worker, "feature.txt", "feature\n");
    let mut job = f.item(&sha, "  ");
    assert!(run(&mut job, &f.scratch(), &mut |_| Ok(())).is_err());
    assert_ne!(f.head(), sha);
}

#[test]
fn deploy_command_runs_once_then_verification_is_retried_not_redeployed() {
    let f = Fixture::new();
    let sha = commit(&f.worker, "feature.txt", "feature\n");
    let log = f.root.path().join("deploys.log");
    let flag = f.root.path().join("healthy");
    let mut job = f.item(&sha, "true");
    {
        let policy = job.merge.as_mut().unwrap().policy.as_mut().unwrap();
        policy.deployment = DeploymentMode::Command;
        policy.deploy_command = format!("echo $FORKYARD_DEPLOY_COMMIT >> {}", log.display());
        policy.verify_command = format!("test -f {}", flag.display());
    }
    f.run(&mut job);
    assert!(job.status.is_active(), "{:?}", job.status);
    assert!(job.merge.as_ref().unwrap().next_poll > 0);
    std::fs::write(&flag, "").unwrap();
    f.run(&mut job);
    assert_eq!(status(&job), IntegrationStatus::Landed);
    assert_eq!(std::fs::read_to_string(&log).unwrap().trim(), sha);
}

#[test]
fn local_checked_out_target_is_fast_forwarded_only_when_clean() {
    let f = Fixture::new();
    let sha = commit(&f.worker, "feature.txt", "feature\n");
    let mut job = f.item(&sha, "true");
    let source = &mut job.merge.as_mut().unwrap().sources[0];
    source.remote = None;
    source.local_branch = None;
    f.run(&mut job);
    assert_eq!(status(&job), IntegrationStatus::Landed);
    assert_eq!(git(&f.repository, &["rev-parse", "main"]).unwrap(), sha);
    assert!(f.repository.join("feature.txt").exists());
}

fn result(job: &IntegrationJob) -> String {
    job.merge
        .as_ref()
        .unwrap()
        .result
        .clone()
        .unwrap_or_default()
}

#[test]
fn clean_main_checkout_follows_a_remote_landing() {
    let f = Fixture::new();
    let theirs = f.advance("theirs.txt", "theirs\n");
    let sha = commit(&f.worker, "feature.txt", "feature\n");
    let mut job = f.item(&sha, "true");
    f.run(&mut job);
    assert_eq!(status(&job), IntegrationStatus::Landed);
    assert_eq!(
        git(&f.repository, &["rev-parse", "HEAD"]).unwrap(),
        f.head()
    );
    assert!(
        git(
            &f.repository,
            &["merge-base", "--is-ancestor", &theirs, "HEAD"]
        )
        .is_ok()
    );
    assert!(f.repository.join("feature.txt").exists());
    assert!(
        !result(&job).contains("not fast-forwarded"),
        "{}",
        result(&job)
    );
}

#[test]
fn main_checkout_with_uncommitted_changes_is_left_alone_and_reported() {
    let f = Fixture::new();
    let before = git(&f.repository, &["rev-parse", "main"]).unwrap();
    std::fs::write(f.repository.join("base.txt"), "editing\n").unwrap();
    let sha = commit(&f.worker, "feature.txt", "feature\n");
    let mut job = f.item(&sha, "true");
    f.run(&mut job);
    assert_eq!(status(&job), IntegrationStatus::Landed);
    assert_eq!(f.head(), sha);
    assert_eq!(git(&f.repository, &["rev-parse", "main"]).unwrap(), before);
    assert_eq!(
        std::fs::read_to_string(f.repository.join("base.txt")).unwrap(),
        "editing\n"
    );
    let result = result(&job);
    assert!(
        result.contains("Local main was not fast-forwarded"),
        "{result}"
    );
    assert!(result.contains("uncommitted changes"), "{result}");
}

#[test]
fn local_target_without_a_checkout_is_fast_forwarded_in_place() {
    let f = Fixture::new();
    git(&f.repository, &["checkout", "-q", "--detach"]).unwrap();
    let detached = git(&f.repository, &["rev-parse", "HEAD"]).unwrap();
    let sha = commit(&f.worker, "feature.txt", "feature\n");
    let mut job = f.item(&sha, "true");
    f.run(&mut job);
    assert_eq!(status(&job), IntegrationStatus::Landed);
    assert_eq!(git(&f.repository, &["rev-parse", "main"]).unwrap(), sha);
    assert_eq!(
        git(&f.repository, &["rev-parse", "HEAD"]).unwrap(),
        detached
    );
}

#[test]
fn local_target_with_its_own_commits_is_not_moved() {
    let f = Fixture::new();
    let local = commit(&f.repository, "local.txt", "local\n");
    let sha = commit(&f.worker, "feature.txt", "feature\n");
    let mut job = f.item(&sha, "true");
    f.run(&mut job);
    assert_eq!(status(&job), IntegrationStatus::Landed);
    assert_eq!(f.head(), sha);
    assert_eq!(git(&f.repository, &["rev-parse", "main"]).unwrap(), local);
    let result = result(&job);
    assert!(
        result.contains("commits that are not on origin/main"),
        "{result}"
    );
}

#[test]
fn untracked_check_artifacts_do_not_count_as_a_modified_tree() {
    let f = Fixture::new();
    let sha = commit(&f.worker, "feature.txt", "feature\n");
    let mut job = f.item(
        &sha,
        "mkdir -p coverage && echo report > coverage/index.html",
    );
    f.run(&mut job);
    assert_eq!(status(&job), IntegrationStatus::Landed);
    assert!(f.show("coverage/index.html").is_none());
}
