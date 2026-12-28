//! Dragging a row of a list to another place in it.
use crate::shared::theme;
use eframe::egui::{self, RichText};

fn primary_button_position(input: &egui::InputState, down: bool) -> Option<egui::Pos2> {
    input.events.iter().rev().find_map(|event| match event {
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            ..
        } if *pressed == down => Some(*pos),
        _ => None,
    })
}

/// macOS can deliver a complete fast drag in one redraw. In that case egui
/// reports the press and release but never sets a widget's `drag_started` flag.
pub fn quick_drag_origin(ui: &egui::Ui) -> Option<egui::Pos2> {
    let pos = ui.input(|i| {
        if !(i.pointer.primary_pressed() && i.pointer.primary_released())
            || i.pointer.primary_clicked()
        {
            return None;
        }
        primary_button_position(i, true)
    })?;
    (ui.ctx().layer_id_at(pos) == Some(ui.layer_id())).then_some(pos)
}

/// Two columns of dots, drawn `z` times their usual size.
pub fn paint_grip(painter: &egui::Painter, center: egui::Pos2, z: f32, color: egui::Color32) {
    for x in [-2.3, 2.3] {
        for y in [-4.6, 0.0, 4.6] {
            painter.circle_filled(center + egui::vec2(x, y) * z, 1.2 * z, color);
        }
    }
}

/// What is being dragged, beside the pointer. The second line is left out when empty.
pub fn paint_drag_preview(
    ui: &egui::Ui,
    pointer: egui::Pos2,
    row_width: f32,
    title: &str,
    summary: &str,
) {
    // Paint directly above the modal so the card can leave the scroll area
    // without registering any widgets that would intercept a drop.
    let painter = ui.ctx().layer_painter(egui::LayerId::new(
        egui::Order::Tooltip,
        ui.scope_id().with("dragged_row_preview"),
    ));
    let viewport = painter.clip_rect().shrink(4.0);
    let text_inset = 29.0;
    let padding = 8.0;
    let max_width = (row_width * 0.70).min(300.0).min(viewport.width());
    let text_width = (max_width - text_inset - padding).max(1.0);
    let line = |text: RichText| {
        egui::WidgetText::from(text).into_galley(
            ui,
            Some(egui::TextWrapMode::Truncate),
            text_width,
            egui::TextStyle::Body,
        )
    };
    let title = line(RichText::new(title).strong().color(theme::title()));
    let summary =
        (!summary.is_empty()).then(|| line(RichText::new(summary).small().color(theme::subtle())));
    let summary_size = summary.as_ref().map_or(egui::Vec2::ZERO, |summary| {
        summary.size() + egui::vec2(0.0, 2.0)
    });
    let size = egui::vec2(
        text_inset + title.size().x.max(summary_size.x) + padding,
        padding * 2.0 + title.size().y + summary_size.y,
    );
    let mut pos = pointer + egui::vec2(14.0, 14.0);
    if pos.y + size.y > viewport.bottom() {
        pos.y = pointer.y - size.y - 14.0;
    }
    pos = pos.min(viewport.max - size).max(viewport.min);
    let rect = egui::Rect::from_min_size(pos, size);
    painter.add(
        egui::Frame::popup(ui.style())
            .inner_margin(0)
            .fill(theme::surface())
            .stroke(egui::Stroke::new(1.0, theme::accent()))
            .paint(rect.shrink(1.0)),
    );
    let title_pos = pos + egui::vec2(text_inset, padding);
    let summary_pos = title_pos + egui::vec2(0.0, title.size().y + 2.0);
    paint_grip(
        &painter,
        egui::pos2(pos.x + 14.0, title_pos.y + title.size().y * 0.5),
        1.0,
        theme::accent(),
    );
    painter.galley(title_pos, title, theme::title());
    if let Some(summary) = summary {
        painter.galley(summary_pos, summary, theme::subtle());
    }
}

/// Where a dragged row is, and whether it was let go there. Motion after
/// mouse-up can be delivered in the same redraw, so a drop is where the button
/// was released even if the pointer has already moved on.
pub fn drag_position(ui: &egui::Ui) -> Option<(egui::Pos2, bool)> {
    let release = ui.input(|i| primary_button_position(i, false));
    let pointer = release.or_else(|| ui.ctx().pointer_interact_pos())?;
    Some((pointer, release.is_some()))
}

/// Where a dragged row is when it is over this list, and whether it was let
/// go there. A row is dropped only `within` an area, and only on what is
/// drawn in this list's own layer.
pub fn held_over(ui: &egui::Ui, within: egui::Rect) -> Option<(egui::Pos2, bool)> {
    let (pointer, released) = drag_position(ui)?;
    (ui.clip_rect().intersect(within).contains(pointer)
        && ui.ctx().layer_id_at(pointer) == Some(ui.layer_id()))
    .then_some((pointer, released))
}

/// The gap among some rows that a pointer is at, counted in rows above it,
/// with a line drawn there. Above the first row is the first gap, and below
/// the last row the last.
pub fn insertion(ui: &egui::Ui, rows: &[egui::Rect], pointer: egui::Pos2) -> usize {
    let (Some(first), Some(last)) = (rows.first(), rows.last()) else {
        return 0;
    };
    let gap = ui.spacing().item_spacing.y * 0.5;
    let slot = rows.partition_point(|row| row.center().y <= pointer.y);
    let y = if slot == 0 {
        first.top() - gap
    } else if slot == rows.len() {
        last.bottom() + gap
    } else {
        (rows[slot - 1].bottom() + rows[slot].top()) * 0.5
    };
    paint_insertion(ui, first.x_range(), y);
    slot
}

/// The line that shows where a dragged row would go.
pub fn paint_insertion(ui: &egui::Ui, across: egui::Rangef, y: f32) {
    let stroke = egui::Stroke::new(2.0, theme::accent());
    ui.painter().hline(across, y, stroke);
}

/// How wide the outline is around what a held row would go to.
pub const TARGET_OUTLINE: f32 = 1.5;

/// Marks something as where a held row would go. `background` is what draws
/// behind it, so that its own words stay on top.
pub fn paint_target(ui: &egui::Ui, rect: egui::Rect, background: egui::layers::ShapeIdx) {
    ui.painter().set(
        background,
        egui::epaint::RectShape::new(
            rect,
            8,
            theme::select(),
            egui::Stroke::new(TARGET_OUTLINE, theme::accent()),
            egui::StrokeKind::Inside,
        ),
    );
}

/// Holding a row near the top or the bottom of a list brings the rest of a
/// long one into view. `edge` is how near.
pub fn scroll_near_edge(ui: &egui::Ui, pane: egui::Rect, pointer: egui::Pos2, edge: f32) {
    let above = (pane.top() + edge - pointer.y).clamp(0.0, edge);
    let below = (pointer.y - pane.bottom() + edge).clamp(0.0, edge);
    if above != below && pane.x_range().contains(pointer.x) {
        let points = (above - below) / edge * 900.0 * ui.input(|i| i.stable_dt.min(0.05));
        ui.scroll_with_delta_animation(
            egui::vec2(0.0, points),
            egui::style::ScrollAnimation::none(),
        );
        ui.ctx().request_repaint();
    }
}
