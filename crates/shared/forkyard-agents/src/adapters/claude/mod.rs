mod background;
mod conversations;
mod models;

use crate::events::{message_event, string};
use crate::{
    AgentAdapter, AgentEventKind, ConversationStore, LaunchContext, LaunchPlan, MessageRole,
    ModelCatalog, SavedConversation, UserSetup,
};
use anyhow::{Context, Result};
use forkyard_core::Provider;
use indexmap::IndexMap;
use serde_json::{Value, json, value::RawValue};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    path::{Path, PathBuf},
};

pub struct ClaudeAdapter;

const HOME: ConversationStore = ConversationStore {
    variable: "CLAUDE_CONFIG_DIR",
    folder: ".claude",
    current: "CLAUDE_CODE_SESSION_ID",
};

/// Adds one key to the settings the launch passes with `--settings`, which
/// Claude Code reads on top of the user's own.
fn add_setting(plan: &mut LaunchPlan, key: &str, value: Value) -> Result<()> {
    let passed = plan.args.iter().position(|arg| arg == "--settings");
    let mut settings = match passed {
        Some(flag) => {
            let text = plan.args.get(flag + 1).and_then(|arg| arg.to_str());
            serde_json::from_str(text.context("--settings has no value")?)?
        }
        None => json!({}),
    };
    settings[key] = value;
    let settings = settings.to_string().into();
    match passed {
        Some(flag) => plan.args[flag + 1] = settings,
        // Ahead of the prompt, which follows a `--`.
        None => drop(plan.args.splice(0..0, ["--settings".into(), settings])),
    }
    Ok(())
}

