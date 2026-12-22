//! The pictures Settings shows for each look: a small window in the shift's
//! own colours, and a small project tree.
use super::view::ProjectTree;
use crate::shared::theme::{self, Shift, Weight};
use eframe::egui::{self, Align2, Rect, Response, Stroke, StrokeKind, Ui, pos2, vec2};

/// A tile with a picture and a name under it. The chosen one is outlined.
fn choice(
    ui: &mut Ui,
    width: f32,
    selected: bool,
    label: &str,
    hint: &str,
    picture: impl FnOnce(&Ui, Rect),
) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(width, 92.0), egui::Sense::click());
    let hot = response.hovered() || response.has_focus();
    let (fill, line) = if selected {
        (theme::select(), theme::yellow())
    } else if hot {
        (theme::hover(), theme::dim())
    } else {
        (theme::surface(), theme::edge())
    };
    ui.painter().rect(
        rect,
        8,
        fill,
        Stroke::new(if selected { 1.5 } else { 1.0 }, line),
        StrokeKind::Inside,
    );
    picture(
        ui,
        Rect::from_min_size(rect.min + vec2(7.0, 7.0), vec2(width - 14.0, 54.0)),
    );
    ui.painter().text(
        rect.center_bottom() - vec2(0.0, 15.0),
        Align2::CENTER_CENTER,
        label,
        theme::font(13.0, Weight::Medium),
        if selected {
            theme::accent()
        } else {
            theme::title()
        },
    );
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), selected, label)
    });
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(hint)
}

impl Shift {
    pub fn choice(self, ui: &mut Ui, width: f32, selected: bool) -> Response {
        choice(
            ui,
            width,
            selected,
            self.label(),
            self.description(),
            |ui, rect| {
                let p = self.palette();
                let painter = ui.painter();
                painter.rect(
                    rect,
                    5,
                    p.canvas,
                    Stroke::new(1.0, p.edge),
                    StrokeKind::Inside,
                );
                let side = Rect::from_min_size(rect.min, vec2(rect.width() * 0.3, rect.height()));
                painter.rect_filled(
                    side,
                    egui::CornerRadius {
                        nw: 5,
                        sw: 5,
                        ..Default::default()
                    },
                    p.sidebar,
                );
                let bar = |x: f32, y: f32, w: f32, h: f32, fill| {
                    painter.rect_filled(
                        Rect::from_min_size(rect.min + vec2(x, y), vec2(w, h)),
                        1.5,
                        fill,
                    );
                };
                let s = side.width();
                bar(5.0, 7.0, s - 10.0, 7.0, p.select);
                bar(8.0, 9.5, s * 0.4, 2.0, p.accent);
                for (y, w) in [(19.0, 0.55), (26.0, 0.7), (33.0, 0.45)] {
                    bar(8.0, y, (s - 16.0) * w, 2.0, p.subtle);
                }
                let x = s + 8.0;
                let w = rect.width() - x - 8.0;
                bar(x, 8.0, w * 0.32, 3.5, p.title);
                bar(x + w - 16.0, 6.5, 16.0, 6.5, p.yellow);
                bar(x, 18.0, w, 12.0, p.inset);
                for y in [36.0, 42.0, 48.0] {
                    bar(x, y, w, 1.0, p.fine);
                    bar(x, y - 3.5, w * 0.45, 2.0, p.body);
                }
            },
        )
    }
}

impl ProjectTree {
    pub fn choice(self, ui: &mut Ui, width: f32, selected: bool) -> Response {
        choice(
            ui,
            width,
            selected,
            self.label(),
            self.description(),
            |ui, rect| {
                let painter = ui.painter();
                painter.rect(
                    rect,
                    5,
                    theme::sidebar(),
                    Stroke::new(1.0, theme::edge()),
                    StrokeKind::Inside,
                );
                let ink = theme::subtle();
                let stroke = Stroke::new(1.2, ink);
                let mark = |center: egui::Pos2, open: bool| match self {
                    Self::Classic => {
                        let points = if open {
                            [vec2(-3.0, -1.5), vec2(3.0, -1.5), vec2(0.0, 2.5)]
                        } else {
                            [vec2(-1.5, -3.0), vec2(2.5, 0.0), vec2(-1.5, 3.0)]
                        };
                        painter.add(egui::Shape::convex_polygon(
                            points.map(|p| center + p).to_vec(),
                            ink,
                            Stroke::NONE,
                        ));
                    }
                    Self::Refined => {
                        let body = Rect::from_center_size(center + vec2(0.0, 0.5), vec2(9.0, 6.0));
                        painter.rect_stroke(body, 1.0, stroke, StrokeKind::Middle);
                        painter.line_segment(
                            [
                                body.left_top() - vec2(0.0, 1.5),
                                body.left_top() + vec2(3.5, -1.5),
                            ],
                            stroke,
                        );
                    }
                };
                let x = rect.left() + 13.0;
                let line = |y: f32, indent: f32, w: f32, fill| {
                    painter.rect_filled(
                        Rect::from_min_size(
                            pos2(x + 9.0 + indent, rect.top() + y - 1.0),
                            vec2((rect.width() - 40.0) * w, 2.0),
                        ),
                        1.0,
                        fill,
                    );
                };
                mark(pos2(x, rect.top() + 11.0), true);
                line(11.0, 0.0, 0.5, theme::title());
                painter.vline(
                    x,
                    rect.top() + 18.0..=rect.top() + 34.0,
                    Stroke::new(1.0, theme::edge()),
                );
                line(22.0, 4.0, 0.7, ink);
                line(30.0, 4.0, 0.45, ink);
                mark(pos2(x, rect.top() + 43.0), false);
                line(43.0, 0.0, 0.6, theme::title());
            },
        )
    }
}
