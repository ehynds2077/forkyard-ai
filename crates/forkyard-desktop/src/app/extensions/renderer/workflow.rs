//! Native controls surrounding the graph. The renderer can only emit typed
//! navigation requests and version-checked workflow edits to the host.
mod inspector;
mod overview;
mod run;

use super::super::{
    Action,
    workflow::{self, Document, TEMPLATES},
};
use super::{
    Weight,
    graph::{Canvas, color, glyph, run_status},
    theme,
};
use eframe::egui::{
    self, Align, Align2, Layout, Rect, RichText, Sense, Stroke, Ui, UiBuilder, Vec2, pos2, vec2,
};
use forkyard_core::{
    AgentPreset, Project, Provider, Session, Todo, TodoKind, TodoOwner, Workspace, workflow::*,
};
use uuid::Uuid;

pub(in crate::app::extensions) struct Input<'a> {
    projects: Vec<&'a Project>,
    workflows: &'a [Workflow],
    presets: &'a [AgentPreset],
    sessions: &'a [Session],
    todos: &'a [Todo],
    sample: bool,
}

impl<'a> Input<'a> {
    pub fn templates_only(mut self) -> Self {
        self.workflows = &[];
        self
    }
    pub fn new(w: &'a Workspace, presets: &'a [AgentPreset], sample: bool) -> Self {
        Self {
            projects: w
                .projects
                .iter()
                .filter(|p| p.is_user_project() && !p.inactive)
                .collect(),
            workflows: &w.workflows,
            presets,
            sessions: &w.sessions,
            todos: &w.todos,
            sample,
        }
    }
}
pub(in crate::app::extensions) enum Event {
    Update(Change),
    Navigate(Action),
}

enum Switch {
    Template(usize),
    Saved(Uuid),
    Project(Uuid),
    Import(Graph),
}
#[derive(Default)]
pub(in crate::app::extensions) struct Editor {
    doc: Document,
    canvas: Canvas,
    project: Option<Uuid>,
    initialized: bool,
    dry: Option<Run>,
    next_tick: f64,
    paused: bool,
    history: Option<Uuid>,
    detail_canvas: bool,
    detail_page: bool,
    show_latest: bool,
    setup: bool,
    settings: bool,
    delete: bool,
    stop: bool,
    task: String,
    notes: String,
    error: Option<String>,
    import: String,
    pending: Option<Switch>,
    event: Option<Event>,
    simulation: Option<Op>,
    dragging_with_panel: bool,
}
fn label(ui: &mut Ui, name: &str) {
    ui.add_space(6.);
    ui.label(
        RichText::new(name.to_uppercase())
            .font(theme::mono_medium(11.))
            .color(theme::subtle()),
    );
}
fn note(ui: &mut Ui, text: impl Into<String>) {
    ui.label(
        RichText::new(text.into())
            .color(theme::subtle())
            .font(theme::font(12.5, Weight::Regular)),
    );
}
fn child(ui: &mut Ui, r: Rect, id: &str, layout: Layout) -> Ui {
    let mut sub = ui.new_child(UiBuilder::new().id_salt(id).max_rect(r).layout(layout));
    sub.set_clip_rect(ui.clip_rect().intersect(r));
    sub
}
fn short(name: &str, limit: usize) -> String {
    let mut value: String = name.chars().take(limit).collect();
    if value.len() != name.len() {
        value.push('…');
    }
    value
}

impl Editor {
    fn update(&mut self, op: Op) {
        if let Some(project) = self.project {
            self.event = Some(Event::Update(Change {
                id: self.doc.id,
                project,
                expected: self.doc.revision,
                op,
            }));
        }
    }
    pub fn acknowledge(&mut self, change: &Change, result: Result<(), String>) {
        if let Err(e) = result {
            self.error = Some(e);
            return;
        }
        self.error = None;
        self.doc.id = change.id;
        self.doc.revision = change.expected + 1;
        match change.op {
            Op::Delete => *self = Self::default(),
            Op::Start(_) => {
                self.show_latest = true;
                self.setup = false;
                self.doc.selected.clear();
                self.notes.clear();
                self.canvas = Canvas::default();
            }
            Op::Cancel => {
                self.stop = false;
                self.doc.selected.clear();
            }
            Op::Decide { .. } => {
                self.notes.clear();
                self.doc.selected.clear();
            }
            _ => {}
        }
    }

