#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod agent;
mod app;
mod changes;
mod cli;
mod preview;
mod project;
mod session;
mod settings;
mod shared;
mod terminal;
mod todo;

use anyhow::Context;

fn main() -> anyhow::Result<()> {
    let result = run();
    if let Err(error) = &result
        && std::env::args().nth(1).is_none_or(|arg| arg == "--connect")
    {
        rfd::MessageDialog::new()
            .set_title("Forkyard could not connect")
            .set_description(format!("{error:#}"))
            .set_level(rfd::MessageLevel::Error)
            .show();
    }
    result
}

/// A session-local status line. Store only the selected numbers, never the
/// incoming payload (which includes the user's paths and account details).
fn claude_usage(tee: bool) -> anyhow::Result<()> {
    use std::io::{Read, Write};
    const MAX: u64 = 512 * 1024;
    let mut input = std::io::stdin().lock();
    let mut bytes = Vec::new();
    input.by_ref().take(MAX + 1).read_to_end(&mut bytes)?;
    if tee {
        // A broken/missing metrics destination or an unrecognized payload
        // must never suppress the user's own status bar.
        let mut out = std::io::stdout().lock();
        // Some status commands don't consume stdin. Still save the numbers
        // if the downstream command closed the pipe before we could write.
        if out.write_all(&bytes).is_ok() {
            let _ = std::io::copy(&mut input, &mut out);
            let _ = out.flush();
        }
    }
    if bytes.len() > MAX as usize {
        return Ok(());
    }
    let report = forkyard_agents::usage::claude_status(&serde_json::from_slice(&bytes)?);
    if !tee && let Some(used) = report.context.used_percent() {
        println!("Context {used:.0}%");
    }
    let path =
        std::path::PathBuf::from(std::env::var_os("FORKYARD_USAGE_PATH").context("No session")?);
    if report.context.reported() || !report.limits.is_empty() {
        persist_usage(&path, &report)?;
    }
    // Claude omits account limits on startup. Do not erase the last
    // timestamped account reading on a context-only update.
    if !report.limits.is_empty() {
        persist_usage(&path.with_file_name("claude-limits.json"), &report.limits)?;
    }
    Ok(())
}

fn persist_usage(path: &std::path::Path, data: &impl serde::Serialize) -> anyhow::Result<()> {
    let mut tmp = tempfile::NamedTempFile::new_in(path.parent().context("No session folder")?)?;
    serde_json::to_writer(&mut tmp, data)?;
    tmp.persist(path)?;
    Ok(())
}

