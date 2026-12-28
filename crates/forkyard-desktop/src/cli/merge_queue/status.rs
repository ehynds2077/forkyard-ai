//! `forkyard merge-queue status [--watch]`: the queue as the Merge queue dialog
//! shows it, and a live feed of each item's progress until it finishes.

use anyhow::{Result, ensure};
use forkyard_core::{
    IntegrationId, IntegrationJob, IntegrationStatus, ProjectId, SessionId, Workspace,
};
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

/// Closed items listed under Recent unless `--all` is given.
const RECENT: usize = 5;
pub(super) const POLL: Duration = Duration::from_secs(2);
/// How long `--watch` waits for a restarting backend before giving up.
const RESTART_GRACE: Duration = Duration::from_secs(120);

#[derive(Default)]
pub(super) struct Filter {
    pub project: Option<ProjectId>,
    pub item: Option<String>,
    pub session: Option<SessionId>,
}

impl Filter {
    fn matches(&self, job: &IntegrationJob) -> bool {
        job.merge.is_some()
            && self.project.is_none_or(|p| job.project_id == p)
            && self.session.is_none_or(|s| job.session_id == s)
            && self
                .item
                .as_deref()
                .is_none_or(|prefix| job.id.to_string().starts_with(prefix))
    }
}

pub(super) fn label(status: IntegrationStatus) -> &'static str {
    match status {
        IntegrationStatus::Queued => "Queued",
        IntegrationStatus::Preparing => "Merging",
        IntegrationStatus::Checking => "Checking",
        IntegrationStatus::Resolving => "Repairing",
        IntegrationStatus::ReadyToLand => "Publishing",
        IntegrationStatus::Landed => "Shipped",
        IntegrationStatus::Blocked => "Blocked",
        IntegrationStatus::Superseded => "Replaced",
    }
}

/// What the dialog shows under an item: the blocking error, else the current
/// step, else the last result.
fn detail(job: &IntegrationJob) -> Option<&str> {
    let work = job.merge.as_ref()?;
    job.last_error
        .as_deref()
        .filter(|_| job.status == IntegrationStatus::Blocked)
        .or(Some(work.step.as_str()).filter(|s| !s.is_empty()))
        .or(job.last_error.as_deref())
        .or(work.result.as_deref())
        .filter(|s| !s.trim().is_empty())
}

fn title(workspace: &Workspace, job: &IntegrationJob) -> String {
    workspace
        .session(job.session_id)
        .map_or("Session", |s| s.title.as_str())
        .to_string()
}

fn short(id: impl ToString) -> String {
    id.to_string().chars().take(8).collect()
}

/// One item; `full` keeps the whole detail, otherwise it is cut to one line.
fn one_line(text: &str, limit: usize) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() <= limit {
        return text;
    }
    let mut cut = text.chars().take(limit).collect::<String>();
    cut.push('…');
    cut
}

fn line(workspace: &Workspace, job: &IntegrationJob, full: bool) -> String {
    let commits = job.merge.as_ref().map_or_else(String::new, |w| {
        w.sources
            .iter()
            .map(|s| short(&s.commit))
            .collect::<Vec<_>>()
            .join(" ")
    });
    let mut text = format!(
        "  {:<10}  {}  {}  [{}]",
        label(job.status),
        title(workspace, job),
        commits,
        short(job.id)
    );
    if let Some(detail) = detail(job) {
        if full {
            for row in detail.trim().lines() {
                text.push_str("\n      ");
                text.push_str(row);
            }
        } else {
            text.push_str("\n      ");
            text.push_str(&one_line(detail, 140));
        }
    }
    text
}

