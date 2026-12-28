//! The desktop owns layout, focus, hit testing and drawing. Message IDs stay
//! attached to the same controls when sessions are inserted or reordered.
mod canvas;
mod charts;
mod graph;
mod table;
pub(super) mod workflow;
use super::ui::{Link, Metric, Record, Row, Tone, View};
use crate::shared::{
    art,
    theme::{self, Weight},
};
use eframe::egui::{self, Align2, Color32, Rect, RichText, Sense, Stroke, Ui, pos2, vec2};
use std::hash::Hash;

fn card(ui: &Ui, rect: Rect) {
    ui.painter().rect(
        rect,
        12,
        theme::surface(),
        Stroke::new(1., theme::edge()),
        egui::StrokeKind::Inside,
    );
}

#[allow(clippy::too_many_arguments)]
fn text(ui: &Ui, value: &str, x: f32, y: f32, w: f32, size: f32, weight: Weight, color: Color32) {
    let line = theme::one_line(ui, value, theme::font(size, weight), color, w.max(1.));
    ui.painter()
        .galley(pos2(x, y - line.size().y * 0.5), line, color);
}

fn right_text(ui: &Ui, value: &str, x: f32, y: f32, w: f32, color: Color32) {
    let line = theme::one_line(ui, value, theme::mono_medium(11.5), color, w.max(1.));
    ui.painter().galley(
        pos2(x - line.size().x, y - line.size().y * 0.5),
        line,
        color,
    );
}

fn empty(ui: &mut Ui, title: &str, detail: &str) {
    egui::Frame::new()
        .inner_margin(24.)
        .fill(theme::surface())
        .stroke(Stroke::new(1., theme::edge()))
        .corner_radius(12)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.vertical_centered(|ui| {
                ui.spacing_mut().item_spacing.y = 9.;
                let (rect, _) = ui.allocate_exact_size(vec2(116., 42.), Sense::hover());
                for (i, agent) in art::Agent::ALL.iter().enumerate() {
                    agent.tile(
                        ui,
                        Rect::from_center_size(
                            rect.center()
                                + vec2((i as f32 - 1.) * 38., if i == 1 { -4. } else { 2. }),
                            vec2(34., 34.),
                        ),
                        8.,
                        1.,
                    );
                }
                ui.label(
                    RichText::new(title)
                        .font(theme::font(16., Weight::Semibold))
                        .color(theme::title()),
                );
                ui.label(RichText::new(detail).size(13.).color(theme::subtle()));
            });
        });
}

impl Tone {
    fn color(self) -> Color32 {
        match self {
            Self::Normal => theme::title(),
            Self::Live => theme::live(),
            Self::Waiting => theme::wait(),
            Self::Muted => theme::subtle(),
            Self::Violet => theme::violet(),
            Self::Orange => theme::orange(),
            Self::Danger => theme::red(),
            Self::Blue => match theme::shift() {
                theme::Shift::Day => Color32::from_rgb(32, 105, 175),
                theme::Shift::Night => Color32::from_rgb(114, 192, 255),
            },
        }
    }
}

