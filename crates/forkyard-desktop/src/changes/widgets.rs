//! Painted icons and small controls shared by the review's toolbar, tree and file headers.
//!
//! The painted ones take the tab's zoom as `z`.
use super::zoom;
use crate::shared::theme;
use eframe::egui::{self, Color32, Pos2, Stroke, pos2, vec2};

const FOLDER: Color32 = Color32::from_rgb(116, 138, 178);
/// The size of an icon button before the zoom.
pub(super) const ICON: egui::Vec2 = vec2(26.0, 24.0);

pub(super) fn chevron(painter: &egui::Painter, center: Pos2, open: bool, color: Color32, z: f32) {
    let (across, along) = (3.5 * z, 1.75 * z);
    let points = if open {
        [
            vec2(-across, -along),
            vec2(0.0, along),
            vec2(across, -along),
        ]
    } else {
        [
            vec2(-along, -across),
            vec2(along, 0.0),
            vec2(-along, across),
        ]
    };
    painter.line(
        points.iter().map(|offset| center + *offset).collect(),
        Stroke::new(1.5 * z, color),
    );
}

pub(super) fn folder(painter: &egui::Painter, center: Pos2, z: f32) {
    let origin = center - vec2(7.0, 5.5) * z;
    painter.rect_filled(
        egui::Rect::from_min_size(origin, vec2(6.5, 4.0) * z),
        1.5,
        FOLDER,
    );
    painter.rect_filled(
        egui::Rect::from_min_size(origin + vec2(0.0, 2.0) * z, vec2(14.0, 9.0) * z),
        1.5,
        FOLDER,
    );
}

/// A square holding the sign of a file's change, as Git reports its status.
pub(super) fn status(painter: &egui::Painter, center: Pos2, code: char, z: f32) {
    let color = status_color(code);
    let stroke = Stroke::new(1.3 * z, color);
    painter.rect_stroke(
        egui::Rect::from_center_size(center, vec2(13.0, 13.0) * z),
        3,
        Stroke::new(1.0, color.gamma_multiply(0.75)),
        egui::StrokeKind::Inside,
    );
    let arm = 3.0 * z;
    let across = [center - vec2(arm, 0.0), center + vec2(arm, 0.0)];
    match code {
        'A' | '?' => {
            painter.line_segment(across, stroke);
            painter.line_segment([center - vec2(0.0, arm), center + vec2(0.0, arm)], stroke);
        }
        'D' => {
            painter.line_segment(across, stroke);
        }
        'R' | 'C' => {
            painter.line_segment(across, stroke);
            painter.line(
                vec![
                    center + vec2(0.8, -2.4) * z,
                    center + vec2(3.2, 0.0) * z,
                    center + vec2(0.8, 2.4) * z,
                ],
                stroke,
            );
        }
        _ => {
            painter.circle_filled(center, 2.0 * z, color);
        }
    }
}

pub(super) fn status_label(code: char) -> &'static str {
    match code {
        'A' => "Added",
        'D' => "Deleted",
        'M' => "Modified",
        'R' => "Renamed",
        'C' => "Copied",
        'T' => "Type changed",
        'U' => "Unmerged",
        '?' => "Untracked",
        _ => "Changed",
    }
}

pub(super) fn status_color(code: char) -> Color32 {
    match code {
        'A' | '?' => theme::live(),
        'D' => theme::red(),
        'R' | 'C' => theme::accent(),
        'U' => theme::orange(),
        _ => theme::wait(),
    }
}

fn copy(painter: &egui::Painter, center: Pos2, color: Color32, z: f32) {
    let stroke = Stroke::new(1.2 * z, color);
    let sheet = vec2(8.0, 9.0) * z;
    painter.rect_stroke(
        egui::Rect::from_min_size(center - vec2(5.5, 6.0) * z, sheet),
        2,
        stroke,
        egui::StrokeKind::Middle,
    );
    let front = egui::Rect::from_min_size(center - vec2(2.5, 3.0) * z, sheet);
    painter.rect_filled(front, 2, theme::surface());
    painter.rect_stroke(front, 2, stroke, egui::StrokeKind::Middle);
}

fn refresh(painter: &egui::Painter, center: Pos2, color: Color32, z: f32) {
    let radius = 5.0 * z;
    let point = |angle: f32| center + vec2(angle.cos(), angle.sin()) * radius;
    let (from, to) = (-0.25 * std::f32::consts::PI, 1.35 * std::f32::consts::PI);
    let arc = (0..=24)
        .map(|step| point(from + (to - from) * step as f32 / 24.0))
        .collect();
    painter.line(arc, Stroke::new(1.4 * z, color));
    let tip = point(from);
    painter.add(egui::Shape::convex_polygon(
        vec![
            tip + vec2(1.4, -3.6) * z,
            tip + vec2(1.6, 1.4) * z,
            tip + vec2(-3.4, 0.6) * z,
        ],
        color,
        Stroke::NONE,
    ));
}

fn sidebar(painter: &egui::Painter, center: Pos2, color: Color32, z: f32) {
    let stroke = Stroke::new(1.2 * z, color);
    let rect = egui::Rect::from_center_size(center, vec2(14.0, 11.0) * z);
    painter.rect_stroke(rect, 2, stroke, egui::StrokeKind::Middle);
    painter.vline(rect.left() + 5.0 * z, rect.y_range(), stroke);
}

/// Three dots for a menu of further actions.
fn more(painter: &egui::Painter, center: Pos2, color: Color32, z: f32) {
    for x in [-4.5, 0.0, 4.5] {
        painter.circle_filled(center + vec2(x, 0.0) * z, 1.3 * z, color);
    }
}

#[derive(Clone, Copy)]
pub(super) enum Icon {
    Copy,
    Refresh,
    Sidebar,
    More,
}

