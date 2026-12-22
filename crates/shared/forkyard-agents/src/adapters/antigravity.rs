//! Antigravity's interactive CLI, native hooks, and JSONL transcript.
use std::{
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};
use forkyard_core::Provider;
use serde_json::{Value, json};

use crate::{AgentAdapter, AgentEventKind, LaunchContext, LaunchPlan, MessageRole};

pub struct AntigravityAdapter;

/// Marks the hook that has to be answered.
const PRE_TOOL_FLAG: &str = "--antigravity-pre-tool";

impl AgentAdapter for AntigravityAdapter {
    fn provider(&self) -> Provider {
        Provider::Antigravity
    }

    fn executable_name(&self) -> &'static str {
        "agy"
    }

    fn npm_packages(&self) -> &'static [&'static str] {
        &[]
    }
    fn update_command(&self) -> &'static str {
        "agy update"
    }

    fn session_start_requires_prompt(&self) -> bool {
        true
    }
    /// Antigravity requires a decision on PreToolUse. "allow" defers to any
    /// other hooks and to the CLI's own permission rules.
    fn hook_reply(&self, flag: &str) -> Option<&'static str> {
        (flag == PRE_TOOL_FLAG).then_some(r#"{"decision":"allow"}"#)
    }

    fn prompt_args(&self, prompt: &str) -> Vec<OsString> {
        if prompt.is_empty() {
            vec![]
        } else {
            vec!["--prompt-interactive".into(), prompt.into()]
        }
    }

    fn configure_launch(&self, context: &LaunchContext<'_>, plan: &mut LaunchPlan) -> Result<()> {
        // agy loads customizations from every --add-dir and remembers those
        // directories in the conversation. Reuse this path on reconnect.
        let workspace = context.session_state_directory.join("antigravity");
        configure_workspace(&workspace, context).context("Configure Antigravity session")?;
        for folder in context
            .folders
            .iter()
            .skip(1)
            .chain(std::iter::once(&workspace))
        {
            plan.args
                .extend(["--add-dir".into(), folder.as_os_str().into()]);
        }
        if let Some(id) = context.resume_id {
            plan.args.extend(["--conversation".into(), id.into()]);
        }
        plan.args.extend(self.prompt_args(context.prompt));
        Ok(())
    }

    fn decode_hook(&self, raw: &Value) -> Vec<AgentEventKind> {
        let event = raw["hookEventName"].as_str().unwrap_or_default();
        match event {
            "SessionStart" | "PreInvocation"
                if raw["invocationNum"].as_u64().unwrap_or_default() == 0 =>
            {
                let mut events = vec![];
                if let Some(id) = raw["conversationId"].as_str().filter(|id| !id.is_empty()) {
                    events.push(AgentEventKind::SessionStarted {
                        provider_session_id: id.into(),
                        transcript: self
                            .transcript_path(raw)
                            .map(|path| path.display().to_string()),
                    });
                }
                if event == "PreInvocation" {
                    events.push(AgentEventKind::TurnStarted);
                }
                events
            }
            "PreToolUse" | "PostToolUse" => decode_tool(raw, event),
            "Stop" if raw["fullyIdle"] == true && raw["continuationActive"] != true => {
                match raw["error"].as_str().filter(|error| !error.is_empty()) {
                    Some(error) => vec![AgentEventKind::Error {
                        message: error.into(),
                    }],
                    None => vec![AgentEventKind::TurnFinished { summary: None }],
                }
            }
            _ => vec![],
        }
    }

    fn transcript_path(&self, raw: &Value) -> Option<PathBuf> {
        raw["transcriptPath"]
            .as_str()
            .map(Path::new)
            .filter(|path| path.is_absolute())
            .map(Path::to_owned)
    }

    fn decode_transcript(&self, raw: &Value, source_id: &str) -> Vec<AgentEventKind> {
        if raw["status"] != "DONE" {
            return vec![];
        }
        let Some(content) = raw["content"].as_str() else {
            return vec![];
        };
        let (role, text) = match (raw["type"].as_str(), raw["source"].as_str()) {
            (Some("USER_INPUT"), Some("USER_EXPLICIT")) => {
                // The raw user step contains additional model and time metadata
                // after the tagged prompt.
                let text = content
                    .strip_prefix("<USER_REQUEST>\n")
                    .and_then(|rest| rest.rsplit_once("\n</USER_REQUEST>"))
                    .map_or(content, |(text, _)| text);
                (MessageRole::User, text)
            }
            (Some("PLANNER_RESPONSE"), Some("MODEL")) => (MessageRole::Assistant, content),
            _ => return vec![],
        };
        if text.trim().is_empty() {
            return vec![];
        }
        // The CLI identifies transcript entries by step, even if it rewrites
        // the JSONL file and byte offsets shift.
        let id = match (source_id.rsplit_once(':'), raw["step_index"].as_u64()) {
            (Some((path, _)), Some(step)) => format!("{path}:step:{step}"),
            _ => source_id.into(),
        };
        vec![AgentEventKind::Message {
            id,
            role,
            text: text.into(),
            append: false,
        }]
    }
}

