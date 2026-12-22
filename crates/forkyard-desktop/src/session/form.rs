use crate::shared::theme;
use eframe::egui::{self, RichText};
use forkyard_core::{ProjectId, Provider, SessionRole, Workspace};

pub enum FormAction {
    Start,
    Cancel,
}

pub struct NewSessionDialog {
    pub project: Option<ProjectId>,
    pub role: SessionRole,
    pub provider: Provider,
    models: crate::session::model_picker::ModelPicker,
    pub title: String,
    pub prompt: String,
    pub isolated: bool,
    pub error: Option<String>,
    focus_task: bool,
    base_project: Option<ProjectId>,
    base: String,
    branch_picker: crate::project::branch_picker::BranchPicker,
}

impl NewSessionDialog {
    pub fn new(
        project: ProjectId,
        role: SessionRole,
        default_provider: Option<Provider>,
        last_provider: Provider,
        default_worktree: bool,
    ) -> Self {
        let manager = role == SessionRole::Coordinator;
        Self {
            models: Default::default(),
            project: Some(project),
            role,
            provider: default_provider.unwrap_or(last_provider),
            title: if manager {
                "Manager".into()
            } else {
                String::new()
            },
            prompt: if manager {
                "Help me manage work across my projects. Start by listing the projects and sessions."
                    .into()
            } else {
                String::new()
            },
            isolated: !manager && default_worktree,
            error: None,
            focus_task: true,
            base_project: None,
            base: String::new(),
            branch_picker: Default::default(),
        }
    }

    /// Offer the models and effort levels the chosen agent's CLI reports.
    pub fn with_models(mut self, loader: crate::session::model_picker::ModelLoader) -> Self {
        self.models = crate::session::model_picker::ModelPicker::new(loader);
        self
    }

    pub fn model_options(&self) -> Option<forkyard_core::ModelOptions> {
        self.models.options(self.provider)
    }

    pub fn base_branch(&self) -> Option<String> {
        (self.role == SessionRole::Worker && self.isolated && !self.base.trim().is_empty())
            .then(|| self.base.trim().to_owned())
    }

    fn sync_base_branch(&mut self, workspace: &Workspace) {
        if self.base_project != self.project {
            self.base_project = self.project;
            self.base = workspace
                .projects
                .iter()
                .find(|p| Some(p.id) == self.project)
                .and_then(|p| p.base_branch())
                .unwrap_or_default()
                .to_owned();
        }
    }

