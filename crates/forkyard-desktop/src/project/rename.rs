//! Asks for a project's new name.
use crate::shared::theme;
use eframe::egui::{self, RichText};
use forkyard_core::{Project, ProjectId};

pub struct ProjectRenameDialog {
    pub project: ProjectId,
    name: String,
    focus: bool,
    pub error: Option<String>,
}

impl ProjectRenameDialog {
    pub fn new(project: &Project) -> Self {
        Self {
            project: project.id,
            name: project.name.clone(),
            focus: true,
            error: None,
        }
    }

    /// Returns the name to save, and whether the user dismissed the dialog.
    pub fn show(&mut self, ctx: &egui::Context) -> (Option<String>, bool) {
        let mut saved = None;
        let response = theme::modal(ctx, "project_rename_dialog").show(ctx, |ui| {
            ui.set_width(420.0_f32.min(ctx.content_rect().width() - 64.0));
            ui.heading("Rename project");
            ui.add_space(8.0);
            ui.label("Project name");
            let (field, enter) =
                theme::name_field(ui, "rename_project_input", &mut self.name, &mut self.focus);
            if field.changed() {
                self.error = None;
            }
            ui.add_space(2.0);
            ui.label(
                RichText::new(
                    "Only the name Forkyard shows changes. The project's folder keeps its own.",
                )
                .small()
                .color(theme::subtle()),
            );
            if let Some(error) = &self.error {
                ui.add_space(8.0);
                ui.colored_label(theme::red(), error);
            }
            ui.add_space(18.0);
            ui.horizontal(|ui| {
                if ui.button("Cancel").clicked() {
                    ui.close();
                }
                let valid = !self.name.trim().is_empty();
                if ui.add_enabled(valid, theme::primary("Save name")).clicked() || (enter && valid)
                {
                    saved = Some(self.name.trim().to_owned());
                }
            });
        });
        (saved, response.should_close())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use forkyard_core::Workspace;

    fn key(key: egui::Key) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }
    }

    #[test]
    fn typing_replaces_the_old_name_and_enter_saves_the_new_one() {
        let mut workspace = Workspace::default();
        workspace
            .add_project("Storefront", std::env::temp_dir().join("storefront"), "")
            .unwrap();
        let mut dialog = ProjectRenameDialog::new(&workspace.projects[0]);
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let draw = |dialog: &mut ProjectRenameDialog, events| {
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
            result
        };
        for _ in 0..3 {
            assert_eq!(draw(&mut dialog, vec![]), (None, false));
        }
        // The old name is selected, so what is typed takes its place.
        draw(&mut dialog, vec![egui::Event::Text("  ".into())]);
        assert_eq!(dialog.name, "  ");
        // A name of spaces is not one to save.
        assert_eq!(
            draw(&mut dialog, vec![key(egui::Key::Enter)]),
            (None, false)
        );
        dialog.error = Some("Another project is already called Shop".into());
        draw(&mut dialog, vec![egui::Event::Text("Back office ".into())]);
        assert!(dialog.error.is_none());
        assert_eq!(
            draw(&mut dialog, vec![key(egui::Key::Enter)]),
            (Some("Back office".into()), false)
        );
        // Escape leaves the project as it was.
        assert_eq!(
            draw(&mut dialog, vec![key(egui::Key::Escape)]),
            (None, true)
        );
    }
}
