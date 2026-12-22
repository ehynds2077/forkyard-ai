//! Confirms deleting a project, which also deletes its sessions.
use crate::{
    session::{activity, management::DeletionReview},
    shared::{controller::Controller, theme},
};
use eframe::egui::{self, RichText};
use forkyard_core::{Project, ProjectId, TodoOwner};
use std::path::PathBuf;

pub struct ProjectDeletionDialog {
    pub project: ProjectId,
    name: String,
    folder: String,
    sessions: usize,
    archived: usize,
    working: usize,
    todos: usize,
    review: DeletionReview,
    focus: bool,
    pub error: Option<String>,
}

fn count(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

impl ProjectDeletionDialog {
    pub fn new(project: &Project, controller: &Controller) -> Self {
        let workspace = &controller.workspace;
        let sessions = || {
            workspace
                .sessions
                .iter()
                .filter(|s| s.project_id == project.id)
        };
        Self {
            project: project.id,
            name: project.name.clone(),
            folder: project.repository.display().to_string(),
            sessions: sessions().count(),
            archived: sessions().filter(|s| s.is_archived()).count(),
            working: activity::working_count(controller, Some(project.id)),
            todos: workspace.todos(TodoOwner::Project(project.id)).count(),
            review: DeletionReview::for_project(project.id, sessions(), controller.rpc()),
            focus: true,
            error: None,
        }
    }

    /// What goes with the project, in the order the user would miss it.
    fn consequences(&self) -> String {
        let mut text = String::from("This removes the project from Forkyard.");
        if self.sessions > 0 {
            let archived = match self.archived {
                0 => String::new(),
                1 if self.sessions == 1 => " (archived)".into(),
                n if n == self.sessions => " (all archived)".into(),
                n => format!(" ({n} archived)"),
            };
            text += &format!(
                " Its {}{archived} will be stopped and {} Forkyard history permanently deleted.",
                count(self.sessions, "session", "sessions"),
                if self.sessions == 1 { "its" } else { "their" },
            );
        }
        if self.todos > 0 {
            text += &format!(
                " Its {} will be deleted too.",
                count(self.todos, "todo or note", "todos and notes")
            );
        }
        text
    }

    /// Returns the worktrees to delete once the user confirms, and whether
    /// the dialog was dismissed.
    pub fn show(&mut self, ctx: &egui::Context) -> (Option<Vec<PathBuf>>, bool) {
        let mut confirmed = None;
        let response = theme::modal(ctx, "project_deletion_dialog").show(ctx, |ui| {
            ui.set_width(420.0_f32.min(ctx.content_rect().width() - 64.0));
            ui.heading("Delete project?");
            ui.add_space(8.0);
            ui.add(egui::Label::new(RichText::new(&self.name).strong()).wrap());
            ui.add(egui::Label::new(RichText::new(&self.folder).weak()).wrap());
            ui.add_space(4.0);
            ui.label(self.consequences());
            if self.working > 0 {
                ui.add_space(6.0);
                ui.label(
                    RichText::new(format!(
                        "{} working right now.",
                        count(self.working, "session is", "sessions are")
                    ))
                    .color(theme::wait()),
                );
            }
            self.review.show(ui);
            ui.add_space(6.0);
            ui.weak("The project's folders and their files, Git branches, and provider history are kept.");
            if let Some(error) = &self.error {
                ui.add_space(8.0);
                ui.colored_label(theme::red(), error);
            }
            ui.add_space(18.0);
            ui.horizontal(|ui| {
                let cancel = ui.button("Cancel");
                if cancel.clicked() {
                    ui.close();
                }
                if self.focus {
                    // Enter must never accidentally confirm a deletion.
                    cancel.request_focus();
                    self.focus = false;
                }
                let delete = egui::Button::new(
                    RichText::new("Delete project")
                        .color(theme::ink())
                        .strong(),
                )
                .fill(theme::red());
                if ui.add_enabled(self.review.ready(), delete).clicked() {
                    confirmed = Some(self.review.worktrees.clone());
                }
            });
        });
        (confirmed, response.should_close())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use forkyard_core::{Provider, SessionRole, TodoKind, Workspace};

    #[test]
    fn dialog_says_what_goes_with_the_project_and_deletes_only_when_confirmed() {
        let directory = tempfile::tempdir().unwrap();
        let mut workspace = Workspace::default();
        let project = workspace
            .add_project("Storefront", directory.path().join("storefront"), "")
            .unwrap();
        let other = workspace
            .add_project("Other", directory.path().join("other"), "")
            .unwrap();
        for (project, title) in [(project, "One"), (project, "Two"), (other, "Kept")] {
            workspace
                .create_session(project, title, "", Provider::Codex, SessionRole::Worker)
                .unwrap();
        }
        let archived = workspace.sessions[1].id;
        workspace.archive_session(archived).unwrap();
        workspace
            .add_todo(TodoOwner::Project(project), TodoKind::Todo, "Ship", "")
            .unwrap();
        forkyard_core::Store::new(directory.path().join("workspace.json"))
            .save(&workspace)
            .unwrap();
        let _host =
            forkyard_session_host::HostThread::start(directory.path(), Default::default()).unwrap();
        let server = forkyard_backend::server::Server::bind(
            directory.path(),
            &std::env::current_exe().unwrap(),
        )
        .unwrap();
        let endpoint = server.endpoint.clone();
        let control = forkyard_protocol::service::ServiceControl::default();
        let worker_control = control.clone();
        let worker = std::thread::spawn(move || server.run(worker_control));
        let mut controller = Controller::connect(
            directory.path().into(),
            endpoint,
            std::sync::Arc::new(|| {}),
        )
        .unwrap();

        let mut dialog = ProjectDeletionDialog::new(&controller.workspace.projects[0], &controller);
        assert_eq!(
            dialog.consequences(),
            "This removes the project from Forkyard. Its 2 sessions (1 archived) will be stopped and their Forkyard history permanently deleted. Its 1 todo or note will be deleted too."
        );
        let ctx = egui::Context::default();
        theme::install(&ctx);
        // Returns what the dialog reported and where its delete button is.
        let mut draw = |events| {
            let mut result = (None, false);
            let mut frame = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(780.0, 800.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| result = dialog.show(ui.ctx()),
            );
            frame.textures_delta.clear();
            let button = frame.shapes.iter().find_map(|shape| match &shape.shape {
                egui::Shape::Text(t) if t.galley.text() == "Delete project" => {
                    Some(t.pos + t.galley.size() / 2.0)
                }
                _ => None,
            });
            (result.0, button)
        };
        for _ in 0..3 {
            assert!(draw(vec![]).0.is_none());
        }
        // Enter goes to Cancel, never to the delete button.
        let enter = egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        assert!(draw(vec![enter]).0.is_none());
        let pos = draw(vec![]).1.unwrap();
        let click = |pressed| {
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ]
        };
        draw(click(true));
        // Neither session has a managed worktree to remove.
        let worktrees = draw(click(false)).0.unwrap();
        assert!(worktrees.is_empty());

        controller.delete_project(project, worktrees).unwrap();
        let workspace = &controller.workspace;
        assert_eq!(workspace.projects.len(), 1);
        assert_eq!(workspace.projects[0].id, other);
        assert_eq!(workspace.sessions.len(), 1);
        assert!(workspace.todos.is_empty());
        drop(controller);
        control
            .stop
            .store(true, std::sync::atomic::Ordering::Release);
        worker.join().unwrap().unwrap();
    }
}
