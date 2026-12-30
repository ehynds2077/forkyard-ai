use crate::shared::theme;
use eframe::egui::{self, RichText};
use forkyard_core::{
    AgentPreset, MAX_AGENT_PRESETS, ProjectId, Provider, SessionRole, Todo, Workspace,
};
use uuid::Uuid;

pub enum FormAction {
    Start,
    Cancel,
    /// Keep these presets in place of the saved ones.
    SavePresets(Vec<AgentPreset>),
}

/// The choice beside the presets, of an agent, model and effort picked by hand.
const CUSTOM: &str = "Custom";

pub struct NewSessionDialog {
    pub project: Option<ProjectId>,
    pub role: SessionRole,
    pub provider: Provider,
    models: crate::session::model_picker::ModelPicker,
    presets: Vec<AgentPreset>,
    /// The preset the session starts with, in place of the agent, model and
    /// effort picked by hand. `None` is Custom.
    preset: Option<usize>,
    /// The name being given to the preset the pickers would save.
    preset_name: String,
    focus_preset_name: bool,
    pub title: String,
    pub prompt: String,
    /// The todo the session is started for, which is to be its own.
    pub for_todo: Option<Uuid>,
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
            presets: vec![],
            preset: None,
            preset_name: String::new(),
            focus_preset_name: false,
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
            for_todo: None,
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

    /// Offer the saved presets, starting on the one named `chosen`.
    pub fn with_presets(mut self, presets: &[AgentPreset], chosen: Option<&str>) -> Self {
        self.presets = presets.to_vec();
        self.choose_preset(chosen);
        self
    }

    /// The presets as they are now saved. The chosen one stays chosen while
    /// it is among them. Once it is gone, removed in another window perhaps,
    /// what it chose stays chosen by hand.
    pub fn set_presets(&mut self, presets: &[AgentPreset]) {
        if self.presets == presets {
            return;
        }
        let chosen = self.preset().map(|preset| preset.name.clone());
        if !presets
            .iter()
            .any(|kept| Some(&kept.name) == chosen.as_ref())
        {
            self.customize();
        }
        self.presets = presets.to_vec();
        self.choose_preset(chosen.as_deref());
    }

    fn choose_preset(&mut self, name: Option<&str>) {
        self.preset = name.and_then(|name| self.presets.iter().position(|p| p.name == name));
        if let Some(preset) = self.preset() {
            self.provider = preset.provider;
        }
    }

    /// The preset the session starts with, unless its agent is picked by hand.
    pub fn preset(&self) -> Option<&AgentPreset> {
        self.preset.and_then(|index| self.presets.get(index))
    }

    /// Pick the agent by hand, starting from what the chosen preset has.
    fn customize(&mut self) {
        if let Some(preset) = self.preset().cloned() {
            self.provider = preset.provider;
            self.models.choose(preset.provider, preset.options());
        }
        self.preset = None;
    }

    /// What the pickers hold, as a preset of this name.
    fn picked(&self, name: &str) -> AgentPreset {
        let options = self.models.options(self.provider).unwrap_or_default();
        AgentPreset {
            name: name.trim().to_owned(),
            provider: self.provider,
            model: options.model.unwrap_or_default(),
            reasoning_effort: options.reasoning_effort.unwrap_or_default(),
        }
    }

    /// A name to offer for what the pickers hold: "Opus 5.5 · high".
    fn suggested_name(&self) -> String {
        let picked = self.picked("");
        let what = self
            .models
            .model_name()
            .filter(|_| !picked.model.is_empty())
            .unwrap_or(self.provider.label());
        let name = if picked.reasoning_effort.is_empty() {
            what.to_owned()
        } else {
            format!("{what} · {}", picked.reasoning_effort)
        };
        name.chars().take(NAME_LIMIT).collect()
    }

    /// A preset is sent as it was saved: its agent's CLI decides what a model
    /// or level it no longer lists means.
    pub fn model_options(&self) -> Option<forkyard_core::ModelOptions> {
        match self.preset() {
            Some(preset) => preset.options(),
            None => self.models.options(self.provider),
        }
    }

