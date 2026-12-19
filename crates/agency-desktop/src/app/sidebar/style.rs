//! Visuals local to the workspace sidebar. Menus and other panels keep the app theme.
use super::{agents, looks, model};
use crate::{
    settings::view::{SidebarAppearance, SidebarItem},
    shared::theme,
};
use eframe::egui::{
    self, Color32, Pos2, Rect, Response, Stroke, StrokeKind, Ui,
    collapsing_header::CollapsingState, pos2, vec2,
};

pub(super) const NAVY: Color32 = Color32::from_rgb(16, 28, 50);
const LINE: Color32 = Color32::from_rgb(43, 61, 89);
pub(super) const HOVER: Color32 = Color32::from_rgb(33, 52, 82);
pub(super) const SELECTED: Color32 = Color32::from_rgb(35, 68, 116);
const RIM: Color32 = Color32::from_rgb(62, 102, 160);
pub const SECONDARY: Color32 = Color32::from_rgb(188, 204, 229);
pub const MUTED: Color32 = Color32::from_rgb(145, 167, 201);
pub const COMPACT_WIDTH: f32 = 210.0;

pub fn title_left(width: f32) -> f32 {
    if width < COMPACT_WIDTH { 32.0 } else { 38.0 }
}

impl SidebarAppearance {
    pub fn frame(self) -> egui::Frame {
        let (fill, inset) = match self {
            Self::Classic => (theme::SIDEBAR, 16),
            Self::Navy => (NAVY, 12),
            Self::Outline => (looks::OUTLINE, 12),
            Self::Focus => (looks::FOCUS, 14),
            Self::Current | Self::AgentMark => return egui::Frame::new().fill(agents::TOP),
        };
        egui::Frame::new()
            .fill(fill)
            .inner_margin(egui::Margin::symmetric(inset, 12))
    }

    pub fn muted(self) -> Color32 {
        match self {
            Self::Classic => theme::MUTED,
            Self::Navy => MUTED,
            Self::Outline => Color32::from_rgb(152, 165, 183),
            Self::Focus => Color32::from_rgb(161, 161, 163),
            Self::Current | Self::AgentMark => Color32::from_rgb(152, 165, 186),
        }
    }

    pub fn apply(self, ui: &mut Ui) {
        if self == Self::Classic {
            return;
        }
        if self.is_new() {
            looks::apply(self, ui);
            return;
        }
        let spacing = ui.spacing_mut();
        spacing.item_spacing = vec2(4.0, 4.0);
        spacing.button_padding = vec2(6.0, 4.0);
        spacing.interact_size.y = 28.0;
        spacing.indent = 28.0;
        let visuals = ui.visuals_mut();
        visuals.interact_cursor = Some(egui::CursorIcon::PointingHand);
        visuals.selection.bg_fill = SELECTED;
        visuals.selection.stroke = Stroke::new(1.0, theme::TEXT);
        visuals.widgets.inactive.bg_stroke = Stroke::NONE;
        visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, LINE);
        visuals.widgets.hovered.weak_bg_fill = HOVER;
        visuals.widgets.hovered.bg_stroke = Stroke::NONE;
        visuals.widgets.active.weak_bg_fill = SELECTED;
        visuals.widgets.active.bg_stroke = Stroke::NONE;
    }

    pub(super) fn is_new(self) -> bool {
        !matches!(self, Self::Classic | Self::Navy)
    }

    pub fn project_list(self, ui: &mut Ui) {
        let spacing = ui.spacing_mut();
        spacing.item_spacing.y = 2.0;
        match self {
            Self::Classic => {
                spacing.button_padding = vec2(8.0, 3.0);
                spacing.interact_size.y = 24.0;
            }
            Self::Outline | Self::Focus | Self::Current | Self::AgentMark => {
                spacing.item_spacing.y = 1.0;
                if self.has_agents() {
                    spacing.interact_size.y = 30.;
                }
                ui.visuals_mut().indent_has_left_vline = false;
            }
            Self::Navy => {
                spacing.button_padding = vec2(6.0, 3.0);
                // Draw the guide behind the nested expand buttons.
                ui.visuals_mut().indent_has_left_vline = false;
            }
        }
    }

    pub fn selection(self, ui: &Ui, selected: bool) {
        if selected && self == Self::Navy {
            ui.painter()
                .rect_filled(ui.available_rect_before_wrap(), 7, SELECTED);
        }
    }

    pub fn tab(self, ui: &mut Ui, item: SidebarItem, selected: bool) -> Response {
        if self == Self::Classic {
            ui.add_space(2.0);
            return ui.add_sized(
                [ui.available_width(), 30.0],
                egui::Button::new(item.label())
                    .right_text("")
                    .selected(selected),
            );
        }
        let response = nav_row(ui, Nav::Tab(item), selected);
        response.widget_info(|| {
            egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), selected, item.label())
        });
        ui.painter().text(
            response.rect.left_center() + vec2(title_left(response.rect.width()), 0.0),
            egui::Align2::LEFT_CENTER,
            item.label(),
            egui::FontId::proportional(14.0),
            if selected || response.hovered() {
                theme::TEXT
            } else {
                SECONDARY
            },
        );
        response
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Nav {
    Dashboard,
    Tab(SidebarItem),
}

