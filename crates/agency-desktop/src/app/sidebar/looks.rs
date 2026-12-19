//! Drawing for the quieter layouts. Rows reserve a single trailing slot:
//! activity at rest, actions on hover or keyboard focus.
use super::{agents, model::ProjectRows, style};
use crate::{
    session::activity::Activity, settings::view::SidebarAppearance as Style, shared::theme,
};
use agency_core::Session;
use eframe::egui::{
    self, Align2, Color32, FontId, Painter, Pos2, Rect, Response, Stroke, Ui, Vec2, pos2, vec2,
};

pub(super) const OUTLINE: Color32 = Color32::from_rgb(20, 29, 43);
pub(super) const FOCUS: Color32 = Color32::from_rgb(34, 34, 36);
const BLUE: Color32 = Color32::from_rgb(161, 196, 244);

pub(super) fn surface(style: Style) -> Color32 {
    match style {
        Style::Outline => OUTLINE,
        Style::Focus => FOCUS,
        _ => style::NAVY,
    }
}

pub(super) fn text(style: Style) -> Color32 {
    match style {
        Style::Outline => Color32::from_rgb(219, 227, 239),
        Style::Focus => Color32::from_rgb(226, 225, 222),
        Style::Current | Style::AgentMark => Color32::from_rgb(197, 206, 221),
        _ => style::SECONDARY,
    }
}

pub(super) fn selected(style: Style) -> Color32 {
    match style {
        Style::Outline => Color32::from_rgb(44, 65, 93),
        Style::Focus => Color32::from_rgb(60, 60, 63),
        Style::Current | Style::AgentMark => Color32::from_rgb(43, 65, 96),
        _ => style::SELECTED,
    }
}

pub(super) fn hover(style: Style) -> Color32 {
    match style {
        Style::Outline => Color32::from_rgb(31, 44, 63),
        Style::Focus => Color32::from_rgb(47, 47, 50),
        Style::Current | Style::AgentMark => Color32::from_white_alpha(22),
        _ => style::HOVER,
    }
}

pub(super) fn apply(style: Style, ui: &mut Ui) {
    let spacing = ui.spacing_mut();
    spacing.item_spacing = vec2(4.0, 3.0);
    spacing.button_padding = vec2(5.0, 3.0);
    spacing.interact_size.y = if style == Style::Focus { 36.0 } else { 30.0 };
    spacing.indent = if style == Style::Focus { 16.0 } else { 26.0 };
    if style.has_agents() {
        spacing.item_spacing = Vec2::ZERO;
        spacing.indent = 29.;
        spacing.interact_size.y = 32.;
    }
    let visuals = ui.visuals_mut();
    if style.has_agents() {
        visuals.indent_has_left_vline = false;
    }
    visuals.interact_cursor = Some(egui::CursorIcon::PointingHand);
    visuals.selection.bg_fill = selected(style);
    visuals.selection.stroke = Stroke::new(1.0, text(style));
    visuals.hyperlink_color = if style == Style::Outline {
        BLUE
    } else {
        text(style)
    };
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, Color32::from_white_alpha(23));
    visuals.widgets.inactive.bg_stroke = Stroke::NONE;
    visuals.widgets.hovered.weak_bg_fill = hover(style);
    visuals.widgets.hovered.bg_stroke = Stroke::NONE;
    visuals.widgets.active.weak_bg_fill = selected(style);
    visuals.widgets.active.bg_stroke = Stroke::NONE;
}

pub(super) fn plus(painter: &Painter, center: Pos2, radius: f32, stroke: Stroke, open: f32) {
    painter.hline(center.x - radius..=center.x + radius, center.y, stroke);
    let half = radius * (1.0 - open);
    if half > 0.1 {
        painter.vline(center.x, center.y - half..=center.y + half, stroke);
    }
}

pub(super) fn add(ui: &mut Ui, style: Style, project: bool, visible: bool) -> Response {
    let size = if style.has_agents() && !project {
        32.
    } else {
        24.
    };
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), egui::Sense::click());
    let hot = response.hovered() || response.has_focus();
    if hot {
        ui.painter().rect_filled(rect, 5, hover(style));
    }
    if style.has_agents() && (hot || visible) {
        agents::Icon::ADD.paint(ui, rect.center());
    } else if hot || visible {
        let color = if hot { theme::TEXT } else { style.muted() };
        plus(
            ui.painter(),
            rect.center(),
            5.2,
            Stroke::new(1.35, color),
            0.0,
        );
    }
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

