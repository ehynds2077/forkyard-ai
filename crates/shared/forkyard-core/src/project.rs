//! Projects, their folders and their saved commands.
use std::path::{Path, PathBuf};

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{MergeAgentSettings, TodoOwner, Workspace};

pub type ProjectId = Uuid;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Project {
    #[serde(default)]
    pub merge_agent: MergeAgentSettings,
    /// Internal workspace for managers, separate from user projects.
    #[serde(default)]
    pub manager: bool,
    /// Manual sidebar visibility preference; never changes session lifecycle.
    #[serde(default)]
    pub inactive: bool,
    /// Internal grouping for sessions that span projects.
    #[serde(default)]
    pub miscellaneous: bool,
    pub id: ProjectId,
    pub name: String,
    pub repository: PathBuf,
    /// The branch the merge queue lands work on. Initially the branch chosen
    /// when adding the project, or the checkout's current branch.
    pub target_branch: String,
    /// Starting point for new worktrees in the primary repository. Empty uses
    /// the target branch; this never changes the integration target.
    #[serde(default)]
    pub default_base_branch: String,
    #[serde(default)]
    pub favorite_base_branches: Vec<String>,
    #[serde(default)]
    pub additional_folders: Vec<ProjectFolder>,
    /// Shell commands the user saved to run in this project's sessions, in
    /// the order they are listed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub commands: Vec<ProjectCommand>,
    /// The command a session's Run button starts. Read it with
    /// [`Project::default_command`]: with none chosen it is the first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_command: Option<Uuid>,
    #[serde(default, skip_serializing_if = "ProjectIcon::is_automatic")]
    pub icon: ProjectIcon,
}

/// The picture shown beside a project's name.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectIcon {
    /// The app icon found in the project's folders, if there is one.
    #[default]
    Automatic,
    Hidden,
    /// A file in the project's folders, so that the icon changes when it does.
    File(PathBuf),
    /// A PNG the user gave the project. The backend keeps it in its data folder.
    Image(Uuid),
}

impl ProjectIcon {
    /// The folder in a workspace's data folder that holds the projects' images.
    pub const FOLDER: &str = "project-icons";

    fn is_automatic(&self) -> bool {
        *self == Self::Automatic
    }

    /// Where a [`ProjectIcon::Image`] is, given the workspace's data folder.
    pub fn image_path(id: Uuid, data_root: &Path) -> PathBuf {
        data_root.join(Self::FOLDER).join(format!("{id}.png"))
    }
}

/// A shell command saved on a project, such as the one that starts its dev
/// server. It runs in a session's working folder, in a terminal tab of its
/// own. The user writes these; agents list and start them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectCommand {
    pub id: Uuid,
    /// What the user and agents call it. No two of a project's commands share
    /// a name, whatever the case.
    pub name: String,
    /// One line for the user's shell.
    pub command: String,
}

pub const MAX_PROJECT_COMMANDS: usize = 50;
pub const MAX_COMMAND_NAME: usize = 60;
pub const MAX_COMMAND_LINE: usize = 2000;

