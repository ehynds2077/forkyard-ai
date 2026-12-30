//! Project merge queues. Integration, checks, publishing and deployment are
//! mechanical (the [`steps`] module). Language models only repair:
//! the session that wrote the code gets conflicts and failing checks first; a
//! narrow repair agent works in Forkyard's integration clone when that session is gone.
pub(crate) mod steps;
use crate::controller::Controller;
use crate::session_activity;
use anyhow::{Context, Result, ensure};
use forkyard_agents::adapter;
use forkyard_core::*;
use forkyard_protocol::activity::Group;
use serde_json::{Value, json};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// Agent repairs per item before it is blocked for the user.
const AGENT_REPAIRS: u8 = 2;

pub struct MergeReceipt {
    pub job: IntegrationJob,
    pub acknowledge: mpsc::SyncSender<std::result::Result<(), String>>,
}

#[derive(Default)]
pub struct MergeRunner {
    pub receiver: Option<mpsc::Receiver<MergeReceipt>>,
    pub active: Option<IntegrationId>,
}

fn short(sha: &str) -> &str {
    &sha[..sha.len().min(10)]
}

fn merge_job(state: &mut Workspace, id: IntegrationId) -> Result<&mut IntegrationJob> {
    state
        .integrations
        .iter_mut()
        .find(|j| j.id == id)
        .context("Missing merge item")
}

fn block(job: &mut IntegrationJob, reason: String) {
    job.status = IntegrationStatus::Blocked;
    job.last_error = Some(reason);
    if let Some(work) = job.merge.as_mut() {
        work.state_since = steps::now();
        work.next_poll = 0;
    }
}

fn target_name(source: &MergeSource) -> String {
    source.remote.as_ref().map_or_else(
        || source.target.clone(),
        |r| format!("{r}/{}", source.target),
    )
}

fn source_prompt(job: &IntegrationJob, repair: &MergeRepair, check: &str) -> String {
    let work = job.merge.as_ref().unwrap();
    let source = &work.sources[repair.source];
    let target = target_name(source);
    let problem = match repair.kind {
        MergeRepairKind::Conflict => format!(
            "Merging your commit {} into {target} conflicts in:\n{}",
            short(&source.commit),
            repair
                .paths
                .iter()
                .map(|p| format!("- {p}"))
                .collect::<Vec<_>>()
                .join("\n")
        ),
        MergeRepairKind::CheckFailed => format!(
            "Your commit {} merged cleanly into {target}, but the project check failed on the merged result.\nCheck command: {check}\nOutput (tail):\n{}",
            short(&source.commit),
            repair.detail
        ),
    };
    format!(
        "Forkyard merge queue: your submission could not land.\n\n{problem}\n\nIn {}, fetch and merge the latest {target} into your branch (merge, do not rebase or rewrite submitted commits), resolve it keeping the intent of both sides, run `{check}`, and commit. Then run `forkyard merge-queue enqueue --summary \"...\"` again and follow it with `forkyard merge-queue status --watch --mine`; the new submission replaces this one. If the fix needs a decision from the user, ask them instead.",
        source.repository.display()
    )
}

