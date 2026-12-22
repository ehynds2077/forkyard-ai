use std::{
    collections::BTreeMap,
    ffi::OsString,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::Result;
use forkyard_core::Provider;
#[cfg(any(windows, test))]
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Transport {
    Pty,
    Codex {
        prompt: String,
        resume_id: Option<String>,
    },
    /// An owned app-server with the interactive CLI attached to its local socket.
    CodexTui {
        prompt: String,
        resume_id: Option<String>,
    },
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct LaunchPlan {
    pub executable: OsString,
    pub args: Vec<OsString>,
    pub cwd: PathBuf,
    #[serde(with = "environment_pairs")]
    pub env: BTreeMap<OsString, OsString>,
    pub transport: Transport,
}

mod environment_pairs {
    use super::*;
    use serde::{Deserialize, Serialize};
    pub fn serialize<S: serde::Serializer>(
        env: &BTreeMap<OsString, OsString>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        env.iter().collect::<Vec<_>>().serialize(serializer)
    }
    pub fn deserialize<'de, D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> Result<BTreeMap<OsString, OsString>, D::Error> {
        Ok(Vec::<(OsString, OsString)>::deserialize(deserializer)?
            .into_iter()
            .collect())
    }
}

impl LaunchPlan {
    /// Both stdio and PTY launches must use the same executable and argv.
    pub fn program_and_args(&self) -> Result<(OsString, Vec<OsString>)> {
        #[cfg(windows)]
        return windows_program(Path::new(&self.executable), &self.args);
        #[cfg(not(windows))]
        Ok((self.executable.clone(), self.args.clone()))
    }

    pub fn command(&self) -> Result<Command> {
        let (program, args) = self.program_and_args()?;
        let mut command = Command::new(program);
        command.args(args).envs(&self.env).current_dir(&self.cwd);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000); // CREATE_NO_WINDOW for background RPC.
        }
        Ok(command)
    }
}

pub fn terminal_plan(provider: Provider, cwd: &Path, prompt: &str) -> LaunchPlan {
    crate::adapter(provider).terminal_plan(cwd, prompt)
}

pub fn shell_plan(cwd: &Path) -> LaunchPlan {
    // Git Bash exports Unix-style SHELL paths even to native Windows children.
    // A native terminal must not try to execute /usr/bin/bash on Windows.
    #[cfg(windows)]
    let shell = std::env::var_os("FORKYARD_SHELL").unwrap_or_else(|| {
        let pwsh = resolve_executable("pwsh");
        if Path::new(&pwsh).is_file() {
            pwsh
        } else {
            std::env::var_os("SystemRoot")
                .map(|root| {
                    PathBuf::from(root)
                        .join("System32/WindowsPowerShell/v1.0/powershell.exe")
                        .into_os_string()
                })
                .unwrap_or_else(|| "powershell.exe".into())
        }
    });
    #[cfg(not(windows))]
    let shell = std::env::var_os("FORKYARD_SHELL")
        .or_else(|| std::env::var_os("SHELL"))
        .unwrap_or_else(|| "/bin/sh".into());
    LaunchPlan {
        executable: shell,
        args: if cfg!(windows) {
            vec![]
        } else {
            vec!["-l".into()]
        },
        cwd: cwd.to_owned(),
        env: BTreeMap::new(),
        transport: Transport::Pty,
    }
}

/// The inherited PATH followed by the usual per-user and package-manager tool
/// directories. A backend started from Finder or launchd inherits only the
/// system directories, so tools such as cargo, gh and node would otherwise
/// depend on how Forkyard happened to be launched.
pub fn search_paths() -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    let home = if cfg!(windows) {
        std::env::var_os("USERPROFILE")
    } else {
        std::env::var_os("HOME")
    };
    let mut extra = Vec::new();
    if let Some(home) = home {
        for directory in [".local/bin", ".opencode/bin", ".cargo/bin", ".volta/bin"] {
            extra.push(PathBuf::from(&home).join(directory));
        }
    }
    #[cfg(windows)]
    {
        if let Some(appdata) = std::env::var_os("APPDATA") {
            extra.push(PathBuf::from(appdata).join("npm"));
        }
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            extra.push(PathBuf::from(local).join("Microsoft/WinGet/Links"));
        }
    }
    #[cfg(not(windows))]
    extra.extend([
        PathBuf::from("/opt/homebrew/bin"),
        PathBuf::from("/usr/local/bin"),
    ]);
    for directory in extra {
        if !paths.contains(&directory) {
            paths.push(directory);
        }
    }
    paths
}

/// `search_paths()` joined for a child's PATH variable.
pub fn search_path_env() -> OsString {
    std::env::join_paths(search_paths())
        .unwrap_or_else(|_| std::env::var_os("PATH").unwrap_or_default())
}

