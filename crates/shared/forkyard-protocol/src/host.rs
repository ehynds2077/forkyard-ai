//! Versioned local protocol between the backend and the session host. A host
//! outlives many backends, so each must understand older builds of the other.
use crate::{
    agent::{ChatState, RuntimeUpdate},
    terminal::{TerminalCursor, TerminalInfo, TerminalKey},
};
use forkyard_agents::LaunchPlan;
use forkyard_core::{Provider, SessionId};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::HashMap, path::PathBuf};
use uuid::Uuid;

mod client;
pub use client::{Client, ensure_running, save_endpoint};

pub const VERSION: u32 = 1;
/// The [`Command::Receipt`] error for input the provider may or may not have
/// taken. Any other error is a definite rejection, which is safe to retry.
/// Running hosts already send this text, so it must not change.
pub const ACKNOWLEDGEMENT_LOST: &str = "Provider acknowledgement was lost; delivery is uncertain";
#[derive(Clone, Serialize, Deserialize)]
pub struct Endpoint {
    pub protocol: u32,
    pub instance: Uuid,
    pub address: std::net::SocketAddr,
    pub token: String,
    pub pid: u32,
    pub helper: PathBuf,
    pub control: String,
}
#[derive(Serialize, Deserialize)]
pub struct Request {
    pub protocol: u32,
    pub instance: Uuid,
    pub token: String,
    pub backend: Uuid,
    pub id: Uuid,
    pub command: Command,
}
#[derive(Serialize, Deserialize)]
pub enum Command {
    Ping,
    Attach,
    Status(crate::service::Status),
    Poll {
        offset: u64,
        terminals: Vec<TerminalCursor>,
        sessions: Vec<SessionId>,
    },
    Start {
        id: SessionId,
        plan: LaunchPlan,
        provider: Option<Provider>,
        directory: PathBuf,
    },
    Stop(SessionId),
    StartShell(SessionId, PathBuf),
    StopShell(SessionId),
    StopShells,
    PrepareHistory(SessionId),
    RetryHistory(SessionId),
    History(SessionId),
    Notice(SessionId, String),
    DeleteHistory(SessionId),
    Send(SessionId, Option<Uuid>, String),
    FollowUp(SessionId, Option<Uuid>, String),
    Receipt(Uuid),
    Interrupt(SessionId, Option<Uuid>),
    Respond(SessionId, Option<Uuid>, Value, Value),
    Write(TerminalKey, Uuid, Vec<u8>),
    Paste(TerminalKey, Uuid, String, bool),
    Resize(TerminalKey, Uuid, u16, u16),
    Authorize(SessionId),
    Revoke(SessionId),
    Tools,
    ToolReply(Uuid, Result<Value, String>),
    Shutdown,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct State {
    pub running: bool,
    pub chat: Option<ChatState>,
    pub generation: Option<Uuid>,
    pub loading: bool,
    /// Always None. Hosts once found this by scanning every session's whole
    /// history on each poll, but viewers read it from their own histories.
    /// Kept so backends and hosts of either version understand each other.
    #[serde(default)]
    pub input_reason: Option<String>,
}
#[derive(Serialize, Deserialize)]
pub struct Snapshot {
    pub states: HashMap<SessionId, State>,
    pub terminals: Vec<TerminalInfo>,
    pub updates: Vec<(u64, RuntimeUpdate)>,
}
#[derive(Serialize, Deserialize)]
pub struct Tool {
    pub id: Uuid,
    pub actor: SessionId,
    pub name: String,
    pub arguments: Value,
    pub remaining_ms: u64,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn backend_accepts_questions_from_a_retained_older_host() {
        let session = Uuid::new_v4();
        let snapshot: Snapshot = serde_json::from_value(json!({
            "states": {}, "terminals": [],
            "updates": [[7, {"QuestionAsked": [session, "question-1", "Which option?", ["First", "Second"]]}]]
        })).unwrap();
        assert_eq!(snapshot.updates[0].0, 7);
        assert!(matches!(&snapshot.updates[0].1,
            RuntimeUpdate::QuestionAsked(id, source, prompt, choices, false)
            if *id == session && source == "question-1" && prompt == "Which option?" && choices.len() == 2));
    }

    #[test]
    fn current_host_question_reconciliation_survives_the_wire() {
        let session = Uuid::new_v4();
        let snapshot = Snapshot {
            states: HashMap::new(),
            terminals: vec![],
            updates: vec![
                (
                    8,
                    RuntimeUpdate::QuestionAsked(
                        session,
                        "question-1".into(),
                        "Which option?".into(),
                        vec![],
                        true,
                    ),
                ),
                (
                    9,
                    RuntimeUpdate::QuestionsClosed(session, vec!["question-1".into()]),
                ),
            ],
        };
        let restored: Snapshot =
            serde_json::from_slice(&serde_json::to_vec(&snapshot).unwrap()).unwrap();
        assert!(matches!(
            &restored.updates[0].1,
            RuntimeUpdate::QuestionAsked(_, _, _, _, true)
        ));
        assert!(
            matches!(&restored.updates[1].1, RuntimeUpdate::QuestionsClosed(id, sources)
            if *id == session && sources == &["question-1"])
        );
    }
}
