//! Deterministic merge-queue executor.
//!
//! Git, checks, publishing and deployment are mechanical. The only judgment tasks,
//! resolving a textual conflict and fixing a failing check, are returned to the
//! caller as a [`MergeRepair`]; their results are verified here before anything lands.
//!
//! Invariants:
//! - The submitted commit lands together with all of its ancestors (merge or
//!   fast-forward). Nothing is cherry-picked, rebased, or merged with one side ignored.
//! - Only the exact candidate that passed the check command is published, without force.
//! - Every external mutation is preceded by an acknowledged receipt, and every step
//!   reconciles with the remote first, so a restart resumes instead of repeating.
mod commands;
mod deployment;

pub use commands::now;
use commands::{execute_with, git, output_tail, shell_args};
use deployment::github_deployment_probe;

use anyhow::{Context, Result, bail, ensure};
use forkyard_core::*;
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

/// Long enough for a cold Rust or JavaScript build with tests.
const CHECK_LIMIT: Duration = Duration::from_secs(45 * 60);
const DEPLOY_LIMIT: Duration = Duration::from_secs(45 * 60);
/// Verification after a deploy command is retried until this many seconds have passed.
const VERIFY_WINDOW: u64 = 15 * 60;
const POLL_SECONDS: u64 = 15;
/// Consecutive target races before the item waits for a later poll.
const RACE_LIMIT: usize = 5;

type Save<'a> = dyn FnMut(&IntegrationJob) -> Result<()> + 'a;

/// Persistent per-project integration clone for one registered repository.
/// Reusing it keeps ignored build caches (node_modules, target) between items.
pub fn clone_dir(scratch: &Path, project: ProjectId, repository: &Path) -> PathBuf {
    // FNV-1a: stable across Rust releases, unlike DefaultHasher.
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in repository.as_os_str().as_encoded_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    let name = repository
        .file_name()
        .map(|n| {
            n.to_string_lossy()
                .chars()
                .map(|c| {
                    if c.is_ascii_alphanumeric() || "-_".contains(c) {
                        c
                    } else {
                        '-'
                    }
                })
                .collect::<String>()
        })
        .unwrap_or_else(|| "repository".into());
    scratch
        .join(project.to_string())
        .join(format!("{name}-{hash:016x}"))
}

fn pinned_ref(job: &IntegrationJob, source: &MergeSource) -> String {
    format!("refs/forkyard/merge-queue/{}/{}", job.id, source.commit)
}

fn work(job: &mut IntegrationJob) -> &mut MergeWork {
    job.merge
        .as_mut()
        .expect("merge queue items carry MergeWork")
}

fn step(
    job: &mut IntegrationJob,
    status: IntegrationStatus,
    text: &str,
    save: &mut Save,
) -> Result<()> {
    job.status = status;
    work(job).step = text.into();
    save(job)
}

fn wait(job: &mut IntegrationJob, text: &str, save: &mut Save) -> Result<()> {
    let work = work(job);
    work.step = text.into();
    work.next_poll = now() + POLL_SECONDS;
    save(job)
}

/// Advance the item as far as it can go without judgment or waiting.
///
/// On return the job is either `Landed`, still active with `next_poll` set
/// (waiting on a remote), or `Resolving` with `merge.repair` describing the
/// judgment task. Errors mean the item should be blocked for the user.
pub fn run(job: &mut IntegrationJob, scratch: &Path, save: &mut Save) -> Result<()> {
    let policy = job
        .merge
        .as_ref()
        .and_then(|w| w.policy.clone())
        .context("Merge item has no policy snapshot")?;
    policy.ready()?;
    {
        let work = work(job);
        let sources = work.sources.len();
        work.progress.resize(sources, MergeProgress::default());
        work.next_poll = 0;
    }
    let count = work(job).sources.len();
    for i in 0..count {
        if work(job).progress[i].landed.is_none() && !land(job, i, &policy, scratch, save)? {
            return Ok(());
        }
    }
    for i in 0..count {
        if !work(job).progress[i].deployed && !deploy(job, i, &policy, scratch, save)? {
            return Ok(());
        }
    }
    job.last_error = None;
    let landed: Vec<String> = work(job)
        .progress
        .iter()
        .filter_map(|p| p.landed.clone())
        .collect();
    let behind: String = {
        let work = work(job);
        work.sources
            .iter()
            .zip(&work.progress)
            .filter_map(|(source, progress)| {
                Some(format!(
                    ". Local {} was not fast-forwarded: {}",
                    source.local_branch.as_deref()?,
                    progress.local_sync.as_deref()?
                ))
            })
            .collect()
    };
    work(job).result = Some(format!(
        "Landed {}{}{behind}",
        landed
            .iter()
            .map(|sha| sha.chars().take(10).collect::<String>())
            .collect::<Vec<_>>()
            .join(", "),
        match policy.deployment {
            DeploymentMode::None => String::new(),
            _ => " and verified deployment".into(),
        }
    ));
    work(job).state_since = now();
    step(job, IntegrationStatus::Landed, "Landed", save)
}

