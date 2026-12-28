use crate::controller::Controller;
use anyhow::Result;
use forkyard_core::{ProjectId, SessionRole, Workspace};
use std::path::Path;

fn ensure_project(workspace: &mut Workspace, root: &Path) -> Result<ProjectId> {
    if let Some(project) = workspace.projects.iter().find(|p| p.manager) {
        std::fs::create_dir_all(&project.repository)?;
        return Ok(project.id);
    }
    let directory = root.join("manager");
    std::fs::create_dir_all(&directory)?;
    let id = workspace.add_project("Manager", directory, "")?;
    workspace
        .projects
        .iter_mut()
        .find(|p| p.id == id)
        .unwrap()
        .manager = true;
    Ok(id)
}

/// Move existing conversations into the manager group, retaining the folders
/// their provider conversations and any live processes were launched with.
pub(crate) fn migrate(workspace: &mut Workspace, root: &Path) -> Result<bool> {
    let sessions = workspace
        .sessions
        .iter()
        .filter(|s| {
            s.role == SessionRole::Coordinator
                && !workspace
                    .projects
                    .iter()
                    .any(|p| p.id == s.project_id && p.manager)
        })
        .map(|s| s.id)
        .collect::<Vec<_>>();
    if sessions.is_empty() {
        return Ok(false);
    }
    let project = ensure_project(workspace, root)?;
    for id in sessions {
        let working_directory = workspace.working_folders(id)?[0].clone();
        let old_project = workspace.session(id)?.project_id;
        let folders = workspace
            .projects
            .iter()
            .find(|p| p.id == old_project)
            .unwrap()
            .folders();
        let session = workspace.session_mut(id)?;
        session.project_id = project;
        session.working_directory = Some(working_directory);
        if session.folders.is_empty() {
            session.folders = folders;
        }
    }
    Ok(true)
}

impl Controller {
    pub fn ensure_manager_project(&mut self) -> Result<ProjectId> {
        let root = self.data_root.clone();
        self.commit(|workspace| ensure_project(workspace, &root))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TestController;
    use forkyard_core::{Provider, SessionKind, SessionStatus, Store};
    use forkyard_protocol::backend::SessionRequest;

    #[test]
    fn manager_launch_uses_its_own_directory_without_a_user_project() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::new(directory.path().join("workspace.json"));
        let mut controller =
            TestController::new(store, Workspace::default(), directory.path()).unwrap();
        let manager = controller.ensure_manager_project().unwrap();
        assert_eq!(manager, controller.ensure_manager_project().unwrap());
        let request = SessionRequest {
            model_options: None,
            // Older clients may still send a user project. The role decides
            // the manager's destination, even if that project no longer exists.
            project_id: uuid::Uuid::new_v4(),
            title: "Manager".into(),
            prompt: String::new(),
            provider: Provider::Codex,
            kind: SessionKind::Agent,
            role: SessionRole::Coordinator,
            isolated: true,
            base_branch: Some("main".into()),
            parent: None,
            todo: None,
        };
        let id = controller.create_session(request.clone()).unwrap();
        let workspace = Store::new(directory.path().join("workspace.json"))
            .load()
            .unwrap();
        assert_eq!(workspace.session(id).unwrap().project_id, manager);
        assert_eq!(
            workspace.working_folders(id).unwrap(),
            [directory.path().join("manager")]
        );
        assert!(directory.path().join("manager").is_dir());
        assert!(!directory.path().join("worktrees").exists());
        assert!(!controller.runtime.is_running(id)); // History loads before any provider launch.
        assert!(
            controller
                .create_session(SessionRequest {
                    model_options: None,
                    project_id: manager,
                    role: SessionRole::Worker,
                    ..request
                })
                .is_err()
        );
        assert_eq!(controller.workspace.sessions.len(), 1);
    }

    #[test]
    fn legacy_managers_move_groups_without_changing_live_or_saved_conversations() {
        let directory = tempfile::tempdir().unwrap();
        let mut workspace = Workspace::default();
        let project = workspace
            .add_project("Project", directory.path().join("repo"), "main")
            .unwrap();
        workspace.projects[0]
            .additional_folders
            .push(forkyard_core::ProjectFolder {
                path: directory.path().join("other"),
                target_branch: None,
            });
        let worker = workspace
            .create_session(project, "Worker", "", Provider::Codex, SessionRole::Worker)
            .unwrap();
        let manager = workspace
            .create_session(
                project,
                "Coordinator",
                "",
                Provider::Claude,
                SessionRole::Coordinator,
            )
            .unwrap();
        let session = workspace.session_mut(manager).unwrap();
        session.status = SessionStatus::Running;
        session.provider_session_id = Some("saved-manager-conversation".into());
        session.folders.clear(); // Older snapshots derive their folders from the project.
        let original = workspace.working_folders(manager).unwrap();
        let store = Store::new(directory.path().join("workspace.json"));
        let controller = TestController::new(store, workspace, directory.path()).unwrap();
        let mut saved = Store::new(directory.path().join("workspace.json"))
            .load()
            .unwrap();
        let session = saved.session(manager).unwrap();
        assert_ne!(session.project_id, project);
        assert_eq!(session.status, SessionStatus::Running);
        assert_eq!(
            session.provider_session_id.as_deref(),
            Some("saved-manager-conversation")
        );
        assert_eq!(saved.working_folders(manager).unwrap(), original);
        assert_eq!(saved.session(worker).unwrap().project_id, project);
        assert!(!migrate(&mut saved, directory.path()).unwrap());
        assert_eq!(saved.projects.len(), 2);
        assert_eq!(
            controller.workspace.session(manager).unwrap().project_id,
            saved.session(manager).unwrap().project_id
        );
    }
}
