//! Forkyard's guide for agents: Markdown pages an agent reads with
//! `forkyard guide PAGE` when it needs them, so the instructions sent with every
//! request stay short.
//!
//! Forkyard's own pages are in `prompts/guide/`. The user can edit them and add
//! pages in Settings; those are saved as `instructions/guide/NAME.md` in the
//! data folder, where a file with a built-in page's name replaces that page.
//!
//! A page starts with a `summary` line, which is all an agent sees until it
//! opens the page. Rules that must hold even if no page is ever read belong in
//! the prompts instead.
use crate::{instructions::normalize, settings::Settings};
use anyhow::{Context, Result, ensure};
use forkyard_protocol::backend::guide::{Content, Page};
use std::path::{Path, PathBuf};

macro_rules! pages {
    ($($name:literal),* $(,)?) => {
        [$(($name, include_str!(concat!("../prompts/guide/", $name, ".md")))),*]
    };
}

const BUILT_IN: [(&str, &str); 5] = pages![
    "merge-queue",
    "questions",
    "replies",
    "run-commands",
    "subsessions"
];
const MAX_NAME: usize = 40;
const MAX_SUMMARY: usize = 200;

/// Reads a page file. One written by hand may lack the summary, which is
/// then its first line.
fn parse(file: &str) -> Content {
    let file = file.replace("\r\n", "\n");
    if let Some((summary, text)) = file
        .strip_prefix("---\nsummary:")
        .and_then(|rest| rest.split_once("\n---\n"))
        && !summary.contains('\n')
    {
        return Content {
            summary: summary.trim().into(),
            text: text.trim().into(),
        };
    }
    let text = file.trim();
    let title = text.lines().next().unwrap_or_default();
    Content {
        summary: title.trim_start_matches('#').trim().into(),
        text: text.into(),
    }
}

fn page_file(content: &Content) -> String {
    format!("---\nsummary: {}\n---\n{}\n", content.summary, content.text)
}

fn checked(content: &Content) -> Result<Content> {
    let summary = content.summary.trim();
    ensure!(!summary.is_empty(), "Say when to read this page");
    ensure!(
        !summary.contains(['\n', '\r', '\0']) && summary.len() <= MAX_SUMMARY,
        "A page's summary is one line of at most {MAX_SUMMARY} characters"
    );
    let text = normalize(&content.text)?;
    ensure!(!text.is_empty(), "The page is empty");
    Ok(Content {
        summary: summary.into(),
        text,
    })
}

fn folder(data_root: &Path) -> PathBuf {
    data_root.join("instructions").join("guide")
}

fn key(name: &str) -> String {
    format!("guide/{name}")
}

fn valid_name(name: &str) -> bool {
    (1..=MAX_NAME).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !name.starts_with('-')
        // `forkyard guide help` shows the command's usage.
        && name != "help"
}

/// The user's page files by name, in name order.
fn edited(data_root: &Path) -> Result<Vec<(String, Content)>> {
    let folder = folder(data_root);
    let files = match std::fs::read_dir(&folder) {
        Ok(files) => files,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        Err(error) => return Err(error).with_context(|| format!("Read {}", folder.display())),
    };
    let mut pages = Vec::new();
    for file in files {
        let path = file
            .with_context(|| format!("Read {}", folder.display()))?
            .path();
        let name = path.file_stem().and_then(|name| name.to_str());
        let Some(name) = name.filter(|name| {
            valid_name(name) && path.extension().is_some_and(|extension| extension == "md")
        }) else {
            continue;
        };
        let text =
            std::fs::read_to_string(&path).with_context(|| format!("Read {}", path.display()))?;
        pages.push((name.to_owned(), parse(&text)));
    }
    pages.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(pages)
}

