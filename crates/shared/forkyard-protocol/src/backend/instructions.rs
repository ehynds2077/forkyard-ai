//! The standing text agents are given, as Settings shows and edits it.
use super::guide;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Everything the Instructions settings page shows.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Instructions {
    /// How the user likes agents to work.
    pub yours: Vec<Editable>,
    /// What Forkyard says about its own tools and limits.
    pub forkyard: Vec<Editable>,
    /// Pages agents read when they need them, with `forkyard guide`. The user
    /// can edit these and add their own.
    pub guide: Vec<guide::Page>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Editable {
    pub id: String,
    pub title: String,
    /// Which sessions receive it.
    pub when: String,
    pub text: String,
    pub default: String,
    /// The saved edit, if the user has made one.
    pub file: Option<PathBuf>,
    /// Forkyard's default has changed since the user made their edit.
    pub default_changed: bool,
}
