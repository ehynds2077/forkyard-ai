//! Stage in a private directory, then swap Contents on the same volume.
//! Keep the old Contents until the replacement backend has answered.
use super::release::{Asset, CURRENT, RELEASES, State};
use anyhow::{Context, Result, ensure};
use reqwest::blocking::Client;
use rustix::fs::{CWD, RenameFlags, renameat_with};
use semver::Version;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    os::unix::fs::PermissionsExt,
    path::{Component, Path, PathBuf},
    process::Command,
    sync::mpsc::Sender,
    time::Duration,
};
use tempfile::{NamedTempFile, TempDir};

const EXECUTABLE: &str = "Contents/MacOS/forkyard";
const HELPER: &str = "Contents/Helpers/Forkyard Backend.app";
const LIMIT: u64 = 256 * 1024 * 1024;

pub(super) struct Package {
    pub version: Version,
    app: PathBuf,
    stage: TempDir,
    team: String,
}

fn validate_download(file: &mut File, size: u64, digest: &str) -> Result<bool> {
    if file.metadata()?.len() != size {
        return Ok(false);
    }
    let mut hash = Sha256::new();
    io::copy(file, &mut hash)?;
    Ok(format!("sha256:{:x}", hash.finalize()) == digest)
}

fn download(
    root: &Path,
    client: &Client,
    version: &Version,
    asset: &Asset,
    tx: &Sender<State>,
) -> Result<File> {
    let digest = asset
        .digest
        .as_deref()
        .context("Missing SHA-256 for the Mac download")?;
    ensure!(
        (1..=LIMIT).contains(&asset.size),
        "Unexpected Mac download size"
    );
    let cache = root.join("updates");
    fs::create_dir_all(&cache)?;
    let path = cache.join("update.zip");
    if let Ok(mut file) = File::open(&path)
        && validate_download(&mut file, asset.size, digest)?
    {
        return Ok(file);
    }
    // Construct the URL from the parsed version. Never follow a URL from release notes.
    let url = format!("{RELEASES}/download/v{version}/Forkyard-{version}-macos.zip");
    let mut source = client
        .get(url)
        .timeout(Duration::from_secs(300))
        .send()?
        .error_for_status()?;
    let mut file = NamedTempFile::new_in(cache)?;
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 64 * 1024];
    let mut received = 0;
    let mut percent = 0;
    loop {
        let n = source.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        received += n as u64;
        ensure!(
            received <= asset.size,
            "Update exceeds the advertised download size"
        );
        file.write_all(&buffer[..n])?;
        hash.update(&buffer[..n]);
        let progress = received * 100 / asset.size;
        if progress != percent {
            percent = progress;
            let _ = tx.send(State::Downloading(version.clone(), percent));
        }
    }
    ensure!(
        received == asset.size && format!("sha256:{:x}", hash.finalize()) == digest,
        "The update did not match GitHub’s SHA-256 checksum"
    );
    Ok(file.persist(path)?)
}

fn extract(file: File, stage: &Path) -> Result<()> {
    let mut zip = zip::ZipArchive::new(file)?;
    ensure!(zip.len() <= 1024, "Unexpected number of files in update");
    let mut remaining = 512 * 1024 * 1024;
    for i in 0..zip.len() {
        let entry = zip.by_index(i)?;
        let entry_name = entry.name()?;
        let name = Path::new(entry_name.as_ref());
        ensure!(
            !entry.is_symlink() && name.components().all(|c| matches!(c, Component::Normal(_))),
            "Unsafe path in update"
        );
        if name.starts_with("__MACOSX") {
            continue;
        }
        ensure!(
            name.starts_with("Forkyard.app/Contents")
                || (name == Path::new("Forkyard.app") && entry.is_dir()),
            "Unexpected file in update"
        );
        let path = stage.join(name);
        if entry.is_dir() {
            fs::create_dir_all(path)?;
            continue;
        }
        let size = entry.size();
        ensure!(
            entry.is_file() && size <= remaining,
            "Unexpected update file size"
        );
        fs::create_dir_all(path.parent().context("Missing file parent")?)?;
        let mut output = File::create_new(&path)?;
        let bytes = io::copy(&mut entry.take(size + 1), &mut output)?;
        ensure!(bytes == size, "Incomplete file in update");
        remaining -= size;
        let executable =
            path.ends_with(EXECUTABLE) || path.ends_with("Contents/MacOS/forkyard-backend");
        output.set_permissions(fs::Permissions::from_mode(if executable {
            0o755
        } else {
            0o644
        }))?;
    }
    Ok(())
}

