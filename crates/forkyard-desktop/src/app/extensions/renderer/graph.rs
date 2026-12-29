//! Native graph camera, port hit testing and painting. Coordinates saved in
//! the graph are independent of the viewport, zoom and window scale.
use super::super::workflow::Document;
use super::{Weight, art, theme};
use eframe::egui::{
    self, Align2, Color32, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, Ui, Vec2, pos2, vec2,
};
use forkyard_core::{Project, Session, workflow::*};
use uuid::Uuid;

const SIZE: Vec2 = vec2(172., 100.);

#[derive(Default)]
pub(super) struct Canvas {
    zoom: f32,
    offset: Vec2,
    manual: bool,
    drag: Option<Drag>,
    pub wire: Option<(u32, bool)>,
    pub add: Option<Kind>,
}
enum Drag {
    Move(Graph),
    Box(Pos2),
    Pan,
}

pub(super) fn color(k: Kind) -> Color32 {
    match k {
        Kind::Start => theme::accent(),
        Kind::Agent => theme::violet(),
        Kind::Worktree => {
            if theme::shift() == theme::Shift::Day {
                Color32::from_rgb(16, 131, 127)
            } else {
                Color32::from_rgb(60, 215, 185)
            }
        }
        Kind::Checkpoint => theme::accent(),
        Kind::Compare => theme::orange(),
        Kind::Command | Kind::Join => {
            if theme::shift() == theme::Shift::Day {
                Color32::from_rgb(26, 107, 175)
            } else {
                Color32::from_rgb(107, 193, 255)
            }
        }
        Kind::Approval | Kind::Notify => theme::live(),
        Kind::Branch | Kind::Merge => theme::orange(),
    }
}

pub(super) fn glyph(p: &egui::Painter, center: Pos2, s: f32, k: Kind, c: Color32) {
    let point = |x, y| center + vec2(x, y) * s;
    let stroke = Stroke::new(1.7 * s, c);
    let line = |pts: &[(f32, f32)]| {
        p.add(Shape::line(
            pts.iter().map(|&(x, y)| point(x, y)).collect(),
            stroke,
        ));
    };
    let dot = |x, y| {
        p.circle_filled(point(x, y), 2.3 * s, c);
    };
    match k {
        Kind::Worktree => {
            line(&[(-6., -7.), (-6., 7.), (6., 1.), (6., -6.)]);
            dot(-6., -7.);
            dot(-6., 7.);
            dot(6., -6.);
        }
        Kind::Checkpoint => {
            line(&[(-10., 0.), (-5., 0.)]);
            line(&[(5., 0.), (10., 0.)]);
            p.circle_stroke(center, 5. * s, stroke);
        }
        Kind::Compare => {
            line(&[(-8., -6.), (8., -6.)]);
            line(&[(0., -9.), (0., 8.)]);
            line(&[(-4., 8.), (4., 8.)]);
            for x in [-7., 7.] {
                line(&[(x, -6.), (x - 3., 2.), (x + 3., 2.), (x, -6.)]);
            }
        }
        Kind::Start => {
            p.add(Shape::convex_polygon(
                vec![point(-5., -8.), point(8., 0.), point(-5., 8.)],
                c,
                Stroke::NONE,
            ));
        }
        Kind::Agent => {
            p.rect_stroke(
                Rect::from_center_size(center, vec2(16., 12.) * s),
                3,
                stroke,
                StrokeKind::Middle,
            );
            dot(-3., 0.);
            dot(3., 0.);
            line(&[(0., -6.), (0., -10.)]);
        }
        Kind::Command => {
            line(&[(-8., -6.), (-2., 0.), (-8., 6.)]);
            line(&[(0., 6.), (8., 6.)]);
        }
        Kind::Branch | Kind::Join | Kind::Merge => {
            let a = if k == Kind::Branch { -1. } else { 1. };
            for y in [-6., 6.] {
                dot(-7. * a, y);
                line(&[(-7. * a, y), (-4. * a, y), (2. * a, 0.), (7. * a, 0.)]);
            }
            dot(7. * a, 0.);
        }
        Kind::Approval => {
            p.circle_stroke(center, s * 9., stroke);
            line(&[(-4., 0.), (-1., 3.), (5., -3.)]);
        }
        Kind::Notify => {
            p.rect_stroke(
                Rect::from_center_size(center, vec2(16., 17.) * s),
                2,
                stroke,
                StrokeKind::Middle,
            );
            line(&[(-5., -3.), (5., -3.)]);
            line(&[(-5., 2.), (2., 2.)]);
        }
    }
}

