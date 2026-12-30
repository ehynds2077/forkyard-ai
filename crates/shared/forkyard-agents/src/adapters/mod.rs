//! Implement one module per agent and register it here. Provider protocol details
//! must not leak into the observer, supervisor, or UI.
mod antigravity;
mod claude;
mod codex;
mod opencode;
mod pi;
pub use codex::account_limits;

use crate::{
    AgentEventKind, ConversationStore, LaunchPlan, ModelCatalog, SavedConversation, Transport,
    resolve_executable,
};
use anyhow::Result;
use forkyard_core::{ModelOptions, Provider, SessionId};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    ffi::OsString,
    path::{Path, PathBuf},
};

pub struct LaunchContext<'a> {
    pub session_id: SessionId,
    pub folders: &'a [PathBuf],
    pub prompt: &'a str,
    pub instructions: &'a str,
    pub resume_id: Option<&'a str>,
    /// The agent's data folder for a conversation imported from another terminal.
    pub imported_home: Option<&'a Path>,
    pub helper: &'a Path,
    /// Stable storage for configuration paths a provider keeps across launches.
    pub session_state_directory: &'a Path,
    /// The current launch's hook inbox and observation state.
    pub session_directory: &'a Path,
    pub control_address: &'a str,
    pub control_token: &'a str,
    pub manager: bool,
    /// Also offer Forkyard's commands as MCP tools. Agents run them from their
    /// shell (`forkyard COMMAND`); this is for sessions that began when agents
    /// were told to use tools, and for agents nobody can let out of a sandbox.
    pub mcp: bool,
    /// The `forkyard` command lines this session is told to run, as the words
    /// each starts with (`forkyard ask-user`). The launch allows exactly these
    /// without an approval and outside any sandbox of the agent's own, since
    /// they are how the agent talks to Forkyard. Nothing else is granted.
    pub commands: &'a [String],
    /// The user's choice of model and effort, for adapters that take one.
    pub model: Option<&'a ModelOptions>,
}

/// What `AgentAdapter::prepare` has to work with.
pub struct UserSetup<'a> {
    /// The `forkyard` command lines sessions of any role are told to run, as the
    /// words each starts with.
    pub commands: &'a [String],
    /// The folder that holds Forkyard's worktrees.
    pub worktrees: &'a Path,
}

