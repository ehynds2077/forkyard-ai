//! The user's todos and notes, and the images attached to them.
use std::path::{Path, PathBuf};

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{ProjectId, SessionId, Workspace};

/// A note is listed with the todos but is never completed or claimed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TodoKind {
    #[default]
    Todo,
    Note,
}

/// Whose list a todo is on. A session takes a todo off its project's list by
/// claiming it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TodoOwner {
    Project(ProjectId),
    Session(SessionId),
}

/// The user's todos and notes. Agents read them and claim todos; only the user
/// writes, completes and deletes them.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Todo {
    pub id: Uuid,
    pub owner: TodoOwner,
    #[serde(default)]
    pub kind: TodoKind,
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub details: String,
    #[serde(default)]
    pub done: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<TodoImage>,
}

/// An image attached to a todo or a note. The workspace keeps only this
/// record; the backend keeps the file in its data folder.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TodoImage {
    pub id: Uuid,
    /// The name of the file it came from.
    pub name: String,
    pub format: ImageFormat,
}

impl TodoImage {
    /// The folder in a workspace's data folder that holds every todo's images.
    pub const FOLDER: &str = "todo-images";

    /// Where the image is, given the workspace's data folder.
    pub fn path(&self, data_root: &Path) -> PathBuf {
        data_root
            .join(Self::FOLDER)
            .join(format!("{}.{}", self.id, self.format.extension()))
    }
}

/// The image formats every agent can read.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImageFormat {
    Png,
    Jpeg,
    Gif,
    Webp,
}

impl ImageFormat {
    /// What an image's first bytes say it is, whatever its file is called.
    pub fn of(bytes: &[u8]) -> Option<Self> {
        match bytes {
            [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, ..] => Some(Self::Png),
            [0xff, 0xd8, 0xff, ..] => Some(Self::Jpeg),
            [b'G', b'I', b'F', b'8', b'7' | b'9', b'a', ..] => Some(Self::Gif),
            [
                b'R',
                b'I',
                b'F',
                b'F',
                _,
                _,
                _,
                _,
                b'W',
                b'E',
                b'B',
                b'P',
                ..,
            ] => Some(Self::Webp),
            _ => None,
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
            Self::Gif => "gif",
            Self::Webp => "webp",
        }
    }
}

impl Todo {
    /// Work still to do: notes and finished todos are not.
    pub fn is_open(&self) -> bool {
        self.kind == TodoKind::Todo && !self.done
    }
}

pub const MAX_TODO_TITLE: usize = 200;
pub const MAX_TODO_DETAILS: usize = 16 * 1024;
pub const MAX_TODO_IMAGES: usize = 10;
pub const MAX_TODO_IMAGE_BYTES: usize = 20 * 1024 * 1024;

fn todo_text(title: &str, details: &str) -> Result<(String, String)> {
    let title = title.trim();
    ensure!(!title.is_empty(), "Give it a title");
    ensure!(
        !title.chars().any(char::is_control),
        "Use a single line for the title"
    );
    ensure!(
        title.chars().count() <= MAX_TODO_TITLE,
        "Keep the title to {MAX_TODO_TITLE} characters, and put the rest in the details"
    );
    let details = details.trim();
    ensure!(
        details.len() <= MAX_TODO_DETAILS,
        "Keep the details under 16 KB"
    );
    Ok((title.to_owned(), details.to_owned()))
}

impl Workspace {
    /// One list, in the order the user sees it.
    pub fn todos(&self, owner: TodoOwner) -> impl Iterator<Item = &Todo> {
        self.todos.iter().filter(move |todo| todo.owner == owner)
    }

    pub fn add_todo(
        &mut self,
        owner: TodoOwner,
        kind: TodoKind,
        title: &str,
        details: &str,
    ) -> Result<Uuid> {
        match owner {
            TodoOwner::Project(id) => ensure!(
                self.projects.iter().any(|p| p.id == id),
                "Project not found"
            ),
            TodoOwner::Session(id) => {
                self.session(id)?;
            }
        }
        let (title, details) = todo_text(title, details)?;
        let id = Uuid::new_v4();
        self.todos.push(Todo {
            id,
            owner,
            kind,
            title,
            details,
            done: false,
            images: vec![],
        });
        Ok(id)
    }

    fn todo_mut(&mut self, id: Uuid) -> Result<&mut Todo> {
        self.todos
            .iter_mut()
            .find(|todo| todo.id == id)
            .ok_or_else(|| anyhow::anyhow!("Todo not found"))
    }