impl Controller {
    pub(crate) fn enqueue_merge(&mut self, actor: SessionId, summary: String) -> Result<Value> {
        self.enqueue_merge_at(actor, summary, None)
    }
    pub(crate) fn enqueue_merge_at(
        &mut self,
        actor: SessionId,
        summary: String,
        reviewed: Option<&str>,
    ) -> Result<Value> {
        let session = self.workspace.session(actor)?;
        ensure!(
            session.kind == SessionKind::Agent
                && session.role == SessionRole::Worker
                && !session.is_archived()
                && !session.subsession
                && !session.bulk_worktree_cleanup
                && !session.worktree_review
                && !session.archive_requested
                && session.status != SessionStatus::Provisioning,
            "Only active project workers can submit committed work"
        );
        let project = self
            .workspace
            .projects
            .iter()
            .find(|p| p.id == session.project_id && p.is_user_project())
            .context("Choose a project")?;
        let folders = if session.folders.is_empty() {
            project.folders()
        } else {
            session.folders.clone()
        };
        let working = self.workspace.working_folders(actor)?;
        let mut sources = Vec::new();
        for (folder, checkout) in folders.iter().zip(working) {
            // The project's target now, not the copy this session was created with.
            let target = match project
                .target_for(&folder.path)
                .or(folder.target_branch.as_deref())
            {
                Some(target) => target.to_owned(),
                None if forkyard_git::checkout(&folder.path)?.is_some() => {
                    forkyard_git::Repository::discover(&folder.path)?.target_branch
                }
                None => continue,
            };
            sources.push(forkyard_git::merge_source(
                &folder.path,
                &checkout,
                &target,
            )?);
        }
        let first = sources
            .first()
            .context("This project needs a Git commit to queue")?;
        let project_id = project.id;
        let ready = project.merge_agent.ready().err().map(|e| format!("{e:#}"));
        let source_commit = first.commit.clone();
        if let Some(expected) = reviewed {
            ensure!(
                sources.len() == 1,
                "Only the primary repository was reviewed. Submit multi-folder changes from the session."
            );
            ensure!(
                source_commit == expected,
                "The branch changed since review. Review the new commit before submitting."
            );
        }
        if let Some(existing) = self.workspace.integrations.iter().rev().find(|j| {
            j.session_id == actor
                && j.status != IntegrationStatus::Superseded
                && j.merge.as_ref().is_some_and(|m| m.sources == sources)
        }) {
            return Ok(
                json!({"id":existing.id,"status":existing.status,"detail":existing.last_error,"already_submitted":true}),
            );
        }
        let id = uuid::Uuid::new_v4();
        for (index, source) in sources.iter().enumerate() {
            if let Err(error) = forkyard_git::pin_merge_source(source, id) {
                for pinned in &sources[..index] {
                    let _ = forkyard_git::release_merge_source(pinned, id);
                }
                return Err(error);
            }
        }
        // A newer submission from the same session that contains an earlier one
        // replaces it: landing the newer commit lands the earlier commits with it.
        let replaced: Vec<IntegrationJob> = self
            .workspace
            .integrations
            .iter()
            .filter(|j| {
                j.session_id == actor
                    && matches!(
                        j.status,
                        IntegrationStatus::Queued | IntegrationStatus::Blocked
                    )
                    && j.merge.as_ref().is_some_and(|old| {
                        old.sources.len() == sources.len()
                            && old.sources.iter().zip(&sources).all(|(o, n)| {
                                o.repository == n.repository
                                    && o.target == n.target
                                    && forkyard_git::is_ancestor(
                                        &n.repository,
                                        &o.commit,
                                        &n.commit,
                                    )
                            })
                    })
            })
            .cloned()
            .collect();
        let now = steps::now();
        let result = self.commit(|state| {
            for old in &replaced {
                let job = merge_job(state, old.id)?;
                job.status = IntegrationStatus::Superseded;
                job.last_error = None;
                let work = job.merge.as_mut().unwrap();
                work.state_since = now;
                work.repair = None;
                work.result = Some(format!(
                    "Replaced by a newer submission ({})",
                    short(&source_commit)
                ));
            }
            state.integrations.push(IntegrationJob {
                id,
                project_id,
                session_id: actor,
                source_commit,
                status: IntegrationStatus::Queued,
                last_error: None,
                merge: Some(MergeWork {
                    sources: sources.clone(),
                    summary,
                    state_since: now,
                    agent: None,
                    result: None,
                    progress: vec![],
                    policy: None,
                    step: String::new(),
                    repair: None,
                    repair_attempts: 0,
                    next_poll: 0,
                }),
            });
            Ok(())
        });
        if let Err(error) = result {
            for source in &sources {
                let _ = forkyard_git::release_merge_source(source, id);
            }
            return Err(error);
        }
        for old in &replaced {
            for source in &old.merge.as_ref().unwrap().sources {
                let _ = forkyard_git::release_merge_source(source, old.id);
            }
        }
        (self.wake)();
        let mut reply = json!({"id":id,"status":"queued","replaced":replaced.iter().map(|j| j.id).collect::<Vec<_>>(),"instruction":"Now run `forkyard merge-queue status --watch --mine` and wait for it. Forkyard merges, checks, publishes and deploys this commit; the watch ends when it has shipped (report that it is live) or blocked (fix it, commit, enqueue again and watch again, or ask the user if the fix needs their decision). If the watch exits with code 2 it is still in progress: run it again."});
        if let Some(problem) = ready {
            reply["warning"] = json!(problem);
        }
        Ok(reply)
    }