pub fn show<M: Copy + Eq + Hash + std::fmt::Debug>(
    ui: &mut Ui,
    view: &View<M>,
    navigation: &mut super::Controls,
) -> Option<M> {
    let mut event = None;
    let pad = (ui.available_width() * 0.038)
        .clamp(12.0, 40.0)
        .max((ui.available_width() - 1160.) * 0.5);
    // Keep the first heading and navigation fixed while the report scrolls.
    let items = match view {
        View::Column(children) => children.as_slice(),
        _ => std::slice::from_ref(view),
    };
    let mut body = items;
    let mut caption = "";
    let mut stacked = &[][..];
    if let [
        View::Header {
            title,
            caption: detail,
            controls,
        },
        rest @ ..,
    ] = items
    {
        body = rest;
        caption = detail;
        navigation.header(ui, pad.min(125.), |ui| {
            let narrow = ui.available_width() < 620.;
            ui.horizontal_centered(|ui| {
                heading(ui, title);
                if narrow {
                    stacked = controls;
                } else {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        tools(ui, controls, &mut event)
                    });
                }
            });
        });
    }
    egui::ScrollArea::vertical()
        .auto_shrink([false; 2])
        .show(ui, |ui| {
            egui::Frame::new()
                .inner_margin(vec2(pad.min(125.), 6.))
                .show(ui, |ui| {
                    ui.set_max_width(ui.available_width().min(1160.0));
                    ui.visuals_mut().interact_cursor = Some(egui::CursorIcon::PointingHand);
                    ui.spacing_mut().item_spacing.y = 7.;
                    if !stacked.is_empty() {
                        ui.horizontal_wrapped(|ui| tools(ui, stacked, &mut event));
                    }
                    ui.spacing_mut().item_spacing.y = 18.;
                    subtitle(ui, caption);
                    for child in body {
                        draw(ui, child, &mut event);
                    }
                });
        });
    event
}

fn heading(ui: &mut Ui, title: &str) {
    let size = if ui.available_width() < 375. {
        20.
    } else {
        30.
    };
    ui.add(
        egui::Label::new(
            RichText::new(title)
                .font(theme::font(size, Weight::Bold))
                .color(theme::title()),
        )
        .truncate(),
    );
}

fn tools<M: Copy + Eq + Hash + std::fmt::Debug>(
    ui: &mut Ui,
    controls: &[View<M>],
    event: &mut Option<M>,
) {
    ui.spacing_mut().item_spacing = vec2(9., 7.);
    ui.spacing_mut().interact_size.y = 32.;
    for child in controls {
        draw(ui, child, event);
    }
}

fn subtitle(ui: &mut Ui, caption: &str) {
    if !caption.is_empty() {
        ui.label(
            RichText::new(caption)
                .font(theme::font(13., Weight::Regular))
                .color(theme::subtle()),
        );
    }
}

