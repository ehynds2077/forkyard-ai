//! Small diagrams for Settings, using the same surfaces as the actual sidebars.
use super::{agents, looks, style};
use crate::{settings::view::SidebarAppearance, shared::theme};
use eframe::egui::{self, Align2, FontId, Rect, Response, Stroke, StrokeKind, Ui, vec2};

impl SidebarAppearance {
    pub fn choice(self, ui: &mut Ui, width: f32, selected: bool) -> Response {
        let (rect, response) = ui.allocate_exact_size(vec2(width, 78.0), egui::Sense::click());
        let hot = response.hovered() || response.has_focus();
        let (fill, line) = if selected {
            (theme::ACCENT_BG, theme::ACCENT)
        } else if hot {
            (theme::HOVER, theme::MUTED)
        } else {
            (theme::SURFACE, theme::BORDER)
        };
        let painter = ui.painter();
        painter.rect(
            rect,
            8,
            fill,
            Stroke::new(if selected { 1.5 } else { 1.0 }, line),
            StrokeKind::Inside,
        );
        let sample = Rect::from_min_size(rect.min + vec2(6.0, 6.0), vec2(width - 12.0, 44.0));
        self.miniature(ui, sample);
        painter.text(
            rect.center_bottom() - vec2(0.0, 14.0),
            Align2::CENTER_CENTER,
            self.label(),
            FontId::proportional(13.0),
            if selected { theme::ACCENT } else { theme::TEXT },
        );
        response.widget_info(|| {
            egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), selected, self.label())
        });
        response
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(match self {
                Self::Classic => "Original sidebar with disclosure arrows",
                Self::Navy => "Open and close projects with colored folders",
                Self::Outline => "All projects in one list. Click a folder to see its sessions.",
                Self::Focus => {
                    "One project at a time. Use the project switcher to change projects."
                }
                Self::Current => "Blue gradient, plain Agency title and pixel agents below",
                Self::AgentMark => "Blue gradient, sunglasses logo and pixel agents below",
            })
    }

    fn miniature(self, ui: &Ui, rect: Rect) {
        let painter = ui.painter();
        painter.rect_filled(rect, 5, self.frame().fill);
        let block = |x, y, width, height, fill| {
            painter.rect_filled(
                Rect::from_min_size(rect.min + vec2(x, y), vec2(width, height)),
                2,
                fill,
            );
        };
        let w = rect.width();
        let muted = self.muted();
        let left = 7.0;
        let mut top = 18.0;
        match self {
            Self::Current | Self::AgentMark => return agents::miniature(ui, rect, self),
            Self::Classic | Self::Navy => {
                block(
                    left,
                    6.0,
                    w - 14.0,
                    8.0,
                    if self == Self::Navy {
                        style::SELECTED
                    } else {
                        theme::BORDER
                    },
                );
                block(left + 4.0, 9.0, w * 0.34, 2.0, theme::TEXT);
            }
            Self::Outline => {
                block(left, 5.0, w - 14.0, 7.0, looks::hover(self));
                block(left + 4.0, 8.0, w * 0.32, 2.0, muted);
                block(left + 3.0, 23.0, w - 19.0, 7.0, looks::selected(self));
            }
            Self::Focus => {
                block(left, 6.0, w * 0.35, 4.0, theme::TEXT);
                block(left, 35.0, w * 0.53, 5.0, looks::hover(self));
                top = 14.0;
            }
        }
        for (offset, length) in [(0.0, 0.62), (7.0, 0.75), (14.0, 0.46)] {
            let inset = if offset == 0.0 { 0.0 } else { 7.0 };
            block(
                left + inset,
                top + offset,
                (w - left - 14.0) * length,
                3.0,
                muted,
            );
        }
    }
}