/// Dashboard keeps a visible button surface even when a session is open.
pub fn nav_row(ui: &mut Ui, nav: Nav, selected: bool) -> Response {
    let dashboard = matches!(nav, Nav::Dashboard);
    let height = if dashboard { 38.0 } else { 32.0 };
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), height), egui::Sense::click());
    let hover = response.hovered() || response.has_focus();
    let (fill, border) = if selected || response.is_pointer_button_down_on() {
        (SELECTED, RIM)
    } else if hover {
        (HOVER, LINE)
    } else if dashboard {
        (
            Color32::from_rgb(26, 44, 73),
            Color32::from_rgb(51, 76, 114),
        )
    } else {
        (Color32::TRANSPARENT, Color32::TRANSPARENT)
    };
    let border = if response.has_focus() {
        theme::ACCENT
    } else {
        border
    };
    let painter = ui.painter();
    painter.rect(rect, 9, fill, Stroke::new(1.0, border), StrokeKind::Inside);
    let center = rect.left_center() + vec2(title_left(rect.width()) * 0.5 + 1.0, 0.0);
    let color = if selected || hover {
        theme::TEXT
    } else {
        theme::ACCENT
    };
    nav_icon(painter, nav, center, color, fill);
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

pub(super) fn nav_icon(
    painter: &egui::Painter,
    nav: Nav,
    center: Pos2,
    color: Color32,
    fill: Color32,
) {
    let p = |x, y| center + vec2(x, y);
    let stroke = Stroke::new(1.5, color);
    match nav {
        Nav::Dashboard => {
            for x in [-4.0, 4.0] {
                for y in [-4.0, 4.0] {
                    let tile = Rect::from_center_size(p(x, y), egui::Vec2::splat(6.0));
                    painter.rect_filled(tile, 1.5, color);
                }
            }
        }
        Nav::Tab(SidebarItem::Git) => {
            painter.line_segment([p(-4.0, -3.5), p(-4.0, 3.5)], stroke);
            painter.add(egui::epaint::CubicBezierShape::from_points_stroke(
                [p(-4.0, 3.5), p(-4.0, -1.0), p(4.0, 3.0), p(4.0, -2.0)],
                false,
                Color32::TRANSPARENT,
                stroke,
            ));
            for point in [p(-4.0, -5.5), p(-4.0, 5.5), p(4.0, -4.0)] {
                painter.circle(point, 2.1, fill, stroke);
            }
        }
        Nav::Tab(SidebarItem::Manager) => {
            painter.rect_stroke(
                Rect::from_center_size(p(0.0, 1.0), vec2(15.0, 11.0)),
                3,
                stroke,
                StrokeKind::Middle,
            );
            painter.line_segment([p(0.0, -7.0), p(0.0, -4.5)], stroke);
            painter.circle_filled(p(0.0, -7.0), 1.4, color);
            for x in [-3.0, 3.0] {
                painter.circle_filled(p(x, 1.0), 1.2, color);
            }
        }
    }
}

pub fn add_button(ui: &mut Ui, project: bool) -> Response {
    let (rect, response) = ui.allocate_exact_size(egui::Vec2::splat(26.0), egui::Sense::click());
    let hot = response.hovered() || response.has_focus();
    if hot || project {
        ui.painter()
            .rect_filled(rect, 7, if hot { SELECTED } else { HOVER });
    }
    let center = rect.center();
    let color = if hot {
        theme::TEXT
    } else if project {
        theme::ACCENT
    } else {
        MUTED
    };
    let stroke = Stroke::new(1.5, color);
    ui.painter()
        .hline(center.x - 5.0..=center.x + 5.0, center.y, stroke);
    ui.painter()
        .vline(center.x, center.y - 5.0..=center.y + 5.0, stroke);
    response.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::Role::Button,
            ui.is_enabled(),
            if project {
                "Add project"
            } else {
                "New session"
            },
        )
    });
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

pub(super) enum Branch<'a> {
    Project {
        rows: &'a model::ProjectRows<'a>,
        selected: bool,
    },
    Subsessions,
}