fn draw<M: Copy + Eq + Hash + std::fmt::Debug>(ui: &mut Ui, view: &View<M>, event: &mut Option<M>) {
    match view {
        View::Column(children) => {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 18.0;
                for child in children {
                    draw(ui, child, event);
                }
            });
        }
        View::Canvas(scene) => canvas::show(ui, scene, event),
        View::Grid {
            columns,
            min_width,
            gap,
            items,
        } => {
            let gap = f32::from(*gap);
            let n = (((ui.available_width() + gap) / (f32::from(*min_width).max(1.) + gap))
                as usize)
                .clamp(1, usize::from(*columns).min(items.len()).max(1));
            ui.scope(|ui| {
                ui.spacing_mut().item_spacing = vec2(gap, gap);
                for row in items.chunks(n) {
                    ui.columns(n, |columns| {
                        for (col, item) in columns.iter_mut().zip(row) {
                            draw(col, item, event);
                        }
                    });
                }
            });
        }
        View::Split {
            width,
            breakpoint,
            gap,
            first,
            rest,
        } => {
            let gap = f32::from(*gap);
            let w = f32::from(*width);
            let available = ui.available_width();
            if available < f32::from(*breakpoint).max(w + gap + 1.) {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = gap;
                    draw(ui, first, event);
                    draw(ui, rest, event);
                });
            } else {
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    ui.vertical(|ui| {
                        ui.set_width(w);
                        draw(ui, first, event);
                    });
                    ui.vertical(|ui| {
                        ui.set_width((available - w - gap).max(1.));
                        draw(ui, rest, event);
                    });
                });
            }
        }
        View::Surface {
            inset,
            gap,
            children,
        } => {
            egui::Frame::new()
                .fill(theme::surface())
                .stroke(Stroke::new(1., theme::edge()))
                .corner_radius(13)
                .inner_margin(f32::from(*inset))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.spacing_mut().item_spacing.y = f32::from(*gap);
                    for item in children {
                        draw(ui, item, event);
                    }
                });
        }
        View::Toolbar(children) => {
            let controls = |ui: &mut Ui| {
                ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
                ui.spacing_mut().interact_size.y = 32.0;
                for child in children {
                    draw(ui, child, event);
                }
            };
            if ui.available_width() < 600.0 {
                ui.vertical(controls);
            } else {
                ui.horizontal_wrapped(controls);
            }
        }
        View::Header {
            title,
            caption,
            controls,
        } => {
            heading(ui, title);
            if !controls.is_empty() {
                ui.horizontal_wrapped(|ui| tools(ui, controls, event));
            }
            subtitle(ui, caption);
        }
        View::Section(title) => {
            ui.label(
                RichText::new(title)
                    .font(theme::font(17., Weight::Semibold))
                    .color(theme::title()),
            );
        }
        View::Charts(items) => charts::charts(ui, items),
        View::Gauges(items) => charts::gauges(ui, items),
        View::Breakdown {
            title,
            total,
            parts,
        } => charts::breakdown(ui, title, total, parts),
        View::Empty { title, detail } => empty(ui, title, detail),
        View::Label(text) => {
            ui.label(RichText::new(text).color(theme::subtle()));
        }
        View::Button { label, action } => {
            if ui.push_id(action, |ui| ui.button(label)).inner.clicked() {
                *event = Some(*action);
            }
        }
        View::Choice { selected, options } => {
            egui::Frame::new()
                .fill(theme::surface())
                .stroke(Stroke::new(1., theme::edge()))
                .corner_radius(8)
                .inner_margin(3.)
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 2.;
                        ui.spacing_mut().interact_size.y = 25.;
                        for i in 0..options.len() {
                            let (name, action) =
                                &options[if ui.layout().main_dir == egui::Direction::RightToLeft {
                                    options.len() - 1 - i
                                } else {
                                    i
                                }];
                            if ui
                                .push_id(action, |ui| {
                                    ui.selectable_label(
                                        selected == action,
                                        RichText::new(name).font(theme::font(12., Weight::Medium)),
                                    )
                                })
                                .inner
                                .clicked()
                            {
                                *event = Some(*action);
                            }
                        }
                    });
                });
        }
        View::Tabs {
            selected,
            options,
            aside,
        } => {
            let inline = ui.available_width() >= if options.len() > 2 { 795. } else { 570. };
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(14., 4.);
                for (name, action) in options {
                    let active = action == selected;
                    let ink = if active {
                        theme::title()
                    } else {
                        theme::subtle()
                    };
                    let label = theme::one_line(
                        ui,
                        name,
                        theme::font(14., Weight::Medium),
                        ink,
                        ui.max_rect().width() - 10.,
                    );
                    let size = vec2(label.size().x + 10., 37.);
                    let (_, rect) = ui.allocate_space(size);
                    let response = ui.interact(rect, ui.make_persistent_id(action), Sense::click());
                    if response.clicked() {
                        *event = Some(*action);
                    }
                    response.widget_info(|| {
                        egui::WidgetInfo::selected(
                            egui::Role::Button,
                            ui.is_enabled(),
                            active,
                            name,
                        )
                    });
                    if active || response.has_focus() || response.hovered() {
                        let line = Rect::from_min_size(
                            rect.left_bottom() - vec2(0., 3.),
                            vec2(size.x, 3.),
                        );
                        ui.painter().rect_filled(
                            line,
                            2,
                            if active || response.has_focus() {
                                theme::accent()
                            } else {
                                theme::faint()
                            },
                        );
                    }
                    ui.painter()
                        .galley(rect.center() - label.size() / 2., label, ink);
                }
                if inline && let Some(controls) = aside {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        draw(ui, controls, event)
                    });
                }
            });
            if !inline && let Some(controls) = aside {
                draw(ui, controls, event);
            }
        }
        View::Select {
            key,
            selected,
            options,
        } => {
            let label = options
                .iter()
                .find(|(_, action)| action == selected)
                .map_or("", |(label, _)| label.as_str());
            theme::combo_box(key)
                .selected_text(RichText::new(label).color(theme::title()))
                .width(ui.max_rect().width().min(220.0))
                .truncate()
                .show_ui(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 3.0;
                    for (label, action) in options {
                        if ui.selectable_label(action == selected, label).clicked() {
                            *event = Some(*action);
                        }
                    }
                });
        }
        View::Pair(left, right) => {
            if ui.available_width() >= 690. {
                ui.columns(2, |columns| {
                    draw(&mut columns[0], left, event);
                    draw(&mut columns[1], right, event);
                });
            } else {
                draw(ui, left, event);
                draw(ui, right, event);
            }
        }
        View::Links(items) => links(ui, items, event),
        View::Metrics(metrics) => draw_metrics(ui, metrics, event),
        View::Distribution { label, values } => distribution(ui, label, values),
        View::Table { headers, rows } => table::table(ui, headers, rows, event),
        View::List(rows) => list(ui, rows, event),
    }
}