/// Prepare (or refresh) the integration clone: `source` is the registered
/// repository, `publish` is where the target lives.
fn prepare_clone(dir: &Path, source: &MergeSource) -> Result<()> {
    let repository = source
        .repository
        .to_str()
        .context("Repository path is not UTF-8")?;
    if !dir.join(".git").exists() {
        if dir.exists() {
            std::fs::remove_dir_all(dir).with_context(|| {
                format!("Remove incomplete integration clone {}", dir.display())
            })?;
        }
        std::fs::create_dir_all(dir.parent().context("Clone path has no parent")?)?;
        let parent = dir.parent().unwrap();
        git(
            parent,
            &[
                "clone",
                "--no-checkout",
                "--origin",
                "source",
                repository,
                dir.to_str().context("Clone path is not UTF-8")?,
            ],
        )?;
        if git(dir, &["config", "user.name"]).is_err() {
            git(dir, &["config", "user.name", "Forkyard merge queue"])?;
        }
        if git(dir, &["config", "user.email"]).is_err() {
            git(
                dir,
                &["config", "user.email", "merge-queue@forkyard.invalid"],
            )?;
        }
    }
    git(dir, &["remote", "set-url", "source", repository])?;
    let publish = match &source.remote {
        Some(remote) => git(&source.repository, &["remote", "get-url", "--push", remote])?,
        None => repository.to_owned(),
    };
    if git(dir, &["remote", "get-url", "publish"]).is_ok() {
        git(dir, &["remote", "set-url", "publish", &publish])?;
    } else {
        git(dir, &["remote", "add", "publish", &publish])?;
    }
    // Fetch from the remote's fetch URL; pushes use its push URL.
    if let Some(remote) = &source.remote {
        let fetch = git(&source.repository, &["remote", "get-url", remote])?;
        git(dir, &["config", "remote.publish.url", &fetch])?;
        git(dir, &["config", "remote.publish.pushurl", &publish])?;
    }
    Ok(())
}

fn fetch_target(dir: &Path, source: &MergeSource) -> Result<String> {
    let spec = format!("+refs/heads/{0}:refs/remotes/publish/{0}", source.target);
    git(dir, &["fetch", "--no-tags", "publish", &spec])?;
    git(
        dir,
        &[
            "rev-parse",
            &format!("refs/remotes/publish/{}", source.target),
        ],
    )
}

fn ancestor(dir: &Path, a: &str, b: &str) -> bool {
    git(dir, &["merge-base", "--is-ancestor", a, b]).is_ok()
}

/// The first target revision (first-parent) that contains `commit`.
fn first_containing(dir: &Path, commit: &str, target: &str) -> Result<String> {
    let range = format!("{commit}..{target}");
    let descendants = git(
        dir,
        &[
            "rev-list",
            "--reverse",
            "--first-parent",
            "--ancestry-path",
            &range,
        ],
    )?;
    if let Some(first) = descendants.lines().next() {
        let parent = git(dir, &["rev-parse", &format!("{first}^1")])?;
        if parent != commit {
            return Ok(first.to_owned());
        }
    }
    Ok(commit.to_owned())
}

/// Discard anything a previous item or repair left behind. Ignored caches survive.
fn reset_clone(dir: &Path, to: &str) -> Result<()> {
    let _ = git(dir, &["merge", "--abort"]);
    git(dir, &["reset", "--hard", "--quiet"]).ok();
    git(dir, &["clean", "-ffd", "--quiet"])?;
    git(dir, &["checkout", "--quiet", "--detach", "--force", to])?;
    Ok(())
}

fn unmerged(dir: &Path) -> Result<Vec<String>> {
    Ok(git(dir, &["diff", "--name-only", "--diff-filter=U"])?
        .lines()
        .map(str::to_owned)
        .collect())
}

