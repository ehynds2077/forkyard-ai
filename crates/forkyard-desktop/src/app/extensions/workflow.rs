//! Built-in workflow templates and local document edits. Rehearsals share
//! the live scheduler but cannot produce a backend command.
use forkyard_core::{Provider, workflow::*};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

pub const TEMPLATES: [&str; 5] = [
    "Feature delivery",
    "Test & triage",
    "Blank workflow",
    "Shared workspace",
    "Compare two builds",
];
pub const X: i32 = 216;
pub const Y: i32 = 152;

pub fn template(index: usize) -> Graph {
    use Kind::*;
    let mut g = Graph {
        version: 1,
        name: TEMPLATES[index].into(),
        nodes: vec![],
        edges: vec![],
    };
    let mut add = |kind, title: &str, col, row, provider, text: &str| {
        let mut n = Node::new(g.nodes.len() as u32 + 1, kind, title, col * X, row * Y);
        n.provider = provider;
        n.text = text.into();
        g.nodes.push(n);
    };
    use Provider::{Claude, Codex};
    add(Start, "New task", 0, 0, Codex, "");
    let edges: &[(u32, u32, bool)] = match index {
        0 => {
            add(
                Agent,
                "Build the UI",
                1,
                -1,
                Claude,
                "Implement the user interface for this task. Work within the frontend, commit the changes locally and describe any API assumptions.",
            );
            add(
                Agent,
                "Build the API",
                1,
                0,
                Codex,
                "Implement the backend for this task. Leave UI work to the other agent. Commit the changes locally and document the interface.",
            );
            add(
                Agent,
                "Plan the tests",
                1,
                1,
                Claude,
                "Identify the highest risk scenarios and write a focused test plan. Return the plan without editing files.",
            );
            add(Join, "Collect results", 2, 0, Codex, "");
            add(
                Agent,
                "Review changes",
                3,
                0,
                Codex,
                "Inspect the upstream commits and handoffs together against the test plan. Check interface compatibility. Report blockers and supporting evidence without modifying or merging branches.",
            );
            add(
                Approval,
                "Sign off",
                4,
                0,
                Codex,
                "Do the reviewed branches meet the brief and pass the planned checks?",
            );
            &[
                (1, 2, false),
                (1, 3, false),
                (1, 4, false),
                (2, 5, false),
                (3, 5, false),
                (4, 5, false),
                (5, 6, false),
                (6, 7, false),
            ]
        }
        1 => {
            add(
                Agent,
                "Implement fix",
                1,
                0,
                Codex,
                "Implement a small fix and commit locally for review.",
            );
            add(Command, "Run checks", 2, 0, Codex, "");
            add(Branch, "Checks passed?", 3, 0, Codex, "");
            add(
                Approval,
                "Review fix",
                4,
                -1,
                Codex,
                "Ready for submission?",
            );
            add(
                Agent,
                "Investigate",
                4,
                1,
                Claude,
                "Investigate the failed check on the upstream commit. Report causes and suggested fixes.",
            );
            g.nodes[2].source = Some(2);
            &[
                (1, 2, false),
                (2, 3, false),
                (3, 4, false),
                (4, 5, false),
                (4, 6, true),
            ]
        }
        3 | 4 => {
            add(
                Agent,
                "Clarify brief",
                1,
                0,
                Codex,
                "Clarify the task into an implementation brief and a short list of acceptance checks. Preserve constraints.",
            );
            if index == 3 {
                add(Worktree, "Feature branch", 2, 0, Codex, "");
                add(
                    Agent,
                    "Interface",
                    3,
                    -1,
                    Claude,
                    "Implement the interface for the brief in src/ui. Return the changes and a concise handoff.",
                );
                add(
                    Agent,
                    "Service",
                    3,
                    1,
                    Codex,
                    "Implement the service for the brief in src/api. Return the changes and a concise handoff.",
                );
                add(Join, "Sync edits", 4, 0, Codex, "");
                add(
                    Agent,
                    "Check fit",
                    5,
                    0,
                    Claude,
                    "Review both sets of files against the acceptance checks. Report missing behavior and mismatched interfaces.",
                );
                add(
                    Approval,
                    "Review",
                    6,
                    0,
                    Codex,
                    "Are these edits ready to commit?",
                );
                add(Checkpoint, "Save feature", 7, 0, Codex, "");
            } else {
                add(Worktree, "Branch A", 2, -1, Codex, "");
                add(Worktree, "Branch B", 2, 1, Codex, "");
                add(
                    Agent,
                    "Build A",
                    3,
                    -1,
                    Claude,
                    "Implement the brief in src. Favor simplicity. Summarize the tradeoffs.",
                );
                add(
                    Agent,
                    "Build B",
                    3,
                    1,
                    Codex,
                    "Implement the brief in src. Favor efficiency. Summarize the tradeoffs.",
                );
                add(Checkpoint, "Save A", 4, -1, Codex, "");
                add(Checkpoint, "Save B", 4, 1, Codex, "");
                add(Compare, "Pick a build", 5, 0, Codex, "");
                add(Merge, "Land winner", 6, 0, Codex, "");
            }
            g.nodes[1].options = Options {
                mode: Mode::Lightweight,
                fields: "brief:string\nchecks:list".into(),
                ..Default::default()
            };
            let mut scope = |index: usize, id, write: &str| {
                let n = &mut g.nodes[index];
                n.source = Some(id);
                n.options = Options {
                    mode: Mode::Scoped,
                    write: write.into(),
                    inputs: BTreeMap::from([(2, vec!["brief".into(), "checks".into()])]),
                    ..Default::default()
                };
            };
            if index == 3 {
                scope(3, 3, "src/ui");
                scope(4, 3, "src/api");
                g.nodes[6].source = Some(3);
                g.nodes[6].options = Options {
                    mode: Mode::Reader,
                    read: "src/ui, src/api".into(),
                    ..Default::default()
                };
                g.nodes[8].source = Some(3);
                &[
                    (1, 2, false),
                    (2, 3, false),
                    (3, 4, false),
                    (3, 5, false),
                    (4, 6, false),
                    (5, 6, false),
                    (6, 7, false),
                    (7, 8, false),
                    (8, 9, false),
                ]
            } else {
                scope(4, 3, "src");
                scope(5, 4, "src");
                g.nodes[6].source = Some(3);
                g.nodes[7].source = Some(4);
                g.nodes[8].source = Some(7);
                g.nodes[8].options.other = Some(8);
                g.nodes[9].source = Some(9);
                &[
                    (1, 2, false),
                    (2, 3, false),
                    (2, 4, false),
                    (3, 5, false),
                    (4, 6, false),
                    (5, 7, false),
                    (6, 8, false),
                    (7, 9, false),
                    (8, 9, false),
                    (9, 10, false),
                ]
            }
        }
        _ => &[],
    };
    for &(from, to, no) in edges {
        g.connect(Edge { from, to, no }).unwrap();
    }
    g
}