fn bounds(g: &Graph) -> Rect {
    g.nodes.iter().fold(Rect::NOTHING, |a, n| {
        a.union(Rect::from_min_size(pos2(n.x as f32, n.y as f32), SIZE))
    })
}
fn port(r: Rect, k: Kind, no: bool) -> Pos2 {
    r.right_center()
        + vec2(
            0.,
            if k == Kind::Branch {
                r.height() * if no { 0.23 } else { -0.23 }
            } else {
                0.
            },
        )
}
fn link(p: &egui::Painter, a: Pos2, b: Pos2, c: Color32, z: f32, flow: Option<f32>) {
    let d = vec2(
        ((a.x - b.x).abs() * 0.48 + (a.y - b.y).abs() * 0.16).clamp(22. * z, 170. * z),
        0.,
    );
    let curve = egui::epaint::CubicBezierShape::from_points_stroke(
        [a, a + d, b - d, b],
        false,
        Color32::TRANSPARENT,
        Stroke::new((2.2 * z).max(1.), c),
    );
    if let Some(t) = flow {
        let center = curve.sample(t.fract());
        p.circle_filled(center, 8. * z, c.gamma_multiply(0.2));
        p.circle_filled(center, 3.8 * z, c);
        p.circle_filled(center, 1.7 * z, theme::title());
    }
    p.add(curve);
}
fn details(n: &Node, p: Option<&Project>, g: &Graph) -> String {
    match n.kind {
        Kind::Worktree => {
            if n.source.is_some() {
                "Fork committed tip".into()
            } else if !n.options.base.is_empty() {
                n.options.base.clone()
            } else {
                "Project base".into()
            }
        }
        Kind::Checkpoint => n
            .source
            .and_then(|id| g.node(id))
            .map_or("Choose worktree".into(), |s| s.title.clone()),
        Kind::Compare => "Review two builds".into(),
        Kind::Agent if n.one_shot() => {
            let suffix = match n.options.mode {
                Mode::Reader => n.options.read.clone(),
                Mode::Scoped => n.options.write.clone(),
                _ => match n.available_fields().len() {
                    0 => "Text".into(),
                    x => format!("{x} fields"),
                },
            };
            format!(
                "{} · {suffix}",
                n.preset.as_deref().unwrap_or(n.provider.label())
            )
        }
        Kind::Agent => n
            .preset
            .clone()
            .unwrap_or_else(|| n.provider.label().into()),
        Kind::Start => n.options.trigger.label().into(),
        Kind::Command => p
            .and_then(|p| p.commands.iter().find(|c| Some(c.id) == n.command))
            .map_or_else(|| "Choose command".into(), |c| c.name.clone()),
        Kind::Approval => "Human checkpoint".into(),
        Kind::Join => format!("{} paths · wait for all", g.parents(n.id).count()),
        Kind::Notify => "Run summary".into(),
        Kind::Branch => g.condition_source(n.id).map_or_else(
            || "Choose an input".into(),
            |source| n.options.condition.summary(source),
        ),
        Kind::Merge => n
            .source
            .and_then(|id| g.node(id))
            .map_or_else(|| "Choose agent".into(), |s| s.title.clone()),
    }
}

