mod catalog;

use crate::events::message_event;
use crate::{
    AgentAdapter, AgentEventKind, ConversationStore, LaunchContext, LaunchPlan, ModelCatalog,
    SavedConversation, Transport, UserSetup,
};
use anyhow::Result;
use forkyard_core::Provider;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::{OsStr, OsString},
    path::Path,
};

pub struct CodexAdapter;

/// One metadata query for the local CLI account, shared across all sessions.
pub fn account_limits(cwd: &Path) -> Result<Vec<crate::usage::Window>> {
    catalog::account_limits(&CodexAdapter.query_plan(cwd))
}

const HOME: ConversationStore = ConversationStore {
    variable: "CODEX_HOME",
    folder: ".codex",
    current: "CODEX_THREAD_ID",
};

impl AgentAdapter for CodexAdapter {
    fn provider(&self) -> Provider {
        Provider::Codex
    }
    fn executable_name(&self) -> &'static str {
        "codex"
    }
    fn npm_packages(&self) -> &'static [&'static str] {
        &["@openai/codex"]
    }
    fn update_command(&self) -> &'static str {
        "codex update"
    }
    fn prompt_args(&self, prompt: &str) -> Vec<OsString> {
        if prompt.is_empty() {
            vec![]
        } else {
            vec!["--".into(), prompt.into()]
        }
    }
    fn configure_launch(&self, context: &LaunchContext<'_>, plan: &mut LaunchPlan) -> Result<()> {
        let mcp = json!({"command": context.helper, "args":["--mcp"], "env_vars":["FORKYARD_CONTROL_ADDR","FORKYARD_CONTROL_TOKEN","FORKYARD_ROLE"]});
        // These overrides belong to our app-server, never the shared
        // daemon or the user's global config. Events arrive over RPC.
        plan.transport = Transport::CodexTui {
            prompt: context.prompt.into(),
            resume_id: context.resume_id.map(str::to_owned),
        };
        plan.args.extend([
            "-c".into(),
            "features.default_mode_request_user_input=true".into(),
        ]);
        plan.args.extend([
            "-c".into(),
            format!(
                "developer_instructions={}",
                toml_literal(&json!(format!("{}\nFor questions requiring the user's input, prefer the built-in request_user_input tool, including its options for multiple-choice questions. Its answer arrives directly in the same turn; continue after receiving it. Only finish the turn to wait when you asked with `forkyard ask-manager` or `forkyard ask-user`.", context.instructions)))
            )
            .into(),
        ]);
        for (key, value) in mcp
            .as_object()
            .filter(|_| context.mcp)
            .into_iter()
            .flatten()
        {
            plan.args.extend([
                "-c".into(),
                format!("mcp_servers.forkyard.{key}={}", toml_literal(value)).into(),
            ]);
        }
        if context.folders.len() > 1 {
            plan.args.extend([
                "-c".into(),
                format!(
                    "sandbox_workspace_write.writable_roots={}",
                    toml_literal(&json!(&context.folders[1..]))
                )
                .into(),
            ]);
        }
        if let Some(options) = context.model {
            for (key, value) in [
                ("model", &options.model),
                ("model_reasoning_effort", &options.reasoning_effort),
            ] {
                if let Some(value) = value {
                    plan.args.extend([
                        "-c".into(),
                        format!("{key}={}", toml_literal(&json!(value))).into(),
                    ]);
                }
            }
        }
        Ok(())
    }
    fn takes_model_options(&self) -> bool {
        true
    }
    /// Lets Codex run Forkyard's commands without an approval and outside its
    /// sandbox, where they cannot reach Forkyard's local control port.
    ///
    /// Codex reads command rules only from `rules/` folders beside its
    /// configuration, never from a launch, so this is one file of Forkyard's own
    /// in the user's Codex home. It allows exactly the commands given.
    fn prepare(&self, setup: &UserSetup<'_>) -> Result<()> {
        allow_commands_in(&HOME.home()?, setup.commands)
    }
    /// Codex's own interface is wide.
    fn terminal_size_offset(&self) -> f32 {
        -3.0
    }
    fn attaches_pasted_images(&self) -> bool {
        true
    }
    fn hides_update_prompt(&self) -> bool {
        true
    }
    fn conversations(&self) -> Option<ConversationStore> {
        Some(HOME)
    }
    /// The app-server answers questions about models and saved conversations
    /// without resuming one.
    fn query_plan(&self, cwd: &Path) -> LaunchPlan {
        let mut plan = self.terminal_plan(cwd, "");
        plan.args = vec!["app-server".into(), "--listen".into(), "stdio://".into()];
        plan
    }
    fn list_models(&self, plan: &LaunchPlan) -> Result<ModelCatalog> {
        catalog::models(plan)
    }
    fn list_conversations(
        &self,
        plan: &LaunchPlan,
        id: Option<&str>,
    ) -> Result<Vec<SavedConversation>> {
        match id {
            Some(id) => Ok(vec![catalog::conversation(plan, id)?]),
            None => catalog::conversations(plan),
        }
    }
    fn decode_hook(&self, raw: &Value) -> Vec<AgentEventKind> {
        // Backward compatibility for journals captured before app-server transport.
        super::claude::ClaudeAdapter.decode_hook(raw)
    }
    fn transcript_path(&self, raw: &Value) -> Option<std::path::PathBuf> {
        super::claude::ClaudeAdapter.transcript_path(raw)
    }

    fn decode_transcript(&self, raw: &Value, source_id: &str) -> Vec<AgentEventKind> {
        if raw["type"] == "response_item" && raw["payload"]["type"] == "message" {
            message_event(&raw["payload"], source_id)
        } else {
            vec![]
        }
    }
    /// Codex takes its config's `enabled` flags again on the command line, so
    /// it can be told to start a server that its config leaves off.
    fn scope_mcp_servers(
        &self,
        plan: &mut LaunchPlan,
        servers: &BTreeMap<&str, bool>,
    ) -> Result<()> {
        if servers.is_empty() {
            return Ok(());
        }
        let home = match plan.env.get(OsStr::new(HOME.variable)) {
            Some(home) => home.into(),
            None => HOME.home()?,
        };
        // Codex refuses to start when told about a server its config lacks.
        let configured = configured_mcp_servers(&home);
        let mut overrides = vec![];
        for (name, enabled) in servers {
            anyhow::ensure!(
                !name.is_empty()
                    && name
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'),
                "MCP server names must use letters, numbers, hyphens, or underscores"
            );
            if configured.contains(*name) {
                overrides.extend([
                    "-c".into(),
                    format!("mcp_servers.{name}.enabled={enabled}").into(),
                ]);
            }
        }
        plan.args.splice(0..0, overrides);
        Ok(())
    }
}

