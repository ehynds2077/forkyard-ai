//! Running Git, GitHub's CLI, checks and deploy commands for the merge queue.
use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
    process::{Command, ExitStatus, Stdio},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

/// Seconds since the Unix epoch.
pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// Runs a program to its end and returns what it printed, or fails with it.
fn command(program: &str, args: &[&str], cwd: &Path) -> Result<String> {
    #[cfg(test)]
    if program == "gh"
        && let Some(result) = GH_MOCK.with(|mock| mock.borrow_mut().as_mut().map(|f| f(args)))
    {
        return result;
    }
    let (status, mut output) =
        execute_with(program, args, cwd, None, &[], Duration::from_secs(600))?;
    output.rewind()?;
    let mut text = String::new();
    output.take(1024 * 1024).read_to_string(&mut text)?;
    ensure!(
        status.success(),
        "{program} {} failed: {}",
        args.first().unwrap_or(&""),
        text.trim()
    );
    Ok(text.trim().to_owned())
}

/// Run a child in its own process group, killing the group after `limit`.
pub(crate) fn execute_with(
    program: &str,
    args: &[&str],
    cwd: &Path,
    sha: Option<&str>,
    env: &[(&str, &str)],
    limit: Duration,
) -> Result<(ExitStatus, File)> {
    let output = tempfile::tempfile()?;
    let mut cmd = Command::new(program);
    cmd.args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(output.try_clone()?)
        .stderr(output.try_clone()?)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GH_PROMPT_DISABLED", "1")
        // Checks and deploy commands need the user's tools (cargo, gh, node)
        // however the backend was started.
        .env("PATH", forkyard_agents::search_path_env());
    if let Some(sha) = sha {
        cmd.env("FORKYARD_DEPLOY_COMMIT", sha);
    }
    for (key, value) in env {
        cmd.env(key, value);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    let mut child = cmd
        .spawn()
        .with_context(|| format!("Start {program}; verify it is installed and authenticated"))?;
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if started.elapsed() > limit {
            #[cfg(unix)]
            {
                use nix::{
                    sys::signal::{Signal, killpg},
                    unistd::Pid,
                };
                let _ = killpg(Pid::from_raw(child.id() as i32), Signal::SIGKILL);
            }
            #[cfg(windows)]
            {
                forkyard_agents::terminate_tree(child.id());
            }
            let _ = child.kill();
            let _ = child.wait();
            bail!(
                "{program} timed out after {} minutes. Inspect its result before retrying.\n{}",
                limit.as_secs() / 60,
                output_tail(output)?
            );
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    Ok((status, output))
}

pub(crate) fn git(path: &Path, args: &[&str]) -> Result<String> {
    command("git", args, path)
}

pub(super) fn gh(path: &Path, args: &[&str]) -> Result<Value> {
    Ok(serde_json::from_str(&command("gh", args, path)?)?)
}

pub(crate) fn shell_args(script: &str) -> (&'static str, Vec<&str>) {
    #[cfg(windows)]
    {
        (
            "powershell.exe",
            vec!["-NoProfile", "-NonInteractive", "-Command", script],
        )
    }
    #[cfg(not(windows))]
    {
        ("/bin/sh", vec!["-c", script])
    }
}

pub(crate) fn output_tail(mut output: File) -> Result<String> {
    // Keep the end, including errors, without growing the saved workspace with build logs.
    const LIMIT: u64 = 8192;
    let offset = output.metadata()?.len().saturating_sub(LIMIT);
    output.seek(SeekFrom::Start(offset))?;
    let mut bytes = Vec::new();
    output.take(LIMIT).read_to_end(&mut bytes)?;
    let mut text = if offset > 0 {
        String::from("…\n")
    } else {
        String::new()
    };
    text.push_str(String::from_utf8_lossy(&bytes).trim_end());
    Ok(text)
}

#[cfg(test)]
pub(super) type GithubMock = Box<dyn FnMut(&[&str]) -> Result<String>>;
#[cfg(test)]
thread_local! {
    /// Answers `gh` in place of the real program, for the test on this thread.
    pub(super) static GH_MOCK: std::cell::RefCell<Option<GithubMock>> = std::cell::RefCell::new(None);
}