    pub fn show(&mut self, ctx: &egui::Context, workspace: &Workspace) -> Option<FormAction> {
        let mut action = None;
        let response = theme::modal(ctx, "new_agent_dialog").show(ctx, |ui| {
            ui.set_width(492.0_f32.min((ctx.content_rect().width() - 64.0).max(200.0)));
            ui.spacing_mut().item_spacing = egui::vec2(12.0, 6.0);
            ui.spacing_mut().button_padding = egui::vec2(12.0, 6.0);
            let manager = self.role == SessionRole::Coordinator;
            form_header(
                ui,
                if manager {
                    "Start manager"
                } else {
                    "New session"
                },
            );
            if manager {
                ui.weak("Coordinate work across all your projects.");
            }
            ui.add_space(10.0);
            egui::ScrollArea::vertical()
                .id_salt("new_session_fields")
                .max_height((ctx.content_rect().height() - 194.0).max(120.0))
                .show(ui, |ui| self.fields(ui, workspace));
            ui.add_space(8.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add_enabled(
                        self.project.is_some(),
                        theme::primary(&format!("Start {}", self.provider.label())),
                    )
                    .clicked()
                {
                    action = Some(FormAction::Start);
                }
                if ui.button("Cancel").clicked() {
                    action = Some(FormAction::Cancel);
                }
            });
        });
        if response.should_close() {
            action = Some(FormAction::Cancel);
        }
        action
    }

    fn project_picker(&mut self, ui: &mut egui::Ui, workspace: &Workspace) {
        let label = theme::field_label(ui, theme::FieldIcon::Project, "Project");
        let project = workspace
            .projects
            .iter()
            .find(|p| Some(p.id) == self.project);
        let picker = theme::combo_box("launch_project")
            .selected_text(project.map_or("Choose a project", |p| p.name.as_str()))
            .width(ui.available_width())
            .truncate()
            .show_ui(ui, |ui| {
                for project in workspace.projects.iter().filter(|p| p.is_user_project()) {
                    if ui
                        .selectable_value(&mut self.project, Some(project.id), &project.name)
                        .on_hover_text(project.repository.display().to_string())
                        .changed()
                    {
                        self.error = None;
                    }
                }
            });
        let response = picker.response.labelled_by(label.id);
        if let Some(project) = project {
            response.on_hover_text(project.repository.display().to_string());
        }
    }

    fn agent_picker(&mut self, ui: &mut egui::Ui) {
        if agent_menu(ui, "launch_agent", &mut self.provider) {
            self.error = None;
        }
    }

    fn fields(&mut self, ui: &mut egui::Ui, workspace: &Workspace) {
        if self.role == SessionRole::Coordinator {
            self.agent_picker(ui);
        } else if ui.available_width() >= 320.0 {
            ui.columns(2, |columns| {
                self.project_picker(&mut columns[0], workspace);
                self.agent_picker(&mut columns[1]);
            });
        } else {
            self.project_picker(ui, workspace);
            self.agent_picker(ui);
        }
        self.sync_base_branch(workspace);
        self.models.set_provider(self.provider, ui.ctx());
        if self.models.offered() {
            ui.add_space(8.0);
            self.models.show(ui);
        }

        ui.add_space(8.0);
        let task_label = ui.strong("Task");
        let task = ui
            .add(
                egui::TextEdit::multiline(&mut self.prompt)
                    .hint_text("Describe a task, or leave blank to chat")
                    .desired_rows(3)
                    .margin(egui::Margin::symmetric(12, 9))
                    .desired_width(f32::INFINITY),
            )
            .labelled_by(task_label.id);
        if self.focus_task {
            task.request_focus();
            self.focus_task = false;
        }
        if task.changed() {
            self.error = None;
        }
        ui.add_space(8.0);
        let label = ui.strong("Session name");
        ui.add(
            egui::TextEdit::singleline(&mut self.title)
                .hint_text("Let the agent name it")
                .margin(egui::Margin::symmetric(12, 8))
                .desired_width(f32::INFINITY),
        )
        .labelled_by(label.id);
        if self.role == SessionRole::Worker {
            ui.add_space(8.0);
            egui::Frame::new()
                .fill(theme::canvas())
                .corner_radius(8)
                .inner_margin(egui::Margin::symmetric(12, 6))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    if ui.available_width() >= 400.0 {
                        ui.horizontal_top(|ui| self.worktree_options(ui, workspace));
                    } else {
                        self.worktree_options(ui, workspace);
                    }
                });
        }
        if let Some(error) = &self.error {
            ui.add(egui::Label::new(RichText::new(error).color(theme::wait())).wrap());
        }
    }

    fn worktree_options(&mut self, ui: &mut egui::Ui, workspace: &Workspace) {
        ui.checkbox(&mut self.isolated, "Create a new worktree")
            .on_hover_text("Give each Git repository its own branch and checkout. Other folders stay shared. Turn off to use the current folders and branches.");
        if self.isolated
            && let Some(project) = workspace
                .projects
                .iter()
                .find(|p| Some(p.id) == self.project)
        {
            self.branch_picker
                .set_repository(&project.repository, ui.ctx());
            let help = if project.additional_folders.is_empty() {
                "Fetches the latest remote base before creating your branch. Local-only branches use their committed state."
            } else {
                "Fetches the latest remote base for each repository. Additional repositories use their own project branches."
            };
            ui.add_space(6.0);
            ui.horizontal_top(|ui| {
                ui.horizontal(|ui| ui.weak("Base branch").on_hover_text(help));
                ui.vertical(|ui| {
                    self.branch_picker
                        .show(ui, &mut self.base, &project.favorite_base_branches);
                    crate::project::branch_picker::shortcuts(ui, &mut self.base, project);
                });
            });
        }
    }
}

/// A menu of every agent Forkyard can start. Returns true when the choice changed.
pub fn agent_menu(ui: &mut egui::Ui, id: &str, chosen: &mut Provider) -> bool {
    let label = theme::field_label(ui, theme::FieldIcon::Agent, "Agent");
    let mut changed = false;
    theme::combo_box(id)
        .selected_text(chosen.label())
        .width(ui.available_width())
        .truncate()
        .show_ui(ui, |ui| {
            for adapter in forkyard_agents::adapters() {
                let provider = adapter.provider();
                changed |= ui
                    .selectable_value(chosen, provider, provider.label())
                    .changed();
            }
        })
        .response
        .labelled_by(label.id);
    changed
}

