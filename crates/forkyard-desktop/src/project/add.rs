//! Adds a project: from a folder the user has, or in a new one made for it.
use crate::{
    app::{
        dialog_heading,
        folder_picker::{Target, absolute_path, folder_path},
        form_error, panes,
    },
    shared::theme,
};
use eframe::egui::{self, RichText};
use forkyard_core::{Project, Workspace};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Tab {
    #[default]
    Existing,
    New,
}

/// What the user asked for in the dialog.
#[derive(Debug, PartialEq)]
pub enum AddAction {
    /// Open the system's folder dialog, starting at a folder.
    Choose(Target, Option<PathBuf>),
    /// Add the folder typed as `path`. Without a name, it gets the folder's.
    Add {
        path: String,
        name: String,
    },
    /// Make the folder `path` and add it.
    Create {
        path: PathBuf,
        name: String,
    },
    Close,
}

/// Closing the dialog keeps what was typed, for the next time it opens.
#[derive(Default)]
pub struct ProjectAddDialog {
    pub open: bool,
    pub error: Option<String>,
    tab: Tab,
    name: String,
    path: String,
    /// The folder a new project's folder is made in.
    location: String,
    focus: bool,
}

impl ProjectAddDialog {
    pub fn open(&mut self, workspace: &Workspace) {
        self.open = true;
        self.focus = true;
        self.error = None;
        self.location = from_home(&default_location(workspace));
    }

    /// Takes the folder chosen in the system's dialog.
    pub fn chosen(&mut self, target: Target, path: PathBuf) {
        match target {
            Target::Project => self.path = path.display().to_string(),
            Target::Location => self.location = from_home(&path),
            Target::Folder(_) => return,
        }
        self.error = None;
    }

    /// `choosing` is whether the system's folder dialog is open.
    pub fn show(&mut self, ctx: &egui::Context, choosing: bool) -> Option<AddAction> {
        let mut action = None;
        let response = theme::modal(ctx, "add_project_dialog").show(ctx, |ui| {
            ui.set_width(460.0_f32.min(ctx.content_rect().width() - 64.0));
            dialog_heading(
                ui,
                "Add a project",
                "Use a folder you have, or start a new one.",
            );
            self.tabs(ui);
            ui.add_space(14.0);
            action = match self.tab {
                Tab::Existing => self.existing(ui, choosing),
                Tab::New => self.new_project(ui, choosing),
            };
        });
        if response.should_close() {
            return Some(AddAction::Close);
        }
        action
    }

    fn tabs(&mut self, ui: &mut egui::Ui) {
        let row = ui.horizontal(|ui| {
            ui.set_min_width(ui.available_width());
            ui.spacing_mut().item_spacing.x = panes::TAB_GAP;
            for (tab, key, label) in [
                (Tab::Existing, "existing", "Existing folder"),
                (Tab::New, "new", "New project"),
            ] {
                let (response, _) =
                    panes::session_tab(ui, key, label, 0, self.tab == tab, false, false);
                if response.clicked() && self.tab != tab {
                    self.tab = tab;
                    self.focus = true;
                    self.error = None;
                }
            }
        });
        let row = row.response.rect;
        ui.painter().hline(
            row.x_range(),
            row.bottom() - 0.5,
            egui::Stroke::new(1.0, theme::edge()),
        );
    }

    fn existing(&mut self, ui: &mut egui::Ui, choosing: bool) -> Option<AddAction> {
        let mut action = None;
        ui.label("Project name");
        let name = ui.add(
            egui::TextEdit::singleline(&mut self.name)
                .hint_text("Optional — defaults to the folder name")
                .desired_width(f32::INFINITY),
        );
        if std::mem::take(&mut self.focus) {
            name.request_focus();
        }
        ui.add_space(6.0);
        ui.label("Folder");
        let hint = "/path/to/project or ~/project";
        if folder_field(ui, &mut self.path, hint, choosing, &mut self.error) {
            action = Some(AddAction::Choose(
                Target::Project,
                folder_path(&self.path).ok(),
            ));
        }
        ui.label(
            RichText::new("You can add more folders to this project later.")
                .small()
                .color(theme::subtle()),
        );
        if self.buttons(ui, "Add project", !self.path.trim().is_empty()) {
            action = Some(AddAction::Add {
                path: self.path.clone(),
                name: self.name.clone(),
            });
        }
        action
    }

    fn new_project(&mut self, ui: &mut egui::Ui, choosing: bool) -> Option<AddAction> {
        let mut action = None;
        ui.label("Project name");
        let (field, enter) =
            theme::name_field(ui, "new_project_name", &mut self.name, &mut self.focus);
        if field.changed() {
            self.error = None;
        }
        ui.add_space(6.0);
        ui.label("Location");
        if folder_field(
            ui,
            &mut self.location,
            "~/Projects",
            choosing,
            &mut self.error,
        ) {
            action = Some(AddAction::Choose(
                Target::Location,
                folder_path(&self.location).ok(),
            ));
        }
        let folder = folder_name(&self.name);
        ui.label(
            RichText::new(match &folder {
                Some(folder) => {
                    format!("Creates the folder “{folder}” here, with a new Git repository.")
                }
                None => "Creates a folder here, with a new Git repository.".into(),
            })
            .small()
            .color(theme::subtle()),
        );
        let ready = folder.is_some() && !self.location.trim().is_empty();
        let create = self.buttons(ui, "Create project", ready);
        if let Some(folder) = folder
            && ready
            && (create || enter)
        {
            match absolute_path(&self.location) {
                Ok(location) => {
                    action = Some(AddAction::Create {
                        path: location.join(folder),
                        name: self.name.trim().to_owned(),
                    });
                }
                Err(error) => self.error = Some(format!("{error:#}")),
            }
        }
        action
    }

