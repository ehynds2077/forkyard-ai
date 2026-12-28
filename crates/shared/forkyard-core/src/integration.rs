//! The merge queue: its jobs, their progress and each project's settings.
use std::path::PathBuf;

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{ModelOptions, ProjectId, Provider, SessionId, SessionRole, SessionStatus, Workspace};

pub type IntegrationId = Uuid;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IntegrationStatus {
    Queued,
    Preparing,
    Checking,
    Resolving,
    ReadyToLand,
    Landed,
    Blocked,
    /// A later submission from the same session contains this commit and replaces it.
    Superseded,
}

impl IntegrationStatus {
    pub fn is_active(self) -> bool {
        matches!(
            self,
            Self::Preparing | Self::Checking | Self::Resolving | Self::ReadyToLand
        )
    }

    pub fn is_closed(self) -> bool {
        matches!(self, Self::Landed | Self::Superseded)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergeSource {
    pub repository: PathBuf,
    #[serde(default)]
    pub remote: Option<String>,
    pub target: String,
    pub commit: String,
    /// Local branch in `repository` that follows `remote/target`. After a landing it is
    /// fast-forwarded, together with its checkout when clean, so the main checkout keeps up.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_branch: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MergeWork {
    pub sources: Vec<MergeSource>,
    pub summary: String,
    /// Unix seconds when this item entered the queue, began running, blocked
    /// or finished. All steps of one run share a start time. Zero on old items.
    #[serde(default)]
    pub state_since: u64,
    /// Temporary repair agent, used only when the source session cannot repair.
    pub agent: Option<SessionId>,
    pub result: Option<String>,
    /// Durable receipts, one per source. Written before each external mutation.
    #[serde(default)]
    pub progress: Vec<MergeProgress>,
    /// Policy snapshot taken when the item is claimed, so edits cannot alter an in-flight merge.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy: Option<MergeAgentSettings>,
    #[serde(default)]
    pub step: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repair: Option<MergeRepair>,
    #[serde(default)]
    pub repair_attempts: u8,
    /// Unix seconds before which a waiting item is not polled again.
    #[serde(default)]
    pub next_poll: u64,
}

/// Per-source receipts for the mechanical pipeline.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MergeProgress {
    /// Forkyard-owned scratch worktree used to build the landing commit.
    pub worktree: Option<PathBuf>,
    /// Target revision the landing commit was built on.
    pub base: Option<String>,
    /// Commit Forkyard built (merge or fast-forward) and will publish.
    pub candidate: Option<String>,
    /// Candidate that passed the check command.
    pub checked: Option<String>,
    /// Commit published to the target; it contains the submitted commit.
    pub landed: Option<String>,
    pub deploy_started: bool,
    /// Unix seconds; verification is retried for a bounded time after a deploy command.
    pub deploy_started_at: u64,
    pub deployed: bool,
    pub deployment_url: Option<String>,
    /// Why `MergeSource::local_branch` was left behind after the landing, if it was.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub local_sync: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MergeRepairKind {
    Conflict,
    CheckFailed,
}

/// A judgment task the mechanical pipeline cannot do itself.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergeRepair {
    pub kind: MergeRepairKind,
    /// Index into `MergeWork::sources`.
    pub source: usize,
    /// Conflicted paths. A repair may change only these during conflict resolution.
    #[serde(default)]
    pub paths: Vec<String>,
    /// Tail of the failing check, or the conflict report.
    pub detail: String,
    /// Source session that received the request, if it was routed there.
    #[serde(default)]
    pub delivered_to: Option<SessionId>,
    /// Prompt awaiting delivery to `delivered_to` once that session is idle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_prompt: Option<String>,
    /// The fallback repair agent reported its edits complete; Forkyard must verify and commit them.
    #[serde(default)]
    pub agent_resolved: bool,
}

/// How a landed commit reaches users, if landing is not itself the release.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeploymentMode {
    #[default]
    None,
    GithubActions,
    GithubDeployment,
    Command,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MergeAgentSettings {
    /// The agent that repairs a merge when the session that submitted it is gone.
    pub provider: Provider,
    /// The repair agent's model and effort, as its own CLI names them. Empty
    /// leaves the agent's default.
    pub model: String,
    pub reasoning_effort: String,
    /// Retained for older workspaces; the mechanical queue does not read free-form release notes.
    pub instructions: String,
    /// Required. Runs in the merged candidate before anything is published.
    pub check_command: String,
    pub deployment: crate::DeploymentMode,
    /// GitHub Actions workflow name, or GitHub deployment environment.
    pub workflow: String,
    pub deploy_command: String,
    pub verify_command: String,
}

