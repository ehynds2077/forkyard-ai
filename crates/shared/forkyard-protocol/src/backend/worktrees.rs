//! Forkyard's worktrees as the Worktrees settings page and the deletion dialogs
//! show them.
use forkyard_git::worktree_cleanup as git;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Entry {
    pub repository: PathBuf,
    pub path: PathBuf,
    pub project: String,
    pub session: Option<String>,
    pub branch: String,
    pub archived: bool,
    pub orphaned: bool,
    pub blocked: Option<String>,
    #[serde(default)]
    pub ignored_paths: Vec<String>,
    #[serde(default)]
    pub inspection_pending: bool,
    #[serde(default)]
    pub preview: bool,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Inventory {
    pub entries: Vec<Entry>,
    pub errors: Vec<String>,
    pub busy: bool,
    pub message: Option<String>,
    /// The worktrees being removed and those waiting their turn. An older
    /// backend leaves this out and says only that it is `busy`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub removing: Option<Vec<PathBuf>>,
}

/// A worktree as its [`Entry`] names it: its path and the repository that
/// registers it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeRef {
    pub repository: PathBuf,
    pub path: PathBuf,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct DeletionPreview {
    pub repository: PathBuf,
    pub path: PathBuf,
    pub disposition: WorktreeDisposition,
}

#[derive(Debug, Serialize, Deserialize)]
pub enum WorktreeDisposition {
    /// Listing local files is best effort. Consent covers everything in this checkout.
    Remove(Result<git::LocalFiles, String>),
    Keep(String),
    AlreadyRemoved,
}
