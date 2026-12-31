//! Starting the backend and session host from a pinned copy of the executable.
#[cfg(target_os = "macos")]
use anyhow::ensure;
use anyhow::{Context, Result};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};
use uuid::Uuid;

/// Copies the executable to immutable service storage. Agent hooks and MCP helpers
/// keep using this build even after the app bundle is rebuilt or replaced.
pub fn pin_executable(root: &Path, executable: &Path, role: &str) -> Result<PathBuf> {
    #[cfg(target_os = "macos")]
    if role == "backend"
        && let Some(bundle) = packaged_backend_bundle(executable)?
    {
        return pin_packaged_backend(root, &bundle);
    }
    #[cfg(target_os = "macos")]
    let name = if role == "session-host" {
        "Forkyard Session Host"
    } else {
        "Forkyard Backend"
    };
    let directory = root
        .join(role)
        .join("builds")
        .join(executable_hash(executable)?);
    fs::create_dir_all(&directory)?;
    let destination = pinned_executable(&directory, role);
    if !destination.exists() {
        fs::create_dir_all(
            destination
                .parent()
                .context("Backend binary needs a directory")?,
        )?;
        let temporary = directory.join(format!("{}.tmp", Uuid::new_v4()));
        fs::copy(executable, &temporary)?;
        fs::rename(temporary, &destination)?;
    }
    #[cfg(target_os = "macos")]
    {
        let bundle = directory.join(format!("{name}.app"));
        let info = bundle.join("Contents/Info.plist");
        if !info.exists() {
            install_service_icon(executable, &bundle)?;
            let identifier = service_identifier(root, role, is_installed_workspace(root));
            fs::write(
                &info,
                format!(
                    r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>{identifier}</string>
<key>CFBundleName</key><string>{name}</string>
<key>CFBundleExecutable</key><string>forkyard-{role}</string>
<key>CFBundleIconFile</key><string>Forkyard</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleVersion</key><string>1</string>
<key>LSUIElement</key><true/>
<key>NSLocalNetworkUsageDescription</key><string>Let your devices connect to the Forkyard backend on your local network.</string>
<key>NSBonjourServices</key><array><string>_forkyard._tcp</string></array>
</dict></plist>"#
                ),
            )?;
            ensure!(
                Command::new("/usr/bin/codesign")
                    .args(["--force", "--sign", "-", "--identifier", &identifier])
                    .arg(&bundle)
                    .status()?
                    .success(),
                "Sign Forkyard backend bundle"
            );
        }
    }
    Ok(destination)
}

/// macOS keeps every identifier that has used the local network in its privacy
/// list for good, and looks them all up again whenever an app is registered.
/// Previews and tests make workspaces all the time, so they share one identifier
/// per service. The installed workspace keeps the one it was given permission under.
#[cfg(target_os = "macos")]
fn service_identifier(root: &Path, role: &str, installed: bool) -> String {
    if !installed {
        return format!("ai.forkyard.{role}.isolated");
    }
    let identity = format!("{:x}", Sha256::digest(root.as_os_str().as_encoded_bytes()));
    format!("ai.forkyard.{role}.{}", &identity[..16])
}

#[cfg(target_os = "macos")]
fn is_installed_workspace(root: &Path) -> bool {
    dirs::data_local_dir().is_some_and(|support| {
        let installed = support.join("Forkyard");
        // The backend is handed its folder with every link in it followed.
        root == installed
            || matches!((root.canonicalize(), installed.canonicalize()), (Ok(a), Ok(b)) if a == b)
    })
}

#[cfg(target_os = "macos")]
fn install_service_icon(executable: &Path, bundle: &Path) -> Result<()> {
    let resources = bundle.join("Contents/Resources");
    fs::create_dir_all(&resources)?;
    let icon = resources.join("Forkyard.icns");
    // The Preview supplies the backend icon, and the pinned backend supplies
    // the host icon. Copy it before signing so each bundle is self-contained.
    let source = executable
        .parent()
        .filter(|p| p.ends_with("Contents/MacOS"))
        .map(|p| p.with_file_name("Resources").join("Forkyard.icns"));
    if let Some(source) = source
        && source.try_exists()?
    {
        fs::copy(source, icon)?;
    } else {
        // A bare cargo build has no Resources folder. An ICNS ic10 entry
        // contains the original 1024px PNG, with big-endian record lengths.
        let png = include_bytes!("../../../../assets/forkyard-icon.png");
        let mut bytes = Vec::from(*b"icns");
        bytes.extend((png.len() as u32 + 16).to_be_bytes());
        bytes.extend(b"ic10");
        bytes.extend((png.len() as u32 + 8).to_be_bytes());
        bytes.extend(png);
        fs::write(icon, bytes)?;
    }
    Ok(())
}

