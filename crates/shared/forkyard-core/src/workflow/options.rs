//! Resource and data dependencies are separate from scheduling edges.
//! They must point upstream, so a template cannot borrow another run's files.
use super::*;
use anyhow::Context;
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mode {
    #[default]
    Session,
    Lightweight,
    Reader,
    Scoped,
}
impl Mode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Session => "Private worker",
            Self::Lightweight => "Lightweight",
            Self::Reader => "Reader",
            Self::Scoped => "Scoped worker",
        }
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Conflict {
    #[default]
    Wait,
    Ask,
    Deny,
}

#[derive(Default, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Options {
    pub trigger: Trigger,
    pub condition: Condition,
    pub mode: Mode,
    /// Comma or newline separated repository-relative paths.
    pub read: String,
    pub write: String,
    pub conflict: Conflict,
    /// Flat output schema. Fields use name:type, one per line.
    pub fields: String,
    /// Empty means include all upstream handoffs. Otherwise select outputs.
    pub inputs: BTreeMap<u32, Vec<String>>,
    pub task_only: bool,
    pub other: Option<u32>,
    pub base: String,
    pub cleanup: bool,
    pub timeout: u32,
    pub strict: bool,
}
impl Options {
    pub fn empty(&self) -> bool {
        self == &Self::default()
    }
    pub fn limit(&self) -> u32 {
        if self.timeout == 0 { 300 } else { self.timeout }
    }
    pub fn schema(&self) -> Result<BTreeMap<String, String>> {
        let mut fields = BTreeMap::new();
        for item in self.fields.lines().map(str::trim).filter(|s| !s.is_empty()) {
            let (name, ty) = item.split_once(':').context("Use one name:type per line")?;
            let (name, ty) = (name.trim(), ty.trim());
            ensure!(
                !name.is_empty()
                    && name.len() <= 48
                    && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'),
                "Use letters, numbers and underscores for output names"
            );
            ensure!(
                matches!(ty, "string" | "number" | "boolean" | "list"),
                "Output type must be string, list, number or boolean"
            );
            ensure!(
                fields.insert(name.into(), ty.into()).is_none(),
                "Duplicate field {name}"
            );
        }
        ensure!(fields.len() <= 16, "Use at most 16 output fields");
        Ok(fields)
    }
    pub fn output_schema(&self) -> Result<Value> {
        let mut props = serde_json::Map::new();
        for (name, ty) in self.schema()? {
            props.insert(
                name,
                if ty == "list" {
                    json!({"type":"array","items":{"type":"string"}})
                } else {
                    json!({"type":ty})
                },
            );
        }
        if props.is_empty() {
            props.insert("result".into(), json!({"type":"string"}));
        }
        if self.mode == Mode::Scoped {
            ensure!(
                !props.contains_key("edits"),
                "The name edits is reserved for scoped changes"
            );
            props.insert("edits".into(),json!({"type":"array","items":{"type":"object","additionalProperties":false,"required":["path","content"],"properties":{"path":{"type":"string"},"content":{"type":"string"}}}}));
        }
        Ok(
            json!({"type":"object","properties":props,"additionalProperties":false,"required":props.keys().collect::<Vec<_>>()}),
        )
    }
    pub fn result(&self, data: &Value) -> Result<String> {
        let fields = self.schema()?;
        let obj = data.as_object().context("Expected a JSON object")?;
        if fields.is_empty() {
            ensure!(obj.len() == 1, "Unexpected output fields");
            let text = data["result"].as_str().context("Missing text result")?;
            ensure!(!text.trim().is_empty(), "Empty result");
            return Ok(text.to_owned());
        }
        ensure!(
            fields.len() == obj.len(),
            "Unexpected number of output fields"
        );
        for (name, ty) in fields {
            let value = &data[&name];
            ensure!(
                match ty.as_str() {
                    "string" => value.is_string(),
                    "number" => value.is_number(),
                    "boolean" => value.is_boolean(),
                    "list" => value
                        .as_array()
                        .is_some_and(|a| a.iter().all(Value::is_string)),
                    _ => false,
                },
                "Expected {ty} for {name}"
            );
        }
        Ok(data.to_string())
    }
}