    /// The source session saw its block while watching the queue, so the fix
    /// request held for it would only repeat what it already knows.
    pub(crate) fn acknowledge_merge_block(
        &mut self,
        actor: SessionId,
        id: IntegrationId,
    ) -> Result<Value> {
        let job = self
            .workspace
            .integrations
            .iter()
            .find(|j| j.id == id)
            .context("No such merge-queue item")?;
        let repair = job.merge.as_ref().and_then(|w| w.repair.as_ref());
        ensure!(
            job.session_id == actor || repair.and_then(|r| r.delivered_to) == Some(actor),
            "Only the submitting session can acknowledge its blocked item"
        );
        if job.status != IntegrationStatus::Blocked
            || repair.is_none_or(|r| r.pending_prompt.is_none())
        {
            return Ok(json!({"acknowledged": false}));
        }
        self.commit(|state| {
            if let Some(r) = merge_job(state, id)?
                .merge
                .as_mut()
                .and_then(|w| w.repair.as_mut())
            {
                r.pending_prompt = None;
            }
            Ok(())
        })?;
        Ok(json!({"acknowledged": true}))
    }

    pub fn configure_merge_agent(
        &mut self,
        project: ProjectId,
        settings: MergeAgentSettings,
    ) -> Result<()> {
        settings.validate()?;
        ensure!(
            settings.options().is_none() || adapter(settings.provider).takes_model_options(),
            "Forkyard cannot choose a model for {}",
            settings.provider.label()
        );
        self.commit(|w| {
            w.projects
                .iter_mut()
                .find(|p| p.id == project && p.is_user_project())
                .context("Project not found")?
                .merge_agent = settings;
            Ok(())
        })?;
        (self.wake)();
        Ok(())
    }

    /// Change the branch the project's primary repository lands on. Existing
    /// sessions follow it, since `enqueue_merge` reads the project's target.
    pub fn set_merge_target(&mut self, project: ProjectId, branch: &str) -> Result<()> {
        let branch = branch.trim();
        let saved = self
            .workspace
            .projects
            .iter()
            .find(|p| p.id == project && p.is_user_project())
            .context("Project not found")?;
        if saved.target_branch == branch {
            return Ok(());
        }
        ensure!(!branch.is_empty(), "Choose a target branch");
        if saved.default_base_branch.trim().is_empty() {
            self.workspace
                .check_project_base(&saved.repository, branch, Some(project))?;
        }
        forkyard_git::check_target_branch(&saved.repository, branch)?;
        // An open item keeps the branch it was captured for: it would still land
        // on the old target, and a resubmission for the new one could not replace it.
        let open: Vec<&MergeSource> = self
            .workspace
            .integrations
            .iter()
            .filter(|j| j.project_id == project && !j.status.is_closed())
            .filter_map(|j| j.merge.as_ref())
            .flat_map(|w| &w.sources)
            .filter(|s| s.repository == saved.repository)
            .collect();
        if let Some(source) = open.first() {
            let count = open.len();
            let (items, them) = if count == 1 {
                ("item is", "it")
            } else {
                ("items are", "them")
            };
            anyhow::bail!(
                "{count} merge-queue {items} still waiting to land on {}. Let {them} finish or remove {them} in the Merge queue window, then change the target.",
                target_name(source)
            );
        }
        let branch = branch.to_owned();
        self.commit(|w| {
            w.projects
                .iter_mut()
                .find(|p| p.id == project)
                .context("Project not found")?
                .target_branch = branch;
            Ok(())
        })
    }