fn links<M: Copy + Hash + std::fmt::Debug>(ui: &mut Ui, items: &[Link<M>], event: &mut Option<M>) {
    let (_, r) = ui.allocate_space(vec2(ui.available_width(), items.len() as f32 * 82. + 12.));
    card(ui, r);
    for (i, item) in items.iter().enumerate() {
        let row = Rect::from_min_size(
            r.min + vec2(6., 6. + i as f32 * 82.),
            vec2(r.width() - 12., 82.),
        );
        let res = ui.interact(row, ui.make_persistent_id(item.action), Sense::click());
        res.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::Role::Button,
                ui.is_enabled(),
                format!("{} · {} · {}", item.label, item.value, item.note),
            )
        });
        if res.clicked() {
            *event = Some(item.action);
        }
        if res.hovered() || res.has_focus() {
            ui.painter().rect_filled(row, 8, theme::hover());
        }
        let center = row.left_center() + vec2(29., 0.);
        let ink = item.tone.color();
        let tile = Rect::from_center_size(center, vec2(36., 36.));
        ui.painter().rect_filled(tile, 9, ink.gamma_multiply(0.11));
        let icon = if i == 0 {
            art::Icon::FILES
        } else {
            art::Icon::BRANCH
        };
        icon.paint(ui, center, 18., ink);
        let x = row.left() + 60.;
        let right = row.right() - 34.;
        let width = right - x;
        let compact = width < 210.;
        let y = center.y - if item.percent.is_some() { 4. } else { 0. };
        text(
            ui,
            &item.label,
            x,
            y - 10.,
            if compact { width } else { width - 91. },
            14.,
            Weight::Medium,
            theme::title(),
        );
        if !compact {
            right_text(ui, &item.value, right, y - 10., 91., ink);
        }
        text(
            ui,
            if compact { &item.value } else { &item.note },
            x,
            y + 11.,
            width,
            12.,
            Weight::Regular,
            theme::subtle(),
        );
        if let Some(percent) = item.percent {
            let rail = Rect::from_min_size(pos2(x, y + 26.), vec2(width.max(1.), 4.));
            ui.painter().rect_filled(rail, 2, theme::edge());
            let mut fill = rail;
            fill.max.x = fill.left() + rail.width() * percent.min(100) as f32 / 100.;
            if percent > 0 {
                ui.painter().rect_filled(fill, 2, ink);
            }
        }
        art::Icon::OPEN.paint(ui, row.right_center() - vec2(15., 0.), 15., theme::dim());
        if i > 0 {
            ui.painter().hline(
                row.left() + 10. ..=row.right() - 10.,
                row.top(),
                Stroke::new(1., theme::edge()),
            );
        }
    }
}

