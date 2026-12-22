//! Shutdown of an owned Windows child and its descendants (including npm's
//! Node launcher). Unix process groups are handled by the respective owners.
#[cfg(windows)]
pub fn terminate_tree(pid: u32) -> bool {
    use std::{
        os::windows::process::CommandExt,
        process::{Command, Stdio},
    };
    let taskkill = std::env::var_os("SystemRoot")
        .map(|root| std::path::PathBuf::from(root).join("System32/taskkill.exe"))
        .unwrap_or_else(|| "taskkill.exe".into());
    Command::new(taskkill)
        .args(["/PID", &pid.to_string(), "/T", "/F"])
        .creation_flags(0x08000000)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}
