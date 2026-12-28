use super::*;
use crate::test_support::TestController;
use std::{
    path::{Path, PathBuf},
    process::Command,
};

fn git(repo: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args([
            "-c",
            "user.name=Queue test",
            "-c",
            "user.email=queue@example.invalid",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn commit(path: &Path, name: &str, content: &str) -> String {
    std::fs::write(path.join(name), content).unwrap();
    git(path, &["add", "."]);
    git(path, &["commit", "-q", "-m", name]);
    git(path, &["rev-parse", "HEAD"])
}

struct Fixture {
    dir: tempfile::TempDir,
    remote: PathBuf,
    repo: PathBuf,
    service: TestController,
    project: ProjectId,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let remote = dir.path().join("remote.git");
        git(
            dir.path(),
            &[
                "init",
                "-q",
                "--bare",
                "-b",
                "main",
                remote.to_str().unwrap(),
            ],
        );
        let repo = dir.path().join("repo");
        git(
            dir.path(),
            &[
                "clone",
                "-q",
                remote.to_str().unwrap(),
                repo.to_str().unwrap(),
            ],
        );
        commit(&repo, "base.txt", "base\n");
        git(&repo, &["push", "-q", "origin", "main"]);
        let mut service = TestController::new(
            Store::new(dir.path().join("workspace.json")),
            Workspace::default(),
            dir.path(),
        )
        .unwrap();
        let project = service.add_project(&repo, "Example").unwrap();
        Self {
            dir,
            remote,
            repo,
            service,
            project,
        }
    }

    fn configure(&mut self, check: &str) {
        let settings = MergeAgentSettings {
            check_command: check.into(),
            ..Default::default()
        };
        self.service
            .configure_merge_agent(self.project, settings)
            .unwrap();
    }

    /// A worker session with its own worktree branched from origin/main.
    fn worker(&mut self, name: &str) -> (SessionId, PathBuf) {
        let path = self.dir.path().join(name);
        git(&self.repo, &["fetch", "-q", "origin"]);
        git(
            &self.repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                name,
                path.to_str().unwrap(),
                "origin/main",
            ],
        );
        let project = self.project;
        let path2 = path.clone();
        let id = self
            .service
            .commit(|w| {
                let id =
                    w.create_session(project, name, "", Provider::Codex, SessionRole::Worker)?;
                let s = w.session_mut(id)?;
                s.working_directory = Some(path2.clone());
                s.status = SessionStatus::Idle;
                Ok(id)
            })
            .unwrap();
        (id, path)
    }

    fn enqueue(&mut self, session: SessionId) -> IntegrationId {
        self.service
            .enqueue_merge(session, "Change".into())
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap()
    }

    fn job(&self, id: IntegrationId) -> &IntegrationJob {
        self.service
            .workspace
            .integrations
            .iter()
            .find(|j| j.id == id)
            .unwrap()
    }

    /// Poll like the GUI loop until nothing is running and nothing is waiting.
    fn settle(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            self.service.poll_merge_queue().unwrap();
            let idle = self.service.merge_runner.receiver.is_none()
                && !self
                    .service
                    .workspace
                    .integrations
                    .iter()
                    .any(|j| j.status.is_active() && j.status != IntegrationStatus::Resolving);
            if idle {
                return;
            }
            assert!(Instant::now() < deadline, "merge queue did not settle");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn remote_has(&self, sha: &str) -> bool {
        Command::new("git")
            .arg("-C")
            .arg(&self.remote)
            .args(["merge-base", "--is-ancestor", sha, "main"])
            .status()
            .unwrap()
            .success()
    }
}

#[test]
fn enqueue_pins_dedups_rejects_dirty_and_supersedes_older_submissions() {
    let mut f = Fixture::new();
    let (source, topic) = f.worker("topic");
    let first_sha = commit(&topic, "first.txt", "first\n");
    let first = f.enqueue(source);
    let again = f.service.enqueue_merge(source, "".into()).unwrap();
    assert_eq!(again["id"], json!(first));
    let pinned = format!("refs/forkyard/merge-queue/{first}/{first_sha}");
    assert_eq!(git(&f.repo, &["rev-parse", &pinned]), first_sha);
    std::fs::write(topic.join("draft"), "uncommitted").unwrap();
    assert!(f.service.enqueue_merge(source, "".into()).is_err());
    git(&topic, &["add", "draft"]);
    git(&topic, &["commit", "-q", "-m", "second"]);
    let second = f.enqueue(source);
    assert_eq!(f.job(first).status, IntegrationStatus::Superseded);
    assert_eq!(f.job(second).status, IntegrationStatus::Queued);
    assert!(
        Command::new("git")
            .arg("-C")
            .arg(&f.repo)
            .args(["rev-parse", "-q", "--verify", &pinned])
            .status()
            .unwrap()
            .code()
            != Some(0)
    );
}

#[test]
fn queue_waits_for_a_check_command_then_lands_mechanically() {
    let mut f = Fixture::new();
    let (source, topic) = f.worker("topic");
    let sha = commit(&topic, "feature.txt", "feature\n");
    let id = f.enqueue(source);
    f.settle();
    let job = f.job(id);
    assert_eq!(job.status, IntegrationStatus::Queued);
    let queued_at = job.merge.as_ref().unwrap().state_since;
    assert!(queued_at > 0);
    assert_eq!(f.service.workspace.pending_merges(f.project), 1);
    assert!(job.merge.as_ref().unwrap().step.contains("check command"));
    f.configure("test -f feature.txt");
    f.settle();
    let job = f.job(id);
    assert_eq!(
        job.status,
        IntegrationStatus::Landed,
        "{:?}",
        job.last_error
    );
    assert!(f.remote_has(&sha));
    // The registered repository sees the landing and the pin is released.
    assert!(forkyard_git::verify_merge_source(&job.merge.as_ref().unwrap().sources[0]).is_ok());
    // Its clean main checkout follows the target.
    assert_eq!(
        job.merge.as_ref().unwrap().sources[0]
            .local_branch
            .as_deref(),
        Some("main")
    );
    assert_eq!(git(&f.repo, &["rev-parse", "HEAD"]), sha);
    assert!(f.repo.join("feature.txt").exists());
    assert!(
        !f.service
            .workspace
            .sessions
            .iter()
            .any(|s| s.role == SessionRole::Integrator)
    );
    // History survives a reload.
    let restored = Store::new(f.dir.path().join("workspace.json"))
        .load()
        .unwrap();
    assert_eq!(restored.integrations[0].status, IntegrationStatus::Landed);
    assert!(restored.integrations[0].merge.as_ref().unwrap().state_since >= queued_at);
    assert_eq!(restored.pending_merges(f.project), 0);
}

#[test]
fn two_sessions_land_in_order_with_a_real_merge() {
    let mut f = Fixture::new();
    f.configure("test -f base.txt");
    let (a, a_path) = f.worker("a");
    let (b, b_path) = f.worker("b");
    let a_sha = commit(&a_path, "a.txt", "a\n");
    let b_sha = commit(&b_path, "b.txt", "b\n");
    let first = f.enqueue(a);
    let second = f.enqueue(b);
    f.settle();
    assert_eq!(f.job(first).status, IntegrationStatus::Landed);
    assert_eq!(
        f.job(second).status,
        IntegrationStatus::Landed,
        "{:?}",
        f.job(second).last_error
    );
    assert!(f.remote_has(&a_sha) && f.remote_has(&b_sha));
}

#[test]
fn conflict_is_sent_back_to_the_source_session_and_the_queue_moves_on() {
    let mut f = Fixture::new();
    f.configure("true");
    let (a, a_path) = f.worker("a");
    let (b, b_path) = f.worker("b");
    commit(&a_path, "base.txt", "a\n");
    commit(&b_path, "base.txt", "b\n");
    let (c, c_path) = f.worker("c");
    let c_sha = commit(&c_path, "c.txt", "c\n");
    let first = f.enqueue(a);
    let second = f.enqueue(b);
    let third = f.enqueue(c);
    // Route repairs without delivering: the test sessions have no live agent.
    // Deadline-based, like settle(): checks run on a busy machine in the queue.
    let deadline = Instant::now() + Duration::from_secs(60);
    while Instant::now() < deadline {
        f.service.drain_merge_receipts().unwrap();
        f.service.route_merge_repairs().unwrap();
        if f.service.merge_runner.receiver.is_none() {
            f.service.start_next_merge().unwrap();
        }
        if f.job(third).status.is_closed() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(f.job(first).status, IntegrationStatus::Landed);
    let blocked = f.job(second);
    assert_eq!(blocked.status, IntegrationStatus::Blocked);
    let repair = blocked.merge.as_ref().unwrap().repair.clone().unwrap();
    assert_eq!(repair.kind, MergeRepairKind::Conflict);
    assert_eq!(repair.delivered_to, Some(b));
    let prompt = repair.pending_prompt.unwrap();
    assert!(prompt.contains("base.txt") && prompt.contains("forkyard merge-queue enqueue"));
    assert!(blocked.last_error.as_deref().unwrap().contains("Sent to"));
    assert_eq!(f.job(third).status, IntegrationStatus::Landed);
    assert!(f.remote_has(&c_sha));

    // Only the submitting session can acknowledge; doing so drops the held fix request.
    assert!(f.service.acknowledge_merge_block(a, second).is_err());
    assert_eq!(
        f.service.acknowledge_merge_block(b, second).unwrap()["acknowledged"],
        true
    );
    let repair = f
        .job(second)
        .merge
        .as_ref()
        .unwrap()
        .repair
        .clone()
        .unwrap();
    assert!(repair.pending_prompt.is_none());
    assert_eq!(f.job(second).status, IntegrationStatus::Blocked);
    assert_eq!(
        f.service.acknowledge_merge_block(b, second).unwrap()["acknowledged"],
        false
    );

    // The worker merges main, fixes, and resubmits; the new item replaces the old one.
    git(&b_path, &["fetch", "-q", "origin"]);
    let _ = Command::new("git")
        .arg("-C")
        .arg(&b_path)
        .args(["merge", "-q", "origin/main"])
        .status();
    std::fs::write(b_path.join("base.txt"), "a and b\n").unwrap();
    git(&b_path, &["add", "."]);
    git(
        &b_path,
        &["-c", "core.editor=true", "commit", "-q", "--no-edit"],
    );
    let fixed = f.enqueue(b);
    assert_eq!(f.job(second).status, IntegrationStatus::Superseded);
    f.settle();
    assert_eq!(f.job(fixed).status, IntegrationStatus::Landed);
}

#[test]
fn any_agent_can_repair_and_takes_a_model_only_if_its_cli_does() {
    let mut f = Fixture::new();
    for adapter in forkyard_agents::adapters() {
        let provider = adapter.provider();
        let plain = MergeAgentSettings {
            provider,
            ..Default::default()
        };
        f.service
            .configure_merge_agent(f.project, plain.clone())
            .unwrap();
        let with_model = MergeAgentSettings {
            model: "some-model".into(),
            ..plain
        };
        assert_eq!(
            f.service
                .configure_merge_agent(f.project, with_model)
                .is_ok(),
            adapter.takes_model_options(),
            "{provider:?}"
        );
    }
}

#[test]
fn archived_source_gets_a_narrow_repair_agent_in_the_integration_clone() {
    let mut f = Fixture::new();
    // A model no CLI has: an agent installed on this machine cannot start work.
    let settings = MergeAgentSettings {
        check_command: "test -f fixed.txt".into(),
        model: "forkyard-test-model".into(),
        reasoning_effort: "low".into(),
        ..Default::default()
    };
    f.service
        .configure_merge_agent(f.project, settings.clone())
        .unwrap();
    let (a, a_path) = f.worker("a");
    commit(&a_path, "a.txt", "a\n");
    let id = f.enqueue(a);
    f.service
        .commit(|w| {
            w.session_mut(a)?.status = SessionStatus::Archived;
            Ok(())
        })
        .unwrap();
    for _ in 0..500 {
        f.service.drain_merge_receipts().unwrap();
        if f.service.merge_runner.receiver.is_none() {
            if f.job(id).status == IntegrationStatus::Resolving {
                break;
            }
            f.service.start_next_merge().unwrap();
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(f.job(id).status, IntegrationStatus::Resolving);
    // Routing creates the agent; starting it may fail in tests, which is fine here.
    let _ = f.service.route_merge_repairs();
    let work = f.job(id).merge.clone().unwrap();
    let agent = work.agent.expect("repair agent assigned");
    let session = f.service.workspace.session(agent).unwrap();
    assert_eq!(session.role, SessionRole::Integrator);
    assert_eq!(
        (session.provider, session.model_options.clone()),
        (settings.provider, settings.options())
    );
    assert_eq!(session.working_directory, work.progress[0].worktree);
    assert_eq!(work.repair_attempts, 1);
    let assignment = f.service.merge_assignment(agent).unwrap();
    assert_eq!(assignment["kind"], json!("check_failed"));
    assert!(f.service.merge_assignment(a).is_err());

    // The agent edits the clone and reports; Forkyard verifies, commits and lands it.
    let clone = work.progress[0].worktree.clone().unwrap();
    std::fs::write(clone.join("fixed.txt"), "ok\n").unwrap();
    f.service
        .commit(|w| {
            w.session_mut(agent)?.status = SessionStatus::Idle;
            Ok(())
        })
        .unwrap();
    f.service
        .finish_merge(agent, id, true, "Added the missing file".into())
        .unwrap();
    for _ in 0..500 {
        f.service.drain_merge_receipts().unwrap();
        if f.service.merge_runner.receiver.is_none() {
            if f.job(id).status.is_closed() {
                break;
            }
            f.service.start_next_merge().unwrap();
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        f.job(id).status,
        IntegrationStatus::Landed,
        "{:?}",
        f.job(id).last_error
    );
    assert_eq!(git(&f.remote, &["show", "main:fixed.txt"]), "ok");
}

#[test]
fn a_blocked_ancestor_from_another_session_holds_its_descendant_until_dismissed() {
    let mut f = Fixture::new();
    f.configure("true");
    let (parent, parent_path) = f.worker("parent");
    commit(&parent_path, "p.txt", "p\n");
    let parent_item = f.enqueue(parent);
    f.service
        .commit(|w| {
            let job = w
                .integrations
                .iter_mut()
                .find(|j| j.id == parent_item)
                .unwrap();
            block(job, "Failing check".into());
            Ok(())
        })
        .unwrap();
    // A second session builds on the parent's commit.
    let (child, child_path) = f.worker("child");
    git(&child_path, &["merge", "-q", "--ff-only", "parent"]);
    let child_sha = commit(&child_path, "c.txt", "c\n");
    let child_item = f.enqueue(child);
    f.settle();
    let held = f.job(child_item);
    assert_eq!(held.status, IntegrationStatus::Queued);
    assert!(
        held.merge.as_ref().unwrap().step.contains("builds on"),
        "{}",
        held.merge.as_ref().unwrap().step
    );
    assert!(!f.remote_has(&child_sha));
    f.service.dismiss_merge(parent_item).unwrap();
    f.settle();
    assert_eq!(f.job(child_item).status, IntegrationStatus::Landed);
    // Landing the child necessarily carries the parent's commit too.
    assert_eq!(git(&f.remote, &["show", "main:p.txt"]), "p");
}

#[test]
fn items_started_by_the_retired_merge_agent_are_blocked_not_resumed() {
    let mut f = Fixture::new();
    f.configure("true");
    let (a, a_path) = f.worker("a");
    commit(&a_path, "a.txt", "a\n");
    let id = f.enqueue(a);
    f.service
        .commit(|w| {
            w.integrations
                .iter_mut()
                .find(|j| j.id == id)
                .unwrap()
                .status = IntegrationStatus::Checking;
            Ok(())
        })
        .unwrap();
    f.service.poll_merge_queue().unwrap();
    let job = f.job(id);
    assert_eq!(job.status, IntegrationStatus::Blocked);
    assert!(
        job.last_error
            .as_deref()
            .unwrap()
            .contains("retired merge agent")
    );
    f.service.retry_merge(id).unwrap();
    f.settle();
    assert_eq!(f.job(id).status, IntegrationStatus::Landed);
}

#[test]
fn a_changed_target_reaches_existing_sessions_once_the_queue_is_empty() {
    let mut f = Fixture::new();
    git(&f.repo, &["branch", "release"]);
    git(&f.repo, &["push", "-q", "origin", "release"]);
    // Created while the project still landed on main, like every earlier session.
    let (source, topic) = f.worker("topic");
    let sha = commit(&topic, "feature.txt", "feature\n");
    let saved_target = |f: &Fixture| {
        f.service.workspace.session(source).unwrap().folders[0]
            .target_branch
            .clone()
    };
    assert_eq!(saved_target(&f).as_deref(), Some("main"));

    let unknown = f.service.set_merge_target(f.project, "missing");
    assert!(format!("{:#}", unknown.unwrap_err()).contains("was not found"));

    // An item captured for main keeps the target from changing under it.
    let waiting = f.enqueue(source);
    let refused = f.service.set_merge_target(f.project, "release");
    let refused = format!("{:#}", refused.unwrap_err());
    assert!(
        refused.contains("1 merge-queue item is still waiting to land on origin/main"),
        "{refused}"
    );
    f.service.set_merge_target(f.project, " main ").unwrap();
    assert_eq!(f.service.workspace.projects[0].target_branch, "main");

    f.service.dismiss_merge(waiting).unwrap();
    f.service.set_merge_target(f.project, "release").unwrap();
    assert_eq!(f.service.workspace.projects[0].target_branch, "release");
    assert_eq!(saved_target(&f).as_deref(), Some("main"));

    let id = f.enqueue(source);
    assert_ne!(id, waiting);
    let submitted = f.job(id).merge.as_ref().unwrap().sources[0].clone();
    assert_eq!(submitted.target, "release");
    assert_eq!(submitted.remote.as_deref(), Some("origin"));
    f.configure("test -f feature.txt");
    f.settle();
    let job = f.job(id);
    assert_eq!(
        job.status,
        IntegrationStatus::Landed,
        "{:?}",
        job.last_error
    );
    git(&f.remote, &["merge-base", "--is-ancestor", &sha, "release"]);
    assert!(!f.remote_has(&sha));
}