/// The servers Codex's own config defines: none when it has no config, or
/// one Forkyard cannot read.
fn configured_mcp_servers(home: &Path) -> BTreeSet<String> {
    let config = std::fs::read_to_string(home.join("config.toml")).unwrap_or_default();
    let Ok(config) = config.parse::<toml::Table>() else {
        return BTreeSet::new();
    };
    match config.get("mcp_servers") {
        Some(toml::Value::Table(servers)) => servers.keys().cloned().collect(),
        _ => BTreeSet::new(),
    }
}
/// Rewrites the file only when the commands change, and does nothing until
/// Codex has created its home folder.
fn allow_commands_in(home: &Path, commands: &[String]) -> Result<()> {
    if !home.is_dir() {
        return Ok(());
    }
    let mut rules = "# Written by Forkyard: lets agents in Forkyard sessions run Forkyard's own commands\n# without an approval. Forkyard rewrites this file; put your own rules in another.\n".to_owned();
    for command in commands {
        let words: Vec<&str> = command.split_whitespace().collect();
        rules.push_str(&format!(
            "prefix_rule(pattern={}, decision=\"allow\")\n",
            json!(words)
        ));
    }
    let folder = home.join("rules");
    // An install from before the rename wrote its own file here, for commands
    // that no longer exist.
    let earlier = folder.join("agency.rules");
    if std::fs::read_to_string(&earlier).is_ok_and(|text| text.starts_with("# Written by Agency")) {
        let _ = std::fs::remove_file(earlier);
    }
    let file = folder.join("forkyard.rules");
    if std::fs::read_to_string(&file).is_ok_and(|current| current == rules) {
        return Ok(());
    }
    std::fs::create_dir_all(&folder)?;
    // Codex may read the folder at any moment: never show it half a file.
    let partial = folder.join(format!(".forkyard.rules.{}", std::process::id()));
    std::fs::write(&partial, rules)?;
    std::fs::rename(&partial, &file)?;
    Ok(())
}

fn toml_literal(value: &Value) -> String {
    match value {
        Value::Array(items) => format!(
            "[{}]",
            items.iter().map(toml_literal).collect::<Vec<_>>().join(",")
        ),
        Value::Object(fields) => format!(
            "{{{}}}",
            fields
                .iter()
                .map(|(key, value)| format!(
                    "{}={}",
                    serde_json::to_string(key).expect("key"),
                    toml_literal(value)
                ))
                .collect::<Vec<_>>()
                .join(",")
        ),
        _ => value.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codex_is_allowed_exactly_forkyards_commands_in_a_file_of_forkyards_own() {
        let directory = tempfile::tempdir().unwrap();
        let commands = vec!["forkyard ask-user".to_owned(), "forkyard guide".to_owned()];
        // No Codex home yet: nothing is created.
        let home = directory.path().join(".codex");
        allow_commands_in(&home, &commands).unwrap();
        assert!(!home.exists());

        std::fs::create_dir_all(home.join("rules")).unwrap();
        // What the app wrote under its earlier name is replaced, not kept.
        let earlier = home.join("rules/agency.rules");
        std::fs::write(&earlier, "# Written by Agency: lets agents…\n").unwrap();
        let theirs = home.join("rules/default.rules");
        std::fs::write(
            &theirs,
            "prefix_rule(pattern=[\"gh\"], decision=\"allow\")\n",
        )
        .unwrap();
        allow_commands_in(&home, &commands).unwrap();
        let file = home.join("rules/forkyard.rules");
        let rules = std::fs::read_to_string(&file).unwrap();
        assert_eq!(
            rules
                .lines()
                .filter(|line| !line.starts_with('#'))
                .collect::<Vec<_>>(),
            [
                r#"prefix_rule(pattern=["forkyard","ask-user"], decision="allow")"#,
                r#"prefix_rule(pattern=["forkyard","guide"], decision="allow")"#,
            ]
        );
        assert!(!earlier.exists());
        // The user's own rules and an unchanged file are left alone.
        assert!(std::fs::read_to_string(&theirs).unwrap().contains("gh"));
        let written = std::fs::metadata(&file).unwrap().modified().unwrap();
        allow_commands_in(&home, &commands).unwrap();
        assert_eq!(
            std::fs::metadata(&file).unwrap().modified().unwrap(),
            written
        );
        // A changed list replaces it, leaving no partial file behind.
        allow_commands_in(&home, &commands[..1]).unwrap();
        assert!(!std::fs::read_to_string(&file).unwrap().contains("guide"));
        assert_eq!(std::fs::read_dir(home.join("rules")).unwrap().count(), 2);
    }
}