/// Use the same egui state, indentation and body animation in every appearance.
pub(super) fn branch_header(
    ui: &mut Ui,
    state: &mut CollapsingState,
    appearance: SidebarAppearance,
    branch: Branch<'_>,
    header: impl FnOnce(&mut Ui),
) -> Response {
    let hint = match branch {
        Branch::Project { .. } => "Expand or collapse project sessions",
        Branch::Subsessions => "Expand or collapse subsessions",
    };
    ui.horizontal(|ui| {
        if appearance == SidebarAppearance::Classic {
            let gap = ui.spacing().item_spacing.x;
            ui.spacing_mut().item_spacing.x = 0.0;
            let toggle = state.show_toggle_button(ui, egui::collapsing_header::paint_default_icon);
            ui.spacing_mut().item_spacing.x = gap;
            if matches!(branch, Branch::Subsessions) {
                toggle.on_hover_text(hint);
            }
            return header(ui);
        }
        let size = ui.spacing().indent;
        let rect = match branch {
            Branch::Project { selected, .. } => {
                let height = if appearance.has_agents() { 34.0 } else { size };
                if appearance.has_agents() {
                    ui.spacing_mut().interact_size.y = height;
                }
                if appearance.is_new() && selected {
                    let mut row = ui.available_rect_before_wrap();
                    row.set_height(ui.spacing().interact_size.y);
                    ui.painter()
                        .rect_filled(row, 6, looks::selected(appearance));
                } else {
                    appearance.selection(ui, selected);
                }
                ui.allocate_space(vec2(size, height)).1
            }
            // Put this control in the indent so parent and sibling titles align.
            Branch::Subsessions => Rect::from_center_size(
                ui.available_rect_before_wrap().left_center() - vec2(size / 2.0, 0.0),
                egui::Vec2::splat(size.min(24.0)),
            ),
        };
        let response = ui.interact(rect, state.id(), egui::Sense::click());
        if response.clicked() {
            state.toggle(ui);
        }
        response.widget_info(|| {
            egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), state.is_open(), hint)
        });
        let hot = response.hovered() || response.has_focus();
        let open = state.openness(ui.ctx());
        let center = rect.center();
        if hot {
            ui.painter().rect_filled(rect, 6, looks::hover(appearance));
        }
        match branch {
            Branch::Project { .. } if appearance.has_agents() => {
                let icon = if open >= 0.5 {
                    agents::Icon::OPEN
                } else {
                    agents::Icon::CLOSED
                };
                icon.paint(ui, center + vec2(3.5, 0.));
            }
            Branch::Subsessions if appearance.has_agents() => {
                agents::Icon::FILES.paint(ui, center);
            }
            Branch::Project { .. } if appearance.is_new() => {
                folder(
                    ui.painter(),
                    center,
                    if hot { theme::TEXT } else { appearance.muted() },
                    open,
                );
            }
            Branch::Project { rows, .. } => folder(ui.painter(), center, rows.color, open),
            Branch::Subsessions => {
                let stroke = Stroke::new(1.3, appearance.muted());
                let fill = if hot {
                    looks::hover(appearance)
                } else {
                    looks::surface(appearance)
                };
                if appearance.is_new() {
                    ui.painter().circle_filled(center, 7.0, fill);
                } else {
                    let mark = Rect::from_center_size(center, egui::Vec2::splat(14.0));
                    ui.painter().rect(mark, 3, fill, stroke, StrokeKind::Inside);
                }
                looks::plus(ui.painter(), center, 3.6, stroke, open);
            }
        }
        response
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(hint);
        header(ui);
    })
    .response
}

pub(super) fn branch_body(
    ui: &mut Ui,
    state: &mut CollapsingState,
    appearance: SidebarAppearance,
    header: &Response,
    body: impl FnOnce(&mut Ui),
) {
    state.show_body_indented(header, ui, |ui| {
        if appearance.has_agents() {
            ui.spacing_mut().indent = 22.;
        }
        if appearance != SidebarAppearance::Navy {
            return body(ui);
        }
        let guide = ui.painter().add(egui::Shape::Noop);
        let top = ui.next_widget_position() - vec2(ui.spacing().indent / 2.0, 0.0);
        body(ui);
        let bottom = pos2(top.x, ui.min_rect().bottom() - 2.0);
        ui.painter().set(
            guide,
            egui::Shape::line_segment([top, bottom], ui.visuals().widgets.noninteractive.bg_stroke),
        );
    });
}

fn folder(painter: &egui::Painter, center: Pos2, color: Color32, open: f32) {
    let p = |x, y| pos2(center.x + x, center.y + y);
    let stroke = Stroke::new(1.35, color);
    // A folder tab and a front flap that tilts forward as the list opens.
    painter.add(egui::Shape::line(
        vec![
            p(-7.0, 5.0),
            p(-7.0, -5.0),
            p(-6.0, -6.0),
            p(-2.0, -6.0),
            p(0.0, -4.0),
            p(6.0, -4.0),
            p(7.0, -3.0),
            p(7.0, 4.0),
        ],
        stroke,
    ));
    let tilt = 2.0 * open;
    painter.add(egui::Shape::convex_polygon(
        vec![
            p(-7.0, 4.5),
            p(-7.0 + tilt, -2.0),
            p(7.0 + tilt, -2.0),
            p(7.0, 4.5),
            p(6.0, 5.5),
            p(-6.0, 5.5),
        ],
        color.gamma_multiply(0.12 + open * 0.75),
        stroke,
    ));
}
