//! The files of the images attached to todos, and of the icons given to projects.
//! The workspace names them; they are kept in its data folder, where the user's
//! agents can open them.
use anyhow::{Context, Result, ensure};
use forkyard_core::{ImageFormat, MAX_TODO_IMAGE_BYTES, ProjectIcon, TodoImage, Workspace};
use forkyard_protocol::backend::{MAX_NEW_TODO_IMAGES_BYTES, MAX_PROJECT_ICON_BYTES, NewTodoImage};
use std::{
    fs,
    path::{Path, PathBuf},
};
use uuid::Uuid;

/// Files just written for a todo. They are removed again unless it is saved.
pub(crate) struct Saved {
    root: PathBuf,
    images: Vec<TodoImage>,
}

impl Saved {
    pub fn images(&self) -> Vec<TodoImage> {
        self.images.clone()
    }

    pub fn keep(mut self) {
        self.images.clear();
    }
}

impl Drop for Saved {
    fn drop(&mut self) {
        for image in &self.images {
            let _ = fs::remove_file(image.path(&self.root));
        }
    }
}

pub(crate) fn save(root: &Path, images: &[NewTodoImage]) -> Result<Saved> {
    let mut saved = Saved {
        root: root.into(),
        images: vec![],
    };
    if images.is_empty() {
        return Ok(saved);
    }
    ensure!(
        images.iter().map(|image| image.data.len()).sum::<usize>() <= MAX_NEW_TODO_IMAGES_BYTES,
        "Attach up to {} MB of images at a time",
        MAX_NEW_TODO_IMAGES_BYTES / 1024 / 1024
    );
    fs::create_dir_all(root.join(TodoImage::FOLDER)).context("Create the folder for images")?;
    for image in images {
        ensure!(
            image.data.len() <= MAX_TODO_IMAGE_BYTES,
            "{} is larger than {} MB",
            image.name,
            MAX_TODO_IMAGE_BYTES / 1024 / 1024
        );
        let format = ImageFormat::of(&image.data)
            .with_context(|| format!("{} is not a PNG, JPEG, GIF or WebP image", image.name))?;
        let record = TodoImage {
            id: Uuid::new_v4(),
            name: image.name.clone(),
            format,
        };
        let path = record.path(root);
        // Listed first, so a file that could not be written whole is removed.
        saved.images.push(record);
        fs::write(&path, &image.data).with_context(|| format!("Save {}", image.name))?;
    }
    Ok(saved)
}

/// Keeps the image given to a project as its icon.
pub(crate) fn save_icon(root: &Path, png: &[u8]) -> Result<Uuid> {
    ensure!(
        png.len() <= MAX_PROJECT_ICON_BYTES && ImageFormat::of(png) == Some(ImageFormat::Png),
        "A project's icon must be a PNG of up to {} MB",
        MAX_PROJECT_ICON_BYTES / 1024 / 1024
    );
    let id = Uuid::new_v4();
    fs::create_dir_all(root.join(ProjectIcon::FOLDER)).context("Create the folder for icons")?;
    fs::write(ProjectIcon::image_path(id, root), png).context("Save the icon")?;
    Ok(id)
}

/// Removes the images no todo or project has any more. This waits until the backend
/// starts, and passes over any image the workspace still names elsewhere: an
/// agent can be sent a todo, or a session started from it, and the todo be
/// deleted before that agent has opened its images.
pub(crate) fn sweep(root: &Path, workspace: &Workspace) {
    let Ok(workspace) = serde_json::to_string(workspace) else {
        return;
    };
    let files = [TodoImage::FOLDER, ProjectIcon::FOLDER]
        .into_iter()
        .filter_map(|folder| fs::read_dir(root.join(folder)).ok())
        .flatten();
    for file in files.flatten() {
        let path = file.path();
        // Only files named as this module names them are its own to remove.
        if let Some(id) = path.file_stem().and_then(|stem| stem.to_str())
            && Uuid::parse_str(id).is_ok()
            && !workspace.contains(id)
        {
            let _ = fs::remove_file(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use forkyard_core::{TodoKind, TodoOwner};

    fn new(name: &str, data: &[u8]) -> NewTodoImage {
        NewTodoImage {
            name: name.into(),
            data: data.into(),
        }
    }

    fn files(root: &Path) -> usize {
        fs::read_dir(root.join(TodoImage::FOLDER)).map_or(0, Iterator::count)
    }

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\nimage";

    #[test]
    fn files_stay_only_when_the_todo_was_saved() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        drop(save(root, &[]).unwrap());
        assert!(!root.join(TodoImage::FOLDER).exists());

        drop(save(root, &[new("a.png", PNG), new("b.png", PNG)]).unwrap());
        assert_eq!(files(root), 0);
        // One that cannot be saved takes the others with it.
        let error = save(root, &[new("a.png", PNG), new("b.txt", b"text")])
            .err()
            .unwrap();
        assert!(error.to_string().contains("b.txt is not a PNG"));
        let large = vec![0; MAX_TODO_IMAGE_BYTES + 1];
        assert!(save(root, &[new("a.png", PNG), new("large.png", &large)]).is_err());
        assert_eq!(files(root), 0);

        let saved = save(root, &[new("photo.jpeg", b"\xff\xd8\xff\xe0image")]).unwrap();
        let image = saved.images().remove(0);
        saved.keep();
        assert_eq!(image.name, "photo.jpeg");
        let path = image.path(root);
        assert_eq!(path.extension().unwrap(), "jpg");
        assert_eq!(fs::read(path).unwrap(), b"\xff\xd8\xff\xe0image");
    }

    #[test]
    fn a_sweep_removes_only_images_the_workspace_no_longer_names() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        sweep(root, &Workspace::default());
        let mut images = (0..3).map(|_| {
            let saved = save(root, &[new("a.png", PNG)]).unwrap();
            let image = saved.images().remove(0);
            saved.keep();
            image
        });
        let (attached, sent, unused) = (
            images.next().unwrap(),
            images.next().unwrap(),
            images.next().unwrap(),
        );
        drop(images);
        let other = root.join(TodoImage::FOLDER).join("notes.txt");
        fs::write(&other, "mine").unwrap();
        let icon = save_icon(root, PNG).unwrap();
        let replaced = save_icon(root, PNG).unwrap();
        assert!(save_icon(root, b"<svg/>").is_err());

        let mut workspace = Workspace::default();
        let project = workspace.add_project("Project", root.into(), "").unwrap();
        workspace
            .set_project_icon(project, ProjectIcon::Image(icon))
            .unwrap();
        let owner = TodoOwner::Project(project);
        let todo = workspace
            .add_todo(owner, TodoKind::Todo, "Todo", "")
            .unwrap();
        workspace
            .change_todo_images(todo, vec![attached.clone()], &[])
            .unwrap();
        // A session was started from a todo that has since been deleted.
        workspace
            .create_session(
                project,
                "Session",
                format!("Look at {}", sent.path(root).display()),
                forkyard_core::Provider::Codex,
                forkyard_core::SessionRole::Worker,
            )
            .unwrap();
        sweep(root, &workspace);
        assert!(attached.path(root).exists() && sent.path(root).exists());
        assert!(!unused.path(root).exists());
        assert!(other.exists());
        assert!(ProjectIcon::image_path(icon, root).exists());
        assert!(!ProjectIcon::image_path(replaced, root).exists());
    }
}