    fn switch(&mut self, input: &Input<'_>, target: Switch) {
        let mut project = self.project;
        let doc = match target {
            Switch::Saved(id) => input
                .workflows
                .iter()
                .find(|w| w.id == id)
                .map(Document::open)
                .unwrap_or_default(),
            Switch::Project(id) => {
                project = Some(id);
                input
                    .workflows
                    .iter()
                    .rev()
                    .find(|w| w.project == id)
                    .map(Document::open)
                    .unwrap_or_default()
            }
            Switch::Template(index) => Document::new(workflow::template(index)),
            Switch::Import(g) => Document::new(g),
        };
        *self = Self {
            project,
            doc,
            initialized: true,
            ..Default::default()
        };
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        input: Input<'_>,
        selected: &mut Option<Uuid>,
        navigation: &mut super::super::Controls,
    ) -> Option<Event> {
        if !self.initialized
            || (self.project.is_none()
                && !input.projects.is_empty()
                && !self.doc.can_undo()
                && self.dry.is_none())
        {
            if let Some(p) = input
                .projects
                .iter()
                .find(|p| Some(p.id) == *selected)
                .or(input.projects.first())
            {
                self.switch(&input, Switch::Project(p.id));
            }
            self.initialized = true;
        }
        let p = input
            .projects
            .iter()
            .copied()
            .find(|p| Some(p.id) == self.project);
        let saved = input.workflows.iter().find(|w| w.id == self.doc.id);
        let dirty = saved.is_none_or(|w| w.graph != self.doc.graph);
        let changed = if saved.is_none() {
            self.doc.can_undo() || self.doc.revision > 0
        } else {
            dirty
        };
        let now = ui.input(|i| i.time);
        if let Some(r) = &mut self.dry
            && !self.paused
            && r.active()
        {
            if now >= self.next_tick && r.steps.values().any(|s| s.phase == Phase::Running) {
                workflow::tick(r);
                self.next_tick = now + 2.3;
                self.doc.selected.clear();
            }
            if r.steps.values().any(|s| s.phase == Phase::Running) {
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(40));
            }
        }
        let last = saved.and_then(|w| w.runs.last());
        if let Some(w) = saved
            && (!dirty || w.runs.last().is_some_and(Run::active))
        {
            self.doc.revision = w.revision;
        }
        if self.show_latest
            && let Some(r) = last
        {
            self.history = Some(r.id);
            self.show_latest = false;
        }
        let live = last.filter(|r| r.active());
        if let Some(r) = live {
            if self.history != Some(r.id) {
                self.doc.selected.clear();
                self.canvas = Canvas::default();
            }
            self.history = Some(r.id);
            self.dry = None;
            self.setup = false;
        }
        let past = saved.and_then(|w| w.runs.iter().find(|r| Some(r.id) == self.history));
        let rehearsal = self.dry.is_some();
        let run = self.dry.take();
        let current = run.as_ref().or(past);
        let play = current.is_some();
        let area = ui.available_rect_before_wrap();
        let width = area.width();
        let compact = width < 770.;
        let height = if compact { 110. } else { 64. };
        let head = Rect::from_min_size(area.min, vec2(width, height));
        ui.painter().rect_filled(head, 0, theme::surface());
        ui.painter().hline(
            head.x_range(),
            head.bottom(),
            Stroke::new(1., theme::edge()),
        );
        let mut row = navigation.header(ui, 14., |ui| ui.max_rect().shrink2(vec2(0., 8.)));
        let mut target = None;
        {
            let mut bar = child(
                ui,
                row,
                "workflow-picker",
                Layout::left_to_right(Align::Center),
            );
            let ui = &mut bar;
            if width > 530. {
                let (r, _) = ui.allocate_exact_size(vec2(32., 32.), Sense::hover());
                ui.painter()
                    .rect_filled(r, 9, theme::accent().gamma_multiply(0.12));
                glyph(
                    ui.painter(),
                    r.center(),
                    1.12,
                    Kind::Branch,
                    theme::accent(),
                );
            }
            let name = current.map_or(&self.doc.graph.name, |r| &r.graph.name);
            ui.menu_button(
                RichText::new(format!(
                    "{}  ▾",
                    short(
                        name,
                        if width >= 975. {
                            22
                        } else if width < 390. {
                            13
                        } else {
                            16
                        }
                    )
                ))
                .font(theme::font(17., Weight::Semibold))
                .color(theme::title()),
                |ui| {
                    if width <= 880. {
                        label(ui, "Project");
                        for project in &input.projects {
                            if ui
                                .selectable_label(self.project == Some(project.id), &project.name)
                                .clicked()
                            {
                                target = Some(Switch::Project(project.id));
                                ui.close();
                            }
                        }
                    }
                    label(ui, "Project workflows");
                    for w in input
                        .workflows
                        .iter()
                        .filter(|w| Some(w.project) == self.project)
                    {
                        let mark = if w.runs.last().is_some_and(Run::active) {
                            "  ·  Live"
                        } else {
                            ""
                        };
                        if ui
                            .selectable_label(
                                w.id == self.doc.id,
                                format!("{}{mark}", short(&w.graph.name, 32)),
                            )
                            .clicked()
                        {
                            target = Some(Switch::Saved(w.id));
                            ui.close();
                        }
                    }
                    if !play && ui.button("Workflow settings…").clicked() {
                        self.settings = true;
                        self.setup = false;
                        self.doc.selected.clear();
                        ui.close();
                    }
                    ui.separator();
                    if !play
                        && width < 565.
                        && let Some(w) = saved
                        && !w.runs.is_empty()
                    {
                        label(ui, "Recent runs");
                        for r in w.runs.iter().rev() {
                            if ui.button(short(&r.task, 28)).clicked() {
                                self.history = Some(r.id);
                                self.canvas = Canvas::default();
                                self.doc.selected.clear();
                                ui.close();
                            }
                        }
                        ui.separator();
                    }
                    label(ui, "New from template");
                    for (i, name) in TEMPLATES.iter().enumerate() {
                        if ui.button(*name).clicked() {
                            target = Some(Switch::Template(i));
                            ui.close();
                        }
                    }
                },
            )
            .response
            .on_hover_text("Saved workflows, templates and settings");
            if width > 880. || (compact && width > 565.) {
                ui.separator();
                theme::combo_box("workflow-project")
                    .width(112.)
                    .selected_text(p.map_or_else(|| "Project".to_owned(), |p| short(&p.name, 14)))
                    .show_ui(ui, |ui| {
                        for project in &input.projects {
                            if ui
                                .selectable_label(self.project == Some(project.id), &project.name)
                                .clicked()
                            {
                                target = Some(Switch::Project(project.id));
                            }
                        }
                    });
            }
        }
        if compact {
            row = Rect::from_min_max(
                pos2(head.left() + 14., head.top() + 61.),
                head.max - vec2(12., 7.),
            );
        }
        let mut rehearse = false;
        {
            let mut bar = child(
                ui,
                row,
                "workflow-actions",
                Layout::right_to_left(Align::Center),
            );
            let ui = &mut bar;
            let can_save = !input.sample && p.is_some();
            if let Some(r) = current {
                if rehearsal || !r.active() {
                    if ui.button("Back to editor").clicked() {
                        self.history = None;
                        self.doc.selected.clear();
                        self.canvas = Canvas::default();
                        self.stop = false;
                        return None;
                    }
                } else if ui.button("Cancel run…").clicked() {
                    self.stop = true;
                }
                if rehearsal
                    && r.active()
                    && ui
                        .button(if self.paused { "Resume" } else { "Pause" })
                        .clicked()
                {
                    self.paused = !self.paused;
                }
                if width > 400. {
                    theme::badge(
                        ui,
                        if rehearsal {
                            "Rehearsal"
                        } else if r.active() {
                            "Live run"
                        } else {
                            "History"
                        },
                        theme::live(),
                    );
                }
            } else {
                if ui
                    .add_enabled(can_save, theme::primary(" Run live… "))
                    .on_hover_text("Review the task and steps before starting")
                    .clicked()
                {
                    self.setup = true;
                    self.settings = false;
                    self.doc.selected.clear();
                    self.error = None;
                }
                if ui
                    .add(
                        egui::Button::new(RichText::new("Rehearse").color(theme::live()).strong())
                            .min_size(vec2(0., 34.)),
                    )
                    .on_hover_text("Simulate the flow without launching anything")
                    .clicked()
                {
                    rehearse = true;
                }
                if ui
                    .add_enabled(
                        can_save && dirty,
                        egui::Button::new(if dirty { "Save" } else { "Saved" }),
                    )
                    .clicked()
                {
                    self.update(Op::Save(self.doc.graph.clone()));
                }
            }
        }