/// The complete integration contract for an interactive coding agent.
///
/// Launches must preserve user prompts as data, inject Forkyard instructions and
/// role-scoped tools, and support blank starts and resume. Decoders normalize
/// session/turn lifecycle, messages, tools, waiting, and errors. Observation must
/// never grant permissions, and a launch grants only `LaunchContext::commands`. PTY input/stop/resize and durable journals are shared;
/// a provider needing an RPC transport keeps that implementation in its own
/// runtime module (for example `forkyard-session-host/src/codex/`).
pub trait AgentAdapter: Sync {
    fn provider(&self) -> Provider;
    fn executable_name(&self) -> &'static str;
    fn npm_packages(&self) -> &'static [&'static str];
    /// The command that updates the CLI, for the user to copy and run.
    fn update_command(&self) -> &'static str;
    fn prompt_args(&self, prompt: &str) -> Vec<OsString>;
    fn configure_launch(&self, context: &LaunchContext<'_>, plan: &mut LaunchPlan) -> Result<()>;
    fn decode_hook(&self, raw: &Value) -> Vec<AgentEventKind>;
    /// Native hooks may advertise a transcript on any event, not just startup.
    fn transcript_path(&self, raw: &Value) -> Option<PathBuf>;
    fn decode_transcript(&self, raw: &Value, source_id: &str) -> Vec<AgentEventKind>;

    /// Some CLIs only send startup hooks after the user submits the first prompt.
    fn session_start_requires_prompt(&self) -> bool {
        false
    }

    /// Whether `configure_launch` applies `LaunchContext::model`. Forkyard
    /// refuses a model choice for an adapter that would ignore it.
    fn takes_model_options(&self) -> bool {
        false
    }

    /// Sets up what a launch cannot give one session, in the user's own
    /// configuration of the agent. Called before each launch and best effort:
    /// it does nothing until the agent has made that configuration, and writes
    /// only when something changed.
    fn prepare(&self, _setup: &UserSetup<'_>) -> Result<()> {
        Ok(())
    }

    /// How much larger than other terminals the agent's own pane is drawn, in
    /// points: negative for a CLI whose interface is wide.
    fn terminal_size_offset(&self) -> f32 {
        0.0
    }

    /// Whether pasting an image file's path into the CLI's composer attaches
    /// the image.
    fn attaches_pasted_images(&self) -> bool {
        false
    }

    /// Whether Forkyard starts this agent with its own "update available" prompt
    /// turned off, so a session never opens on it.
    fn hides_update_prompt(&self) -> bool {
        false
    }

    /// What a hook installed with `flag` after `--hook` must be answered with.
    /// Most need no answer.
    fn hook_reply(&self, _flag: &str) -> Option<&'static str> {
        None
    }

    /// Where the agent saves conversations, when Forkyard can list them and import
    /// one.
    fn conversations(&self) -> Option<ConversationStore> {
        None
    }

    /// How to start the CLI only to ask it something, as `list_models` and
    /// `list_conversations` do. It must never start a turn.
    fn query_plan(&self, cwd: &Path) -> LaunchPlan {
        self.terminal_plan(cwd, "")
    }

    /// The models the agent offers in its own picker, with each one's effort
    /// levels. Asks the CLI started from `query_plan`, which can take a moment.
    fn list_models(&self, _plan: &LaunchPlan) -> Result<ModelCatalog> {
        anyhow::bail!(
            "Forkyard cannot choose a model for {}",
            self.provider().label()
        )
    }

    /// The conversations the agent saved on its own, or only the one with `id`.
    /// The plan includes the agent's data folder. Never start a turn here.
    fn list_conversations(
        &self,
        _plan: &LaunchPlan,
        _id: Option<&str>,
    ) -> Result<Vec<SavedConversation>> {
        anyhow::bail!(
            "Forkyard cannot import {} sessions yet",
            self.provider().label()
        )
    }

    /// Before a saved conversation is resumed: takes it back from anywhere
    /// else the agent's own CLI still has it running, where the CLI would
    /// refuse to open it a second time. `plan` is the launch about to start.
    fn reclaim(&self, _plan: &LaunchPlan, _conversation: &str) -> Result<()> {
        Ok(())
    }

    /// Switches MCP servers the agent already has on (`true`) or off for this
    /// launch only, leaving the agent's own config alone. A name the agent
    /// does not have is skipped. Not every CLI can be told this as it starts,
    /// so an adapter that does not answer refuses.
    fn scope_mcp_servers(
        &self,
        _plan: &mut LaunchPlan,
        servers: &BTreeMap<&str, bool>,
    ) -> Result<()> {
        anyhow::ensure!(
            servers.is_empty(),
            "Forkyard cannot switch MCP servers on or off for {}",
            self.provider().label()
        );
        Ok(())
    }

    fn terminal_plan(&self, cwd: &Path, prompt: &str) -> LaunchPlan {
        LaunchPlan {
            executable: resolve_executable(self.executable_name()),
            args: self.prompt_args(prompt),
            cwd: cwd.to_owned(),
            env: BTreeMap::new(),
            transport: Transport::Pty,
        }
    }

    fn launch(&self, context: &LaunchContext<'_>) -> Result<LaunchPlan> {
        anyhow::ensure!(
            !context.folders.is_empty(),
            "An agent needs at least one working folder"
        );
        std::fs::create_dir_all(context.session_directory.join("inbox"))?;
        let mut plan = self.terminal_plan(&context.folders[0], "");
        plan.args.clear();
        if let Some(home) = context.imported_home {
            let store = crate::conversation_store(self.provider())?;
            plan.env
                .insert(store.variable.into(), home.as_os_str().into());
        }
        if matches!(
            self.provider(),
            Provider::Claude | Provider::Pi | Provider::OpenCode
        ) {
            plan.env.insert(
                "FORKYARD_USAGE_PATH".into(),
                context
                    .session_state_directory
                    .join("usage.json")
                    .into_os_string(),
            );
        }
        plan.env.insert(
            "FORKYARD_HOOK_DIR".into(),
            context.session_directory.join("inbox").into_os_string(),
        );
        plan.env.insert(
            "FORKYARD_SESSION_ID".into(),
            context.session_id.to_string().into(),
        );
        plan.env.insert(
            "FORKYARD_CONTROL_ADDR".into(),
            context.control_address.into(),
        );
        plan.env.insert(
            "FORKYARD_CONTROL_TOKEN".into(),
            context.control_token.into(),
        );
        plan.env.insert(
            "FORKYARD_ROLE".into(),
            if context.manager { "manager" } else { "worker" }.into(),
        );
        self.configure_launch(context, &mut plan)?;
        Ok(plan)
    }
}

/// One registry drives launches, event decoding, the picker, and manager tools.
pub fn adapters() -> &'static [&'static dyn AgentAdapter] {
    &[
        &codex::CodexAdapter,
        &claude::ClaudeAdapter,
        &opencode::OpenCodeAdapter,
        &pi::PiAdapter,
        &antigravity::AntigravityAdapter,
    ]
}

/// What Forkyard prints in answer to an agent's hook that ran it with `--hook`
/// and then `flag`.
pub fn hook_reply(flag: Option<&str>) -> &'static str {
    flag.and_then(|flag| {
        adapters()
            .iter()
            .find_map(|adapter| adapter.hook_reply(flag))
    })
    .unwrap_or("{}")
}

pub fn adapter(provider: Provider) -> &'static dyn AgentAdapter {
    adapters()
        .iter()
        .copied()
        .find(|adapter| adapter.provider() == provider)
        .expect("Every persisted Provider must have a registered adapter")
}
