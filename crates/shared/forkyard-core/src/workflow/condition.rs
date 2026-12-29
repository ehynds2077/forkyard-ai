//! A condition reads its one incoming edge. There is no separate source ID
//! to keep in sync when the editor reconnects, duplicates or deletes nodes.
use super::*;
use anyhow::{Context, bail};
use serde_json::Value;

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Trigger {
    #[default]
    ManualTask,
}
impl Trigger {
    pub fn label(self) -> &'static str {
        match self {
            Self::ManualTask => "Manual task",
        }
    }
}

#[derive(Clone, Default, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Subject {
    #[default]
    Outcome,
    Text,
    Field(String),
}
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Test {
    #[default]
    Succeeded,
    Failed,
    Contains,
    Equals,
    NotEquals,
    StartsWith,
    Empty,
    Greater,
    Less,
    True,
    False,
    Includes,
}
impl Test {
    pub fn label(self) -> &'static str {
        match self {
            Self::Succeeded => "Succeeded",
            Self::Failed => "Failed",
            Self::Contains => "Contains",
            Self::Equals => "Equals",
            Self::NotEquals => "Does not equal",
            Self::StartsWith => "Starts with",
            Self::Empty => "Is empty",
            Self::Greater => "Greater than",
            Self::Less => "Less than",
            Self::True => "Is true",
            Self::False => "Is false",
            Self::Includes => "Includes item",
        }
    }
    pub fn takes_value(self) -> bool {
        !matches!(
            self,
            Self::Succeeded | Self::Failed | Self::Empty | Self::True | Self::False
        )
    }
}
#[derive(Clone, Default, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Condition {
    pub subject: Subject,
    pub test: Test,
    pub value: String,
}
impl Condition {
    pub fn subjects(source: &Node) -> Vec<(Subject, String)> {
        match source.kind {
            Kind::Start => vec![(Subject::Text, "Task text".into())],
            Kind::Approval => vec![(Subject::Outcome, "Decision".into())],
            Kind::Command => vec![(Subject::Outcome, "Exit status".into())],
            Kind::Agent => {
                let mut v = vec![(Subject::Outcome, "Step outcome".into())];
                let fields = source.available_fields();
                if fields.is_empty() {
                    v.push((Subject::Text, "Handoff text".into()));
                } else {
                    v.extend(
                        fields
                            .into_iter()
                            .map(|key| (Subject::Field(key.clone()), format!("Field · {key}"))),
                    );
                }
                v
            }
            _ => vec![],
        }
    }
    pub fn tests(&self, source: &Node) -> &'static [Test] {
        use Test::*;
        let text = &[Contains, Equals, NotEquals, StartsWith, Empty];
        match &self.subject {
            Subject::Outcome => &[Succeeded, Failed],
            Subject::Text if source.kind == Kind::Start => {
                &[Contains, Equals, NotEquals, StartsWith]
            }
            Subject::Text => text,
            Subject::Field(key) => match source
                .options
                .schema()
                .unwrap_or_default()
                .get(key)
                .map(String::as_str)
            {
                Some("string") => text,
                Some("boolean") => &[True, False],
                Some("list") => &[Includes, Empty],
                Some("number") => &[Greater, Less, Equals, NotEquals],
                _ => &[],
            },
        }
    }
    pub fn label(&self, source: &Node) -> &'static str {
        match (source.kind, self.test) {
            (Kind::Approval, Test::Succeeded) => "Approved",
            (Kind::Approval, Test::Failed) => "Rejected",
            (Kind::Command, Test::Succeeded) => "Succeeded (exit 0)",
            (Kind::Command, Test::Failed) => "Failed (nonzero or error)",
            _ => self.test.label(),
        }
    }
    pub fn summary(&self, source: &Node) -> String {
        let subject = match &self.subject {
            Subject::Outcome => return self.label(source).into(),
            Subject::Text if source.kind == Kind::Start => "Task",
            Subject::Text => "Handoff",
            Subject::Field(key) => key,
        };
        let op = self.test.label().to_lowercase();
        if self.test.takes_value() {
            format!("{subject} {op} {}", self.value)
        } else {
            format!("{subject} {op}")
        }
    }
    pub fn validate(&self, source: &Node) -> Result<()> {
        ensure!(
            Self::subjects(source)
                .iter()
                .any(|(s, _)| s == &self.subject),
            "Choose an available input"
        );
        ensure!(
            self.tests(source).contains(&self.test),
            "Choose a compatible rule"
        );
        if self.test.takes_value() {
            ensure!(!self.value.trim().is_empty(), "Enter a comparison value");
            if self.tests(source).contains(&Test::Greater) {
                ensure!(
                    self.value.trim().parse::<f64>().is_ok_and(f64::is_finite),
                    "Enter a finite number"
                );
            }
        }
        Ok(())
    }

    /// Only a step outcome can handle an execution failure. A missing
    /// handoff cannot satisfy either side of a content comparison.
    pub fn outcome(&self) -> bool {
        self.subject == Subject::Outcome
    }
    pub fn evaluate(&self, passed: bool, text: &str) -> Result<bool> {
        use Test::*;
        let v = &self.value;
        let check_text = |s: &str| -> Result<bool> {
            Ok(match self.test {
                Contains => s.contains(v),
                StartsWith => s.starts_with(v),
                Equals => s == v,
                NotEquals => s != v,
                Empty => s.trim().is_empty(),
                _ => bail!("Choose a text comparison"),
            })
        };
        match &self.subject {
            Subject::Outcome => Ok(if self.test == Succeeded {
                passed
            } else {
                !passed
            }),
            Subject::Text => check_text(text),
            Subject::Field(name) => {
                let data: Value = serde_json::from_str(text)?;
                let field = data.get(name).context("Missing comparison field")?;
                Ok(match field {
                    Value::String(s) => check_text(s)?,
                    Value::Number(x) => {
                        let number = x.as_f64().context("Invalid number")?;
                        let other = v.trim().parse::<f64>()?;
                        match self.test {
                            Greater => number > other,
                            Less => number < other,
                            Equals => number == other,
                            NotEquals => number != other,
                            _ => bail!("Choose a number comparison"),
                        }
                    }
                    Value::Bool(b) => {
                        if self.test == True {
                            *b
                        } else {
                            !*b
                        }
                    }
                    Value::Array(items) => {
                        if self.test == Empty {
                            items.is_empty()
                        } else {
                            items.iter().any(|item| item.as_str() == Some(v))
                        }
                    }
                    _ => bail!("Unsupported field value"),
                })
            }
        }
    }
}
impl Graph {
    pub fn condition_source(&self, id: u32) -> Option<&Node> {
        self.parents(id).next().and_then(|e| self.node(e.from))
    }
    /// Replace the input only if the new connection succeeds.
    pub fn set_condition_source(&mut self, id: u32, source: Option<u32>) -> Result<()> {
        ensure!(
            self.node(id).is_some_and(|n| n.kind == Kind::Branch),
            "Select a condition"
        );
        if self.condition_source(id).map(|n| n.id) == source {
            return Ok(());
        }
        let mut draft = self.clone();
        draft.edges.retain(|e| e.to != id);
        draft
            .nodes
            .iter_mut()
            .find(|n| n.id == id)
            .unwrap()
            .options
            .condition = Condition::default();
        if let Some(from) = source {
            draft.connect(Edge {
                from,
                to: id,
                no: false,
            })?;
        }
        *self = draft;
        Ok(())
    }
}
