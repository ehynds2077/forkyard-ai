mod deletion;
use crate::shared::{controller::Controller, theme};
pub(crate) use deletion::DeletionReview;
use eframe::egui::{self, RichText};
use forkyard_core::{Session, SessionId, SessionKind, SessionRole};
use forkyard_protocol::client::Rpc;
use std::path::PathBuf;

#[derive(Clone, Copy)]
pub enum SessionAction {
    Enqueue(SessionId),
    Rename(SessionId),
    Archive(SessionId),
    CancelArchive(SessionId),
    Restore(SessionId),
    Delete(SessionId),
    InspectArchive(SessionId),
    SetPaused(SessionId, bool),
}

pub fn menu(
    ui: &mut egui::Ui,
    session: &Session,
    controller: &Controller,
) -> Option<SessionAction> {
    ui.set_min_width(165.0);
    let mut action = None;
    if session.kind == SessionKind::Agent
        && session.role == SessionRole::Worker
        && !session.is_archived()
        && !session.subsession
        && !session.worktree_review
        && !session.bulk_worktree_cleanup
        && !session.archive_requested
    {
        if ui.button("Add to merge queue").clicked() {
            action = Some(SessionAction::Enqueue(session.id));
        }
        ui.separator();
    }
    if ui.button("Rename…").clicked() {
        action = Some(SessionAction::Rename(session.id));
    }
    if session.kind == SessionKind::Agent && !session.is_archived()
        && ui.add_enabled(session.paused || controller.can_pause_session(session.id),
            egui::Button::new(if session.paused { "Mark active" } else { "Pause session" }))
            .on_hover_text(if session.paused { "Return this session to your active agents." }
                else { "Acknowledge this session and set it aside without badge alerts. New activity brings it back." })
            .on_disabled_hover_text("Wait for the agent to finish working before pausing this session.")
            .clicked()
        {
            action = Some(SessionAction::SetPaused(session.id, !session.paused));
        }
    let removal_error = controller.workspace.check_session_removal(session.id).err();
    if session.is_archived() {
        if ui.button("Restore session").clicked() {
            action = Some(SessionAction::Restore(session.id));
        }
    } else if session.archive_requested {
        if ui.button("Cancel archive wrap-up").clicked() {
            action = Some(SessionAction::CancelArchive(session.id));
        }
    } else if ui
        .add_enabled(
            removal_error.is_none(),
            egui::Button::new("Archive session"),
        )
        .on_disabled_hover_text(
            removal_error
                .as_ref()
                .map(ToString::to_string)
                .unwrap_or_default(),
        )
        .clicked()
    {
        action = Some(SessionAction::Archive(session.id));
    }
    ui.separator();
    if ui
        .add_enabled(
            removal_error.is_none(),
            egui::Button::new(RichText::new("Delete session…").color(theme::red())),
        )
        .on_disabled_hover_text(
            removal_error
                .as_ref()
                .map(ToString::to_string)
                .unwrap_or_default(),
        )
        .clicked()
    {
        action = Some(SessionAction::Delete(session.id));
    }
    if action.is_some() {
        ui.close();
    }
    action
}

pub enum SessionCommand {
    Rename(SessionId, String),
    Archive(SessionId),
    Restore(SessionId),
    Delete(SessionId, Vec<PathBuf>),
}

pub struct SessionDialog {
    action: SessionAction,
    name: String,
    focus: bool,
    deletion: Option<DeletionReview>,
    pub error: Option<String>,
}

impl SessionDialog {
    pub fn new(action: SessionAction, session: &Session, rpc: Rpc) -> Self {
        Self {
            action,
            name: session.title.clone(),
            focus: true,
            deletion: matches!(action, SessionAction::Delete(_))
                .then(|| DeletionReview::new(session, rpc)),
            error: None,
        }
    }

    /// Returns the requested change and whether the user dismissed the dialog.
    pub fn show(&mut self, ctx: &egui::Context) -> (Option<SessionCommand>, bool) {
        let mut command = None;
        let response = theme::modal(ctx, "session_management_dialog").show(ctx, |ui| {
            ui.set_width(420.0_f32.min(ctx.content_rect().width() - 64.0));
            let heading = match self.action {
                SessionAction::Rename(_) => "Rename session",
                SessionAction::Archive(_) => "Archive session?",
                SessionAction::Delete(_) => "Delete session?",
                _ => "Archived session",
            };
            ui.heading(heading);
            ui.add_space(8.0);
            let mut enter = false;
            if matches!(self.action, SessionAction::Rename(_)) {
                ui.label("Session name");
                let input_id = egui::Id::unique("rename_session_input");
                enter = ui.memory(|m| m.has_focus(input_id))
                    && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
                let mut output = egui::TextEdit::singleline(&mut self.name)
                    .id(input_id)
                    .desired_width(f32::INFINITY)
                    .show(ui);
                if self.focus {
                    output.response.request_focus();
                    output.state.cursor.set_char_range(Some(egui::text::CCursorRange::select_all_str(&self.name)));
                    output.state.store(ui.ctx(), output.response.id);
                    self.focus = false;
                }
                if output.response.changed() { self.error = None; }
            } else {
                ui.add(egui::Label::new(RichText::new(&self.name).strong()).wrap());
                ui.add_space(4.0);
                ui.label(match self.action {
                    SessionAction::Archive(_) => "This stops the agent and its terminals, then removes clean, unused Forkyard worktrees. Branches, conversation history, and worktrees with local files are kept. Find this session with Show archived; review retained worktrees in Settings.",
                    SessionAction::Delete(_) => "This stops the session and its terminals and permanently deletes its Forkyard history.",
                    _ => "Your conversation and branches are kept. Restore recreates any cleaned worktrees from their saved branches without starting the agent.",
                });
                if let Some(review) = &mut self.deletion {
                    review.show(ui);
                    ui.add_space(6.0);
                    ui.weak("Git branches, project folders, and provider history are kept.");
                }
            }
            if let Some(error) = &self.error {
                ui.add_space(8.0);
                ui.colored_label(theme::red(), error);
            }
            ui.add_space(18.0);
            ui.horizontal(|ui| {
                let cancel = ui.button("Cancel");
                if cancel.clicked() { ui.close(); }
                if self.focus {
                    // Enter must never accidentally confirm archive or deletion.
                    cancel.request_focus();
                    self.focus = false;
                }
                match self.action {
                    SessionAction::SetPaused(..)
                    | SessionAction::Enqueue(..)
                    | SessionAction::CancelArchive(..) => {} // Applied directly, without a dialog.
                    SessionAction::Rename(id) => {
                        let valid = !self.name.trim().is_empty();
                        if ui.add_enabled(valid, theme::primary("Save name")).clicked() || (enter && valid) {
                            command = Some(SessionCommand::Rename(id, self.name.clone()));
                        }
                    }
                    SessionAction::Archive(id) => {
                        if ui.add(theme::primary("Archive session")).clicked() {
                            command = Some(SessionCommand::Archive(id));
                        }
                    }
                    SessionAction::Delete(id) => {
                        if let Some(review) = &self.deletion
                            && ui.add_enabled(review.ready(), egui::Button::new(RichText::new("Delete session").color(theme::ink()).strong()).fill(theme::red())).clicked() {
                            command = Some(SessionCommand::Delete(id, review.worktrees.clone()));
                        }
                    }
                    SessionAction::Restore(id) | SessionAction::InspectArchive(id) => {
                        if ui.add(theme::primary("Restore session")).clicked() {
                            command = Some(SessionCommand::Restore(id));
                        }
                    }
                }
            });
        });
        (command, response.should_close())
    }
}
