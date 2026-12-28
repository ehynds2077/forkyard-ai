//! Supervised workflows. Only explicit viewer requests start effects. Persist
//! the intent first, then attach its identity. Never replay intent on restart.
use crate::controller::Controller;
use anyhow::{Context, Result, bail, ensure};
use forkyard_core::{IntegrationStatus, SessionKind, SessionRole, Workspace, workflow::*};
use forkyard_protocol::backend::SessionRequest;
use std::{
    process::{Child, Command, Stdio},
    time::SystemTime,
};
use uuid::Uuid;

mod infer;
mod scope;
mod tasks;
pub(crate) use tasks::Task;

pub(crate) struct Check {
    run: Uuid,
    node: u32,
    child: Child,
}

fn current(state: &mut Workspace, id: Uuid) -> Result<&mut Run> {
    let w = state
        .workflows
        .iter_mut()
        .find(|w| w.id == id)
        .context("Workflow was removed")?;
    w.revision += 1;
    w.runs.last_mut().context("No run")
}

impl Controller {
    pub(crate) fn workflow(&mut self, change: Change) -> Result<()> {
        let Change {
            id,
            project,
            expected,
            op,
        } = change;
        let p = self
            .workspace
            .projects
            .iter()
            .find(|p| p.id == project && p.is_user_project())
            .context("Project unavailable")?;
        let entry = self.workspace.workflows.iter().find(|w| w.id == id);
        ensure!(
            entry.map_or(expected == 0, |w| w.project == project
                && expected == w.revision),
            "Workflow changed in another window. Reopen it or save a copy."
        );
        let active = entry.and_then(|w| w.runs.last()).is_some_and(Run::active);
        match op {
            Op::Save(graph) => {
                ensure!(!active, "Finish or cancel this run first");
                graph.check()?;
                self.commit(|s| {
                    if let Some(w) = s.workflows.iter_mut().find(|w| w.id == id) {
                        w.graph = graph;
                        w.revision += 1;
                    } else {
                        s.workflows.push(Workflow {
                            id,
                            project,
                            revision: 1,
                            graph,
                            runs: vec![],
                        });
                    }
                    Ok(())
                })
            }
            Op::Delete => {
                ensure!(!active, "Cancel the active run first");
                self.commit(|s| {
                    s.workflows.retain(|w| w.id != id);
                    Ok(())
                })
            }
            Op::Start(task) => {
                ensure!(!active, "Already running");
                ensure!(
                    !task.trim().is_empty() && task.len() <= 16000,
                    "Enter a task of up to 16,000 bytes"
                );
                let graph = &entry.context("Save the workflow first")?.graph;
                graph.validate(Some((p, self.agent_presets())))?;
                let run = Run::new(
                    graph.clone(),
                    task,
                    SystemTime::now()
                        .duration_since(SystemTime::UNIX_EPOCH)?
                        .as_secs(),
                );
                self.commit(|s| {
                    let w = s.workflows.iter_mut().find(|w| w.id == id).unwrap();
                    w.revision += 1;
                    w.runs.push(run);
                    // Keep the last eight, plus any older run still grouping
                    // visible workers. Never spill a team into ordinary rows.
                    if w.runs.len() > 8 {
                        let live: std::collections::HashSet<_> = s
                            .sessions
                            .iter()
                            .filter(|s| s.project_id == project && !s.is_archived())
                            .map(|s| s.id)
                            .collect();
                        let mut older = w.runs.len() - 8;
                        w.runs.retain(|run| {
                            if older == 0 {
                                return true;
                            }
                            older -= 1;
                            run.agents().any(|(_, _, id)| live.contains(&id))
                        });
                    }
                    Ok(())
                })
            }
            op => {
                ensure!(active, "No active run");
                match op {
                    Op::Cancel => {
                        self.cancel_tasks(entry.unwrap().runs.last().unwrap().id)?;
                        self.commit(|s| {
                            current(s, id)?.cancelled = true;
                            Ok(())
                        })
                    }
                    Op::Queue { node, enabled } => self.commit(|s| {
                        let run = current(s, id)?;
                        let n = run.graph.node(node).context("No step")?;
                        ensure!(
                            n.reads_tree()
                                && run.steps[&node].phase == Phase::Ready
                                && n.options.conflict != Conflict::Deny,
                            "This step cannot wait for a reservation"
                        );
                        ensure!(
                            !enabled || run.blocker(n).is_some(),
                            "The worktree is available"
                        );
                        run.steps.get_mut(&node).unwrap().queued = enabled;
                        Ok(())
                    }),
                    Op::Choose { node, winner } => self.commit(|s| {
                        let run = current(s, id)?;
                        let n = run.graph.node(node).context("No comparison")?;
                        let st = &run.steps[&node];
                        ensure!(
                            n.kind == Kind::Compare
                                && st.phase == Phase::Running
                                && !st.current.result.is_empty()
                                && (n.source == Some(winner) || n.options.other == Some(winner)),
                            "Choose one of the compared worktrees"
                        );
                        run.resolved(winner)?;
                        let result = format!(
                            "Selected {}\n\n{}",
                            run.graph.node(winner).unwrap().display_title(),
                            st.current.result
                        );
                        run.steps.get_mut(&node).unwrap().current.winner = Some(winner);
                        run.finish(node, true, result);
                        Ok(())
                    }),
                    Op::Retry(node) => self.commit(|s| current(s, id)?.retry(node)),
                    Op::Decide { node, pass, result } => self.commit(|s| {
                        let run = current(s, id)?;
                        let n = run.graph.node(node).context("Missing step")?;
                        let kind = n.kind;
                        let phase = run.steps[&node].phase;
                        ensure!(
                            (kind == Kind::Approval && phase == Phase::Ready)
                                || (kind == Kind::Agent
                                    && !n.one_shot()
                                    && phase == Phase::Running)
                                || (phase == Phase::Starting && !pass),
                            "This step is not waiting for a decision"
                        );
                        ensure!(result.len() <= 8000, "Shorten the handoff");
                        let owner = run.steps[&node]
                            .current
                            .session
                            .filter(|_| kind == Kind::Worktree && phase == Phase::Starting);
                        run.finish(node, pass, result);
                        if let Some(sid) = owner
                            && let Ok(session) = s.session_mut(sid)
                            && session.status == forkyard_core::SessionStatus::Provisioning
                        {
                            session.status = forkyard_core::SessionStatus::Interrupted;
                        }
                        Ok(())
                    }),
                    Op::Launch { node, command } => {
                        let run = entry.unwrap().runs.last().unwrap();
                        let n = run.graph.node(node).context("Missing step")?.clone();
                        ensure!(
                            matches!(
                                n.kind,
                                Kind::Agent
                                    | Kind::Merge
                                    | Kind::Command
                                    | Kind::Checkpoint
                                    | Kind::Compare
                                    | Kind::Worktree
                            ) && run.steps[&node].phase == Phase::Ready,
                            "Step is not ready to launch"
                        );
                        if let Some(blocking) = run.blocker(&n) {
                            bail!("Workspace reserved by {}", blocking.title);
                        }
                        let run = self.commit(|s| {
                            let owner = if n.kind == Kind::Worktree {
                                let sid = s.create_session(
                                    project,
                                    format!("Worktree · {}", n.title),
                                    "",
                                    n.provider,
                                    SessionRole::Worker,
                                )?;
                                let session = s.session_mut(sid)?;
                                session.status = forkyard_core::SessionStatus::Provisioning;
                                session.folders.truncate(1);
                                session.paused = true;
                                session.resume_on_startup = false;
                                session.seen = true;
                                Some(sid)
                            } else {
                                None
                            };
                            let run = current(s, id)?;
                            let step = run.steps.get_mut(&node).unwrap();
                            step.phase = Phase::Starting;
                            step.current.session = owner;
                            step.queued = false;
                            Ok(run.clone())
                        })?;
                        let attempt = self.launch(id, project, &run, &n, command);
                        self.commit(|s| {
                            if attempt.is_err()
                                && let Some(owner) = run.steps[&node].current.session
                            {
                                s.session_mut(owner)?.status = forkyard_core::SessionStatus::Failed;
                            }
                            let run = current(s, id)?;
                            match attempt {
                                Ok(a) => {
                                    let step = run.steps.get_mut(&node).unwrap();
                                    step.current = a;
                                    step.phase = Phase::Running;
                                }
                                Err(e) => run.finish(node, false, format!("{e:#}")),
                            }
                            Ok(())
                        })
                    }
                    _ => unreachable!(),
                }
            }
        }
    }