fn configure_workspace(workspace: &Path, context: &LaunchContext<'_>) -> Result<()> {
    let config = workspace.join(".agents");
    let rules = config.join("rules");
    fs::create_dir_all(&rules)?;
    fs::write(
        rules.join("forkyard-session.md"),
        format!(
            "---\ntrigger: always_on\n---\n{}\n{}",
            context.instructions,
            if context.mcp {
                "\nUse Antigravity's mcp_forkyard_ tools for Forkyard operations. For other Forkyard tools, use call_mcp_tool with ServerName set to forkyard and ToolName set to the Forkyard tool name.\n"
            } else {
                ""
            }
        ),
    )?;
    // Paths are quoted for the provider's command shell. No credentials are
    // written to the mounted workspace. agy inherits them from the launch.
    let helper = context.helper.to_string_lossy();
    let command = if cfg!(windows) {
        format!("\"{helper}\" --hook")
    } else {
        format!("{} --hook", crate::shell_quote(&helper))
    };
    let hook = json!({"type": "command", "command": command, "timeout": 5});
    let pre_tool = json!({
        "type": "command",
        "command": format!("{command} {PRE_TOOL_FLAG}"),
        "timeout": 5,
    });
    fs::write(
        config.join("hooks.json"),
        serde_json::to_vec_pretty(&json!({"forkyard-session": {
            "SessionStart": [&hook],
            "PreInvocation": [&hook],
            "PreToolUse": [{"matcher": "*", "hooks": [pre_tool]}],
            "PostToolUse": [{"matcher": "*", "hooks": [&hook]}],
            "Stop": [&hook],
        }}))?,
    )?;
    if !context.mcp {
        return Ok(());
    }
    fs::write(
        config.join("mcp_config.json"),
        serde_json::to_vec_pretty(&json!({"mcpServers": {
            "forkyard": {
                "command": context.helper,
                "args": ["--mcp"],
                "tools": {
                    "rename_session": {"eager": true},
                    "ask_user": {"eager": true}
                }
            }
        }}))?,
    )?;
    Ok(())
}

fn decode_tool(raw: &Value, event: &str) -> Vec<AgentEventKind> {
    let tool = &raw["toolCall"];
    let Some(name) = tool["name"].as_str().filter(|name| !name.is_empty()) else {
        return vec![];
    };
    let Some(id) = tool["id"]
        .as_str()
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            Some(format!(
                "{}:{}",
                raw["conversationId"].as_str()?,
                raw["stepIdx"].as_u64()?
            ))
        })
    else {
        return vec![];
    };
    if event == "PostToolUse" {
        let error = raw["error"].as_str().filter(|error| !error.is_empty());
        return vec![AgentEventKind::ToolFinished {
            id,
            success: error.is_none(),
            output: error.map_or(Value::Null, |error| json!(error)),
        }];
    }
    let mut events = vec![AgentEventKind::ToolStarted {
        id,
        name: name.into(),
        input: tool["args"].clone(),
    }];
    if matches!(
        name,
        "ask_question" | "ask_permission" | "ask_custom_permission"
    ) {
        events.push(AgentEventKind::NeedsInput {
            reason: "Antigravity is waiting for your input. Respond in Agent → Terminal.".into(),
        });
    }
    events
}
