use crate::controller::Controller;
use anyhow::{Result, ensure};
use forkyard_core::{SessionId, SessionStatus, SessionTerminal};
use uuid::Uuid;

impl Controller {
    pub(crate) fn terminal_folder(&self, session: SessionId) -> Result<std::path::PathBuf> {
        let owner = self.workspace.session(session)?;
        ensure!(
            !owner.is_archived(),
            "Restore this session before opening a terminal"
        );
        ensure!(
            owner.status != SessionStatus::Provisioning,
            "Wait for the worktree to finish preparing"
        );
        Ok(self.workspace.working_folders(session)?[0].clone())
    }

    pub fn new_terminal(&mut self, session: SessionId) -> Result<Uuid> {
        let folder = self.terminal_folder(session)?;
        let id = Uuid::new_v4();
        let number = self
            .workspace
            .terminals
            .iter()
            .filter(|tab| tab.session == session)
            .filter_map(|tab| tab.title.strip_prefix("Terminal ")?.parse::<usize>().ok())
            .max()
            .unwrap_or(0)
            + 1;
        // Persist ownership before launching so reconnects and cleanup can always
        // associate this independent runtime slot with its session's worktree.
        self.commit(|state| {
            state.terminals.push(SessionTerminal {
                id,
                session,
                title: format!("Terminal {number}"),
                closed: false,
                command: None,
            });
            Ok(())
        })?;
        if let Err(error) = self.runtime.start_shell(id, &folder) {
            // Retain the tab if launch succeeded but its response was lost. It can
            // reconnect safely; a failed launch can be retried with Start terminal.
            self.notice = Some(format!("Terminal could not start: {error:#}"));
        }
        Ok(id)
    }

    pub fn start_terminal(&mut self, session: SessionId, terminal: Uuid) -> Result<()> {
        let folder = self.terminal_folder(session)?;
        ensure!(
            self.workspace
                .session_terminals(session)
                .any(|tab| tab.id == terminal),
            "Terminal does not belong to this session"
        );
        self.runtime.start_shell(terminal, &folder)
    }

    pub fn close_terminal(&mut self, session: SessionId, terminal: Uuid) -> Result<()> {
        ensure!(
            self.workspace
                .terminals
                .iter()
                .any(|tab| tab.id == terminal && tab.session == session),
            "Terminal does not belong to this session"
        );
        self.runtime.stop_shell(terminal)?;
        self.commit(|state| {
            state
                .terminals
                .iter_mut()
                .find(|tab| tab.id == terminal)
                .unwrap()
                .closed = true;
            // Legacy shells share their session's history directory. Never delete
            // that directory while the agent session still exists.
            if terminal != session && !state.pending_session_deletions.contains(&terminal) {
                state.pending_session_deletions.push(terminal);
            }
            Ok(())
        })
    }

    pub(crate) fn session_terminals_running(&self, session: SessionId) -> bool {
        self.runtime.shells.iter().any(|(id, console)| {
            self.workspace.terminal_owner(*id) == session && console.is_alive()
        })
    }

    pub(crate) fn stop_session_terminals(&mut self, session: SessionId) -> Result<()> {
        let ids = self
            .workspace
            .terminals
            .iter()
            .filter(|tab| tab.session == session)
            .map(|tab| tab.id)
            .chain([session])
            .collect::<Vec<_>>();
        for id in ids {
            self.runtime.stop_shell(id)?;
        }
        Ok(())
    }

