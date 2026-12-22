use crate::{session::form::dialog_header, shared::theme};
use eframe::egui::{self, RichText};
use forkyard_core::{Project, ProjectId};
use std::{
    path::{Path, PathBuf},
    sync::mpsc,
};

/// Each dialog owns its catalog. Changing projects drops the old receiver, so
/// a slow Git lookup can never replace the next project's branch suggestions.
#[derive(Default)]
pub struct BranchPicker {
    repository: Option<PathBuf>,
    receiver: Option<mpsc::Receiver<Result<Vec<String>, String>>>,
    branches: Vec<String>,
    error: Option<String>,
    query: String,
    focus_search: bool,
}

impl BranchPicker {
    pub fn set_repository(&mut self, repository: &Path, ctx: &egui::Context) {
        if self.repository.as_deref() != Some(repository) {
            self.repository = Some(repository.to_owned());
            self.branches.clear();
            self.query.clear();
            self.refresh(ctx);
        }
    }

    fn refresh(&mut self, ctx: &egui::Context) {
        let Some(repository) = self.repository.clone() else {
            return;
        };
        let (sender, receiver) = mpsc::channel();
        self.receiver = Some(receiver);
        self.error = None;
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let result = forkyard_git::branches(&repository).map_err(|e| format!("{e:#}"));
            let _ = sender.send(result);
            ctx.request_repaint();
        });
    }

    fn poll(&mut self) {
        let Some(receiver) = &self.receiver else {
            return;
        };
        let result = match receiver.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => {
                Err("Branch lookup stopped. Try refreshing.".into())
            }
        };
        self.receiver = None;
        match result {
            Ok(branches) => {
                self.branches = branches;
                self.error = None;
            }
            Err(error) => self.error = Some(error),
        }
    }

    pub fn show(&mut self, ui: &mut egui::Ui, selected: &mut String, favorites: &[String]) {
        self.poll();
        ui.horizontal(|ui| {
            let refresh_size = ui.spacing().interact_size.y;
            let picker_width = ui.available_width() - ui.spacing().item_spacing.x - refresh_size;
            let popup = theme::search_combo_box("base_branch_picker")
                .selected_text(if selected.is_empty() {
                    "Choose a branch…"
                } else {
                    selected.as_str()
                })
                .width(picker_width.max(100.0))
                .height(280.0)
                .truncate()
                .show_ui(ui, |ui| {
                    let search = ui.add(
                        egui::TextEdit::singleline(&mut self.query)
                            .hint_text("Search or type a branch…")
                            .desired_width(f32::INFINITY),
                    );
                    if self.focus_search {
                        search.request_focus();
                        self.focus_search = false;
                    }
                    let query = self.query.trim();
                    let needle = query.to_lowercase();
                    let matches = |branch: &&String| branch.to_lowercase().contains(&needle);
                    let favorites = favorites.iter().filter(matches).collect::<Vec<_>>();
                    if !favorites.is_empty() {
                        ui.label(RichText::new("Favorites").small().color(theme::subtle()));
                        for branch in &favorites {
                            if ui
                                .selectable_label(selected == *branch, branch.as_str())
                                .clicked()
                            {
                                *selected = (*branch).clone();
                                ui.close();
                            }
                        }
                        ui.separator();
                    }
                    ui.label(RichText::new("Branches").small().color(theme::subtle()));
                    let mut any = false;
                    for branch in self.branches.iter().filter(matches) {
                        if favorites.contains(&branch) {
                            continue;
                        }
                        any = true;
                        if ui.selectable_label(selected == branch, branch).clicked() {
                            *selected = branch.clone();
                            ui.close();
                        }
                    }
                    if self.receiver.is_some() {
                        ui.label(RichText::new("Loading branches…").color(theme::subtle()));
                    } else if !any && favorites.is_empty() {
                        ui.label(RichText::new("No matching branches").color(theme::subtle()));
                    }
                    if !query.is_empty() && !self.branches.iter().any(|b| b == query) {
                        ui.separator();
                        if ui.button(format!("Use “{query}”")).clicked() {
                            *selected = query.to_owned();
                            ui.close();
                        }
                    }
                });
            if popup.inner.is_none() {
                self.focus_search = true;
                self.query.clear();
            }
            popup.response.on_hover_text(
                "Choose a local or fetched remote branch. Type in the menu to search.",
            );
            ui.spacing_mut().button_padding.x = 4.0;
            if ui
                .add(
                    egui::Button::new("↻")
                        .frame_when_inactive(false)
                        .min_size(egui::Vec2::splat(refresh_size)),
                )
                .on_hover_text("Refresh branches from disk")
                .clicked()
            {
                self.refresh(ui.ctx());
            }
        });
        if let Some(error) = &self.error {
            ui.add(egui::Label::new(RichText::new(error).small().color(theme::wait())).wrap());
        }
    }
}

pub fn shortcuts(ui: &mut egui::Ui, selected: &mut String, project: &Project) {
    let default = project.base_branch();
    let has_alternative = default
        .into_iter()
        .chain(project.favorite_base_branches.iter().map(String::as_str))
        .any(|branch| branch != selected);
    if !has_alternative {
        return;
    }
    ui.horizontal_wrapped(|ui| {
        if let Some(default) = default
            && ui
                .add(
                    egui::Button::new(format!("Default: {default}"))
                        .small()
                        .selected(selected == default)
                        .truncate(),
                )
                .clicked()
        {
            *selected = default.to_owned();
        }
        for branch in &project.favorite_base_branches {
            if Some(branch.as_str()) == default {
                continue;
            }
            if ui
                .add(
                    egui::Button::new(branch)
                        .small()
                        .selected(selected == branch)
                        .truncate(),
                )
                .clicked()
            {
                *selected = branch.clone();
            }
        }
    });
}