impl ProjectCommand {
    /// The command as it is saved: trimmed, or why it cannot be saved.
    fn checked(&self) -> Result<Self> {
        let name = self.name.trim();
        ensure!(!name.is_empty(), "Give the command a name");
        ensure!(
            !name.chars().any(char::is_control),
            "Use a single line for the command's name"
        );
        ensure!(
            name.chars().count() <= MAX_COMMAND_NAME,
            "Keep the command's name to {MAX_COMMAND_NAME} characters"
        );
        let command = self.command.trim();
        ensure!(!command.is_empty(), "Say what {name} runs");
        // It is typed into a shell, where a new line would run what is before it.
        ensure!(
            !command.chars().any(char::is_control),
            "Write what {name} runs on one line. Join steps with && or put them in a script"
        );
        ensure!(
            command.chars().count() <= MAX_COMMAND_LINE,
            "Keep what {name} runs to {MAX_COMMAND_LINE} characters, or put it in a script"
        );
        Ok(Self {
            id: self.id,
            name: name.to_owned(),
            command: command.to_owned(),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProjectFolder {
    pub path: PathBuf,
    /// None for an ordinary folder, or a repository without a usable local branch.
    /// A session's copy is the target when it was created: read where its work
    /// lands with [`Project::target_for`], which follows later changes.
    pub target_branch: Option<String>,
}

impl Project {
    pub fn is_user_project(&self) -> bool {
        !self.manager && !self.miscellaneous
    }

    pub fn base_branch(&self) -> Option<&str> {
        let branch = if self.default_base_branch.trim().is_empty() {
            &self.target_branch
        } else {
            &self.default_base_branch
        };
        (!branch.trim().is_empty()).then(|| branch.trim())
    }

    pub fn folders(&self) -> Vec<ProjectFolder> {
        let mut folders = vec![ProjectFolder {
            path: self.repository.clone(),
            target_branch: (!self.target_branch.is_empty()).then(|| self.target_branch.clone()),
        }];
        folders.extend(self.additional_folders.clone());
        folders
    }

    /// The command a session's Run button starts: the one the user chose, or
    /// the first while none is chosen.
    pub fn default_command(&self) -> Option<&ProjectCommand> {
        self.default_command
            .and_then(|id| self.commands.iter().find(|command| command.id == id))
            .or_else(|| self.commands.first())
    }

    /// A command by the name the user gave it, whatever the case.
    pub fn command_named(&self, name: &str) -> Option<&ProjectCommand> {
        let name = name.trim().to_lowercase();
        self.commands
            .iter()
            .find(|command| command.name.to_lowercase() == name)
    }

    /// The branch work in a registered repository lands on now. Sessions keep
    /// a copy of their folders from when they were created, so a target that
    /// has changed since is only found here.
    pub fn target_for(&self, repository: &std::path::Path) -> Option<&str> {
        if repository == self.repository {
            return (!self.target_branch.is_empty()).then_some(self.target_branch.as_str());
        }
        self.additional_folders
            .iter()
            .find(|folder| folder.path == repository)?
            .target_branch
            .as_deref()
    }
}

impl Workspace {
    /// Show the branch in the suggested name when the folder is already in
    /// the sidebar. Names also identify projects in commands and links.
    pub fn suggested_project_name(&self, repository: &Path, branch: &str) -> Option<String> {
        let name = repository.file_name()?.to_string_lossy();
        Some(
            if self.projects.iter().any(|p| p.repository == repository) {
                format!("{name} ({branch})")
            } else {
                name.into_owned()
            },
        )
    }

    /// Only primary Git repositories can be shared. Each project needs its
    /// own worktree base, including when that base follows the queue target.
    pub fn check_project_base(
        &self,
        repository: &Path,
        branch: &str,
        own: Option<ProjectId>,
    ) -> Result<()> {
        let branch = branch.trim();
        for other in self.projects.iter().filter(|p| Some(p.id) != own) {
            ensure!(
                !other
                    .additional_folders
                    .iter()
                    .any(|f| f.path == repository),
                "This folder is already part of “{}”",
                other.name
            );
            if other.repository != repository {
                continue;
            }
            ensure!(
                other.is_user_project() && !other.target_branch.is_empty() && !branch.is_empty(),
                "This folder is already registered in “{}”",
                other.name
            );
            ensure!(
                other.base_branch() != Some(branch),
                "“{}” already uses {branch}. Choose a different base branch.",
                other.name
            );
        }
        Ok(())
    }

    pub fn add_project(
        &mut self,
        name: impl Into<String>,
        repository: PathBuf,
        target_branch: impl Into<String>,
    ) -> Result<ProjectId> {
        let name = name.into();
        let target_branch = target_branch.into();
        ensure!(!name.trim().is_empty(), "Give the project a name");
        ensure!(repository.is_absolute(), "Repository path must be absolute");
        self.check_project_base(&repository, &target_branch, None)?;
        if self.projects.iter().any(|p| p.repository == repository) {
            self.free_project_name(&name, None)?;
        }
        let id = Uuid::new_v4();
        self.projects.push(Project {
            merge_agent: Default::default(),
            manager: false,
            inactive: false,
            miscellaneous: false,
            id,
            name,
            repository,
            target_branch,
            default_base_branch: String::new(),
            favorite_base_branches: vec![],
            additional_folders: vec![],
            commands: vec![],
            default_command: None,
            icon: ProjectIcon::Automatic,
        });
        Ok(id)
    }

    /// Change the name Forkyard shows for a project. Its folders keep theirs.
    pub fn rename_project(&mut self, id: ProjectId, name: &str) -> Result<()> {
        let index = self
            .projects
            .iter()
            .position(|project| project.id == id)
            .ok_or_else(|| anyhow::anyhow!("Project not found"))?;
        ensure!(
            self.projects[index].is_user_project(),
            "Forkyard names this project itself"
        );
        self.projects[index].name = self.free_project_name(name, Some(id))?;
        Ok(())
    }

    /// Change the picture shown beside a project's name.
    pub fn set_project_icon(&mut self, id: ProjectId, icon: ProjectIcon) -> Result<()> {
        if let ProjectIcon::File(path) = &icon {
            ensure!(path.is_absolute(), "The icon's path must be absolute");
        }
        let project = self
            .projects
            .iter_mut()
            .find(|project| project.id == id)
            .ok_or_else(|| anyhow::anyhow!("Project not found"))?;
        ensure!(project.is_user_project(), "Icons are for your own projects");
        project.icon = icon;
        Ok(())
    }

    /// The name a project is saved under, if no project but `own` has it.
    pub fn free_project_name(&self, name: &str, own: Option<ProjectId>) -> Result<String> {
        let name = name.trim();
        ensure!(!name.is_empty(), "Give the project a name");
        ensure!(
            !name.chars().any(char::is_control),
            "Use a single line for the project name"
        );
        // Commands and links find a project by its name.
        ensure!(
            !self.projects.iter().any(|other| Some(other.id) != own
                && other.is_user_project()
                && other.name.trim().to_lowercase() == name.to_lowercase()),
            "Another project is already called {name}"
        );
        Ok(name.to_owned())
    }

    /// Replace a project's saved commands, in the order given. `default` is
    /// the one a session's Run button starts; with none, it is the first.
    pub fn set_project_commands(
        &mut self,
        project: ProjectId,
        commands: &[ProjectCommand],
        default: Option<Uuid>,
    ) -> Result<()> {
        ensure!(
            commands.len() <= MAX_PROJECT_COMMANDS,
            "A project can have up to {MAX_PROJECT_COMMANDS} commands"
        );
        let mut checked: Vec<ProjectCommand> = Vec::with_capacity(commands.len());
        for command in commands {
            let command = command.checked()?;
            ensure!(
                checked.iter().all(|other| other.id != command.id),
                "Two commands have the same ID"
            );
            ensure!(
                checked
                    .iter()
                    .all(|other| other.name.to_lowercase() != command.name.to_lowercase()),
                "Another command is already called {}",
                command.name
            );
            checked.push(command);
        }
        let project = self
            .projects
            .iter_mut()
            .find(|p| p.id == project)
            .ok_or_else(|| anyhow::anyhow!("Project not found"))?;
        ensure!(
            project.is_user_project(),
            "Commands are saved on your own projects"
        );
        project.default_command = default.filter(|id| checked.iter().any(|c| c.id == *id));
        project.commands = checked;
        Ok(())
    }

    /// A project can be deleted once each of its sessions can be.
    pub fn check_project_removal(&self, id: ProjectId) -> Result<()> {
        let project = self
            .projects
            .iter()
            .find(|project| project.id == id)
            .ok_or_else(|| anyhow::anyhow!("Project not found"))?;
        ensure!(
            project.is_user_project(),
            "Forkyard keeps this project for its own sessions"
        );
        for session in self.sessions.iter().filter(|s| s.project_id == id) {
            self.check_session_removal(session.id)
                .map_err(|error| anyhow::anyhow!("Session “{}”: {error:#}", session.title))?;
        }
        Ok(())
    }

    /// Forgets a project along with its sessions and todos. Its folders are
    /// the user's and are never touched.
    pub fn delete_project(&mut self, id: ProjectId) -> Result<()> {
        self.check_project_removal(id)?;
        let sessions: Vec<_> = self
            .sessions
            .iter()
            .filter(|session| session.project_id == id)
            .map(|session| session.id)
            .collect();
        for session in sessions {
            self.delete_session(session)?;
        }
        self.todos
            .retain(|todo| todo.owner != TodoOwner::Project(id));
        self.todo_sections
            .retain(|section| section.owner != TodoOwner::Project(id));
        self.workflows.retain(|w| w.project != id);
        self.projects.retain(|project| project.id != id);
        Ok(())
    }

    pub fn add_folder(&mut self, project_id: ProjectId, folder: ProjectFolder) -> Result<()> {
        ensure!(folder.path.is_absolute(), "Folder path must be absolute");
        ensure!(
            !self
                .projects
                .iter()
                .flat_map(Project::folders)
                .any(|f| f.path == folder.path),
            "This folder is already registered"
        );
        let project = self
            .projects
            .iter_mut()
            .find(|p| p.id == project_id)
            .ok_or_else(|| anyhow::anyhow!("Project not found"))?;
        project.additional_folders.push(folder);
        Ok(())
    }
}