fn place(graph: &mut Graph, mut n: Node) {
    while graph
        .nodes
        .iter()
        .any(|a| (a.x - n.x).abs() < 184 && (a.y - n.y).abs() < 112)
    {
        n.y += Y;
    }
    graph.nodes.push(n);
}

/// Add a destination and its wire in the same undoable inspector edit.
pub(super) fn add_destination(
    g: &mut Graph,
    from: u32,
    no: bool,
    kind: Kind,
) -> Result<(), String> {
    if g.nodes.len() >= 96 || g.edges.len() >= 192 {
        return Err("This workflow is full".into());
    }
    let source = g.node(from).ok_or("Missing step")?;
    let id = g.nodes.iter().map(|n| n.id).max().unwrap_or(0) + 1;
    let y = source.y
        + if source.kind != Kind::Branch {
            0
        } else if no {
            Y / 2
        } else {
            -Y / 2
        };
    let step = Node::new(id, kind, kind.label(), source.x + X, y);
    place(g, step);
    let last = g.nodes.last().unwrap();
    if last.x.unsigned_abs() > 100000 || last.y.unsigned_abs() > 100000 || id >= 1_000_000 {
        g.nodes.pop();
        return Err("Arrange this workflow before adding steps".into());
    }
    if let Err(error) = g.connect(Edge { from, to: id, no }) {
        g.nodes.pop();
        return Err(error.to_string());
    }
    Ok(())
}
pub struct Document {
    pub graph: Graph,
    pub id: Uuid,
    pub revision: u64,
    pub selected: BTreeSet<u32>,
    undo: Vec<Graph>,
    redo: Vec<Graph>,
    editing: Option<u32>,
}