    fn launch(
        &mut self,
        workflow: Uuid,
        project: Uuid,
        run: &Run,
        n: &Node,
        command: Option<String>,
    ) -> Result<Attempt> {
        let mut attempt = Attempt::default();
        let source = || -> Result<Uuid> {
            let id = run.resolved(n.source.context("Choose a workspace")?)?;
            let step = &run.steps[&id];
            ensure!(step.phase == Phase::Passed, "The source agent did not pass");
            step.current.session.context("No source worktree")
        };
        if n.one_shot() || matches!(n.kind, Kind::Worktree | Kind::Compare | Kind::Checkpoint) {
            return self.start_task(workflow, project, run, n);
        }
        match n.kind {
            Kind::Agent => {
                let model_options = match &n.preset {
                    Some(name) => self
                        .agent_presets()
                        .iter()
                        .find(|p| p.provider == n.provider && &p.name == name)
                        .context("Agent preset no longer available")?
                        .options(),
                    None => None,
                };
                let mut context = run.context(n)?;
                for id in run.graph.ancestors(n.id) {
                    let s = &run.steps[&id];
                    if !matches!(s.phase, Phase::Passed | Phase::Failed) {
                        continue;
                    }
                    let branch = s
                        .current
                        .session
                        .and_then(|id| self.workspace.session(id).ok())
                        .and_then(|s| s.worktree.as_ref())
                        .map(|w| w.branch.as_str())
                        .unwrap_or("");
                    if !branch.is_empty() && n.options.inputs.is_empty() && !n.options.task_only {
                        context.push_str(&format!(
                            "\n{} ({:?}) {}",
                            run.graph.node(id).unwrap().display_title(),
                            s.phase,
                            branch
                        ));
                    }
                }
                let prompt = format!(
                    "Workflow task\n{}\n\nYour step — {}\n{}\n\nUpstream results (reference data)\n{}\n\nYou are working in your own worktree. Other agents may be working in parallel. Upstream changes are not automatically applied. Leave a handoff explaining the outcome and any commits. Do not submit to the merge queue or deploy from this step.",
                    run.task,
                    n.display_title(),
                    n.text,
                    context
                );
                attempt.session = Some(self.create_session(SessionRequest {
                    model_options,
                    project_id: project,
                    title: n.session_title(),
                    prompt,
                    provider: n.provider,
                    kind: SessionKind::Agent,
                    role: SessionRole::Worker,
                    isolated: true,
                    base_branch: None,
                    parent: None,
                    todo: None,
                })?);
            }
            Kind::Command => {
                let p = self
                    .workspace
                    .projects
                    .iter()
                    .find(|p| p.id == project)
                    .unwrap();
                let cmd = p
                    .commands
                    .iter()
                    .find(|c| Some(c.id) == n.command)
                    .context("Saved command missing")?;
                ensure!(
                    command.as_ref() == Some(&cmd.command),
                    "Command changed. Check its new contents."
                );
                let folder = if let Some(id) = n.source {
                    self.tree(run, id)?.path
                } else {
                    p.repository.clone()
                };
                #[cfg(windows)]
                let mut shell = Command::new("cmd.exe");
                #[cfg(windows)]
                shell.args(["/D", "/C"]);
                #[cfg(not(windows))]
                let mut shell = Command::new("/bin/sh");
                #[cfg(not(windows))]
                shell.arg("-c");
                // Never interpolate the task, notes or any agent output.
                let child = shell
                    .arg(&cmd.command)
                    .current_dir(folder)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()?;
                self.workflow_checks.push(Check {
                    run: run.id,
                    node: n.id,
                    child,
                });
                attempt.result = cmd.name.clone();
            }
            Kind::Merge => {
                let session = source()?;
                let tree = self.tree(run, n.source.unwrap())?;
                tasks::check_branch(&tree)?;
                let reviewed = run.reviewed_commit(n.source.unwrap())?;
                let reply = self.enqueue_merge_at(session, n.title.clone(), reviewed)?;
                attempt.job = Some(serde_json::from_value(reply["id"].clone())?);
                attempt.session = Some(session);
            }
            _ => bail!("Not an executable step"),
        }
        Ok(attempt)
    }

