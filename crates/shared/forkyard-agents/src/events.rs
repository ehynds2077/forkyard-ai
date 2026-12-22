use forkyard_core::{Provider, SessionId};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AgentEvent {
    pub id: String,
    pub session_id: SessionId,
    pub kind: AgentEventKind,
    pub raw: Value,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageRole {
    User,
    Assistant,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentEventKind {
    Message {
        id: String,
        role: MessageRole,
        text: String,
        append: bool,
    },
    ToolStarted {
        id: String,
        name: String,
        input: Value,
    },
    ToolFinished {
        id: String,
        success: bool,
        output: Value,
    },
    /// Latest stdout/stderr snapshot for a running command.
    ToolOutput {
        id: String,
        output: String,
    },
    SessionStarted {
        provider_session_id: String,
        transcript: Option<String>,
    },
    TurnStarted,
    TurnFinished {
        summary: Option<String>,
    },
    NeedsInput {
        reason: String,
    },
    Notice {
        message: String,
    },
    Error {
        message: String,
    },
}

pub(crate) fn string(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

pub(crate) fn content_text(value: &Value) -> String {
    if let Some(text) = value.as_str() {
        return text.to_owned();
    }
    value
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|item| match item["type"].as_str().unwrap_or("") {
                    "text" | "input_text" | "output_text" => item["text"].as_str(),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
}

/// Dispatch native observation through the selected adapter.
pub fn decode_hook(provider: Provider, raw: &Value) -> Vec<AgentEventKind> {
    crate::adapter(provider).decode_hook(raw)
}

pub fn decode_transcript(provider: Provider, raw: &Value, source_id: &str) -> Vec<AgentEventKind> {
    crate::adapter(provider).decode_transcript(raw, source_id)
}

pub(crate) fn message_event(message: &Value, source_id: &str) -> Vec<AgentEventKind> {
    let role = match message["role"].as_str() {
        Some("user") => MessageRole::User,
        Some("assistant") => MessageRole::Assistant,
        _ => return vec![],
    };
    let text = content_text(&message["content"]);
    if text.is_empty() {
        return vec![];
    }
    vec![AgentEventKind::Message {
        id: message["id"].as_str().unwrap_or(source_id).to_owned(),
        role,
        text,
        append: false,
    }]
}
