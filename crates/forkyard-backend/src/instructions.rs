//! The standing text agents are given, which the user can edit in Settings:
//! their own instructions for how agents should work, and the text Forkyard
//! sends about its own tools and limits. `guide` holds the pages agents read
//! on demand.
//!
//! Each text starts from a default built into Forkyard (see `prompts`). An edit
//! is saved as Markdown under `instructions/` in the data folder, so any
//! editor can change it too. Without a file the text follows the current
//! default.
use crate::{guide, prompts, settings::Settings};
use anyhow::{Context, Result, ensure};
use forkyard_protocol::backend::instructions::{Editable, Instructions};
use std::path::{Path, PathBuf};

const MAX_BYTES: usize = 16 * 1024;
/// Some agents receive their instructions as a command-line argument, which
/// Windows limits to 32 KiB including everything else on the line.
const MAX_TOTAL_BYTES: usize = 24 * 1024;

/// One text and its built-in default.
pub(crate) struct Doc {
    /// Names the text in commands, and its file under `instructions/`.
    pub id: &'static str,
    pub title: &'static str,
    /// Which sessions receive it, for Settings.
    pub when: &'static str,
    pub default: &'static str,
    /// Forkyard cannot work without some text here.
    pub required: bool,
}

impl Doc {
    fn file(&self, data_root: &Path) -> PathBuf {
        data_root
            .join("instructions")
            .join(format!("{}.md", self.id))
    }

    fn edited(&self, data_root: &Path) -> Result<Option<String>> {
        let file = self.file(data_root);
        let text = match std::fs::read_to_string(&file) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error).with_context(|| format!("Read {}", file.display())),
        };
        normalize(&text)
            .and_then(|text| {
                ensure!(!self.required || !text.is_empty(), "It is empty");
                Ok(Some(text))
            })
            .with_context(|| format!("Read {}", file.display()))
    }

    /// The text to give an agent. An unreadable edit is an error: using the
    /// default instead would silently drop rules the user relies on.
    pub(crate) fn text(&self, data_root: &Path) -> Result<String> {
        Ok(self
            .edited(data_root)?
            .unwrap_or_else(|| self.default.into()))
    }

    fn load(&self, data_root: &Path, settings: &Settings) -> Result<Editable> {
        let edited = self.edited(data_root)?;
        Ok(Editable {
            id: self.id.into(),
            title: self.title.into(),
            when: self.when.into(),
            file: edited.is_some().then(|| self.file(data_root)),
            default_changed: edited.as_deref().is_some_and(|text| text != self.default)
                && settings
                    .edited_instruction_defaults
                    .get(self.id)
                    .is_some_and(|previous| previous != self.default),
            text: edited.unwrap_or_else(|| self.default.into()),
            default: self.default.into(),
        })
    }

    /// Save `text`, or return to following Forkyard's default when it matches.
    /// `previous` is the text the user was editing, so a change made meanwhile
    /// in another window or editor is never overwritten.
    pub(crate) fn save(
        &self,
        data_root: &Path,
        settings: &mut Settings,
        previous: &str,
        text: &str,
    ) -> Result<Editable> {
        let text = normalize(text)?;
        ensure!(
            !self.required || !text.is_empty(),
            "Forkyard needs some text for {}. Reset it to the default instead of clearing it",
            self.title
        );
        ensure!(
            self.text(data_root)? == previous,
            "{} was changed somewhere else. Copy your edit, then reopen Settings to see the new text",
            self.title
        );
        let mut total = text.len();
        for other in prompts::all().filter(|other| other.id != self.id) {
            total += other.text(data_root)?.len();
        }
        ensure!(
            total <= MAX_TOTAL_BYTES,
            "Together, the instructions are limited to {} KB. Move detail into a guide page",
            MAX_TOTAL_BYTES / 1024
        );
        let file = self.file(data_root);
        let defaults = &mut settings.edited_instruction_defaults;
        if text == self.default {
            match std::fs::remove_file(&file) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                    return Err(error).with_context(|| format!("Remove {}", file.display()));
                }
                _ => {}
            }
            defaults.remove(self.id);
        } else {
            let folder = file.parent().context("Instructions have no folder")?;
            std::fs::create_dir_all(folder)
                .with_context(|| format!("Create {}", folder.display()))?;
            crate::settings::replace_file(&file, format!("{text}\n").as_bytes())?;
            defaults.insert(self.id.into(), self.default.into());
        }
        self.load(data_root, settings)
    }
}

pub(crate) fn load(data_root: &Path) -> Result<Instructions> {
    let settings = Settings::load(data_root)?;
    let load = |docs: &[&Doc]| {
        docs.iter()
            .map(|doc| doc.load(data_root, &settings))
            .collect::<Result<Vec<_>>>()
    };
    Ok(Instructions {
        yours: load(&prompts::YOURS)?,
        forkyard: load(&prompts::FORKYARD)?,
        guide: guide::pages(data_root)?,
    })
}