    /// The todo the new session is given: the one it is started for, while
    /// that is still to do on the list of the project chosen here.
    pub fn todo_to_give<'a>(&self, workspace: &'a Workspace) -> Option<&'a Todo> {
        let project = self.project.filter(|_| self.role == SessionRole::Worker)?;
        let todo = workspace
            .todos
            .iter()
            .find(|todo| Some(todo.id) == self.for_todo)?;
        crate::todo::for_new_session(todo, project).then_some(todo)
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
            let changed = egui::ScrollArea::vertical()
                .id_salt("new_session_fields")
                .max_height((ctx.content_rect().height() - 194.0).max(120.0))
                .show(ui, |ui| self.fields(ui, workspace))
                .inner;
            if let Some(presets) = changed {
                action = Some(FormAction::SavePresets(presets));
            }
            ui.add_space(8.0);
            // As tall as its buttons, and no taller: given the room that is
            // left, the row keeps the dialog at its tallest once the pickers
            // above have gone.
            let row = egui::vec2(ui.available_width(), 36.0);
            let right = egui::Layout::right_to_left(egui::Align::Center);
            ui.allocate_ui_with_layout(row, right, |ui| {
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

    /// Draws the form. Returns the presets to keep, when one was saved or
    /// removed.
    fn fields(&mut self, ui: &mut egui::Ui, workspace: &Workspace) -> Option<Vec<AgentPreset>> {
        let mut changed = None;
        let worker = self.role != SessionRole::Coordinator;
        if self.presets.is_empty() {
            if !worker {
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
        } else {
            // The presets take a row of their own, under the project.
            if worker {
                self.project_picker(ui, workspace);
                ui.add_space(8.0);
            }
            let label = theme::field_label(ui, theme::FieldIcon::Agent, "Agent");
            self.preset_chips(ui);
            if self.preset.is_some() {
                changed = self.preset_summary(ui);
            } else {
                let (menu, picked) = agent_combo(ui, "launch_agent", &mut self.provider);
                menu.labelled_by(label.id);
                if picked {
                    self.error = None;
                }
            }
        }
        self.sync_base_branch(workspace);
        if self.preset.is_none() {
            self.models.set_provider(self.provider, ui.ctx());
            if self.models.offered() {
                ui.add_space(8.0);
                self.models.show(ui);
            }
            changed = changed.or(self.save_as_preset(ui));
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
        if let Some(todo) = self.todo_to_give(workspace) {
            let note = format!(
                "The todo “{}” moves to this session's list when it starts.",
                todo.title
            );
            ui.add(egui::Label::new(RichText::new(note).small().color(theme::subtle())).wrap());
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
        changed
    }

    /// The saved presets and Custom, one of which is chosen.
    fn preset_chips(&mut self, ui: &mut egui::Ui) {
        let mut clicked = None;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
            for (index, preset) in self.presets.iter().enumerate() {
                if chip(ui, &preset.name, self.preset == Some(index))
                    .on_hover_text(summary(preset))
                    .clicked()
                {
                    clicked = Some(Some(index));
                }
            }
            if chip(ui, CUSTOM, self.preset.is_none())
                .on_hover_text("Choose the agent, model and effort yourself")
                .clicked()
            {
                clicked = Some(None);
            }
        });
        match clicked {
            Some(Some(index)) => {
                self.preset = Some(index);
                self.provider = self.presets[index].provider;
            }
            Some(None) => self.customize(),
            None => return,
        }
        self.error = None;
    }

    /// What the chosen preset starts, and a way to be rid of it. Returns the
    /// presets that are left when it is removed.
    fn preset_summary(&mut self, ui: &mut egui::Ui) -> Option<Vec<AgentPreset>> {
        let preset = self.preset()?.clone();
        let mut remove = false;
        egui::Sides::new().shrink_left().truncate().show(
            ui,
            |ui| {
                ui.label(RichText::new(summary(&preset)).color(theme::subtle()));
            },
            |ui| {
                remove = ui
                    .add(
                        egui::Button::new(RichText::new("Remove").small().color(theme::subtle()))
                            .frame_when_inactive(false),
                    )
                    .on_hover_text("Forget this preset. What it chose stays chosen, under Custom.")
                    .clicked();
            },
        );
        remove.then(|| {
            self.customize();
            self.presets.retain(|kept| kept.name != preset.name);
            self.error = None;
            self.presets.clone()
        })
    }

    /// Under the pickers: saves what they hold as a preset, once it is named.
    /// Returns the presets to keep when it is.
    fn save_as_preset(&mut self, ui: &mut egui::Ui) -> Option<Vec<AgentPreset>> {
        let picked = self.picked("");
        let saved = self
            .presets
            .iter()
            .find(|preset| preset.same_choice(&picked))
            .map(|preset| preset.name.clone());
        let mut name = None;
        let row = egui::vec2(ui.available_width(), 24.0);
        let right = egui::Layout::right_to_left(egui::Align::Center);
        ui.allocate_ui_with_layout(row, right, |ui| {
            if let Some(saved) = saved {
                let note = format!("Saved as “{saved}”");
                ui.add(egui::Label::new(RichText::new(note).color(theme::subtle())).truncate());
                return;
            }
            let button = star_button(ui, "Save as preset").on_hover_text(
                "Keep this agent, model and effort to start a session with in one click",
            );
            if button.clicked() {
                self.preset_name = self.suggested_name();
                self.focus_preset_name = true;
            }
            // A small form, not a menu: it opens under the button's end,
            // inside the dialog, and a click in its field leaves it open.
            egui::Popup::from_toggle_button_response(&button)
                .align(egui::RectAlign::BOTTOM_END)
                .gap(4.0)
                .frame(egui::Frame::popup(ui.style()).inner_margin(12))
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                .show(|ui| name = self.name_preset(ui, &picked));
        });
        let preset = AgentPreset {
            name: name?,
            ..picked
        };
        match self.presets.iter_mut().find(|p| p.name == preset.name) {
            Some(replaced) => *replaced = preset.clone(),
            None => self.presets.push(preset.clone()),
        }
        self.choose_preset(Some(&preset.name));
        self.error = None;
        Some(self.presets.clone())
    }

    /// The form that names a preset. Returns the name once it is given.
    fn name_preset(&mut self, ui: &mut egui::Ui, picked: &AgentPreset) -> Option<String> {
        ui.set_width(260.0);
        ui.spacing_mut().item_spacing.y = 8.0;
        let label = ui.strong("Name this preset");
        let id = egui::Id::unique("launch_preset_name");
        let enter = ui.memory(|memory| memory.has_focus(id))
            && ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
        let mut field = egui::TextEdit::singleline(&mut self.preset_name)
            .id(id)
            .char_limit(NAME_LIMIT)
            .margin(egui::Margin::symmetric(10, 7))
            .desired_width(f32::INFINITY)
            .show(ui);
        egui::Response::clone(&field.response).labelled_by(label.id);
        ui.add(
            egui::Label::new(
                RichText::new(summary(picked))
                    .small()
                    .color(theme::subtle()),
            )
            .wrap(),
        );
        if std::mem::take(&mut self.focus_preset_name) {
            field.response.request_focus();
            let all = egui::text::CCursorRange::select_all_str(&self.preset_name);
            field.state.cursor.set_char_range(Some(all));
            field.state.store(ui.ctx(), id);
        }
        let name = self.preset_name.trim();
        let replaces = self.presets.iter().any(|preset| preset.name == name);
        let problem = if name.eq_ignore_ascii_case(CUSTOM) {
            Some("Custom is taken: it is the choice beside your presets.".to_owned())
        } else if !replaces && self.presets.len() >= MAX_AGENT_PRESETS {
            Some(format!("Forkyard keeps up to {MAX_AGENT_PRESETS} presets."))
        } else {
            None
        };
        if let Some(problem) = &problem {
            ui.add(egui::Label::new(RichText::new(problem).small().color(theme::wait())).wrap());
        }
        let ready = !name.is_empty() && problem.is_none();
        let save = if replaces {
            "Replace preset"
        } else {
            "Save preset"
        };
        let save = ui
            .with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                ui.spacing_mut().button_padding = egui::vec2(12.0, 5.0);
                ui.add_enabled(ready, theme::primary(save).min_size(egui::vec2(0.0, 30.0)))
            })
            .inner;
        if ready && (enter || save.clicked()) {
            ui.close();
            return Some(name.to_owned());
        }
        None
    }

    fn worktree_options(&mut self, ui: &mut egui::Ui, workspace: &Workspace) {
        ui.checkbox(&mut self.isolated, "Create a new worktree")
            .on_hover_text("Give each Git repository its own branch and checkout. Other folders stay shared. Turn off to use the current folders and branches.");
        let Some(project) = workspace
            .projects
            .iter()
            .find(|p| Some(p.id) == self.project)
        else {
            return;
        };
        if self.isolated {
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
        } else if workspace
            .projects
            .iter()
            .any(|p| p.id != project.id && p.repository == project.repository)
        {
            ui.add(egui::Label::new(RichText::new("This folder is shared by several projects. Without a worktree, the session uses the branch currently checked out.").small().color(theme::wait())).wrap());
        }
    }
}

