//! Reconcile durable Forkyard questions with replies made in the provider's chat.
//!
//! The host already journals full tool receipts and user messages. Reading that
//! journal lets a backend update repair existing questions without restarting
//! agents, and avoids treating a reconnect or an assistant message as an answer.
use anyhow::{Context, Result};
use forkyard_agents::{AgentEvent, AgentEventKind, MessageRole};
use forkyard_core::{SessionId, Workspace};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
    time::{Duration, Instant},
};
use uuid::Uuid;

const READ_BUDGET: u64 = 1024 * 1024;

#[derive(Default)]
pub(crate) struct QuestionReconciler {
    cursors: HashMap<SessionId, Cursor>,
    last_poll: Option<Instant>,
}

impl QuestionReconciler {
    pub fn poll(&mut self, root: &Path, workspace: &Workspace) -> Result<HashSet<Uuid>> {
        if self
            .last_poll
            .is_some_and(|last| last.elapsed() < Duration::from_millis(500))
        {
            return Ok(HashSet::new());
        }
        self.last_poll = Some(Instant::now());
        self.scan(root, workspace)
    }

    fn scan(&mut self, root: &Path, workspace: &Workspace) -> Result<HashSet<Uuid>> {
        self.cursors
            .retain(|id, _| workspace.session(*id).is_ok_and(|s| !s.is_archived()));
        let mut pending: HashMap<SessionId, HashSet<Uuid>> = HashMap::new();
        for question in &workspace.questions {
            // Provider async questions already have their own reconciliation.
            if question.is_pending()
                && question.source.is_none()
                && workspace
                    .session(question.from_session)
                    .is_ok_and(|s| !s.is_archived())
            {
                pending
                    .entry(question.from_session)
                    .or_default()
                    .insert(question.id);
            }
        }
        let mut closed = HashSet::new();
        for (session, questions) in pending {
            let cursor = self.cursors.entry(session).or_default();
            cursor.open.retain(|id| questions.contains(id));
            cursor.closed.retain(|id| questions.contains(id));
            cursor.read(
                &root
                    .join("sessions")
                    .join(session.to_string())
                    .join("events.jsonl"),
                session,
                &questions,
            )?;
            // Keep these receipts until the workspace commit succeeds. A failed
            // save must not lose the result merely because the cursor advanced.
            closed.extend(cursor.closed.iter().copied());
        }
        Ok(closed)
    }
}

#[derive(Default)]
struct Cursor {
    offset: u64,
    partial: Vec<u8>,
    tools: HashSet<String>,
    seen_questions: HashSet<Uuid>,
    seen_messages: HashSet<String>,
    open: HashSet<Uuid>,
    closed: HashSet<Uuid>,
}

impl Cursor {
    fn read(&mut self, path: &Path, session: SessionId, pending: &HashSet<Uuid>) -> Result<()> {
        let mut file = match File::open(path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error).context("Read question conversation history"),
        };
        if file.metadata()?.len() < self.offset {
            *self = Self::default();
        }
        file.seek(SeekFrom::Start(self.offset))?;
        self.offset += file.take(READ_BUDGET).read_to_end(&mut self.partial)? as u64;
        let Some(end) = self.partial.iter().rposition(|byte| *byte == b'\n') else {
            return Ok(());
        };
        let tail = self.partial.split_off(end + 1);
        let bytes = std::mem::replace(&mut self.partial, tail);
        for line in bytes
            .split(|byte| *byte == b'\n')
            .filter(|line| !line.is_empty())
        {
            let event: AgentEvent = match serde_json::from_slice(line) {
                Ok(event) => event,
                Err(error) => {
                    // Don't infer a resolution across an unreadable gap.
                    self.open.clear();
                    return Err(error).context("Read question conversation event");
                }
            };
            if event.session_id == session {
                self.observe(event, pending);
            }
        }
        Ok(())
    }

    fn observe(&mut self, event: AgentEvent, pending: &HashSet<Uuid>) {
        match event.kind {
            AgentEventKind::ToolStarted { id, name, input }
                if matches!(
                    name.as_str(),
                    "mcp__forkyard__ask_user" | "mcp__forkyard__ask_manager"
                ) || forkyard_question_tool(&input)
                    || forkyard_question_command(&input) =>
            {
                self.tools.insert(id);
            }
            AgentEventKind::ToolFinished {
                id,
                success,
                output,
            } => {
                let known = self.tools.remove(&id) || forkyard_question_tool(&output);
                if success
                    && known
                    && let Some(question) = question_receipt(&output, 0)
                    && self.seen_questions.insert(question)
                    && pending.contains(&question)
                {
                    self.open.insert(question);
                }
            }
            AgentEventKind::Message {
                id,
                role: MessageRole::User,
                text,
                ..
            } => {
                let message = if id.is_empty() { event.id } else { id };
                if text.trim().is_empty() || !self.seen_messages.insert(message) {
                    return;
                }
                if let Some(question) = answer_target(&text) {
                    if self.open.remove(&question) {
                        self.closed.insert(question);
                    }
                } else if !worker_notification(&text) {
                    self.closed.extend(self.open.drain());
                }
            }
            _ => {}
        }
    }
}

fn forkyard_question_tool(value: &Value) -> bool {
    value["server"] == "forkyard"
        && matches!(value["tool"].as_str(), Some("ask_user" | "ask_manager"))
}

/// A shell command that asks a question: `forkyard ask-user` or `ask-manager`,
/// however the agent's shell tool records the command line.
fn forkyard_question_command(input: &Value) -> bool {
    let input = input.to_string();
    ["forkyard ask-user", "forkyard ask-manager"]
        .iter()
        .any(|command| input.contains(command))
}

fn question_receipt(value: &Value, depth: usize) -> Option<Uuid> {
    if depth > 8 {
        return None;
    }
    if matches!(
        value["status"].as_str(),
        Some("forwarded" | "forwarded_to_user")
    ) {
        return value["question_id"].as_str()?.parse().ok();
    }
    if let Some(text) = value.as_str() {
        return question_receipt(&serde_json::from_str::<Value>(text).ok()?, depth + 1);
    }
    if let Some(items) = value.as_array() {
        return items
            .iter()
            .find_map(|item| question_receipt(item, depth + 1));
    }
    // The last two are where shell tools put what a command printed.
    [
        "result",
        "structuredContent",
        "content",
        "text",
        "output",
        "stdout",
        "aggregated_output",
    ]
    .iter()
    .find_map(|key| {
        value
            .get(key)
            .and_then(|value| question_receipt(value, depth + 1))
    })
}

fn answer_target(text: &str) -> Option<Uuid> {
    text.strip_prefix("User answer to question ")?
        .split_once(":\n")?
        .0
        .parse()
        .ok()
}

fn worker_notification(text: &str) -> bool {
    let Some(text) = text.strip_prefix("Worker ") else {
        return false;
    };
    let Some(_) = text.get(..36).and_then(|id| Uuid::parse_str(id).ok()) else {
        return false;
    };
    matches!(text.get(36..), Some(rest) if rest.starts_with(": ") || rest.starts_with(" finished a turn.") || rest.starts_with(" needs input: "))
}

#[cfg(test)]
mod tests;
