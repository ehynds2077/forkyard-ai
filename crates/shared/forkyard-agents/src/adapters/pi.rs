//! Pi 1.5.2+ interactive CLI integration. All Pi protocol and extension details
//! live here; the runtime only sees a PTY and normalized Forkyard events.
use std::{ffi::OsString, path::Path};

use anyhow::Result;
use forkyard_core::Provider;
use serde_json::Value;

use crate::events::{content_text, message_event, string};
use crate::{AgentAdapter, AgentEventKind, LaunchContext, LaunchPlan};

pub struct PiAdapter;

impl AgentAdapter for PiAdapter {
    fn provider(&self) -> Provider {
        Provider::Pi
    }
    fn executable_name(&self) -> &'static str {
        "pi"
    }
    fn npm_packages(&self) -> &'static [&'static str] {
        &["@earendil-works/pi-coding-agent"]
    }
    fn update_command(&self) -> &'static str {
        "npm install -g @earendil-works/pi-coding-agent"
    }
    fn prompt_args(&self, prompt: &str) -> Vec<OsString> {
        if prompt.is_empty() {
            vec![]
        } else {
            vec!["--".into(), prompt.into()]
        }
    }

    fn configure_launch(&self, context: &LaunchContext<'_>, plan: &mut LaunchPlan) -> Result<()> {
        let extension = context.session_directory.join("forkyard-pi.mjs");
        std::fs::write(&extension, PI_EXTENSION)?;
        plan.args
            .extend(["--extension".into(), extension.into_os_string()]);
        plan.env
            .insert("FORKYARD_HELPER".into(), context.helper.as_os_str().into());
        if context.mcp {
            plan.env.insert("FORKYARD_MCP".into(), "1".into());
        }
        // Pi treats --append-system-prompt as either a path or text. Inject exact
        // instructions through the extension so arbitrary text stays text.
        plan.env
            .insert("FORKYARD_INSTRUCTIONS".into(), context.instructions.into());
        if let Some(id) = context.resume_id {
            // The extension records the absolute session path, which works even
            // after Pi changes its session directory or the user forks a session.
            plan.args.extend(["--session".into(), id.into()]);
        }
        plan.args.extend(self.prompt_args(context.prompt));
        Ok(())
    }

    fn decode_hook(&self, raw: &Value) -> Vec<AgentEventKind> {
        match raw["type"].as_str().unwrap_or("") {
            "session_start" | "session_switch" | "session_fork" => {
                let Some(path) = raw["session_file"]
                    .as_str()
                    .filter(|path| Path::new(path).is_absolute())
                else {
                    return vec![AgentEventKind::Error { message: "Pi did not provide a persistent session file; reconnect would lose the conversation".into() }];
                };
                vec![AgentEventKind::SessionStarted {
                    provider_session_id: path.into(),
                    transcript: Some(path.into()),
                }]
            }
            "agent_start" => vec![AgentEventKind::TurnStarted],
            "message_update" if raw["assistantMessageEvent"]["type"] == "text_delta" => {
                let delta = string(&raw["assistantMessageEvent"], "delta");
                if delta.is_empty() {
                    return vec![];
                }
                vec![AgentEventKind::Message {
                    id: string(raw, "forkyardMessageId"),
                    role: crate::MessageRole::Assistant,
                    text: delta,
                    append: true,
                }]
            }
            // agent_end and turn_end are intermediate boundaries: retries,
            // compaction, tools, or queued follow-ups may still be running.
            "agent_settled" => match raw["error"].as_str() {
                Some(message) => vec![AgentEventKind::Error {
                    message: message.into(),
                }],
                None => vec![AgentEventKind::TurnFinished { summary: None }],
            },
            "tool_execution_start" => vec![AgentEventKind::ToolStarted {
                id: string(raw, "toolCallId"),
                name: string(raw, "toolName"),
                input: raw["args"].clone(),
            }],
            "tool_execution_update" => vec![AgentEventKind::ToolOutput {
                id: string(raw, "toolCallId"),
                output: content_text(&raw["partialResult"]["content"]),
            }],
            "tool_execution_end" => vec![AgentEventKind::ToolFinished {
                id: string(raw, "toolCallId"),
                success: raw["isError"] == false,
                output: raw["result"].clone(),
            }],
            "ui_prompt_start" => vec![AgentEventKind::NeedsInput {
                reason: format!(
                    "{}. Respond in Agent → Terminal.",
                    raw["title"]
                        .as_str()
                        .unwrap_or("Pi is waiting for your input")
                ),
            }],
            "ui_prompt_end" if raw["is_idle"] == true => {
                vec![AgentEventKind::TurnFinished { summary: None }]
            }
            "ui_prompt_end" => vec![AgentEventKind::TurnStarted],
            "message_end" if raw["message"]["stopReason"] == "error" => {
                vec![AgentEventKind::Error {
                    message: raw["message"]["errorMessage"]
                        .as_str()
                        .unwrap_or("Pi model request failed")
                        .into(),
                }]
            }
            "session_shutdown" => vec![AgentEventKind::Notice {
                message: "Agent session ended".into(),
            }],
            "forkyard_extension_error" => vec![AgentEventKind::Error {
                message: string(raw, "message"),
            }],
            _ => vec![],
        }
    }

    fn transcript_path(&self, raw: &Value) -> Option<std::path::PathBuf> {
        raw["session_file"]
            .as_str()
            .filter(|path| !path.is_empty())
            .map(std::path::PathBuf::from)
    }

    fn decode_transcript(&self, raw: &Value, source_id: &str) -> Vec<AgentEventKind> {
        if raw["type"] != "message" {
            return vec![];
        }
        // Ignore reasoning, tool-result, system, compaction, and custom entries.
        // Persisted entry IDs keep reconnect/replay from duplicating chat rows.
        message_event(&raw["message"], raw["id"].as_str().unwrap_or(source_id))
    }
}