pub(super) fn print(workspace: &Workspace, filter: &Filter, all: bool) -> Result<()> {
    let jobs = workspace
        .integrations
        .iter()
        .filter(|j| filter.matches(j))
        .collect::<Vec<_>>();
    if filter.item.is_some() {
        ensure!(!jobs.is_empty(), "No merge-queue item starts with that id");
    }
    if jobs.is_empty() {
        println!("Nothing queued yet");
        return Ok(());
    }
    // Queue order is insertion order; history reads newest first.
    let open = jobs
        .iter()
        .filter(|j| !j.status.is_closed())
        .collect::<Vec<_>>();
    let closed = jobs
        .iter()
        .rev()
        .filter(|j| j.status.is_closed())
        .collect::<Vec<_>>();
    if !open.is_empty() {
        println!("Queue ({})", open.len());
        for job in &open {
            println!("{}", line(workspace, job, filter.item.is_some()));
        }
    }
    if !closed.is_empty() {
        if !open.is_empty() {
            println!();
        }
        println!("Recent ({})", closed.len());
        let shown = if all || filter.item.is_some() {
            closed.len()
        } else {
            RECENT
        };
        for job in closed.iter().take(shown) {
            println!("{}", line(workspace, job, filter.item.is_some()));
        }
        if closed.len() > shown {
            println!("  … {} more (--all)", closed.len() - shown);
        }
    }
    Ok(())
}

/// How a watch ended.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Outcome {
    /// Every watched item shipped, was replaced or was removed.
    Done,
    /// Every watched item finished and these blocked.
    Blocked(Vec<IntegrationId>),
    /// `timeout` passed with work still in progress.
    TimedOut,
}