/// PATH for long-lived Forkyard services: the user's login-shell PATH (so
/// rustup, Homebrew, Volta and similar setups apply even when Forkyard was opened
/// from Finder or the Dock), then the inherited PATH and the usual tool
/// directories. Read once per process; falls back to `search_paths()` if the
/// shell does not answer quickly.
pub fn user_path_env() -> OsString {
    static PATH: std::sync::OnceLock<OsString> = std::sync::OnceLock::new();
    PATH.get_or_init(|| {
        let mut paths = login_shell_path().unwrap_or_default();
        for directory in search_paths() {
            if !paths.contains(&directory) {
                paths.push(directory);
            }
        }
        std::env::join_paths(paths).unwrap_or_else(|_| search_path_env())
    })
    .clone()
}

#[cfg(windows)]
fn login_shell_path() -> Option<Vec<PathBuf>> {
    None
}

#[cfg(not(windows))]
fn login_shell_path() -> Option<Vec<PathBuf>> {
    use std::{
        io::Read,
        process::{Command, Stdio},
        time::{Duration, Instant},
    };
    const MARKER: &str = "__FORKYARD_LOGIN_PATH__";
    let shell = std::env::var_os("SHELL").filter(|s| !s.is_empty())?;
    // Interactive login, as a terminal would start it, so PATH set in
    // .zshrc/.bashrc counts too. The marker separates it from any banner.
    let mut child = Command::new(shell)
        .args(["-ilc", &format!("printf '{MARKER}%s{MARKER}' \"$PATH\"")])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let mut output = String::new();
    child.stdout?.read_to_string(&mut output).ok()?;
    parse_marked_path(&output, MARKER)
}

#[cfg_attr(windows, allow(dead_code))]
fn parse_marked_path(output: &str, marker: &str) -> Option<Vec<PathBuf>> {
    let path = output.split(marker).nth(1)?;
    let paths = std::env::split_paths(path)
        .filter(|p| p.is_absolute())
        .collect::<Vec<_>>();
    (!paths.is_empty()).then_some(paths)
}

pub fn resolve_executable(name: &str) -> OsString {
    find_executable(name, &search_paths(), cfg!(windows))
        .map(PathBuf::into_os_string)
        .unwrap_or_else(|| name.into())
}

fn find_executable(name: &str, paths: &[PathBuf], windows: bool) -> Option<PathBuf> {
    let suffixes: &[&str] = if windows && Path::new(name).extension().is_none() {
        // Ignore the extensionless POSIX script installed beside npm's .cmd shim.
        &[".exe", ".com", ".cmd", ".bat"]
    } else {
        &[""]
    };
    paths
        .iter()
        .flat_map(|p| {
            suffixes
                .iter()
                .map(move |suffix| p.join(format!("{name}{suffix}")))
        })
        .find(|p| p.is_file())
}

#[cfg(any(windows, test))]
fn windows_program(executable: &Path, args: &[OsString]) -> Result<(OsString, Vec<OsString>)> {
    use anyhow::{Context, ensure};
    if !executable
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("cmd") || ext.eq_ignore_ascii_case("bat"))
    {
        return Ok((executable.as_os_str().to_owned(), args.to_vec()));
    }
    let name = executable
        .file_stem()
        .and_then(|s| s.to_str())
        .context("Invalid CLI launcher path")?;
    let adapter = crate::adapters()
        .iter()
        .find(|adapter| adapter.executable_name().eq_ignore_ascii_case(name))
        .with_context(|| {
            format!(
                "Use a native executable for {} instead of a batch launcher",
                executable.display()
            )
        })?;
    let directory = executable
        .parent()
        .context("CLI launcher has no parent directory")?;
    let package_root = adapter
        .npm_packages()
        .iter()
        .map(|package| directory.join("node_modules").join(package))
        .find(|root| root.join("package.json").is_file())
        .context("Read installed CLI package. Reinstall the CLI or use its native executable")?;
    let manifest: Value =
        serde_json::from_slice(&std::fs::read(package_root.join("package.json")).context(
            "Read installed CLI package. Reinstall the CLI or use its native executable",
        )?)?;
    let bin = manifest["bin"]
        .as_str()
        .or_else(|| manifest["bin"][name.to_ascii_lowercase()].as_str())
        .context("Installed CLI package has no executable entry")?;
    ensure!(
        Path::new(bin).components().all(|c| matches!(
            c,
            std::path::Component::Normal(_) | std::path::Component::CurDir
        )),
        "CLI entry must stay within its package"
    );
    let script = package_root.join(bin);
    ensure!(script.is_file(), "CLI entry is missing. Reinstall {name}");
    if script
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
    {
        return Ok((script.into_os_string(), args.to_vec()));
    }
    let node = directory.join("node.exe");
    let node = if node.is_file() {
        node.into_os_string()
    } else {
        resolve_executable("node")
    };
    // Invoke Node directly: cmd.exe would interpret prompts, JSON and MCP
    // credentials as shell syntax, and ConPTY cannot execute a .cmd file.
    let mut forwarded = vec![script.into_os_string()];
    forwarded.extend_from_slice(args);
    Ok((node, forwarded))
}