/// As long as a preset's name can be.
const NAME_LIMIT: usize = 40;

/// What a preset starts, to read: "Claude Code · opus · high effort".
pub fn summary(preset: &AgentPreset) -> String {
    let mut parts = vec![preset.provider.label().to_owned()];
    if forkyard_agents::adapter(preset.provider).takes_model_options() {
        parts.push(if preset.model.is_empty() {
            "default model".into()
        } else {
            preset.model.clone()
        });
        parts.push(if preset.reasoning_effort.is_empty() {
            "default effort".into()
        } else {
            format!("{} effort", preset.reasoning_effort)
        });
    }
    parts.join(" · ")
}

/// One of a row of choices, drawn as the effort slider draws its Default.
fn chip(ui: &mut egui::Ui, name: &str, chosen: bool) -> egui::Response {
    let font = egui::TextStyle::Button.resolve(ui.style());
    let text = ui
        .painter()
        .layout_no_wrap(name.to_owned(), font, theme::title());
    let size = egui::vec2(text.size().x + 22.0, 24.0);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::RadioButton, ui.is_enabled(), chosen, name)
    });
    let (fill, outline, color) = if chosen {
        (theme::select(), theme::accent(), theme::title())
    } else if response.hovered() {
        (theme::hover(), theme::subtle(), theme::title())
    } else {
        (egui::Color32::TRANSPARENT, theme::edge(), theme::subtle())
    };
    let painter = ui.painter();
    painter.rect(
        rect,
        12,
        fill,
        egui::Stroke::new(1.0, outline),
        egui::StrokeKind::Inside,
    );
    painter.galley_with_override_text_color(rect.center() - text.size() / 2.0, text, color);
    if response.has_focus() {
        painter.rect_stroke(
            rect.expand(2.0),
            14,
            egui::Stroke::new(1.0, theme::accent()),
            egui::StrokeKind::Inside,
        );
    }
    response
}