// A project status command must never be promoted to a trusted --settings
// command. Only compose with the user's own status line, and leave disabled,
// unknown or unreadable configurations entirely under Claude's control.
fn user_line(path: &Path) -> Option<Option<Value>> {
    match std::fs::read(path) {
        Ok(bytes) => {
            let settings = serde_json::from_slice::<Value>(&bytes).ok()?;
            Some(settings.as_object()?.get("statusLine").cloned())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(None),
        _ => None,
    }
}

fn status_line(cwd: &Path, home: &Path, helper: &Path) -> Option<Value> {
    let user = home.join("settings.json");
    for dir in cwd.ancestors() {
        for file in ["settings.json", "settings.local.json"] {
            let path = dir.join(".claude").join(file);
            if path != user && user_line(&path)?.is_some() {
                return None;
            }
        }
    }
    let helper = crate::shell_quote(helper.to_str()?);
    let Some(mut line) = user_line(&user)? else {
        return Some(json!({"type":"command", "command": format!("{helper} --claude-usage")}));
    };
    let command = line["command"].as_str()?;
    if line["type"] != "command" || command.trim().is_empty() {
        return None;
    }
    // The pipeline runs in Claude's own shell. Group compound commands so
    // the whole status line gets the original stdin and controls stdout.
    line["command"] = format!("{helper} --claude-usage --tee | (\n{command}\n)").into();
    Some(line)
}

impl AgentAdapter for ClaudeAdapter {
    fn provider(&self) -> Provider {
        Provider::Claude
    }
    fn executable_name(&self) -> &'static str {
        "claude"
    }
    fn npm_packages(&self) -> &'static [&'static str] {
        &["@anthropic-ai/claude-code"]
    }
    fn update_command(&self) -> &'static str {
        "claude update"
    }
    fn prompt_args(&self, prompt: &str) -> Vec<OsString> {
        if prompt.is_empty() {
            vec![]
        } else {
            vec!["--".into(), prompt.into()]
        }
    }
    fn configure_launch(&self, context: &LaunchContext<'_>, plan: &mut LaunchPlan) -> Result<()> {
        let hook_command = format!(
            "{} --hook",
            crate::shell_quote(&context.helper.to_string_lossy())
        );
        let hooks = hook_configuration(&hook_command);
        plan.args
            .extend(["--append-system-prompt".into(), context.instructions.into()]);
        // Claude Code merges these lists with the user's own, and a deny or
        // ask rule of theirs still wins. The same patterns take the commands
        // out of Claude Code's sandbox when the user has turned it on: a
        // sandboxed command cannot reach Forkyard's local control port.
        let allowed: Vec<String> = context
            .commands
            .iter()
            .map(|command| format!("{command} *"))
            .collect();
        let rules: Vec<String> = allowed.iter().map(|rule| format!("Bash({rule})")).collect();
        plan.args.extend([
            "--settings".into(),
            json!({
                "hooks": hooks,
                "permissions": {"allow": rules},
                "sandbox": {"excludedCommands": allowed},
                // Forkyard runs the session. With agent view on, `←` on an
                // empty prompt hands the conversation to Claude Code's own
                // background supervisor, where stopping the session here no
                // longer stops it and a later resume is refused.
                "disableAgentView": true,
            })
            .to_string()
            .into(),
        ]);
        let home = HOME.home().ok();
        // With CLAUDE_CONFIG_DIR set, Claude looks for .claude.json inside
        // that directory. Keep its normal ~/.claude.json for default imports.
        if let Some(imported) = context.imported_home
            && std::env::var_os(HOME.variable).is_none()
            && home.as_ref().and_then(|p| p.canonicalize().ok()).as_deref() == Some(imported)
        {
            plan.env.remove(std::ffi::OsStr::new(HOME.variable));
        }
        if let Some(home) = context.imported_home.or(home.as_deref())
            && let Some(line) = status_line(&context.folders[0], home, context.helper)
        {
            add_setting(plan, "statusLine", line)?;
        }
        if context.mcp {
            let mcp_configuration = json!({"mcpServers":{"forkyard":{
                "command":context.helper,"args":["--mcp"],
                "env":{"FORKYARD_CONTROL_ADDR":context.control_address,"FORKYARD_CONTROL_TOKEN":context.control_token,"FORKYARD_ROLE":if context.manager {"manager"} else {"worker"}}
            }}});
            let mcp_path = context.session_directory.join("mcp.json");
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create(true).truncate(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            serde_json::to_writer(options.open(&mcp_path)?, &mcp_configuration)?;
            plan.args
                .extend(["--mcp-config".into(), mcp_path.into_os_string()]);
        }
        for folder in context.folders.iter().skip(1) {
            plan.args
                .extend(["--add-dir".into(), folder.clone().into_os_string()]);
        }
        if let Some(id) = context.resume_id {
            plan.args.extend(["--resume".into(), id.into()]);
        } else {
            plan.args
                .extend(["--session-id".into(), context.session_id.to_string().into()]);
        }
        if let Some(options) = context.model {
            if let Some(model) = &options.model {
                plan.args.extend(["--model".into(), model.into()]);
            }
            if let Some(effort) = &options.reasoning_effort {
                plan.args.extend(["--effort".into(), effort.into()]);
            }
        }
        if !context.prompt.is_empty() {
            plan.args.extend(["--".into(), context.prompt.into()]);
        }
        Ok(())
    }
    /// Claude Code inherits folder trust from any trusted ancestor, so trusting
    /// the folder that holds Forkyard's worktrees once keeps every new worktree
    /// from showing the trust prompt.
    fn prepare(&self, setup: &UserSetup<'_>) -> Result<()> {
        let config = match std::env::var_os(HOME.variable).filter(|dir| !dir.is_empty()) {
            Some(dir) => PathBuf::from(dir),
            None => std::env::home_dir().context("No home folder")?,
        }
        .join(".claude.json");
        trust_folder_in(&config, setup.worktrees)
    }
    fn takes_model_options(&self) -> bool {
        true
    }
    /// Claude Code takes a list of servers to refuse for one launch, and none
    /// to start: a server its own config leaves off stays off.
    fn scope_mcp_servers(
        &self,
        plan: &mut LaunchPlan,
        servers: &BTreeMap<&str, bool>,
    ) -> Result<()> {
        let refused: Vec<Value> = servers
            .iter()
            .filter(|(_, on)| !**on)
            .map(|(name, _)| json!({"serverName": name}))
            .collect();
        if refused.is_empty() {
            return Ok(());
        }
        add_setting(plan, "deniedMcpServers", json!(refused))
    }
    fn query_plan(&self, cwd: &Path) -> LaunchPlan {
        let mut plan = self.terminal_plan(cwd, "");
        plan.args = models::QUERY_ARGS.map(Into::into).into();
        plan
    }
    fn reclaim(&self, plan: &LaunchPlan, conversation: &str) -> Result<()> {
        background::reclaim(plan, conversation).map(drop)
    }
    fn list_models(&self, plan: &LaunchPlan) -> Result<ModelCatalog> {
        models::list(plan)
    }
    fn conversations(&self) -> Option<ConversationStore> {
        Some(HOME)
    }
    fn list_conversations(
        &self,
        plan: &LaunchPlan,
        id: Option<&str>,
    ) -> Result<Vec<SavedConversation>> {
        let home = match plan.env.get(std::ffi::OsStr::new(HOME.variable)) {
            Some(path) => PathBuf::from(path),
            None => HOME.home()?,
        };
        conversations::list(&home, id)
    }
    fn decode_hook(&self, raw: &Value) -> Vec<AgentEventKind> {
        decode_hook(raw)
    }
    fn transcript_path(&self, raw: &Value) -> Option<std::path::PathBuf> {
        raw["transcript_path"]
            .as_str()
            .filter(|path| !path.is_empty())
            .map(std::path::PathBuf::from)
    }

    fn decode_transcript(&self, raw: &Value, source_id: &str) -> Vec<AgentEventKind> {
        if raw["type"] == "user" || raw["type"] == "assistant" {
            message_event(&raw["message"], raw["uuid"].as_str().unwrap_or(source_id))
        } else {
            vec![]
        }
    }
}

