use crate::events::string;
use crate::{AgentAdapter, AgentEventKind, LaunchContext, LaunchPlan, MessageRole};
use anyhow::Result;
use forkyard_core::Provider;
use serde_json::{Value, json};
use std::ffi::OsString;

pub struct OpenCodeAdapter;

impl AgentAdapter for OpenCodeAdapter {
    fn provider(&self) -> Provider {
        Provider::OpenCode
    }
    fn executable_name(&self) -> &'static str {
        "opencode"
    }
    fn npm_packages(&self) -> &'static [&'static str] {
        &["opencode-ai"]
    }
    fn update_command(&self) -> &'static str {
        "opencode upgrade"
    }
    fn prompt_args(&self, prompt: &str) -> Vec<OsString> {
        if prompt.is_empty() {
            vec![]
        } else {
            vec!["--prompt".into(), prompt.into()]
        }
    }
    fn configure_launch(&self, context: &LaunchContext<'_>, plan: &mut LaunchPlan) -> Result<()> {
        plan.args.push("--standalone".into());
        let plugin_path = context.session_directory.join("forkyard-plugin.mjs");
        std::fs::write(&plugin_path, OPENCODE_PLUGIN)?;
        let plugin_uri = url::Url::from_file_path(&plugin_path)
            .map_err(|_| anyhow::anyhow!("Invalid plugin path"))?
            .to_string();
        let mut config = json!({"plugin":[plugin_uri],"default_agent":"forkyard","agent":{"forkyard":{"description":"Forkyard session","mode":"primary","prompt":context.instructions}}});
        if context.mcp {
            config["mcp"] = json!({"forkyard":{
                "type":"local", "command":[context.helper,"--mcp"], "enabled":true,
                "environment":{"FORKYARD_CONTROL_ADDR":context.control_address,"FORKYARD_CONTROL_TOKEN":context.control_token,"FORKYARD_ROLE":if context.manager {"manager"} else {"worker"}}
            }});
        }
        plan.env
            .insert("OPENCODE_CONFIG_CONTENT".into(), config.to_string().into());
        if let Some(id) = context.resume_id {
            plan.args.extend(["--session".into(), id.into()]);
        }
        if !context.prompt.is_empty() {
            plan.args.extend(["--prompt".into(), context.prompt.into()]);
        }
        Ok(())
    }
    fn decode_hook(&self, raw: &Value) -> Vec<AgentEventKind> {
        decode_hook(raw)
    }
    fn transcript_path(&self, _raw: &Value) -> Option<std::path::PathBuf> {
        None
    }

    fn decode_transcript(&self, _raw: &Value, _source_id: &str) -> Vec<AgentEventKind> {
        // OpenCode supplies message snapshots through its plugin instead of JSONL transcripts.
        vec![]
    }
}

fn decode_hook(raw: &Value) -> Vec<AgentEventKind> {
    let properties = &raw["properties"];
    match raw["type"].as_str().unwrap_or("") {
        "session.created" => vec![AgentEventKind::SessionStarted {
            provider_session_id: string(&properties["info"], "id"),
            transcript: None,
        }],
        "session.idle" => vec![AgentEventKind::TurnFinished { summary: None }],
        "session.status" if properties["status"]["type"] == "busy" => {
            vec![AgentEventKind::TurnStarted]
        }
        "permission.asked" | "question.asked" => vec![AgentEventKind::NeedsInput {
            reason: properties.to_string(),
        }],
        "message.part.updated" => {
            let part = &properties["part"];
            match part["type"].as_str().unwrap_or("") {
                "text" => vec![AgentEventKind::Message {
                    id: string(part, "id"),
                    role: if raw["forkyard_role"] == "user" {
                        MessageRole::User
                    } else {
                        MessageRole::Assistant
                    },
                    text: string(part, "text"),
                    append: false,
                }],
                "tool" if part["state"]["status"] == "running" => {
                    vec![AgentEventKind::ToolStarted {
                        id: string(part, "callID"),
                        name: string(part, "tool"),
                        input: part["state"]["input"].clone(),
                    }]
                }
                "tool"
                    if part["state"]["status"] == "completed"
                        || part["state"]["status"] == "error" =>
                {
                    vec![AgentEventKind::ToolFinished {
                        id: string(part, "callID"),
                        success: part["state"]["status"] == "completed",
                        output: part["state"].clone(),
                    }]
                }
                _ => vec![],
            }
        }
        "message.part.delta" if properties["field"] == "text" => vec![AgentEventKind::Message {
            id: string(properties, "partID"),
            role: MessageRole::Assistant,
            text: string(properties, "delta"),
            append: true,
        }],
        "session.error" => vec![AgentEventKind::Error {
            message: properties.to_string(),
        }],
        _ => vec![],
    }
}

const OPENCODE_PLUGIN: &str = r#"import { mkdirSync, writeFileSync, renameSync } from 'node:fs';
import { randomUUID } from 'node:crypto';
export const Forkyard = async () => {
  const roles = new Map();
  return { event: async ({event}) => {
    const directory = process.env.FORKYARD_HOOK_DIR;
    if (!directory) return;
    if (event.type === 'message.updated') roles.set(event.properties.info.id, event.properties.info.role);
    const part = event.properties?.part;
    const pathUsage = process.env.FORKYARD_USAGE_PATH;
    if (pathUsage && part?.type === 'step-finish' && part.tokens) {
      try {
        const t = part.tokens;
        const last_request = t.total ?? (t.input + t.output + (t.reasoning ?? 0) + (t.cache?.read ?? 0) + (t.cache?.write ?? 0));
        const tmp = pathUsage + '.' + randomUUID();
        writeFileSync(tmp, JSON.stringify({context:{last_request}}), {mode:0o600});
        renameSync(tmp, pathUsage);
      } catch { /* Best effort. */ }
    }
    const record = {...event, forkyard_role: part ? roles.get(part.messageID) : undefined};
    mkdirSync(directory, {recursive:true});
    const path = directory + '/' + String(Date.now()).padStart(20,'0') + '-' + randomUUID() + '.json';
    writeFileSync(path + '.tmp', JSON.stringify(record), {mode:0o600});
    renameSync(path + '.tmp', path);
  }};
};
"#;
