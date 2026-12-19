//! Questions for the user, and messages between sessions, managers and companions.
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{SessionId, Workspace};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UserQuestion {
    pub id: Uuid,
    pub from_session: SessionId,
    pub text: String,
    pub answer: Option<String>,
    #[serde(default)]
    pub delivered: bool,
    /// Keep dismissed questions for history and provider replay deduplication.
    #[serde(default)]
    pub dismissed: bool,
    /// Stable provider identity for replayed asynchronous questions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<String>,
}

impl UserQuestion {
    pub fn is_pending(&self) -> bool {
        self.answer.is_none() && !self.dismissed
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ManagerNotification {
    pub id: Uuid,
    pub manager: SessionId,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SubsessionMessage {
    pub id: Uuid,
    pub sender: SessionId,
    pub recipient: SessionId,
    pub text: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompanionMessageStatus {
    Queued,
    Sent,
    Cancelled,
    /// Persisted before runtime handoff. Never replay an ambiguous handoff after a crash.
    Uncertain,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CompanionMessage {
    pub id: Uuid,
    pub session_id: SessionId,
    pub text: String,
    pub status: CompanionMessageStatus,
}

impl Workspace {
    pub fn ask_user(&mut self, from_session: SessionId, text: String) -> Result<Uuid> {
        self.session(from_session)?;
        ensure!(!text.trim().is_empty(), "Question is empty");
        self.session_mut(from_session)?.paused = false;
        let id = Uuid::new_v4();
        self.questions.push(UserQuestion {
            id,
            from_session,
            text,
            answer: None,
            delivered: false,
            dismissed: false,
            source: None,
            options: vec![],
        });
        Ok(id)
    }
}
