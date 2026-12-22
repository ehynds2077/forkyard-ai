//! Claude Code's own list of models, asked of its CLI without starting a turn.
use crate::{
    AgentModel, EffortLevel, LaunchPlan, ModelCatalog, json_lines::JsonLines, models::newest_first,
};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

/// Claude Code's print mode with streamed input is its SDK channel: it answers
/// `initialize` before any prompt, so no turn runs. Safe mode keeps the user's
/// hooks, plugins and MCP servers from starting for a question about models.
pub(super) const QUERY_ARGS: [&str; 9] = [
    "-p",
    "--input-format",
    "stream-json",
    "--output-format",
    "stream-json",
    "--verbose",
    "--safe-mode",
    "--strict-mcp-config",
    "--no-session-persistence",
];

/// The models Claude Code offers in its own picker, with each one's effort levels.
pub(super) fn list(plan: &LaunchPlan) -> Result<ModelCatalog> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Model {
        value: String,
        #[serde(default)]
        display_name: String,
        #[serde(default)]
        description: String,
        #[serde(default)]
        supported_effort_levels: Vec<String>,
        /// Claude Code folds earlier models away under its current ones.
        #[serde(default)]
        overflow: bool,
    }
    const REQUEST: &str = "forkyard-models";
    let mut claude =
        JsonLines::spawn(plan).context("Start Claude Code to list its models. Is it installed?")?;
    claude.write(&json!({
        "type": "control_request",
        "request_id": REQUEST,
        "request": {"subtype": "initialize"},
    }))?;
    let deadline = Instant::now() + Duration::from_secs(15);
    let response: Value = loop {
        let line = claude
            .read(deadline)
            .context("Claude Code did not list its models. Update Claude Code and try again")?
            .map_err(anyhow::Error::msg)?;
        if line["type"] == "control_response" && line["response"]["request_id"] == REQUEST {
            break line["response"].clone();
        }
    };
    ensure!(
        response["subtype"] == "success",
        "Claude Code: {}",
        response["error"]
            .as_str()
            .unwrap_or("Could not list models")
    );
    let listed: Vec<Model> = serde_json::from_value(response["response"]["models"].clone())
        .context("Read Claude Code's model list. Update Claude Code and try again")?;
    let mut catalog = ModelCatalog::default();
    let mut earlier = vec![];
    for model in listed {
        let efforts: Vec<_> = model
            .supported_effort_levels
            .into_iter()
            .map(|id| EffortLevel {
                id,
                description: String::new(),
            })
            .collect();
        // Not a model: the entry for leaving the choice to Claude Code.
        if model.value == "default" {
            catalog.default_efforts = efforts;
            continue;
        }
        let entry = AgentModel {
            name: if model.display_name.is_empty() {
                model.value.clone()
            } else {
                model.display_name
            },
            id: model.value,
            description: model.description,
            efforts,
        };
        if model.overflow {
            earlier.push(entry);
        } else {
            catalog.models.push(entry);
        }
    }
    // Claude's families are versioned apart, so a number says nothing between
    // its current models: those keep Claude Code's order. Earlier ones follow.
    newest_first(&mut earlier);
    catalog.models.extend(earlier);
    Ok(catalog)
}