    pub fn edit_todo(&mut self, id: Uuid, title: &str, details: &str) -> Result<()> {
        let (title, details) = todo_text(title, details)?;
        let todo = self.todo_mut(id)?;
        todo.title = title;
        todo.details = details;
        Ok(())
    }

    /// Attach images to a todo or a note after those it has, and take others off it.
    pub fn change_todo_images(
        &mut self,
        id: Uuid,
        add: Vec<TodoImage>,
        remove: &[Uuid],
    ) -> Result<()> {
        let todo = self.todo_mut(id)?;
        let mut images = todo.images.clone();
        images.retain(|image| !remove.contains(&image.id));
        images.extend(add);
        ensure!(
            images.len() <= MAX_TODO_IMAGES,
            "Attach up to {MAX_TODO_IMAGES} images to one item"
        );
        todo.images = images;
        Ok(())
    }

    /// Put a todo or a note in front of another on the same list, or at the
    /// end of the list.
    pub fn move_todo(&mut self, id: Uuid, before: Option<Uuid>) -> Result<()> {
        let owner = self.todo_mut(id)?.owner;
        if let Some(before) = before {
            ensure!(
                self.todo_mut(before)?.owner == owner,
                "These are no longer on the same list"
            );
            if before == id {
                return Ok(());
            }
        }
        let position = |todos: &[Todo], id| todos.iter().position(|todo| todo.id == id);
        let Some(from) = position(&self.todos, id) else {
            return Ok(());
        };
        let todo = self.todos.remove(from);
        let to = before
            .and_then(|before| position(&self.todos, before))
            .unwrap_or(self.todos.len());
        self.todos.insert(to, todo);
        Ok(())
    }

    pub fn complete_todo(&mut self, id: Uuid, done: bool) -> Result<()> {
        let todo = self.todo_mut(id)?;
        ensure!(todo.kind == TodoKind::Todo, "A note cannot be completed");
        todo.done = done;
        Ok(())
    }

    pub fn delete_todo(&mut self, id: Uuid) -> Result<()> {
        self.todo_mut(id)?;
        self.todos.retain(|todo| todo.id != id);
        Ok(())
    }

    /// Move an open todo from the session's project list to the end of the
    /// session's own. Claiming a todo the session already has changes nothing.
    pub fn claim_todo(&mut self, session: SessionId, id: Uuid) -> Result<()> {
        let actor = self.session(session)?;
        ensure!(!actor.is_archived(), "This session is archived");
        let project = actor.project_id;
        let index = self
            .todos
            .iter()
            .position(|todo| todo.id == id)
            .ok_or_else(|| anyhow::anyhow!("Todo not found"))?;
        let todo = &self.todos[index];
        match todo.owner {
            TodoOwner::Session(owner) if owner == session => return Ok(()),
            TodoOwner::Session(owner) => ensure!(
                self.session(owner)?.project_id != project,
                "Another session has already claimed this todo"
            ),
            TodoOwner::Project(_) => {}
        }
        ensure!(
            todo.owner == TodoOwner::Project(project),
            "Only todos on your project's list can be claimed"
        );
        ensure!(todo.kind == TodoKind::Todo, "A note cannot be claimed");
        ensure!(!todo.done, "This todo is already done");
        let mut todo = self.todos.remove(index);
        todo.owner = TodoOwner::Session(session);
        self.todos.push(todo);
        Ok(())
    }

    /// A session that is archived or deleted hands its unfinished todos back
    /// to its project. Finished todos and notes stay with it. Manager and
    /// cleanup sessions have no project list to hand them to.
    pub(crate) fn release_todos(&mut self, id: SessionId) {
        let Some(project) = self
            .sessions
            .iter()
            .find(|session| session.id == id)
            .map(|session| session.project_id)
            .filter(|project| {
                self.projects
                    .iter()
                    .any(|p| p.id == *project && p.is_user_project())
            })
        else {
            return;
        };
        let (mut released, mut todos): (Vec<_>, Vec<_>) = std::mem::take(&mut self.todos)
            .into_iter()
            .partition(|todo| todo.owner == TodoOwner::Session(id) && todo.is_open());
        for todo in &mut released {
            todo.owner = TodoOwner::Project(project);
        }
        todos.append(&mut released);
        self.todos = todos;
    }
}
