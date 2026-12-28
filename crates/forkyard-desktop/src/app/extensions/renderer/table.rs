use super::super::ui::Mark;
use super::*;
use crate::shared::art;

pub(super) fn badge(ui: &Ui, rect: Rect, value: &str, tone: Tone) {
    let ink = tone.color();
    let line = theme::one_line(
        ui,
        value,
        theme::font(12., Weight::Medium),
        ink,
        (rect.width() - 28.).max(1.),
    );
    let box_rect = Rect::from_min_size(
        pos2(rect.left(), rect.center().y - 11.),
        vec2(line.size().x + 26., 22.),
    );
    ui.painter()
        .rect_filled(box_rect, 11, ink.gamma_multiply(0.1));
    ui.painter()
        .circle_filled(box_rect.left_center() + vec2(9., 0.), 3., ink);
    ui.painter().galley(
        box_rect.left_center() + vec2(17., -line.size().y / 2.),
        line,
        ink,
    );
}

fn cell(ui: &Ui, mut rect: Rect, value: &str, first: bool, mark: Option<&Mark>) {
    let y = rect.center().y;
    let p = ui.painter();
    match mark {
        Some(Mark::Avatar { id, subtitle }) => {
            let icon = Rect::from_center_size(rect.left_center() + vec2(16., 0.), vec2(32., 32.));
            p.rect_filled(icon, 8, theme::raised());
            art::Agent::of(*id).tile(ui, icon, 8., 0.82);
            rect.min.x += 43.;
            if !subtitle.is_empty() {
                text(
                    ui,
                    value,
                    rect.left(),
                    y - 8.,
                    rect.width(),
                    13.5,
                    Weight::Medium,
                    theme::title(),
                );
                text(
                    ui,
                    subtitle,
                    rect.left(),
                    y + 10.,
                    rect.width(),
                    11.5,
                    Weight::Regular,
                    theme::subtle(),
                );
                return;
            }
        }
        Some(Mark::Badge(tone)) => return badge(ui, rect, value, *tone),
        Some(Mark::Meter { percent, tone }) if rect.width() >= 100. => {
            let color = tone.color();
            let w = rect.width() - 55.;
            let n = (w / 6.).clamp(6., 28.) as usize;
            let step = w / n as f32;
            for k in 0..n {
                let tick = Rect::from_min_size(
                    pos2(rect.left() + step * k as f32, y - 5.),
                    vec2(step - 1.5, 10.),
                );
                p.rect_filled(
                    tick,
                    1,
                    if k * 100 < n * usize::from(*percent) {
                        color
                    } else {
                        theme::edge()
                    },
                );
            }
            right_text(ui, value, rect.right(), y, 55., color);
            return;
        }
        Some(Mark::History { samples, tone, .. }) if samples.len() >= 2 => {
            let area = Rect::from_min_max(
                pos2(rect.left(), y - 11.),
                pos2(rect.right() - 12., y + 11.),
            );
            let max = samples.iter().copied().max().unwrap_or(1).max(1);
            let step = area.width() / (samples.len() - 1) as f32;
            let points = samples
                .iter()
                .enumerate()
                .map(|(i, value)| {
                    pos2(
                        area.left() + step * i as f32,
                        area.bottom() - area.height() * (*value as f32 / max as f32),
                    )
                })
                .collect::<Vec<_>>();
            charts::polyline(ui, area, *tone, points, true);
            return;
        }
        Some(Mark::Spark(plot)) if rect.width() > 103. => {
            let area = Rect::from_min_max(
                pos2(rect.left(), y - 10.),
                pos2(rect.right() - 64., y + 10.),
            );
            charts::trace(ui, area, plot, true);
            right_text(ui, value, rect.right(), y, 62., theme::title());
            return;
        }
        Some(Mark::Branch { depth, expanded }) => {
            let offset = (*depth as f32 * 16.).min(rect.width() * 0.45);
            rect.min.x += offset;
            if offset > 0. {
                let at = rect.left_center() - vec2(9., 0.);
                p.line_segment(
                    [pos2(at.x, rect.top()), at],
                    Stroke::new(1., theme::faint()),
                );
                p.line_segment([at, at + vec2(6., 0.)], Stroke::new(1., theme::faint()));
            }
            if let Some(expanded) = expanded {
                let c = rect.left_center() + vec2(7., 0.);
                let v = if *expanded {
                    vec2(0., 4.)
                } else {
                    vec2(4., 0.)
                };
                let t = vec2(v.y, -v.x);
                p.add(egui::Shape::line(
                    vec![c - v * 0.5 - t, c + v * 0.5, c - v * 0.5 + t],
                    Stroke::new(1.6, theme::subtle()),
                ));
            }
            rect.min.x += 18.;
        }
        _ => {}
    }
    if first {
        text(
            ui,
            value,
            rect.left(),
            y,
            rect.width(),
            13.5,
            Weight::Medium,
            theme::title(),
        );
    } else {
        text(
            ui,
            value,
            rect.left(),
            y,
            rect.width(),
            13.,
            Weight::Regular,
            if value == "—" {
                theme::dim()
            } else {
                theme::body()
            },
        );
    }
}