/// Where [`pin_executable`] keeps a pinned build inside its directory.
fn pinned_executable(directory: &Path, role: &str) -> PathBuf {
    #[cfg(target_os = "macos")]
    let name = if role == "session-host" {
        "Forkyard Session Host"
    } else {
        "Forkyard Backend"
    };
    #[cfg(target_os = "macos")]
    return directory.join(format!("{name}.app/Contents/MacOS/forkyard-{role}"));
    #[cfg(not(target_os = "macos"))]
    directory.join(format!(
        "forkyard-{role}{}",
        if cfg!(windows) { ".exe" } else { "" }
    ))
}

/// The build a session host would run if `executable` started Forkyard in
/// `root` now, or None until its backend has been pinned. Hosts are pinned
/// from their backend's executable and named by its content hash. An installed
/// app's packaged backend keeps its bytes when pinned; other builds are signed
/// as they are pinned, so the host is named after the signed copy.
pub fn session_host_build(root: &Path, executable: &Path) -> Result<Option<String>> {
    #[cfg(target_os = "macos")]
    if let Some(bundle) = packaged_backend_bundle(executable)? {
        return executable_hash(&bundle.join(BACKEND_EXECUTABLE)).map(Some);
    }
    let backend = pinned_executable(
        &root
            .join("backend/builds")
            .join(executable_hash(executable)?),
        "backend",
    );
    if !backend.try_exists()? {
        return Ok(None);
    }
    executable_hash(&backend).map(Some)
}

fn executable_hash(executable: &Path) -> Result<String> {
    let mut input = fs::File::open(executable)?;
    let mut hash = Sha256::new();
    std::io::copy(&mut input, &mut hash)?;
    Ok(format!("{:x}", hash.finalize()))
}

#[cfg(target_os = "macos")]
pub const BACKEND_EXECUTABLE: &str = "Contents/MacOS/forkyard-backend";

#[cfg(target_os = "macos")]
pub fn packaged_backend_bundle(executable: &Path) -> Result<Option<PathBuf>> {
    let Some(macos) = executable
        .parent()
        .filter(|p| p.ends_with("Contents/MacOS"))
    else {
        return Ok(None);
    };
    let bundle = macos.with_file_name("Helpers").join("Forkyard Backend.app");
    Ok(bundle.try_exists()?.then_some(bundle))
}

#[cfg(target_os = "macos")]
fn pin_packaged_backend(root: &Path, source_bundle: &Path) -> Result<PathBuf> {
    let hash = executable_hash(&source_bundle.join(BACKEND_EXECUTABLE))?;
    let directory = root.join("backend/builds").join(&hash);
    let bundle = directory.join("Forkyard Backend.app");
    let executable = bundle.join(BACKEND_EXECUTABLE);
    if !executable.try_exists()? {
        fs::create_dir_all(&directory)?;
        let staging = tempfile::tempdir_in(&directory)?;
        let copy = staging.path().join("Forkyard Backend.app");
        // Keep the install-time signature, including the sealed plist and resources.
        // Publish the complete bundle at once so interrupted copies can be retried.
        // A downloaded app's copy must not be quarantined: macOS already checked the
        // app it comes from, and would refuse to start this one in the background.
        ensure!(
            Command::new("/usr/bin/ditto")
                // On its own, --noqtn still copies the mark as an extended attribute.
                .args(["--noqtn", "--noextattr"])
                .arg(source_bundle)
                .arg(&copy)
                .status()?
                .success(),
            "Copy the signed Forkyard backend"
        );
        ensure!(
            executable_hash(&copy.join(BACKEND_EXECUTABLE))? == hash
                && Command::new("/usr/bin/codesign")
                    .args(["--verify", "--strict"])
                    .arg(&copy)
                    .status()?
                    .success(),
            "The packaged Forkyard backend changed or its signature is invalid"
        );
        fs::rename(copy, bundle)?;
    }
    Ok(executable)
}