impl Default for Document {
    fn default() -> Self {
        Self::new(template(0))
    }
}

impl Document {
    pub fn new(graph: Graph) -> Self {
        Self {
            graph,
            id: Uuid::new_v4(),
            revision: 0,
            selected: BTreeSet::new(),
            undo: vec![],
            redo: vec![],
            editing: None,
        }
    }
    pub fn open(w: &Workflow) -> Self {
        let mut doc = Self::new(w.graph.clone());
        doc.id = w.id;
        doc.revision = w.revision;
        doc
    }
    pub fn single(&self) -> Option<u32> {
        if self.selected.len() == 1 {
            self.selected.first().copied()
        } else {
            None
        }
    }
    pub fn checkpoint(&mut self, before: Graph, field: Option<u32>) {
        if before == self.graph {
            return;
        }
        if field.is_none() || field != self.editing {
            if self.undo.len() >= 80 {
                self.undo.remove(0);
            }
            self.undo.push(before);
        }
        self.redo.clear();
        self.editing = field;
    }
    pub fn end_edit(&mut self) {
        self.editing = None;
    }
    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }
    pub fn history(&mut self, redo: bool) {
        let (source, target) = if redo {
            (&mut self.redo, &mut self.undo)
        } else {
            (&mut self.undo, &mut self.redo)
        };
        if let Some(next) = source.pop() {
            target.push(std::mem::replace(&mut self.graph, next));
            self.selected.retain(|&id| self.graph.node(id).is_some());
            self.end_edit();
        }
    }
    pub fn remove(&mut self) {
        let before = self.graph.clone();
        self.graph.nodes.retain(|n| !self.selected.contains(&n.id));
        self.graph
            .edges
            .retain(|e| !self.selected.contains(&e.from) && !self.selected.contains(&e.to));
        for n in &mut self.graph.nodes {
            if n.source.is_some_and(|id| self.selected.contains(&id)) {
                n.source = None;
            }
            if n.options
                .other
                .is_some_and(|id| self.selected.contains(&id))
            {
                n.options.other = None;
            }
            n.options.inputs.retain(|id, _| !self.selected.contains(id));
        }
        self.selected.clear();
        self.checkpoint(before, None);
    }
    pub fn add(&mut self, kind: Kind, x: i32, y: i32) {
        if self.graph.nodes.len() >= 96 {
            return;
        }
        let before = self.graph.clone();
        let id = self.next_id();
        place(&mut self.graph, Node::new(id, kind, kind.label(), x, y));
        self.selected = BTreeSet::from([id]);
        self.checkpoint(before, None);
    }
    fn next_id(&self) -> u32 {
        self.graph.nodes.iter().map(|n| n.id).max().unwrap_or(0) + 1
    }
    pub fn duplicate(&mut self) {
        let before = self.graph.clone();
        if before.nodes.len() + self.selected.len() > 96 {
            return;
        }
        let mut ids = BTreeMap::new();
        let mut offset = Y;
        while before
            .nodes
            .iter()
            .filter(|n| self.selected.contains(&n.id))
            .any(|n| {
                before
                    .nodes
                    .iter()
                    .any(|m| (n.x - m.x).abs() < 184 && (n.y + offset - m.y).abs() < 112)
            })
        {
            offset += Y;
        }
        for mut n in before
            .nodes
            .iter()
            .filter(|n| self.selected.contains(&n.id))
            .cloned()
        {
            let id = self.next_id();
            ids.insert(n.id, id);
            n.id = id;
            n.y += offset;
            self.graph.nodes.push(n);
        }
        for n in self.graph.nodes.iter_mut().skip(before.nodes.len()) {
            n.remap(&ids);
        }
        for e in &before.edges {
            if let (Some(&from), Some(&to)) = (ids.get(&e.from), ids.get(&e.to)) {
                self.graph.edges.push(Edge { from, to, no: e.no });
            }
        }
        self.selected = ids.into_values().collect();
        self.checkpoint(before, None);
    }
    pub fn arrange(&mut self) {
        let before = self.graph.clone();
        for (col, layer) in self.graph.layers().iter().enumerate() {
            for (row, id) in layer.iter().enumerate() {
                let n = self.graph.nodes.iter_mut().find(|n| n.id == *id).unwrap();
                n.x = col as i32 * X;
                n.y = (row as i32 * 2 + 1 - layer.len() as i32) * Y / 2;
            }
        }
        self.checkpoint(before, None);
    }
}

