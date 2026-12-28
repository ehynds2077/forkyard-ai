//! Decides whether a Watch reply changes anything a viewer draws.
//!
//! A visible terminal makes viewers poll Watch every 16 ms. Repainting for every
//! reply kept an idle window drawing at the display rate, so viewers now wake
//! only when a reply differs from the previous one. The backend increments
//! `revision` for every request, so it cannot serve as the comparison. A
//! backend with workspace versions sends the workspace only when it changed.
use crate::{
    backend::{ScreenshotRequest, SessionState, Snapshot},
    terminal::TerminalKey,
};
use forkyard_core::{AgentPreset, Provider, SessionId};
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use uuid::Uuid;

#[derive(Default)]
pub(super) struct Changes {
    state: Vec<u8>,
    /// The last workspace from a backend without workspace versions.
    workspace: Vec<u8>,
    histories: HashMap<SessionId, Vec<u8>>,
    scratch: Vec<u8>,
    error: Option<String>,
}

/// Everything in a Snapshot that a viewer shows, in a deterministic order.
#[derive(Serialize)]
struct Visible<'a> {
    instance: Uuid,
    pid: u32,
    version: &'a str,
    sessions: BTreeMap<SessionId, &'a SessionState>,
    terminals: Vec<Terminal>,
    default_worktree: bool,
    default_provider: Option<Provider>,
    default_preset: &'a Option<String>,
    agent_presets: &'a [AgentPreset],
    companion_enabled: bool,
    pairing: &'a Value,
    notice: &'a Option<String>,
    screenshots: &'a [ScreenshotRequest],
}

/// A terminal's status without its content, which frames and deltas report.
#[derive(Serialize)]
struct Terminal {
    key: TerminalKey,
    generation: Uuid,
    alive: bool,
    process_id: Option<u32>,
    owner: Option<Uuid>,
}

impl Changes {
    /// Records a Watch reply and reports whether a viewer should repaint for it.
    pub(super) fn observe(&mut self, result: &Result<Snapshot, String>) -> bool {
        let snapshot = match result {
            Ok(snapshot) => snapshot,
            Err(error) => {
                // The first reply after recovery must repaint even if it matches.
                self.state.clear();
                self.workspace.clear();
                self.histories.clear();
                let changed = self.error.as_ref() != Some(error);
                self.error = Some(error.clone());
                return changed;
            }
        };
        let mut changed = self.error.take().is_some();
        // The backend sends a frame or delta only for terminals whose content moved.
        changed |= snapshot
            .terminals
            .iter()
            .any(|terminal| terminal.frame.is_some() || terminal.delta.is_some());
        let mut terminals: Vec<_> = snapshot
            .terminals
            .iter()
            .map(|t| Terminal {
                key: t.key,
                generation: t.generation,
                alive: t.alive,
                process_id: t.process_id,
                owner: t.owner,
            })
            .collect();
        terminals.sort_by_key(|t| (t.key.session, t.key.shell));
        let visible = Visible {
            instance: snapshot.instance,
            pid: snapshot.pid,
            version: &snapshot.version,
            sessions: snapshot.sessions.iter().map(|(id, s)| (*id, s)).collect(),
            terminals,
            default_worktree: snapshot.default_worktree,
            default_provider: snapshot.default_provider,
            default_preset: &snapshot.default_preset,
            agent_presets: &snapshot.agent_presets,
            companion_enabled: snapshot.companion_enabled,
            pairing: &snapshot.pairing,
            notice: &snapshot.notice,
            screenshots: &snapshot.screenshots,
        };
        changed |= replace(&mut self.state, &mut self.scratch, &visible);
        match (&snapshot.workspace, snapshot.workspace_version) {
            (None, _) => {}
            (Some(workspace), 0) => {
                changed |= replace(&mut self.workspace, &mut self.scratch, workspace);
            }
            (Some(_), _) => changed = true,
        }
        // Histories arrive only on some replies, so a missing one is not a change.
        self.histories
            .retain(|id, _| snapshot.sessions.contains_key(id));
        for (id, history) in &snapshot.histories {
            let previous = self.histories.entry(*id).or_default();
            changed |= replace(previous, &mut self.scratch, history);
        }
        changed
    }
}