pub fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

#[cfg(test)]
mod platform_tests {
    use super::*;

    // Windows has no login shell to ask.
    #[cfg(not(windows))]
    #[test]
    fn login_path_is_read_between_markers() {
        let output = "Welcome!\n__M__/opt/homebrew/bin:/Users/me/.cargo/bin:relative__M__";
        assert_eq!(
            parse_marked_path(output, "__M__").unwrap(),
            vec![
                PathBuf::from("/opt/homebrew/bin"),
                PathBuf::from("/Users/me/.cargo/bin")
            ]
        );
        assert!(parse_marked_path("no marker", "__M__").is_none());
    }

    #[test]
    fn search_paths_keep_the_inherited_path_first_and_add_user_tools() {
        let inherited: Vec<PathBuf> = std::env::var_os("PATH")
            .map(|p| std::env::split_paths(&p).collect())
            .unwrap_or_default();
        let paths = search_paths();
        // Duplicates within PATH itself are kept as they were.
        assert_eq!(paths[..inherited.len()], inherited[..]);
        #[cfg(not(windows))]
        {
            let home = PathBuf::from(std::env::var_os("HOME").unwrap());
            assert!(paths.contains(&home.join(".cargo/bin")));
            assert!(paths.contains(&PathBuf::from("/opt/homebrew/bin")));
        }
        let joined = search_path_env();
        assert_eq!(std::env::split_paths(&joined).collect::<Vec<_>>(), paths);
    }

    #[test]
    fn registered_npm_launchers_forward_prompts_without_a_shell() {
        let directory = tempfile::tempdir().unwrap();
        for adapter in crate::adapters()
            .iter()
            .filter(|adapter| !adapter.npm_packages().is_empty())
        {
            let root = directory.path().join(adapter.executable_name());
            let package = root.join("node_modules").join(adapter.npm_packages()[0]);
            std::fs::create_dir_all(package.join("dist")).unwrap();
            std::fs::write(package.join("package.json"), r#"{"bin":"dist/cli.js"}"#).unwrap();
            std::fs::write(package.join("dist/cli.js"), "// fixture").unwrap();
            std::fs::write(root.join("node.exe"), "fixture").unwrap();
            let args = adapter.prompt_args("literal \"quotes\" & %PATH%\n$(data)");
            let (program, forwarded) = windows_program(
                &root.join(format!("{}.cmd", adapter.executable_name())),
                &args,
            )
            .unwrap();
            assert_eq!(program, root.join("node.exe"));
            assert_eq!(forwarded[0], package.join("dist/cli.js"));
            assert_eq!(&forwarded[1..], args);
        }
    }

    #[test]
    fn windows_discovery_ignores_posix_npm_shim_and_prefers_native_binary() {
        let dir = tempfile::tempdir().unwrap();
        let paths = vec![dir.path().to_owned()];
        std::fs::write(dir.path().join("codex"), "#!/bin/sh").unwrap();
        std::fs::write(dir.path().join("codex.cmd"), "@echo off").unwrap();
        assert_eq!(
            find_executable("codex", &paths, true).unwrap(),
            dir.path().join("codex.cmd")
        );
        std::fs::write(dir.path().join("codex.exe"), "fixture").unwrap();
        assert_eq!(
            find_executable("codex", &paths, true).unwrap(),
            dir.path().join("codex.exe")
        );
        assert_eq!(
            find_executable("codex", &paths, false).unwrap(),
            dir.path().join("codex")
        );
    }

    #[test]
    fn npm_windows_launch_preserves_json_and_shell_metacharacters_as_arguments() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("npm prefix with spaces");
        let package = root.join("node_modules/@openai/codex");
        std::fs::create_dir_all(package.join("bin")).unwrap();
        std::fs::write(
            package.join("package.json"),
            r#"{"bin":{"codex":"bin/codex.js"}}"#,
        )
        .unwrap();
        std::fs::write(package.join("bin/codex.js"), "// fixture").unwrap();
        std::fs::write(root.join("node.exe"), "fixture").unwrap();
        let args: Vec<OsString> = [
            "-c",
            "developer_instructions=\"quotes & %PATH% ! < > |\"",
            "--",
            "task\n$(data); & more",
        ]
        .into_iter()
        .map(Into::into)
        .collect();
        let (program, forwarded) = windows_program(&root.join("codex.cmd"), &args).unwrap();
        assert_eq!(program, root.join("node.exe"));
        assert_eq!(forwarded[0], package.join("bin/codex.js"));
        assert_eq!(&forwarded[1..], args);
        assert!(windows_program(&root.join("unknown.cmd"), &args).is_err());
        std::fs::write(
            package.join("package.json"),
            r#"{"bin":{"codex":"../outside.js"}}"#,
        )
        .unwrap();
        assert!(windows_program(&root.join("codex.cmd"), &args).is_err());
    }
}