pub(super) fn sample_result(n: &Node) -> String {
    if n.one_shot() && !n.options.fields.is_empty() {
        n.options
            .schema()
            .unwrap_or_default()
            .into_iter()
            .map(|(name, ty)| {
                (
                    name,
                    match ty.as_str() {
                        "list" => serde_json::json!(["Example check"]),
                        "number" => serde_json::json!(1),
                        "boolean" => serde_json::json!(true),
                        _ => serde_json::json!("Simulated output"),
                    },
                )
            })
            .collect::<serde_json::Value>()
            .to_string()
    } else {
        "Simulated success".into()
    }
}
pub fn tick(run: &mut Run) {
    let batch: Vec<_> = run
        .graph
        .nodes
        .iter()
        .filter_map(|n| (run.steps[&n.id].phase == Phase::Running).then_some(n.id))
        .collect();
    for id in batch {
        let n = run.graph.node(id).unwrap();
        let result = sample_result(n);
        run.finish(id, true, result);
    }
    for n in &run.graph.nodes {
        let step = run.steps.get_mut(&n.id).unwrap();
        if !n.human() && step.phase == Phase::Ready {
            step.phase = Phase::Running;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rehearsals_reach_approval_without_launching() {
        for i in 0..TEMPLATES.len() {
            let g = template(i);
            g.validate(None).unwrap();
            let mut r = Run::new(g, String::new(), 0);
            for _ in 0..12 {
                tick(&mut r);
            }
            assert_eq!(r.active(), i != 2);
            assert!(
                r.steps
                    .values()
                    .all(|s| s.current.session.is_none() && s.current.job.is_none())
            );
        }
    }
    #[test]
    fn reversible_group_edit_preserves_internal_wires() {
        let mut doc = Document::new(template(1));
        doc.selected.extend([2, 3]);
        doc.duplicate();
        assert_eq!(doc.graph.nodes[7].source, Some(7));
        assert_eq!(doc.graph.edges.last().unwrap().to, 8);
        doc.remove();
        assert_eq!(doc.graph, template(1));
        doc.history(false);
        assert_eq!(doc.graph.nodes.len(), 8);
        doc.history(true);
        assert_eq!(doc.graph, template(1));
    }

    #[test]
    fn build_a_condition_with_only_inspector_actions() {
        let mut g = template(2);
        add_destination(&mut g, 1, false, Kind::Branch).unwrap();
        g.nodes[1].options.condition.value = "bug".into();
        add_destination(&mut g, 2, false, Kind::Agent).unwrap();
        add_destination(&mut g, 2, true, Kind::Approval).unwrap();
        g.validate(None).unwrap();
        assert!(g.nodes[2].y < g.nodes[3].y);
        let before = g.clone();
        assert!(add_destination(&mut g, 2, true, Kind::Start).is_err());
        assert_eq!(g, before);
        let yes = Run::new(g.clone(), "fix bug".into(), 0);
        let no = Run::new(g, "feature".into(), 0);
        assert_eq!(yes.steps[&3].phase, Phase::Ready);
        assert_eq!(no.steps[&4].phase, Phase::Ready);
    }
}
