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

/// The line and the drop use the same gap in the original list. The destination
/// index accounts for removing the source before inserting it into that gap.
/// A row is dropped only `within` an area: above the first row or below the
/// last, it goes to that end.
pub fn reorder_target(
    ui: &egui::Ui,
    rows: &[egui::Rect],
    from: usize,
    within: egui::Rect,
) -> Option<usize> {
    let first = rows.first()?;
    let last = rows.last()?;
    let gap = ui.spacing().item_spacing.y * 0.5;
    // Motion after mouse-up can be delivered in the same redraw. Commit the
    // drop at the release position even if the pointer has already moved on.
    let release = ui.input(|i| primary_button_position(i, false));
    let pointer = release.or_else(|| ui.ctx().pointer_interact_pos())?;
    if !ui.clip_rect().intersect(within).contains(pointer)
        || ui.ctx().layer_id_at(pointer) != Some(ui.layer_id())
    {
        return None;
    }
    let slot = rows.partition_point(|row| row.center().y <= pointer.y);
    let y = if slot == 0 {
        first.top() - gap
    } else if slot == rows.len() {
        last.bottom() + gap
    } else {
        (rows[slot - 1].bottom() + rows[slot].top()) * 0.5
    };
    let stroke = egui::Stroke::new(2.0, theme::accent());
    ui.painter().hline(first.x_range().shrink(2.0), y, stroke);
    let to = slot - usize::from(slot > from);
    (from != to && release.is_some()).then_some(to)
}
