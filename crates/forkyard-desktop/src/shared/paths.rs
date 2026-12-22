//! Where Forkyard keeps its data.
use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

/// The workspace of this app: a Preview has its own.
pub fn data_root() -> Result<PathBuf> {
    if let Some(profile) = crate::preview::preview_profile()? {
        return Ok(profile.data_root);
    }
    if let Some(path) = std::env::var_os("FORKYARD_DATA_DIR") {
        return Ok(std::path::absolute(PathBuf::from(path))?);
    }
    Ok(installed()?.join("Forkyard"))
}

/// The folder that holds the installed app's workspace.
fn installed() -> Result<PathBuf> {
    Ok(std::path::absolute(
        dirs::data_local_dir().context("Cannot locate Forkyard's data directory")?,
    )?)
}

/// Before the installed app's workspace is first opened, takes over the data
/// of an install from before the app was renamed. Any other workspace, such as
/// a Preview's, is left alone.
pub fn adopt_previous_install(root: &Path) -> Result<()> {
    let folder = installed()?;
    let installed = folder.join("Forkyard");
    let root = std::path::absolute(root)?;
    // The backend is handed its folder with every link in it followed.
    let same = root == installed
        || matches!((root.canonicalize(), installed.canonicalize()), (Ok(a), Ok(b)) if a == b);
    if same {
        forkyard_core::previous_install::adopt(
            &folder.join(forkyard_core::previous_install::NAME),
            &installed,
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_installed_apps_folder_takes_over_an_earlier_install() {
        let directory = tempfile::tempdir().unwrap();
        let earlier = directory.path().join(forkyard_core::previous_install::NAME);
        let root = directory.path().join("Forkyard");
        std::fs::create_dir_all(&earlier).unwrap();
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(earlier.join("workspace.json"), "{}").unwrap();
        // A Preview's folder, or one named on the command line, is not it.
        adopt_previous_install(&root).unwrap();
        assert!(earlier.join("workspace.json").is_file());
        assert!(!root.join("workspace.json").exists());
    }
}