/// Serializes `value` and keeps it in `previous` when it differs from what was there.
fn replace(previous: &mut Vec<u8>, scratch: &mut Vec<u8>, value: &impl Serialize) -> bool {
    scratch.clear();
    if serde_json::to_writer(&mut *scratch, value).is_err() {
        previous.clear();
        return true;
    }
    if *previous == *scratch {
        return false;
    }
    std::mem::swap(previous, scratch);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        backend::History,
        terminal::{TerminalFrame, TerminalInfo},
    };
    use forkyard_core::Workspace;

    fn snapshot() -> Snapshot {
        Snapshot {
            instance: Uuid::nil(),
            revision: 1,
            pid: 1,
            version: "1".into(),
            workspace: Some(Workspace::default()),
            workspace_version: 0,
            sessions: HashMap::new(),
            histories: HashMap::new(),
            terminals: vec![],
            default_worktree: true,
            default_provider: None,
            default_preset: None,
            agent_presets: vec![],
            companion_enabled: false,
            pairing: Value::String("closed".into()),
            notice: None,
            screenshots: vec![],
        }
    }

    fn state(running: bool) -> SessionState {
        SessionState {
            running,
            starting: false,
            stopping: false,
            reconnecting: false,
            chat: None,
            generation: None,
            history_loading: false,
            input_reason: None,
        }
    }

    fn terminal(session: SessionId) -> TerminalInfo {
        TerminalInfo {
            key: TerminalKey {
                session,
                shell: false,
            },
            generation: Uuid::nil(),
            alive: true,
            busy: false,
            process_id: Some(7),
            owner: None,
            frame: None,
            delta: None,
        }
    }

    #[test]
    fn a_repeated_reply_does_not_repaint_even_with_a_new_revision() {
        let mut changes = Changes::default();
        let mut reply = snapshot();
        assert!(changes.observe(&Ok(reply.clone())));
        reply.revision += 1;
        assert!(!changes.observe(&Ok(reply)));
    }

    #[test]
    fn versioned_workspaces_repaint_only_when_sent() {
        let mut changes = Changes::default();
        let mut reply = snapshot();
        reply.workspace_version = 3;
        assert!(changes.observe(&Ok(reply.clone())));
        reply.workspace = None;
        assert!(!changes.observe(&Ok(reply.clone())));
        // A sent workspace is a changed one, even if it compares equal.
        reply.workspace = Some(Workspace::default());
        reply.workspace_version = 4;
        assert!(changes.observe(&Ok(reply)));
    }

    #[test]
    fn unversioned_workspaces_are_compared() {
        let mut changes = Changes::default();
        let mut reply = snapshot();
        changes.observe(&Ok(reply.clone()));
        assert!(!changes.observe(&Ok(reply.clone())));
        reply.workspace.as_mut().unwrap().schema_version += 1;
        assert!(changes.observe(&Ok(reply)));
    }

    #[test]
    fn visible_state_changes_repaint() {
        let mut changes = Changes::default();
        let session = Uuid::new_v4();
        let mut reply = snapshot();
        reply.sessions.insert(session, state(false));
        reply.terminals.push(terminal(session));
        changes.observe(&Ok(reply.clone()));

        reply.sessions.insert(session, state(true));
        assert!(changes.observe(&Ok(reply.clone())));
        reply.notice = Some("Merged".into());
        assert!(changes.observe(&Ok(reply.clone())));
        reply.terminals[0].alive = false;
        assert!(changes.observe(&Ok(reply.clone())));
        assert!(!changes.observe(&Ok(reply)));
    }

    #[test]
    fn session_order_is_not_a_change() {
        let mut changes = Changes::default();
        let ids: Vec<_> = (0..32).map(|_| Uuid::new_v4()).collect();
        let mut forward = snapshot();
        let mut backward = snapshot();
        for id in &ids {
            forward.sessions.insert(*id, state(false));
            forward.terminals.push(terminal(*id));
        }
        for id in ids.iter().rev() {
            backward.sessions.insert(*id, state(false));
            backward.terminals.push(terminal(*id));
        }
        changes.observe(&Ok(forward));
        assert!(!changes.observe(&Ok(backward)));
    }

    #[test]
    fn terminal_content_repaints() {
        let mut changes = Changes::default();
        let session = Uuid::new_v4();
        let mut reply = snapshot();
        reply.terminals.push(terminal(session));
        changes.observe(&Ok(reply.clone()));

        reply.terminals[0].frame = Some(TerminalFrame::capture(
            &crate::terminal::TerminalState::new(3, 20),
        ));
        assert!(changes.observe(&Ok(reply.clone())));
        assert!(changes.observe(&Ok(reply.clone())));
        reply.terminals[0].frame = None;
        assert!(!changes.observe(&Ok(reply)));
    }

    #[test]
    fn histories_repaint_only_when_they_change() {
        let mut changes = Changes::default();
        let session = Uuid::new_v4();
        let mut reply = snapshot();
        reply.sessions.insert(session, state(true));
        let mut with_history = reply.clone();
        with_history.histories.insert(
            session,
            History {
                events: vec![],
                error: None,
            },
        );
        assert!(changes.observe(&Ok(with_history.clone())));
        assert!(!changes.observe(&Ok(reply)));
        assert!(!changes.observe(&Ok(with_history.clone())));
        with_history.histories.get_mut(&session).unwrap().error = Some("Unreadable".into());
        assert!(changes.observe(&Ok(with_history)));
    }

    #[test]
    fn errors_repaint_once_and_recovery_repaints() {
        let mut changes = Changes::default();
        let reply = snapshot();
        changes.observe(&Ok(reply.clone()));
        assert!(changes.observe(&Err("Backend stopped".into())));
        assert!(!changes.observe(&Err("Backend stopped".into())));
        assert!(changes.observe(&Err("Backend is still starting".into())));
        assert!(changes.observe(&Ok(reply.clone())));
        assert!(!changes.observe(&Ok(reply)));
    }
}
