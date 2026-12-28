//! A clipped, retained display list. Everything interactive, including the
//! camera, belongs to the host. Extensions supply geometry and typed actions.
use super::super::ui::{Face, Layer, Pos, Scene};
use super::*;

fn camera(ui: &mut Ui, area: Rect, id: egui::Id) -> (f32, egui::Vec2) {
    let response = ui.interact(area, id, Sense::click_and_drag());
    let (mut scale, mut offset) = ui
        .data(|d| d.get_temp::<(f32, egui::Vec2)>(id))
        .unwrap_or((1., egui::Vec2::ZERO));
    if let Some(cursor) = response.hover_pos() {
        let zoom = ui.input(|i| i.zoom_delta());
        let next = (scale * zoom).clamp(1., 8.);
        offset += (cursor - area.min - offset) * (1. - next / scale);
        scale = next;
    }
    offset += response.drag_delta();
    offset = offset.clamp(area.size() * (1. - scale), egui::Vec2::ZERO);
    if response.double_clicked() {
        scale = 1.;
        offset = egui::Vec2::ZERO;
    }
    ui.data_mut(|d| d.insert_temp(id, (scale, offset)));
    (scale, offset)
}

pub(super) fn show<M: Copy>(ui: &mut Ui, scene: &Scene<M>, event: &mut Option<M>) {
    let (_, area) = ui.allocate_space(vec2(ui.available_width(), f32::from(scene.height)));
    let id = ui.make_persistent_id(("scene", &scene.key));
    let (scale, offset) = if scene.navigable {
        camera(ui, area, id)
    } else {
        (1., egui::Vec2::ZERO)
    };
    let point = |pos: &Pos| {
        area.min
            + offset
            + vec2(
                area.width() * f32::from(pos.0) / 1000. + f32::from(pos.1),
                f32::from(pos.2),
            ) * scale
    };
    let bounds = |from: &Pos, to: &Pos| Rect::from_two_pos(point(from), point(to));
    let p = ui.painter_at(area);
    for (index, layer) in scene.layers.iter().enumerate() {
        let key = id.with(index);
        match layer {
            Layer::Rect {
                from,
                to,
                radius,
                tone,
                opacity,
            } => {
                p.rect_filled(
                    bounds(from, to),
                    f32::from(*radius) * scale,
                    tone.color().gamma_multiply(f32::from(*opacity) / 255.),
                );
            }
            Layer::Circle {
                center,
                radius,
                tone,
                opacity,
            } => {
                p.circle_filled(
                    point(center),
                    f32::from(*radius) * scale,
                    tone.color().gamma_multiply(f32::from(*opacity) / 255.),
                );
            }
            Layer::Path {
                points,
                width,
                tone,
                closed,
            } if points.len() > 1 => {
                let vertices = points.iter().map(point).collect();
                let stroke = Stroke::new(f32::from(*width) * scale, tone.color());
                p.add(if *closed {
                    egui::Shape::closed_line(vertices, stroke)
                } else {
                    egui::Shape::line(vertices, stroke)
                });
            }
            Layer::Path { .. } => {}
            Layer::Text {
                from,
                to,
                value,
                suffix,
                face,
                size,
                tone,
                right,
            } => {
                let rect = bounds(from, to);
                let size = f32::from(*size).clamp(1., 128.) * scale;
                let font = match face {
                    Face::Body => theme::font(size, Weight::Regular),
                    Face::Strong => theme::font(size, Weight::Semibold),
                    Face::Number => theme::font(size, Weight::Bold),
                    Face::Mono => theme::mono_medium(size),
                };
                let tail = suffix.as_ref().map(|s| {
                    theme::one_line(
                        ui,
                        s,
                        theme::font((size * 0.46).max(10.), Weight::Medium),
                        theme::subtle(),
                        (rect.width() * 0.4).max(1.),
                    )
                });
                let trailing = tail.as_ref().map_or(0., |t| t.size().x + 6. * scale);
                let line = theme::one_line(
                    ui,
                    value,
                    font,
                    tone.color(),
                    (rect.width() - trailing).max(1.),
                );
                let x = if *right {
                    rect.right() - line.size().x - trailing
                } else {
                    rect.left()
                };
                if let Some(tail) = tail {
                    let y = rect.center().y + size * 0.16 - tail.size().y / 2.;
                    p.galley(
                        pos2(x + line.size().x + 6. * scale, y),
                        tail,
                        theme::subtle(),
                    );
                }
                p.galley(
                    pos2(x, rect.center().y - line.size().y / 2.),
                    line,
                    tone.color(),
                );
            }
            Layer::Meter {
                from,
                to,
                value,
                tone,
                spacing,
            } => {
                let target = f32::from((*value).min(10000)) / 10000.;
                let level = ui.ctx().animate_value_with_time(key, target, 0.22);
                let area = bounds(from, to);
                let ink = tone.color();
                if *spacing == 0 {
                    p.rect_filled(area, area.height() / 2., theme::edge());
                    let mut fill = area;
                    fill.set_width(area.width() * level);
                    if level > 0. {
                        p.rect_filled(fill, fill.height() / 2., ink);
                    }
                } else {
                    let count = (area.width() / (f32::from(*spacing) * scale))
                        .round()
                        .clamp(1., 256.) as usize;
                    let step = area.width() / count as f32;
                    for i in 0..count {
                        let rect = Rect::from_min_size(
                            pos2(area.left() + i as f32 * step, area.top()),
                            vec2(step * 0.72, area.height()),
                        );
                        let fill = (level * count as f32 - i as f32).clamp(0., 1.);
                        p.rect_filled(rect, 1.2 * scale, theme::edge());
                        if fill > 0. {
                            let brightness =
                                0.54 + 0.46 * (i + 1) as f32 / (count as f32 * level).max(1.);
                            let mut bar = rect;
                            bar.set_width(bar.width() * fill);
                            p.rect_filled(bar, 1.2 * scale, ink.gamma_multiply(brightness.min(1.)));
                        }
                    }
                }
            }
            Layer::Region {
                from,
                to,
                label,
                action,
            } => {
                let rect = bounds(from, to).intersect(area);
                if !rect.is_positive() {
                    continue;
                }
                let response = ui.interact(
                    rect,
                    key,
                    if action.is_some() {
                        Sense::click()
                    } else {
                        Sense::hover()
                    },
                );
                response.widget_info(|| {
                    egui::WidgetInfo::labeled(
                        if action.is_some() {
                            egui::Role::Button
                        } else {
                            egui::Role::Label
                        },
                        ui.is_enabled(),
                        label,
                    )
                });
                if let Some(action) = action {
                    let active = response.hovered() || response.has_focus();
                    let opacity = ui
                        .ctx()
                        .animate_bool_with_time(key.with("hover"), active, 0.12);
                    if opacity > 0. {
                        p.rect_filled(rect, 8, theme::title().gamma_multiply(0.055 * opacity));
                    }
                    if response.has_focus() {
                        p.rect_stroke(
                            rect,
                            8,
                            Stroke::new(1., theme::accent()),
                            egui::StrokeKind::Inside,
                        );
                    }
                    if response.gained_focus() {
                        response.scroll_to_me(None);
                    }
                    if response.clicked() {
                        *event = Some(*action);
                    }
                }
                if action.is_none() && response.hovered() {
                    p.rect_filled(rect, 3, theme::accent().gamma_multiply(0.09));
                    p.vline(
                        rect.center().x,
                        rect.y_range(),
                        Stroke::new(1., theme::accent()),
                    );
                    response.on_hover_text_at_pointer(label);
                } else {
                    response.on_hover_text(label);
                }
            }
        }
    }
}
