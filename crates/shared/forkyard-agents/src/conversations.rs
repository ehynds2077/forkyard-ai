//! Conversations an agent saved on its own, outside Forkyard, that Forkyard can
//! import and resume.
use crate::{adapter, adapters};
use anyhow::{Context, Result, ensure};
use forkyard_core::Provider;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Where an agent keeps its conversations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConversationStore {
    /// The environment variable that points the agent at another folder.
    pub variable: &'static str,
    /// The folder it uses in the user's home otherwise.
    pub folder: &'static str,
    /// The environment variable that names the conversation, inside one.
    pub current: &'static str,
}

impl ConversationStore {
    pub fn home(&self) -> Result<PathBuf> {
        let home = match std::env::var_os(self.variable).filter(|folder| !folder.is_empty()) {
            Some(folder) => PathBuf::from(folder),
            None => std::env::home_dir()
                .context("Cannot locate your home folder")?
                .join(self.folder),
        };
        Ok(std::path::absolute(home)?)
    }
}

/// The agents whose conversations Forkyard can import.
pub fn importable() -> impl Iterator<Item = (Provider, ConversationStore)> {
    adapters()
        .iter()
        .filter_map(|adapter| Some((adapter.provider(), adapter.conversations()?)))
}

pub fn conversation_store(provider: Provider) -> Result<ConversationStore> {
    adapter(provider)
        .conversations()
        .with_context(|| format!("Forkyard cannot import {} sessions yet", provider.label()))
}

/// What is known about a conversation before it is imported.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedConversation {
    pub provider: Provider,
    pub id: String,
    /// The folder it was started in.
    pub cwd: PathBuf,
    #[serde(default)]
    pub name: Option<String>,
    /// How it begins, for one without a name.
    #[serde(default)]
    pub preview: String,
    /// Its transcript.
    #[serde(default)]
    pub path: Option<PathBuf>,
    /// In seconds since 1970.
    #[serde(default)]
    pub updated_at: i64,
}

impl SavedConversation {
    pub fn title(&self) -> String {
        let title = self
            .name
            .as_deref()
            .filter(|name| !name.trim().is_empty())
            .unwrap_or(&self.preview);
        let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
        if title.is_empty() {
            let id = self.id.chars().take(8).collect::<String>();
            return format!("{} {id}", self.provider.label());
        }
        let mut result = title.chars().take(100).collect::<String>();
        if title.chars().count() > 100 {
            result.push('…');
        }
        result
    }

    pub fn validate(&self) -> Result<()> {
        let agent = self.provider.label();
        check_conversation_id(&self.id)
            .with_context(|| format!("{agent} returned an invalid session ID"))?;
        ensure!(
            self.cwd.is_absolute(),
            "This {agent} session has no absolute working folder"
        );
        Ok(())
    }
}

/// The ID goes on the agent's command line when its conversation is resumed, so
/// nothing that could be read as an option is let through.
pub fn check_conversation_id(id: &str) -> Result<()> {
    uuid::Uuid::parse_str(id).context("Not a session ID")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_agents_that_say_where_their_conversations_are_can_be_imported() {
        assert_eq!(
            importable()
                .map(|(provider, store)| (provider, store.variable))
                .collect::<Vec<_>>(),
            [
                (Provider::Codex, "CODEX_HOME"),
                (Provider::Claude, "CLAUDE_CONFIG_DIR")
            ]
        );
        let error = conversation_store(Provider::Pi).unwrap_err().to_string();
        assert_eq!(error, "Forkyard cannot import Pi sessions yet");
    }

    #[test]
    fn a_conversation_is_named_after_its_first_message_or_its_agent() {
        let mut conversation: SavedConversation = serde_json::from_value(serde_json::json!({
            "provider": "codex",
            "id": "0199a213-81c0-7800-8aa1-bbab2a035a53", "cwd": std::env::temp_dir(),
            "name": " ", "preview": "Fix  the\nheader", "updatedAt": 10, "ephemeral": false,
        }))
        .unwrap();
        assert_eq!(conversation.provider, Provider::Codex);
        assert_eq!(conversation.title(), "Fix the header");
        conversation.validate().unwrap();
        conversation.preview.clear();
        assert_eq!(conversation.title(), "Codex 0199a213");
        conversation.id = "--last".into();
        assert!(conversation.validate().is_err());
    }
}