fn decode_hook(raw: &Value) -> Vec<AgentEventKind> {
    let event = raw["hook_event_name"].as_str().unwrap_or("");
    let id = raw["tool_use_id"]
        .as_str()
        .or_else(|| raw["tool_call_id"].as_str())
        .unwrap_or("tool")
        .to_owned();
    match event {
        "SessionStart" => vec![AgentEventKind::SessionStarted {
            provider_session_id: string(raw, "session_id"),
            transcript: raw["transcript_path"].as_str().map(str::to_owned),
        }],
        "UserPromptSubmit" => {
            let mut events = vec![AgentEventKind::TurnStarted];
            if raw["transcript_path"].as_str().is_none_or(str::is_empty)
                && let Some(text) = raw["prompt"].as_str()
            {
                events.push(AgentEventKind::Message {
                    id: String::new(),
                    role: MessageRole::User,
                    text: text.into(),
                    append: false,
                });
            }
            events
        }
        "PreToolUse" => {
            let name = string(raw, "tool_name");
            let mut events = vec![AgentEventKind::ToolStarted {
                id,
                name: name.clone(),
                input: raw["tool_input"].clone(),
            }];
            if name.contains("AskUserQuestion") || name == "request_user_input" {
                events.push(AgentEventKind::NeedsInput {
                    reason: raw["tool_input"].to_string(),
                });
            }
            events
        }
        "PostToolUse" | "PostToolUseFailure" => vec![AgentEventKind::ToolFinished {
            id,
            success: event != "PostToolUseFailure" && raw["error"].is_null(),
            output: raw
                .get("tool_response")
                .or_else(|| raw.get("tool_result"))
                .or_else(|| raw.get("error"))
                .cloned()
                .unwrap_or(Value::Null),
        }],
        "PermissionRequest" => vec![AgentEventKind::NeedsInput {
            reason: format!(
                "Permission requested for {}. Respond in Agent → Terminal.",
                string(raw, "tool_name")
            ),
        }],
        "Notification" => vec![AgentEventKind::NeedsInput {
            reason: string(raw, "message"),
        }],
        "Stop" => {
            let summary = raw["last_assistant_message"].as_str().map(str::to_owned);
            let mut events = vec![AgentEventKind::TurnFinished {
                summary: summary.clone(),
            }];
            if raw["transcript_path"].as_str().is_none_or(str::is_empty)
                && let Some(text) = summary
            {
                events.push(AgentEventKind::Message {
                    id: String::new(),
                    role: MessageRole::Assistant,
                    text,
                    append: false,
                });
            }
            events
        }
        "SessionEnd" => vec![AgentEventKind::Notice {
            message: "Agent session ended".into(),
        }],
        _ => vec![],
    }
}

pub fn hook_configuration(command: &str) -> Value {
    let mut result = serde_json::Map::new();
    for event in [
        "SessionStart",
        "UserPromptSubmit",
        "PreToolUse",
        "PostToolUse",
        "PermissionRequest",
        "Stop",
        "SessionEnd",
    ] {
        result.insert(
            event.into(),
            json!([{"hooks":[{"type":"command","command":command,"timeout":5}]}]),
        );
    }
    Value::Object(result)
}

const TRUSTED: &str = "hasTrustDialogAccepted";

