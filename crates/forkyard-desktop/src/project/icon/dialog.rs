//! Chooses a project's icon from those found in its folders, or a file.
use super::{Source, find, paint, picture, texture};
use crate::{shared::theme, todo::images};
use anyhow::{Context, Result};
use eframe::egui::{self, Color32, ColorImage, RichText, TextureHandle};
use forkyard_core::{Project, ProjectIcon, ProjectId};
use forkyard_protocol::backend::NewProjectIcon;
use std::{
    path::{Path, PathBuf},
    sync::mpsc,
};

/// More than this many is a project full of icons, not of its own.
const MAX_CHOICES: usize = 18;
const TILE: f32 = 52.0;

enum Message {
    Found(PathBuf, ColorImage),
    Searched,
    /// The image the user gave the project before.
    Current(ColorImage),
    Picked(Option<Result<Vec<u8>>>),
}

struct Choice {
    path: PathBuf,
    texture: TextureHandle,
}

pub struct ProjectIconDialog {
    pub project: ProjectId,
    name: String,
    folders: Vec<PathBuf>,
    icon: ProjectIcon,
    choices: Vec<Choice>,
    current: Option<TextureHandle>,
    searching: bool,
    picking: bool,
    /// A hidden Preview must not put the system's file dialog on screen.
    native_dialog: bool,
    sender: mpsc::Sender<Message>,
    receiver: mpsc::Receiver<Message>,
    pub error: Option<String>,
}

impl ProjectIconDialog {
    pub fn new(project: &Project, root: &Path, native_dialog: bool, ctx: &egui::Context) -> Self {
        let (sender, receiver) = mpsc::channel();
        let source = Source::of(project);
        let dialog = Self {
            project: project.id,
            name: project.name.clone(),
            folders: source.folders.clone(),
            icon: project.icon.clone(),
            choices: vec![],
            current: None,
            searching: true,
            picking: false,
            native_dialog,
            sender: sender.clone(),
            receiver,
            error: None,
        };
        let (root, ctx) = (root.to_path_buf(), ctx.clone());
        std::thread::spawn(move || {
            if let ProjectIcon::Image(id) = source.icon
                && let Ok(icon) = picture::read(&ProjectIcon::image_path(id, &root))
            {
                let _ = sender.send(Message::Current(icon));
            }
            let mut shown: Vec<ColorImage> = vec![];
            for path in find::icons(&source.folders, &source.name) {
                // Projects keep copies of one icon for each thing they build.
                if let Ok(icon) = picture::read(&path)
                    && !shown.iter().any(|other| picture::alike(other, &icon))
                {
                    shown.push(icon.clone());
                    if sender.send(Message::Found(path, icon)).is_err() {
                        return;
                    }
                    ctx.request_repaint();
                    if shown.len() == MAX_CHOICES {
                        break;
                    }
                }
            }
            let _ = sender.send(Message::Searched);
            ctx.request_repaint();
        });
        dialog
    }

    fn pick(&mut self, ctx: &egui::Context) {
        if !self.native_dialog || std::mem::replace(&mut self.picking, true) {
            return;
        }
        let folder = self.folders.first().cloned();
        let (sender, ctx) = (self.sender.clone(), ctx.clone());
        std::thread::spawn(move || {
            let mut dialog = rfd::FileDialog::new()
                .set_title("Choose an icon")
                .add_filter("Images", picture::EXTENSIONS);
            if let Some(folder) = folder.filter(|folder| folder.is_dir()) {
                dialog = dialog.set_directory(folder);
            }
            let picked = dialog.pick_file().map(|path| own_image(&path));
            let _ = sender.send(Message::Picked(picked));
            ctx.request_repaint();
        });
    }

