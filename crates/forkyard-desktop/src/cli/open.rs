//! `forkyard open AGENT`: hands a conversation an agent saved on its own to the
//! app. The request waits in the data folder, so it also reaches an app that is
//! not open yet.
use crate::shared::paths::data_root;
use anyhow::{Context, Result, bail, ensure};
use forkyard_agents::{ConversationStore, adapter, check_conversation_id, importable};
use forkyard_core::Provider;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpenRequest {
    pub provider: Provider,
    /// The folder the agent keeps its data in.
    pub home: PathBuf,
    /// The conversation to import, or none to choose from a list.
    pub id: Option<String>,
}

impl OpenRequest {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.home.is_absolute(),
            "The agent's data folder must be an absolute path"
        );
        if let Some(id) = &self.id {
            check_conversation_id(id)?;
        }
        Ok(())
    }
}

pub fn enqueue(root: &Path, request: &OpenRequest) -> Result<()> {
    request.validate()?;
    let directory = root.join("open-requests");
    fs::create_dir_all(&directory)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&directory, fs::Permissions::from_mode(0o700))?;
    }
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_nanos();
    let path = directory.join(format!("{stamp:030}-{}.json", uuid::Uuid::new_v4()));
    let pending = path.with_extension("tmp");
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&pending)?;
    serde_json::to_writer(&mut file, request)?;
    file.flush()?;
    file.sync_all()?;
    fs::rename(pending, path)?;
    Ok(())
}

pub fn take_next(root: &Path) -> Result<Option<OpenRequest>> {
    let directory = match fs::read_dir(root.join("open-requests")) {
        Ok(directory) => directory,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let mut paths = directory
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_ok_and(|kind| kind.is_file()))
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "json"))
        .collect::<Vec<_>>();
    paths.sort();
    let Some(path) = paths.first() else {
        return Ok(None);
    };
    let result = (|| {
        ensure!(
            fs::metadata(path)?.len() <= 16 * 1024,
            "Forkyard open request is too large"
        );
        let request: OpenRequest = serde_json::from_slice(&fs::read(path)?)?;
        request.validate()?;
        Ok(request)
    })();
    fs::remove_file(path)?;
    result.map(Some)
}

/// The agent named on the command line, when its conversations can be imported.
fn importable_agent(name: &str) -> Option<(Provider, ConversationStore)> {
    importable().find(|(provider, _)| adapter(*provider).executable_name() == name)
}

pub fn handle_cli(args: &[String]) -> Result<bool> {
    if args.first().map(String::as_str) != Some("open") {
        return Ok(false);
    }
    let agents = importable()
        .map(|(provider, _)| adapter(provider).executable_name())
        .collect::<Vec<_>>()
        .join("|");
    let usage = format!("forkyard open {agents} [SESSION_ID | --current]");
    let Some((provider, store)) = args
        .get(1)
        .filter(|_| args.len() <= 3)
        .and_then(|name| importable_agent(name))
    else {
        bail!("Usage: {usage}")
    };
    let agent = provider.label();
    let id = match args.get(2).map(String::as_str) {
        Some("--current") => Some(std::env::var(store.current).with_context(|| {
            format!("No current {agent} session. Run this inside {agent}, or supply a session ID")
        })?),
        Some(id) if id.starts_with('-') => bail!("Unknown option. Use {usage}"),
        Some(id) => Some(
            uuid::Uuid::parse_str(id)
                .with_context(|| format!("Invalid {agent} session ID"))?
                .to_string(),
        ),
        None => None,
    };
    let request = OpenRequest {
        provider,
        home: store.home()?.canonicalize().with_context(|| {
            format!("Find where {agent} keeps its data. Start {agent} at least once first")
        })?,
        id,
    };
    enqueue(&data_root()?, &request)?;
    let executable = std::env::current_exe()?;
    #[cfg(target_os = "macos")]
    if let Some(bundle) = executable
        .ancestors()
        .find(|p| p.extension().is_some_and(|e| e == "app"))
    {
        ensure!(
            Command::new("/usr/bin/open")
                .arg("-a")
                .arg(bundle)
                .status()?
                .success(),
            "Could not open Forkyard. Launch it from the Dock; your request is queued"
        );
        println!(
            "Opened in Forkyard. Exit the original {agent} terminal, then click Resume there."
        );
        return Ok(true);
    }
    Command::new(executable)
        .spawn()
        .context("Launch Forkyard")?;
    println!("Sent to Forkyard. Exit the original {agent} terminal before resuming there.");
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handoffs_survive_closed_app_and_ignore_incomplete_files() {
        let dir = tempfile::tempdir().unwrap();
        let request = OpenRequest {
            provider: Provider::Codex,
            home: dir.path().join("custom codex home"),
            id: Some(uuid::Uuid::new_v4().to_string()),
        };
        enqueue(dir.path(), &request).unwrap();
        fs::write(dir.path().join("open-requests/incomplete.tmp"), "{").unwrap();
        let received = take_next(dir.path()).unwrap().unwrap();
        assert_eq!(received.id, request.id);
        assert_eq!(received.home, request.home);
        assert!(take_next(dir.path()).unwrap().is_none());
    }

    #[test]
    fn invalid_handoffs_cannot_inject_cli_arguments_and_do_not_repeat_forever() {
        let dir = tempfile::tempdir().unwrap();
        let invalid = OpenRequest {
            provider: Provider::Codex,
            home: dir.path().into(),
            id: Some("--dangerously-bypass-approvals-and-sandbox".into()),
        };
        assert!(enqueue(dir.path(), &invalid).is_err());
        let inbox = dir.path().join("open-requests");
        fs::create_dir_all(&inbox).unwrap();
        fs::write(
            inbox.join("invalid.json"),
            serde_json::to_vec(&invalid).unwrap(),
        )
        .unwrap();
        assert!(take_next(dir.path()).is_err());
        assert!(take_next(dir.path()).unwrap().is_none());
    }

    #[test]
    fn only_agents_whose_conversations_can_be_imported_are_accepted() {
        assert!(importable_agent("codex").is_some());
        let (provider, store) = importable_agent("claude").unwrap();
        assert_eq!(provider, Provider::Claude);
        assert_eq!(store.current, "CLAUDE_CODE_SESSION_ID");
        let error = handle_cli(&["open".into(), "pi".into()]).unwrap_err();
        assert_eq!(
            error.to_string(),
            "Usage: forkyard open codex|claude [SESSION_ID | --current]"
        );
    }
}