pub(super) fn group_spacing(ui: &mut Ui, style: Style, index: usize) {
    match style {
        Style::Navy => ui.add_space(3.0),
        Style::Current | Style::AgentMark => (),
        _ if index == 0 => (),
        Style::Classic => {
            ui.scope(|ui| {
                ui.visuals_mut().widgets.noninteractive.bg_stroke =
                    Stroke::new(1.0, theme::BORDER.gamma_multiply(0.5));
                ui.add(egui::Separator::default().spacing(7.0));
            });
        }
        _ => ui.add_space(4.0),
    }
}

pub(super) fn title(ui: &Ui, rect: Rect, label: &str, font: FontId, color: Color32) {
    if rect.width() < 4.0 {
        return;
    }
    let galley = theme::one_line(ui, label, font, color, rect.width());
    let origin = rect.left_center() - vec2(0.0, galley.size().y * 0.5);
    ui.painter()
        .with_clip_rect(rect)
        .galley(origin, galley, color);
}

fn row(ui: &mut Ui, label: &str, active: bool, trailing: f32) -> Response {
    let width = (ui.available_width() - trailing - ui.spacing().item_spacing.x).max(0.0);
    let (_, response) = ui.allocate_exact_size(
        vec2(width, ui.spacing().interact_size.y),
        egui::Sense::click(),
    );
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), active, label)
    });
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

pub(super) fn project(ui: &mut Ui, style: Style, rows: &ProjectRows<'_>) -> Response {
    let response = row(
        ui,
        &rows.project.name,
        rows.selected,
        if style.has_agents() { 32. } else { 24. },
    );
    let hot = response.hovered() || response.has_focus();
    let mut rect = response.rect;
    if hot {
        ui.painter().rect_filled(rect, 5, hover(style));
    }
    if style.has_agents() && rows.working_children > 0 {
        agents::Icon::WORKING.spinning(ui, rect.right_center() - vec2(6.5, 0.));
        rect.max.x -= 13. + 9.;
    }
    if rows.project.inactive {
        rect.max.x = ui
            .painter()
            .text(
                rect.right_center(),
                Align2::RIGHT_CENTER,
                "Inactive",
                FontId::proportional(11.0),
                style.muted(),
            )
            .left()
            - 5.0;
    }
    let ink = if rows.project.inactive {
        style.muted()
    } else {
        theme::TEXT
    };
    let font = if style.has_agents() {
        rect.min.x += 7.;
        agents::font(14., true)
    } else {
        FontId::proportional(14.5)
    };
    title(ui, rect, &rows.project.name, font, ink);
    response
}

pub(super) fn session(ui: &mut Ui, style: Style, session: &Session, active: bool) -> Response {
    let full = ui.available_rect_before_wrap();
    let response = row(ui, &session.title, active, 24.);
    let hot = response.hovered() || response.has_focus();
    let focus = style == Style::Focus;
    let mut rect = response.rect;
    if active || hot {
        let bg = Rect::from_min_max(rect.min, pos2(full.right(), rect.bottom()));
        ui.painter().rect_filled(
            bg,
            6,
            if active {
                selected(style)
            } else {
                hover(style)
            },
        );
    }
    rect.min.x += if focus || style.has_agents() {
        10.0
    } else {
        12.0
    };
    let muted = style.muted();
    let label = if session.is_archived() {
        session.status.label()
    } else if session.paused {
        "Paused"
    } else {
        ""
    };
    if !label.is_empty() && rect.width() > 120.0 {
        rect.max.x = ui
            .painter()
            .text(
                rect.right_center(),
                Align2::RIGHT_CENTER,
                label,
                FontId::proportional(11.0),
                muted,
            )
            .left()
            - 5.0;
    }
    let color = if active || hot {
        Color32::WHITE
    } else if !label.is_empty() {
        muted
    } else if focus || style.has_agents() {
        text(style)
    } else {
        Color32::from_rgb(184, 197, 214)
    };
    let font = if style.has_agents() {
        agents::font(13.5, active)
    } else {
        FontId::proportional(if focus { 15.0 } else { 13.5 })
    };
    title(ui, rect, &session.title, font, color);
    response
}

pub(super) fn activity(ui: &Ui, style: Style, center: Pos2, activity: &Activity) {
    if style.has_agents() {
        if activity.working {
            agents::Icon::WORKING.spinning(ui, center);
        } else if activity.waiting_for_user() {
            agents::Icon::WAITING.paint(ui, center);
        }
    } else if activity.working {
        theme::paint_working_colored(ui, center, 10.0, style.muted());
    } else if activity.waiting_for_user() {
        ui.painter()
            .circle_filled(center, 3.0, ui.visuals().hyperlink_color);
    }
}