pub fn form_header(ui: &mut egui::Ui, title: &str) {
    ui.horizontal(|ui| {
        theme::brand_mark(ui, 28.0);
        ui.heading(RichText::new(title).strong());
        close_button(ui);
    });
}

pub fn close_button(ui: &mut egui::Ui) {
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        if ui
            .add(egui::Button::new("×").frame_when_inactive(false))
            .on_hover_text("Close · Esc")
            .clicked()
        {
            ui.close();
        }
    });
}

pub fn dialog_header(ui: &mut egui::Ui, title: &str, subtitle: &str) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(title).size(26.0).strong());
        close_button(ui);
    });
    ui.label(RichText::new(subtitle).color(theme::subtle()));
    ui.add_space(18.0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manager_can_start_without_choosing_a_user_project() {
        let mut workspace = Workspace::default();
        let project = workspace
            .add_project("Manager", "/tmp/manager".into(), "")
            .unwrap();
        workspace.projects[0].manager = true;
        let mut dialog = NewSessionDialog::new(
            project,
            SessionRole::Coordinator,
            None,
            Provider::Codex,
            true,
        );
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let draw = |dialog: &mut NewSessionDialog, events| {
            let mut action = None;
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(960.0, 640.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| action = dialog.show(ui.ctx(), &workspace),
            );
            output.textures_delta.clear();
            (output, action)
        };
        for _ in 0..3 {
            draw(&mut dialog, vec![]);
        }
        let (output, _) = draw(&mut dialog, vec![]);
        let labels = output
            .shapes
            .iter()
            .filter_map(|shape| {
                if let egui::Shape::Text(text) = &shape.shape {
                    Some(text)
                } else {
                    None
                }
            })
            .collect::<Vec<_>>();
        assert!(!labels.iter().any(|text| matches!(
            text.galley.text(),
            "Project" | "Choose a project" | "Create a new worktree"
        )));
        let start = labels
            .iter()
            .find(|text| text.galley.text() == "Start Codex")
            .unwrap();
        let pos = egui::Rect::from_min_size(start.pos, start.galley.size()).center();
        let (_, action) = draw(
            &mut dialog,
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        assert!(matches!(action, Some(FormAction::Start)));
        assert!(!dialog.isolated);
    }

    #[test]
    fn project_selection_resets_the_base_but_session_overrides_do_not_change_defaults() {
        let mut workspace = Workspace::default();
        let first = workspace
            .add_project("First", std::env::temp_dir().join("first"), "main")
            .unwrap();
        let second = workspace
            .add_project("Second", std::env::temp_dir().join("second"), "stable")
            .unwrap();
        workspace.projects[0].default_base_branch = "develop".into();
        let mut dialog =
            NewSessionDialog::new(first, SessionRole::Worker, None, Provider::Codex, true);
        dialog.sync_base_branch(&workspace);
        assert_eq!(dialog.base_branch().as_deref(), Some("develop"));
        dialog.base = "main".into();
        dialog.sync_base_branch(&workspace);
        assert_eq!(dialog.base_branch().as_deref(), Some("main"));
        assert_eq!(workspace.projects[0].base_branch(), Some("develop"));
        dialog.isolated = false;
        assert!(dialog.base_branch().is_none());
        dialog.isolated = true;
        dialog.project = Some(second);
        dialog.sync_base_branch(&workspace);
        assert_eq!(dialog.base_branch().as_deref(), Some("stable"));
        dialog.project = Some(first);
        dialog.sync_base_branch(&workspace);
        assert_eq!(dialog.base_branch().as_deref(), Some("develop"));
        dialog.role = SessionRole::Coordinator;
        assert!(dialog.base_branch().is_none());
    }

    #[test]
    fn model_and_effort_are_chosen_from_what_the_agents_cli_offers() {
        let mut workspace = Workspace::default();
        let project = workspace
            .add_project("Project", "/tmp/project".into(), "main")
            .unwrap();
        let mut dialog =
            NewSessionDialog::new(project, SessionRole::Worker, None, Provider::Claude, false)
                .with_models(crate::session::model_picker::tests::loader());
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let draw = |dialog: &mut NewSessionDialog, events| {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(960.0, 640.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| {
                    dialog.show(ui.ctx(), &workspace);
                },
            );
            output.textures_delta.clear();
            output
        };
        let find = |output: &egui::FullOutput, label: &str| {
            output.shapes.iter().find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == label => {
                    Some(egui::Rect::from_min_size(text.pos, text.galley.size()).center())
                }
                _ => None,
            })
        };
        // Click a label, then let the menu it opens or closes settle. Press
        // and release arrive in separate frames, as they do from a person: in
        // one frame egui raises the dialog over a menu it has shown before.
        let click_at = |dialog: &mut NewSessionDialog, pos: egui::Pos2| {
            for pressed in [true, false] {
                draw(
                    dialog,
                    vec![
                        egui::Event::PointerMoved(pos),
                        egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                );
            }
            for _ in 0..3 {
                draw(dialog, vec![]);
            }
            draw(dialog, vec![])
        };
        let click = |dialog: &mut NewSessionDialog, label: &str| {
            let output = draw(dialog, vec![]);
            let pos = find(&output, label).unwrap_or_else(|| panic!("Missing {label}"));
            click_at(dialog, pos)
        };
        let effort = |dialog: &NewSessionDialog| {
            dialog
                .model_options()
                .and_then(|options| options.reasoning_effort)
        };
        for _ in 0..3 {
            draw(&mut dialog, vec![]);
        }
        let output = draw(&mut dialog, vec![]);
        assert!(find(&output, "Model").is_some() && find(&output, "Effort").is_some());
        assert!(dialog.model_options().is_none());

        // The first "Default" is the model's. Its list arrives from a thread.
        let mut menu = click(&mut dialog, "Default");
        for _ in 0..400 {
            if find(&menu, "Fable 5.2").is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
            menu = draw(&mut dialog, vec![]);
        }
        // Newest first, as the CLI listed them, under Forkyard's own "Default".
        let top = |label| find(&menu, label).unwrap().y;
        assert!(top("Opus 5.5") < top("Fable 5.2") && top("Fable 5.2") < top("Haiku 4.5"));
        click(&mut dialog, "Fable 5.2");
        assert_eq!(
            dialog.model_options(),
            Some(forkyard_core::ModelOptions {
                model: Some("fable".into()),
                reasoning_effort: None,
            })
        );

        // Effort is a slider over the levels Fable takes, lowest first. It
        // takes two, so the far end is "high" and nothing is beyond it.
        let stop =
            |level, count| crate::session::model_picker::tests::effort_stop(&ctx, level, count);
        let output = click_at(&mut dialog, stop(1, 2));
        assert_eq!(effort(&dialog).as_deref(), Some("high"));
        // The level is named beside the slider's label.
        assert!(find(&output, "high").is_some() && find(&output, "max").is_none());
        click_at(&mut dialog, stop(0, 2));
        assert_eq!(effort(&dialog).as_deref(), Some("low"));
        // The model now shows its name, so the one "Default" is the effort's:
        // it leaves the level to the agent.
        click(&mut dialog, "Default");
        assert!(effort(&dialog).is_none());
        click_at(&mut dialog, stop(1, 2));
        assert_eq!(effort(&dialog).as_deref(), Some("high"));

        // A level the next model also takes stays chosen. One it does not
        // take is not carried over, and a model with no levels has no slider
        // to set.
        click(&mut dialog, "Fable 5.2");
        click(&mut dialog, "Opus 5.5");
        assert_eq!(effort(&dialog).as_deref(), Some("high"));
        click(&mut dialog, "Opus 5.5");
        click(&mut dialog, "Haiku 4.5");
        click_at(&mut dialog, stop(0, 1));
        assert_eq!(
            dialog.model_options(),
            Some(forkyard_core::ModelOptions {
                model: Some("claude-haiku-4-5".into()),
                reasoning_effort: None,
            })
        );

        // Any other model ID can be typed.
        click(&mut dialog, "Haiku 4.5");
        click(&mut dialog, "Search or type a model ID…");
        draw(&mut dialog, vec![egui::Event::Text("claude-next".into())]);
        click(&mut dialog, "Use “claude-next”");
        assert_eq!(
            dialog.model_options().unwrap().model.as_deref(),
            Some("claude-next")
        );

        // The choice belongs to the agent it was made for.
        dialog.provider = Provider::Codex;
        assert!(dialog.model_options().is_none());
        let output = draw(&mut dialog, vec![]);
        assert!(find(&output, "claude-next").is_none() && find(&output, "Model").is_some());
        dialog.provider = Provider::Antigravity;
        for _ in 0..3 {
            draw(&mut dialog, vec![]);
        }
        let output = draw(&mut dialog, vec![]);
        assert!(find(&output, "Model").is_none() && find(&output, "Effort").is_none());
        assert!(find(&output, "Start Antigravity").is_some());
    }

    #[test]
    fn agent_and_worktree_choices_override_only_the_current_session() {
        let directory = tempfile::tempdir().unwrap();
        let mut settings = forkyard_backend::settings::Settings::load(directory.path()).unwrap();
        settings.default_provider = Some(Provider::Claude);
        settings.save(directory.path()).unwrap();
        let mut workspace = Workspace::default();
        let project = workspace
            .add_project(
                "A project with a long descriptive name that must fit in the dialog",
                "/tmp/a/long/project/path/for/checking/the/dialog".into(),
                "main",
            )
            .unwrap();
        for size in [
            egui::vec2(400.0, 720.0),
            egui::vec2(960.0, 640.0),
            egui::vec2(1240.0, 820.0),
        ] {
            let ctx = egui::Context::default();
            theme::install(&ctx);
            let mut dialog = NewSessionDialog::new(
                project,
                SessionRole::Worker,
                settings.default_provider,
                Provider::Codex,
                settings.default_worktree,
            );
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
            let draw = |dialog: &mut NewSessionDialog, events| {
                let mut action = None;
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(screen),
                        events,
                        ..Default::default()
                    },
                    |ui| action = dialog.show(ui.ctx(), &workspace),
                );
                output.textures_delta.clear();
                (output, action)
            };
            for _ in 0..3 {
                draw(&mut dialog, vec![]);
            }
            let (output, _) = draw(&mut dialog, vec![]);
            let visible_text = |output: &egui::FullOutput, label: &str| {
                output
                    .shapes
                    .iter()
                    .find_map(|shape| {
                        if let egui::Shape::Text(text) = &shape.shape
                            && text.galley.text() == label
                        {
                            let rect = egui::Rect::from_min_size(text.pos, text.galley.size());
                            assert!(
                                screen.contains_rect(rect),
                                "{label} outside {screen:?}: {rect:?}"
                            );
                            assert!(
                                shape.clip_rect.contains_rect(rect),
                                "{label} clipped at {size:?}"
                            );
                            Some(rect)
                        } else {
                            None
                        }
                    })
                    .unwrap_or_else(|| panic!("Missing {label}"))
            };
            let bounds = ctx.memory(|m| m.area_rect(egui::Id::unique("new_agent_dialog")).unwrap());
            assert!(
                screen.contains_rect(bounds),
                "Dialog outside viewport: {bounds:?}"
            );
            if size.x >= 960.0 {
                assert!(
                    (512.0..=560.0).contains(&bounds.width()),
                    "Unexpected desktop dialog width: {bounds:?}"
                );
            }
            for label in [
                "Project",
                "Agent",
                "Task",
                "Session name",
                "Base branch",
                "Start Claude Code",
            ] {
                visible_text(&output, label);
            }
            let click = |pos| {
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::NONE,
                    },
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: false,
                        modifiers: egui::Modifiers::NONE,
                    },
                ]
            };
            draw(
                &mut dialog,
                click(visible_text(&output, "Claude Code").center()),
            );
            draw(&mut dialog, vec![]);
            let (menu, _) = draw(&mut dialog, vec![]);
            for adapter in forkyard_agents::adapters() {
                visible_text(&menu, adapter.provider().label());
            }
            draw(
                &mut dialog,
                click(visible_text(&menu, "Antigravity").center()),
            );
            let (output, _) = draw(&mut dialog, vec![]);
            let choice = visible_text(&output, "Create a new worktree");
            draw(&mut dialog, click(choice.center()));
            assert!(!dialog.isolated);
            let (output, _) = draw(&mut dialog, vec![]);
            let start = visible_text(&output, "Start Antigravity");
            let (_, action) = draw(&mut dialog, click(start.center()));
            assert!(matches!(action, Some(FormAction::Start)));
            assert_eq!(dialog.project, Some(project));
            let saved = forkyard_backend::settings::Settings::load(directory.path()).unwrap();
            let next = NewSessionDialog::new(
                project,
                SessionRole::Worker,
                saved.default_provider,
                dialog.provider,
                saved.default_worktree,
            );
            assert_eq!(next.provider, Provider::Claude);
            assert!(next.isolated);
            let no_preference =
                NewSessionDialog::new(project, SessionRole::Worker, None, dialog.provider, true);
            assert_eq!(no_preference.provider, Provider::Antigravity);
        }
    }
}