    pub(crate) fn assigned_merge(&self, agent: SessionId) -> Result<&IntegrationJob> {
        ensure!(
            self.workspace.session(agent)?.role == SessionRole::Integrator,
            "Only an assigned repair agent can read or report queue work"
        );
        self.workspace
            .integrations
            .iter()
            .rev()
            .find(|j| j.merge.as_ref().is_some_and(|m| m.agent == Some(agent)))
            .context("No merge assigned to this agent")
    }

    /// What the repair agent needs, without the rest of the workspace.
    pub(crate) fn merge_assignment(&self, agent: SessionId) -> Result<Value> {
        let job = self.assigned_merge(agent)?;
        let work = job.merge.as_ref().unwrap();
        let repair = work
            .repair
            .as_ref()
            .context("This item no longer needs a repair")?;
        let source = &work.sources[repair.source];
        Ok(json!({
            "id": job.id,
            "kind": repair.kind,
            "conflicted_paths": repair.paths,
            "detail": repair.detail,
            "summary": work.summary,
            "commit": source.commit,
            "target": target_name(source),
            "check_command": work.policy.as_ref().map(|p| p.check_command.clone()),
            "working_directory": work.progress.get(repair.source).and_then(|p| p.worktree.clone()),
        }))
    }

    /// Report from a repair agent. Forkyard verifies the edits before anything lands.
    pub(crate) fn finish_merge(
        &mut self,
        agent: SessionId,
        id: IntegrationId,
        resolved: bool,
        summary: String,
    ) -> Result<Value> {
        let job = self.assigned_merge(agent)?;
        ensure!(
            job.id == id,
            "This item belongs to a different repair agent"
        );
        let awaiting = job.status == IntegrationStatus::Resolving
            && job
                .merge
                .as_ref()
                .unwrap()
                .repair
                .as_ref()
                .is_some_and(|r| !r.agent_resolved);
        if !awaiting {
            return Ok(json!({"id":id,"status":job.status}));
        }
        ensure!(
            !summary.trim().is_empty(),
            "Describe the repair or the blocker"
        );
        self.commit(|state| {
            let job = merge_job(state, id)?;
            let work = job.merge.as_mut().unwrap();
            work.result = Some(summary.clone());
            if resolved {
                work.repair.as_mut().unwrap().agent_resolved = true;
                work.step = "Verifying the repair".into();
                work.next_poll = 0;
            } else {
                block(job, format!("Repair agent could not fix it: {summary}"));
            }
            Ok(())
        })?;
        (self.wake)();
        Ok(
            json!({"id":id,"status":if resolved {"verifying"} else {"blocked"},"instruction":"End this turn. Forkyard verifies the edits, reruns the checks, and retires this agent."}),
        )
    }

    pub fn retry_merge(&mut self, id: IntegrationId) -> Result<()> {
        self.commit(|state| {
            let job = merge_job(state, id)?;
            ensure!(
                job.status == IntegrationStatus::Blocked,
                "Only a blocked merge can be retried"
            );
            let work = job
                .merge
                .as_mut()
                .context("Legacy integration has no captured inputs")?;
            work.agent = None;
            work.repair = None;
            work.repair_attempts = 0;
            work.next_poll = 0;
            work.step = String::new();
            work.state_since = steps::now();
            job.status = IntegrationStatus::Queued;
            Ok(())
        })?;
        (self.wake)();
        Ok(())
    }

    /// Remove a blocked or queued item without landing it. Its history stays visible.
    pub fn dismiss_merge(&mut self, id: IntegrationId) -> Result<()> {
        let sources = self.commit(|state| {
            let job = merge_job(state, id)?;
            ensure!(
                matches!(
                    job.status,
                    IntegrationStatus::Blocked | IntegrationStatus::Queued
                ),
                "Only queued or blocked items can be removed"
            );
            job.status = IntegrationStatus::Superseded;
            let work = job.merge.as_mut().context("Legacy integration")?;
            work.state_since = steps::now();
            work.repair = None;
            work.result = Some("Removed from the queue without landing".into());
            Ok(work.sources.clone())
        })?;
        for source in &sources {
            let _ = forkyard_git::release_merge_source(source, id);
        }
        (self.wake)();
        Ok(())
    }

    pub(crate) fn scratch_root(&self) -> std::path::PathBuf {
        self.data_root.join("merge-queue")
    }

