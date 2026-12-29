//! `forkyard dev`: builds this checkout as a Preview with its own app bundle and
//! workspace, and launches it.
pub mod hidden;

use anyhow::{Context, Result, bail, ensure};
use forkyard_core::Store;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreviewProfile {
    pub source_root: PathBuf,
    pub data_root: PathBuf,
}

/// Bundle metadata takes precedence over environment inherited from the parent agent.
pub fn preview_profile() -> Result<Option<PreviewProfile>> {
    profile_for_executable(&std::env::current_exe()?)
}

fn profile_for_executable(executable: &Path) -> Result<Option<PreviewProfile>> {
    let Some(macos) = executable
        .parent()
        .filter(|p| p.file_name().is_some_and(|s| s == "MacOS"))
    else {
        return Ok(None);
    };
    let path = macos
        .parent()
        .context("Find app Contents directory")?
        .join("Resources/forkyard-preview.json");
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).context("Read preview profile"),
    };
    let profile: PreviewProfile = serde_json::from_slice(&bytes)
        .context("Read preview profile; refusing to use the normal workspace")?;
    ensure!(
        profile.source_root.is_absolute() && profile.data_root.is_absolute(),
        "Preview source and data directories must be absolute"
    );
    Ok(Some(profile))
}

#[derive(Default)]
struct Options {
    path: Option<PathBuf>,
    no_build: bool,
    no_open: bool,
    /// Launch with no window on screen; see `hidden`.
    hidden: bool,
    quit_hidden: bool,
}

impl Options {
    fn parse(args: &[String]) -> Result<Self> {
        let mut options = Self::default();
        for arg in args {
            match arg.as_str() {
                "--no-build" => options.no_build = true,
                "--no-open" => options.no_open = true,
                "--hidden" => options.hidden = true,
                "--quit-hidden" => options.quit_hidden = true,
                arg if arg.starts_with('-') => bail!("Unknown development option: {arg}"),
                path => {
                    ensure!(
                        options.path.is_none(),
                        "Usage: forkyard dev [SOURCE_FOLDER] [--hidden] [--no-open]"
                    );
                    options.path = Some(path.into());
                }
            }
        }
        Ok(options)
    }
}

fn source_root(path: &Path) -> Result<PathBuf> {
    let path = path
        .canonicalize()
        .with_context(|| format!("Open source folder {}", path.display()))?;
    ensure!(path.is_dir(), "Choose the Forkyard source folder");
    path.ancestors()
        .find(|root| {
            root.join("Cargo.toml").is_file()
                && root.join("crates/forkyard-desktop/src/main.rs").is_file()
                && root.join("scripts/dev-preview.sh").is_file()
                && root.join("assets/forkyard-icon.png").is_file()
        })
        .map(Path::to_path_buf)
        .context("Run forkyard dev from the Forkyard source checkout, or pass its folder")
}

const PREVIEW_PREFIX: &str = "ai.forkyard.preview.p";

fn preview_identifier(path: &Path) -> String {
    // Preview data directories already use this hash of the canonical checkout path.
    let hash = path
        .to_string_lossy()
        .bytes()
        .fold(0xcbf29ce484222325_u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
        });
    format!("{PREVIEW_PREFIX}{hash:016x}")
}

fn bundle_identifier(root: &Path) -> Result<String> {
    if root.join(".git").exists() {
        return Ok(preview_identifier(&forkyard_git::common_dir(root)?));
    }
    // A source archive has no shared Git identity.
    Ok(preview_identifier(root))
}

fn preview_data_root(source_root: &Path) -> Result<PathBuf> {
    let support = dirs::data_local_dir().context("Cannot locate Forkyard's data directory")?;
    Ok(preview_data_root_under(&support, source_root))
}

fn preview_data_root_under(support_directory: &Path, source_root: &Path) -> PathBuf {
    support_directory
        .join("Forkyard")
        .join("previews")
        .join(preview_identifier(source_root))
}