/// Every page: Forkyard's own first, then the ones the user added. A page file
/// that cannot be read is an error, since leaving it out would silently drop
/// what the user wrote.
pub fn pages(data_root: &Path) -> Result<Vec<Page>> {
    let settings = Settings::load(data_root)?;
    let mut edited = edited(data_root)?;
    let mut pages = Vec::new();
    for (name, file) in BUILT_IN {
        let default = parse(file);
        let edit = edited
            .iter()
            .position(|(edited, _)| edited == name)
            .map(|at| edited.remove(at).1);
        pages.push(Page {
            name: name.into(),
            file: edit
                .is_some()
                .then(|| folder(data_root).join(format!("{name}.md"))),
            default_changed: edit.as_ref().is_some_and(|edit| *edit != default)
                && settings
                    .edited_instruction_defaults
                    .get(&key(name))
                    .is_some_and(|previous| *previous != page_file(&default)),
            content: edit.unwrap_or_else(|| default.clone()),
            default: Some(default),
        });
    }
    pages.extend(edited.into_iter().map(|(name, content)| Page {
        file: Some(folder(data_root).join(format!("{name}.md"))),
        name,
        content,
        default: None,
        default_changed: false,
    }));
    Ok(pages)
}

/// One line per page, for the instructions every worker starts with.
pub(crate) fn index(data_root: &Path) -> Result<String> {
    Ok(pages(data_root)?
        .iter()
        .map(|page| format!("- {}: {}", page.name, page.content.summary))
        .collect::<Vec<_>>()
        .join("\n"))
}