pub(super) fn table<M: Copy + Eq + Hash + std::fmt::Debug>(
    ui: &mut Ui,
    headers: &[(String, u16)],
    records: &[Record<M>],
    event: &mut Option<M>,
) {
    let width = ui.available_width();
    let total: f32 = headers.iter().map(|(_, w)| f32::from(*w)).sum();
    if total == 0. || records.is_empty() {
        return;
    }
    let compact = width < total * 0.89;
    let row_height = if compact {
        58. + 26. * headers.len().saturating_sub(1) as f32
    } else {
        56.
    };
    let head = if compact { 0. } else { 37. };
    let (_, area) = ui.allocate_space(vec2(width, head + row_height * records.len() as f32 + 6.));
    card(ui, area);
    let left = area.left() + 16.;
    let width = (width - 32.).max(1.);
    let col_width = |weight: u16| width * f32::from(weight) / total;
    if !compact {
        let mut x = left;
        for (label, weight) in headers {
            let w = col_width(*weight);
            let line = theme::one_line(
                ui,
                &label.to_uppercase(),
                theme::mono_medium(11.),
                theme::dim(),
                w - 5.,
            );
            ui.painter()
                .galley(pos2(x, area.top() + 13.), line, theme::dim());
            x += w;
        }
    }
    for (i, record) in records.iter().enumerate() {
        let top = area.top() + head + row_height * i as f32 + 3.;
        let rect = Rect::from_min_size(
            pos2(area.left() + 4., top),
            vec2(area.width() - 8., row_height),
        );
        let response = if let Some(action) = record.action {
            let response = ui.interact(
                rect,
                ui.make_persistent_id((action, &record.key)),
                Sense::click(),
            );
            if response.clicked() {
                *event = Some(action);
            }
            if response.gained_focus() {
                response.scroll_to_me(None);
            }
            response
        } else {
            if !ui.is_rect_visible(rect) {
                continue;
            }
            ui.interact(rect, ui.make_persistent_id(("info", i)), Sense::hover())
        };
        if !ui.is_rect_visible(rect) {
            continue;
        }
        let description = headers
            .iter()
            .zip(&record.cells)
            .map(|((label, _), value)| format!("{label} · {value}"))
            .collect::<Vec<_>>()
            .join("\n");
        response.widget_info(|| {
            egui::WidgetInfo::labeled(
                if record.action.is_some() {
                    egui::Role::Button
                } else {
                    egui::Role::Label
                },
                ui.is_enabled(),
                &description,
            )
        });
        if !compact || i > 0 {
            ui.painter().hline(
                left..=left + width,
                top,
                Stroke::new(1., theme::edge().gamma_multiply(0.68)),
            );
        }
        if response.hovered() || response.has_focus() {
            ui.painter().rect_filled(rect.shrink(1.), 7, theme::hover());
            if response.has_focus() {
                ui.painter().rect_stroke(
                    rect,
                    7,
                    Stroke::new(1., theme::accent()),
                    egui::StrokeKind::Inside,
                );
            }
        }
        let mut child_hovered = false;
        let mut x = left;
        for (j, ((label, weight), value)) in headers.iter().zip(&record.cells).enumerate() {
            let bounds = if compact {
                if j == 0 {
                    Rect::from_min_size(pos2(x, top), vec2(width, 50.))
                } else {
                    let y = top + 50. + 26. * (j - 1) as f32;
                    let inset = (width * 0.4).min(122.);
                    text(
                        ui,
                        label,
                        x,
                        y + 13.,
                        inset - 6.,
                        12.,
                        Weight::Regular,
                        theme::dim(),
                    );
                    Rect::from_min_size(pos2(x + inset, y), vec2(width - inset, 26.))
                }
            } else {
                let w = col_width(*weight);
                let bounds = Rect::from_min_size(
                    pos2(x, top),
                    vec2(
                        w - if j + 1 == headers.len() { 0. } else { 12. },
                        row_height,
                    ),
                );
                x += w;
                bounds
            };
            let mark = record.marks.iter().find(|(c, _)| *c == j).map(|(_, m)| m);
            let button = record
                .cell_actions
                .iter()
                .find(|(column, _, _)| *column == j)
                .map(|(_, hint, action)| {
                    let r = ui.interact(
                        bounds,
                        ui.make_persistent_id((action, &record.key, j)),
                        Sense::click(),
                    );
                    r.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), hint)
                    });
                    if r.clicked() {
                        *event = Some(*action);
                    }
                    if r.gained_focus() {
                        r.scroll_to_me(None);
                    }
                    if r.has_focus() || r.hovered() {
                        child_hovered = true;
                        ui.painter().rect_filled(
                            bounds.shrink(2.),
                            6,
                            theme::title().gamma_multiply(0.05),
                        );
                        if r.has_focus() {
                            ui.painter().rect_stroke(
                                bounds,
                                6,
                                Stroke::new(1., theme::accent()),
                                egui::StrokeKind::Inside,
                            );
                        }
                    }
                    (r, hint)
                });
            cell(ui, bounds, value, j == 0, mark);
            if let Some(Mark::History {
                samples,
                unit,
                tone,
            }) = mark
                && samples.len() >= 2
                && let Some(cursor) = button
                    .as_ref()
                    .map_or(&response, |(r, _)| r)
                    .hover_pos()
                    .filter(|p| bounds.contains(*p))
            {
                let step = (bounds.width() - 12.).max(1.) / (samples.len() - 1) as f32;
                let point =
                    (((cursor.x - bounds.left()) / step).round() as usize).min(samples.len() - 1);
                let max = samples.iter().copied().max().unwrap_or(1).max(1);
                let x = bounds.left() + point as f32 * step;
                let y = bounds.center().y + 11. - 22. * samples[point] as f32 / max as f32;
                ui.painter().vline(
                    x,
                    bounds.shrink(3.).y_range(),
                    Stroke::new(1., tone.color().gamma_multiply(0.65)),
                );
                ui.painter().circle_filled(pos2(x, y), 3., tone.color());
                if let Some((r, hint)) = button {
                    r.on_hover_text_at_pointer(format!(
                        "Reading {} of {} · {} {unit}\n{hint}",
                        point + 1,
                        samples.len(),
                        samples[point]
                    ));
                }
            } else if let Some((r, hint)) = button {
                r.on_hover_text(hint);
            }
        }
        if !child_hovered {
            response.on_hover_text(description);
        }
    }
}