/// A pinned helper no longer lives in the GUI bundle. Identify the workspace
/// by its canonical location, even after a backend restart from another app.
pub fn is_preview_workspace(root: &Path) -> bool {
    cfg!(target_os = "macos")
        && dirs::data_local_dir().is_some_and(|support| is_preview_under(&support, root))
}

fn is_preview_under(support: &Path, root: &Path) -> bool {
    root.file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_prefix(PREVIEW_PREFIX))
        .is_some_and(|hash| hash.len() == 16 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
        && support
            .join("Forkyard/previews")
            .canonicalize()
            .is_ok_and(|previews| root.parent() == Some(previews.as_path()))
}

fn run(command: &mut Command, description: &str) -> Result<()> {
    ensure!(
        command
            .status()
            .with_context(|| description.to_owned())?
            .success(),
        "{description} failed"
    );
    Ok(())
}

fn inherit_settings(source: &Path, destination: &Path) -> Result<()> {
    if destination.exists() {
        return Ok(());
    }
    let bytes = match fs::read(source) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error).context("Read Forkyard integration preferences"),
    };
    let settings: serde_json::Value = serde_json::from_slice(&bytes)?;
    // Copy only MCP launch preferences, never sessions or future credential fields.
    type Servers = std::collections::BTreeMap<String, Vec<PathBuf>>;
    let mut inherited = serde_json::Map::new();
    if let Some(agents) = settings.get("scoped_mcp_servers") {
        let agents: std::collections::BTreeMap<String, Servers> =
            serde_json::from_value(agents.clone())?;
        inherited.insert("scoped_mcp_servers".into(), serde_json::to_value(agents)?);
    }
    if !inherited.is_empty() {
        fs::write(destination, serde_json::to_vec_pretty(&inherited)?)?;
    }
    Ok(())
}

fn package(root: &Path, binary: &Path, profile: &PreviewProfile, hidden: bool) -> Result<PathBuf> {
    let directory = root
        .join("target/previews")
        .join(uuid::Uuid::new_v4().to_string());
    let bundle = directory.join("Forkyard Preview.app");
    let macos = bundle.join("Contents/MacOS");
    let resources = bundle.join("Contents/Resources");
    fs::create_dir_all(&macos)?;
    fs::create_dir_all(&resources)?;
    fs::copy(binary, macos.join("forkyard"))?;
    fs::write(
        resources.join("forkyard-preview.json"),
        serde_json::to_vec_pretty(profile)?,
    )?;
    let identifier = bundle_identifier(root)?;
    // Without this the Dock shows the app from launch until the GUI has set
    // its own policy. A normal launch of this bundle sets the usual one.
    let background = if hidden {
        "<key>LSUIElement</key><true/>\n"
    } else {
        ""
    };
    let plist = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>{identifier}</string>
<key>CFBundleName</key><string>Forkyard Preview</string>
<key>CFBundleDisplayName</key><string>Forkyard Preview</string>
<key>CFBundleExecutable</key><string>forkyard</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>{version}</string>
<key>CFBundleVersion</key><string>{version}</string>
<key>CFBundleIconFile</key><string>Forkyard</string>
<key>NSHighResolutionCapable</key><true/>
{background}<key>NSLocalNetworkUsageDescription</key><string>Let your iPhone find and connect to Forkyard on your local network.</string>
<key>NSBonjourServices</key><array><string>_forkyard._tcp</string></array>
</dict></plist>
"#,
        version = env!("CARGO_PKG_VERSION")
    );
    fs::write(bundle.join("Contents/Info.plist"), plist)?;
    let iconset = directory.join("Forkyard.iconset");
    fs::create_dir_all(&iconset)?;
    for size in [16, 32, 128, 256, 512] {
        for (pixels, suffix) in [(size, ""), (size * 2, "@2x")] {
            run(
                Command::new("/usr/bin/sips")
                    .args(["-z", &pixels.to_string(), &pixels.to_string()])
                    .arg(root.join("assets/forkyard-icon.png"))
                    .arg("--out")
                    .arg(iconset.join(format!("icon_{size}x{size}{suffix}.png")))
                    .stdout(std::process::Stdio::null()),
                "Build preview icon",
            )?;
        }
    }
    run(
        Command::new("/usr/bin/iconutil")
            .args(["-c", "icns"])
            .arg(&iconset)
            .arg("-o")
            .arg(resources.join("Forkyard.icns")),
        "Package preview icon",
    )?;
    run(
        Command::new("/usr/bin/codesign")
            .args(["--force", "--sign", "-", "--identifier", &identifier])
            .arg(&bundle),
        "Sign development preview",
    )?;
    run(
        Command::new("/usr/bin/codesign")
            .args(["--verify", "--strict"])
            .arg(&bundle),
        "Verify development preview",
    )?;
    Ok(bundle)
}