/// The first metric represents the complete set. The others partition it.
/// All labels remain clickable, including filters whose current count is zero.
fn draw_metrics<M: Copy + Hash + std::fmt::Debug>(
    ui: &mut Ui,
    metrics: &[Metric<M>],
    event: &mut Option<M>,
) {
    let Some(all) = metrics.first() else { return };
    let width = ui.available_width();
    let (_, r) = ui.allocate_space(vec2(width, 176.));
    card(ui, r);
    let p = ui.painter();
    let radius = (width * 0.18).clamp(38., 62.);
    let center = r.left_center() + vec2(radius + 24., 0.);
    let total = all.value.max(1) as f32;
    let mut start = 0.;
    for m in &metrics[1..] {
        let end = start + m.value as f32 / total;
        if end > start {
            let gap = 0.006_f32.min((end - start) * 0.12);
            let n = ((end - start) * 140.).ceil().max(2.) as usize;
            let points = (0..=n)
                .map(|i| {
                    let t = start + gap + (end - start - 2. * gap) * i as f32 / n as f32;
                    let angle = (t - 0.25) * std::f32::consts::TAU;
                    center + vec2(angle.cos(), angle.sin()) * radius
                })
                .collect();
            let ink = m.tone.color();
            p.add(egui::Shape::line(
                points,
                Stroke::new(
                    if m.selected { 14. } else { 10. },
                    if all.selected || m.selected {
                        ink
                    } else {
                        ink.gamma_multiply(0.42)
                    },
                ),
            ));
        }
        start = end;
    }
    p.text(
        center - vec2(0., 5.),
        Align2::CENTER_CENTER,
        all.value,
        theme::font(29., Weight::Semibold),
        theme::title(),
    );
    p.text(
        center + vec2(0., 16.),
        Align2::CENTER_CENTER,
        "sessions",
        theme::font(12., Weight::Regular),
        theme::subtle(),
    );
    let x = center.x + radius + 16.;
    let h = (r.height() - 20.) / metrics.len() as f32;
    for (i, m) in metrics.iter().enumerate() {
        let row = Rect::from_min_size(
            pos2(x, r.top() + 10. + i as f32 * h),
            vec2((r.right() - x - 10.).max(1.), h),
        );
        let res = ui.interact(row, ui.make_persistent_id(m.action), Sense::click());
        res.widget_info(|| {
            egui::WidgetInfo::selected(
                egui::Role::Button,
                ui.is_enabled(),
                m.selected,
                format!("{} {}", m.title, m.value),
            )
        });
        if res.clicked() {
            *event = Some(m.action);
        }
        if res.hovered() || res.has_focus() || m.selected {
            p.rect_filled(
                row.shrink(1.),
                7,
                if res.hovered() || res.has_focus() {
                    theme::hover()
                } else {
                    theme::raised()
                },
            );
        }
        let ink = m.tone.color();
        let y = row.center().y;
        p.circle_filled(pos2(x + 12., y), 3.5, ink);
        text(
            ui,
            &m.title,
            x + 23.,
            y,
            row.width() - 48.,
            13.,
            Weight::Medium,
            if m.selected {
                theme::title()
            } else {
                theme::body()
            },
        );
        right_text(ui, &m.value.to_string(), row.right() - 8., y, 28., ink);
    }
}

fn distribution(ui: &mut Ui, label: &str, values: &[(String, usize)]) {
    let colors = [
        theme::violet(),
        Tone::Blue.color(),
        theme::orange(),
        theme::live(),
        theme::subtle(),
    ];
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(10., 5.);
        ui.label(RichText::new(label).color(theme::dim()).size(13.));
        for (i, (name, count)) in values.iter().enumerate() {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.;
                theme::dot(ui, colors[i % colors.len()]);
                ui.label(RichText::new(name).color(theme::body()).size(13.));
                ui.label(
                    RichText::new(count.to_string())
                        .color(theme::title())
                        .font(theme::mono_medium(12.)),
                );
            });
        }
    });
}