fn installed_team(app: &Path) -> Result<String> {
    let output = Command::new("/usr/bin/codesign")
        .arg("-dv")
        .arg(app)
        .output()?;
    let details = String::from_utf8_lossy(&output.stderr);
    let team = details
        .lines()
        .find_map(|line| line.strip_prefix("TeamIdentifier="))
        .filter(|s| {
            s.len() == 10
                && s.bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        })
        .context("The installed copy has no Apple Developer team")?;
    Ok(team.into())
}

fn verify(app: &Path, team: &str, version: &Version) -> Result<()> {
    for (bundle, id) in [(app.to_owned(), "desktop"), (app.join(HELPER), "backend")] {
        // Developer ID Application, same team and app identifier, with Apple notarization.
        let requirement = format!(
            r#"=anchor apple generic and identifier "ai.forkyard.{id}" and certificate leaf[subject.OU] = "{team}" and certificate 1[field.1.2.840.113635.100.6.2.6] exists and certificate leaf[field.1.2.840.113635.100.6.1.13] exists and notarized"#
        );
        let status = Command::new("/usr/bin/codesign")
            .args([
                "--verify",
                "--all-architectures",
                "--deep",
                "--strict",
                "-R",
                &requirement,
            ])
            .arg(&bundle)
            .status()?;
        ensure!(
            status.success(),
            "The {id} signature or notarization could not be verified"
        );
    }
    let metadata: serde_json::Value = serde_json::from_slice(&fs::read(
        app.join("Contents/Resources/forkyard-build.json"),
    )?)?;
    ensure!(
        metadata["version"] == version.to_string() && metadata["dirty"] == false,
        "The signed app does not match the requested release"
    );
    for binary in [
        app.join(EXECUTABLE),
        app.join(HELPER)
            .join(forkyard_protocol::launch::BACKEND_EXECUTABLE),
    ] {
        let output = Command::new(binary).arg("--build-info").output()?;
        let info: serde_json::Value = serde_json::from_slice(&output.stdout)?;
        ensure!(
            output.status.success() && info == metadata,
            "The signed executables do not match"
        );
    }
    Ok(())
}

pub(super) fn prepare(
    root: &Path,
    client: &Client,
    version: Version,
    asset: &Asset,
    tx: &Sender<State>,
) -> Result<Package> {
    let _ = tx.send(State::Downloading(version.clone(), 0));
    let executable = std::env::current_exe()?;
    let app = super::launch_target(&executable);
    ensure!(
        app.join(EXECUTABLE) == executable
            && !app.starts_with("/Volumes")
            && !app
                .components()
                .any(|c| c.as_os_str() == "AppTranslocation"),
        "Move Forkyard to Applications before updating"
    );
    let team = installed_team(&app)?;
    let file = download(root, client, &version, asset, tx)?;
    let _ = tx.send(State::Verifying(version.clone()));
    let stage = tempfile::tempdir_in(root.join("updates"))?;
    extract(file, stage.path()).context("Unpack the Mac update")?;
    verify(&stage.path().join("Forkyard.app"), &team, &version)?;
    Ok(Package {
        version,
        app,
        stage,
        team,
    })
}

fn swap(app: &Path, staged: &Path) -> Result<()> {
    renameat_with(
        CWD,
        app.join("Contents"),
        CWD,
        staged.join("Contents"),
        RenameFlags::EXCHANGE,
    )
    .context("Could not replace Forkyard. Check that the app is writable and on the same disk")
}

impl Package {
    pub(super) fn install(self, root: &Path) -> Result<PathBuf> {
        let lock = File::open(&self.app)?;
        lock.try_lock()
            .context("Another window is installing an update")?;
        let executable = self.app.join(EXECUTABLE);
        ensure!(
            self.version > Version::parse(CURRENT)?
                && !super::installed_build(&executable)?.differs_from_running(),
            "Forkyard was replaced by another installation. Restart the app"
        );
        self.replace(root)
    }