fn run() -> anyhow::Result<()> {
    let arguments = std::env::args().skip(1).collect::<Vec<_>>();
    if arguments.as_slice() == ["--build-info"] {
        println!(
            "{}",
            serde_json::json!({"version": env!("CARGO_PKG_VERSION"), "commit": env!("FORKYARD_BUILD_COMMIT"), "branch": env!("FORKYARD_BUILD_BRANCH"), "dirty": env!("FORKYARD_BUILD_DIRTY") == "true", "source_id": env!("FORKYARD_BUILD_SOURCE_ID"), "source_root": env!("FORKYARD_BUILD_SOURCE_ROOT"), "built_at_unix": env!("FORKYARD_BUILD_BUILT_AT")})
        );
        return Ok(());
    }
    if arguments.as_slice() == ["--claude-usage"]
        || arguments.as_slice() == ["--claude-usage", "--tee"]
    {
        // Keep the status command quiet on missing or malformed input.
        let _ = claude_usage(arguments.len() == 2);
        return Ok(());
    }
    if arguments.first().is_some_and(|s| s == "--hook") {
        if let Err(error) = forkyard_session_host::capture_hook(std::io::stdin().lock()) {
            eprintln!("Forkyard hook: {error:#}");
        }
        // Some agents wait for an answer to a hook.
        println!(
            "{}",
            forkyard_agents::hook_reply(arguments.get(1).map(String::as_str))
        );
        return Ok(());
    }
    if arguments.first().is_some_and(|s| s == "--mcp") {
        let address =
            std::env::var("FORKYARD_CONTROL_ADDR").context("Missing Forkyard control address")?;
        let token =
            std::env::var("FORKYARD_CONTROL_TOKEN").context("Missing Forkyard capability token")?;
        let manager = std::env::var("FORKYARD_ROLE").is_ok_and(|role| role == "manager");
        return forkyard_protocol::tools::serve_mcp_role(
            std::io::stdin().lock(),
            std::io::stdout().lock(),
            manager,
            std::env::var("FORKYARD_ROLE").as_deref() == Ok("integrator"),
            |name, args| forkyard_protocol::tools::control_request(&address, &token, name, args),
        );
    }
    if cli::handle_cli(&arguments)? {
        return Ok(());
    }
    // `forkyard dev --hidden` launches the Preview this way.
    let hidden = arguments.as_slice() == ["--hidden"];
    if hidden {
        anyhow::ensure!(
            cfg!(target_os = "macos") && preview::preview_profile()?.is_some(),
            "Only a macOS development preview can run hidden. Use forkyard dev --hidden"
        );
    }
    let attach = if hidden {
        None
    } else if arguments.first().is_some_and(|s| s == "--connect") {
        anyhow::ensure!(
            arguments.len() == 2,
            "Usage: forkyard --connect WORKSPACE_DIRECTORY"
        );
        Some(std::path::PathBuf::from(&arguments[1]))
    } else {
        anyhow::ensure!(
            arguments.is_empty(),
            "Unknown Forkyard arguments. Use --help"
        );
        std::env::var_os("FORKYARD_CONNECT_DIR").map(std::path::PathBuf::from)
    };
    let data_root = match &attach {
        Some(root) => root.canonicalize()?,
        None => shared::paths::data_root()?,
    };
    if attach.is_none() {
        // The backend does this too. Here, what stops it is shown to the user.
        shared::paths::adopt_previous_install(&data_root)?;
    }
    open_workspace(data_root.clone(), attach.is_some(), hidden)
        .map_err(|error| app::disk_space::startup_error(&data_root, error))
}

fn open_workspace(data_root: std::path::PathBuf, attach: bool, hidden: bool) -> anyhow::Result<()> {
    forkyard_menubar::links::listen();
    let preview = preview::preview_profile()?.is_some();
    let _viewer = preview::is_preview_workspace(&data_root)
        .then(|| forkyard_protocol::service::preview_viewer(&data_root))
        .transpose()?;
    let name = if preview {
        "Forkyard Preview"
    } else {
        "Forkyard"
    };
    let endpoint = if attach {
        forkyard_protocol::backend::connection::read_endpoint(&data_root)?
    } else {
        forkyard_protocol::backend::connection::ensure_running(
            &data_root,
            &std::env::current_exe()?,
            name,
        )?
    };
    // eframe otherwise replaces the macOS bundle icon with its own at runtime.
    let icon =
        eframe::icon_data::from_png_bytes(include_bytes!("../../../assets/forkyard-icon.png"))
            .context("Load Forkyard application icon")?;
    #[cfg_attr(not(target_os = "macos"), expect(unused_mut))]
    let mut options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_icon(icon)
            .with_inner_size([1240.0, 820.0])
            .with_min_inner_size([960.0, 640.0]),
        ..Default::default()
    };
    #[cfg(target_os = "macos")]
    if preview {
        use winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS};
        options.event_loop_builder = Some(Box::new(move |builder| {
            if hidden {
                // No Dock icon, and the app the user is working in stays in front.
                builder
                    .with_activation_policy(ActivationPolicy::Accessory)
                    .with_activate_ignoring_other_apps(false);
            } else {
                // A bundle packaged for a hidden launch declares no Dock icon;
                // opened normally, it is an ordinary app.
                builder.with_activation_policy(ActivationPolicy::Regular);
            }
        }));
    }
    let title = if let Some(profile) = preview::preview_profile()? {
        format!(
            "Forkyard Preview — {}",
            profile
                .source_root
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
        )
    } else {
        "Forkyard".into()
    };
    eframe::run_native(
        &title,
        options,
        Box::new(move |cc| {
            Ok(Box::new(app::ForkyardApp::new(
                cc, data_root, endpoint, !attach, hidden,
            )?))
        }),
    )
    .map_err(|error| anyhow::anyhow!("Open Forkyard: {error}"))
}
