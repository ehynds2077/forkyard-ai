//! Claude Code can hand a conversation to its own background supervisor: `←`
//! on an empty prompt does it, and so do `/bg` and `/resume`. The conversation
//! then outlives the terminal it was in, and while that copy is alive Claude
//! Code refuses to open it again with the settings a launch passes.
use crate::LaunchPlan;
use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use std::{
    io::Read,
    process::Stdio,
    sync::mpsc,
    time::{Duration, Instant},
};

/// A healthy CLI answers either question in about a tenth of a second.
const ANSWER: Duration = Duration::from_secs(5);
/// How long a session that was told to stop gets to leave the list.
const LEAVE: Duration = Duration::from_secs(10);

/// One entry of `claude agents --json`.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Listed {
    /// What `claude stop` takes. Only a background session has one.
    id: Option<String>,
    #[serde(default)]
    kind: String,
    session_id: Option<String>,
    /// Listed for as long as the session's process is alive.
    pid: Option<u32>,
}

/// Stops the copy of `conversation` that Claude Code is running in the
/// background, if there is one. Returns whether there was.
pub(super) fn reclaim(plan: &LaunchPlan, conversation: &str) -> Result<bool> {
    let Some(id) = alive(plan, conversation)? else {
        return Ok(false);
    };
    ask(plan, &["stop", &id])?;
    let deadline = Instant::now() + LEAVE;
    while alive(plan, conversation)?.is_some() {
        ensure!(
            Instant::now() < deadline,
            "Claude Code is still running this conversation in the background. \
             Run `claude stop {id}`, then resume the session."
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(true)
}

/// What `claude stop` calls the live background session that holds
/// `conversation`.
fn alive(plan: &LaunchPlan, conversation: &str) -> Result<Option<String>> {
    let listed: Vec<Listed> = serde_json::from_slice(&ask(plan, &["agents", "--json"])?)
        .context("Read Claude Code's list of sessions")?;
    Ok(listed
        .into_iter()
        .find(|session| {
            session.kind == "background"
                && session.pid.is_some()
                && session.session_id.as_deref() == Some(conversation)
        })
        .and_then(|session| session.id))
}

/// Runs the launch's own Claude Code, in the launch's environment, with other
/// arguments, and returns what it printed.
fn ask(plan: &LaunchPlan, args: &[&str]) -> Result<Vec<u8>> {
    let asked = format!("`claude {}`", args.join(" "));
    let question = LaunchPlan {
        args: args.iter().map(Into::into).collect(),
        ..plan.clone()
    };
    let mut child = question
        .command()?
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| format!("Run {asked}"))?;
    let mut output = child.stdout.take().context("Open output")?;
    let (sender, answer) = mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let mut bytes = vec![];
        let _ = output.read_to_end(&mut bytes);
        let _ = sender.send(bytes);
    });
    let deadline = Instant::now() + ANSWER;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            bail!("Claude Code did not answer {asked}");
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    ensure!(status.success(), "Claude Code refused {asked}");
    // Something it started may keep the output open after it has gone.
    answer
        .recv_timeout(Duration::from_secs(1))
        .with_context(|| format!("Read the answer to {asked}"))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt, path::Path};

    /// A stand-in for `claude` that lists one conversation in the background
    /// and one in a terminal, and records what it is told to stop.
    fn claude(folder: &Path, stop: &str) -> LaunchPlan {
        let script = folder.join("claude");
        fs::write(
            &script,
            format!(
                r#"#!/bin/sh
case "$1" in
agents)
    [ "$2" = --json ] || exit 2
    if [ -e stopped ]; then
        echo '[{{"id":"abc90ff4","kind":"background","sessionId":"parked","state":"stopped"}},'
    else
        echo '[{{"pid":7,"id":"abc90ff4","kind":"background","sessionId":"parked","state":"blocked"}},'
    fi
    echo ' {{"pid":8,"kind":"interactive","sessionId":"open","status":"idle"}},'
    echo ' {{"id":"a2d8aed0","kind":"background","sessionId":"ended","state":"done"}}]' ;;
stop)
    echo "$2" >> asked
    {stop} ;;
*) exit 2 ;;
esac
"#
            ),
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
        LaunchPlan {
            executable: script.into(),
            // What the launch itself passes is not passed along.
            args: vec!["--resume".into(), "parked".into()],
            cwd: folder.to_owned(),
            env: Default::default(),
            transport: crate::Transport::Pty,
        }
    }

    #[test]
    fn a_conversation_parked_in_the_background_is_stopped_before_it_is_resumed() {
        let folder = tempfile::tempdir().unwrap();
        let plan = claude(folder.path(), "touch stopped");
        assert!(reclaim(&plan, "parked").unwrap());
        assert_eq!(
            fs::read_to_string(folder.path().join("asked")).unwrap(),
            "abc90ff4\n"
        );
        // Stopped, it is no longer in the way.
        assert!(!reclaim(&plan, "parked").unwrap());
    }

    #[test]
    fn nothing_else_is_stopped() {
        let folder = tempfile::tempdir().unwrap();
        let plan = claude(folder.path(), "touch stopped");
        // Open in a terminal, already ended, and not listed at all.
        for conversation in ["open", "ended", "elsewhere"] {
            assert!(!reclaim(&plan, conversation).unwrap());
        }
        assert!(!folder.path().join("asked").exists());
    }

    #[test]
    fn a_stop_that_claude_code_refuses_is_reported_at_once() {
        let folder = tempfile::tempdir().unwrap();
        let plan = claude(folder.path(), "exit 1");
        let started = Instant::now();
        let error = reclaim(&plan, "parked").unwrap_err().to_string();
        assert!(error.contains("claude stop abc90ff4"), "{error}");
        assert!(started.elapsed() < LEAVE);
    }
}