    pub(crate) fn poll_merge_queue(&mut self) -> Result<()> {
        self.drain_merge_receipts()?;
        self.retire_legacy_merges()?;
        self.route_merge_repairs()?;
        self.deliver_merge_prompts()?;
        self.retire_repair_agents()?;
        if self.merge_runner.receiver.is_none() {
            self.start_next_merge()?;
        }
        Ok(())
    }

    fn drain_merge_receipts(&mut self) -> Result<()> {
        loop {
            let received = self.merge_runner.receiver.as_ref().map(|r| r.try_recv());
            match received {
                Some(Err(mpsc::TryRecvError::Disconnected)) => {
                    if let Some(id) = self.merge_runner.active.take() {
                        let stranded = self.workspace.integrations.iter().any(|j| {
                            j.id == id
                                && j.status.is_active()
                                && j.status != IntegrationStatus::Resolving
                                && j.merge.as_ref().is_some_and(|w| w.next_poll == 0)
                        });
                        if stranded {
                            self.commit(|state| {
                                block(merge_job(state, id)?, "The merge stopped before its final receipt was saved. Retry to reconcile with the target.".into());
                                Ok(())
                            })?;
                        }
                    }
                    self.merge_runner.receiver = None;
                    return Ok(());
                }
                Some(Ok(receipt)) => {
                    let landed = receipt.job.status == IntegrationStatus::Landed;
                    let job = receipt.job.clone();
                    let result = self.commit(|state| {
                        let index = state
                            .integrations
                            .iter()
                            .position(|j| j.id == job.id)
                            .context("Merge item disappeared")?;
                        // Keep fields owned by the controller (repair agent, delivery)
                        // unless the runner raised a new repair that must be routed afresh.
                        let saved = &state.integrations[index];
                        let mut next = job.clone();
                        if let (Some(old), Some(new)) = (saved.merge.as_ref(), next.merge.as_mut())
                        {
                            let same = |o: &MergeRepair, n: &MergeRepair| {
                                o.kind == n.kind && o.source == n.source && o.detail == n.detail
                            };
                            match (old.repair.as_ref(), new.repair.as_mut()) {
                                (Some(o), Some(n)) if same(o, n) => {
                                    n.delivered_to = o.delivered_to;
                                    n.pending_prompt = o.pending_prompt.clone();
                                    n.agent_resolved |= o.agent_resolved;
                                    new.agent = old.agent;
                                }
                                (_, Some(_)) => new.agent = None,
                                (_, None) => new.agent = old.agent,
                            }
                        }
                        state.integrations[index] = next;
                        Ok(())
                    });
                    if let Err(error) = &result {
                        self.notice =
                            Some(format!("Merge queue receipt could not be saved: {error:#}"));
                    }
                    let ok = result.is_ok();
                    let _ = receipt
                        .acknowledge
                        .send(result.map_err(|e| format!("{e:#}")));
                    if ok && landed {
                        for source in &job.merge.as_ref().unwrap().sources {
                            let _ = forkyard_git::release_merge_source(source, job.id);
                        }
                    }
                }
                _ => return Ok(()),
            }
        }
    }

    /// Items started by the retired LLM merge agent keep their history but are not resumed.
    fn retire_legacy_merges(&mut self) -> Result<()> {
        let legacy: Vec<_> = self
            .workspace
            .integrations
            .iter()
            .filter(|j| {
                j.status.is_active()
                    && j.merge.as_ref().is_some_and(|w| w.policy.is_none())
                    && self.merge_runner.active != Some(j.id)
            })
            .map(|j| j.id)
            .collect();
        if legacy.is_empty() {
            return Ok(());
        }
        self.commit(|state| {
            for id in &legacy {
                block(merge_job(state, *id)?, "Started by the retired merge agent. Check the target, then retry to land it mechanically.".into());
            }
            Ok(())
        })
    }

    fn source_can_repair(&self, job: &IntegrationJob) -> bool {
        self.workspace.session(job.session_id).is_ok_and(|s| {
            s.kind == SessionKind::Agent
                && s.role == SessionRole::Worker
                && !s.is_archived()
                && !s.archive_requested
                && !s.subsession
                && s.status != SessionStatus::Failed
        })
    }