pub(super) fn run_status(
    r: &Run,
    n: &Node,
    session: Option<&Session>,
) -> (&'static str, egui::Color32) {
    use forkyard_core::SessionStatus;
    let phase = r.steps[&n.id].phase;
    if r.cancelled
        && matches!(
            phase,
            Phase::Waiting | Phase::Ready | Phase::Starting | Phase::Running
        )
    {
        return ("Cancelled", theme::dim());
    }
    if r.steps[&n.id].queued {
        return ("Queued", theme::wait());
    }
    if phase == Phase::Running
        && n.kind == Kind::Compare
        && !r.steps[&n.id].current.result.is_empty()
    {
        return ("Choose", theme::wait());
    }
    if phase == Phase::Ready && r.blocker(n).is_some() {
        return ("Reserved", theme::wait());
    }
    if phase == Phase::Running
        && n.kind == Kind::Agent
        && let Some(s) = session
    {
        match s.status {
            SessionStatus::Running => {}
            SessionStatus::Provisioning | SessionStatus::Queued => {
                return ("Starting", theme::violet());
            }
            SessionStatus::NeedsInput => return ("Needs input", theme::wait()),
            _ => return ("Needs outcome", theme::wait()),
        }
    }
    status(phase)
}
fn status(phase: Phase) -> (&'static str, Color32) {
    match phase {
        Phase::Waiting => ("Waiting", theme::dim()),
        Phase::Ready => ("Ready", theme::accent()),
        Phase::Starting => ("Check attempt", theme::wait()),
        Phase::Running => ("Running", theme::live()),
        Phase::Passed => ("Passed", theme::live()),
        Phase::Failed => ("Failed", theme::red()),
        Phase::Skipped => ("Skipped", theme::dim()),
    }
}