/// Does nothing until Claude Code has created its configuration file.
/// Rewrites only the one project entry: every other value keeps its original
/// text and order, since this is the user's own Claude Code configuration.
fn trust_folder_in(config: &Path, folder: &Path) -> Result<()> {
    type Raw = Box<RawValue>;
    let text = match std::fs::read_to_string(config) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    let root: IndexMap<String, Raw> =
        serde_json::from_str(&text).context("Read Claude Code configuration")?;
    let mut projects: IndexMap<String, IndexMap<String, Raw>> = root
        .get("projects")
        .map(|raw| serde_json::from_str(raw.get()))
        .transpose()
        .context("Read Claude Code projects")?
        .unwrap_or_default();
    let entry = projects
        .entry(folder.to_string_lossy().into_owned())
        .or_default();
    if entry
        .get(TRUSTED)
        .is_some_and(|value| value.get() == "true")
    {
        return Ok(());
    }
    entry.insert(TRUSTED.into(), RawValue::from_string("true".into())?);
    #[derive(serde::Serialize)]
    #[serde(untagged)]
    enum Field<'a> {
        Raw(&'a RawValue),
        Projects(&'a IndexMap<String, IndexMap<String, Raw>>),
    }
    let projects_field = Field::Projects(&projects);
    let mut output: IndexMap<&str, Field<'_>> = root
        .iter()
        .map(|(key, value)| {
            if key == "projects" {
                (key.as_str(), Field::Projects(&projects))
            } else {
                (key.as_str(), Field::Raw(value))
            }
        })
        .collect();
    if !root.contains_key("projects") {
        output.insert("projects", projects_field);
    }
    let temporary = config.with_extension("json.forkyard-tmp");
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&temporary)?;
    serde_json::to_writer_pretty(&mut file, &output)?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(&temporary, config)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_personal_status_commands_share_the_report() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join(".claude");
        let cwd = temp.path().join("work/project");
        let local = cwd.join(".claude");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&local).unwrap();
        let line = || status_line(&cwd, &home, Path::new("/Program Files/Forkyard"));
        assert_eq!(
            line().unwrap()["command"],
            "'/Program Files/Forkyard' --claude-usage"
        );
        let path = home.join("settings.json");
        let setting = json!({"statusLine":{"type":"command","command":"read data; echo \"$data\"","padding":2}});
        std::fs::write(&path, setting.to_string()).unwrap();
        let wrapped = line().unwrap();
        assert_eq!(wrapped["padding"], 2);
        assert_eq!(
            wrapped["command"],
            "'/Program Files/Forkyard' --claude-usage --tee | (\nread data; echo \"$data\"\n)"
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), setting.to_string());
        std::fs::write(local.join("settings.local.json"), setting.to_string()).unwrap();
        assert!(line().is_none());
        std::fs::write(local.join("settings.local.json"), "{}").unwrap();
        for text in [
            "invalid",
            r#"{"statusLine":null}"#,
            r#"{"statusLine":{"type":"command","command":""}}"#,
        ] {
            std::fs::write(&path, text).unwrap();
            assert!(line().is_none());
        }
    }

    #[test]
    fn trusting_a_folder_keeps_the_rest_of_the_configuration() {
        let directory = tempfile::tempdir().unwrap();
        let config = directory.path().join(".claude.json");
        let original = "{\n  \"zeta\": 1,\n  \"projects\": {\n    \"/b\": {\n      \"z\": [1, 2],\n      \"a\": true\n    }\n  },\n  \"alpha\": {\"x\": 1}\n}";
        std::fs::write(&config, original).unwrap();
        trust_folder_in(&config, Path::new("/work/trees")).unwrap();
        let text = std::fs::read_to_string(&config).unwrap();
        let value: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["projects"]["/work/trees"][TRUSTED], true);
        assert_eq!(value["projects"]["/b"], json!({"z": [1, 2], "a": true}));
        assert_eq!(value["alpha"], json!({"x": 1}));
        assert!(text.find("zeta") < text.find("projects"));
        assert!(text.find("projects") < text.find("alpha"));
        assert!(text.find("\"z\"") < text.find("\"a\""));

        // Already trusted: the file is left untouched.
        std::fs::write(&config, &text).unwrap();
        let before = std::fs::metadata(&config).unwrap().modified().unwrap();
        trust_folder_in(&config, Path::new("/work/trees")).unwrap();
        assert_eq!(std::fs::read_to_string(&config).unwrap(), text);
        assert_eq!(
            std::fs::metadata(&config).unwrap().modified().unwrap(),
            before
        );
    }

    #[test]
    fn trusting_without_a_configuration_creates_nothing() {
        let directory = tempfile::tempdir().unwrap();
        let config = directory.path().join(".claude.json");
        trust_folder_in(&config, Path::new("/work")).unwrap();
        assert!(!config.exists());
    }
}