    fn route_merge_repairs(&mut self) -> Result<()> {
        let pending: Vec<IntegrationJob> = self
            .workspace
            .integrations
            .iter()
            .filter(|j| {
                j.status == IntegrationStatus::Resolving
                    && self.merge_runner.active != Some(j.id)
                    && j.merge.as_ref().is_some_and(|w| {
                        w.agent.is_none()
                            && w.repair
                                .as_ref()
                                .is_some_and(|r| r.delivered_to.is_none() && !r.agent_resolved)
                    })
            })
            .cloned()
            .collect();
        for job in pending {
            let work = job.merge.as_ref().unwrap();
            let repair = work.repair.clone().unwrap();
            let check = work
                .policy
                .as_ref()
                .map(|p| p.check_command.clone())
                .unwrap_or_default();
            if self.source_can_repair(&job) {
                // The author fixes its own branch and resubmits; the queue moves on meanwhile.
                let prompt = source_prompt(&job, &repair, &check);
                let title = self.workspace.session(job.session_id)?.title.clone();
                self.commit(|state| {
                    let saved = merge_job(state, job.id)?;
                    let reason = match repair.kind {
                        MergeRepairKind::Conflict => "Conflicts with the target",
                        MergeRepairKind::CheckFailed => "Checks failed on the merged result",
                    };
                    let detail = format!("{reason}. Sent to “{title}” to fix and resubmit.");
                    block(saved, detail);
                    let r = saved.merge.as_mut().unwrap().repair.as_mut().unwrap();
                    r.delivered_to = Some(job.session_id);
                    r.pending_prompt = Some(prompt);
                    Ok(())
                })?;
                continue;
            }
            if work.repair_attempts >= AGENT_REPAIRS {
                self.commit(|state| {
                    let detail = format!(
                        "Repair agents could not fix this after {AGENT_REPAIRS} attempts.\n{}",
                        repair.detail
                    );
                    block(merge_job(state, job.id)?, detail);
                    Ok(())
                })?;
                continue;
            }
            let Some(cwd) = work
                .progress
                .get(repair.source)
                .and_then(|p| p.worktree.clone())
            else {
                self.commit(|state| {
                    block(
                        merge_job(state, job.id)?,
                        "The integration clone is missing; retry the item.".into(),
                    );
                    Ok(())
                })?;
                continue;
            };
            let settings = work.policy.clone().unwrap_or_default();
            let agent = self.commit(|state| {
                let task = match repair.kind {
                    MergeRepairKind::Conflict => format!(
                        "Resolve the merge conflict in {}.\nConflicted files: {}",
                        cwd.display(),
                        repair.paths.join(", ")
                    ),
                    MergeRepairKind::CheckFailed => format!(
                        "Fix the failing check in {}.\nCheck command: {check}\nOutput (tail):\n{}",
                        cwd.display(),
                        repair.detail
                    ),
                };
                let agent = state.create_session(
                    job.project_id,
                    "Merge repair",
                    task,
                    settings.provider,
                    SessionRole::Integrator,
                )?;
                let session = state.session_mut(agent)?;
                session.status = SessionStatus::Idle;
                session.working_directory = Some(cwd.clone());
                session.folders = vec![ProjectFolder {
                    path: cwd.clone(),
                    target_branch: None,
                }];
                session.model_options = settings.options();
                let saved = merge_job(state, job.id)?;
                let work = saved.merge.as_mut().unwrap();
                work.agent = Some(agent);
                work.repair_attempts += 1;
                work.step = "Repair agent is working".into();
                Ok(agent)
            })?;
            if let Err(error) = self.start_session(agent) {
                self.fail(agent, &error);
            }
        }
        Ok(())
    }

