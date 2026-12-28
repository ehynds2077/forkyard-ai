//! Native plots share the host palette, clipping, hover and accessibility.
use super::super::ui::{Chart, Gauge, Part, Plot};
use super::*;
use std::f32::consts::TAU;

fn grid(
    ui: &mut Ui,
    count: usize,
    min_width: f32,
    height: f32,
    mut paint: impl FnMut(&Ui, usize, Rect),
) {
    if count == 0 {
        return;
    }
    let width = ui.available_width();
    let columns = (((width + 14.) / (min_width + 14.)).floor() as usize).clamp(1, count.min(2));
    let rows = count.div_ceil(columns);
    let w = ((width + 14.) / columns as f32 - 14.).max(1.);
    let (_, area) = ui.allocate_space(vec2(width, (height + 14.) * rows as f32 - 14.));
    for i in 0..count {
        let pos = area.min
            + vec2(
                (i % columns) as f32 * (w + 14.),
                (i / columns) as f32 * (height + 14.),
            );
        paint(ui, i, Rect::from_min_size(pos, vec2(w, height)));
    }
}

fn point(plot: &Plot, area: Rect, age: u32, value: u64) -> egui::Pos2 {
    let x =
        area.right() - area.width() * age.min(plot.span_secs) as f32 / plot.span_secs.max(1) as f32;
    let y =
        area.bottom() - area.height() * value.min(plot.maximum) as f32 / plot.maximum.max(1) as f32;
    pos2(x, y)
}

pub(super) fn trace(ui: &Ui, area: Rect, plot: &Plot, small: bool) {
    let points: Vec<_> = plot
        .points
        .iter()
        .map(|v| point(plot, area, v.age_secs, v.value))
        .collect();
    polyline(ui, area, plot.tone, points, small);
}

pub(super) fn polyline(ui: &Ui, area: Rect, tone: Tone, points: Vec<egui::Pos2>, small: bool) {
    let ink = tone.color();
    let p = ui.painter();
    let Some(&last) = points.last() else {
        return;
    };
    let mut mesh = egui::Mesh::default();
    for (i, &pos) in points.iter().enumerate() {
        // Anchor opacity to the y axis so adjacent mesh triangles share one gradient.
        let level = (area.bottom() - pos.y) / area.height().max(1.);
        let alpha = 0.015 + level * if small { 0.18 } else { 0.32 };
        mesh.colored_vertex(pos, ink.gamma_multiply(alpha));
        mesh.colored_vertex(pos2(pos.x, area.bottom() + 1.), ink.gamma_multiply(0.015));
        if i > 0 {
            let n = i as u32 * 2;
            mesh.add_triangle(n - 2, n - 1, n);
            mesh.add_triangle(n - 1, n, n + 1);
        }
    }
    if points.len() > 1 {
        p.add(mesh);
        p.add(egui::Shape::line(
            points,
            Stroke::new(if small { 1.5 } else { 2.25 }, ink),
        ));
    }
    if small {
        p.circle_filled(last, 2., ink);
    } else {
        p.circle_filled(last, 7., ink.gamma_multiply(0.18));
        p.circle_filled(last, 4., ink);
        p.circle_filled(last, 1.6, theme::surface());
    }
}

fn ago(s: u32) -> String {
    match s {
        0 => "Now".into(),
        1..60 => format!("{s}s ago"),
        _ if s.is_multiple_of(60) => format!("{}m ago", s / 60),
        _ => format!("{}m {}s ago", s / 60, s % 60),
    }
}

