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
            .set_title("Agency could not connect")
            .set_description(format!("{error:#}"))
            .set_level(rfd::MessageLevel::Error)
            .show();
    }
    result
}

fn run() -> anyhow::Result<()> {
    let arguments = std::env::args().skip(1).collect::<Vec<_>>();
    if arguments.as_slice() == ["--build-info"] {
        println!(
            "{}",
            serde_json::json!({"version": env!("CARGO_PKG_VERSION"), "commit": env!("AGENCY_BUILD_COMMIT"), "branch": env!("AGENCY_BUILD_BRANCH"), "dirty": env!("AGENCY_BUILD_DIRTY") == "true", "source_id": env!("AGENCY_BUILD_SOURCE_ID"), "source_root": env!("AGENCY_BUILD_SOURCE_ROOT"), "built_at_unix": env!("AGENCY_BUILD_BUILT_AT")})
        );
        return Ok(());
    }
    if arguments.first().is_some_and(|s| s == "--hook") {
        if let Err(error) = agency_session_host::capture_hook(std::io::stdin().lock()) {
            eprintln!("Agency hook: {error:#}");
        }
        // Some agents wait for an answer to a hook.
        println!(
            "{}",
            agency_agents::hook_reply(arguments.get(1).map(String::as_str))
        );
        return Ok(());
    }
    if arguments.first().is_some_and(|s| s == "--mcp") {
        let address =
            std::env::var("AGENCY_CONTROL_ADDR").context("Missing Agency control address")?;
        let token =
            std::env::var("AGENCY_CONTROL_TOKEN").context("Missing Agency capability token")?;
        let manager = std::env::var("AGENCY_ROLE").is_ok_and(|role| role == "manager");
        return agency_protocol::tools::serve_mcp_role(
            std::io::stdin().lock(),
            std::io::stdout().lock(),
            manager,
            std::env::var("AGENCY_ROLE").as_deref() == Ok("integrator"),
            |name, args| agency_protocol::tools::control_request(&address, &token, name, args),
        );
    }
    if cli::handle_cli(&arguments)? {
        return Ok(());
    }
    // `agency dev --hidden` launches the Preview this way.
    let hidden = arguments.as_slice() == ["--hidden"];
    if hidden {
        anyhow::ensure!(
            cfg!(target_os = "macos") && preview::preview_profile()?.is_some(),
            "Only a macOS development preview can run hidden. Use agency dev --hidden"
        );
    }
    let attach = if hidden {
        None
    } else if arguments.first().is_some_and(|s| s == "--connect") {
        anyhow::ensure!(
            arguments.len() == 2,
            "Usage: agency --connect WORKSPACE_DIRECTORY"
        );
        Some(std::path::PathBuf::from(&arguments[1]))
    } else {
        anyhow::ensure!(arguments.is_empty(), "Unknown Agency arguments. Use --help");
        std::env::var_os("AGENCY_CONNECT_DIR").map(std::path::PathBuf::from)
    };
    let data_root = match &attach {
        Some(root) => root.canonicalize()?,
        None => shared::paths::data_root()?,
    };
    open_workspace(data_root.clone(), attach.is_some(), hidden)
        .map_err(|error| app::disk_space::startup_error(&data_root, error))
}

fn open_workspace(data_root: std::path::PathBuf, attach: bool, hidden: bool) -> anyhow::Result<()> {
    let preview = preview::preview_profile()?.is_some();
    let name = if preview { "Agency Preview" } else { "Agency" };
    let endpoint = if attach {
        agency_protocol::backend::connection::read_endpoint(&data_root)?
    } else {
        agency_protocol::backend::connection::ensure_running(
            &data_root,
            &std::env::current_exe()?,
            name,
        )?
    };
    // eframe otherwise replaces the macOS bundle icon with its own at runtime.
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../../../assets/agency-icon.png"))
        .context("Load Agency application icon")?;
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
            "Agency Preview — {}",
            profile
                .source_root
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
        )
    } else {
        "Agency".into()
    };
    eframe::run_native(
        &title,
        options,
        Box::new(move |cc| {
            Ok(Box::new(app::AgencyApp::new(
                cc, data_root, endpoint, !attach, hidden,
            )?))
        }),
    )
    .map_err(|error| anyhow::anyhow!("Open Agency: {error}"))
}