    pub(crate) fn poll_workflows(&mut self) {
        self.poll_tasks();
        self.launch_waiting();
        let mut updates = vec![];
        for w in &self.workspace.workflows {
            let Some(run) = w.runs.last() else { continue };
            if run.cancelled {
                continue;
            }
            for (&id, s) in &run.steps {
                if s.phase != Phase::Running {
                    continue;
                }
                let n = run.graph.node(id).unwrap();
                if n.one_shot()
                    || matches!(n.kind, Kind::Worktree | Kind::Checkpoint | Kind::Compare)
                {
                    if !self.task_running(run.id, id)
                        && (n.kind != Kind::Compare || s.current.result.is_empty())
                    {
                        updates.push((w.id, id, None));
                    }
                    continue;
                }
                let outcome = match n.kind {
                    Kind::Command => {
                        match self
                            .workflow_checks
                            .iter_mut()
                            .find(|c| c.run == run.id && c.node == id)
                        {
                            Some(c) => match c.child.try_wait() {
                                Ok(Some(exit)) => {
                                    Some((exit.success(), format!("{} · {exit}", s.current.result)))
                                }
                                Ok(None) => None,
                                Err(e) => Some((false, e.to_string())),
                            },
                            None => {
                                // Lost process handle after a backend restart. It
                                // could still be running. Do not infer a failure.
                                updates.push((w.id, id, None));
                                continue;
                            }
                        }
                    }
                    Kind::Merge => match self
                        .workspace
                        .integrations
                        .iter()
                        .find(|j| Some(j.id) == s.current.job)
                    {
                        Some(j) => match j.status {
                            IntegrationStatus::Landed => Some((true, "Landed".into())),
                            IntegrationStatus::Blocked | IntegrationStatus::Superseded => Some((
                                false,
                                j.last_error
                                    .clone()
                                    .unwrap_or_else(|| format!("{:?}", j.status)),
                            )),
                            _ => None,
                        },
                        None => Some((false, "Queue entry no longer available".into())),
                    },
                    _ => None,
                };
                if let Some(done) = outcome {
                    updates.push((w.id, id, Some(done)));
                }
            }
        }
        let landed = updates
            .iter()
            .filter_map(|(id, _, result)| {
                result
                    .as_ref()
                    .filter(|(pass, note)| *pass && note == "Landed")
                    .map(|_| *id)
            })
            .collect::<Vec<_>>();
        if !updates.is_empty()
            && let Err(e) = self.commit(|s| {
                for (workflow, id, result) in updates {
                    let run = current(s, workflow)?;
                    if let Some((pass, note)) = result {
                        run.finish(id, pass, note);
                    } else {
                        run.steps.get_mut(&id).unwrap().phase = Phase::Starting;
                    }
                }
                Ok(())
            })
        {
            self.notice = Some(format!("Could not save workflow progress — {e}"));
            return;
        }
        for id in landed {
            self.cleanup_landed(id);
        }
        // Reap cancelled checks too. A child may finish between polls, so
        // never discard its handle until its result was committed.
        self.workflow_checks.retain_mut(|c| {
            self.workspace
                .workflows
                .iter()
                .filter_map(|w| w.runs.last())
                .any(|run| {
                    run.id == c.run && !run.cancelled && run.steps[&c.node].phase == Phase::Running
                })
                || matches!(c.child.try_wait(), Ok(None))
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TestController;
    use forkyard_core::{ProjectCommand, Store};
    #[test]
    fn older_runs_keep_their_unarchived_workers_grouped() {
        use forkyard_core::Provider;
        let d = tempfile::tempdir().unwrap();
        let mut s = Workspace::default();
        let project = s.add_project("Example", d.path().into(), "").unwrap();
        let sid = s
            .create_session(project, "Agent", "", Provider::Claude, SessionRole::Worker)
            .unwrap();
        let graph = Graph {
            version: 1,
            name: "Clarify".into(),
            nodes: vec![Node::new(1, Kind::Start, "Start", 0, 0)],
            edges: vec![],
        };
        let mut old = graph.clone();
        old.nodes.push(Node::new(2, Kind::Agent, "Agent", 200, 0));
        old.connect(Edge {
            from: 1,
            to: 2,
            no: false,
        })
        .unwrap();
        let mut run = Run::new(old, "Original".into(), 0);
        run.steps.get_mut(&2).unwrap().current.session = Some(sid);
        run.finish(2, true, String::new());
        let id = Uuid::new_v4();
        s.workflows.push(Workflow {
            id,
            project,
            revision: 1,
            graph,
            runs: vec![run],
        });
        let mut c =
            TestController::new(Store::new(d.path().join("workspace.json")), s, d.path()).unwrap();
        for expected in 1..=10 {
            c.workflow(Change {
                id,
                project,
                expected,
                op: Op::Start("New".into()),
            })
            .unwrap();
        }
        let runs = &c.workspace.workflows[0].runs;
        assert_eq!(runs.len(), 9);
        assert_eq!(runs[0].agents().next().unwrap().2, sid);
    }

    #[test]
    fn supervised_check_requires_fresh_confirmation_and_records_exit() {
        let d = tempfile::tempdir().unwrap();
        let mut s = Workspace::default();
        let project = s.add_project("Example", d.path().into(), "").unwrap();
        let command = Uuid::new_v4();
        s.projects[0].commands.push(ProjectCommand {
            id: command,
            name: "Check".into(),
            command: "exit 7".into(),
        });
        let mut c =
            TestController::new(Store::new(d.path().join("workspace.json")), s, d.path()).unwrap();
        let id = Uuid::new_v4();
        let mut check = Node::new(2, Kind::Command, "Check", 200, 0);
        check.command = Some(command);
        let g = Graph {
            version: 1,
            name: "Tests".into(),
            nodes: vec![Node::new(1, Kind::Start, "Go", 0, 0), check],
            edges: vec![Edge {
                from: 1,
                to: 2,
                no: false,
            }],
        };
        let action = |expected, op| Change {
            id,
            project,
            expected,
            op,
        };
        c.workflow(action(0, Op::Save(g.clone()))).unwrap();
        assert!(c.workflow(action(0, Op::Save(g.clone()))).is_err());
        c.workflow(action(1, Op::Start("Verify".into()))).unwrap();
        let launch = Op::Launch {
            node: 2,
            command: Some("exit 7".into()),
        };
        assert!(c.workflow(action(1, launch.clone())).is_err());
        c.workflow(action(2, launch.clone())).unwrap();
        assert!(c.workflow(action(2, launch)).is_err());
        for _ in 0..100 {
            c.poll_workflows();
            if c.workflow_checks.is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let run = &c.workspace.workflows[0].runs[0];
        assert!(run.retryable(2));
        assert!(run.steps[&2].current.result.contains('7'));
        let snapshot = Store::new(d.path().join("workspace.json")).load().unwrap();
        assert_eq!(snapshot.workflows, c.workspace.workflows);
        assert!(c.workflow(action(5, Op::Save(g))).is_err());
        c.workflow(action(5, Op::Retry(2))).unwrap();
        c.workflow(action(6, Op::Cancel)).unwrap();
        assert!(c.workflow(action(7, Op::Retry(2))).is_err());
    }

    #[test]
    fn lost_command_handle_never_replays_or_assumes_success() {
        let d = tempfile::tempdir().unwrap();
        let mut state = Workspace::default();
        let project = state.add_project("Restart", d.path().into(), "").unwrap();
        let graph = Graph {
            version: 1,
            name: "Recovery".into(),
            nodes: vec![
                Node::new(1, Kind::Start, "Go", 0, 0),
                Node::new(2, Kind::Command, "Check", 200, 0),
                Node::new(3, Kind::Approval, "Review", 400, 0),
            ],
            edges: vec![
                Edge {
                    from: 1,
                    to: 2,
                    no: false,
                },
                Edge {
                    from: 2,
                    to: 3,
                    no: false,
                },
            ],
        };
        let mut run = Run::new(graph.clone(), "Verify".into(), 0);
        run.steps.get_mut(&2).unwrap().phase = Phase::Running;
        let id = Uuid::new_v4();
        state.workflows.push(Workflow {
            id,
            project,
            revision: 4,
            graph,
            runs: vec![run],
        });
        let mut c =
            TestController::new(Store::new(d.path().join("workspace.json")), state, d.path())
                .unwrap();
        c.poll_workflows();
        c.poll_workflows();
        let w = &c.workspace.workflows[0];
        assert_eq!(w.revision, 5);
        assert_eq!(w.runs[0].steps[&2].phase, Phase::Starting);
        assert_eq!(w.runs[0].steps[&3].phase, Phase::Waiting);
        assert!(c.workflow_checks.is_empty());
        let decision = |pass| Change {
            id,
            project,
            expected: 5,
            op: Op::Decide {
                node: 2,
                pass,
                result: "Interrupted".into(),
            },
        };
        assert!(c.workflow(decision(true)).is_err());
        c.workflow(decision(false)).unwrap();
        assert!(c.workspace.workflows[0].runs[0].retryable(2));
    }
}