    pub(crate) fn adopt_legacy_terminals(&mut self) -> Result<()> {
        let ids = self
            .runtime
            .shells
            .keys()
            .copied()
            .filter(|id| {
                self.workspace.session(*id).is_ok()
                    && !self.workspace.terminals.iter().any(|tab| tab.id == *id)
            })
            .collect::<Vec<_>>();
        if !ids.is_empty() {
            self.commit(|state| {
                for id in ids {
                    state.terminals.push(SessionTerminal {
                        id,
                        session: id,
                        title: "Terminal 1".into(),
                        closed: false,
                        command: None,
                    });
                }
                Ok(())
            })?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TestController;
    use forkyard_core::{Provider, SessionRole, Store, Workspace};
    use std::time::{Duration, Instant};

    fn fixture(root: &std::path::Path) -> (TestController, SessionId, std::path::PathBuf) {
        let mut state = Workspace::default();
        let project = state.add_project("Project", root.into(), "").unwrap();
        let session = state
            .create_session(project, "Agent", "", Provider::Codex, SessionRole::Worker)
            .unwrap();
        let folder = root.join("session-worktree");
        std::fs::create_dir(&folder).unwrap();
        state.session_mut(session).unwrap().working_directory = Some(folder.clone());
        state.session_mut(session).unwrap().status = SessionStatus::Idle;
        let controller =
            TestController::new(Store::new(root.join("workspace.json")), state, root).unwrap();
        (controller, session, folder)
    }

    fn wait(mut condition: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !condition() {
            assert!(Instant::now() < deadline, "terminal operation timed out");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn independent_shells_use_the_session_folder_and_close_without_creating_sessions() {
        let directory = tempfile::tempdir().unwrap();
        let (mut controller, session, folder) = fixture(directory.path());
        let session_count = controller.workspace.sessions.len();
        let first = controller.new_terminal(session).unwrap();
        let second = controller.new_terminal(session).unwrap();
        assert_ne!(first, second);
        assert_ne!(
            controller.runtime.shells[&first].process_id,
            controller.runtime.shells[&second].process_id
        );
        assert_eq!(controller.workspace.sessions.len(), session_count);
        assert_eq!(controller.workspace.session_terminals(session).count(), 2);
        assert!(controller.live_worktree_sessions().contains(&session));
        assert!(!controller.live_worktree_sessions().contains(&first));
        controller.runtime.shells[&first]
            .write(b"pwd > forkyard-terminal-cwd.txt\r")
            .unwrap();
        // The shell creates the file before `pwd` writes to it.
        wait(|| {
            std::fs::read_to_string(folder.join("forkyard-terminal-cwd.txt"))
                .is_ok_and(|text| text.ends_with('\n'))
        });
        assert_eq!(
            std::fs::read_to_string(folder.join("forkyard-terminal-cwd.txt"))
                .unwrap()
                .trim(),
            folder.canonicalize().unwrap().to_str().unwrap()
        );
        let restored = Store::new(directory.path().join("workspace.json"))
            .load()
            .unwrap();
        assert_eq!(
            restored
                .session_terminals(session)
                .map(|tab| tab.id)
                .collect::<Vec<_>>(),
            vec![first, second]
        );
        assert!(controller.close_terminal(Uuid::new_v4(), first).is_err());
        controller.close_terminal(session, first).unwrap();
        wait(|| {
            controller.poll();
            !controller
                .runtime
                .shells
                .get(&first)
                .is_some_and(|s| s.is_alive())
        });
        assert!(controller.runtime.shells[&second].is_alive());
        assert_eq!(controller.workspace.session_terminals(session).count(), 1);
        assert!(controller.start_terminal(session, first).is_err());
        controller.archive_session(session).unwrap();
        wait(|| {
            controller.poll();
            !controller.session_terminals_running(session)
        });
        assert!(controller.new_terminal(session).is_err());
        controller.shutdown().unwrap();
    }

    #[test]
    fn deleting_a_session_cleans_up_its_terminal_histories() {
        let directory = tempfile::tempdir().unwrap();
        let (mut controller, session, _) = fixture(directory.path());
        let first = controller.new_terminal(session).unwrap();
        let second = controller.new_terminal(session).unwrap();
        controller.delete_session(session).unwrap();
        assert!(
            controller
                .workspace
                .pending_session_deletions
                .contains(&first)
        );
        assert!(
            controller
                .workspace
                .pending_session_deletions
                .contains(&second)
        );
        controller.workspace.validate().unwrap();
        wait(|| {
            controller.poll();
            controller.workspace.pending_session_deletions.is_empty()
        });
        assert!(controller.workspace.terminals.is_empty());
        assert!(
            !directory
                .path()
                .join("sessions")
                .join(first.to_string())
                .exists()
        );
        assert!(
            !directory
                .path()
                .join("sessions")
                .join(second.to_string())
                .exists()
        );
        controller.shutdown().unwrap();
    }

    #[test]
    fn legacy_shell_closure_preserves_agent_history_and_can_reopen() {
        let directory = tempfile::tempdir().unwrap();
        let (mut controller, session, _) = fixture(directory.path());
        controller.open_shell(session).unwrap();
        assert_eq!(controller.workspace.primary_terminal(session), session);
        controller.close_terminal(session, session).unwrap();
        assert!(
            !controller
                .workspace
                .pending_session_deletions
                .contains(&session)
        );
        wait(|| {
            controller.poll();
            !controller.session_terminals_running(session)
        });
        controller.open_shell(session).unwrap();
        assert_eq!(controller.workspace.session_terminals(session).count(), 1);
        controller.shutdown().unwrap();
    }
}
