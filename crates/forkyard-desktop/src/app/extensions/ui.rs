//! Data-only native view descriptions. Actions are values, never callbacks or
//! handles to desktop state. A host can retain a tree between input changes.
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Tone {
    Normal,
    Live,
    Waiting,
    Muted,
    Violet,
    Orange,
    Danger,
    Blue,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Metric<M> {
    pub title: String,
    pub value: usize,
    pub tone: Tone,
    pub selected: bool,
    pub action: M,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Row<M> {
    pub id: uuid::Uuid,
    pub depth: usize,
    pub activity: Vec<Option<Tone>>,
    pub title: String,
    pub detail: String,
    pub status: String,
    pub tone: Tone,
    pub action: M,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum View<M> {
    Column(Vec<Self>),
    /// Reflow equal columns and wrap to a new row at the requested minimum.
    Grid {
        columns: u8,
        min_width: u16,
        gap: u8,
        items: Vec<Self>,
    },
    /// Keep a fixed-width leading pane until the two panes need to stack.
    Split {
        width: u16,
        breakpoint: u16,
        gap: u8,
        first: Box<Self>,
        rest: Box<Self>,
    },
    Surface {
        inset: u8,
        gap: u8,
        children: Vec<Self>,
    },
    Canvas(Scene<M>),
    Toolbar(Vec<Self>),
    Header {
        title: String,
        caption: String,
        controls: Vec<Self>,
    },
    Section(String),
    Charts(Vec<Chart>),
    Gauges(Vec<Gauge>),
    Breakdown {
        title: String,
        total: String,
        parts: Vec<Part>,
    },
    Empty {
        title: String,
        detail: String,
    },
    Choice {
        selected: M,
        options: Vec<(String, M)>,
    },
    Label(String),
    Button {
        label: String,
        action: M,
    },
    Tabs {
        aside: Option<Box<Self>>,
        selected: M,
        options: Vec<(String, M)>,
    },
    Select {
        key: String,
        selected: M,
        options: Vec<(String, M)>,
    },
    Pair(Box<Self>, Box<Self>),
    Links(Vec<Link<M>>),
    Metrics(Vec<Metric<M>>),
    Distribution {
        label: String,
        values: Vec<(String, usize)>,
    },
    Table {
        headers: Vec<(String, u16)>,
        rows: Vec<Record<M>>,
    },
    List(Vec<Row<M>>),
}

/// A count, or a bounded reading such as remaining account allowance.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reading {
    pub label: String,
    pub value: String,
    pub detail: String,
    pub percent: Option<u8>,
    pub tone: Tone,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record<M> {
    pub cells: Vec<String>,
    /// Distinguishes rows that dispatch the same action after reordering.
    #[serde(default)]
    pub key: Option<String>,
    #[serde(default)]
    pub marks: Vec<(usize, Mark)>,
    #[serde(default = "Vec::new")]
    pub cell_actions: Vec<(usize, String, M)>,
    pub action: Option<M>,
}

impl<M> Record<M> {
    pub fn new(cells: Vec<String>, action: Option<M>) -> Self {
        Self {
            cells,
            key: None,
            action,
            marks: vec![],
            cell_actions: vec![],
        }
    }
    pub fn keyed(mut self, key: String) -> Self {
        self.key = Some(key);
        self
    }
    pub fn mark(mut self, column: usize, mark: Mark) -> Self {
        self.marks.push((column, mark));
        self
    }
}

/// Decorative marks always accompany the cell text for keyboard and screen reader users.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mark {
    Avatar {
        id: uuid::Uuid,
        subtitle: String,
    },
    Badge(Tone),
    Meter {
        percent: u8,
        tone: Tone,
    },
    Spark(Plot),
    History {
        samples: Vec<u64>,
        unit: String,
        tone: Tone,
    },
    Branch {
        depth: usize,
        expanded: Option<bool>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Part {
    pub name: String,
    pub amount: u64,
    pub label: String,
    pub tone: Tone,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Gauge {
    pub title: String,
    pub note: String,
    pub windows: Vec<Reading>,
    pub tone: Tone,
    pub hint: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Chart {
    pub label: String,
    pub value: String,
    pub detail: String,
    pub plot: Plot,
    pub peak: String,
}

/// Samples are oldest first. Fixed point values keep the wire format portable.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plot {
    pub span_secs: u32,
    pub maximum: u64,
    pub tone: Tone,
    pub points: Vec<Point>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Point {
    pub age_secs: u32,
    pub value: u64,
    pub label: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Link<M> {
    pub label: String,
    pub value: String,
    pub note: String,
    pub percent: Option<u8>,
    pub tone: Tone,
    pub action: M,
}

/// Coordinates are horizontal anchors in thousandths of the available
/// width, plus point offsets. The vertical dimension is in logical points.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pos(pub i16, pub i16, pub i16);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Scene<M> {
    pub key: String,
    pub height: u16,
    pub navigable: bool,
    pub layers: Vec<Layer<M>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Face {
    Body,
    Strong,
    Number,
    Mono,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Layer<M> {
    Rect {
        from: Pos,
        to: Pos,
        radius: u8,
        tone: Tone,
        opacity: u8,
    },
    Circle {
        center: Pos,
        radius: u16,
        tone: Tone,
        opacity: u8,
    },
    Path {
        points: Vec<Pos>,
        width: u8,
        tone: Tone,
        closed: bool,
    },
    Text {
        from: Pos,
        to: Pos,
        value: String,
        #[serde(default)]
        suffix: Option<String>,
        face: Face,
        size: u8,
        tone: Tone,
        right: bool,
    },
    /// Progress in basis points, optionally divided into ticks.
    Meter {
        from: Pos,
        to: Pos,
        value: u16,
        tone: Tone,
        spacing: u8,
    },
    /// Accessible, keyboard-focusable hit target, independent of the artwork.
    Region {
        from: Pos,
        to: Pos,
        label: String,
        action: Option<M>,
    },
}