    fn replace(self, root: &Path) -> Result<PathBuf> {
        let staged = self.stage.path().join("Forkyard.app");
        let executable = self.app.join(EXECUTABLE);
        verify(&staged, &self.team, &self.version)?;
        let target = self.version.to_string();
        let previous = super::backend_ready(root, &target)?;
        swap(&self.app, &staged)?;
        if let Err(error) = super::refresh_backend(root, &executable, &target, previous) {
            if let Err(rollback) = swap(&self.app, &staged) {
                let backup = self.stage.keep();
                anyhow::bail!(
                    "{error:#}. Could not restore the app ({rollback:#}). Backup in {}",
                    backup.display()
                );
            }
            // Start only if the old backend detached before the failure.
            let _ = Command::new(&executable)
                .args(["backend", "start", "--data-dir"])
                .arg(root)
                .status();
            return Err(error.context("Restored the previous Forkyard app"));
        }
        let _ = fs::remove_file(root.join("updates/update.zip"));
        Ok(self.app)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn archive_paths_links_and_checksum_mismatches_are_rejected() -> Result<()> {
        let folder = tempfile::tempdir()?;
        let mut stream = tempfile::tempfile()?;
        stream.write_all(b"sample")?;
        use std::io::Seek;
        stream.rewind()?;
        assert!(!validate_download(&mut stream, 6, "sha256:wrong")?);
        for (name, symlink) in [
            ("Forkyard.app/Contents/../../../escape", false),
            ("/etc/example", false),
            ("Forkyard.app/Contents/MacOS/forkyard", true),
            ("unrelated.app/Contents/file", false),
        ] {
            let mut zip = zip::ZipWriter::new(tempfile::tempfile()?);
            let options = zip::write::SimpleFileOptions::default();
            if symlink {
                zip.add_symlink(name, "../../outside", options)?;
            } else {
                zip.start_file(name, options)?;
                zip.write_all(b"data")?;
            }
            let file = zip.finish()?;
            assert!(extract(file, folder.path()).is_err(), "{name}");
        }
        assert_eq!(folder.path().read_dir()?.count(), 0);
        Ok(())
    }

    #[test]
    fn contents_can_be_swapped_and_rolled_back_without_moving_bundle() -> Result<()> {
        let folder = tempfile::tempdir()?;
        let installed = folder.path().join("Installed.app");
        let staged = folder.path().join("Staged.app");
        for (bundle, version) in [(&installed, "previous"), (&staged, "new")] {
            fs::create_dir_all(bundle.join("Contents"))?;
            fs::write(bundle.join("Contents/build"), version)?;
        }
        let lock = File::open(&installed)?;
        lock.try_lock()?;
        assert!(File::open(&installed)?.try_lock().is_err());
        swap(&installed, &staged)?;
        assert_eq!(fs::read_to_string(installed.join("Contents/build"))?, "new");
        swap(&installed, &staged)?;
        assert_eq!(
            fs::read_to_string(installed.join("Contents/build"))?,
            "previous"
        );
        Ok(())
    }

    #[test]
    #[ignore = "requires an older app and a locally notarized release ZIP"]
    fn signed_update_preserves_preview_session_host() -> Result<()> {
        use forkyard_protocol::{backend::connection, host, service};
        let version = Version::parse(&std::env::var("FORKYARD_TEST_VERSION")?)?;
        let zip = File::open(std::env::var("FORKYARD_TEST_MAC_ZIP")?)?;
        let old = std::env::var("FORKYARD_TEST_OLD_APP")?;
        let stage = tempfile::tempdir()?;
        extract(zip, stage.path())?;
        let new = stage.path().join("Forkyard.app");
        let team = installed_team(&new)?;
        verify(&new, &team, &version)?;
        assert!(verify(&new, "XXXXXXXXXX", &version).is_err());
        let installed = tempfile::tempdir()?;
        let app = installed.path().join("Installed.app");
        ensure!(
            Command::new("/usr/bin/ditto")
                .arg(old)
                .arg(&app)
                .status()?
                .success(),
            "Copy fixture"
        );
        let executable = app.join(EXECUTABLE);
        let previews = dirs::data_local_dir().unwrap().join("Forkyard/previews");
        fs::create_dir_all(&previews)?;
        let name = format!(
            "ai.forkyard.preview.p{}",
            &uuid::Uuid::new_v4().simple().to_string()[..16]
        );
        let workspace = tempfile::Builder::new()
            .prefix(&name)
            .rand_bytes(0)
            .tempdir_in(previews)?;
        let root = workspace.path();
        assert!(crate::preview::is_preview_workspace(root));
        let viewer = service::preview_viewer(root)?;
        let backend = connection::ensure_running(root, &executable, "Forkyard Preview")?;
        let instance = host::Client::read(root)?.instance();
        let package = Package {
            version,
            app: app.clone(),
            stage,
            team,
        };
        assert_eq!(package.replace(root)?, app);
        assert_ne!(connection::read_endpoint(root)?.instance, backend.instance);
        assert_eq!(host::Client::read(root)?.instance(), instance);
        drop(viewer);
        // Preview services exit on their own after the last viewer disconnects.
        let deadline = std::time::Instant::now() + Duration::from_secs(50);
        while root.join("session-host/endpoint.json").exists()
            || root.join("backend/endpoint.json").exists()
        {
            ensure!(
                std::time::Instant::now() < deadline,
                "Preview still running"
            );
            std::thread::sleep(Duration::from_millis(250));
        }
        Ok(())
    }
}
