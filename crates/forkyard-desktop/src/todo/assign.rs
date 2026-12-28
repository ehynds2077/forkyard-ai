//! Dragging a todo off a project's list onto one of the project's sessions,
//! or onto the project to start a session for it. Whatever shows those rows
//! says where they are; the list does the rest.
use crate::shared::theme;
use eframe::egui;
use forkyard_core::{ProjectId, SessionId};

/// The rows a todo can be dropped on, as of the last pass that drew any.
#[derive(Clone, Default)]
struct Rows {
    pass: u64,
    rows: Vec<Row>,
}

/// What a row a todo can be dropped on stands for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Place {
    /// A session, which is given the todo.
    Session(SessionId),
    /// A project, where a session is started for the todo.
    Project(ProjectId),
}

/// One row, where it was drawn.
#[derive(Clone, Copy)]
pub struct Row {
    pub place: Place,
    rect: egui::Rect,
    /// How round the row's corners are drawn.
    radius: u8,
    layer: egui::LayerId,
}

fn id() -> egui::Id {
    egui::Id::unique("todo_drop_rows")
}

/// Says where a session's row is, so that a todo can be dropped on it. Called
/// in every pass: a quick drag starts and ends in one.
pub fn session_row(ui: &egui::Ui, session: SessionId, rect: egui::Rect) {
    row(ui, Place::Session(session), rect, 6);
}

/// Says where a project's row is, so that a todo can be dropped on it.
pub fn project_row(ui: &egui::Ui, project: ProjectId, rect: egui::Rect) {
    row(ui, Place::Project(project), rect, 7);
}

fn row(ui: &egui::Ui, place: Place, rect: egui::Rect, radius: u8) {
    let rect = rect.intersect(ui.clip_rect());
    if !rect.is_positive() {
        return;
    }
    let pass = ui.ctx().cumulative_pass_nr();
    let layer = ui.layer_id();
    ui.ctx().data_mut(|data| {
        let known = data.get_temp_mut_or_default::<Rows>(id());
        if known.pass != pass {
            known.pass = pass;
            known.rows.clear();
        }
        known.rows.push(Row {
            place,
            rect,
            radius,
            layer,
        });
    });
}

/// The row that is showing at a position.
pub fn row_at(ctx: &egui::Context, pos: egui::Pos2) -> Option<Row> {
    let pass = ctx.cumulative_pass_nr();
    let top = ctx.layer_id_at(pos)?;
    ctx.data(|data| {
        // Rows drawn before the list in this pass, or after it in the last.
        let known = data
            .get_temp::<Rows>(id())
            .filter(|rows| rows.pass + 1 >= pass)?;
        let showing = |row: &Row| row.layer == top && row.rect.contains(pos);
        known.rows.into_iter().find(showing)
    })
}

impl Row {
    /// Marks the row as where a held todo would go. One that cannot take it
    /// now is outlined without the colour that invites a drop.
    pub fn paint_target(&self, ctx: &egui::Context, ready: bool) {
        // Over the row, which is already drawn, and under the todo being held.
        let painter = ctx.layer_painter(self.layer).with_clip_rect(self.rect);
        let (width, color) = if ready {
            painter.rect_filled(self.rect, self.radius, theme::accent().gamma_multiply(0.14));
            (2.0, theme::accent())
        } else {
            (1.0, theme::subtle())
        };
        painter.rect_stroke(
            self.rect,
            self.radius,
            egui::Stroke::new(width, color),
            egui::StrokeKind::Inside,
        );
    }
}