pub fn paths(s: &str) -> impl Iterator<Item = &str> {
    s.split([',', '\n'])
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(|p| p.strip_suffix("/**").unwrap_or(p))
}
pub fn safe_path(p: &str) -> bool {
    !p.is_empty()
        && p.len() <= 512
        && p.split('/').all(|part| {
            !part.is_empty()
                && part != "."
                && part != ".."
                && !part.ends_with([' ', '.'])
                && !part.to_ascii_lowercase().starts_with(".git")
                && !part.to_ascii_lowercase().starts_with(".env")
                && part
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "._- @+()".contains(c))
        })
}
pub fn contains_path(root: &str, path: &str) -> bool {
    root == path || path.strip_prefix(root).is_some_and(|p| p.starts_with('/'))
}
fn overlap(a: &str, b: &str) -> bool {
    paths(a).any(|left| {
        paths(b).any(|right| {
            let (l, r) = (left.to_ascii_lowercase(), right.to_ascii_lowercase());
            contains_path(&l, &r) || contains_path(&r, &l)
        })
    })
}

impl Node {
    pub fn overlaps(&self, other: &Node) -> bool {
        let (a, b) = (&self.options, &other.options);
        overlap(&a.write, &b.write) || overlap(&a.write, &b.read) || overlap(&a.read, &b.write)
    }
    pub fn resource(&self) -> bool {
        matches!(self.kind, Kind::Worktree | Kind::Checkpoint | Kind::Compare)
            || (self.kind == Kind::Agent && self.options.mode == Mode::Session)
    }
    pub fn one_shot(&self) -> bool {
        self.kind == Kind::Agent && self.options.mode != Mode::Session
    }
    pub fn human(&self) -> bool {
        matches!(self.kind, Kind::Approval | Kind::Compare)
    }
    pub fn reads_tree(&self) -> bool {
        self.kind == Kind::Agent && matches!(self.options.mode, Mode::Reader | Mode::Scoped)
    }
    pub fn available_fields(&self) -> Vec<String> {
        self.options
            .schema()
            .unwrap_or_default()
            .into_keys()
            .collect()
    }
    pub fn remap(&mut self, ids: &BTreeMap<u32, u32>) {
        for id in [&mut self.source, &mut self.options.other]
            .into_iter()
            .flatten()
        {
            *id = ids.get(id).copied().unwrap_or(*id);
        }
        self.options.inputs = std::mem::take(&mut self.options.inputs)
            .into_iter()
            .map(|(id, v)| (ids.get(&id).copied().unwrap_or(id), v))
            .collect();
    }
}

impl Graph {
    pub fn check_options(&self, n: &Node) -> Result<()> {
        let o = &n.options;
        let upstream = self.ancestors(n.id);
        let resource =
            |id: u32| upstream.contains(&id) && self.node(id).is_some_and(Node::resource);
        let requires =
            matches!(n.kind, Kind::Merge | Kind::Checkpoint | Kind::Compare) || n.reads_tree();
        ensure!(
            !requires || n.source.is_some(),
            "Choose a workspace for “{}”",
            n.title
        );
        if let Some(id) = n.source {
            ensure!(
                resource(id),
                "Choose an upstream workspace for “{}”",
                n.title
            );
            ensure!(
                n.kind != Kind::Agent || n.reads_tree(),
                "This agent mode does not use a workspace"
            );
            if n.kind == Kind::Checkpoint || n.reads_tree() {
                ensure!(
                    self.node(id).is_some_and(|s| s.kind == Kind::Worktree),
                    "Choose a worktree node for “{}”",
                    n.title
                );
            }
        }
        if n.kind == Kind::Compare {
            ensure!(
                o.other.is_some_and(resource) && n.source != o.other,
                "Choose two different upstream workspaces to compare"
            );
        }
        if n.one_shot() {
            ensure!(
                matches!(n.provider, Provider::Claude | Provider::Codex),
                "One-shot steps support Claude and Codex"
            );
            o.output_schema()?;
            ensure!(
                (5..=3600).contains(&o.limit()),
                "Timeout must be 5–3600 seconds"
            );
            ensure!(
                o.mode == Mode::Scoped || o.write.trim().is_empty(),
                "Only scoped workers may write"
            );
            ensure!(
                o.mode != Mode::Scoped || paths(&o.write).next().is_some(),
                "Choose writable paths for “{}”",
                n.title
            );
            ensure!(
                o.mode != Mode::Reader || paths(&o.read).next().is_some(),
                "Choose paths for the reader"
            );
            ensure!(
                o.mode != Mode::Lightweight || o.read.trim().is_empty(),
                "Lightweight steps have no file access"
            );
            for p in paths(&o.read).chain(paths(&o.write)) {
                ensure!(
                    safe_path(p),
                    "Invalid scope “{p}”. Choose a relative file or directory"
                );
            }
        }
        ensure!(
            !o.task_only || o.inputs.is_empty(),
            "Choose specific inputs or just the task"
        );
        for (&id, fields) in &o.inputs {
            let from = self.node(id).context("Unknown data source")?;
            ensure!(
                upstream.contains(&id) && from.kind == Kind::Agent && n.kind == Kind::Agent,
                "Data must flow from an upstream agent"
            );
            let names = from.available_fields();
            ensure!(
                fields.iter().all(|key| names.contains(key)),
                "Missing output on “{}”",
                from.title
            );
        }
        Ok(())
    }
}
impl Run {
    /// A merge from a reviewed candidate or checkpoint must use the
    /// exact revision captured by that step.
    pub fn reviewed_commit(&self, id: u32) -> Result<Option<&str>> {
        let step = &self.steps.get(&id).context("Missing source")?.current;
        match self.graph.node(id).context("Missing source")?.kind {
            Kind::Checkpoint => Ok(Some(&step.result)),
            Kind::Compare => {
                let winner = step.winner.context("Pick a build first")?;
                Ok(Some(
                    &step
                        .candidates
                        .get(&winner)
                        .context("Missing comparison")?
                        .commit,
                ))
            }
            _ => Ok(None),
        }
    }

