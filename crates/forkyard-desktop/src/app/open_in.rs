//! The toolbar's button that opens a session's folder in VS Code or Code Atlas.
use crate::{app::panes::PaneLayouts, shared::theme};
use anyhow::{Context, Result};
use eframe::egui::{self, RichText};
use forkyard_core::{Project, Workspace};
use std::path::{Path, PathBuf};

/// An app the toolbar's Open button opens a folder in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Editor {
    #[default]
    VsCode,
    CodeAtlas,
}

impl Editor {
    /// In the order of the Open button's menu.
    pub const ALL: [Self; 2] = [Self::VsCode, Self::CodeAtlas];

    pub fn label(self) -> &'static str {
        match self {
            Self::VsCode => "VS Code",
            Self::CodeAtlas => "Code Atlas",
        }
    }

    /// The name it is saved under in the view settings.
    pub fn id(self) -> &'static str {
        match self {
            Self::VsCode => "vscode",
            Self::CodeAtlas => "code_atlas",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|editor| editor.id() == id)
    }

    pub fn open(self, folder: &Path) -> Result<()> {
        match self {
            Self::VsCode => open_in_vscode(folder),
            Self::CodeAtlas => open_in_code_atlas(folder),
        }
    }
}

/// The toolbar's Open button: one click opens the folder in the app that was
/// chosen last, which the button is named after, and the part beside it
/// lists the others.
pub struct OpenButton {
    editor: Editor,
    label: std::sync::Arc<egui::Galley>,
}

impl OpenButton {
    pub fn new(ui: &egui::Ui, editor: Editor) -> Self {
        Self {
            editor,
            label: theme::one_line(
                ui,
                editor.label(),
                egui::TextStyle::Button.resolve(ui.style()),
                theme::title(),
                f32::INFINITY,
            ),
        }
    }

    /// The room the button takes, for a toolbar that sizes its title first.
    pub fn width(&self) -> f32 {
        theme::split_button_width(self.label.size().x, true)
    }

    /// Returns the app the user asked to open `folder` in.
    pub fn show(self, ui: &mut egui::Ui, folder: &Path) -> Option<Editor> {
        let mut chosen = None;
        let button = theme::split_button(ui, "open_folder", &self.label, true);
        crate::shared::art::Icon::OPEN.paint(ui, button.icon, theme::SPLIT_ICON, theme::body());
        let described = |editor: Editor| format!("Open {} in {}", folder.display(), editor.label());
        let label = described(self.editor);
        button
            .main
            .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), &label));
        if button.main.on_hover_text(&label).clicked() {
            chosen = Some(self.editor);
        }
        button.menu.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::Role::Button,
                ui.is_enabled(),
                "Choose an app to open in",
            )
        });
        let menu = button.menu.on_hover_text("Open in another app");
        theme::popup_menu(&menu).show(|ui| {
            ui.set_min_width(170.0);
            for editor in Editor::ALL {
                // The app the button opens in until another is chosen here.
                let note = if editor == self.editor { "Default" } else { "" };
                let entry = egui::Button::new(editor.label())
                    .right_text(RichText::new(note).small().color(theme::subtle()));
                if ui.add(entry).on_hover_text(described(editor)).clicked() {
                    chosen = Some(editor);
                    ui.close();
                }
            }
        });
        chosen
    }
}

pub fn folder(workspace: &Workspace, layouts: &PaneLayouts, project: &Project) -> PathBuf {
    layouts
        .active_session(project.id)
        .filter(|id| {
            workspace
                .session(*id)
                .is_ok_and(|s| s.project_id == project.id && !s.is_archived())
        })
        .and_then(|id| workspace.working_folders(id).ok())
        .and_then(|folders| folders.into_iter().next())
        .unwrap_or_else(|| project.repository.clone())
}

pub fn open_in_vscode(folder: &Path) -> Result<()> {
    open::that(vscode_folder_url(folder)?)
        .context("Could not open VS Code. Make sure Visual Studio Code is installed")
}

