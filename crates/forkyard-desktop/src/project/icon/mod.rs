//! The picture beside a project's name: the app icon found in its folders, or
//! one the user chose. Searching and decoding happen on another thread.
pub mod dialog;
mod find;
mod picture;

use eframe::egui::{self, Color32, ColorImage, Rect, TextureHandle, Ui};
use forkyard_core::{Project, ProjectIcon, ProjectId, Workspace};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::mpsc,
    time::{Duration, Instant},
};

/// How long an icon is shown before its files are looked at again. A new
/// project often gets its icon later.
const FRESH: Duration = Duration::from_secs(10 * 60);

/// Everything about a project that decides its icon.
#[derive(Clone, PartialEq)]
struct Source {
    icon: ProjectIcon,
    name: String,
    folders: Vec<PathBuf>,
}

impl Source {
    fn of(project: &Project) -> Self {
        Self {
            icon: project.icon.clone(),
            name: project.name.clone(),
            folders: project.folders().into_iter().map(|f| f.path).collect(),
        }
    }

    fn read(&self, root: &Path) -> Option<ColorImage> {
        let chosen = match &self.icon {
            ProjectIcon::Hidden => return None,
            ProjectIcon::Automatic => None,
            ProjectIcon::File(path) => picture::read(path).ok(),
            ProjectIcon::Image(id) => picture::read(&ProjectIcon::image_path(*id, root)).ok(),
        };
        // A chosen file can be moved or deleted later.
        chosen.or_else(|| {
            find::icons(&self.folders, &self.name)
                .iter()
                .find_map(|path| picture::read(path).ok())
        })
    }
}

struct Entry {
    source: Source,
    asked: Instant,
    texture: Option<TextureHandle>,
}

/// The icons of the workspace's projects.
pub struct Icons {
    entries: HashMap<ProjectId, Entry>,
    wanted: mpsc::Sender<(ProjectId, Source)>,
    read: mpsc::Receiver<(ProjectId, Source, Option<ColorImage>)>,
}

impl Icons {
    /// `root` is the workspace's data folder.
    pub fn new(root: PathBuf, ctx: &egui::Context) -> Self {
        let (wanted, requests) = mpsc::channel::<(ProjectId, Source)>();
        let (sender, read) = mpsc::channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            for (id, source) in requests {
                let icon = source.read(&root);
                if sender.send((id, source, icon)).is_err() {
                    return;
                }
                ctx.request_repaint();
            }
        });
        Self {
            entries: HashMap::new(),
            wanted,
            read,
        }
    }

    /// Takes in the icons that were read, and asks for those that are missing,
    /// changed or old.
    pub fn poll(&mut self, ctx: &egui::Context, workspace: &Workspace) {
        for (id, source, icon) in self.read.try_iter() {
            if let Some(entry) = self.entries.get_mut(&id)
                && entry.source == source
            {
                entry.texture = icon.map(|icon| texture(ctx, icon));
            }
        }
        let projects = || workspace.projects.iter().filter(|p| p.is_user_project());
        self.entries
            .retain(|id, _| projects().any(|project| project.id == *id));
        for project in projects() {
            let source = Source::of(project);
            let entry = self.entries.get_mut(&project.id);
            if entry
                .as_ref()
                .is_some_and(|entry| entry.source == source && entry.asked.elapsed() < FRESH)
            {
                continue;
            }
            // The old icon stays until the new one is ready.
            let texture = entry.and_then(|entry| entry.texture.take());
            let _ = self.wanted.send((project.id, source.clone()));
            self.entries.insert(
                project.id,
                Entry {
                    source,
                    asked: Instant::now(),
                    texture,
                },
            );
        }
    }

    pub fn get(&self, project: ProjectId) -> Option<&TextureHandle> {
        self.entries.get(&project)?.texture.as_ref()
    }
}

fn texture(ctx: &egui::Context, icon: ColorImage) -> TextureHandle {
    let options = egui::TextureOptions {
        // An icon is drawn at a fraction of its size.
        mipmap_mode: Some(egui::TextureFilter::Linear),
        ..egui::TextureOptions::LINEAR
    };
    ctx.load_texture("project-icon", icon, options)
}

/// Draws an icon with the rounded corners apps have.
pub fn paint(ui: &Ui, texture: &TextureHandle, rect: Rect, tint: Color32) {
    let whole = Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0));
    ui.painter().add(
        egui::epaint::RectShape::filled(rect, rect.width() * 0.22, tint)
            .with_texture(texture.id(), whole),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wait(icons: &mut Icons, workspace: &Workspace, until: impl Fn(&Icons) -> bool) {
        let ctx = egui::Context::default();
        for _ in 0..500 {
            icons.poll(&ctx, workspace);
            if until(icons) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("The icon did not arrive");
    }

    #[test]
    fn a_new_project_shows_its_app_icon_until_the_user_chooses_otherwise() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("shop");
        std::fs::create_dir(&folder).unwrap();
        let orange = image::Rgba([220, 120, 20, 255]);
        image::RgbaImage::from_pixel(64, 64, orange)
            .save(folder.join("app-icon.png"))
            .unwrap();
        let mut workspace = Workspace::default();
        let id = workspace.add_project("Shop", folder.clone(), "").unwrap();
        let ctx = egui::Context::default();
        let mut icons = Icons::new(dir.path().into(), &ctx);
        assert!(icons.get(id).is_none());
        wait(&mut icons, &workspace, |icons| icons.get(id).is_some());

        workspace.set_project_icon(id, ProjectIcon::Hidden).unwrap();
        wait(&mut icons, &workspace, |icons| icons.get(id).is_none());

        // A chosen file that is gone gives way to the one that is found.
        let gone = ProjectIcon::File(folder.join("gone.png"));
        workspace.set_project_icon(id, gone).unwrap();
        wait(&mut icons, &workspace, |icons| icons.get(id).is_some());

        workspace.projects.clear();
        wait(&mut icons, &workspace, |icons| icons.get(id).is_none());
    }
}