    pub fn resolved(&self, id: u32) -> Result<u32> {
        let mut id = id;
        for _ in 0..self.graph.nodes.len() {
            let n = self.graph.node(id).context("Workspace not found")?;
            let step = &self.steps[&id];
            ensure!(
                step.phase == Phase::Passed,
                "Workspace “{}” is unavailable",
                n.title
            );
            match n.kind {
                Kind::Checkpoint => id = n.source.context("Missing checkpoint source")?,
                Kind::Compare => id = step.current.winner.context("No winner selected")?,
                _ => return Ok(id),
            }
        }
        anyhow::bail!("Invalid workspace reference")
    }

    /// The controller checks the same reservations shown in the inspector.
    pub fn blocker(&self, n: &Node) -> Option<&Node> {
        let source = self.resolved(n.source?).ok()?;
        let second = n
            .options
            .other
            .filter(|_| n.kind == Kind::Compare)
            .and_then(|id| self.resolved(id).ok());
        self.graph.nodes.iter().find(|other| {
            if other.id == n.id
                || !matches!(
                    self.steps[&other.id].phase,
                    Phase::Starting | Phase::Running
                )
            {
                return false;
            }
            let same = |id: u32| {
                self.resolved(id)
                    .is_ok_and(|s| s == source || second == Some(s))
            };
            if !(other.source.is_some_and(same)
                || other.kind == Kind::Compare && other.options.other.is_some_and(same))
            {
                return false;
            }
            if n.kind == Kind::Compare && other.kind == Kind::Compare {
                return false;
            }
            if n.reads_tree() && other.reads_tree() {
                return n.overlaps(other);
            }
            true
        })
    }

    pub fn context(&self, n: &Node) -> Result<String> {
        if n.options.task_only {
            return Ok("[]".into());
        }
        let mut inputs = Vec::new();
        for id in self.graph.ancestors(n.id) {
            let s = &self.steps[&id];
            let selected = n.options.inputs.get(&id);
            if !n.options.inputs.is_empty() && selected.is_none() {
                continue;
            }
            if !matches!(s.phase, Phase::Passed | Phase::Failed) {
                ensure!(selected.is_none(), "Selected input {id} is unavailable");
                continue;
            }
            if !s.current.result.is_empty() {
                let value = if let Some(fields) = selected
                    && !fields.is_empty()
                {
                    let object: Value = serde_json::from_str(&s.current.result)?;
                    let mut map = serde_json::Map::new();
                    for key in fields {
                        map.insert(
                            key.clone(),
                            object
                                .get(key)
                                .context("Missing required input field")?
                                .clone(),
                        );
                    }
                    Value::Object(map)
                } else {
                    if self
                        .graph
                        .node(id)
                        .is_some_and(|s| s.one_shot() && !s.options.fields.trim().is_empty())
                        && s.phase == Phase::Passed
                    {
                        serde_json::from_str(&s.current.result)?
                    } else {
                        Value::String(s.current.result.clone())
                    }
                };
                inputs.push(json!({"id":id,"step":self.graph.node(id).unwrap().display_title(),"passed":s.phase==Phase::Passed,"output":value}));
            } else {
                ensure!(selected.is_none(), "Input {id} has no output");
            }
        }
        let text = serde_json::to_string(&inputs)?;
        ensure!(
            text.len() <= 128 * 1024,
            "Select fewer inputs for this step"
        );
        Ok(text)
    }
}