    fn deliver_merge_prompts(&mut self) -> Result<()> {
        let Some(job) = self
            .workspace
            .integrations
            .iter()
            .find(|j| {
                j.merge
                    .as_ref()
                    .and_then(|w| w.repair.as_ref())
                    .is_some_and(|r| r.pending_prompt.is_some())
            })
            .cloned()
        else {
            return Ok(());
        };
        let repair = job.merge.as_ref().unwrap().repair.clone().unwrap();
        let id = repair.delivered_to.unwrap_or(job.session_id);
        let clear = |this: &mut Self, error: Option<String>| {
            this.commit(|state| {
                let saved = merge_job(state, job.id)?;
                if let Some(r) = saved.merge.as_mut().and_then(|w| w.repair.as_mut()) {
                    r.pending_prompt = None;
                }
                if let Some(error) = error {
                    saved.last_error = Some(error);
                }
                Ok(())
            })
        };
        if !self.source_can_repair(&job) {
            return clear(
                self,
                Some("The source session is gone; retry to use a repair agent.".into()),
            );
        }
        let session = self.workspace.session(id)?.clone();
        if !self.runtime.is_running(id) {
            if !self.is_reconnecting(id)
                && !self.is_stopping(id)
                && !self.is_starting(id)
                && let Err(error) = self.start_session(id)
            {
                clear(
                    self,
                    Some(format!(
                        "Could not start the source session: {error:#}. Retry to use a repair agent."
                    )),
                )?;
            }
        } else if !self.is_starting(id)
            && session_activity::for_session(self, &session).group == Group::Ready
        {
            // Clear first: a crash during submission must not duplicate the request.
            clear(self, None)?;
            if let Err(error) =
                self.send_message(id, repair.pending_prompt.as_deref().unwrap_or_default())
            {
                self.commit(|state| {
                    merge_job(state, job.id)?.last_error =
                        Some(format!("Could not message the source session: {error:#}. Retry to use a repair agent."));
                    Ok(())
                })?;
            }
        }
        Ok(())
    }

    fn retire_repair_agents(&mut self) -> Result<()> {
        let agents: Vec<_> = self
            .workspace
            .sessions
            .iter()
            .filter(|s| s.role == SessionRole::Integrator)
            .map(|s| s.id)
            .collect();
        for agent in agents {
            let session = self.workspace.session(agent)?.clone();
            let job = self.assigned_merge(agent).ok().cloned();
            let working = job.as_ref().is_some_and(|j| {
                j.status == IntegrationStatus::Resolving
                    && j.merge
                        .as_ref()
                        .unwrap()
                        .repair
                        .as_ref()
                        .is_some_and(|r| !r.agent_resolved)
            });
            if working {
                let stopped = !self.runtime.is_running(agent)
                    && !self.is_reconnecting(agent)
                    && !self.is_starting(agent);
                if stopped
                    || self.is_stopping(agent)
                    || matches!(
                        session.status,
                        SessionStatus::Failed | SessionStatus::Archived
                    )
                {
                    let reason = session
                        .last_error
                        .unwrap_or_else(|| "The repair agent stopped before reporting.".into());
                    let id = job.unwrap().id;
                    self.commit(|state| {
                        block(merge_job(state, id)?, reason);
                        Ok(())
                    })?;
                }
                continue;
            }
            if job.as_ref().is_some_and(|j| j.status.is_active()) {
                continue; // Forkyard is verifying this agent's edits.
            }
            if session.is_archived() {
                if job.is_some_and(|j| j.status.is_closed()) && !self.runtime.is_running(agent) {
                    self.delete_session(agent)?;
                }
            } else if !session.archive_ready {
                self.commit(|w| {
                    let s = w.session_mut(agent)?;
                    s.archive_requested = true;
                    s.archive_ready = true;
                    Ok(())
                })?;
                self.archive_finalize_after
                    .insert(agent, Instant::now() + Duration::from_millis(1200));
            }
        }
        Ok(())
    }

    /// The earliest unlanded item whose commit is an ancestor of `job`'s commit.
    fn held_by(&self, job: &IntegrationJob) -> Option<&IntegrationJob> {
        let sources = &job.merge.as_ref()?.sources;
        self.workspace.integrations.iter().find(|other| {
            other.id != job.id
                && other.project_id == job.project_id
                && matches!(
                    other.status,
                    IntegrationStatus::Queued | IntegrationStatus::Blocked
                )
                && other.merge.as_ref().is_some_and(|o| {
                    o.sources.iter().any(|os| {
                        sources.iter().any(|s| {
                            s.repository == os.repository
                                && s.commit != os.commit
                                && forkyard_git::is_ancestor(&s.repository, &os.commit, &s.commit)
                                && forkyard_git::verify_merge_source(os).is_err()
                        })
                    })
                })
        })
    }