/// Prints a line whenever a watched item's status or step changes, and returns
/// once every watched item has shipped, been replaced, been removed or blocked,
/// or when `timeout` passes.
pub(super) fn watch(
    mut read: impl FnMut() -> Result<Workspace>,
    filter: &Filter,
    poll: Duration,
    timeout: Option<Duration>,
) -> Result<Outcome> {
    let started = Instant::now();
    let workspace = read()?;
    let watched = workspace
        .integrations
        .iter()
        .filter(|j| filter.matches(j))
        .filter(|j| filter.item.is_some() || !j.status.is_closed())
        .map(|j| j.id)
        .collect::<Vec<_>>();
    if watched.is_empty() {
        ensure!(
            filter.item.is_none(),
            "No merge-queue item starts with that id"
        );
        println!("Nothing in the queue to watch");
        return Ok(Outcome::Done);
    }
    let mut seen = HashMap::new();
    let mut workspace = workspace;
    loop {
        let elapsed = started.elapsed().as_secs();
        let stamp = format!("[{:02}:{:02}]", elapsed / 60, elapsed % 60);
        let mut finished = 0;
        let mut blocked = Vec::new();
        for id in &watched {
            let Some(job) = workspace.integrations.iter().find(|j| j.id == *id) else {
                if seen.insert(*id, None).is_none_or(|before| before.is_some()) {
                    println!("{stamp} [{}] removed from the queue", short(id));
                }
                finished += 1;
                continue;
            };
            let state = Some((job.status, detail(job).map(str::to_owned)));
            if seen.get(id) != Some(&state) {
                let mut text = format!("{stamp} {}: {}", title(&workspace, job), label(job.status));
                if let Some(detail) = detail(job) {
                    text.push_str(" — ");
                    text.push_str(&detail.trim().replace('\n', "\n        "));
                }
                println!("{text}");
                seen.insert(*id, state);
            }
            match job.status {
                IntegrationStatus::Landed | IntegrationStatus::Superseded => finished += 1,
                IntegrationStatus::Blocked => {
                    finished += 1;
                    blocked.push(*id);
                }
                _ => {}
            }
        }
        if finished == watched.len() {
            return Ok(if blocked.is_empty() {
                Outcome::Done
            } else {
                Outcome::Blocked(blocked)
            });
        }
        if timeout.is_some_and(|limit| started.elapsed() >= limit) {
            return Ok(Outcome::TimedOut);
        }
        std::thread::sleep(poll);
        // Deploys restart the backend; wait it out instead of giving up.
        let mut outage: Option<Instant> = None;
        workspace = loop {
            match read() {
                Ok(workspace) => {
                    if outage.is_some() {
                        println!("[backend back]");
                    }
                    break workspace;
                }
                Err(error) => {
                    let since = *outage.get_or_insert_with(|| {
                        println!("[backend restarting…]");
                        Instant::now()
                    });
                    if since.elapsed() >= RESTART_GRACE {
                        return Err(error.context("Lost the Forkyard backend while watching"));
                    }
                    std::thread::sleep(poll.max(Duration::from_millis(200)));
                }
            }
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use forkyard_core::{MergeSource, MergeWork};

    fn job(status: IntegrationStatus, step: &str) -> IntegrationJob {
        IntegrationJob {
            merge: Some(MergeWork {
                sources: vec![MergeSource {
                    repository: "/tmp/repo".into(),
                    remote: Some("origin".into()),
                    target: "main".into(),
                    commit: "0123456789abcdef".into(),
                    local_branch: None,
                }],
                summary: String::new(),
                state_since: 0,
                agent: None,
                result: Some("Landed 01234567".into()),
                progress: vec![],
                policy: None,
                step: step.into(),
                repair: None,
                repair_attempts: 0,
                next_poll: 0,
            }),
            id: uuid::Uuid::new_v4(),
            project_id: uuid::Uuid::new_v4(),
            session_id: uuid::Uuid::new_v4(),
            source_commit: "0123456789abcdef".into(),
            status,
            last_error: Some("Check failed".into()),
        }
    }

    #[test]
    fn list_details_fit_on_one_line() {
        assert_eq!(one_line("a\n  b", 10), "a b");
        assert_eq!(one_line("abcdef", 3), "abc…");
    }

    #[test]
    fn detail_prefers_blocking_error_then_step_then_result() {
        assert_eq!(
            detail(&job(IntegrationStatus::Blocked, "Running checks")),
            Some("Check failed")
        );
        assert_eq!(
            detail(&job(IntegrationStatus::Checking, "Running checks")),
            Some("Running checks")
        );
        let mut landed = job(IntegrationStatus::Landed, "");
        landed.last_error = None;
        assert_eq!(detail(&landed), Some("Landed 01234567"));
    }

    #[test]
    fn watch_follows_an_item_until_it_ships_or_blocks() {
        let mut workspace = Workspace::default();
        workspace
            .integrations
            .push(job(IntegrationStatus::Checking, "Running checks"));
        let id = workspace.integrations[0].id;
        let filter = Filter {
            item: Some(short(id)),
            ..Default::default()
        };
        let mut frames = vec![IntegrationStatus::Landed, IntegrationStatus::Checking].into_iter();
        let shipped = workspace.clone();
        watch(
            || {
                let mut next = shipped.clone();
                if let Some(status) = frames.next_back() {
                    next.integrations[0].status = status;
                }
                Ok(next)
            },
            &filter,
            Duration::ZERO,
            None,
        )
        .unwrap();

        // A backend restart between polls is waited out.
        let mut calls = 0;
        let landed = {
            let mut w = shipped.clone();
            w.integrations[0].status = IntegrationStatus::Landed;
            w
        };
        watch(
            || {
                calls += 1;
                match calls {
                    1 => Ok(shipped.clone()),
                    2 => anyhow::bail!("Connection refused"),
                    _ => Ok(landed.clone()),
                }
            },
            &filter,
            Duration::ZERO,
            None,
        )
        .unwrap();

        workspace.integrations[0].status = IntegrationStatus::Blocked;
        assert_eq!(
            watch(|| Ok(workspace.clone()), &filter, Duration::ZERO, None).unwrap(),
            Outcome::Blocked(vec![id])
        );

        workspace.integrations[0].status = IntegrationStatus::Checking;
        assert_eq!(
            watch(
                || Ok(workspace.clone()),
                &filter,
                Duration::ZERO,
                Some(Duration::ZERO)
            )
            .unwrap(),
            Outcome::TimedOut
        );
    }
}