pub fn handle_cli(args: &[String]) -> Result<bool> {
    if args.first().map(String::as_str) != Some("dev") {
        return Ok(false);
    }
    if args.get(1).is_some_and(|a| a == "--help" || a == "-h") {
        println!(
            "forkyard dev [SOURCE_FOLDER] [--hidden] [--no-open]\n\nBuild a debug preview with its own app bundle and workspace.\nRun from any folder inside the Forkyard checkout, or supply its path.\nThe backend keeps running while the preview GUI is rebuilt. Your normal Forkyard stays open.\n\n--hidden        Launch with no window, no Dock icon and without taking focus, to look\n                at with `forkyard screenshot --data-dir PREVIEW_DATA`. It replaces the\n                hidden preview already running for this checkout, and quits after\n                30 minutes without a screenshot. Open Forkyard Preview in its menu-bar\n                item shows it as a normal window\n--quit-hidden   Quit this checkout's hidden preview, and do nothing else\n--no-open       Build and package without launching\n--no-build      Package the existing target/debug/forkyard executable"
        );
        return Ok(true);
    }
    ensure!(
        cfg!(target_os = "macos"),
        "The packaged development preview currently requires macOS"
    );
    let options = Options::parse(&args[1..])?;
    let root = source_root(&options.path.clone().unwrap_or(std::env::current_dir()?))?;
    let data_root = preview_data_root(&root)?;
    if options.quit_hidden {
        println!(
            "{}",
            if hidden::stop(&data_root)? {
                "Quit the hidden preview."
            } else {
                "No hidden preview is running for this checkout."
            }
        );
        return Ok(true);
    }
    handle_preview(&options, &root, &data_root)?;
    Ok(true)
}