pub(super) fn charts(ui: &mut Ui, values: &[Chart]) {
    let mut plots = Vec::with_capacity(values.len());
    let mut hover = None;
    grid(ui, values.len(), 310., 218., |ui, i, r| {
        let v = &values[i];
        let plot = &v.plot;
        let color = plot.tone.color();
        let p = ui.painter();
        card(ui, r);
        let left = r.left() + 19.;
        let right = r.right() - 19.;
        let top = r.top();
        p.circle_filled(pos2(left + 4., top + 25.), 4., color);
        text(
            ui,
            &v.label,
            left + 17.,
            top + 25.,
            if r.width() > 321. {
                r.width() * 0.59 - 58.
            } else {
                r.width() - 54.
            },
            14.,
            Weight::Medium,
            theme::body(),
        );
        text(
            ui,
            &v.value,
            left,
            top + 60.,
            r.width() - 36.,
            30.,
            Weight::Semibold,
            theme::title(),
        );
        let plot_area = Rect::from_min_max(pos2(left, top + 96.), pos2(right, r.bottom() - 34.));
        for row in 0..=3 {
            let y = plot_area.top() + row as f32 * plot_area.height() / 3.;
            p.hline(
                plot_area.x_range(),
                y,
                Stroke::new(
                    1.,
                    theme::edge().gamma_multiply(if row == 3 { 0.82 } else { 0.45 }),
                ),
            );
        }
        for x in 1..6 {
            let x = left + plot_area.width() * x as f32 / 6.;
            p.vline(
                x,
                plot_area.y_range(),
                Stroke::new(1., theme::edge().gamma_multiply(0.32)),
            );
        }
        if r.width() > 321. {
            right_text(
                ui,
                &v.peak,
                right,
                top + 25.,
                r.width() * 0.41,
                theme::dim(),
            );
        }
        trace(ui, plot_area, plot, false);
        let response = ui.interact(r, ui.make_persistent_id(("chart", i)), Sense::hover());
        response.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::Role::Label,
                ui.is_enabled(),
                format!("{} · {} · {} · {}", v.label, v.value, v.detail, v.peak),
            )
        });
        let y = r.bottom() - 16.;
        let first = plot.points.first().map_or(0, |p| p.age_secs);
        let time = if first > 0 {
            ago(plot.span_secs)
        } else {
            "Sampling…".into()
        };
        text(ui, &time, left, y, 84., 11.5, Weight::Regular, theme::dim());
        right_text(ui, &v.detail, right, y, r.width() - 127., theme::subtle());
        plots.push((plot_area, plot));
        if let Some(cursor) = response
            .hover_pos()
            .filter(|pos| plot_area.expand(5.).contains(*pos))
        {
            let age =
                ((right - cursor.x) / plot_area.width() * plot.span_secs as f32).round() as u32;
            hover = Some((plot.span_secs, age));
        }
    });
    // Compare simultaneous readings on aligned charts with one pointer.
    let Some((span, age)) = hover else { return };
    let p = ui.painter();
    for (plot_area, plot) in plots {
        if plot.span_secs != span {
            continue;
        }
        let color = plot.tone.color();
        if let Some(sample) = plot.points.iter().min_by_key(|s| s.age_secs.abs_diff(age)) {
            let pos = point(plot, plot_area, sample.age_secs, sample.value);
            p.vline(
                pos.x,
                plot_area.y_range(),
                Stroke::new(1., color.gamma_multiply(0.65)),
            );
            p.circle_filled(pos, 4., color);
            let label = format!("{}  ·  {}", ago(sample.age_secs), sample.label);
            let line = theme::one_line(
                ui,
                &label,
                theme::mono_medium(11.5),
                theme::title(),
                (plot_area.width() - 16.).max(1.),
            );
            let x = (pos.x - line.size().x / 2.)
                .max(plot_area.left())
                .min(plot_area.right() - line.size().x);
            let rect = Rect::from_min_size(pos2(x, plot_area.top() - 11.), line.size());
            p.rect_filled(rect.expand2(vec2(7., 4.)), 5, theme::raised());
            p.galley(rect.min, line, theme::title());
        }
    }
}

/// A segmented gauge leaves the center free for a readable value. Unknown
/// readings use a dashed outline and no colored segments.
fn dial(ui: &Ui, center: egui::Pos2, radius: f32, percent: Option<u8>, ink: Color32) {
    let n = 48;
    let fraction = percent.unwrap_or(0).min(100) as f32 / 100.;
    for i in 0..n {
        if percent.is_none() && i % 2 == 0 {
            continue;
        }
        let f = i as f32 / n as f32;
        let a = (f - 0.25) * TAU;
        let vec = vec2(a.cos(), a.sin());
        let color = if f < fraction { ink } else { theme::edge() };
        ui.painter().line_segment(
            [center + vec * (radius - 9.), center + vec * radius],
            Stroke::new(3., color),
        );
    }
}

