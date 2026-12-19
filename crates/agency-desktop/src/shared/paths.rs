//! Where Agency keeps its data.
use anyhow::{Context, Result};
use std::path::PathBuf;

/// The workspace of this app: a Preview has its own.
pub fn data_root() -> Result<PathBuf> {
    if let Some(profile) = crate::preview::preview_profile()? {
        return Ok(profile.data_root);
    }
    std::path::absolute(match std::env::var_os("AGENCY_DATA_DIR") {
        Some(path) => PathBuf::from(path),
        None => dirs::data_local_dir()
            .context("Cannot locate Agency's data directory")?
            .join("Agency"),
    })
    .map_err(Into::into)
}