fn merge_message(job: &IntegrationJob, source: &MergeSource) -> String {
    let summary = job
        .merge
        .as_ref()
        .map(|w| w.summary.lines().next().unwrap_or("").trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            format!(
                "queued commit {}",
                &source.commit[..source.commit.len().min(10)]
            )
        });
    let summary: String = summary.chars().take(72).collect();
    format!(
        "Merge queue: {summary}\n\nQueued-Item: {}\nSource-Commit: {}",
        job.id, source.commit
    )
}

fn needs_repair(
    job: &mut IntegrationJob,
    i: usize,
    kind: MergeRepairKind,
    paths: Vec<String>,
    detail: String,
    save: &mut Save,
) -> Result<bool> {
    let text = match kind {
        MergeRepairKind::Conflict => "Merge conflict needs resolution",
        MergeRepairKind::CheckFailed => "Checks failed on the merged result",
    };
    work(job).repair = Some(MergeRepair {
        kind,
        source: i,
        paths,
        detail,
        delivered_to: None,
        pending_prompt: None,
        agent_resolved: false,
    });
    step(job, IntegrationStatus::Resolving, text, save)?;
    Ok(false)
}

/// Commit a repair agent's edits after verifying they stay within its mandate.
fn finalize_repair(job: &mut IntegrationJob, i: usize, dir: &Path, save: &mut Save) -> Result<()> {
    let repair = work(job).repair.clone().context("No repair to finalize")?;
    ensure!(repair.source == i, "Repair belongs to another repository");
    match repair.kind {
        MergeRepairKind::Conflict => {
            ensure!(
                git(dir, &["rev-parse", "-q", "--verify", "MERGE_HEAD"]).is_ok(),
                "The conflicted merge is no longer in progress in {}; retry the item",
                dir.display()
            );
            for path in &repair.paths {
                let file = dir.join(path);
                if file.exists() {
                    let text = std::fs::read(&file).unwrap_or_default();
                    let text = String::from_utf8_lossy(&text);
                    ensure!(
                        !text
                            .lines()
                            .any(|l| l.starts_with("<<<<<<< ") || l.starts_with(">>>>>>> ")),
                        "Conflict markers remain in {path}"
                    );
                }
                git(dir, &["add", "--all", "--", path])?;
            }
            ensure!(unmerged(dir)?.is_empty(), "Unresolved conflicts remain");
            // Untracked files (build output from a check the agent ran) are not committed.
            let stray = git(dir, &["status", "--porcelain", "--untracked-files=no"])?
                .lines()
                .filter(|l| {
                    !l.starts_with("M ")
                        && !l.starts_with("A ")
                        && !l.starts_with("D ")
                        && !l.starts_with("R ")
                })
                .map(str::to_owned)
                .collect::<Vec<_>>();
            ensure!(
                stray.is_empty(),
                "The repair changed files outside the conflicts: {}",
                stray.join(", ")
            );
            git(dir, &["commit", "--no-edit", "--quiet"])?;
            // Compare the recorded merge with Git's own automatic merge.
            let touched = git(
                dir,
                &["show", "--remerge-diff", "--format=", "--name-only", "HEAD"],
            )?;
            let outside: Vec<&str> = touched
                .lines()
                .filter(|p| !p.is_empty() && !repair.paths.iter().any(|c| c == p))
                .collect();
            if !outside.is_empty() {
                git(dir, &["reset", "--hard", "--quiet", "HEAD^1"])?;
                bail!(
                    "The conflict resolution also changed {}; only conflicted files may change",
                    outside.join(", ")
                );
            }
        }
        MergeRepairKind::CheckFailed => {
            let candidate = work(job).progress[i]
                .candidate
                .clone()
                .context("No candidate to repair")?;
            ensure!(
                git(dir, &["rev-parse", "HEAD"])? == candidate,
                "The repair changed HEAD; edit files without committing"
            );
            git(dir, &["add", "--all"])?;
            ensure!(
                !git(dir, &["diff", "--cached", "--name-only"])?.is_empty(),
                "The repair agent reported success without changing any files"
            );
            git(
                dir,
                &[
                    "commit",
                    "--quiet",
                    "-m",
                    &format!(
                        "Merge queue repair: fix checks for queued item\n\nQueued-Item: {}\nSource-Commit: {}",
                        job.id,
                        job.merge.as_ref().unwrap().sources[i].commit
                    ),
                ],
            )?;
        }
    }
    let head = git(dir, &["rev-parse", "HEAD"])?;
    let work = work(job);
    work.repair = None;
    work.progress[i].candidate = Some(head);
    work.progress[i].checked = None;
    save(job)
}