        let mut body = Rect::from_min_max(head.left_bottom() + vec2(0., 1.), area.max);
        if changed && target.is_some() {
            self.pending = target.take();
        }
        if self.pending.is_some() || self.stop || self.error.is_some() {
            let mut r = body;
            r.set_height(45.);
            body.min.y += 45.;
            let mut bar = child(
                ui,
                r.shrink2(vec2(12., 2.)),
                "workflow-confirm",
                Layout::right_to_left(Align::Center),
            );
            let ui = &mut bar;
            if self.pending.is_some() {
                if ui.button("Discard edits").clicked() {
                    target = self.pending.take();
                }
                if ui.button("Keep editing").clicked() {
                    self.pending = None;
                }
                ui.label("Unsaved changes");
            } else if self.stop {
                if ui.button("Cancel run").clicked() {
                    self.update(Op::Cancel);
                }
                if ui.button("Keep running").clicked() {
                    self.stop = false;
                }
                note(
                    ui,
                    "One-shot results are discarded. Sessions, checks and queue jobs continue.",
                );
            } else if let Some(error) = self.error.clone() {
                if ui.button("Dismiss").clicked() {
                    self.error = None;
                }
                ui.add(egui::Label::new(RichText::new(&error).color(theme::red())).truncate())
                    .on_hover_text(error);
            }
        }
        if let Some(t) = target {
            self.switch(&input, t);
            *selected = self.project;
            ui.ctx().request_repaint();
            return None;
        }
        if rehearse {
            match self.doc.graph.validate(None) {
                Err(e) => self.error = Some(e.to_string()),
                Ok(()) => {
                    let mut r = Run::new(self.doc.graph.clone(), self.task.clone(), 0);
                    workflow::tick(&mut r);
                    self.dry = Some(r);
                    self.next_tick = now + 2.3;
                    self.paused = false;
                    self.canvas = Canvas::default();
                    self.doc.selected.clear();
                    self.setup = false;
                    self.settings = false;
                    self.error = None;
                }
            }
            ui.ctx().request_repaint();
            return None;
        }
        if !play && !ui.ctx().egui_wants_keyboard_input() {
            let (undo, redo, duplicate, delete, escape) = ui.input(|i| {
                (
                    i.modifiers.command && i.key_pressed(egui::Key::Z) && !i.modifiers.shift,
                    i.modifiers.command && i.key_pressed(egui::Key::Z) && i.modifiers.shift,
                    i.modifiers.command && i.key_pressed(egui::Key::D),
                    i.key_pressed(egui::Key::Delete) || i.key_pressed(egui::Key::Backspace),
                    i.key_pressed(egui::Key::Escape),
                )
            });
            if undo || redo {
                self.doc.history(redo);
                self.canvas.wire = None;
            }
            if duplicate {
                self.doc.duplicate();
            }
            if delete {
                self.doc.remove();
                self.canvas.wire = None;
            }
            if escape {
                self.doc.selected.clear();
                self.canvas.wire = None;
                self.setup = false;
                self.settings = false;
            }
        }
        if !self.canvas.dragging() {
            self.dragging_with_panel = !self.doc.selected.is_empty();
        }
        let panel = play || self.settings || self.setup || self.dragging_with_panel;
        let mut side = body;
        if panel {
            side.min.x = side.max.x
                - if width < 510. {
                    width
                } else {
                    (width * 0.3).clamp(258., 328.)
                };
            body.max.x = side.min.x;
        }
        if body.width() > 90. {
            let mut tools = body.shrink2(vec2(10., 4.));
            tools.set_height(36.);
            let mut top = child(
                ui,
                tools,
                "workflow-tools",
                Layout::left_to_right(Align::Center),
            );
            if !play {
                if top
                    .button("Edit")
                    .on_hover_text("Rename, share or remove workflow")
                    .clicked()
                {
                    self.settings = !self.settings;
                    self.setup = false;
                    self.doc.selected.clear();
                }
                if tools.width() > 418. {
                    if top
                        .add_enabled(self.doc.can_undo(), egui::Button::new("Undo"))
                        .clicked()
                    {
                        self.doc.history(false);
                        self.canvas.wire = None;
                    }
                    if top
                        .add_enabled(self.doc.can_redo(), egui::Button::new("Redo"))
                        .clicked()
                    {
                        self.doc.history(true);
                        self.canvas.wire = None;
                    }
                    if top.button("Arrange").clicked() {
                        self.doc.arrange();
                        self.canvas.fit();
                    }
                }
                if tools.width() > 510.
                    && let Some(w) = saved
                    && !w.runs.is_empty()
                {
                    top.menu_button(format!("Runs ({})", w.runs.len()), |ui| {
                        for (i, r) in w.runs.iter().enumerate().rev() {
                            if ui
                                .button(format!("{}   {}", i + 1, short(&r.task, 28)))
                                .clicked()
                            {
                                self.history = Some(r.id);
                                self.canvas = Canvas::default();
                                self.doc.selected.clear();
                                ui.close();
                            }
                        }
                    });
                }
            } else if let Some(r) = current {
                let (done, total) = r.progress();
                theme::dot(
                    &mut top,
                    if r.cancelled {
                        theme::dim()
                    } else {
                        theme::live()
                    },
                );
                top.label(format!("{done} / {total} steps"));
            }
            if tools.width() > 260. {
                let mut right = child(
                    ui,
                    tools,
                    "workflow-zoom",
                    Layout::right_to_left(Align::Center),
                );
                if right.button("Fit").clicked() {
                    self.canvas.fit();
                }
                if right.button("+").clicked() {
                    self.canvas.scale(Vec2::ZERO, 1.2);
                }
                right.label(
                    RichText::new(format!("{:.0}%", self.canvas.ratio() * 100.))
                        .font(theme::mono(12.)),
                );
                if right.button("−").clicked() {
                    self.canvas.scale(Vec2::ZERO, 1. / 1.2);
                }
            }
            let mut graph = body;
            graph.min.y += 44.;
            graph.max.y -= if play { 8. } else { 100. };
            if graph.is_positive() {
                let mut graph_ui =
                    child(ui, graph, "workflow-canvas", Layout::top_down(Align::Min));
                let before = self.doc.selected.clone();
                if let Err(e) = self.canvas.show(
                    &mut graph_ui,
                    graph,
                    &mut self.doc,
                    current,
                    p,
                    input.sessions,
                ) {
                    self.error = Some(e);
                }
                if self.doc.selected != before {
                    self.settings = false;
                    self.setup = false;
                    self.notes.clear();
                    ui.ctx().request_repaint();
                }
                if !play {
                    self.palette(ui, Rect::from_min_max(graph.left_bottom(), body.max));
                }
            }
        }
        self.dry = run;
        if panel {
            ui.painter().rect_filled(side, 0, theme::surface());
            ui.painter()
                .vline(side.left(), side.y_range(), Stroke::new(1., theme::edge()));
            let mut sub = child(
                ui,
                side.shrink(15.),
                "workflow-inspector",
                Layout::top_down(Align::Min),
            );
            sub.spacing_mut().item_spacing.y = 7.;
            sub.spacing_mut().text_edit_width = sub.available_width();
            let mut dry = self.dry.take();
            egui::ScrollArea::vertical()
                .id_salt(("fields", self.doc.single(), self.setup, self.settings))
                .auto_shrink([false, false])
                .show(&mut sub, |ui| {
                    if let Some(r) = dry.as_ref().or(past) {
                        self.run_panel(ui, r, &input, rehearsal);
                    } else {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(if self.setup {
                                    "Start a live run"
                                } else if self.settings {
                                    "Workflow settings"
                                } else {
                                    "Inspector"
                                })
                                .font(theme::font(17., Weight::Semibold)),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui.button("Close").clicked() {
                                    self.setup = false;
                                    self.settings = false;
                                    self.doc.selected.clear();
                                }
                            });
                        });
                        ui.separator();
                        let before = self.doc.graph.clone();
                        let field = self.doc.single().or(Some(0));
                        if self.setup {
                            if let Some(project) = p {
                                self.setup_panel(ui, project, &input, dirty);
                            }
                        } else if self.settings {
                            self.settings_panel(ui, saved, &input);
                        } else {
                            self.inspect(ui, p, input.presets);
                        }
                        if self.doc.graph != before
                            && self.doc.graph.nodes.len() == before.nodes.len()
                            && self.doc.single().or(Some(0)) == field
                        {
                            self.doc.checkpoint(before, field);
                        }
                        if !ui.ctx().egui_wants_keyboard_input() {
                            self.doc.end_edit();
                        }
                    }
                });
            if let Some(r) = &mut dry
                && let Some(op) = self.simulation.take()
            {
                match op {
                    Op::Decide { node, pass, result } => {
                        r.finish(node, pass, result);
                        self.doc.selected.clear();
                        self.notes.clear();
                    }
                    Op::Choose { node, winner } => {
                        r.steps.get_mut(&node).unwrap().current.winner = Some(winner);
                        r.finish(
                            node,
                            true,
                            format!("Selected {}", r.graph.node(winner).unwrap().title),
                        );
                        self.doc.selected.clear();
                    }
                    Op::Retry(id) => {
                        let _ = r.retry(id);
                    }
                    _ => {}
                }
                // Start only newly released steps. Other in-flight steps
                // retain their own chance to be failed or paused.
                for (id, step) in &mut r.steps {
                    if step.phase == Phase::Ready && r.graph.node(*id).is_some_and(|n| !n.human()) {
                        step.phase = Phase::Running;
                    }
                }
                self.next_tick = now + 2.3;
            }
            self.dry = dry;
        }
        self.event.take()
    }
    fn palette(&mut self, ui: &mut Ui, area: Rect) {
        use Kind::*;
        let kinds = [
            Start, Agent, Worktree, Command, Branch, Join, Approval, Checkpoint, Compare, Merge,
            Notify,
        ];
        let slot = ((area.width() - 28.) / kinds.len() as f32).min(86.);
        let bar = Rect::from_center_size(
            area.center() + vec2(0., 9.),
            vec2(slot * kinds.len() as f32 + 12., 62.),
        );
        let p = ui.painter_at(area);
        let hint = if self.canvas.wire.is_some() {
            "Choose a destination step  ·  Esc to cancel"
        } else if slot < 50. {
            "Drag a step to add"
        } else if slot < 75. {
            "Drag steps to add  ·  Drag ports to connect"
        } else {
            "Drag a step onto the canvas   ·   Connect from a right port   ·   Shift + drag to select"
        };
        p.text(
            area.center_top() + vec2(0., 11.),
            Align2::CENTER_CENTER,
            hint,
            theme::font(12., Weight::Medium),
            theme::subtle(),
        );
        p.rect(
            bar,
            14,
            theme::surface(),
            Stroke::new(1., theme::edge()),
            egui::StrokeKind::Inside,
        );
        for (i, k) in kinds.into_iter().enumerate() {
            let r = Rect::from_center_size(
                pos2(bar.left() + 6. + slot * (i as f32 + 0.5), bar.center().y),
                vec2(slot - 2., 52.),
            );
            let response = ui
                .interact(
                    r,
                    ui.scope_id().with(("insert", i)),
                    Sense::click_and_drag(),
                )
                .on_hover_text(format!("Click or drag to add {}", k.label().to_lowercase()));
            if response.hovered() {
                p.rect_filled(r, 9, color(k).gamma_multiply(0.12));
                ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
            }
            let text = slot >= 44.;
            glyph(
                &p,
                r.center() - vec2(0., if text { 9. } else { 0. }),
                1.,
                k,
                color(k),
            );
            if text {
                p.text(
                    r.center() + vec2(0., 13.),
                    Align2::CENTER_CENTER,
                    match k {
                        Merge => "Merge",
                        Checkpoint if slot < 70. => "Commit",
                        Branch if slot < 63. => "If",
                        Command if slot < 55. => "Run",
                        Approval if slot < 55. => "Gate",
                        Worktree if slot < 55. => "Tree",
                        Compare if slot < 55. => "Pick",
                        _ => k.label(),
                    },
                    theme::font(if slot < 71. { 10.5 } else { 12. }, Weight::Medium),
                    theme::body(),
                );
            }
            if response.drag_started() {
                self.canvas.add = Some(k);
            }
            if response.clicked() {
                self.canvas.insert(&mut self.doc, k, Vec2::ZERO);
                self.settings = false;
                self.setup = false;
            }
        }
    }
}
