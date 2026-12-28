//! What the session host reports about a running agent.
use anyhow::{Result, ensure};
use forkyard_agents::{AgentEvent, LaunchPlan};
use forkyard_core::SessionId;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChatPhase {
    Starting,
    Ready,
    Working,
    NeedsInput,
    Failed,
    Stopped,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ChatRequest {
    pub id: Value,
    pub method: String,
    pub params: Value,
    pub responding: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ChatState {
    /// Codex's server is a sibling of its terminal, not a child of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_pid: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<forkyard_agents::usage::ContextUsage>,
    pub phase: ChatPhase,
    pub requests: Vec<ChatRequest>,
    /// An acknowledged active turn can accept native follow-up input.
    pub can_steer: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum RuntimeUpdate {
    /// Consumed by Supervisor; the backend never manages the remote CLI process.
    AttachTerminal(SessionId, uuid::Uuid, LaunchPlan),
    TerminalExited(SessionId, uuid::Uuid),
    CodexExited(SessionId, uuid::Uuid),
    QuestionAnswered(SessionId, String, String),
    /// Async agent messages are answered with a later user message, not JSON-RPC.
    /// The last field distinguishes history replay from a newly asked question.
    // Hosts from before question reconciliation omit the replay marker.
    QuestionAsked(
        SessionId,
        String,
        String,
        Vec<String>,
        #[serde(default)] bool,
    ),
    /// A later user message has superseded these async prompts. Keep their history.
    QuestionsClosed(SessionId, Vec<String>),
    Ready(SessionId),
    Event(AgentEvent),
    Exited(SessionId, bool),
    ObservationError(SessionId, String),
}

/// How far the session host has read each of an agent's transcripts, saved as
/// `observer.json` in its run folder.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ObserverCursors {
    pub transcripts: HashMap<PathBuf, u64>,
}

/// Has the session host read an imported conversation from its start. The
/// backend calls this before it starts the agent.
pub fn seed_observer_transcript(run_directory: &Path, transcript: &Path) -> Result<()> {
    ensure!(transcript.is_absolute(), "Transcript path must be absolute");
    let cursors = ObserverCursors {
        transcripts: HashMap::from([(transcript.to_owned(), 0)]),
    };
    fs::write(
        run_directory.join("observer.json"),
        serde_json::to_vec(&cursors)?,
    )?;
    Ok(())
}