/// Build, check and publish one source. Returns false when the item must stop here.
fn land(
    job: &mut IntegrationJob,
    i: usize,
    policy: &MergeAgentSettings,
    scratch: &Path,
    save: &mut Save,
) -> Result<bool> {
    let source = work(job).sources[i].clone();
    let dir = clone_dir(scratch, job.project_id, &source.repository);
    step(
        job,
        IntegrationStatus::Preparing,
        "Fetching the latest target",
        save,
    )?;
    prepare_clone(&dir, &source)?;
    work(job).progress[i].worktree = Some(dir.clone());
    git(
        &dir,
        &["fetch", "--no-tags", "source", &pinned_ref(job, &source)],
    )
    .or_else(|_| git(&dir, &["fetch", "--no-tags", "source", &source.commit]))
    .with_context(|| format!("Fetch the submitted commit {}", source.commit))?;
    git(
        &dir,
        &["cat-file", "-e", &format!("{}^{{commit}}", source.commit)],
    )?;

    for _ in 0..RACE_LIMIT {
        let base = fetch_target(&dir, &source)?;
        // Reconcile first: the commit may already be on the target (an earlier
        // item contained it, or a previous run published before its receipt).
        if ancestor(&dir, &source.commit, &base) {
            let landed = work(job).progress[i]
                .candidate
                .clone()
                .filter(|c| ancestor(&dir, c, &base))
                .unwrap_or(first_containing(&dir, &source.commit, &base)?);
            work(job).progress[i].landed = Some(landed);
            refresh_registered(job, i, &source)?;
            save(job)?;
            return Ok(true);
        }

        let resolved = work(job)
            .repair
            .as_ref()
            .is_some_and(|r| r.agent_resolved && r.source == i);
        if resolved {
            step(
                job,
                IntegrationStatus::Preparing,
                "Verifying the repair",
                save,
            )?;
            finalize_repair(job, i, &dir, save)?;
        }
        let progress = work(job).progress[i].clone();
        let reusable = progress.base.as_deref() == Some(base.as_str())
            && progress
                .candidate
                .as_deref()
                .is_some_and(|c| git(&dir, &["rev-parse", "HEAD"]).is_ok_and(|h| h == c));
        if !reusable {
            step(
                job,
                IntegrationStatus::Preparing,
                "Merging onto the latest target",
                save,
            )?;
            reset_clone(&dir, &base)?;
            let candidate = if ancestor(&dir, &base, &source.commit) {
                git(&dir, &["checkout", "--quiet", "--detach", &source.commit])?;
                source.commit.clone()
            } else {
                let message = merge_message(job, &source);
                if let Err(error) = git(
                    &dir,
                    &[
                        "merge",
                        "--no-ff",
                        "--no-edit",
                        "-m",
                        &message,
                        &source.commit,
                    ],
                ) {
                    let paths = unmerged(&dir)?;
                    ensure!(
                        !paths.is_empty(),
                        "Merge failed without conflicts: {error:#}"
                    );
                    let progress = &mut work(job).progress[i];
                    progress.base = Some(base.clone());
                    progress.candidate = None;
                    progress.checked = None;
                    let detail = format!(
                        "Merging {} onto {}/{} at {} conflicts in: {}",
                        source.commit,
                        source.remote.as_deref().unwrap_or("local"),
                        source.target,
                        base,
                        paths.join(", ")
                    );
                    return needs_repair(job, i, MergeRepairKind::Conflict, paths, detail, save);
                }
                git(&dir, &["rev-parse", "HEAD"])?
            };
            let progress = &mut work(job).progress[i];
            progress.base = Some(base.clone());
            progress.candidate = Some(candidate);
            progress.checked = None;
            save(job)?;
        }
        let candidate = work(job).progress[i].candidate.clone().unwrap();

        if work(job).progress[i].checked.as_deref() != Some(candidate.as_str()) {
            step(
                job,
                IntegrationStatus::Checking,
                "Running checks on the merged result",
                save,
            )?;
            let (program, args) = shell_args(&policy.check_command);
            let (status, output) = execute_with(
                program,
                &args,
                &dir,
                None,
                &[
                    ("FORKYARD_MERGE_BASE", &base),
                    ("FORKYARD_MERGE_CANDIDATE", &candidate),
                    ("FORKYARD_MERGE_SOURCE", &source.commit),
                ],
                CHECK_LIMIT,
            )?;
            let tail = output_tail(output)?;
            if !status.success() {
                return needs_repair(job, i, MergeRepairKind::CheckFailed, vec![], tail, save);
            }
            ensure!(
                git(&dir, &["rev-parse", "HEAD"])? == candidate,
                "The check command moved HEAD; checks must not commit"
            );
            let dirty = git(&dir, &["status", "--porcelain", "--untracked-files=no"])?;
            if !dirty.is_empty() {
                return needs_repair(
                    job,
                    i,
                    MergeRepairKind::CheckFailed,
                    vec![],
                    format!(
                        "The check command modified tracked files, so the tested tree differs from the commit:\n{dirty}"
                    ),
                    save,
                );
            }
            work(job).progress[i].checked = Some(candidate.clone());
            save(job)?;
        }

        step(
            job,
            IntegrationStatus::ReadyToLand,
            "Publishing the checked commit",
            save,
        )?;
        if publish(job, &dir, &source, &candidate)? {
            work(job).progress[i].landed = Some(candidate.clone());
            save(job)?;
            refresh_registered(job, i, &source)?;
            let base = fetch_target(&dir, &source)?;
            ensure!(
                ancestor(&dir, &source.commit, &base),
                "Published {} but the target does not contain the submitted commit",
                candidate
            );
            return Ok(true);
        }
        // The target moved: rebuild on the new target and check again.
        work(job).progress[i].candidate = None;
        work(job).progress[i].checked = None;
        save(job)?;
    }
    wait(job, "The target keeps moving; retrying shortly", save)?;
    Ok(false)
}