    /// Returns the icon to use, and whether the user dismissed the dialog.
    pub fn show(&mut self, ctx: &egui::Context) -> (Option<NewProjectIcon>, bool) {
        let mut chosen = None;
        while let Ok(message) = self.receiver.try_recv() {
            match message {
                Message::Found(path, icon) => self.choices.push(Choice {
                    path,
                    texture: texture(ctx, icon),
                }),
                Message::Searched => self.searching = false,
                Message::Current(icon) => self.current = Some(texture(ctx, icon)),
                Message::Picked(picked) => {
                    self.picking = false;
                    match picked {
                        Some(Ok(png)) => chosen = Some(NewProjectIcon::Image(png)),
                        Some(Err(error)) => self.error = Some(format!("{error:#}")),
                        None => {}
                    }
                }
            }
        }
        let response = theme::modal(ctx, "project_icon_dialog").show(ctx, |ui| {
            ui.set_width(440.0_f32.min(ctx.content_rect().width() - 64.0));
            ui.heading("Project icon");
            ui.label(RichText::new(&self.name).color(theme::subtle()));
            ui.add_space(12.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);
                if let Some(icon) = &self.current {
                    tile(ui, icon, true, "The image you chose");
                }
                for (index, choice) in self.choices.iter().enumerate() {
                    let selected = match &self.icon {
                        ProjectIcon::Automatic => index == 0,
                        ProjectIcon::File(path) => *path == choice.path,
                        ProjectIcon::Hidden | ProjectIcon::Image(_) => false,
                    };
                    if tile(ui, &choice.texture, selected, &self.place(&choice.path)) {
                        chosen = Some(NewProjectIcon::File(choice.path.clone()));
                    }
                }
            });
            if self.searching {
                ui.horizontal(|ui| {
                    theme::working_indicator(ui);
                    ui.label("Looking for icons in the project…");
                });
            } else if self.choices.is_empty() {
                ui.label("No app icon found in the project’s folders.");
            }
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                for (icon, value, label, hint) in [
                    (
                        ProjectIcon::Automatic,
                        NewProjectIcon::Automatic,
                        "Automatic",
                        "Use the app icon Forkyard finds in the project’s folders",
                    ),
                    (
                        ProjectIcon::Hidden,
                        NewProjectIcon::Hidden,
                        "No icon",
                        "Show only the project’s name",
                    ),
                ] {
                    let choice = ui.selectable_label(self.icon == icon, label);
                    if choice.on_hover_text(hint).clicked() {
                        chosen = Some(value);
                    }
                }
            });
            if let Some(error) = &self.error {
                ui.add_space(8.0);
                ui.colored_label(theme::red(), error);
            }
            ui.add_space(18.0);
            ui.horizontal(|ui| {
                if ui.button("Cancel").clicked() {
                    ui.close();
                }
                let pick = ui.add_enabled(!self.picking, theme::primary("Choose image…"));
                if pick
                    .on_hover_text("Any PNG, JPEG, SVG, ICNS, ICO, GIF or WebP file")
                    .clicked()
                {
                    self.error = None;
                    self.pick(ctx);
                }
            });
        });
        (chosen, response.should_close())
    }

    /// Where an icon is, from the project's folder that has it.
    fn place(&self, path: &Path) -> String {
        self.folders
            .iter()
            .find_map(|folder| path.strip_prefix(folder).ok())
            .unwrap_or(path)
            .display()
            .to_string()
    }
}

/// The user's file as the backend keeps it: scaled down, and a PNG.
fn own_image(path: &Path) -> Result<Vec<u8>> {
    let icon = picture::read(path).with_context(|| {
        let name = path.file_name().unwrap_or_default();
        format!("{} can’t be used", name.to_string_lossy())
    })?;
    images::png(&icon)
}

fn tile(ui: &mut egui::Ui, icon: &TextureHandle, selected: bool, name: &str) -> bool {
    let (rect, response) = ui.allocate_exact_size(egui::Vec2::splat(TILE), egui::Sense::click());
    if selected || response.hovered() || response.has_focus() {
        let edge = if selected {
            theme::accent()
        } else {
            theme::edge()
        };
        ui.painter().rect(
            rect,
            9,
            theme::hover(),
            egui::Stroke::new(1.5, edge),
            egui::StrokeKind::Inside,
        );
    }
    paint(ui, icon, rect.shrink(8.0), Color32::WHITE);
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), selected, name)
    });
    response.on_hover_text(name).clicked()
}