impl Canvas {
    pub fn dragging(&self) -> bool {
        self.drag.is_some()
    }
    pub fn fit(&mut self) {
        self.manual = false;
    }
    pub fn ratio(&self) -> f32 {
        self.zoom
    }
    pub fn scale(&mut self, anchor: Vec2, amount: f32) {
        let z = self.zoom.max(0.15);
        self.zoom = (z * amount).clamp(0.15, 2.);
        self.offset += (anchor - self.offset) * (1. - self.zoom / z);
        self.manual = true;
    }
    fn frame(&self, area: Rect, n: &Node) -> Rect {
        Rect::from_min_size(
            area.center() + self.offset + vec2(n.x as f32, n.y as f32) * self.zoom,
            SIZE * self.zoom,
        )
    }
    pub fn insert(&mut self, doc: &mut Document, kind: Kind, pos: Vec2) {
        let world = (pos - self.offset) / self.zoom.max(0.15) - SIZE * 0.5;
        let snap = |v: f32| (v / 8.).round() as i32 * 8;
        doc.add(kind, snap(world.x), snap(world.y));
        self.wire = None;
        self.fit();
    }
    fn connect(&mut self, doc: &mut Document, to: u32) -> Result<(), String> {
        if let Some((from, no)) = self.wire.take() {
            let before = doc.graph.clone();
            doc.graph
                .connect(Edge { from, to, no })
                .map_err(|e| e.to_string())?;
            doc.checkpoint(before, None);
            doc.selected.clear();
        }
        Ok(())
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        area: Rect,
        doc: &mut Document,
        run: Option<&Run>,
        project: Option<&Project>,
        sessions: &[Session],
    ) -> Result<(), String> {
        let response = ui.interact(area, ui.scope_id().with("diagram"), Sense::click_and_drag());
        let g = run.map_or(&doc.graph, |r| &r.graph);
        if !self.manual {
            let b = bounds(g);
            if b.is_positive() {
                self.zoom = ((area.width() - 48.) / b.width())
                    .min((area.height() - 52.) / b.height())
                    .clamp(0.15, 1.17);
                self.offset = -b.center().to_vec2() * self.zoom;
            } else {
                self.zoom = 1.;
                self.offset = Vec2::ZERO;
            }
        }
        let (cursor, origin, shift, button_up) = ui.input(|i| {
            (
                i.pointer.latest_pos(),
                i.pointer.press_origin(),
                i.modifiers.shift,
                i.pointer.any_released(),
            )
        });
        let pos = cursor.unwrap_or(area.center());
        let hover = response.hovered() || response.dragged();
        let hit = |pt: Pos2| {
            g.nodes
                .iter()
                .rev()
                .find(|n| self.frame(area, n).expand(10.).contains(pt))
                .map(|n| n.id)
        };
        let over = cursor
            .filter(|pt| area.contains(*pt) && (hover || response.drag_stopped()))
            .and_then(hit);
        let pressed = origin.and_then(hit);
        let out = |pt: Pos2| {
            g.nodes.iter().rev().find_map(|n| {
                let r = self.frame(area, n);
                let no = n.kind == Kind::Branch && pt.y > r.center().y;
                (port(r, n.kind, no).distance(pt) <= 11.).then_some((n.id, no))
            })
        };
        let port_over = cursor.and_then(out);
        let port_pressed = origin.and_then(out);
        if response.hovered() {
            let (zoom, scroll) = ui.input(|i| (i.zoom_delta(), i.smooth_scroll_delta()));
            if zoom != 1. {
                self.scale(pos - area.center(), zoom);
            } else if scroll != Vec2::ZERO {
                self.offset += scroll;
                self.manual = true;
            }
            ui.ctx()
                .set_cursor_icon(if self.wire.is_some() || port_over.is_some() {
                    egui::CursorIcon::Crosshair
                } else if over.is_some() {
                    egui::CursorIcon::PointingHand
                } else {
                    egui::CursorIcon::Grab
                });
        }
        if response.secondary_clicked() {
            self.wire = None;
            doc.selected.clear();
        }
        if response.clicked() {
            doc.end_edit();
            if run.is_none()
                && let Some(o) = port_over
            {
                self.wire = if self.wire == Some(o) { None } else { Some(o) };
            } else if self.wire.is_some()
                && run.is_none()
                && let Some(id) = over
            {
                self.connect(doc, id)?;
            } else {
                self.wire = None;
                if !shift || run.is_some() {
                    doc.selected.clear();
                }
                if let Some(id) = over
                    && !doc.selected.insert(id)
                {
                    doc.selected.remove(&id);
                }
            }
        }
        if response.double_clicked() && over.is_none() {
            self.fit();
        }
        if response.drag_started() {
            if let Some(o) = port_pressed
                && run.is_none()
            {
                self.wire = Some(o);
            } else if let Some(id) = pressed
                && run.is_none()
            {
                if !doc.selected.contains(&id) {
                    if !shift {
                        doc.selected.clear();
                    }
                    doc.selected.insert(id);
                }
                self.wire = None;
                self.drag = Some(Drag::Move(doc.graph.clone()));
                self.manual = true;
            } else if shift && run.is_none() {
                self.drag = Some(Drag::Box(origin.unwrap_or(pos)));
            } else {
                self.wire = None;
                self.drag = Some(Drag::Pan);
            }
        }
        if response.dragged() {
            match &self.drag {
                Some(Drag::Move(original)) => {
                    let delta = (pos - origin.unwrap_or(pos)) / self.zoom;
                    for (node, start) in doc.graph.nodes.iter_mut().zip(&original.nodes) {
                        if doc.selected.contains(&node.id) {
                            node.x = start.x + (delta.x / 8.).round() as i32 * 8;
                            node.y = start.y + (delta.y / 8.).round() as i32 * 8;
                        }
                    }
                }
                Some(Drag::Pan) => {
                    self.offset += response.drag_delta();
                    self.manual = true;
                }
                Some(Drag::Box(a)) => {
                    let rect = Rect::from_two_pos(*a, pos);
                    doc.selected = doc
                        .graph
                        .nodes
                        .iter()
                        .filter(|n| rect.intersects(self.frame(area, n)))
                        .map(|n| n.id)
                        .collect();
                }
                _ => {}
            }
        }
        if response.drag_stopped() {
            if let Some(Drag::Move(before)) = self.drag.take() {
                doc.checkpoint(before, None);
            }
            if run.is_none()
                && let Some(id) = over
                && self.wire.is_some_and(|(from, _)| from != id)
            {
                self.connect(doc, id)?;
            }
        }
        if button_up
            && let Some(k) = self.add.take()
            && area.contains(pos)
        {
            self.insert(doc, k, pos - area.center());
        }
        let p = ui.painter_at(area);
        let z = self.zoom;
        let grid = (24. * z).max(13.);
        let mut y = area.top() + ((area.center().y + self.offset.y - area.top()).rem_euclid(grid));
        while y < area.bottom() {
            let mut x =
                area.left() + ((area.center().x + self.offset.x - area.left()).rem_euclid(grid));
            while x < area.right() {
                p.circle_filled(pos2(x, y), 1., theme::edge().gamma_multiply(0.74));
                x += grid;
            }
            y += grid;
        }
        let g = run.map_or(&doc.graph, |r| &r.graph);
        let time = ui.input(|i| i.time) as f32;
        let phase = |id: u32| run.filter(|r| !r.cancelled).map(|r| r.steps[&id].phase);
        // Show indirect resource and field dependencies on selection without
        // adding a second set of scheduling wires to the whole canvas.
        for n in g.nodes.iter().filter(|n| doc.selected.contains(&n.id)) {
            for (source, c) in n
                .options
                .inputs
                .keys()
                .map(|&id| (id, theme::violet()))
                .chain(
                    n.source
                        .into_iter()
                        .chain(n.options.other)
                        .map(|id| (id, color(Kind::Worktree))),
                )
            {
                let Some(from) = g.node(source) else { continue };
                if g.parents(n.id).any(|e| e.from == source) {
                    continue;
                }
                let a = self.frame(area, from).center_bottom();
                let b = self.frame(area, n).center_bottom();
                let offset = vec2(0., (a.y - b.y).abs() + 85. * z);
                let curve = egui::epaint::CubicBezierShape::from_points_stroke(
                    [a, a + offset, b + offset, b],
                    false,
                    Color32::TRANSPARENT,
                    Stroke::NONE,
                );
                p.extend(Shape::dashed_line(
                    &curve.flatten(Some(0.5)),
                    Stroke::new(1.4, c),
                    5.,
                    4.,
                ));
            }
        }
        for e in &g.edges {
            let Some(a) = g.node(e.from) else { continue };
            let Some(b) = g.node(e.to) else { continue };
            let begin = port(self.frame(area, a), a.kind, e.no);
            let end = self.frame(area, b).left_center();
            let flowing = matches!(phase(b.id), Some(Phase::Ready | Phase::Running))
                && !matches!(phase(a.id), Some(Phase::Skipped));
            let c = if e.no {
                theme::red()
            } else if b.source == Some(a.id) || b.options.other == Some(a.id) {
                color(Kind::Worktree)
            } else if a.kind == Kind::Branch || flowing {
                theme::live()
            } else {
                color(a.kind)
            };
            let dim = if phase(b.id) == Some(Phase::Skipped)
                || phase(a.id) == Some(Phase::Skipped)
                || (a.kind == Kind::Branch
                    && phase(a.id) == Some(Phase::Passed)
                    && run.is_some_and(|r| r.steps[&a.id].failure_path != e.no))
            {
                0.13
            } else if flowing || over == Some(a.id) || over == Some(b.id) {
                1.
            } else {
                0.65
            };
            link(
                &p,
                begin,
                end,
                c.gamma_multiply(dim),
                z,
                flowing.then_some(time * 0.75),
            );
            if flowing {
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(32));
            }
        }
        if let Some((from, no)) = self.wire
            && let Some(n) = g.node(from)
        {
            link(
                &p,
                port(self.frame(area, n), n.kind, no),
                pos,
                theme::accent(),
                z,
                None,
            );
        }
        for n in &g.nodes {
            let r = self.frame(area, n);
            if !r.expand(12.).intersects(area) {
                continue;
            }
            let k = n.kind;
            let worker = run
                .and_then(|r| r.steps[&n.id].current.session)
                .and_then(|id| sessions.iter().find(|s| s.id == id));
            let state = run.map(|r| run_status(r, n, worker));
            let picked = doc.selected.contains(&n.id);
            let hot = over == Some(n.id);
            let active = matches!(
                phase(n.id),
                Some(Phase::Running | Phase::Ready | Phase::Starting)
            );
            let tint = color(k);
            let condition = k == Kind::Branch && z >= 0.74;
            let ink = if picked {
                theme::accent()
            } else if active {
                state.unwrap().1
            } else {
                tint
            };
            let corner = 12. * z;
            let at = |x, y| r.min + vec2(x, y) * z;
            let thick = active || picked || hot;
            if thick {
                p.rect_filled(r.expand(4.), corner + 4., ink.gamma_multiply(0.14));
            }
            p.rect_filled(
                r.translate(vec2(0., 3. * z)),
                corner,
                Color32::from_black_alpha(26),
            );
            p.rect_filled(r, corner, theme::surface());
            p.rect_filled(
                r,
                corner,
                tint.gamma_multiply(if hot { 0.12 } else { 0.045 }),
            );
            p.rect_stroke(
                r,
                corner,
                Stroke::new(
                    if thick { 1.8 } else { 1. },
                    ink.gamma_multiply(if thick { 1. } else { 0.43 }),
                ),
                StrokeKind::Inside,
            );
            let tile = Rect::from_center_size(at(29., 27.), vec2(32., 32.) * z);
            let caption = if k == Kind::Agent && z < 0.74 {
                match n.options.mode {
                    Mode::Scoped => "Scoped",
                    Mode::Lightweight if z < 0.5 => "Light",
                    Mode::Session => "Private",
                    mode => mode.label(),
                }
            } else if k == Kind::Checkpoint && z < 0.49 {
                "Commit"
            } else if k == Kind::Agent {
                n.options.mode.label()
            } else {
                k.label()
            };
            if k == Kind::Agent {
                art::Agent::of(worker.map_or_else(|| Uuid::from_u128(n.id as u128), |s| s.id))
                    .tile(ui, tile, 8. * z, 0.94 * z);
            } else {
                p.rect_filled(tile, 8. * z, tint.gamma_multiply(0.14));
                glyph(&p, tile.center(), z, k, tint);
            }
            if (0.34..0.74).contains(&z) {
                let center = at(101., 26.);
                let (name, caption) = state.unwrap_or((caption, tint));
                let text = theme::one_line(
                    ui,
                    name,
                    theme::font((14. * z).max(9.), Weight::Medium),
                    caption,
                    106. * z,
                );
                p.galley(center - text.size() * 0.5, text, caption);
                let text = theme::one_line(
                    ui,
                    &n.display_title(),
                    theme::font((19. * z).max(10.5), Weight::Semibold),
                    theme::title(),
                    148. * z,
                );
                p.galley(
                    at(12., 68.) - vec2(0., text.size().y * 0.5),
                    text,
                    theme::title(),
                );
            } else if z >= 0.74 {
                p.text(
                    at(53., 27.),
                    Align2::LEFT_CENTER,
                    caption.to_uppercase(),
                    theme::mono_medium((11.5 * z).max(10.)),
                    tint,
                );
                let title = theme::one_line(
                    ui,
                    &n.display_title(),
                    theme::font(16. * z, Weight::Semibold),
                    theme::title(),
                    144. * z,
                );
                p.galley(at(14., 48.), title, theme::title());
                let (info, c) = if let Some((name, c)) = state {
                    (name.to_owned(), c)
                } else {
                    (details(n, project, g), theme::subtle())
                };
                let sub = theme::one_line(
                    ui,
                    &info,
                    theme::font(12.5 * z, Weight::Medium),
                    c,
                    if condition { 117. * z } else { 142. * z },
                );
                p.galley(at(14., 72.), sub, c);
            }
            let socket = |pt, c| {
                p.circle(pt, 5.3 * z, theme::surface(), Stroke::new(1.8 * z, c));
                p.circle_filled(pt, 2.2 * z, c);
            };
            if k != Kind::Start {
                socket(
                    r.left_center(),
                    if self.wire.is_some() && hot {
                        theme::accent()
                    } else {
                        tint
                    },
                );
            }
            if k == Kind::Branch {
                for (no, name, c) in [(false, "YES", theme::live()), (true, "NO", theme::red())] {
                    let pt = port(r, k, no);
                    socket(pt, c);
                    if condition {
                        p.text(
                            pt - vec2(10. * z, 0.),
                            Align2::RIGHT_CENTER,
                            name,
                            theme::mono_medium((10. * z).max(8.)),
                            c,
                        );
                    } else if port_over == Some((n.id, no)) || self.wire == Some((n.id, no)) {
                        let bubble = Rect::from_center_size(pt + vec2(22., 0.), vec2(32., 18.));
                        p.rect_filled(bubble, 4, theme::surface());
                        p.text(
                            bubble.center(),
                            Align2::CENTER_CENTER,
                            name,
                            theme::mono_medium(10.),
                            c,
                        );
                    }
                }
            } else {
                socket(r.right_center(), tint);
            }
            if phase(n.id) == Some(Phase::Skipped) {
                p.rect_filled(r, corner, theme::canvas().gamma_multiply(0.62));
            }
        }
        // A small navigator appears only while part of the graph is out of view.
        let content = bounds(g);
        if area.width() > 360. && area.height() > 245. && content.is_positive() {
            let view = Rect::from_center_size(
                (-self.offset / self.zoom).to_pos2(),
                area.size() / self.zoom,
            );
            if !view.contains_rect(content) {
                let mini =
                    Rect::from_min_size(area.right_bottom() - vec2(158., 100.), vec2(146., 88.));
                let world = content.union(view);
                let scale = ((mini.width() - 12.) / world.width())
                    .min((mini.height() - 12.) / world.height());
                let map = |pt: Pos2| mini.center() + (pt - world.center()) * scale;
                p.rect(
                    mini,
                    8,
                    theme::raised(),
                    Stroke::new(1., theme::edge()),
                    StrokeKind::Inside,
                );
                for n in &g.nodes {
                    p.rect_filled(
                        Rect::from_min_size(map(pos2(n.x as f32, n.y as f32)), SIZE * scale),
                        1,
                        color(n.kind).gamma_multiply(0.78),
                    );
                }
                p.rect(
                    Rect::from_min_max(map(view.min), map(view.max)),
                    2,
                    theme::accent().gamma_multiply(0.06),
                    Stroke::new(1., theme::accent()),
                    StrokeKind::Inside,
                );
                let nav = ui.interact(mini, ui.scope_id().with("minimap"), Sense::click_and_drag());
                if (nav.clicked() || nav.dragged())
                    && let Some(pos) = nav.interact_pointer_pos()
                {
                    self.offset =
                        -(world.center().to_vec2() + (pos - mini.center()) / scale) * self.zoom;
                    self.manual = true;
                }
            }
        }
        if let Some(Drag::Box(a)) = self.drag {
            p.rect(
                Rect::from_two_pos(a, pos),
                3,
                theme::accent().gamma_multiply(0.1),
                Stroke::new(1., theme::accent()),
                StrokeKind::Inside,
            );
        }
        if let Some(k) = self.add {
            glyph(&p, pos, 1.5, k, color(k));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::workflow::template;
    use super::*;
    use egui::{Event, PointerButton};
    #[test]
    fn drag_a_connection_and_snap_a_move_then_undo_both() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let mut canvas = Canvas::default();
        let mut doc = Document::new(template(2));
        doc.add(Kind::Agent, 240, 0);
        doc.selected.clear();
        let area = Rect::from_min_size(pos2(10., 10.), vec2(800., 400.));
        let paint = |canvas: &mut Canvas, doc: &mut Document, events| {
            let input = egui::RawInput {
                screen_rect: Some(area.expand(10.)),
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                canvas.show(ui, area, doc, None, None, &[]).unwrap();
            });
            output.textures_delta.clear();
        };
        paint(&mut canvas, &mut doc, vec![]);
        let port = canvas.frame(area, &doc.graph.nodes[0]).right_center();
        let target = canvas.frame(area, &doc.graph.nodes[1]).center();
        let drag = |canvas: &mut Canvas, doc: &mut Document, from: Pos2, to: Pos2| {
            let button = |pos, pressed| Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            paint(
                canvas,
                doc,
                vec![Event::PointerMoved(from), button(from, true)],
            );
            paint(canvas, doc, vec![Event::PointerMoved(from.lerp(to, 0.35))]);
            paint(canvas, doc, vec![Event::PointerMoved(to)]);
            paint(canvas, doc, vec![button(to, false)]);
        };
        drag(&mut canvas, &mut doc, port, target);
        assert_eq!(
            doc.graph.edges,
            vec![Edge {
                from: 1,
                to: 2,
                no: false
            }]
        );
        drag(&mut canvas, &mut doc, target, target + vec2(2., 48.));
        assert_eq!(doc.graph.nodes[1].y, 40);
        doc.history(false);
        assert_eq!(doc.graph.nodes[1].y, 0);
        doc.history(false);
        assert!(doc.graph.edges.is_empty());
    }
}
