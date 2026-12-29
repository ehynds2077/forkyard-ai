//! Versioned workflow documents and deterministic scheduling shared by the
//! backend and the local rehearsal. This module never performs an effect.
mod condition;
mod options;
use crate::{AgentPreset, Project, ProjectId, Provider};
use anyhow::{Result, ensure};
pub use condition::*;
pub use options::*;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Kind {
    Start,
    Agent,
    Command,
    Branch,
    Join,
    Approval,
    Merge,
    Notify,
    Worktree,
    Checkpoint,
    Compare,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Worktree => "Worktree",
            Self::Checkpoint => "Checkpoint",
            Self::Compare => "Compare",
            Self::Start => "Trigger",
            Self::Agent => "Agent",
            Self::Command => "Command",
            Self::Branch => "Condition",
            Self::Join => "Join",
            Self::Approval => "Approval",
            Self::Merge => "Merge queue",
            Self::Notify => "Note",
        }
    }
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct Node {
    pub id: u32,
    pub x: i32,
    pub y: i32,
    pub kind: Kind,
    pub title: String,
    pub text: String,
    pub provider: Provider,
    pub preset: Option<String>,
    pub command: Option<Uuid>,
    /// An upstream workspace, checkpoint, private agent or chosen build.
    pub source: Option<u32>,
    #[serde(default, skip_serializing_if = "Options::empty")]
    pub options: Options,
}
impl Node {
    /// Old workflows and newly dropped nodes often have the placeholder
    /// "Agent". Keep explicit names, and give the placeholder a useful label.
    pub fn display_title(&self) -> std::borrow::Cow<'_, str> {
        if self.kind != Kind::Agent || !self.title.trim().eq_ignore_ascii_case("agent") {
            return self.title.as_str().into();
        }
        let first = self.text.trim().lines().next().unwrap_or("").trim();
        if first.is_empty() {
            return format!("{} step {}", self.provider.label(), self.id).into();
        }
        let mut chars = first.chars();
        let mut title: String = chars.by_ref().take(52).collect();
        if chars.next().is_some() {
            title.push('…');
        }
        title.into()
    }

    pub fn session_title(&self) -> String {
        if self.title.trim().eq_ignore_ascii_case("agent") {
            format!(
                "{} · {}",
                self.display_title(),
                self.preset.as_deref().unwrap_or(self.provider.label())
            )
        } else {
            self.title.clone()
        }
    }

    pub fn new(id: u32, kind: Kind, title: &str, x: i32, y: i32) -> Self {
        Self {
            id,
            x,
            y,
            kind,
            title: title.into(),
            text: String::new(),
            provider: Provider::Codex,
            preset: None,
            command: None,
            source: None,
            options: Options::default(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct Edge {
    pub from: u32,
    pub to: u32,
    pub no: bool,
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct Graph {
    pub version: u16,
    pub name: String,
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
}

impl Graph {
    pub fn node(&self, id: u32) -> Option<&Node> {
        self.nodes.iter().find(|n| n.id == id)
    }

    pub fn parents(&self, id: u32) -> impl Iterator<Item = &Edge> {
        self.edges.iter().filter(move |e| e.to == id)
    }

    pub fn ancestors(&self, id: u32) -> BTreeSet<u32> {
        let mut visited = BTreeSet::new();
        let mut queue = vec![id];
        while let Some(next) = queue.pop() {
            for e in self.parents(next) {
                if visited.insert(e.from) {
                    queue.push(e.from);
                }
            }
        }
        visited
    }

    pub fn check_edge(&self, e: Edge) -> Result<()> {
        let from = self
            .node(e.from)
            .ok_or_else(|| anyhow::anyhow!("Missing output"))?;
        let to = self
            .node(e.to)
            .ok_or_else(|| anyhow::anyhow!("Missing input"))?;
        ensure!(
            e.from != e.to && !self.ancestors(e.from).contains(&e.to),
            "This connection would create a cycle"
        );
        ensure!(to.kind != Kind::Start, "A trigger has no inputs");
        ensure!(
            !e.no || from.kind == Kind::Branch,
            "Only conditions have a No path"
        );
        ensure!(!self.edges.contains(&e), "Already connected");
        ensure!(
            matches!(to.kind, Kind::Join | Kind::Compare) || self.parents(to.id).next().is_none(),
            "Use a join for multiple inputs"
        );
        ensure!(
            to.kind != Kind::Branch
                || matches!(
                    from.kind,
                    Kind::Start | Kind::Approval | Kind::Agent | Kind::Command
                ),
            "Choose a trigger, approval, command or agent to check"
        );
        Ok(())
    }
    pub fn connect(&mut self, e: Edge) -> Result<()> {
        self.check_edge(e)?;
        let to = self.node(e.to).unwrap();
        if to.kind == Kind::Branch
            && self.node(e.from).unwrap().kind == Kind::Start
            && to.options.condition == Condition::default()
        {
            self.nodes
                .iter_mut()
                .find(|n| n.id == e.to)
                .unwrap()
                .options
                .condition = Condition {
                subject: Subject::Text,
                test: Test::Contains,
                value: String::new(),
            };
        }
        self.edges.push(e);
        Ok(())
    }

    /// Incomplete drafts can be saved, but even drafts must be safe to display.
    pub fn check(&self) -> Result<()> {
        ensure!(self.version == 1, "Unsupported workflow version");
        ensure!(
            !self.name.trim().is_empty() && self.name.len() <= 256,
            "Give your workflow a short name"
        );
        ensure!(
            self.nodes.len() <= 96 && self.edges.len() <= 192,
            "Limit workflows to 96 steps and 192 connections"
        );
        let mut ids = BTreeSet::new();
        for n in &self.nodes {
            ensure!(
                ids.insert(n.id)
                    && n.id < 1_000_000
                    && n.x.unsigned_abs() <= 100_000
                    && n.y.unsigned_abs() <= 100_000,
                "Invalid step identifier or position"
            );
            ensure!(
                n.title.len() <= 256
                    && n.text.len() <= 16000
                    && n.options.base.len() <= 256
                    && n.options.condition.value.len() <= 2048
                    && !matches!(&n.options.condition.subject,Subject::Field(key) if key.len()>48)
                    && n.options.read.len() + n.options.write.len() + n.options.fields.len()
                        <= 8192
                    && n.options.inputs.len() <= 96
                    && n.options
                        .inputs
                        .values()
                        .all(|v| v.len() <= 16 && v.iter().all(|k| k.len() <= 48))
                    && n.preset.as_ref().is_none_or(|s| s.len() <= 512),
                "Shorten the step title or instructions"
            );
        }
        let mut copy = self.clone();
        copy.edges.clear();
        for e in &self.edges {
            copy.connect(*e)?;
        }
        Ok(())
    }

    /// Longest path ranks give a stable layout and an evaluation order.
    pub fn layers(&self) -> Vec<Vec<u32>> {
        let mut done = BTreeSet::new();
        let mut layers = vec![];
        loop {
            let next: Vec<_> = self
                .nodes
                .iter()
                .filter(|n| {
                    !done.contains(&n.id) && self.parents(n.id).all(|e| done.contains(&e.from))
                })
                .map(|n| n.id)
                .collect();
            if next.is_empty() {
                break;
            }
            done.extend(next.iter().copied());
            layers.push(next);
        }
        layers
    }

    /// Rehearsals use simulated resources. Live runs resolve saved references.
    pub fn validate(&self, live: Option<(&Project, &[AgentPreset])>) -> Result<()> {
        self.check()?;
        ensure!(
            self.nodes.iter().filter(|n| n.kind == Kind::Start).count() == 1,
            "Use exactly one trigger"
        );
        for n in &self.nodes {
            self.check_options(n)?;
            let title = &n.title;
            ensure!(!title.trim().is_empty(), "Name step {}", n.id);
            if n.kind != Kind::Start {
                ensure!(
                    self.parents(n.id).next().is_some(),
                    "Connect “{title}” to the workflow"
                );
            }
            match n.kind {
                Kind::Join => ensure!(
                    self.parents(n.id).count() >= 2,
                    "“{title}” needs at least two inputs"
                ),
                Kind::Branch => {
                    let source = self
                        .condition_source(n.id)
                        .ok_or_else(|| anyhow::anyhow!("Choose the input for “{title}”"))?;
                    n.options
                        .condition
                        .validate(source)
                        .map_err(|e| anyhow::anyhow!("“{title}” · {e}"))?;
                    for no in [false, true] {
                        ensure!(
                            self.edges.iter().any(|e| e.from == n.id && e.no == no),
                            "Choose a {} destination for “{title}”",
                            if no { "No" } else { "Yes" }
                        );
                    }
                }
                Kind::Command | Kind::Merge => {
                    if n.kind == Kind::Command
                        && let Some((project, _)) = live
                    {
                        ensure!(
                            project.commands.iter().any(|c| Some(c.id) == n.command),
                            "Choose a saved command for “{title}”"
                        );
                    }
                }
                Kind::Agent => {
                    if let Some((_, presets)) = live {
                        ensure!(!n.text.trim().is_empty(), "Add instructions for “{title}”");
                        if n.one_shot() && n.options.strict {
                            ensure!(
                                presets.iter().any(|p| p.provider == n.provider
                                    && Some(&p.name) == n.preset.as_ref()
                                    && !p.model.trim().is_empty()),
                                "Select a preset with an API model for “{title}”"
                            );
                        }
                        if let Some(name) = &n.preset {
                            ensure!(
                                presets
                                    .iter()
                                    .any(|p| p.provider == n.provider && &p.name == name),
                                "Choose an available preset for “{title}”"
                            );
                        }
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn handled(&self, id: u32) -> bool {
        self.edges.iter().any(|e| {
            e.from == id
                && self
                    .node(e.to)
                    .is_some_and(|n| n.kind == Kind::Branch && n.options.condition.outcome())
        })
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Phase {
    #[default]
    Waiting,
    Ready,
    Starting,
    Running,
    Passed,
    Failed,
    Skipped,
}

#[derive(Clone, Default, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct Candidate {
    pub commit: String,
    pub summary: String,
    pub notes: String,
}

#[derive(Clone, Default, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct Attempt {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub candidates: BTreeMap<u32, Candidate>,
    pub session: Option<Uuid>,
    pub job: Option<Uuid>,
    pub result: String,
    #[serde(default)]
    pub winner: Option<u32>,
    #[serde(default)]
    pub duration_ms: u64,
    #[serde(default)]
    pub tokens: Option<u64>,
    #[serde(default)]
    pub changed: Vec<String>,
}
#[derive(Clone, Default, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct Step {
    pub phase: Phase,
    /// True when the condition took its lower (No) port.
    pub failure_path: bool,
    pub current: Attempt,
    pub previous: Vec<Attempt>,
    #[serde(default)]
    pub queued: bool,
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct Run {
    pub id: Uuid,
    pub graph: Graph,
    pub task: String,
    pub started: u64,
    pub cancelled: bool,
    pub steps: BTreeMap<u32, Step>,
}

impl Run {
    /// A merge step points back to the worker. Agents and worktree nodes own
    /// sessions, and retries keep their older sessions in the same run.
    pub fn agents(&self) -> impl Iterator<Item = (&Node, usize, Uuid)> {
        self.graph
            .nodes
            .iter()
            .filter(|n| matches!(n.kind, Kind::Agent | Kind::Worktree))
            .flat_map(|n| {
                let s = &self.steps[&n.id];
                s.previous
                    .iter()
                    .chain(std::iter::once(&s.current))
                    .enumerate()
                    .filter_map(move |(index, a)| Some((n, index + 1, a.session?)))
            })
    }

    pub fn progress(&self) -> (usize, usize) {
        let done = self
            .steps
            .values()
            .filter(|s| matches!(s.phase, Phase::Passed | Phase::Failed | Phase::Skipped))
            .count();
        (done, self.steps.len())
    }

    /// The graph has already been validated by the caller.
    pub fn new(graph: Graph, task: String, started: u64) -> Self {
        let steps = graph
            .nodes
            .iter()
            .map(|n| (n.id, Step::default()))
            .collect();
        let mut run = Self {
            id: Uuid::new_v4(),
            graph,
            task,
            started,
            cancelled: false,
            steps,
        };
        run.settle();
        run
    }

    pub fn retryable(&self, id: u32) -> bool {
        !self.cancelled
            && self
                .steps
                .get(&id)
                .is_some_and(|s| s.phase == Phase::Failed)
            && !self.graph.handled(id)
    }
    pub fn active(&self) -> bool {
        !self.cancelled
            && self.steps.iter().any(|(&id, s)| {
                !matches!(s.phase, Phase::Passed | Phase::Skipped | Phase::Failed)
                    || self.retryable(id)
            })
    }

    pub fn retry(&mut self, id: u32) -> Result<()> {
        ensure!(self.retryable(id), "This step cannot be retried");
        let s = self.steps.get_mut(&id).unwrap();
        ensure!(s.previous.len() < 15, "Start a new run after 16 attempts");
        s.previous.push(std::mem::take(&mut s.current));
        s.phase = if self.graph.node(id).is_some_and(|n| n.kind == Kind::Branch) {
            Phase::Waiting
        } else {
            Phase::Ready
        };
        self.settle();
        Ok(())
    }

    pub fn finish(&mut self, id: u32, pass: bool, result: String) {
        let s = self.steps.get_mut(&id).unwrap();
        s.phase = if pass { Phase::Passed } else { Phase::Failed };
        s.current.result = result;
        self.settle();
    }

    /// Decide all purely logical steps in one forward pass. An unhandled
    /// failure holds its descendants for retry. Joins ignore untaken paths.
    fn settle(&mut self) {
        use Phase::*;
        if self.cancelled {
            return;
        }
        for id in self.graph.layers().into_iter().flatten() {
            if self.steps[&id].phase != Waiting {
                continue;
            }
            let n = self.graph.node(id).unwrap();
            let mut active = n.kind == Kind::Start;
            let mut blocked = false;
            let mut decision = None;
            for e in self.graph.parents(id) {
                let parent = &self.steps[&e.from];
                let route = self.graph.node(e.from).unwrap().kind == Kind::Branch;
                match parent.phase {
                    Passed | Failed
                        if n.kind == Kind::Branch
                            && (parent.phase == Passed || n.options.condition.outcome()) =>
                    {
                        let text = if self.graph.node(e.from).unwrap().kind == Kind::Start {
                            &self.task
                        } else {
                            &parent.current.result
                        };
                        decision = Some(n.options.condition.evaluate(parent.phase == Passed, text));
                        active = true;
                    }
                    Passed => active |= !route || parent.failure_path == e.no,
                    Failed if self.graph.handled(e.from) => {}
                    Skipped => {}
                    _ => blocked = true,
                }
            }
            if blocked {
                continue;
            }
            let step = self.steps.get_mut(&id).unwrap();
            step.phase = if !active {
                Skipped
            } else {
                match n.kind {
                    Kind::Start | Kind::Join => Passed,
                    Kind::Notify => {
                        step.current.result = n.text.clone();
                        Passed
                    }
                    Kind::Branch => {
                        match decision.expect("A condition has exactly one active input") {
                            Ok(yes) => {
                                step.failure_path = !yes;
                                step.current.result =
                                    match (n.options.condition == Condition::default(), yes) {
                                        (true, true) => "Success",
                                        (true, false) => "Failure",
                                        (false, true) => "Yes",
                                        (false, false) => "No",
                                    }
                                    .into();
                                Passed
                            }
                            Err(e) => {
                                step.current.result = e.to_string();
                                Failed
                            }
                        }
                    }
                    _ => Ready,
                }
            };
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Workflow {
    pub id: Uuid,
    pub project: ProjectId,
    pub revision: u64,
    pub graph: Graph,
    pub runs: Vec<Run>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change {
    pub id: Uuid,
    pub project: ProjectId,
    pub expected: u64,
    pub op: Op,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Op {
    Save(Graph),
    Delete,
    Start(String),
    Cancel,
    Retry(u32),
    Choose {
        node: u32,
        winner: u32,
    },
    Queue {
        node: u32,
        enabled: bool,
    },
    Launch {
        node: u32,
        command: Option<String>,
    },
    Decide {
        node: u32,
        pass: bool,
        result: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    fn graph(kinds: &[Kind], links: &[(u32, u32, bool)]) -> Graph {
        let mut g = Graph {
            version: 1,
            name: "Delivery".into(),
            nodes: kinds
                .iter()
                .enumerate()
                .map(|(i, k)| Node::new(i as u32, *k, k.label(), 0, 0))
                .collect(),
            edges: vec![],
        };
        for &(from, to, no) in links {
            g.connect(Edge { from, to, no }).unwrap();
        }
        g
    }
    #[test]
    fn agent_attempts_own_sessions_and_merge_references_do_not_duplicate_them() {
        let mut g = graph(
            &[Kind::Start, Kind::Agent, Kind::Merge],
            &[(0, 1, false), (1, 2, false)],
        );
        let node = &mut g.nodes[1];
        node.text = "Clarify the brief\nDo not edit code".into();
        assert_eq!(node.session_title(), "Clarify the brief · Codex");
        node.title = "Requirements".into();
        assert_eq!(node.session_title(), "Requirements");
        let mut run = Run::new(g, String::new(), 0);
        let first = Uuid::new_v4();
        let next = Uuid::new_v4();
        run.steps.get_mut(&1).unwrap().current.session = Some(first);
        run.finish(1, false, "Try again".into());
        run.retry(1).unwrap();
        run.steps.get_mut(&1).unwrap().current.session = Some(next);
        run.steps.get_mut(&2).unwrap().current.session = Some(next);
        let members: Vec<_> = run.agents().map(|(_, i, id)| (i, id)).collect();
        assert_eq!(members, vec![(1, first), (2, next)]);
    }

    #[test]
    fn failure_path_skips_success_and_joins() {
        use Kind::*;
        let g = graph(
            &[Start, Command, Branch, Agent, Approval, Join, Notify],
            &[
                (0, 1, false),
                (1, 2, false),
                (2, 3, false),
                (2, 4, true),
                (3, 5, false),
                (4, 5, false),
                (5, 6, false),
            ],
        );
        g.validate(None).unwrap();
        let mut r = Run::new(g, "Fix".into(), 0);
        r.finish(1, false, "Exit 1".into());
        assert_eq!(r.steps[&3].phase, Phase::Skipped);
        assert_eq!(r.steps[&4].phase, Phase::Ready);
        assert!(!r.retryable(1));
        r.finish(4, true, String::new());
        assert!(!r.active());
        assert_eq!(r.steps[&6].phase, Phase::Passed);
    }
    #[test]
    fn parallel_join_waits_for_retry() {
        use Kind::*;
        let g = graph(
            &[Start, Agent, Agent, Join, Approval],
            &[
                (0, 1, false),
                (0, 2, false),
                (1, 3, false),
                (2, 3, false),
                (3, 4, false),
            ],
        );
        let mut run = Run::new(g, "Build".into(), 0);
        run.finish(1, true, String::new());
        run.finish(2, false, "Needs work".into());
        assert_eq!(run.steps[&3].phase, Phase::Waiting);
        run.retry(2).unwrap();
        assert_eq!(run.steps[&2].previous[0].result, "Needs work");
        run.finish(2, true, String::new());
        assert_eq!(run.steps[&4].phase, Phase::Ready);
    }
    #[test]
    fn reject_invalid_connections_and_drafts() {
        use Kind::*;
        let mut g = graph(
            &[Start, Agent, Join, Command],
            &[(0, 1, false), (1, 2, false), (2, 3, false)],
        );
        assert!(g.validate(None).is_err());
        for (from, to) in [(3, 2), (1, 0), (0, 1), (3, 3), (1, 20)] {
            assert!(
                g.connect(Edge {
                    from,
                    to,
                    no: false
                })
                .is_err()
            );
        }
        g.connect(Edge {
            from: 0,
            to: 2,
            no: false,
        })
        .unwrap();
        g.validate(None).unwrap();
    }

    #[test]
    fn scoped_access_is_exclusive_only_for_overlapping_writes() {
        use Kind::*;
        let mut g = graph(
            &[Start, Worktree, Agent, Agent, Checkpoint],
            &[(0, 1, false), (1, 2, false), (1, 3, false), (1, 4, false)],
        );
        for id in 2..5 {
            g.nodes[id].source = Some(1);
        }
        g.nodes[2].options = Options {
            mode: Mode::Scoped,
            read: "public".into(),
            write: "src/api/**".into(),
            ..Default::default()
        };
        g.nodes[3].options = Options {
            mode: Mode::Reader,
            read: "src/api_test, public".into(),
            ..Default::default()
        };
        g.validate(None).unwrap();
        let mut run = Run::new(g, "Task".into(), 0);
        run.finish(1, true, "main".into());
        run.steps.get_mut(&2).unwrap().phase = Phase::Running;
        assert!(run.blocker(&run.graph.nodes[3]).is_none());
        assert_eq!(run.blocker(&run.graph.nodes[4]).unwrap().id, 2);
        run.graph.nodes[3].options.read = "src/API/file.rs".into();
        assert_eq!(run.blocker(&run.graph.nodes[3]).unwrap().id, 2);
        run.finish(2, false, "Failed".into());
        assert!(run.blocker(&run.graph.nodes[3]).is_none());
        run.graph.nodes[3].options.write = "src".into();
        assert!(run.graph.validate(None).is_err());
        for p in [
            "../test",
            "/tmp",
            "src/../../escape",
            ".ENV",
            "src/.git/config",
            "a\\b",
            "src/*",
            "a:foo",
        ] {
            assert!(!safe_path(p));
        }
    }
    #[test]
    fn selected_inputs_are_typed_and_legacy_workers_stay_private() {
        use Kind::*;
        let mut g = graph(&[Start, Agent, Agent], &[(0, 1, false), (1, 2, false)]);
        let legacy = serde_json::to_value(&g).unwrap();
        assert!(legacy["nodes"][1].get("options").is_none());
        let old: Graph = serde_json::from_value(legacy).unwrap();
        assert_eq!(old.nodes[1].options.mode, Mode::Session);
        g.nodes[1].options = Options {
            mode: Mode::Lightweight,
            fields: "brief:string\nchecks:list\nconfidence:number".into(),
            ..Default::default()
        };
        g.nodes[2].options.inputs.insert(1, vec!["checks".into()]);
        g.validate(None).unwrap();
        let mut run = Run::new(g, "Task".into(), 0);
        let options = &run.graph.nodes[1].options;
        let mut out = serde_json::json!({"brief":"omitted","checks":["test"],"confidence":0.75});
        let result = options.result(&out).unwrap();
        out["checks"] = serde_json::json!([1]);
        assert!(options.result(&out).is_err());
        run.finish(1, true, result);
        let context = run.context(&run.graph.nodes[2]).unwrap();
        assert!(!context.contains("omitted"));
        assert!(context.contains("test"));
        run.graph.nodes[2]
            .options
            .inputs
            .insert(1, vec!["typo".into()]);
        assert!(run.graph.validate(None).is_err());
        assert!(run.context(&run.graph.nodes[2]).is_err());
    }

    #[test]
    fn conditions_route_tasks_outcomes_and_typed_outputs() {
        use Kind::*;
        let mut g = graph(
            &[Start, Agent, Branch, Approval, Notify],
            &[(0, 1, false), (1, 2, false), (2, 3, false), (2, 4, true)],
        );
        g.nodes[1].options.mode = Mode::Lightweight;
        g.nodes[1].options.fields = "ready:boolean\nscore:number\ntags:list\ntitle:string".into();
        let response = r#"{"ready":true,"score":2,"tags":["alpha"],"title":"Test"}"#;
        for (name, test, v, yes) in [
            ("ready", Test::True, "", true),
            ("ready", Test::False, "", false),
            ("score", Test::Greater, "1.5", true),
            ("score", Test::Less, "2", false),
            ("tags", Test::Includes, "alpha", true),
            ("title", Test::StartsWith, "Te", true),
            ("title", Test::Contains, "test", false),
        ] {
            g.nodes[2].options.condition = Condition {
                subject: Subject::Field(name.into()),
                test,
                value: v.into(),
            };
            g.validate(None).unwrap();
            let restored: Graph =
                serde_json::from_str(&serde_json::to_string(&g).unwrap()).unwrap();
            let mut r = Run::new(restored, "task".into(), 0);
            r.finish(1, true, response.into());
            assert_eq!(r.steps[&2].failure_path, !yes);
            assert_eq!(
                r.steps[&3].phase,
                if yes { Phase::Ready } else { Phase::Skipped }
            );
            assert_eq!(
                r.steps[&4].phase,
                if yes { Phase::Skipped } else { Phase::Passed }
            );
        }
        let mut r = Run::new(g.clone(), "task".into(), 0);
        r.finish(1, false, "Test".into());
        assert!(r.retryable(1));
        assert_eq!(r.steps[&2].phase, Phase::Waiting);
        g.nodes[2].options.condition = Condition {
            subject: Subject::Field("score".into()),
            test: Test::Greater,
            value: "NaN".into(),
        };
        assert!(g.validate(None).is_err());
        g.nodes[2].options.condition.value = "10".into();
        assert!(g.set_condition_source(2, Some(3)).is_err());
        assert_eq!(g.condition_source(2).unwrap().id, 1);
        g.set_condition_source(2, Some(0)).unwrap();
        assert!(g.validate(None).is_err());
        g.nodes[2].options.condition.value = "fix".into();
        g.validate(None).unwrap();
        let r = Run::new(g, "Quick fix".into(), 0);
        assert_eq!(r.steps[&3].phase, Phase::Ready);
    }
    #[test]
    fn inverted_condition_routes_rejection_to_yes() {
        use Kind::*;
        let mut g = graph(
            &[Start, Approval, Branch, Agent, Notify],
            &[(0, 1, false), (1, 2, false), (2, 3, false), (2, 4, true)],
        );
        g.nodes[2].options.condition.test = Test::Failed;
        g.validate(None).unwrap();
        let mut r = Run::new(g, "Review".into(), 0);
        r.finish(1, false, String::new());
        assert_eq!(r.steps[&3].phase, Phase::Ready);
        assert!(!r.retryable(1));
    }
}
