use anyhow::{Context, Result};
use forkyard_agents::LaunchPlan;
use forkyard_core::{AgentPreset, Provider};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

/// Forkyard-local launch preferences; never rewrites a provider's global config.
#[derive(Clone, Deserialize, Serialize)]
pub struct Settings {
    #[serde(default = "worktree_enabled")]
    pub default_worktree: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_provider: Option<Provider>,
    /// Agents saved with a model and effort, in the order the New session
    /// dialog offers them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agent_presets: Vec<AgentPreset>,
    /// The preset new sessions start with, by name. `default_provider` is its
    /// agent, and is what is left when the preset is removed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_preset: Option<String>,
    /// MCP servers that are on only in the listed projects, by agent and then
    /// by the name the agent knows the server by. A project is named by its
    /// primary source folder; a server with none listed is off in all of them.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub scoped_mcp_servers: BTreeMap<Provider, BTreeMap<String, Vec<PathBuf>>>,
    /// The default each edited instruction file replaced, by role, so an update
    /// that changes a default can be pointed out.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub edited_instruction_defaults: BTreeMap<String, String>,
    // Keep unrelated preferences when saving from the settings UI.
    #[serde(flatten)]
    extra: BTreeMap<String, serde_json::Value>,
}

fn worktree_enabled() -> bool {
    true
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            default_worktree: true,
            default_provider: None,
            agent_presets: vec![],
            default_preset: None,
            scoped_mcp_servers: BTreeMap::new(),
            edited_instruction_defaults: BTreeMap::new(),
            extra: BTreeMap::new(),
        }
    }
}

impl Settings {
    pub fn load(data_root: &Path) -> Result<Self> {
        let path = data_root.join("settings.json");
        match std::fs::read(&path) {
            Ok(bytes) => {
                serde_json::from_slice(&bytes).with_context(|| format!("Read {}", path.display()))
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error).with_context(|| format!("Read {}", path.display())),
        }
    }

    pub fn save(&self, data_root: &Path) -> Result<()> {
        replace_file(
            &data_root.join("settings.json"),
            &serde_json::to_vec_pretty(self)?,
        )
    }

    /// Switches the agent's scoped MCP servers on or off in `plan`, for a
    /// launch in the project whose primary source folder is `repository`.
    pub fn scope_mcp_servers(
        &self,
        provider: Provider,
        plan: &mut LaunchPlan,
        repository: Option<&Path>,
    ) -> Result<()> {
        let Some(scoped) = self.scoped_mcp_servers.get(&provider) else {
            return Ok(());
        };
        let servers: BTreeMap<_, _> = scoped
            .iter()
            .map(|(name, projects)| {
                let here = repository.is_some_and(|here| projects.iter().any(|path| path == here));
                (name.as_str(), here)
            })
            .collect();
        forkyard_agents::adapter(provider)
            .scope_mcp_servers(plan, &servers)
            .context("settings.json, scoped_mcp_servers")
    }
}

