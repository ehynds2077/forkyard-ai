use eframe::egui;
use forkyard_core::ProjectId;
use std::{path::PathBuf, sync::mpsc};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    /// The folder of a project to add.
    Project,
    /// The folder to make a new project's folder in.
    Location,
    Folder(ProjectId),
}

pub struct FolderPicker {
    /// A hidden Preview must not put the system's folder dialog on screen.
    native_dialog: bool,
    pending: Option<(Target, mpsc::Receiver<Option<PathBuf>>)>,
}

impl FolderPicker {
    pub fn new(native_dialog: bool) -> Self {
        Self {
            native_dialog,
            pending: None,
        }
    }

    pub fn is_open(&self) -> bool {
        self.pending.is_some()
    }

    pub fn open(&mut self, target: Target, initial: Option<PathBuf>, ctx: &egui::Context) {
        if self.is_open() || !self.native_dialog {
            return;
        }
        let (sender, receiver) = mpsc::channel();
        self.pending = Some((target, receiver));
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let mut dialog = rfd::FileDialog::new().set_title(match target {
                Target::Location => "Choose where to create the project",
                _ => "Choose a project folder",
            });
            if let Some(path) = initial.filter(|path| path.is_dir()) {
                dialog = dialog.set_directory(path);
            }
            let _ = sender.send(dialog.pick_folder());
            ctx.request_repaint();
        });
    }

    pub fn poll(&mut self) -> Option<(Target, Option<PathBuf>)> {
        let (target, receiver) = self.pending.as_ref()?;
        let path = match receiver.try_recv() {
            Ok(path) => path,
            Err(mpsc::TryRecvError::Empty) => return None,
            Err(mpsc::TryRecvError::Disconnected) => None,
        };
        let target = *target;
        self.pending = None;
        Some((target, path))
    }
}

/// The path of a folder that exists.
pub fn folder_path(value: &str) -> anyhow::Result<PathBuf> {
    let path = absolute_path(value)?;
    anyhow::ensure!(
        path.is_dir(),
        "This folder doesn’t exist. Check the path or choose another folder."
    );
    Ok(path)
}

/// A typed path, which may start with `~`. Nothing has to be there yet.
pub fn absolute_path(value: &str) -> anyhow::Result<PathBuf> {
    let value = value.trim();
    let path = if value == "~" || value.starts_with("~/") {
        let home = dirs::home_dir().ok_or_else(|| {
            anyhow::anyhow!("Cannot find your home folder. Choose a folder instead.")
        })?;
        home.join(value.strip_prefix("~/").unwrap_or(""))
    } else {
        PathBuf::from(value)
    };
    anyhow::ensure!(
        path.is_absolute(),
        "Enter an absolute folder path, or use Choose folder."
    );
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_accept_directories_and_reject_files_and_relative_paths() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("file.txt");
        std::fs::write(&file, "test").unwrap();
        assert_eq!(
            folder_path(&format!(" {} ", dir.path().display())).unwrap(),
            dir.path()
        );
        assert!(folder_path(file.to_str().unwrap()).is_err());
        assert!(folder_path("relative/folder").is_err());
        assert!(folder_path("").is_err());
        assert!(folder_path(dir.path().join("missing").to_str().unwrap()).is_err());
    }
}
