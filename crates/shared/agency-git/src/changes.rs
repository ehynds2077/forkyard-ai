//! File inventories and on-demand unified patches for session, index and branch comparisons.
mod comparison;
use crate::{git, git_command, git_output, ref_commit};
use anyhow::{Context, Result, ensure};
use comparison::DiffRange;
pub use comparison::{BranchRefs, Comparison};
use serde::{Deserialize, Serialize};
use std::{
    borrow::Cow,
    collections::BTreeMap,
    ffi::OsStr,
    io::Read,
    path::{Component, Path, PathBuf},
    process::Stdio,
};

/// Preserve Git's exact path bytes for pathspecs, including non-UTF-8 names on Unix.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
pub struct FilePath(pub Vec<u8>);

impl FilePath {
    pub fn label(&self) -> Cow<'_, str> {
        String::from_utf8_lossy(&self.0)
    }

    fn relative(&self) -> Result<&Path> {
        #[cfg(unix)]
        let path = {
            use std::os::unix::ffi::OsStrExt;
            Path::new(OsStr::from_bytes(&self.0))
        };
        #[cfg(not(unix))]
        let path = Path::new(std::str::from_utf8(&self.0)?);
        ensure!(
            !self.0.is_empty() && path.components().all(|c| matches!(c, Component::Normal(_))),
            "Invalid repository file path"
        );
        Ok(path)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ChangedFile {
    pub path: FilePath,
    pub previous: Option<FilePath>,
    /// Git's raw status letter; '?' is a non-ignored, untracked path.
    pub status: char,
    /// Added and deleted lines. Binary and untracked paths have no numstat.
    pub counts: Option<(u64, u64)>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Changes {
    pub base: String,
    pub files: Vec<ChangedFile>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PatchRequest {
    pub base: String,
    pub file: ChangedFile,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Patch {
    pub text: String,
    pub notice: Option<String>,
}

fn root(path: &Path) -> Result<PathBuf> {
    Ok(PathBuf::from(
        git(path, ["rev-parse", "--show-toplevel"])?.trim_end_matches(['\r', '\n']),
    ))
}

fn comparison_base(path: &Path, base: Option<&str>) -> Result<String> {
    if let Some(commit) = ref_commit(path, base.unwrap_or("HEAD"))? {
        return Ok(commit);
    }
    ensure!(base.is_none(), "The session's base commit is unavailable");
    // On an unborn branch, compare staged and working files to the empty tree.
    Ok(git(path, ["hash-object", "-t", "tree", "--stdin"])?
        .trim()
        .to_owned())
}

pub(super) fn untracked_files(path: &Path) -> Result<Vec<FilePath>> {
    let output = git_output(
        path,
        [
            "ls-files",
            "--full-name",
            "-z",
            "--others",
            "--exclude-standard",
        ],
    )?;
    ensure!(
        output.status.success(),
        "Git: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(output
        .stdout
        .split(|b| *b == 0)
        .filter(|name| !name.is_empty())
        .map(|name| FilePath(name.to_vec()))
        .collect())
}

pub fn inventory(path: &Path, base: Option<&str>) -> Result<Changes> {
    inventory_for(path, base, &Comparison::Session)
}

pub fn inventory_for(path: &Path, base: Option<&str>, comparison: &Comparison) -> Result<Changes> {
    let repository = root(path)?;
    let range = DiffRange::resolve(&repository, base, comparison)?;
    let raw = git_output(
        &repository,
        [
            "diff",
            "--raw",
            "--numstat",
            "-z",
            "--find-renames",
            "--no-ext-diff",
            "--no-textconv",
            "--ignore-submodules=none",
        ]
        .into_iter()
        .chain(range.revisions.iter().map(String::as_str))
        .chain(["--"]),
    )?;
    ensure!(
        raw.status.success(),
        "Git: {}",
        String::from_utf8_lossy(&raw.stderr).trim()
    );
    let mut files = parse_inventory(&raw.stdout)?;
    if range.working_tree {
        for path in untracked_files(path)? {
            // A staged deletion followed by a new untracked file at the same path
            // has two distinct changes, both of which remain reviewable.
            files.push(ChangedFile {
                path,
                previous: None,
                status: '?',
                counts: None,
            });
        }
    }
    // Keep root files together, then each directory's files together in both
    // the navigator and the patch list.
    fn directory(path: &FilePath) -> &[u8] {
        path.0.rsplitn(2, |b| *b == b'/').nth(1).unwrap_or_default()
    }
    files.sort_by(|a, b| {
        directory(&a.path)
            .cmp(directory(&b.path))
            .then(a.path.cmp(&b.path))
            .then(a.status.cmp(&b.status))
    });
    Ok(Changes {
        base: range.key(),
        files,
    })
}

fn parse_inventory(bytes: &[u8]) -> Result<Vec<ChangedFile>> {
    let mut records = bytes
        .split(|b| *b == 0)
        .filter(|field| !field.is_empty())
        .peekable();
    let mut files = BTreeMap::new();
    while records.peek().is_some_and(|r| r.starts_with(b":")) {
        let header = std::str::from_utf8(records.next().unwrap())?;
        let status = header
            .split_ascii_whitespace()
            .last()
            .and_then(|s| s.chars().next())
            .context("Missing Git file status")?;
        let first = FilePath(records.next().context("Missing Git path")?.to_vec());
        let (path, previous) = if matches!(status, 'R' | 'C') {
            (
                FilePath(
                    records
                        .next()
                        .context("Missing Git rename destination")?
                        .to_vec(),
                ),
                Some(first),
            )
        } else {
            (first, None)
        };
        // An unmerged index entry may also have a second ordinary modification record.
        files.entry(path.clone()).or_insert(ChangedFile {
            path,
            previous,
            status,
            counts: None,
        });
    }
    while let Some(record) = records.next() {
        let mut fields = record.splitn(3, |b| *b == b'\t');
        let plus = fields.next().context("Missing Git additions")?;
        let minus = fields.next().context("Missing Git deletions")?;
        let mut path = fields.next().context("Missing Git numstat path")?;
        if path.is_empty() {
            records.next().context("Missing numstat rename source")?;
            path = records
                .next()
                .context("Missing numstat rename destination")?;
        }
        if plus != b"-" && minus != b"-" {
            let file = files
                .get_mut(&FilePath(path.to_vec()))
                .context("Unmatched Git numstat")?;
            if file.status == 'U' {
                continue;
            }
            file.counts = Some((
                std::str::from_utf8(plus)?.parse()?,
                std::str::from_utf8(minus)?.parse()?,
            ));
        }
    }
    Ok(files.into_values().collect())
}

pub fn file_patch(path: &Path, base: Option<&str>, request: &PatchRequest) -> Result<Patch> {
    patch_for_comparison(path, base, &Comparison::Session, request)
}

pub fn patch_for_comparison(
    path: &Path,
    base: Option<&str>,
    comparison: &Comparison,
    request: &PatchRequest,
) -> Result<Patch> {
    let repository = root(path)?;
    let range = DiffRange::resolve(&repository, base, comparison)?;
    ensure!(
        range.key() == request.base,
        "The comparison changed. Refresh Changes."
    );
    let file = &request.file;
    let name = file.path.relative()?.as_os_str();
    let mut args: Vec<&OsStr> = [
        "--literal-pathspecs",
        "diff",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        "--no-relative",
        "--submodule=short",
        "--unified=3",
        "--line-prefix=",
        "--output-indicator-new=+",
        "--output-indicator-old=-",
        "--output-indicator-context= ",
    ]
    .into_iter()
    .map(OsStr::new)
    .collect();
    let untracked = file.status == '?';
    let worktree_path;
    if untracked {
        ensure!(
            range.working_tree,
            "Untracked files are outside this branch comparison"
        );
        // Only display paths Git still reports as untracked in this session folder.
        let canonical = path.canonicalize()?;
        let full = repository.join(name);
        ensure!(
            full.parent()
                .context("Invalid file path")?
                .canonicalize()?
                .starts_with(canonical),
            "File is outside this session folder"
        );
        let listed = git_output(
            &repository,
            [
                "--literal-pathspecs",
                "ls-files",
                "-z",
                "--others",
                "--exclude-standard",
                "--",
            ]
            .into_iter()
            .map(OsStr::new)
            .chain([name]),
        )?;
        ensure!(
            listed.status.success() && listed.stdout.split(|b| *b == 0).any(|p| p == file.path.0),
            "This file is no longer untracked. Refresh Changes."
        );
        let meta = std::fs::symlink_metadata(&full)?;
        if !meta.is_file() && !meta.is_symlink() {
            return Ok(Patch {
                text: String::new(),
                notice: Some("This entry has no file contents to preview.".into()),
            });
        }
        // In no-index mode a bare "-" means stdin even after "--".
        worktree_path = Path::new(".").join(name);
        args.extend(["--no-index", "--", "/dev/null"].map(OsStr::new));
        args.push(worktree_path.as_os_str());
    } else {
        args.extend(["--find-renames", "--ignore-submodules=none"].map(OsStr::new));
        if file.status == 'U' && comparison == &Comparison::Unstaged {
            args.push(OsStr::new("--ours"));
        }
        args.extend(range.revisions.iter().map(OsStr::new));
        args.push(OsStr::new("--"));
        if let Some(previous) = &file.previous {
            args.push(previous.relative()?.as_os_str());
        }
        args.push(name);
    }
    read_patch(&repository, args, untracked)
}

fn read_patch(repository: &Path, args: Vec<&OsStr>, untracked: bool) -> Result<Patch> {
    const LIMIT: usize = 1024 * 1024;
    let mut child = git_command(repository)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut stdout = child
        .stdout
        .take()
        .context("Missing Git patch stream")?
        .take((LIMIT + 1) as u64);
    // Drain stderr concurrently. Dropping the limited stdout reader closes the
    // pipe, so a generated patch cannot fill the backend or the RPC frame.
    let (mut bytes, output) = std::thread::scope(|scope| -> Result<_> {
        let reader = scope.spawn(move || -> std::io::Result<_> {
            let mut bytes = Vec::new();
            stdout.read_to_end(&mut bytes)?;
            Ok(bytes)
        });
        let output = child.wait_with_output()?;
        Ok((
            reader
                .join()
                .map_err(|_| anyhow::anyhow!("Git patch reader stopped"))??,
            output,
        ))
    })?;
    let truncated = bytes.len() > LIMIT;
    ensure!(
        truncated || output.status.success() || (untracked && output.status.code() == Some(1)),
        "Git: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    if truncated {
        bytes.truncate(
            bytes[..LIMIT]
                .iter()
                .rposition(|b| *b == b'\n')
                .map_or(0, |i| i + 1),
        );
    }
    Ok(Patch {
        text: String::from_utf8_lossy(&bytes).into_owned(),
        notice: truncated.then(|| "Preview limited to 1 MiB.".into()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn fixture() -> tempfile::TempDir {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        git(root, ["init", "-b", "main"]).unwrap();
        git(root, ["config", "user.email", "test@example.invalid"]).unwrap();
        git(root, ["config", "user.name", "Test"]).unwrap();
        git(root, ["config", "commit.gpgsign", "false"]).unwrap();
        directory
    }

    fn patch_for(root: &Path, base: Option<&str>, list: &Changes, name: &str) -> Patch {
        let file = list
            .files
            .iter()
            .find(|f| f.path.label() == name)
            .unwrap()
            .clone();
        file_patch(
            root,
            base,
            &PatchRequest {
                base: list.base.clone(),
                file,
            },
        )
        .unwrap()
    }

    #[test]
    fn indexes_and_reads_committed_staged_working_and_untracked_files() {
        let fixture = fixture();
        let root = fixture.path();
        fs::write(root.join("old name"), "renamed content\n").unwrap();
        fs::write(root.join("edited"), "before\n").unwrap();
        fs::write(root.join("deleted"), "gone\n").unwrap();
        git(root, ["add", "."]).unwrap();
        git(root, ["commit", "-m", "base"]).unwrap();
        let base = git(root, ["rev-parse", "HEAD"]).unwrap();
        let base = Some(base.trim());
        git(root, ["mv", "old name", "new name"]).unwrap();
        git(root, ["commit", "-m", "rename"]).unwrap();
        fs::write(root.join("edited"), "after\nextra\n").unwrap();
        fs::remove_file(root.join("deleted")).unwrap();
        fs::write(root.join("binary"), b"\0data").unwrap();
        git(root, ["add", "binary"]).unwrap();
        fs::write(root.join("new [draft]"), "hello\n").unwrap();
        let list = inventory(root, base).unwrap();
        assert_eq!(list.files.len(), 5);
        let rename = list.files.iter().find(|f| f.status == 'R').unwrap();
        assert_eq!(rename.previous.as_ref().unwrap().label(), "old name");
        assert!(
            patch_for(root, base, &list, "new name")
                .text
                .contains("rename to new name")
        );
        assert_eq!(
            list.files
                .iter()
                .find(|f| f.path.label() == "edited")
                .unwrap()
                .counts,
            Some((2, 1))
        );
        assert!(
            patch_for(root, base, &list, "deleted")
                .text
                .contains("-gone")
        );
        assert!(
            patch_for(root, base, &list, "binary")
                .text
                .contains("Binary files")
        );
        assert!(
            patch_for(root, base, &list, "new [draft]")
                .text
                .contains("+hello")
        );
        assert!(
            !inventory(root, None)
                .unwrap()
                .files
                .iter()
                .any(|f| f.status == 'R')
        );
    }

    #[test]
    fn branch_review_uses_the_merge_base_and_pins_both_sides_of_its_patch() {
        let dir = fixture();
        let path = dir.path();
        fs::write(path.join("shared"), "initial\n").unwrap();
        git(path, ["add", "."]).unwrap();
        git(path, ["commit", "-m", "common ancestor"]).unwrap();
        git(path, ["branch", "topic"]).unwrap();
        fs::write(path.join("main only"), "upstream\n").unwrap();
        git(path, ["add", "."]).unwrap();
        git(path, ["commit", "-m", "base advanced"]).unwrap();
        git(path, ["switch", "topic"]).unwrap();
        fs::write(path.join("shared"), "from topic\n").unwrap();
        git(path, ["commit", "-am", "topic advanced"]).unwrap();
        git(path, ["update-ref", "refs/remotes/origin/topic", "HEAD"]).unwrap();
        git(path, ["switch", "main"]).unwrap();
        fs::write(path.join("shared"), "working changes\n").unwrap();
        fs::write(path.join("untracked"), "new\n").unwrap();
        let refs = BranchRefs::read(path).unwrap();
        assert_eq!(refs.current.as_deref(), Some("refs/heads/main"));
        assert!(refs.names.iter().any(|r| r == "refs/remotes/origin/topic"));
        let comparison = Comparison::Branches {
            base: "refs/heads/main".into(),
            head: "refs/remotes/origin/topic".into(),
        };
        let list = inventory_for(path, None, &comparison).unwrap();
        assert_eq!(list.files.len(), 1);
        assert_eq!(list.files[0].path.label(), "shared");
        let request = PatchRequest {
            base: list.base,
            file: list.files[0].clone(),
        };
        let patch = patch_for_comparison(path, None, &comparison, &request).unwrap();
        assert!(patch.text.contains("-initial\n+from topic"));
        assert!(!patch.text.contains("working changes"));
        git(path, ["update-ref", "refs/remotes/origin/topic", "HEAD"]).unwrap();
        assert!(patch_for_comparison(path, None, &comparison, &request).is_err());
        assert!(
            inventory_for(path, None, &comparison)
                .unwrap()
                .files
                .is_empty()
        );
    }

    #[test]
    fn unstaged_uses_the_index_including_partially_staged_files_and_untracked_files() {
        let dir = fixture();
        let path = dir.path();
        fs::write(path.join("partial"), "original\n").unwrap();
        git(path, ["add", "."]).unwrap();
        git(path, ["commit", "-m", "initial"]).unwrap();
        fs::write(path.join("partial"), "staged text\n").unwrap();
        fs::write(path.join("staged only"), "").unwrap();
        git(path, ["add", "."]).unwrap();
        fs::write(path.join("partial"), "on disk\n").unwrap();
        fs::write(path.join("new"), "untracked\n").unwrap();
        let list = inventory_for(path, None, &Comparison::Unstaged).unwrap();
        assert_eq!(
            list.files
                .iter()
                .map(|f| f.path.label())
                .collect::<Vec<_>>(),
            ["new", "partial"]
        );
        for (file, expected) in list
            .files
            .into_iter()
            .zip(["+untracked", "-staged text\n+on disk"])
        {
            let patch = patch_for_comparison(
                path,
                None,
                &Comparison::Unstaged,
                &PatchRequest {
                    base: list.base.clone(),
                    file,
                },
            )
            .unwrap();
            assert!(patch.text.contains(expected));
        }
        git(path, ["add", "."]).unwrap();
        assert!(
            inventory_for(path, None, &Comparison::Unstaged)
                .unwrap()
                .files
                .is_empty()
        );
        assert_eq!(inventory(path, None).unwrap().files.len(), 3);
    }

    #[test]
    fn a_large_file_doesnt_hide_other_patches() {
        let fixture = fixture();
        let root = fixture.path();
        fs::write(root.join("large"), "whole line\n".repeat(110_000)).unwrap();
        fs::write(root.join("-"), "literal dash\n").unwrap();
        let list = inventory(root, None).unwrap();
        let large = patch_for(root, None, &list, "large");
        assert!(large.notice.is_some());
        assert!(large.text.len() <= 1024 * 1024);
        assert!(large.text.ends_with("+whole line\n"));
        assert!(
            patch_for(root, None, &list, "-")
                .text
                .contains("+literal dash")
        );
    }

    #[test]
    fn unborn_and_subfolder_sessions_preview_only_their_untracked_files() {
        let fixture = fixture();
        let root = fixture.path();
        let sub = root.join("source");
        fs::create_dir(&sub).unwrap();
        fs::write(root.join("outside"), "other").unwrap();
        fs::write(sub.join("-draft"), "line\n").unwrap();
        let list = inventory(&sub, None).unwrap();
        assert_eq!(list.files.len(), 1);
        assert!(
            patch_for(&sub, None, &list, "source/-draft")
                .text
                .contains("+line")
        );
        let mut file = list.files[0].clone();
        file.path = FilePath(b"outside".to_vec());
        assert!(
            file_patch(
                &sub,
                None,
                &PatchRequest {
                    base: list.base.clone(),
                    file
                }
            )
            .is_err()
        );
        git(root, ["add", "source"]).unwrap();
        assert!(
            file_patch(
                &sub,
                None,
                &PatchRequest {
                    base: list.base,
                    file: list.files[0].clone()
                }
            )
            .is_err()
        );
        git(root, ["commit", "-m", "first"]).unwrap();
        assert!(inventory(&sub, None).unwrap().files.is_empty());
    }
}