pub enum ProjectBranchAction {
    Save,
    Cancel,
}

pub struct ProjectBranchDialog {
    pub project: ProjectId,
    pub default: String,
    pub favorites: Vec<String>,
    pub error: Option<String>,
    name: String,
    repository: PathBuf,
    picker: BranchPicker,
    favorite: String,
    favorite_picker: BranchPicker,
}

impl ProjectBranchDialog {
    pub fn new(project: &Project) -> Self {
        Self {
            project: project.id,
            default: project.base_branch().unwrap_or("main").into(),
            favorites: project.favorite_base_branches.clone(),
            error: None,
            name: project.name.clone(),
            repository: project.repository.clone(),
            picker: Default::default(),
            favorite: String::new(),
            favorite_picker: Default::default(),
        }
    }

    pub fn show(&mut self, ctx: &egui::Context) -> Option<ProjectBranchAction> {
        self.picker.set_repository(&self.repository, ctx);
        self.favorite_picker.set_repository(&self.repository, ctx);
        let mut action = None;
        let response = theme::modal(ctx, "project_branch_settings").show(ctx, |ui| {
            ui.set_width(500.0_f32.min((ctx.content_rect().width() - 64.0).max(240.0)));
            dialog_header(ui, "Worktree defaults", &self.name);
            egui::ScrollArea::vertical().max_height((ctx.content_rect().height() - 230.0).max(120.0)).show(ui, |ui| {
                ui.label(RichText::new("Default base branch").strong());
                ui.push_id("default", |ui| self.picker.show(ui, &mut self.default, &self.favorites));
                ui.add(egui::Label::new(RichText::new("New sessions start here unless you choose another base branch.").small().color(theme::subtle())).wrap());
                ui.add_space(16.0);
                ui.label(RichText::new("Favorite branches").strong());
                ui.add(egui::Label::new(RichText::new("Quick shortcuts in the new-session dialog.").small().color(theme::subtle())).wrap());
                let mut remove = None;
                for (index, branch) in self.favorites.iter().enumerate() {
                    ui.horizontal(|ui| {
                        ui.add(egui::Label::new(branch).truncate());
                        if ui.small_button("Remove").clicked() { remove = Some(index); }
                    });
                }
                if let Some(index) = remove { self.favorites.remove(index); }
                ui.add_space(6.0);
                ui.push_id("favorite", |ui| self.favorite_picker.show(ui, &mut self.favorite, &[]));
                if ui.add_enabled(!self.favorite.is_empty() && !self.favorites.contains(&self.favorite), egui::Button::new("Add favorite")).clicked() {
                    self.favorites.push(self.favorite.clone());
                    self.favorite.clear();
                }
                ui.add_space(14.0);
                ui.add(egui::Label::new(RichText::new(format!("Primary repository: {}", self.repository.display())).small().color(theme::subtle())).wrap());
                ui.add(egui::Label::new(RichText::new("Additional repositories keep their own project branches. Existing sessions are unchanged.").small().color(theme::subtle())).wrap());
                if let Some(error) = &self.error { ui.colored_label(theme::wait(), error); }
            });
            ui.add_space(12.0);
            ui.separator();
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.add_enabled(!self.default.trim().is_empty(), theme::primary("Save defaults")).clicked() { action = Some(ProjectBranchAction::Save); }
                if ui.button("Cancel").clicked() { action = Some(ProjectBranchAction::Cancel); }
            });
        });
        if response.should_close() {
            action = Some(ProjectBranchAction::Cancel);
        }
        action
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropdown_filters_typed_branches_and_selects_a_result() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let mut picker = BranchPicker {
            branches: vec!["develop".into(), "main".into(), "release/stable".into()],
            ..Default::default()
        };
        let mut selected = "develop".to_owned();
        let draw = |picker: &mut BranchPicker, selected: &mut String, events| {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(700.0, 600.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        picker.show(ui, selected, &["main".into()]);
                    });
                },
            );
            output.textures_delta.clear();
            output
        };
        let text_rect = |output: &egui::FullOutput, label: &str| {
            output
                .shapes
                .iter()
                .find_map(|shape| {
                    if let egui::Shape::Text(text) = &shape.shape
                        && text.galley.text() == label
                    {
                        Some(egui::Rect::from_min_size(text.pos, text.galley.size()))
                    } else {
                        None
                    }
                })
                .unwrap_or_else(|| panic!("Missing {label}"))
        };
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
        for _ in 0..3 {
            draw(&mut picker, &mut selected, vec![]);
        }
        let output = draw(&mut picker, &mut selected, vec![]);
        draw(
            &mut picker,
            &mut selected,
            click(text_rect(&output, "develop").center()),
        );
        for _ in 0..3 {
            draw(&mut picker, &mut selected, vec![]);
        }
        // A click on the search field leaves the list open to type in.
        let output = draw(&mut picker, &mut selected, vec![]);
        draw(
            &mut picker,
            &mut selected,
            click(text_rect(&output, "Search or type a branch…").center()),
        );
        for _ in 0..3 {
            draw(&mut picker, &mut selected, vec![]);
        }
        draw(
            &mut picker,
            &mut selected,
            vec![egui::Event::Text("stable".into())],
        );
        let output = draw(&mut picker, &mut selected, vec![]);
        assert_eq!(picker.query, "stable");
        draw(
            &mut picker,
            &mut selected,
            click(text_rect(&output, "release/stable").center()),
        );
        assert_eq!(selected, "release/stable");
    }
}