pub(crate) fn normalize(text: &str) -> Result<String> {
    let text = text.replace("\r\n", "\n").trim().to_owned();
    ensure!(
        text.len() <= MAX_BYTES,
        "Instructions are limited to {} KB",
        MAX_BYTES / 1024
    );
    ensure!(
        !text.contains('\0'),
        "Instructions contain an invalid character"
    );
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORKER: &Doc = &prompts::WORKER_PREFERENCES;

    fn save(root: &Path, doc: &Doc, previous: &str, text: &str) -> Result<Editable> {
        let mut settings = Settings::load(root)?;
        let saved = doc.save(root, &mut settings, previous, text)?;
        settings.save(root)?;
        Ok(saved)
    }

    fn worker(root: &Path) -> Editable {
        load(root).unwrap().yours.remove(0)
    }

    #[test]
    fn edits_are_markdown_files_that_exist_only_while_they_differ_from_the_default() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let original = worker(root);
        assert_eq!(original.text, original.default);
        assert_eq!(original.file, None);

        let saved = save(root, WORKER, &original.text, "- Be brief.\r\n\r\n").unwrap();
        assert_eq!(saved.text, "- Be brief.");
        assert_eq!(saved, worker(root));
        let file = saved.file.unwrap();
        assert_eq!(file, root.join("instructions/worker.md"));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "- Be brief.\n");
        // The other role keeps following its default.
        assert_eq!(
            prompts::MANAGER_PREFERENCES.text(root).unwrap(),
            prompts::MANAGER_PREFERENCES.default
        );

        // No instructions at all is a valid choice, distinct from the default.
        let cleared = save(root, WORKER, "- Be brief.", "  \n").unwrap();
        assert_eq!(cleared.text, "");
        assert!(cleared.file.is_some());

        let reset = save(root, WORKER, "", &original.default).unwrap();
        assert_eq!(reset, original);
        assert!(!file.exists());
        assert!(
            Settings::load(root)
                .unwrap()
                .edited_instruction_defaults
                .is_empty()
        );
    }

    #[test]
    fn a_changed_default_is_reported_until_the_edit_is_saved_again() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let default = worker(root).default;
        save(root, WORKER, &default, "- Mine").unwrap();
        assert!(!worker(root).default_changed);

        // As if an earlier version of Forkyard, with another default, saved it.
        let mut settings = Settings::load(root).unwrap();
        settings
            .edited_instruction_defaults
            .insert("worker".into(), "- Older default".into());
        settings.save(root).unwrap();
        assert!(worker(root).default_changed);

        save(root, WORKER, "- Mine", "- Mine").unwrap();
        assert!(!worker(root).default_changed);
    }

    #[test]
    fn saving_never_overwrites_a_change_made_elsewhere() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let default = worker(root).default;
        save(root, WORKER, &default, "- From Settings").unwrap();
        let file = root.join("instructions/worker.md");
        std::fs::write(&file, "- From another editor\n").unwrap();

        let error = save(root, WORKER, "- From Settings", "- Again").unwrap_err();
        assert!(error.to_string().contains("changed somewhere else"));
        assert_eq!(worker(root).text, "- From another editor");
    }

    #[test]
    fn unusable_instructions_are_rejected_and_never_replaced_by_the_default() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let default = worker(root).default;
        for text in ["x".repeat(MAX_BYTES + 1), "a\0b".into()] {
            assert!(save(root, WORKER, &default, &text).is_err());
        }
        assert_eq!(worker(root).file, None);

        std::fs::create_dir_all(root.join("instructions")).unwrap();
        std::fs::write(root.join("instructions/worker.md"), [0xff, 0xfe]).unwrap();
        let error = format!("{:#}", WORKER.text(root).unwrap_err());
        assert!(error.contains("worker.md"), "{error}");
    }

    #[test]
    fn forkyards_own_text_can_be_edited_within_limits() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let loaded = load(root).unwrap();
        assert_eq!(loaded.forkyard.len(), prompts::FORKYARD.len());
        let archive = loaded
            .forkyard
            .iter()
            .find(|text| text.id == "forkyard/archive-prepare")
            .unwrap();
        assert!(!archive.when.is_empty() && archive.file.is_none());

        let doc = prompts::doc("forkyard/archive-prepare").unwrap();
        let saved = save(root, doc, &archive.text, "Tidy up,\nthen finish.").unwrap();
        assert_eq!(
            saved.file,
            Some(root.join("instructions/forkyard/archive-prepare.md"))
        );
        // It is pasted into a console, where a newline would submit it early.
        assert_eq!(
            prompts::archive_prepare(root).unwrap(),
            "Tidy up, then finish."
        );
        // Archiving cannot start from nothing.
        assert!(save(root, doc, "Tidy up,\nthen finish.", " ").is_err());
        let file = saved.file.unwrap();
        std::fs::write(&file, "\n").unwrap();
        assert!(prompts::archive_prepare(root).is_err());
        std::fs::remove_file(file).unwrap();

        // Other text may be cleared, but all of it must fit on a command line.
        let named = prompts::doc("forkyard/already-named").unwrap();
        assert_eq!(save(root, named, named.default, "").unwrap().text, "");
        let big = "x".repeat(MAX_BYTES);
        save(root, WORKER, WORKER.default, &big).unwrap();
        let error = save(root, named, "", &big).unwrap_err();
        assert!(error.to_string().contains("Together"), "{error}");
        assert!(prompts::doc("forkyard/unknown").is_none());
    }
}