/// A quiet button with the presets' star before its name.
fn star_button(ui: &mut egui::Ui, name: &str) -> egui::Response {
    let font = egui::TextStyle::Button.resolve(ui.style());
    let text = ui
        .painter()
        .layout_no_wrap(name.to_owned(), font, theme::title());
    let size = egui::vec2(text.size().x + 36.0, 24.0);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), name));
    let lit = response.hovered() || response.has_focus();
    let painter = ui.painter();
    if lit {
        painter.rect_filled(rect, 6, theme::hover());
    }
    let icon = theme::FieldIcon::Preset;
    theme::paint_field_icon(
        ui,
        rect.left_center() + egui::vec2(14.0, 0.0),
        icon,
        icon.color(),
    );
    painter.galley_with_override_text_color(
        egui::pos2(rect.left() + 27.0, rect.center().y - text.size().y / 2.0),
        text,
        if lit { theme::title() } else { theme::subtle() },
    );
    response
}

/// A menu of every agent Forkyard can start. Returns true when the choice changed.
pub fn agent_menu(ui: &mut egui::Ui, id: &str, chosen: &mut Provider) -> bool {
    let label = theme::field_label(ui, theme::FieldIcon::Agent, "Agent");
    let (menu, changed) = agent_combo(ui, id, chosen);
    menu.labelled_by(label.id);
    changed
}