/// Fast-forward the target to the candidate without force. Returns false when the target moved.
fn publish(
    job: &IntegrationJob,
    dir: &Path,
    source: &MergeSource,
    candidate: &str,
) -> Result<bool> {
    let spec = format!("{candidate}:refs/heads/{}", source.target);
    let pushed = git(dir, &["push", "--porcelain", "publish", &spec]);
    if pushed.is_ok() {
        return Ok(true);
    }
    let error = pushed.unwrap_err();
    let current = fetch_target(dir, source)?;
    if ancestor(dir, candidate, &current) {
        return Ok(true); // Pushed, but the acknowledgement was lost.
    }
    if !ancestor(dir, &current, candidate) {
        return Ok(false); // Target advanced.
    }
    if source.remote.is_some() {
        return Err(error.context(
            "The target rejected an ordinary fast-forward push; check branch protection",
        ));
    }
    // A local target branch that is checked out cannot receive a push. Fast-forward
    // that checkout instead, but only when it has no local changes.
    let checkout = checkout_of(&source.repository, &source.target)?
        .ok_or_else(|| error.context("Could not update the local target branch"))?;
    ensure!(
        git(
            &checkout,
            &["status", "--porcelain", "--untracked-files=no"]
        )?
        .is_empty(),
        "{} has local changes on {}; commit or stash them so the queue can fast-forward it",
        checkout.display(),
        source.target
    );
    let landing = format!("refs/forkyard/merge-queue/{}/landing", job.id);
    git(
        dir,
        &[
            "push",
            "--force",
            "publish",
            &format!("{candidate}:{landing}"),
        ],
    )?;
    let result = git(&checkout, &["merge", "--ff-only", "--quiet", candidate]);
    let _ = git(&source.repository, &["update-ref", "-d", &landing]);
    result.map(|_| true)
}

/// The worktree of `repository` that has `branch` checked out, if any.
fn checkout_of(repository: &Path, branch: &str) -> Result<Option<PathBuf>> {
    let listing = git(repository, &["worktree", "list", "--porcelain"])?;
    let branch = format!("branch refs/heads/{branch}");
    Ok(listing
        .split("\n\n")
        .find(|entry| entry.lines().any(|l| l == branch))
        .and_then(|entry| {
            entry
                .lines()
                .next()?
                .strip_prefix("worktree ")
                .map(PathBuf::from)
        }))
}

/// Keep the registered repository current with a landing: refresh its tracking ref so
/// ancestry checks see it, then let its local target branch follow.
fn refresh_registered(job: &mut IntegrationJob, i: usize, source: &MergeSource) -> Result<()> {
    if let Some(remote) = &source.remote {
        let spec = format!("+refs/heads/{0}:refs/remotes/{remote}/{0}", source.target);
        git(&source.repository, &["fetch", "--no-tags", remote, &spec])?;
    }
    work(job).progress[i].local_sync = follow_target(source).err().map(|e| format!("{e:#}"));
    Ok(())
}

