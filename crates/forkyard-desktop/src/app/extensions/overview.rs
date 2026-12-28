//! The first built-in extension. Its only inputs are project summaries and
//! typed events. It has no access to egui, the controller, or the filesystem.
use super::ui::{Link, Metric, Row, Tone, View};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use uuid::Uuid;

#[derive(Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub projects: Vec<(Uuid, String)>,
    pub selected: Option<Uuid>,
    pub sessions: Vec<Agent>,
    pub open_todos: usize,
    pub completed: usize,
    pub pending_merges: usize,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Agent {
    pub id: Uuid,
    pub parent: Option<Uuid>,
    pub activity: Vec<Option<Group>>,
    pub title: String,
    pub provider: String,
    pub status: String,
    pub group: Group,
}

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub enum Group {
    #[default]
    All,
    Waiting,
    Working,
    Other,
}

impl Group {
    fn label(self) -> &'static str {
        match self {
            Self::All => "All sessions",
            Self::Waiting => "Waiting",
            Self::Working => "Working",
            Self::Other => "Other",
        }
    }

    fn tone(self) -> Tone {
        match self {
            Self::All => Tone::Normal,
            Self::Waiting => Tone::Waiting,
            Self::Working => Tone::Live,
            Self::Other => Tone::Muted,
        }
    }

    fn includes(self, agent: &Agent) -> bool {
        self == Self::All || self == agent.group
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Message {
    SelectProject(Uuid),
    Filter(Group),
    Tree(bool),
    OpenSession(Uuid),
    OpenProject(Uuid),
    MergeQueue(Uuid),
    AddProject,
}

/// Preserve real parent links. Detached and filtered children are roots.
/// Iterative traversal also bounds the work for a damaged parent chain.
fn arrange<'a>(sessions: &[&'a Agent], tree: bool) -> Vec<(&'a Agent, usize)> {
    if !tree {
        return sessions.iter().map(|&s| (s, 0)).collect();
    }
    let ids: std::collections::HashSet<_> = sessions.iter().map(|s| s.id).collect();
    let mut children = BTreeMap::new();
    let mut stack = Vec::new();
    for &s in sessions.iter().rev() {
        if let Some(parent) = s.parent.filter(|id| ids.contains(id)) {
            children.entry(parent).or_insert_with(Vec::new).push(s);
        } else {
            stack.push((s, 0));
        }
    }
    let mut seen = std::collections::HashSet::new();
    let mut result = vec![];
    while let Some((s, depth)) = stack.pop() {
        if seen.insert(s.id) {
            result.push((s, depth));
            if let Some(group) = children.get(&s.id) {
                stack.extend(group.iter().map(|&child| (child, depth + 1)));
            }
        }
    }
    result.extend(
        sessions
            .iter()
            .filter(|s| !seen.contains(&s.id))
            .map(|&s| (s, 0)),
    );
    result
}

pub fn view(data: &Snapshot, filter: Group, tree: bool) -> View<Message> {
    use View::*;
    let Some((id, _)) = data
        .projects
        .iter()
        .find(|(id, _)| Some(*id) == data.selected)
    else {
        return Column(vec![
            Header {
                title: "Project overview".into(),
                caption: String::new(),
                controls: vec![],
            },
            Empty {
                title: "Bring your project into view".into(),
                detail: "Add a folder to track sessions, todos and merges.".into(),
            },
            Button {
                label: "Add project…".into(),
                action: Message::AddProject,
            },
        ]);
    };
    let waiting = data
        .sessions
        .iter()
        .filter(|s| s.group == Group::Waiting)
        .count();
    let mut content = vec![Header {
        title: "Project overview".into(),
        caption: match waiting {
            0 => "No sessions waiting for you".into(),
            1 => "1 session needs your attention".into(),
            n => format!("{n} sessions need your attention"),
        },
        controls: vec![Select {
            key: "project".into(),
            selected: Message::SelectProject(*id),
            options: data
                .projects
                .iter()
                .map(|(id, name)| (name.clone(), Message::SelectProject(*id)))
                .collect(),
        }],
    }];
    let total = data.completed + data.open_todos;
    let links = Links(vec![
        Link {
            label: "Project todos".into(),
            value: format!("{} open", data.open_todos),
            note: if total == 0 {
                "Open project".into()
            } else {
                format!("{} of {total} complete", data.completed)
            },
            percent: (total > 0).then(|| (data.completed * 100 / total) as u8),
            tone: Tone::Blue,
            action: Message::OpenProject(*id),
        },
        Link {
            label: "Merge queue".into(),
            value: format!("{} pending", data.pending_merges),
            note: if data.pending_merges == 0 {
                "Queue clear".into()
            } else {
                "Review pending work".into()
            },
            percent: None,
            tone: Tone::Violet,
            action: Message::MergeQueue(*id),
        },
    ]);
    if data.sessions.is_empty() {
        content.push(links);
        content.push(Empty {
            title: "No agent sessions yet".into(),
            detail: "Start a session in this project to see it here.".into(),
        });
        return Column(content);
    }
    let metrics = [Group::All, Group::Waiting, Group::Working, Group::Other]
        .into_iter()
        .map(|group| Metric {
            title: group.label().into(),
            value: data.sessions.iter().filter(|s| group.includes(s)).count(),
            tone: group.tone(),
            selected: filter == group,
            action: Message::Filter(group),
        })
        .collect();
    content.push(Pair(Box::new(Metrics(metrics)), Box::new(links)));
    let mut providers = BTreeMap::new();
    let mut sessions = vec![];
    for agent in data.sessions.iter().filter(|s| filter.includes(s)) {
        *providers.entry(agent.provider.clone()).or_default() += 1;
        sessions.push(agent);
    }
    if sessions.is_empty() {
        content.push(Label(
            "No sessions in this group. Choose All sessions to see the project.".into(),
        ));
    } else {
        content.push(Distribution {
            label: "Agent mix".into(),
            values: providers.into_iter().collect(),
        });
        sessions.sort_by_cached_key(|s| (s.group, s.title.to_lowercase(), s.id));
        let mut toolbar = vec![Section("Sessions".into())];
        if sessions.iter().any(|s| s.parent.is_some()) {
            toolbar.push(Choice {
                selected: Message::Tree(tree),
                options: vec![
                    ("By status".into(), Message::Tree(false)),
                    ("Session tree".into(), Message::Tree(true)),
                ],
            });
        }
        content.push(Toolbar(toolbar));
        content.push(List(
            arrange(&sessions, tree)
                .into_iter()
                .map(|(s, depth)| Row {
                    id: s.id,
                    depth,
                    activity: s.activity.iter().map(|g| g.map(Group::tone)).collect(),
                    title: s.title.clone(),
                    detail: s.provider.clone(),
                    status: s.status.clone(),
                    tone: s.group.tone(),
                    action: Message::OpenSession(s.id),
                })
                .collect(),
        ));
    }
    Column(content)
}
