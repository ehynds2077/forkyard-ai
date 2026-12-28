//! Metadata-only Codex app-server client. Never resumes a thread or starts a turn.
use crate::{
    AgentModel, EffortLevel, LaunchPlan, ModelCatalog, SavedConversation, check_conversation_id,
    json_lines::JsonLines, models::newest_first,
};
use anyhow::{Context, Result, bail, ensure};
use forkyard_core::Provider;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    path::PathBuf,
    time::{Duration, Instant},
};

/// A conversation as Codex describes it.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Thread {
    id: String,
    cwd: PathBuf,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    preview: String,
    #[serde(default)]
    path: Option<PathBuf>,
    #[serde(default)]
    updated_at: i64,
    /// Codex keeps no record of this one, so it cannot be resumed.
    #[serde(default)]
    ephemeral: bool,
}

impl Thread {
    fn saved(self) -> Result<SavedConversation> {
        ensure!(!self.ephemeral, "This Codex session has not been saved");
        let conversation = SavedConversation {
            provider: Provider::Codex,
            id: self.id,
            cwd: self.cwd,
            name: self.name,
            preview: self.preview,
            path: self.path,
            updated_at: self.updated_at,
        };
        conversation.validate()?;
        Ok(conversation)
    }
}

/// What a failed query tells the user, by what they were doing.
struct Purpose {
    start: &'static str,
    silent: &'static str,
}

const SESSIONS: Purpose = Purpose {
    start: "Start Codex session browser. Is Codex installed?",
    silent: "Codex session browser did not respond. Try Refresh",
};
const MODELS: Purpose = Purpose {
    start: "Start Codex to list its models. Is Codex installed?",
    silent: "Codex did not list its models",
};

struct MetadataClient {
    codex: JsonLines,
    next_id: u64,
    purpose: &'static Purpose,
}

impl MetadataClient {
    fn connect(plan: &LaunchPlan, purpose: &'static Purpose) -> Result<Self> {
        let mut client = Self {
            codex: JsonLines::spawn(plan).context(purpose.start)?,
            next_id: 1,
            purpose,
        };
        client.request("initialize", json!({"clientInfo":{"name":"forkyard_session_browser","version":env!("CARGO_PKG_VERSION")}}))?;
        client.codex.write(&json!({"method":"initialized"}))?;
        Ok(client)
    }

    fn request(&mut self, method: &str, params: Value) -> Result<Value> {
        let id = self.next_id;
        self.next_id += 1;
        self.codex
            .write(&json!({"id":id,"method":method,"params":params}))?;
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let reply = self
                .codex
                .read(deadline)
                .context(self.purpose.silent)?
                .map_err(anyhow::Error::msg)?;
            if reply.get("method").is_some() {
                if let Some(request_id) = reply.get("id") {
                    self.codex.write(&json!({"id":request_id,"error":{"code":-32601,"message":"Session browsing does not execute commands or grant approvals"}}))?;
                }
                continue;
            }
            if reply["id"].as_u64() != Some(id) {
                continue;
            }
            if let Some(error) = reply.get("error") {
                bail!(
                    "Codex {method}: {}",
                    error["message"].as_str().unwrap_or("Request failed")
                );
            }
            return reply
                .get("result")
                .cloned()
                .context("Codex returned no session metadata");
        }
    }
}

pub(super) fn account_limits(plan: &LaunchPlan) -> Result<Vec<crate::usage::Window>> {
    const LIMITS: Purpose = Purpose {
        start: "Could not start Codex to read usage",
        silent: "Codex did not report usage",
    };
    let result =
        MetadataClient::connect(plan, &LIMITS)?.request("account/rateLimits/read", json!({}))?;
    Ok(crate::usage::codex_limits(&result))
}

pub(super) fn conversations(plan: &LaunchPlan) -> Result<Vec<SavedConversation>> {
    let mut client = MetadataClient::connect(plan, &SESSIONS)?;
    let mut cursor = None::<String>;
    let mut cursors = HashSet::new();
    let mut ids = HashSet::new();
    let mut conversations = vec![];
    loop {
        let result = client.request(
            "thread/list",
            json!({
                "cursor":cursor,"limit":100,"sortKey":"updated_at","modelProviders":[],
                "sourceKinds":["cli","vscode"],"archived":false,"useStateDbOnly":true
            }),
        )?;
        let page: Vec<Thread> =
            serde_json::from_value(result["data"].clone()).context("Read Codex session list")?;
        for thread in page {
            if !thread.ephemeral && ids.insert(thread.id.clone()) {
                conversations.push(thread.saved()?);
            }
        }
        cursor = result["nextCursor"].as_str().map(str::to_owned);
        let Some(next) = &cursor else { break };
        ensure!(
            cursors.insert(next.clone()),
            "Codex repeated a session-list page. Try Refresh"
        );
        ensure!(
            cursors.len() < 1000,
            "Codex returned too many session-list pages"
        );
    }
    Ok(conversations)
}

pub(super) fn conversation(plan: &LaunchPlan, id: &str) -> Result<SavedConversation> {
    check_conversation_id(id).context("Use the session ID shown by Codex /status")?;
    let result = MetadataClient::connect(plan, &SESSIONS)?
        .request("thread/read", json!({"threadId":id,"includeTurns":false}))?;
    let thread: Thread =
        serde_json::from_value(result["thread"].clone()).context("Read Codex session")?;
    let conversation = thread.saved()?;
    ensure!(conversation.id == id, "Codex returned a different session");
    Ok(conversation)
}

/// The models Codex offers in its own picker, with each one's effort levels.
pub(super) fn models(plan: &LaunchPlan) -> Result<ModelCatalog> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Model {
        id: String,
        #[serde(default)]
        model: String,
        #[serde(default)]
        display_name: String,
        #[serde(default)]
        description: String,
        #[serde(default)]
        hidden: bool,
        #[serde(default)]
        is_default: bool,
        #[serde(default)]
        supported_reasoning_efforts: Vec<Effort>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Effort {
        reasoning_effort: String,
        #[serde(default)]
        description: String,
    }
    let mut client = MetadataClient::connect(plan, &MODELS)?;
    let mut catalog = ModelCatalog::default();
    let mut cursor = None::<String>;
    let mut cursors = HashSet::new();
    loop {
        let result = client.request("model/list", json!({"cursor":cursor,"limit":100}))?;
        let page: Vec<Model> =
            serde_json::from_value(result["data"].clone()).context("Read Codex model list")?;
        for model in page.into_iter().filter(|model| !model.hidden) {
            let efforts: Vec<_> = model
                .supported_reasoning_efforts
                .into_iter()
                .map(|effort| EffortLevel {
                    id: effort.reasoning_effort,
                    description: effort.description,
                })
                .collect();
            if model.is_default {
                catalog.default_efforts = efforts.clone();
            }
            let id = if model.model.is_empty() {
                model.id
            } else {
                model.model
            };
            catalog.models.push(AgentModel {
                name: if model.display_name.is_empty() {
                    id.clone()
                } else {
                    model.display_name
                },
                id,
                description: model.description,
                efforts,
            });
        }
        cursor = result["nextCursor"].as_str().map(str::to_owned);
        let Some(next) = &cursor else { break };
        ensure!(
            cursors.insert(next.clone()) && cursors.len() < 100,
            "Codex repeated a page of its model list"
        );
    }
    // Every Codex model is named on the one GPT version line.
    newest_first(&mut catalog.models);
    Ok(catalog)
}