/// Fast-forward the local branch that tracks the remote target, like `git pull --ff-only`
/// in its checkout. An error explains why it was left alone; it never blocks the item,
/// because the landing has already happened.
fn follow_target(source: &MergeSource) -> Result<()> {
    let (Some(remote), Some(branch)) = (&source.remote, &source.local_branch) else {
        return Ok(());
    };
    let repository = &source.repository;
    let upstream = format!("refs/remotes/{remote}/{}", source.target);
    let target = git(
        repository,
        &["rev-parse", &format!("{upstream}^{{commit}}")],
    )?;
    let local = git(
        repository,
        &["rev-parse", &format!("refs/heads/{branch}^{{commit}}")],
    )?;
    if ancestor(repository, &target, &local) {
        return Ok(()); // Already contains the target.
    }
    ensure!(
        ancestor(repository, &local, &target),
        "it has commits that are not on {remote}/{}",
        source.target
    );
    match checkout_of(repository, branch)? {
        Some(checkout) => {
            ensure!(
                git(
                    &checkout,
                    &["status", "--porcelain", "--untracked-files=no"]
                )?
                .is_empty(),
                "{} has uncommitted changes",
                checkout.display()
            );
            git(&checkout, &["merge", "--ff-only", "--quiet", &target])?;
        }
        // Fetching into the branch refuses anything but a fast-forward, and a branch
        // that a worktree is rebasing or bisecting.
        None => {
            git(
                repository,
                &[
                    "fetch",
                    "--quiet",
                    "--no-tags",
                    "--no-write-fetch-head",
                    ".",
                    &format!("{upstream}:refs/heads/{branch}"),
                ],
            )?;
        }
    }
    Ok(())
}

fn deploy(
    job: &mut IntegrationJob,
    i: usize,
    policy: &MergeAgentSettings,
    scratch: &Path,
    save: &mut Save,
) -> Result<bool> {
    let source = work(job).sources[i].clone();
    let sha = work(job).progress[i]
        .landed
        .clone()
        .context("Deployment requires a confirmed landing")?;
    match policy.deployment {
        DeploymentMode::None => {}
        DeploymentMode::GithubActions | DeploymentMode::GithubDeployment => {
            step(
                job,
                IntegrationStatus::ReadyToLand,
                "Verifying deployment",
                save,
            )?;
            let remote = source
                .remote
                .as_deref()
                .context("Hosting-provider deployment needs a Git remote")?;
            let probe = github_deployment_probe(
                &source.repository,
                remote,
                &source.target,
                policy.deployment,
                &policy.workflow,
                &sha,
            )?;
            if probe.url.is_some() {
                work(job).progress[i].deployment_url = probe.url;
            }
            if let Some(text) = probe.waiting {
                wait(job, text, save)?;
                return Ok(false);
            }
        }
        DeploymentMode::Command => {
            let dir = clone_dir(scratch, job.project_id, &source.repository);
            reset_clone(&dir, &sha)?;
            let run = |script: &str, limit| -> Result<(bool, String)> {
                let (program, args) = shell_args(script);
                let (status, output) = execute_with(program, &args, &dir, Some(&sha), &[], limit)?;
                Ok((status.success(), output_tail(output)?))
            };
            if !work(job).progress[i].deploy_started {
                // Never replay an arbitrary deploy command: record intent first.
                let progress = &mut work(job).progress[i];
                progress.deploy_started = true;
                progress.deploy_started_at = now();
                step(job, IntegrationStatus::ReadyToLand, "Deploying", save)?;
                let (ok, tail) = run(&policy.deploy_command, DEPLOY_LIMIT)?;
                ensure!(
                    ok,
                    "Deploy command failed. It will not be repeated automatically; inspect, then retry verification.\n{tail}"
                );
            }
            step(
                job,
                IntegrationStatus::ReadyToLand,
                "Verifying deployment",
                save,
            )?;
            let (ok, tail) = run(&policy.verify_command, Duration::from_secs(600))?;
            if !ok {
                let started = work(job).progress[i].deploy_started_at;
                ensure!(
                    now().saturating_sub(started) < VERIFY_WINDOW,
                    "Deployment verification still fails after {} minutes. The deploy command will not be repeated automatically.\n{tail}",
                    VERIFY_WINDOW / 60
                );
                wait(job, "Waiting for the deployment to verify", save)?;
                return Ok(false);
            }
        }
    }
    work(job).progress[i].deployed = true;
    save(job)?;
    Ok(true)
}

#[cfg(all(test, unix))]
mod tests;
