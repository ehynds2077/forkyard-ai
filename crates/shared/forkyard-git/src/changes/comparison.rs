use super::comparison_base;
use crate::{git, ref_commit};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Clone, Debug, Default, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Comparison {
    #[default]
    Session,
    Unstaged,
    Branches {
        base: String,
        head: String,
    },
}

#[derive(Debug, Serialize, Deserialize)]
pub struct BranchRefs {
    pub names: Vec<String>,
    pub current: Option<String>,
}

impl BranchRefs {
    /// Keep full ref names so local and remote branches can be selected independently.
    pub fn read(path: &Path) -> Result<Self> {
        let output = git(
            path,
            [
                "for-each-ref",
                "--format=%(refname)%09%(symref)%09%(HEAD)",
                "refs/heads/",
                "refs/remotes/",
            ],
        )?;
        let mut names = Vec::new();
        let mut current = None;
        for line in output.lines() {
            let mut fields = line.split('\t');
            let name = fields.next().unwrap_or_default();
            if fields.next() != Some("") {
                continue;
            }
            if fields.next() == Some("*") {
                current = Some(name.to_owned());
            }
            names.push(name.to_owned());
        }
        Ok(Self { names, current })
    }
}

fn branch_tip(path: &Path, name: &str) -> Result<String> {
    if name == "HEAD" {
        return ref_commit(path, "HEAD")?.context("The current checkout has no commits yet");
    }
    ensure!(
        name.starts_with("refs/heads/") || name.starts_with("refs/remotes/"),
        "Choose a local or remote branch"
    );
    // show-ref --verify accepts exact refs, never revision expressions.
    Ok(git(path, ["show-ref", "--verify", "--hash", "--", name])
        .with_context(|| {
            format!("Branch {name} is unavailable. Refresh or choose another branch.")
        })?
        .trim()
        .to_owned())
}

pub(super) struct DiffRange {
    pub revisions: Vec<String>,
    pub working_tree: bool,
}

impl DiffRange {
    pub fn resolve(
        path: &Path,
        session_base: Option<&str>,
        comparison: &Comparison,
    ) -> Result<Self> {
        let revisions = match comparison {
            Comparison::Session => vec![comparison_base(path, session_base)?],
            Comparison::Unstaged => vec![],
            Comparison::Branches { base, head } => {
                let base = branch_tip(path, base)?;
                let head = branch_tip(path, head)?;
                let ancestor = git(path, ["merge-base", &base, &head])
                    .context("These branches have no common ancestor")?;
                vec![ancestor.trim().to_owned(), head]
            }
        };
        Ok(Self {
            revisions,
            working_tree: !matches!(comparison, Comparison::Branches { .. }),
        })
    }

    /// Inventory and per-file requests must describe the same revision pair.
    pub fn key(&self) -> String {
        if self.revisions.is_empty() {
            "index".into()
        } else {
            self.revisions.join("..")
        }
    }
}