impl Default for MergeAgentSettings {
    fn default() -> Self {
        Self {
            provider: Provider::default(),
            model: String::new(),
            reasoning_effort: String::new(),
            instructions: String::new(),
            check_command: String::new(),
            deployment: crate::DeploymentMode::None,
            workflow: String::new(),
            deploy_command: String::new(),
            verify_command: String::new(),
        }
    }
}

impl MergeAgentSettings {
    /// What the repair agent is started with, or `None` to leave its defaults.
    pub fn options(&self) -> Option<ModelOptions> {
        ModelOptions::named(&self.model, &self.reasoning_effort)
    }

    /// Settings can be saved incomplete; `ready` gates whether the queue may run.
    pub fn validate(&self) -> Result<()> {
        if let Some(options) = self.options() {
            options.validate()?;
        }
        use crate::DeploymentMode::*;
        match self.deployment {
            GithubActions | GithubDeployment => ensure!(
                !self.workflow.trim().is_empty(),
                "Choose the deployment workflow or environment"
            ),
            Command => ensure!(
                !self.deploy_command.trim().is_empty() && !self.verify_command.trim().is_empty(),
                "A deploy command needs a verification command"
            ),
            None => {}
        }
        Ok(())
    }

    pub fn ready(&self) -> Result<()> {
        self.validate()?;
        ensure!(
            !self.check_command.trim().is_empty(),
            "Set this project's check command in Merge queue settings before items can land"
        );
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct IntegrationJob {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merge: Option<MergeWork>,
    pub id: IntegrationId,
    pub project_id: ProjectId,
    pub session_id: SessionId,
    /// Exact committed worker revision. A later worker edit cannot change this job.
    pub source_commit: String,
    pub status: IntegrationStatus,
    pub last_error: Option<String>,
}

impl Workspace {
    /// Project submissions in queue order, excluding legacy integration jobs.
    pub fn merge_queue(
        &self,
        project: ProjectId,
    ) -> impl DoubleEndedIterator<Item = &IntegrationJob> {
        self.integrations
            .iter()
            .filter(move |job| job.project_id == project && job.merge.is_some())
    }

    pub fn pending_merges(&self, project: ProjectId) -> usize {
        self.merge_queue(project)
            .filter(|job| !job.status.is_closed())
            .count()
    }

    pub fn enqueue_integration(
        &mut self,
        id: SessionId,
        source_commit: &str,
    ) -> Result<IntegrationId> {
        let session = self.session(id)?;
        ensure!(
            session.role == SessionRole::Worker && !session.subsession,
            "Only top-level worker sessions enter the project integration queue"
        );
        ensure!(
            session.status == SessionStatus::ReadyToIntegrate,
            "Session is not ready to integrate"
        );
        ensure!(
            session.worktree.is_some(),
            "Session has no managed worktree"
        );
        ensure!(
            matches!(source_commit.len(), 40 | 64)
                && source_commit.bytes().all(|b| b.is_ascii_hexdigit()),
            "Integration requires a full Git commit ID"
        );
        let project_id = session.project_id;
        self.session_mut(id)?.paused = false;
        if let Some(existing) = self
            .integrations
            .iter()
            .find(|j| j.session_id == id && j.status != IntegrationStatus::Landed)
        {
            return Ok(existing.id);
        }
        let job_id = Uuid::new_v4();
        self.integrations.push(IntegrationJob {
            merge: None,
            id: job_id,
            project_id,
            session_id: id,
            source_commit: source_commit.to_owned(),
            status: IntegrationStatus::Queued,
            last_error: None,
        });
        Ok(job_id)
    }

    /// Claim one job per project. Persistence must succeed before an executor runs it.
    pub fn claim_next_integration(
        &mut self,
        project_id: ProjectId,
    ) -> Result<Option<IntegrationId>> {
        self.claim_integration(project_id, false)
    }

    pub fn claim_next_merge(&mut self, project_id: ProjectId) -> Result<Option<IntegrationId>> {
        self.claim_integration(project_id, true)
    }

    fn claim_integration(
        &mut self,
        project_id: ProjectId,
        merge_only: bool,
    ) -> Result<Option<IntegrationId>> {
        if self
            .integrations
            .iter()
            .any(|j| j.project_id == project_id && j.status.is_active())
        {
            return Ok(None);
        }
        let Some(index) = self.integrations.iter().position(|j| {
            j.project_id == project_id
                && j.status == IntegrationStatus::Queued
                && (!merge_only || j.merge.is_some())
        }) else {
            return Ok(None);
        };
        let session_id = self.integrations[index].session_id;
        if self.integrations[index].merge.is_none() {
            ensure!(
                self.session(session_id)?.status == SessionStatus::ReadyToIntegrate,
                "Queued session is no longer ready"
            );
            self.session_mut(session_id)?.status = SessionStatus::Integrating;
        }
        self.integrations[index].status = IntegrationStatus::Preparing;
        Ok(Some(self.integrations[index].id))
    }
}