fn list<M: Copy + Hash + std::fmt::Debug>(ui: &mut Ui, rows: &[Row<M>], event: &mut Option<M>) {
    let width = ui.available_width();
    let compact = width < 530.;
    let h = if compact { 78. } else { 58. };
    let head = if compact { 5. } else { 35. };
    let (_, bounds) = ui.allocate_space(vec2(width, head + h * rows.len() as f32 + 5.));
    card(ui, bounds);
    let p = ui.painter();
    let x = bounds.left() + 16.;
    let status_x = bounds.right() - 165.;
    let time_x = status_x - 158.;
    if !compact {
        for (label, x) in [
            ("SESSION", x),
            ("ACTIVITY  ·  5 MIN", time_x),
            ("STATUS", status_x),
        ] {
            p.text(
                pos2(x, bounds.top() + 19.),
                Align2::LEFT_CENTER,
                label,
                theme::mono_medium(11.),
                theme::dim(),
            );
        }
    }
    for (i, item) in rows.iter().enumerate() {
        let row = Rect::from_min_size(
            pos2(bounds.left() + 5., bounds.top() + head + i as f32 * h),
            vec2(width - 10., h),
        );
        let res = ui.interact(row, ui.make_persistent_id(item.action), Sense::click());
        if res.clicked() {
            *event = Some(item.action);
        }
        if res.gained_focus() {
            res.scroll_to_me(None);
        }
        if !ui.is_rect_visible(row) {
            continue;
        }
        let desc = format!("{} · {} · {}", item.title, item.detail, item.status);
        res.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), &desc));
        if res.hovered() || res.has_focus() {
            p.rect_filled(row, 7, theme::hover());
        }
        if i > 0 || !compact {
            p.hline(
                x..=bounds.right() - 16.,
                row.top(),
                Stroke::new(1., theme::fine()),
            );
        }
        let y = if compact {
            row.top() + 23.
        } else {
            row.center().y
        };
        let indent = (item.depth as f32 * 22.).min(width * 0.17);
        if indent > 0. {
            let elbow = pos2(x + indent - 8., y);
            p.line_segment(
                [pos2(elbow.x, row.top()), elbow],
                Stroke::new(1., theme::faint()),
            );
            p.line_segment(
                [elbow, elbow + vec2(6., 0.)],
                Stroke::new(1., theme::faint()),
            );
        }
        let avatar = Rect::from_center_size(pos2(x + indent + 16., y), vec2(32., 32.));
        p.rect_filled(avatar, 8, theme::raised());
        art::Agent::of(item.id).tile(ui, avatar, 8., 0.82);
        let tx = x + indent + 43.;
        let w = if compact {
            row.right() - tx - 10.
        } else {
            time_x - tx - 10.
        };
        text(
            ui,
            &item.title,
            tx,
            y - 8.,
            w,
            14.,
            Weight::Medium,
            theme::title(),
        );
        text(
            ui,
            &item.detail,
            tx,
            y + 10.,
            w,
            12.,
            Weight::Regular,
            theme::subtle(),
        );
        let at = if compact {
            pos2(x, row.bottom() - 19.)
        } else {
            pos2(status_x, y)
        };
        table::badge(
            ui,
            Rect::from_center_size(at + vec2(68., 0.), vec2(136., 25.)),
            &item.status,
            item.tone,
        );
        let mut hover = None;
        if !compact || width > 290. {
            let start = if compact {
                bounds.right() - 144.
            } else {
                time_x
            };
            let cy = if compact { at.y } else { y };
            let pointer = res.hover_pos();
            for k in 0..30 {
                let age = 29 - k;
                let tone = item.activity.iter().rev().nth(age).copied().flatten();
                let ink = tone.map_or(theme::edge(), Tone::color);
                let height = if tone.is_none() { 4. } else { 15. };
                let rect =
                    Rect::from_center_size(pos2(start + 2. + k as f32 * 4.3, cy), vec2(3., height));
                p.rect_filled(rect, 1, ink);
                if pointer.is_some_and(|pos| rect.expand2(vec2(1., 5.)).contains(pos)) {
                    let label = match tone {
                        Some(Tone::Live) => "Working",
                        Some(Tone::Waiting) => "Waiting",
                        Some(_) => "Other",
                        None => "No sample",
                    };
                    hover = Some(format!("{}s ago · {label}", age * 10));
                }
            }
        }
        res.on_hover_text(hover.unwrap_or(desc));
    }
}