fn check_editor_folder(folder: &Path) -> Result<()> {
    anyhow::ensure!(
        folder.is_dir(),
        "Folder no longer exists: {}",
        folder.display()
    );
    anyhow::ensure!(
        folder.is_absolute(),
        "Opening an editor requires an absolute folder path"
    );
    Ok(())
}

pub fn open_in_code_atlas(folder: &Path) -> Result<()> {
    check_editor_folder(folder)?;
    #[cfg(target_os = "macos")]
    {
        use objc2_app_kit::NSWorkspace;
        use objc2_foundation::{NSBundle, NSString};

        const BUNDLE_ID: &str = "com.codeatlas.desktop";
        let executable = NSWorkspace::sharedWorkspace()
            .URLForApplicationWithBundleIdentifier(&NSString::from_str(BUNDLE_ID))
            .and_then(|url| NSBundle::bundleWithURL(&url))
            .and_then(|bundle| bundle.executableURL())
            .and_then(|url| url.to_file_path());
        if let Some(executable) = executable
            && std::process::Command::new(executable)
                .arg("--focus-workspace")
                .arg(folder)
                .output()
                .is_ok_and(|output| output.status.success())
        {
            return Ok(());
        }
        // An unopened folder, or an older Atlas without the focus command,
        // needs its own window and receives the folder as a startup argument.
        let output = std::process::Command::new("/usr/bin/open")
            .args(["-n", "-b", BUNDLE_ID, "--args"])
            .arg(folder)
            .output()
            .context("Could not launch Code Atlas")?;
        anyhow::ensure!(
            output.status.success(),
            "Could not open Code Atlas. Make sure it is installed. {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
        Ok(())
    }
    #[cfg(not(target_os = "macos"))]
    {
        open::with_detached(folder, "code-atlas-v2")
            .context("Could not open Code Atlas. Make sure code-atlas-v2 is on PATH")
    }
}

fn vscode_folder_url(folder: &Path) -> Result<String> {
    check_editor_folder(folder)?;
    let url = url::Url::from_directory_path(folder)
        .ok()
        .context("VS Code needs an absolute folder path")?;
    // Keep the file URL's escaping and trailing slash, including UNC hosts on Windows.
    let host = url
        .host_str()
        .map(|host| format!("//{host}"))
        .unwrap_or_default();
    Ok(format!("vscode://file{host}{}", url.path()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opens_visible_sessions_worktree_or_imported_folder_then_project() {
        let mut workspace = Workspace::default();
        let project = workspace
            .add_project("Project", PathBuf::from("/project"), "main")
            .unwrap();
        let session = workspace
            .create_session(
                project,
                "Agent",
                "",
                forkyard_core::Provider::Codex,
                forkyard_core::SessionRole::Worker,
            )
            .unwrap();
        workspace.session_mut(session).unwrap().worktree = Some(forkyard_core::ManagedWorktree {
            path: "/worktree".into(),
            branch: "worker".into(),
            base_commit: "abc".into(),
        });
        let project = workspace.projects[0].clone();
        let mut layouts = PaneLayouts::default();
        assert_eq!(
            folder(&workspace, &layouts, &project),
            PathBuf::from("/project")
        );
        layouts.open(project.id, session, "agent_terminal");
        assert_eq!(
            folder(&workspace, &layouts, &project),
            PathBuf::from("/worktree")
        );
        workspace.session_mut(session).unwrap().working_directory =
            Some("/imported/subfolder".into());
        assert_eq!(
            folder(&workspace, &layouts, &project),
            PathBuf::from("/imported/subfolder")
        );
        layouts.close_session(session);
        assert_eq!(
            folder(&workspace, &layouts, &project),
            PathBuf::from("/project")
        );
    }

    #[test]
    fn folder_url_preserves_special_characters_and_rejects_missing_folders() {
        let directory = tempfile::tempdir().unwrap();
        let folder = directory.path().join("sp ace #100% café");
        std::fs::create_dir(&folder).unwrap();
        let url = vscode_folder_url(&folder).unwrap();
        assert!(url.starts_with("vscode://file/"));
        assert!(url.ends_with("/sp%20ace%20%23100%25%20caf%C3%A9/"));
        assert!(!url.contains('?'));
        assert!(!url.contains('#'));
        assert!(vscode_folder_url(&folder.join("missing")).is_err());
        #[cfg(unix)]
        {
            let folder = directory.path().join("question?mark");
            std::fs::create_dir(&folder).unwrap();
            assert!(
                vscode_folder_url(&folder)
                    .unwrap()
                    .ends_with("/question%3Fmark/")
            );
        }
    }

    /// The Open button as a toolbar shows it, with what it asked for.
    fn draw_open(
        ctx: &egui::Context,
        editor: Editor,
        events: Vec<egui::Event>,
    ) -> (Vec<(String, egui::Rect)>, Option<Editor>) {
        let mut chosen = None;
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(600.0, 300.0),
                )),
                events,
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let button = OpenButton::new(ui, editor);
                        chosen = button.show(ui, Path::new("/project"));
                    });
                });
            },
        );
        output.textures_delta.clear();
        let texts = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) => Some((
                    text.galley.text().to_owned(),
                    egui::Rect::from_min_size(text.pos, text.galley.size()),
                )),
                _ => None,
            })
            .collect();
        (texts, chosen)
    }

    fn click(pos: egui::Pos2) -> Vec<egui::Event> {
        let mut events = vec![egui::Event::PointerMoved(pos)];
        for pressed in [true, false] {
            events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
        }
        events
    }

    #[test]
    fn the_open_button_opens_in_its_app_and_lists_the_others() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let find = |texts: &[(String, egui::Rect)], label: &str| {
            texts
                .iter()
                .rev()
                .find_map(|(text, rect)| (text == label).then_some(*rect))
        };
        for (editor, other) in [
            (Editor::VsCode, Editor::CodeAtlas),
            (Editor::CodeAtlas, Editor::VsCode),
        ] {
            draw_open(&ctx, editor, vec![]);
            let (texts, chosen) = draw_open(&ctx, editor, vec![]);
            assert!(chosen.is_none());
            // The button is named after the app one click opens in.
            let label = find(&texts, editor.label()).expect("The button names its app");
            assert!(
                find(&texts, other.label()).is_none(),
                "The menu starts closed"
            );
            let (_, chosen) = draw_open(&ctx, editor, click(label.center()));
            assert_eq!(chosen, Some(editor));

            // The part beside it lists every app, the button's own marked.
            let chevron = egui::pos2(
                label.right() + theme::SPLIT_PADDING + theme::SPLIT_MENU / 2.0,
                label.center().y,
            );
            let (_, chosen) = draw_open(&ctx, editor, click(chevron));
            assert!(chosen.is_none());
            draw_open(&ctx, editor, vec![]);
            let (texts, _) = draw_open(&ctx, editor, vec![]);
            let entry = find(&texts, other.label()).expect("The menu lists the other app");
            assert!(entry.top() > label.bottom());
            let mark = find(&texts, "Default").expect("The button's app is marked");
            let own = texts
                .iter()
                .filter(|(text, rect)| text == editor.label() && rect.top() > label.bottom())
                .map(|(_, rect)| *rect)
                .next()
                .expect("The menu lists the button's app too");
            assert!((mark.center().y - own.center().y).abs() < 6.0);
            let (_, chosen) = draw_open(&ctx, editor, click(entry.center()));
            assert_eq!(chosen, Some(other));
            let (texts, _) = draw_open(&ctx, editor, vec![]);
            assert!(
                find(&texts, "Default").is_none(),
                "Choosing closes the menu"
            );
        }
    }

    #[test]
    fn an_app_is_saved_by_a_name_that_finds_it_again() {
        for editor in Editor::ALL {
            assert_eq!(Editor::from_id(editor.id()), Some(editor));
        }
        assert_eq!(Editor::from_id("later"), None);
        assert_eq!(Editor::default(), Editor::VsCode);
    }
}