/// Save a page, or with no `content` remove the user's file: that deletes a
/// page they added and returns one of Forkyard's to its own text. `previous` is
/// what the user was editing, so a change made meanwhile is never overwritten.
pub(crate) fn save(
    data_root: &Path,
    settings: &mut Settings,
    name: &str,
    previous: Option<&Content>,
    content: Option<&Content>,
) -> Result<()> {
    ensure!(
        valid_name(name),
        "Name the page with up to {MAX_NAME} lowercase letters, digits and hyphens, such as release-notes"
    );
    let current = pages(data_root)?.into_iter().find(|page| page.name == name);
    ensure!(
        current.as_ref().map(|page| &page.content) == previous,
        "{}",
        match (&current, previous) {
            (Some(_), None) => format!("There is already a guide page named {name}"),
            _ => format!(
                "The {name} guide page was changed somewhere else. Copy your edit, then reopen Settings to see the new text"
            ),
        }
    );
    let default = current.and_then(|page| page.default);
    let content = content.map(checked).transpose()?;
    let file = folder(data_root).join(format!("{name}.md"));
    let defaults = &mut settings.edited_instruction_defaults;
    match content.filter(|content| Some(content) != default.as_ref()) {
        Some(content) => {
            let folder = folder(data_root);
            std::fs::create_dir_all(&folder)
                .with_context(|| format!("Create {}", folder.display()))?;
            crate::settings::replace_file(&file, page_file(&content).as_bytes())?;
            match default {
                Some(default) => defaults.insert(key(name), page_file(&default)),
                None => defaults.remove(&key(name)),
            };
        }
        None => {
            match std::fs::remove_file(&file) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                    return Err(error).with_context(|| format!("Remove {}", file.display()));
                }
                _ => {}
            }
            defaults.remove(&key(name));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn content(summary: &str, text: &str) -> Content {
        Content {
            summary: summary.into(),
            text: text.into(),
        }
    }

    fn save(
        root: &Path,
        name: &str,
        previous: Option<&Content>,
        content: Option<&Content>,
    ) -> Result<()> {
        let mut settings = Settings::load(root)?;
        super::save(root, &mut settings, name, previous, content)?;
        settings.save(root)
    }

    fn page(root: &Path, name: &str) -> Option<Page> {
        pages(root).unwrap().into_iter().find(|p| p.name == name)
    }

    #[test]
    fn every_built_in_page_file_is_listed_with_a_one_line_summary() {
        let directory = tempfile::tempdir().unwrap();
        let pages = pages(directory.path()).unwrap();
        let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("prompts/guide");
        let mut files: Vec<_> = std::fs::read_dir(folder)
            .unwrap()
            .map(|file| file.unwrap().file_name().into_string().unwrap())
            .collect();
        files.sort();
        let names: Vec<_> = pages.iter().map(|p| format!("{}.md", p.name)).collect();
        assert_eq!(files, names);
        for (page, (_, file)) in pages.iter().zip(BUILT_IN) {
            assert!(valid_name(&page.name));
            assert!(file.starts_with("---\nsummary: "), "{}", page.name);
            assert_eq!(checked(&page.content).unwrap(), page.content);
            assert_eq!(parse(&page_file(&page.content)), page.content);
            assert!(page.content.text.starts_with("# "), "{}", page.name);
            assert_eq!(page.default.as_ref(), Some(&page.content));
            assert_eq!(page.file, None);
        }
    }

    #[test]
    fn pages_can_be_edited_added_and_removed() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let original = page(root, "merge-queue").unwrap();

        // An edit to one of Forkyard's pages is a file until it is reset.
        let mine = content("  When shipping.  ", "# Mine\r\n\r\nShip it.\n\n");
        save(root, "merge-queue", Some(&original.content), Some(&mine)).unwrap();
        let edited = page(root, "merge-queue").unwrap();
        assert_eq!(
            edited.content,
            content("When shipping.", "# Mine\n\nShip it.")
        );
        assert_eq!(edited.default, original.default);
        let file = edited.file.clone().unwrap();
        assert_eq!(file, root.join("instructions/guide/merge-queue.md"));
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "---\nsummary: When shipping.\n---\n# Mine\n\nShip it.\n"
        );
        assert!(
            index(root)
                .unwrap()
                .starts_with("- merge-queue: When shipping.\n")
        );
        assert!(!edited.default_changed);

        // As if an earlier version of Forkyard, with another page, saved it.
        let mut settings = Settings::load(root).unwrap();
        settings
            .edited_instruction_defaults
            .insert("guide/merge-queue".into(), "older".into());
        settings.save(root).unwrap();
        assert!(page(root, "merge-queue").unwrap().default_changed);

        // Someone else's change is never overwritten.
        let error = save(root, "merge-queue", Some(&original.content), None).unwrap_err();
        assert!(error.to_string().contains("changed somewhere else"));
        save(root, "merge-queue", Some(&edited.content), None).unwrap();
        assert_eq!(page(root, "merge-queue").unwrap(), original);
        assert!(!file.exists());
        assert!(
            Settings::load(root)
                .unwrap()
                .edited_instruction_defaults
                .is_empty()
        );

        // The user's own pages follow Forkyard's, and can be deleted.
        let notes = content("Before a release.", "# Release notes");
        save(root, "release-notes", None, Some(&notes)).unwrap();
        let listed = pages(root).unwrap();
        assert_eq!(listed.len(), BUILT_IN.len() + 1);
        let added = listed.last().unwrap();
        assert_eq!(
            (added.name.as_str(), &added.content),
            ("release-notes", &notes)
        );
        assert_eq!(added.default, None);
        let error = save(root, "release-notes", None, Some(&notes)).unwrap_err();
        assert!(error.to_string().contains("already a guide page"));
        save(root, "release-notes", Some(&notes), None).unwrap();
        assert_eq!(page(root, "release-notes"), None);
    }

    #[test]
    fn unusable_pages_are_rejected_and_hand_written_files_are_read() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let good = content("When.", "# Page");
        for name in [
            "",
            "Caps",
            "-dash",
            "a/b",
            "help",
            &"x".repeat(MAX_NAME + 1),
        ] {
            assert!(save(root, name, None, Some(&good)).is_err(), "{name}");
        }
        for bad in [
            content("", "# Page"),
            content("a\nb", "# Page"),
            content("When.", " "),
        ] {
            assert!(save(root, "page", None, Some(&bad)).is_err(), "{bad:?}");
        }
        assert_eq!(pages(root).unwrap().len(), BUILT_IN.len());

        let folder = folder(root);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("by-hand.md"), "# Deploying\r\n\r\nCarefully.\n").unwrap();
        std::fs::write(folder.join("notes.txt"), "ignored").unwrap();
        std::fs::write(folder.join("Not A Page.md"), "ignored").unwrap();
        assert_eq!(
            page(root, "by-hand").unwrap().content,
            content("Deploying", "# Deploying\n\nCarefully.")
        );
        assert_eq!(pages(root).unwrap().len(), BUILT_IN.len() + 1);

        std::fs::write(folder.join("broken.md"), [0xff, 0xfe]).unwrap();
        let error = format!("{:#}", pages(root).unwrap_err());
        assert!(error.contains("broken.md"), "{error}");
    }
}