/// Write a file so readers see either the old contents or all of the new ones.
pub(crate) fn replace_file(path: &Path, contents: &[u8]) -> Result<()> {
    let pending = path.with_file_name(format!(".pending-{}.tmp", uuid::Uuid::new_v4()));
    let result = std::fs::write(&pending, contents).and_then(|()| std::fs::rename(&pending, path));
    if result.is_err() {
        let _ = std::fs::remove_file(&pending);
    }
    result.with_context(|| format!("Save {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::ffi::OsString;

    fn write(directory: &Path, settings: serde_json::Value) -> Settings {
        std::fs::write(directory.join("settings.json"), settings.to_string()).unwrap();
        Settings::load(directory).unwrap()
    }

    /// A launch of Codex whose home defines the named servers and no others.
    fn codex_plan(home: &Path, cwd: &Path, servers: &[&str]) -> LaunchPlan {
        let config: String = servers
            .iter()
            .map(|name| format!("[mcp_servers.{name}]\ncommand = \"true\"\n"))
            .collect();
        std::fs::write(home.join("config.toml"), config).unwrap();
        let mut plan = forkyard_agents::terminal_plan(Provider::Codex, cwd, "Work");
        plan.env.insert("CODEX_HOME".into(), home.into());
        plan
    }

    #[test]
    fn new_and_existing_settings_default_to_worktrees_without_a_preferred_agent() {
        let directory = tempfile::tempdir().unwrap();
        let settings = Settings::load(directory.path()).unwrap();
        assert!(settings.default_worktree);
        assert_eq!(settings.default_provider, None);
        assert!(settings.agent_presets.is_empty() && settings.default_preset.is_none());
        assert!(settings.scoped_mcp_servers.is_empty());
        for contents in [
            json!({}),
            json!({"scoped_mcp_servers": {"codex": {"figma": []}}}),
        ] {
            let settings = write(directory.path(), contents);
            assert!(settings.default_worktree);
            assert_eq!(settings.default_provider, None);
        }
    }

    #[test]
    fn saving_session_defaults_preserves_other_preferences() {
        let directory = tempfile::tempdir().unwrap();
        let mut settings = write(
            directory.path(),
            json!({
                "scoped_mcp_servers": {"claude": {"figma": ["/repos/site"]}},
                "future_setting": {"value": 42},
            }),
        );
        settings.default_worktree = false;
        settings.save(directory.path()).unwrap();
        let saved = Settings::load(directory.path()).unwrap();
        assert!(!saved.default_worktree);
        assert_eq!(
            saved.scoped_mcp_servers[&Provider::Claude]["figma"],
            [PathBuf::from("/repos/site")]
        );
        assert_eq!(saved.extra["future_setting"]["value"], 42);
        assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 1);
    }

    #[test]
    fn presets_are_saved_in_their_order_and_left_out_when_there_are_none() {
        let directory = tempfile::tempdir().unwrap();
        let mut settings = Settings::load(directory.path()).unwrap();
        settings.save(directory.path()).unwrap();
        let read = || -> serde_json::Value {
            let text = std::fs::read(directory.path().join("settings.json")).unwrap();
            serde_json::from_slice(&text).unwrap()
        };
        assert!(read().get("agent_presets").is_none() && read().get("default_preset").is_none());
        let preset = |name: &str, provider, model: &str| AgentPreset {
            name: name.into(),
            provider,
            model: model.into(),
            reasoning_effort: "high".into(),
        };
        settings.agent_presets = vec![
            preset("Second thoughts", Provider::Codex, ""),
            preset("First", Provider::Claude, "opus"),
        ];
        settings.default_preset = Some("First".into());
        settings.save(directory.path()).unwrap();
        assert_eq!(
            read()["agent_presets"],
            json!([
                {"name": "Second thoughts", "provider": "codex", "reasoning_effort": "high"},
                {"name": "First", "provider": "claude", "model": "opus", "reasoning_effort": "high"},
            ])
        );
        let saved = Settings::load(directory.path()).unwrap();
        assert_eq!(saved.agent_presets, settings.agent_presets);
        assert_eq!(saved.default_preset.as_deref(), Some("First"));
    }

    #[test]
    fn a_scoped_server_is_on_only_in_its_projects_and_each_agent_is_told_its_own_way() {
        let directory = tempfile::tempdir().unwrap();
        let repository = directory.path().join("music");
        let worktree = directory.path().join("worktrees/music/session");
        let settings = write(
            directory.path(),
            json!({"scoped_mcp_servers": {
                "codex": {"AbletonMCP": [&repository], "figma": [], "removed": [&repository]},
                "claude": {"AbletonMCP": [&repository], "figma": []},
            }}),
        );
        // A project is its primary source folder, wherever the agent works.
        for (source, here) in [
            (Some(repository.as_path()), true),
            (Some(worktree.as_path()), false),
            (None, false),
        ] {
            // Codex is told both ways, and nothing about a server it lacks.
            let mut plan = codex_plan(directory.path(), &worktree, &["AbletonMCP", "figma"]);
            settings
                .scope_mcp_servers(Provider::Codex, &mut plan, source)
                .unwrap();
            assert_eq!(plan.cwd, worktree);
            assert_eq!(
                plan.args,
                [
                    "-c".to_owned(),
                    format!("mcp_servers.AbletonMCP.enabled={here}"),
                    "-c".into(),
                    "mcp_servers.figma.enabled=false".into(),
                    "--".into(),
                    "Work".into(),
                ]
                .map(OsString::from)
            );

            // Claude Code is told only what to refuse, ahead of the prompt.
            let mut plan = forkyard_agents::terminal_plan(Provider::Claude, &worktree, "Work");
            settings
                .scope_mcp_servers(Provider::Claude, &mut plan, source)
                .unwrap();
            let refused: Vec<_> = [(!here).then_some("AbletonMCP"), Some("figma")]
                .into_iter()
                .flatten()
                .map(|name| json!({"serverName": name}))
                .collect();
            assert_eq!(plan.args[0], "--settings");
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(plan.args[1].to_str().unwrap()).unwrap(),
                json!({"deniedMcpServers": refused})
            );
            assert_eq!(plan.args[2..], ["--", "Work"].map(OsString::from));
        }
    }

    #[test]
    fn an_agent_that_is_not_listed_is_untouched_and_one_that_cannot_be_scoped_refuses() {
        let directory = tempfile::tempdir().unwrap();
        let settings = write(
            directory.path(),
            json!({"scoped_mcp_servers": {"codex": {"figma": []}, "opencode": {"figma": []}}}),
        );
        for provider in [Provider::Claude, Provider::Pi, Provider::Antigravity] {
            let mut plan = forkyard_agents::terminal_plan(provider, directory.path(), "Work");
            let args = plan.args.clone();
            settings
                .scope_mcp_servers(provider, &mut plan, None)
                .unwrap();
            assert_eq!(plan.args, args);
        }
        let mut plan = forkyard_agents::terminal_plan(Provider::OpenCode, directory.path(), "Work");
        let error = settings
            .scope_mcp_servers(Provider::OpenCode, &mut plan, None)
            .unwrap_err();
        assert_eq!(
            format!("{error:#}"),
            "settings.json, scoped_mcp_servers: Forkyard cannot switch MCP servers on or off for OpenCode"
        );
    }
}