// No package imports: this module runs in Pi's extension host. Credentials are
// inherited from the launch environment, never serialized in arguments/files.
const PI_EXTENSION: &str = r#"import { mkdirSync, writeFileSync, renameSync } from 'node:fs';
import { join } from 'node:path';
import { randomUUID } from 'node:crypto';

export default function forkyard(pi) {
  let sequence = 0;
  let lastError;
  const emit = (record) => {
    const directory = process.env.FORKYARD_HOOK_DIR;
    if (!directory) throw new Error('Forkyard hook directory is missing');
    mkdirSync(directory, { recursive: true });
    // Monotonic sequence disambiguates events emitted in the same millisecond.
    const name = String(Date.now()).padStart(20, '0') + '-' + String(sequence++).padStart(12, '0') + '-' + randomUUID() + '.json';
    const path = join(directory, name);
    const data = JSON.stringify(record);
    // Keep hook records bounded; large tool payloads remain in Pi's transcript.
    const bounded = Buffer.byteLength(data) <= 1000000 ? data : JSON.stringify({
      type: record.type, session_file: record.session_file,
      toolCallId: record.toolCallId, toolName: record.toolName, isError: record.isError,
      args: { note: 'Large input retained in Pi transcript' },
      result: { content: [{ type: 'text', text: 'Large output retained in Pi transcript' }] },
      partialResult: { content: [{ type: 'text', text: 'Large output retained in Pi transcript' }] },
    });
    writeFileSync(path + '.tmp', bounded, { mode: 0o600 });
    renameSync(path + '.tmp', path);
  };

  if (typeof pi.registerMcpServer !== 'function') {
    emit({ type: 'forkyard_extension_error', message: 'Forkyard requires Pi 1.5.2 or later for lifecycle hooks and MCP support. Update @earendil-works/pi-coding-agent.' });
    throw new Error('Forkyard requires Pi 1.5.2 or later');
  }
  if (process.env.FORKYARD_MCP === '1') pi.registerMcpServer('forkyard', {
    command: process.env.FORKYARD_HELPER,
    args: ['--mcp'],
    env: {
      FORKYARD_CONTROL_ADDR: process.env.FORKYARD_CONTROL_ADDR,
      FORKYARD_CONTROL_TOKEN: process.env.FORKYARD_CONTROL_TOKEN,
      FORKYARD_ROLE: process.env.FORKYARD_ROLE,
    },
    exposure: 'direct',
  });
  pi.on('before_agent_start', async (event) => ({
    systemPrompt: event.systemPrompt + '\n' + process.env.FORKYARD_INSTRUCTIONS,
  }));
  for (const type of ['session_start', 'session_switch', 'session_fork']) {
    pi.on(type, async (_event, ctx) => {
      if (type === 'session_start' && typeof ctx.ui?.setToolsExpanded === 'function') {
        ctx.ui.setToolsExpanded(false);
      }
      emit({ type, session_file: ctx.sessionManager.getSessionFile() });
    });
  }
  let assistantMessageId;
  pi.on('message_start', async (event) => {
    assistantMessageId = event.message?.role === 'assistant' ? `pi-stream:${randomUUID()}` : undefined;
  });
  pi.on('message_update', async (event) => {
    if (event.assistantMessageEvent?.type !== 'text_delta') return;
    assistantMessageId ??= `pi-stream:${randomUUID()}`;
    emit({ type: 'message_update', forkyardMessageId: assistantMessageId, assistantMessageEvent: event.assistantMessageEvent });
  });
  pi.on('agent_start', async (event) => { lastError = undefined; emit(event); });
  pi.on('agent_settled', async (event) => { emit({ ...event, error: lastError }); });
  for (const type of ['tool_execution_start', 'tool_execution_update', 'tool_execution_end', 'ui_prompt_start', 'ui_prompt_end', 'session_shutdown']) {
    pi.on(type, async (event, ctx) => { emit({ ...event, is_idle: ctx.isIdle() }); });
  }
  // Transcript entries finalize streamed messages. Defer errors until settlement:
  // an automatic retry may recover. Never copy model reasoning.
  pi.on('message_end', async (event, ctx) => {
    if (event.message.role === 'assistant') {
      try {
        const path = process.env.FORKYARD_USAGE_PATH;
        if (path) {
          const usage = ctx?.getContextUsage?.();
          const context = {tokens:usage?.tokens, capacity:usage?.contextWindow,
            estimated:true, last_request:event.message.usage?.totalTokens};
          if (context.tokens != null || context.last_request != null) {
            const tmp = path + '.' + randomUUID();
            writeFileSync(tmp, JSON.stringify({context}), {mode:0o600});
            renameSync(tmp, path);
          }
        }
      } catch { /* Usage reporting must not interrupt a turn. */ }
      lastError = event.message.stopReason === 'error'
        ? (event.message.errorMessage || 'Pi model request failed') : undefined;
      assistantMessageId = undefined;
    }
  });
}
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires Node.js; run with cargo test -p forkyard-agents pi_extension -- --ignored"]
    fn pi_extension_preserves_events_permissions_and_mcp_roles() {
        let directory = tempfile::tempdir().unwrap();
        let extension = directory.path().join("forkyard-pi.mjs");
        let test = directory.path().join("test.mjs");
        std::fs::write(&extension, PI_EXTENSION).unwrap();
        std::fs::write(&test, include_str!("../../tests/pi-extension.mjs")).unwrap();
        for role in ["worker", "manager"] {
            let output = std::process::Command::new("node")
                .arg(&test)
                .arg(&extension)
                .env("FORKYARD_HOOK_DIR", directory.path().join(role))
                .env("FORKYARD_USAGE_PATH", directory.path().join("usage.json"))
                .env("FORKYARD_HELPER", "/path with spaces/forkyard")
                .env("FORKYARD_CONTROL_ADDR", "127.0.0.1:12345")
                .env("FORKYARD_CONTROL_TOKEN", "test-token")
                .env("FORKYARD_ROLE", role)
                .env("FORKYARD_MCP", "1")
                .env("FORKYARD_INSTRUCTIONS", "Literal instructions $(data)")
                .output()
                .expect("Node.js is required for this opt-in test");
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }
}
