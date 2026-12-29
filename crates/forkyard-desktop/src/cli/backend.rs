use anyhow::{Context, Result, ensure};
use forkyard_backend::server::Server;
use forkyard_protocol::{
    backend::{Command, Snapshot, connection},
    service::ServiceControl,
};
use forkyard_session_host::HostThread;
use std::path::PathBuf;

pub fn handle_cli(arguments: &[String]) -> Result<bool> {
    if arguments
        .first()
        .is_some_and(|s| s == "--backend" || s == "--session-host")
    {
        ensure!(
            arguments.len() == 2,
            "Internal backend mode requires a workspace directory"
        );
        let root = PathBuf::from(&arguments[1]).canonicalize()?;
        let control = ServiceControl {
            preview_idle_timeout: crate::preview::is_preview_workspace(&root)
                .then_some(std::time::Duration::from_secs(15)),
            ..Default::default()
        };
        if arguments[0] == "--backend" {
            // Every way of starting Forkyard comes through here before a
            // workspace is read or made.
            crate::shared::paths::adopt_previous_install(&root)?;
            forkyard_menubar::run_backend(move || {
                Server::bind(&root, &std::env::current_exe()?)?.run(control)
            })?;
            return Ok(true);
        }
        let host = HostThread::start(&root, control.clone())?;
        let name = std::env::var("FORKYARD_BACKEND_NAME").unwrap_or_else(|_| "Forkyard".into());
        let executable = std::env::var_os("FORKYARD_GUI_EXECUTABLE")
            .map(PathBuf::from)
            .unwrap_or(std::env::current_exe()?);
        let menu = forkyard_menubar::run(control, &name, executable, root);
        host.stop()?;
        menu?;
        return Ok(true);
    }
    if arguments
        .first()
        .is_none_or(|s| s != "backend" && s != "host")
    {
        return Ok(false);
    }
    let root = if arguments.len() == 4 && arguments[2] == "--data-dir" {
        PathBuf::from(&arguments[3])
    } else {
        ensure!(
            arguments.len() == 2,
            "Usage: forkyard backend start|restart|status|stop|stop-all [--data-dir PATH], or forkyard host status|restart|stop"
        );
        crate::shared::paths::data_root()?
    };
    if arguments[0] == "host" {
        let host = forkyard_protocol::host::Client::read(&root)?;
        match arguments[1].as_str() {
            "status" => {
                host.probe()?;
                println!(
                    "Forkyard session host is running (PID {}, instance {}).",
                    host.pid(),
                    host.instance()
                );
            }
            "restart" => {
                let workspace = forkyard_core::Store::new(root.join("workspace.json")).load()?;
                let blockers = crate::settings::session_host::blockers(&workspace);
                ensure!(
                    blockers.is_empty(),
                    "Restarting the session host now would interrupt {}. Use Settings › Session host to restart once they are idle.",
                    blockers.join("; ")
                );
                let pid = crate::settings::session_host::restart_now(&root)?;
                println!(
                    "Session host restarted (PID {pid}). Agents resume their conversations as they reconnect."
                );
            }
            "stop" => {
                host.shutdown()?;
                println!(
                    "Stopping the session host and its agents. Saved conversations can resume when Forkyard starts again."
                );
            }
            _ => anyhow::bail!("Usage: forkyard host status|restart|stop [--data-dir PATH]"),
        }
        return Ok(true);
    }
    if arguments[1] == "restart" {
        let endpoint = connection::read_endpoint(&root)?;
        connection::exchange(
            &endpoint,
            uuid::Uuid::new_v4(),
            uuid::Uuid::new_v4(),
            Command::Detach,
        )?
        .result
        .map_err(anyhow::Error::msg)?;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        let workspace = forkyard_core::Store::new(root.join("workspace.json"));
        loop {
            // Detach closes the listener before dropping the controller's workspace lock.
            // A viewer may also have started the replacement while we waited.
            if connection::read_endpoint(&root).is_ok_and(|new| new.instance != endpoint.instance)
                || workspace.acquire_lock().is_ok()
            {
                break;
            }
            ensure!(
                std::time::Instant::now() < deadline,
                "The backend has not released the workspace; sessions remain in the host"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let endpoint = connection::ensure_running(&root, &std::env::current_exe()?, "Forkyard")?;
        println!(
            "Backend restarted (PID {}). Agents and terminals stayed in the session host.",
            endpoint.pid
        );
        return Ok(true);
    }
    if arguments.get(1).is_some_and(|arg| arg == "start") {
        let name = if crate::preview::preview_profile()?.is_some() {
            "Forkyard Preview"
        } else {
            "Forkyard"
        };
        let endpoint = connection::ensure_running(&root, &std::env::current_exe()?, name)?;
        println!("Forkyard backend is running (PID {}).", endpoint.pid);
        return Ok(true);
    }
    let endpoint =
        connection::read_endpoint(&root).context("No backend is running for this workspace")?;
    let command = match arguments.get(1).map(String::as_str) {
        Some("status") => Command::Watch {
            sessions: vec![],
            terminals: vec![],
            workspace: None,
        },
        Some("stop") => Command::Detach,
        Some("stop-all") => Command::Shutdown,
        _ => anyhow::bail!(
            "Usage: forkyard backend start|restart|status|stop|stop-all [--data-dir PATH]"
        ),
    };
    let stopping = matches!(command, Command::Shutdown | Command::Detach);
    let stop_all = matches!(command, Command::Shutdown);
    let response = connection::exchange(
        &endpoint,
        uuid::Uuid::new_v4(),
        uuid::Uuid::new_v4(),
        command,
    )?
    .result
    .map_err(anyhow::Error::msg)?;
    if stopping {
        println!(
            "{}",
            if stop_all {
                "Stopping the backend and its sessions."
            } else {
                "Stopping the backend. Agents and terminals remain running in the session host."
            }
        );
    } else {
        let snapshot: Snapshot = serde_json::from_value(response)?;
        println!(
            "Forkyard backend {} · PID {} · protocol {}\nWorkspace: {}\n{} sessions connected",
            snapshot.version,
            snapshot.pid,
            endpoint.protocol,
            root.display(),
            snapshot.sessions.values().filter(|s| s.running).count()
        );
    }
    Ok(true)
}