/// The menu without its name, and whether the choice changed.
fn agent_combo(ui: &mut egui::Ui, id: &str, chosen: &mut Provider) -> (egui::Response, bool) {
    let mut changed = false;
    let menu = theme::combo_box(id)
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
        .response;
    (menu, changed)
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
    fn a_session_started_for_a_todo_takes_it_off_the_chosen_projects_list() {
        use forkyard_core::{TodoKind, TodoOwner};
        let mut workspace = Workspace::default();
        let first = workspace
            .add_project("First", std::env::temp_dir().join("first"), "main")
            .unwrap();
        let second = workspace
            .add_project("Second", std::env::temp_dir().join("second"), "main")
            .unwrap();
        let todo = workspace
            .add_todo(
                TodoOwner::Project(first),
                TodoKind::Todo,
                "Fix the sidebar",
                "",
            )
            .unwrap();
        let mut dialog =
            NewSessionDialog::new(first, SessionRole::Worker, None, Provider::Codex, false);
        let ctx = egui::Context::default();
        theme::install(&ctx);
        // Whether the dialog says the todo moves to the session.
        let says = |dialog: &mut NewSessionDialog, workspace: &Workspace| {
            let mut said = false;
            for _ in 0..3 {
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(960.0, 640.0),
                        )),
                        ..Default::default()
                    },
                    |ui| {
                        dialog.show(ui.ctx(), workspace);
                    },
                );
                output.textures_delta.clear();
                said = output.shapes.iter().any(|shape| {
                    matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text()
                        == "The todo “Fix the sidebar” moves to this session's list when it starts.")
                });
            }
            said
        };
        let given = |dialog: &NewSessionDialog, workspace: &Workspace| {
            dialog.todo_to_give(workspace).map(|todo| todo.id)
        };
        // An ordinary new session takes no todo.
        assert_eq!(given(&dialog, &workspace), None);
        assert!(!says(&mut dialog, &workspace));

        dialog.for_todo = Some(todo);
        assert_eq!(given(&dialog, &workspace), Some(todo));
        assert!(says(&mut dialog, &workspace));
        // A session in another project starts with the task, and leaves the todo.
        dialog.project = Some(second);
        assert_eq!(given(&dialog, &workspace), None);
        assert!(!says(&mut dialog, &workspace));
        dialog.project = Some(first);
        assert_eq!(given(&dialog, &workspace), Some(todo));
        // So does one started after the todo was done or taken.
        workspace.complete_todo(todo, true).unwrap();
        assert_eq!(given(&dialog, &workspace), None);
        assert!(!says(&mut dialog, &workspace));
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

    fn preset(name: &str, provider: Provider, model: &str, effort: &str) -> AgentPreset {
        AgentPreset {
            name: name.into(),
            provider,
            model: model.into(),
            reasoning_effort: effort.into(),
        }
    }

    #[test]
    fn a_saved_preset_is_one_click_and_custom_picks_by_hand() {
        let mut workspace = Workspace::default();
        let project = workspace
            .add_project("Project", "/tmp/project".into(), "main")
            .unwrap();
        let mut dialog =
            NewSessionDialog::new(project, SessionRole::Worker, None, Provider::Claude, false)
                .with_models(crate::session::model_picker::tests::loader())
                .with_presets(&[], None);
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let draw = |dialog: &mut NewSessionDialog, events| {
            let mut action = None;
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(960.0, 900.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| action = dialog.show(ui.ctx(), &workspace),
            );
            output.textures_delta.clear();
            (output, action)
        };
        let find = |output: &egui::FullOutput, label: &str| {
            output.shapes.iter().find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == label => {
                    Some(egui::Rect::from_min_size(text.pos, text.galley.size()).center())
                }
                _ => None,
            })
        };
        // A click, as a person makes it, and the frames in which what it
        // opens settles. Returns the last frame, and the presets the dialog
        // asked to have kept along the way.
        let click_at = |dialog: &mut NewSessionDialog, pos: egui::Pos2| {
            let mut kept = None;
            let mut frame = |dialog: &mut NewSessionDialog, events| {
                let (output, action) = draw(dialog, events);
                if let Some(FormAction::SavePresets(presets)) = action {
                    kept = Some(presets);
                }
                output
            };
            for pressed in [true, false] {
                frame(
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
                frame(dialog, vec![]);
            }
            let output = frame(dialog, vec![]);
            (output, kept)
        };
        let click = |dialog: &mut NewSessionDialog, label: &str| {
            let (output, _) = draw(dialog, vec![]);
            let pos = find(&output, label).unwrap_or_else(|| panic!("Missing {label}"));
            click_at(dialog, pos)
        };
        let stop =
            |level, count| crate::session::model_picker::tests::effort_stop(&ctx, level, count);
        for _ in 0..3 {
            draw(&mut dialog, vec![]);
        }

        // With nothing saved the dialog is the one it was, with a way to
        // keep what its pickers hold.
        let (output, _) = draw(&mut dialog, vec![]);
        assert!(find(&output, "Save as preset").is_some() && find(&output, CUSTOM).is_none());
        let (mut menu, _) = click(&mut dialog, "Default");
        for _ in 0..400 {
            if find(&menu, "Fable 5.2").is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
            menu = draw(&mut dialog, vec![]).0;
        }
        click(&mut dialog, "Fable 5.2");
        click_at(&mut dialog, stop(1, 2));

        // Saving asks for a name, and offers one made of the choice.
        let (form, kept) = click(&mut dialog, "Save as preset");
        assert!(find(&form, "Name this preset").is_some() && kept.is_none());
        assert_eq!(dialog.preset_name, "Fable 5.2 · high");
        let (output, kept) = click(&mut dialog, "Save preset");
        let fable = preset("Fable 5.2 · high", Provider::Claude, "fable", "high");
        assert_eq!(kept, Some(vec![fable.clone()]));

        // The presets now head the dialog. The one just saved is chosen, and
        // says what it starts where the pickers were.
        assert_eq!(dialog.preset(), Some(&fable));
        assert_eq!(dialog.model_options(), fable.options());
        assert!(find(&output, CUSTOM).is_some() && find(&output, "Name this preset").is_none());
        assert!(find(&output, "Claude Code · fable · high effort").is_some());
        assert!(find(&output, "Model").is_none() && find(&output, "Save as preset").is_none());

        // Custom brings the pickers back, holding what the preset chose.
        let (output, kept) = click(&mut dialog, CUSTOM);
        assert!(dialog.preset().is_none() && kept.is_none());
        assert_eq!(dialog.model_options(), fable.options());
        assert!(find(&output, "Model").is_some() && find(&output, "Effort").is_some());
        assert!(find(&output, "Saved as “Fable 5.2 · high”").is_some());
        // A choice that differs from every preset can be saved in its turn.
        let (output, _) = click_at(&mut dialog, stop(0, 2));
        let low = dialog.model_options().unwrap();
        assert_eq!(low.reasoning_effort.as_deref(), Some("low"));
        assert!(find(&output, "Save as preset").is_some());

        // The preset is one click away again, and starts what it saved.
        click(&mut dialog, "Fable 5.2 · high");
        assert_eq!(dialog.preset(), Some(&fable));
        assert_eq!(dialog.model_options(), fable.options());

        // Removing it leaves its choice in the pickers, and the dialog as it
        // is with nothing saved.
        let (output, kept) = click(&mut dialog, "Remove");
        assert_eq!(kept, Some(vec![]));
        assert!(dialog.preset().is_none());
        assert_eq!(dialog.model_options(), fable.options());
        assert!(find(&output, CUSTOM).is_none() && find(&output, "Save as preset").is_some());
    }

    #[test]
    fn a_name_can_replace_a_preset_but_cannot_be_custom() {
        let mut workspace = Workspace::default();
        let project = workspace
            .add_project("Project", "/tmp/project".into(), "main")
            .unwrap();
        let quick = preset("Quick", Provider::Pi, "", "");
        let mut dialog = NewSessionDialog::new(
            project,
            SessionRole::Worker,
            None,
            Provider::Antigravity,
            false,
        )
        .with_presets(std::slice::from_ref(&quick), None);
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let draw = |dialog: &mut NewSessionDialog, events| {
            let mut action = None;
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(960.0, 900.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| action = dialog.show(ui.ctx(), &workspace),
            );
            output.textures_delta.clear();
            (output, action)
        };
        let find = |output: &egui::FullOutput, label: &str| {
            output.shapes.iter().find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == label => {
                    Some(egui::Rect::from_min_size(text.pos, text.galley.size()).center())
                }
                _ => None,
            })
        };
        let click = |dialog: &mut NewSessionDialog, label: &str| {
            let (output, _) = draw(dialog, vec![]);
            let pos = find(&output, label).unwrap_or_else(|| panic!("Missing {label}"));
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
        };
        let enter = |dialog: &mut NewSessionDialog| {
            let key = |pressed| egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            };
            let (_, action) = draw(dialog, vec![key(true), key(false)]);
            draw(dialog, vec![]);
            action
        };
        for _ in 0..3 {
            draw(&mut dialog, vec![]);
        }

        // An agent Forkyard cannot choose a model for is a preset of its own:
        // the name offered is the agent's.
        click(&mut dialog, "Save as preset");
        assert_eq!(dialog.preset_name, "Antigravity");
        // The name of the choice beside the presets is not one to give.
        dialog.preset_name = "custom".into();
        let (output, _) = draw(&mut dialog, vec![]);
        assert!(
            find(
                &output,
                "Custom is taken: it is the choice beside your presets."
            )
            .is_some()
        );
        assert!(enter(&mut dialog).is_none() && dialog.presets == [quick.clone()]);
        // A name in use replaces that preset, where it stands. Enter saves.
        dialog.preset_name = " Quick ".into();
        let (output, _) = draw(&mut dialog, vec![]);
        assert!(find(&output, "Replace preset").is_some());
        let Some(FormAction::SavePresets(kept)) = enter(&mut dialog) else {
            panic!("Enter saves the preset");
        };
        let replaced = preset("Quick", Provider::Antigravity, "", "");
        assert_eq!(kept, std::slice::from_ref(&replaced));
        assert_eq!(dialog.preset(), Some(&replaced));
        let (output, _) = draw(&mut dialog, vec![]);
        assert!(find(&output, "Start Antigravity").is_some());
        assert!(find(&output, "Name this preset").is_none());
    }

    #[test]
    fn a_dialog_opens_on_the_named_preset_and_sends_it_as_saved() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let mut workspace = Workspace::default();
        let project = workspace
            .add_project("Project", "/tmp/project".into(), "main")
            .unwrap();
        let deep = preset("Deep", Provider::Codex, "gpt-retired", "max");
        let quick = preset("Quick", Provider::Pi, "", "");
        let presets = [deep.clone(), quick.clone()];
        assert_eq!(summary(&deep), "Codex · gpt-retired · max effort");
        assert_eq!(summary(&quick), "Pi");
        assert_eq!(
            summary(&preset("Plain", Provider::Claude, "", "")),
            "Claude Code · default model · default effort"
        );
        let open = |chosen| {
            NewSessionDialog::new(
                project,
                SessionRole::Worker,
                Some(Provider::Claude),
                Provider::Antigravity,
                true,
            )
            .with_presets(&presets, chosen)
        };

        // The preset decides the agent, over the default one. It is sent as
        // it was saved: its agent's list is not asked for, and need not have
        // the model.
        let asked = std::sync::Arc::new(AtomicUsize::new(0));
        let counter = asked.clone();
        let mut dialog = open(Some("Deep")).with_models(std::sync::Arc::new(move |_| {
            counter.fetch_add(1, Ordering::SeqCst);
            Err("No model list".into())
        }));
        assert_eq!(dialog.provider, Provider::Codex);
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let mut labels = vec![];
        for _ in 0..4 {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(960.0, 900.0),
                    )),
                    ..Default::default()
                },
                |ui| {
                    dialog.show(ui.ctx(), &workspace);
                },
            );
            output.textures_delta.clear();
            labels = output
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                    _ => None,
                })
                .collect();
        }
        for label in ["Deep", "Quick", CUSTOM, "Remove", "Start Codex"] {
            assert!(labels.iter().any(|text| text == label), "Missing {label}");
        }
        assert!(!labels.iter().any(|text| text == "Model"));
        assert_eq!(asked.load(Ordering::SeqCst), 0);
        assert_eq!(
            dialog.model_options(),
            Some(forkyard_core::ModelOptions {
                model: Some("gpt-retired".into()),
                reasoning_effort: Some("max".into()),
            })
        );

        // It stays chosen while it is saved, wherever it stands. Once it is
        // gone the agent it chose is picked by hand.
        dialog.set_presets(&[quick.clone(), deep.clone()]);
        assert_eq!(dialog.preset(), Some(&deep));
        dialog.set_presets(std::slice::from_ref(&quick));
        assert!(dialog.preset().is_none());
        assert_eq!(dialog.provider, Provider::Codex);

        // A preset with an agent alone starts it with no options, and a name
        // that is no longer saved leaves the default agent, under Custom.
        let dialog = open(Some("Quick"));
        assert_eq!(dialog.provider, Provider::Pi);
        assert!(dialog.model_options().is_none());
        for gone in [Some("Gone"), None] {
            let dialog = open(gone);
            assert!(dialog.preset().is_none());
            assert_eq!(dialog.provider, Provider::Claude);
        }
    }
}
