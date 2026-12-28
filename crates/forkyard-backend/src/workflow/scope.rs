//! File broker for one-shot workers. A worker sees a bounded snapshot and
//! proposes replacements. The controller verifies the entire batch before
//! publishing any file. No paths or provider output are shell fragments.
use super::*;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Write,
    path::{Path, PathBuf},
};

#[derive(Default)]
pub(super) struct Snapshot {
    pub files: BTreeMap<String, String>,
    pub root: PathBuf,
}

fn path(root: &Path, relative: &str) -> Result<PathBuf> {
    ensure!(safe_path(relative), "Invalid file path");
    let mut value = root.to_owned();
    for part in relative.split('/') {
        value.push(part);
        match fs::symlink_metadata(&value) {
            Ok(m) => ensure!(
                !m.is_symlink() && (m.is_file() || m.is_dir()),
                "Refusing special file or link {relative}"
            ),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(value)
}
impl Snapshot {
    pub fn read(root: &Path, o: &Options) -> Result<Self> {
        let root = root.canonicalize()?;
        let roots: Vec<_> = paths(&o.read).chain(paths(&o.write)).collect();
        ensure!(!roots.is_empty(), "Select files for this step");
        for scope in &roots {
            path(&root, scope)?;
        }
        let output = Command::new("git")
            .current_dir(&root)
            .args([
                "--literal-pathspecs",
                "ls-files",
                "-z",
                "--cached",
                "--others",
                "--exclude-standard",
                "--",
            ])
            .args(&roots)
            .output()?;
        ensure!(
            output.status.success(),
            "Could not enumerate selected files"
        );
        let mut files = BTreeMap::new();
        let mut size = 0;
        for rel in String::from_utf8(output.stdout)?
            .split('\0')
            .filter(|p| !p.is_empty())
        {
            ensure!(
                roots.iter().any(|d| contains_path(d, rel)),
                "Unexpected file {rel}"
            );
            let file = path(&root, rel)?;
            if !file.exists() {
                continue;
            }
            ensure!(
                file.is_file(),
                "Select ordinary files within the primary checkout"
            );
            size += file.metadata()?.len();
            ensure!(
                size <= 256 * 1024 && files.len() < 128,
                "Select fewer files (128 text files, 256 KiB maximum)"
            );
            let data = fs::read_to_string(file)
                .with_context(|| format!("Expected UTF-8 text in {rel}"))?;
            ensure!(
                !data.contains('\0'),
                "Remove binary file {rel} from the scope"
            );
            files.insert(rel.to_owned(), data);
        }
        ensure!(
            !files.is_empty() || o.mode == Mode::Scoped,
            "The selected read paths contain no files"
        );
        Ok(Self { root, files })
    }

    pub fn publish(&self, o: &Options, edits: &Value) -> Result<Vec<String>> {
        let array = edits.as_array().context("Expected file edits")?;
        ensure!(
            array.len() <= 64 && edits.to_string().len() <= 512 * 1024,
            "Too many changes for a single step"
        );
        let mut seen = BTreeSet::new();
        let mut batch = vec![];
        for item in array {
            let rel = item["path"].as_str().context("Missing edit path")?;
            let data = item["content"].as_str().context("Missing file content")?;
            ensure!(
                !data.contains('\0') && paths(&o.write).any(|d| contains_path(d, rel)),
                "Outside the write scope — {rel}"
            );
            let file = path(&self.root, rel)?;
            ensure!(
                seen.insert(rel.to_ascii_lowercase()),
                "Duplicate edit {rel}"
            );
            let prior = self.files.get(rel);
            if prior.is_some_and(|s| s == data) {
                continue;
            }
            if let Some(old) = prior {
                ensure!(
                    fs::read_to_string(&file)? == *old,
                    "{rel} changed since the worker started. Retry from a fresh snapshot."
                );
            } else {
                ensure!(
                    !file.try_exists()?,
                    "Refusing to replace an unread file — {rel}"
                );
            }
            batch.push((rel, file, data, prior));
        }
        let mut prepared = Vec::new();
        for (rel, file, data, prior) in &batch {
            let parent = file.parent().context("Missing output directory")?;
            fs::create_dir_all(parent)?;
            ensure!(
                parent.canonicalize()?.starts_with(&self.root),
                "Invalid output folder"
            );
            let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
            tmp.write_all(data.as_bytes())?;
            if prior.is_some() {
                tmp.as_file()
                    .set_permissions(fs::metadata(file)?.permissions())?;
            }
            prepared.push((rel, file, tmp, prior));
        }
        let mut changed = vec![];
        for (rel, file, tmp, prior) in prepared {
            path(&self.root, rel)?;
            if let Some(old) = prior {
                ensure!(
                    fs::read_to_string(file)? == **old,
                    "Concurrent change to {rel}"
                );
                tmp.persist(file)?;
            } else {
                tmp.persist_noclobber(file)?;
            }
            changed.push((*rel).to_owned());
        }
        Ok(changed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn validates_the_whole_batch_and_refuses_stale_or_outside_writes() {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join("a"), "before").unwrap();
        let snapshot = Snapshot {
            root: d.path().canonicalize().unwrap(),
            files: BTreeMap::from([("a".into(), "before".into())]),
        };
        let o = Options {
            write: "a, new/**".into(),
            ..Default::default()
        };
        for bad in [
            "outside",
            "new/../bad",
            "new/.git/config",
            "new/.env",
            "A",
            "new//x",
        ] {
            assert!(
                snapshot
                    .publish(
                        &o,
                        &json!([{"path":"a","content":"after"},{"path":bad,"content":"x"}])
                    )
                    .is_err()
            );
            assert_eq!(fs::read_to_string(d.path().join("a")).unwrap(), "before");
        }
        let edits = json!([{"path":"a","content":"after"},{"path":"new/test","content":"ok"}]);
        assert_eq!(snapshot.publish(&o, &edits).unwrap(), ["a", "new/test"]);
        assert!(snapshot.publish(&o, &edits).is_err());
    }
    #[cfg(unix)]
    #[test]
    fn refuses_symlinked_ancestors() {
        let dir = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(std::env::temp_dir(), dir.path().join("alias")).unwrap();
        assert!(path(dir.path(), "alias/file").is_err());
    }
}