pub(super) fn gauges(ui: &mut Ui, values: &[Gauge]) {
    let w = ui.available_width();
    let narrow = w < 330.;
    let multiple = values.iter().any(|g| g.windows.len() > 1);
    let height = if narrow && multiple { 344. } else { 220. };
    grid(ui, values.len(), 335., height, |ui, i, r| {
        let g = &values[i];
        card(ui, r);
        let p = ui.painter();
        let x = r.left() + 18.;
        let y = r.top() + 25.;
        let ink = g.tone.color();
        p.rect_filled(
            Rect::from_center_size(pos2(x + 4., y), vec2(9., 9.)),
            3,
            ink,
        );
        text(
            ui,
            &g.title,
            x + 16.,
            y,
            r.width() * 0.43,
            15.,
            Weight::Semibold,
            theme::title(),
        );
        right_text(
            ui,
            &g.note,
            r.right() - 18.,
            y,
            r.width() * 0.46,
            theme::subtle(),
        );
        p.hline(x..=r.right() - 18., y + 21., Stroke::new(1., theme::fine()));
        let inner = Rect::from_min_max(pos2(r.left() + 8., y + 23.), r.max - vec2(8., 4.));
        let info = ui.interact(r, ui.make_persistent_id(("gauge", i)), Sense::hover());
        let summary = g
            .windows
            .iter()
            .map(|v| format!("{} · {} · {}", v.label, v.value, v.detail))
            .collect::<Vec<_>>()
            .join("\n");
        let summary = format!("{} · {}\n{}\n{}", g.title, g.note, summary, g.hint);
        info.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Label, ui.is_enabled(), &summary)
        });
        info.on_hover_text(summary);
        if g.windows.is_empty() {
            let c = inner.center();
            // Three distinct dots for an unreported window.
            for i in -1..=1 {
                p.circle_filled(
                    c + vec2(i as f32 * 11., -32.),
                    2.8,
                    ink.gamma_multiply(0.65),
                );
            }
            p.text(
                c - vec2(0., 6.),
                Align2::CENTER_CENTER,
                "No limit reported",
                theme::font(15., Weight::Semibold),
                theme::body(),
            );
            let desc = p.layout(
                g.hint.clone(),
                theme::font(12.5, Weight::Regular),
                theme::subtle(),
                (r.width() - 58.).clamp(60., 294.),
            );
            p.galley(
                pos2(c.x - desc.size().x / 2., c.y + 13.),
                desc,
                theme::subtle(),
            );
            return;
        }
        for (j, v) in g.windows.iter().enumerate() {
            let n = g.windows.len() as f32;
            let mut cell = inner;
            if narrow {
                cell.min.y += inner.height() * j as f32 / n;
                cell.max.y = cell.top() + inner.height() / n;
            } else {
                cell.min.x += inner.width() * j as f32 / n;
                cell.max.x = cell.left() + inner.width() / n;
            }
            let wide = cell.width() > 305. && g.windows.len() == 1;
            let center = if wide {
                pos2(cell.left() + cell.width() * 0.26, cell.center().y)
            } else {
                cell.center() - vec2(0., 10.)
            };
            let radius = if wide { 57. } else { 48. };
            let fill = if v.tone == Tone::Waiting {
                theme::wait()
            } else {
                ink
            };
            dial(ui, center, radius, v.percent, fill);
            let face = v.value.trim_end_matches(" left");
            p.text(
                center - vec2(0., 7.),
                Align2::CENTER_CENTER,
                face,
                theme::font(if wide { 25. } else { 20. }, Weight::Bold),
                theme::title(),
            );
            p.text(
                center + vec2(0., 14.),
                Align2::CENTER_CENTER,
                if v.percent.is_some() { "left" } else { "ended" },
                theme::font(12., Weight::Medium),
                theme::subtle(),
            );
            if wide {
                let left = center.x + radius + 18.;
                let width = cell.right() - left - 8.;
                text(
                    ui,
                    &v.label,
                    left,
                    center.y - 23.,
                    width,
                    17.,
                    Weight::Semibold,
                    theme::title(),
                );
                text(
                    ui,
                    &v.detail,
                    left,
                    center.y + 1.,
                    width,
                    13.,
                    Weight::Medium,
                    theme::body(),
                );
                text(
                    ui,
                    &g.hint,
                    left,
                    center.y + 25.,
                    width,
                    12.,
                    Weight::Regular,
                    theme::subtle(),
                );
            } else {
                p.text(
                    center + vec2(0., 58.),
                    Align2::CENTER_CENTER,
                    &v.label,
                    theme::font(13., Weight::Semibold),
                    theme::title(),
                );
                let sub = theme::one_line(
                    ui,
                    &v.detail,
                    theme::font(11.5, Weight::Regular),
                    theme::subtle(),
                    cell.width() - 6.,
                );
                p.galley(center + vec2(-sub.size().x / 2., 67.), sub, theme::subtle());
            }
        }
    });
}

pub(super) fn breakdown(ui: &mut Ui, title: &str, total: &str, parts: &[Part]) {
    let sum = parts.iter().map(|p| p.amount as f64).sum::<f64>();
    egui::Frame::new()
        .fill(theme::surface())
        .stroke(Stroke::new(1., theme::edge()))
        .corner_radius(12)
        .inner_margin(18.)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 12.;
            let (head, _) = ui.allocate_exact_size(vec2(ui.available_width(), 20.), Sense::hover());
            text(
                ui,
                title,
                head.left(),
                head.center().y,
                head.width() * 0.62,
                14.,
                Weight::Medium,
                theme::body(),
            );
            right_text(
                ui,
                total,
                head.right(),
                head.center().y,
                head.width() * 0.37,
                theme::title(),
            );
            if sum > 0. {
                let (bar, _) =
                    ui.allocate_exact_size(vec2(ui.available_width(), 16.), Sense::hover());
                let mut x = bar.left();
                for v in parts {
                    let end = x + bar.width() * (v.amount as f64 / sum) as f32;
                    if end > x + 1. {
                        ui.painter().rect_filled(
                            Rect::from_min_max(pos2(x, bar.top()), pos2(end - 1., bar.bottom())),
                            3,
                            v.tone.color(),
                        );
                    }
                    x = end;
                }
            }
            grid(ui, parts.len(), 265., 18., |ui, i, rect| {
                let part = &parts[i];
                let y = rect.center().y;
                let value_width = rect.width().min(82.);
                ui.painter()
                    .circle_filled(pos2(rect.left() + 4., y), 3.5, part.tone.color());
                text(
                    ui,
                    &part.name,
                    rect.left() + 15.,
                    y,
                    rect.width() - value_width - 18.,
                    12.5,
                    Weight::Medium,
                    theme::subtle(),
                );
                right_text(
                    ui,
                    &part.label,
                    rect.right(),
                    y,
                    value_width,
                    theme::title(),
                );
            });
        });
}