impl Icon {
    fn paint(self, painter: &egui::Painter, center: Pos2, color: Color32, z: f32) {
        match self {
            Self::Copy => copy(painter, center, color, z),
            Self::Refresh => refresh(painter, center, color, z),
            Self::Sidebar => sidebar(painter, center, color, z),
            Self::More => more(painter, center, color, z),
        }
    }

    /// A borderless button holding the icon. `active` keeps it lit.
    pub fn button(self, active: bool) -> impl egui::Widget {
        move |ui: &mut egui::Ui| {
            let z = zoom(ui.ctx());
            let (rect, response) = ui.allocate_exact_size(ICON * z, egui::Sense::click());
            if ui.is_rect_visible(rect) {
                let enabled = ui.is_enabled();
                let lit = enabled && (response.hovered() || active);
                if lit {
                    let fill = if response.hovered() {
                        theme::hover()
                    } else {
                        theme::surface()
                    };
                    ui.painter().rect_filled(rect, 6, fill);
                }
                let color = if !enabled {
                    theme::edge()
                } else if lit {
                    theme::title()
                } else {
                    theme::subtle()
                };
                self.paint(ui.painter(), rect.center(), color, z);
            }
            response
        }
    }
}

/// Buttons joined into one control, of which one is chosen. Returns whether the choice changed.
pub(super) fn segmented<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    id: &str,
    value: &mut T,
    options: &[(T, &str, &str)],
) -> bool {
    let z = zoom(ui.ctx());
    let font = egui::FontId::proportional(12.0 * z);
    let galleys: Vec<_> = options
        .iter()
        .map(|(option, label, _)| {
            let color = if option == value {
                theme::title()
            } else {
                theme::subtle()
            };
            ui.painter()
                .layout_no_wrap((*label).to_owned(), font.clone(), color)
        })
        .collect();
    let widths: Vec<f32> = galleys.iter().map(|g| g.size().x + 20.0 * z).collect();
    let (rect, _) = ui.allocate_exact_size(
        vec2(widths.iter().sum::<f32>() + 2.0, (26.0 * z).round()),
        egui::Sense::hover(),
    );
    ui.painter().rect_filled(rect, 7, theme::inset());
    ui.painter().rect_stroke(
        rect,
        7,
        Stroke::new(1.0, theme::edge()),
        egui::StrokeKind::Inside,
    );
    let mut changed = false;
    let mut left = rect.left() + 1.0;
    for (((option, label, hint), galley), width) in options.iter().zip(galleys).zip(widths) {
        let segment = egui::Rect::from_min_max(
            pos2(left, rect.top() + 1.0),
            pos2(left + width, rect.bottom() - 1.0),
        );
        left += width;
        let response = ui
            .interact(
                segment,
                ui.scope_id().with((id, *label)),
                egui::Sense::click(),
            )
            .on_hover_text(*hint);
        let selected = option == value;
        response.widget_info(|| {
            egui::WidgetInfo::selected(egui::Role::RadioButton, true, selected, *label)
        });
        if selected {
            ui.painter()
                .rect_filled(segment.shrink(1.0), 5, theme::hover());
        } else if response.hovered() {
            ui.painter()
                .rect_filled(segment.shrink(1.0), 5, theme::surface());
        }
        ui.painter().galley(
            segment.center() - galley.size() / 2.0,
            galley,
            theme::title(),
        );
        if response.clicked() && !selected {
            *value = *option;
            changed = true;
        }
    }
    changed
}

/// Added and deleted line counts, then five squares showing their proportion.
pub(super) fn diffstat(ui: &mut egui::Ui, added: u64, deleted: u64, squares: bool) {
    // Read left to right in a row that is filled from its right edge too.
    if ui.layout().main_dir() == egui::Direction::RightToLeft {
        if squares {
            diffstat_squares(ui, added, deleted);
        }
        diffstat_counts(ui, added, deleted);
    } else {
        diffstat_counts(ui, added, deleted);
        if squares {
            diffstat_squares(ui, added, deleted);
        }
    }
}

fn diffstat_counts(ui: &mut egui::Ui, added: u64, deleted: u64) {
    let z = zoom(ui.ctx());
    let font = egui::FontId::proportional(12.0 * z);
    let mut job = egui::text::LayoutJob::default();
    job.append(
        &format!("+{added}"),
        0.0,
        egui::TextFormat::simple(font.clone(), theme::live()),
    );
    job.append(
        &format!("−{deleted}"),
        6.0 * z,
        egui::TextFormat::simple(font, theme::red()),
    );
    ui.add(egui::Label::new(job).selectable(false));
}

fn diffstat_squares(ui: &mut egui::Ui, added: u64, deleted: u64) {
    let total = added + deleted;
    let green = if total <= 5 {
        added
    } else {
        // Keep one square for the smaller side however lopsided the change is.
        ((added * 5 + total / 2) / total).clamp(added.min(1), 5 - deleted.min(1))
    };
    let red = if total <= 5 { deleted } else { 5 - green };
    // Whole points, so that the five squares stay alike.
    let side = (8.0 * zoom(ui.ctx())).round();
    let (rect, _) =
        ui.allocate_exact_size(vec2(5.0 * (side + 1.0) - 1.0, side), egui::Sense::hover());
    for index in 0..5 {
        let color = if index < green {
            Color32::from_rgb(63, 185, 80)
        } else if index < green + red {
            Color32::from_rgb(218, 80, 80)
        } else {
            theme::edge()
        };
        ui.painter().rect_filled(
            egui::Rect::from_min_size(
                pos2(rect.left() + index as f32 * (side + 1.0), rect.top()),
                vec2(side, side),
            ),
            1.5,
            color,
        );
    }
}