    fn set_waiting_step(&mut self, id: IntegrationId, text: String) -> Result<()> {
        let same = self
            .workspace
            .integrations
            .iter()
            .any(|j| j.id == id && j.merge.as_ref().is_some_and(|w| w.step == text));
        if same {
            return Ok(());
        }
        self.commit(|state| {
            merge_job(state, id)?.merge.as_mut().unwrap().step = text;
            Ok(())
        })
    }

    fn start_next_merge(&mut self) -> Result<()> {
        let now = crate::merge_queue::steps::now();
        // Resume in-flight items first: waits, verified repairs, and restart recovery.
        let resume = self.workspace.integrations.iter().find(|j| {
            j.merge.as_ref().is_some_and(|w| {
                w.policy.is_some()
                    && w.next_poll <= now
                    && match j.status {
                        IntegrationStatus::Resolving => {
                            w.repair.as_ref().is_some_and(|r| r.agent_resolved)
                        }
                        status => status.is_active(),
                    }
            })
        });
        let job = if let Some(job) = resume {
            job.clone()
        } else {
            let busy = |project| {
                self.workspace
                    .integrations
                    .iter()
                    .any(|a| a.project_id == project && a.status.is_active())
            };
            let mut chosen = None;
            let mut notes = Vec::new();
            for job in self.workspace.integrations.iter() {
                if job.merge.is_none()
                    || job.status != IntegrationStatus::Queued
                    || busy(job.project_id)
                {
                    continue;
                }
                let Some(project) = self
                    .workspace
                    .projects
                    .iter()
                    .find(|p| p.id == job.project_id)
                else {
                    continue;
                };
                if let Err(error) = project.merge_agent.ready() {
                    notes.push((job.id, format!("{error:#}")));
                    continue;
                }
                if let Some(parent) = self.held_by(job) {
                    let title = self
                        .workspace
                        .session(parent.session_id)
                        .map_or("another session".to_owned(), |s| format!("“{}”", s.title));
                    notes.push((
                        job.id,
                        format!(
                            "Waiting for {title}'s submission {}: this commit builds on it",
                            short(&parent.source_commit)
                        ),
                    ));
                    continue;
                }
                chosen = Some((job.clone(), project.merge_agent.clone()));
                break;
            }
            for (id, note) in notes {
                self.set_waiting_step(id, note)?;
            }
            let Some((job, policy)) = chosen else {
                return Ok(());
            };
            self.commit(|state| {
                let saved = merge_job(state, job.id)?;
                saved.status = IntegrationStatus::Preparing;
                saved.last_error = None;
                let work = saved.merge.as_mut().unwrap();
                work.state_since = now;
                work.policy = Some(policy);
                work.step = "Starting".into();
                Ok(())
            })?;
            self.workspace
                .integrations
                .iter()
                .find(|j| j.id == job.id)
                .cloned()
                .context("Missing merge item")?
        };
        let (sender, receiver) = mpsc::channel();
        let wake = self.wake.clone();
        let scratch = self.scratch_root();
        self.merge_runner.active = Some(job.id);
        self.merge_runner.receiver = Some(receiver);
        let mut job = job;
        std::thread::Builder::new()
            .name("forkyard-merge-queue".into())
            .spawn(move || {
                let mut save = |job: &IntegrationJob| -> Result<()> {
                    let (acknowledge, ack) = mpsc::sync_channel(1);
                    sender.send(MergeReceipt {
                        job: job.clone(),
                        acknowledge,
                    })?;
                    wake();
                    ack.recv_timeout(Duration::from_secs(30))?
                        .map_err(anyhow::Error::msg)
                };
                if let Err(error) = crate::merge_queue::steps::run(&mut job, &scratch, &mut save) {
                    block(&mut job, format!("{error:#}"));
                    let _ = save(&job);
                }
            })?;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