    /// The error, if any, and the row of buttons. Returns whether the main one
    /// was clicked.
    fn buttons(&self, ui: &mut egui::Ui, label: &str, enabled: bool) -> bool {
        form_error(ui, &self.error);
        ui.add_space(16.0);
        ui.horizontal(|ui| {
            let clicked = ui.add_enabled(enabled, theme::primary(label)).clicked();
            if ui.button("Cancel").clicked() {
                ui.close();
            }
            clicked
        })
        .inner
    }
}

/// A folder's path and the button that opens the system's folder dialog.
/// Returns whether the button was clicked.
fn folder_field(
    ui: &mut egui::Ui,
    path: &mut String,
    hint: &str,
    choosing: bool,
    error: &mut Option<String>,
) -> bool {
    ui.horizontal(|ui| {
        let width = (ui.available_width() - 130.0).max(150.0);
        let field = egui::TextEdit::singleline(path)
            .hint_text(hint)
            .desired_width(width);
        if ui.add(field).changed() {
            *error = None;
        }
        ui.add_enabled(!choosing, egui::Button::new("Choose folder…"))
            .clicked()
    })
    .inner
}

/// The folder most projects are in, and of equals the one used last.
fn default_location(workspace: &Workspace) -> PathBuf {
    let parents: Vec<&Path> = workspace
        .projects
        .iter()
        .filter(|project| Project::is_user_project(project))
        .filter_map(|project| project.repository.parent())
        .filter(|parent| parent.is_dir())
        .collect();
    parents
        .iter()
        .max_by_key(|parent| parents.iter().filter(|other| other == parent).count())
        .map(|parent| parent.to_path_buf())
        .unwrap_or_else(|| dirs::home_dir().unwrap_or_default().join("Projects"))
}

/// A folder name that is easy to type in a shell: "Ethan's App" is
/// `ethans-app`. None when the name has no letters or digits.
fn folder_name(name: &str) -> Option<String> {
    let mut folder = String::new();
    for c in name.to_lowercase().chars() {
        match c {
            '\'' | '’' => {}
            '_' | '.' => folder.push(c),
            c if c.is_alphanumeric() => folder.push(c),
            _ if folder.ends_with('-') => {}
            _ => folder.push('-'),
        }
    }
    let folder = folder.trim_matches(['-', '.']);
    folder
        .contains(char::is_alphanumeric)
        .then(|| folder.to_owned())
}

/// A path with the home folder as `~`.
fn from_home(path: &Path) -> String {
    match dirs::home_dir().and_then(|home| path.strip_prefix(home).ok().map(Path::to_owned)) {
        Some(rest) => Path::new("~").join(rest).display().to_string(),
        None => path.display().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folder_names_are_plain() {
        for (name, folder) in [
            ("My App", Some("my-app")),
            ("  Ethan's  big / idea! ", Some("ethans-big-idea")),
            ("notes_v2.0", Some("notes_v2.0")),
            ("../..", None),
            ("Café", Some("café")),
            (" ", None),
        ] {
            assert_eq!(folder_name(name).as_deref(), folder, "{name}");
        }
    }

    #[test]
    fn new_projects_go_where_most_projects_are() {
        let directory = tempfile::tempdir().unwrap();
        let (code, other) = (directory.path().join("code"), directory.path().join("x"));
        std::fs::create_dir(&code).unwrap();
        std::fs::create_dir(&other).unwrap();
        let mut workspace = Workspace::default();
        assert!(default_location(&workspace).ends_with("Projects"));
        for path in [
            code.join("a"),
            code.join("b"),
            other.join("c"),
            directory.path().join("gone/d"),
            directory.path().join("gone/e"),
            directory.path().join("gone/f"),
        ] {
            workspace.add_project("Project", path, "").unwrap();
        }
        assert_eq!(default_location(&workspace), code);
    }

    #[test]
    fn a_name_and_enter_create_a_project() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let mut dialog = ProjectAddDialog::default();
        dialog.open(&Workspace::default());
        dialog.tab = Tab::New;
        dialog.chosen(Target::Location, "/code".into());
        let mut draw = |events| {
            let mut action = None;
            let mut frame = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(780.0, 800.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| action = dialog.show(ui.ctx(), false),
            );
            frame.textures_delta.clear();
            action
        };
        let enter = || {
            vec![egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }]
        };
        for _ in 0..3 {
            assert_eq!(draw(vec![]), None);
        }
        // Without a name there is nothing to create.
        assert_eq!(draw(enter()), None);
        draw(vec![egui::Event::Text("My App ".into())]);
        assert_eq!(
            draw(enter()),
            Some(AddAction::Create {
                path: Path::new("/code").join("my-app"),
                name: "My App".into(),
            })
        );
    }
}
