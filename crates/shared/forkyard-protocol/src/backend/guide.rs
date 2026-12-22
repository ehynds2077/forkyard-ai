//! The pages agents read with `forkyard guide`.
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Content {
    /// When the page is worth reading, in one sentence.
    pub summary: String,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Page {
    /// What an agent passes to `forkyard guide`.
    pub name: String,
    pub content: Content,
    /// Forkyard's own version, which a page the user added does not have.
    pub default: Option<Content>,
    /// The saved edit, if the user has made one.
    pub file: Option<PathBuf>,
    /// Forkyard's version has changed since the user made their edit.
    pub default_changed: bool,
}