pub(crate) fn service_command(executable: &Path) -> Command {
    #[cfg(target_os = "macos")]
    let mut command = {
        // A background launchd job can clamp its entire process tree. Start the
        // service as an application so its terminal I/O gets normal scheduling.
        // taskpolicy execs the binary, preserving the PID used to verify startup.
        let mut command = Command::new("/usr/sbin/taskpolicy");
        command.arg("-a").arg(executable);
        command
    };
    #[cfg(not(target_os = "macos"))]
    let mut command = Command::new(executable);
    command
        .env_remove("NO_COLOR")
        // Opened from Finder or the Dock, Forkyard inherits only the system PATH.
        // The backend and session host run checks, deploys, terminals and
        // agents, so give them the user's shell PATH however they were started.
        .env("PATH", forkyard_agents::user_path_env())
        .stdin(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000 | 0x00000200);
    }
    command
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[test]
    fn only_the_installed_workspace_has_an_identifier_of_its_own() {
        let [one, two] = ["/data/one", "/data/two"].map(Path::new);
        for role in ["backend", "session-host"] {
            assert_eq!(
                service_identifier(one, role, false),
                service_identifier(two, role, false)
            );
            assert_ne!(
                service_identifier(one, role, true),
                service_identifier(one, role, false)
            );
        }
        assert_ne!(
            service_identifier(one, "backend", false),
            service_identifier(one, "session-host", false)
        );
        // Changing this would make macOS ask for local network access again.
        assert_eq!(
            service_identifier(
                Path::new("/Users/me/Library/Application Support/Forkyard"),
                "session-host",
                true
            ),
            "ai.forkyard.session-host.f1536a26ae3a0170"
        );
        assert!(!is_installed_workspace(one));
        assert!(is_installed_workspace(
            &dirs::data_local_dir().unwrap().join("Forkyard")
        ));
    }

    #[test]
    fn pinning_preserves_the_packaged_backend_signature() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let workspace = temp.path().join("workspace");
        let contents = temp.path().join("Forkyard.app/Contents");
        let gui = contents.join("MacOS/forkyard");
        let helper = contents.join("Helpers/Forkyard Backend.app");
        let binary = helper.join(BACKEND_EXECUTABLE);
        fs::create_dir_all(gui.parent().unwrap())?;
        fs::create_dir_all(binary.parent().unwrap())?;
        fs::write(&gui, b"GUI fixture")?;
        fs::copy("/usr/bin/true", &binary)?;
        install_service_icon(Path::new("/usr/bin/true"), &helper)?;
        fs::write(
            helper.join("Contents/Info.plist"),
            include_bytes!("../../../../packaging/macos/Backend-Info.plist"),
        )?;
        assert!(
            Command::new("/usr/bin/codesign")
                .args(["--force", "--sign", "-"])
                .arg(&helper)
                .status()?
                .success()
        );

        // As a browser marks a downloaded app.
        assert!(
            Command::new("/usr/bin/xattr")
                .args(["-wr", "com.apple.quarantine", "0083;00000000;Safari;"])
                .arg(&helper)
                .status()?
                .success()
        );

        let pinned = pin_executable(&workspace, &gui, "backend")?;
        let attributes = Command::new("/usr/bin/xattr")
            .arg("-r")
            .arg(&workspace)
            .output()?;
        assert!(attributes.status.success());
        assert!(!String::from_utf8_lossy(&attributes.stdout).contains("quarantine"));
        assert_eq!(fs::read(&pinned)?, fs::read(&binary)?);
        assert_eq!(pin_executable(&workspace, &gui, "backend")?, pinned);
        let host = pin_executable(&workspace, &pinned, "session-host")?;
        let icon = fs::read(helper.join("Contents/Resources/Forkyard.icns"))?;
        for service in [&pinned, &host] {
            let contents = service.ancestors().nth(2).unwrap();
            assert_eq!(fs::read(contents.join("Resources/Forkyard.icns"))?, icon);
            assert!(
                fs::read_to_string(contents.join("Info.plist"))?
                    .contains("<key>CFBundleIconFile</key><string>Forkyard</string>")
            );
            assert!(
                Command::new("/usr/bin/codesign")
                    .args(["--verify", "--strict"])
                    .arg(contents.parent().unwrap())
                    .status()?
                    .success()
            );
        }
        Ok(())
    }
}