fn handle_preview(options: &Options, root: &Path, data_root: &Path) -> Result<()> {
    let store = Store::new(data_root.join("preview-build.json"));
    let lock = store
        .acquire_lock()
        .context("This checkout’s preview is already building. Wait for that build to finish")?;
    let profile = PreviewProfile {
        source_root: root.to_path_buf(),
        data_root: data_root.canonicalize()?,
    };
    inherit_settings(
        &crate::shared::paths::data_root()?.join("settings.json"),
        &data_root.join("settings.json"),
    )?;
    if !options.no_build {
        println!("Building Forkyard Preview from {}", root.display());
        run(
            Command::new(forkyard_agents::resolve_executable("cargo"))
                .current_dir(root)
                .args([
                    "build",
                    "--locked",
                    "-p",
                    "forkyard-desktop",
                    "--bin",
                    "forkyard",
                    "--target-dir",
                ])
                .arg(root.join("target")),
            "Build Forkyard Preview",
        )?;
    }
    let binary = root.join("target/debug/forkyard");
    ensure!(binary.is_file(), "Build Forkyard before using --no-build");
    let bundle = package(root, &binary, &profile, options.hidden)?;
    println!(
        "Preview app: {}\nPreview data: {}",
        bundle.display(),
        profile.data_root.display()
    );
    drop(lock);
    if !options.no_open {
        // The hidden GUI of an earlier build makes way: two would both answer
        // a screenshot request, and the later one would get a different layout.
        hidden::stop(&profile.data_root)?;
        let mut open = Command::new("/usr/bin/open");
        // Agent tool shells disable color for captured output. The preview
        // has a real terminal and must not inherit that restriction.
        open.env_remove("NO_COLOR").arg("-n");
        if options.hidden {
            hidden::forget_ready(&profile.data_root);
            // -g: leave the app the user is working in at the front.
            open.arg("-g")
                .arg("--stderr")
                .arg(hidden::log_file(&profile.data_root));
        }
        open.arg("-a").arg(&bundle);
        if options.hidden {
            open.args(["--args", "--hidden"]);
        }
        run(&mut open, "Launch Forkyard Preview")?;
        if options.hidden {
            let pid = hidden::wait_until_running(&profile.data_root)?;
            println!(
                "Running hidden (pid {pid}). Look at it with: forkyard screenshot --data-dir '{}' -o FILE.png",
                profile.data_root.display()
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_generated_preview_workspaces_retire_their_helpers() {
        let dir = tempfile::tempdir().unwrap();
        let support = dir.path().canonicalize().unwrap();
        let root = preview_data_root_under(&support, Path::new("/checkout"));
        fs::create_dir_all(&root).unwrap();
        assert!(is_preview_under(&support, &root));
        assert!(!is_preview_under(&support, &support.join("Forkyard")));
        assert!(!is_preview_under(&support, &root.with_file_name("custom")));
        assert!(!is_preview_under(
            &support,
            &support.join(root.file_name().unwrap())
        ));
    }

    #[test]
    fn preview_metadata_is_required_to_be_valid_and_stays_with_its_bundle() {
        let dir = tempfile::tempdir().unwrap();
        let bundle = dir.path().join("Forkyard Preview.app/Contents");
        let executable = bundle.join("MacOS/forkyard");
        fs::create_dir_all(bundle.join("Resources")).unwrap();
        assert!(profile_for_executable(&executable).unwrap().is_none());
        let path = bundle.join("Resources/forkyard-preview.json");
        fs::write(&path, "not json").unwrap();
        assert!(profile_for_executable(&executable).is_err());
        let profile = PreviewProfile {
            source_root: dir.path().into(),
            data_root: dir.path().join("isolated data"),
        };
        fs::write(&path, serde_json::to_vec(&profile).unwrap()).unwrap();
        let found = profile_for_executable(&executable).unwrap().unwrap();
        assert_eq!(found.data_root, profile.data_root);
        assert!(
            profile_for_executable(&dir.path().join("target/debug/forkyard"))
                .unwrap()
                .is_none()
        );
        fs::write(
            &path,
            r#"{"source_root":"relative","data_root":"relative"}"#,
        )
        .unwrap();
        assert!(profile_for_executable(&executable).is_err());
    }

    #[test]
    fn checkout_detection_and_bundle_identity_support_spaces_and_nested_folders() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Forkyard source");
        for file in [
            "Cargo.toml",
            "crates/forkyard-desktop/src/main.rs",
            "scripts/dev-preview.sh",
            "assets/forkyard-icon.png",
        ] {
            let path = root.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "").unwrap();
        }
        assert_eq!(
            source_root(&root.join("crates/forkyard-desktop/src")).unwrap(),
            root.canonicalize().unwrap()
        );
        assert!(source_root(dir.path()).is_err());
        assert_eq!(bundle_identifier(&root).unwrap(), preview_identifier(&root));
        let support = dir.path().join("Application Support");
        let preview_data = preview_data_root_under(&support, &root);
        assert!(preview_data.starts_with(support.join("Forkyard/previews")));
        assert!(!preview_data.starts_with(&root));
        assert_eq!(preview_data, preview_data_root_under(&support, &root));
        assert_ne!(preview_data, preview_data_root_under(&support, dir.path()));
        assert!(Options::parse(&["--unknown".into()]).is_err());
        assert!(Options::parse(&["one".into(), "two".into()]).is_err());
        assert!(
            Options::parse(&[root.display().to_string(), "--no-open".into()])
                .unwrap()
                .no_open
        );
        let options = Options::parse(&["--hidden".into(), "--no-build".into()]).unwrap();
        assert!(options.hidden && options.no_build && !options.quit_hidden);
        assert!(
            Options::parse(&["--quit-hidden".into()])
                .unwrap()
                .quit_hidden
        );
    }

    #[test]
    fn linked_worktrees_share_the_preview_app_identity_and_keep_their_own_data() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let original = root.join("original");
        let linked = root.join("linked worktree");
        let independent = root.join("independent");
        for checkout in [&original, &independent] {
            run(
                Command::new("git").arg("init").arg(checkout),
                "Init test repository",
            )
            .unwrap();
        }
        run(
            Command::new("git").current_dir(&original).args([
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "--allow-empty",
                "-m",
                "Initial",
            ]),
            "Create test commit",
        )
        .unwrap();
        run(
            Command::new("git")
                .current_dir(&original)
                .args(["worktree", "add", "--detach"])
                .arg(&linked),
            "Add linked worktree",
        )
        .unwrap();

        let app_id = bundle_identifier(&original).unwrap();
        assert_eq!(bundle_identifier(&linked).unwrap(), app_id);
        assert_ne!(bundle_identifier(&independent).unwrap(), app_id);
        assert_ne!(app_id, "ai.forkyard.desktop");
        for checkout in [&original, &linked] {
            assert_eq!(
                preview_data_root_under(&root, checkout),
                root.join("Forkyard/previews")
                    .join(preview_identifier(checkout))
            );
        }
        assert_ne!(
            preview_data_root_under(&root, &original),
            preview_data_root_under(&root, &linked)
        );
    }

    #[test]
    fn preview_inherits_mcp_launch_preferences_without_overwriting_its_settings() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("main.json");
        let destination = dir.path().join("preview.json");
        fs::write(
            &source,
            r#"{"scoped_mcp_servers":{"codex":{"AbletonMCP":["/repos/music"],"figma":[]},"claude":{"figma":[]}},"future_private_field":"keep out"}"#,
        )
        .unwrap();
        inherit_settings(&source, &destination).unwrap();
        let settings: serde_json::Value =
            serde_json::from_slice(&fs::read(&destination).unwrap()).unwrap();
        assert_eq!(
            settings,
            serde_json::json!({"scoped_mcp_servers": {
                "codex": {"AbletonMCP": ["/repos/music"], "figma": []},
                "claude": {"figma": []},
            }})
        );
        fs::write(&destination, "{}").unwrap();
        inherit_settings(&source, &destination).unwrap();
        assert_eq!(fs::read_to_string(&destination).unwrap(), "{}");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn concurrent_preview_build_stops_before_packaging_or_changing_settings() {
        let dir = tempfile::tempdir().unwrap();
        for file in [
            "Cargo.toml",
            "crates/forkyard-desktop/src/main.rs",
            "scripts/dev-preview.sh",
            "assets/forkyard-icon.png",
        ] {
            let path = dir.path().join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "").unwrap();
        }
        let root = dir.path().canonicalize().unwrap();
        let data = preview_data_root_under(dir.path(), &root);
        let store = Store::new(data.join("preview-build.json"));
        let _running_preview = store.acquire_lock().unwrap();
        fs::write(data.join("settings.json"), "{}").unwrap();
        let options = Options {
            path: Some(root.clone()),
            no_build: true,
            no_open: true,
            ..Default::default()
        };
        let error = handle_preview(&options, &root, &data).unwrap_err();
        assert!(error.to_string().contains("preview is already building"));
        assert_eq!(
            fs::read_to_string(data.join("settings.json")).unwrap(),
            "{}"
        );
        assert!(!dir.path().join("target/previews").exists());
    }
}
