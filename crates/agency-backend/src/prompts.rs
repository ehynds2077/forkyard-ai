//! The text Agency gives its agents, kept as Markdown in `prompts/` and
//! compiled in so the defaults always match the tools and commands they
//! describe. The user can edit every one of them (see `instructions`).
//!
//! `*-preferences.md` holds how the user likes agents to work. Everything else
//! explains how Agency behaves, so commands, tool names and exit codes belong
//! there and never in a preferences file: an update can then change them
//! without touching what the user wrote for themselves.
//!
//! These are sent with every request, so they hold only what an agent must
//! know without looking: what it may not do, and where to start. How-to detail
//! goes in a `guide` page.
use crate::{guide, instructions::Doc};
use agency_core::{Session, SessionRole};
use anyhow::{Result, ensure};
use std::path::Path;

macro_rules! doc {
    ($file:literal, $id:literal, $title:literal, $when:literal) => {
        Doc {
            id: $id,
            title: $title,
            when: $when,
            default: include_str!(concat!("../prompts/", $file, ".md")).trim_ascii_end(),
            required: false,
        }
    };
}

pub(crate) static WORKER_PREFERENCES: Doc = doc!(
    "worker-preferences",
    "worker",
    "Worker sessions",
    "Sent to every worker session."
);
pub(crate) static MANAGER_PREFERENCES: Doc = doc!(
    "manager-preferences",
    "manager",
    "Manager",
    "Sent to the manager."
);
static WORKER: Doc = doc!(
    "worker",
    "agency/worker",
    "Worker sessions",
    "Sent to every worker session, before your own instructions."
);
static GUIDE_INDEX: Doc = doc!(
    "guide-index",
    "agency/guide-index",
    "Guide pages",
    "Sent to every worker session. Agency adds the list of guide pages after it."
);
static DELEGATION: Doc = doc!(
    "delegation",
    "agency/delegation",
    "Delegating to subsessions",
    "Sent to every worker session, after your own instructions."
);
static SUBSESSION: Doc = doc!(
    "subsession",
    "agency/subsession",
    "Subsessions",
    "Sent to a session that another worker created as a subsession."
);
static NAME_SESSION: Doc = doc!(
    "name-session",
    "agency/name-session",
    "New sessions without a name",
    "Sent to a new worker session until it has a name."
);
static ALREADY_NAMED: Doc = doc!(
    "already-named",
    "agency/already-named",
    "Sessions with a name",
    "Sent to a worker session that already has a name."
);
static MANAGER: Doc = doc!(
    "manager",
    "agency/manager",
    "Manager",
    "Sent to the manager, before your own instructions."
);
/// Sent as a message; see `archive_prepare`.
static ARCHIVE_PREPARE: Doc = Doc {
    required: true,
    ..doc!(
        "archive-prepare",
        "agency/archive-prepare",
        "Archive request",
        "Sent as a message when you archive a session. Agency joins it into one line."
    )
};
static ARCHIVE_WRAP_UP: Doc = doc!(
    "archive-wrap-up",
    "agency/archive-wrap-up",
    "Sessions being archived",
    "Sent to a worker session while it is being archived."
);
static WORKTREE_REVIEW: Doc = doc!(
    "worktree-review",
    "agency/worktree-review",
    "Worktree reviews",
    "Sent to a Review with AI session started from Settings → Worktrees. It is all that session is told."
);
pub(crate) static WORKTREE_CLEANUP: Doc = doc!(
    "worktree-cleanup",
    "agency/worktree-cleanup",
    "Worktree cleanup",
    "Sent to a bulk worktree cleanup session. It is all that session is told."
);
static MERGE_REPAIR: Doc = doc!(
    "merge-repair",
    "agency/merge-repair",
    "Merge repairs",
    "Sent to the temporary agent that repairs a blocked merge-queue item. It is all that agent is told."
);

/// How the user likes agents to work, in the order Settings lists it.
pub(crate) static YOURS: [&Doc; 2] = [&WORKER_PREFERENCES, &MANAGER_PREFERENCES];

/// What Agency says about its own tools and limits, in the order Settings
/// lists it.
pub(crate) static AGENCY: [&Doc; 12] = [
    &WORKER,
    &GUIDE_INDEX,
    &DELEGATION,
    &SUBSESSION,
    &NAME_SESSION,
    &ALREADY_NAMED,
    &MANAGER,
    &ARCHIVE_PREPARE,
    &ARCHIVE_WRAP_UP,
    &WORKTREE_REVIEW,
    &WORKTREE_CLEANUP,
    &MERGE_REPAIR,
];

pub(crate) fn all() -> impl Iterator<Item = &'static Doc> {
    YOURS.into_iter().chain(AGENCY)
}

pub(crate) fn doc(id: &str) -> Option<&'static Doc> {
    all().find(|doc| doc.id == id)
}

/// The message that asks a session to prepare for archive. A console without
/// bracketed paste submits at every newline, so it is sent as a single line.
pub(crate) fn archive_prepare(data_root: &Path) -> Result<String> {
    let text = ARCHIVE_PREPARE.text(data_root)?;
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    ensure!(!line.is_empty(), "The archive request is empty");
    Ok(line)
}

/// The standing instructions a session's agent launches with.
pub(crate) fn session_instructions(session: &Session, data_root: &Path) -> Result<String> {
    let mut text = Vec::new();
    for doc in sections(session) {
        let mut section = doc.text(data_root)?;
        // Tells a worker which guide pages exist; it reads one with `agency guide`.
        if std::ptr::eq(doc, &GUIDE_INDEX) && !section.is_empty() {
            section = format!("{section}\n{}", guide::index(data_root)?);
        }
        text.push(section);
    }
    text.retain(|section| !section.is_empty());
    Ok(text.join("\n\n"))
}

fn sections(session: &Session) -> Vec<&'static Doc> {
    if session.role == SessionRole::Integrator {
        return vec![&MERGE_REPAIR];
    }
    if session.bulk_worktree_cleanup {
        return vec![&WORKTREE_CLEANUP];
    }
    if session.worktree_review {
        return vec![&WORKTREE_REVIEW];
    }
    if session.archive_requested {
        return vec![&WORKER, &WORKER_PREFERENCES, &ARCHIVE_WRAP_UP];
    }
    if session.role == SessionRole::Coordinator {
        return vec![&MANAGER, &MANAGER_PREFERENCES];
    }
    // The user's instructions come before the delegation and subsession limits,
    // which narrow them.
    let mut sections = vec![&WORKER, &GUIDE_INDEX, &WORKER_PREFERENCES, &DELEGATION];
    if session.subsession {
        sections.push(&SUBSESSION);
    }
    sections.push(if session.initial_name_pending {
        &NAME_SESSION
    } else {
        &ALREADY_NAMED
    });
    sections
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sessions() -> [Session; 4] {
        let mut workspace = agency_core::Workspace::default();
        let project = workspace
            .add_project("Project", "/project".into(), "main")
            .unwrap();
        let mut create = |role| {
            let id = workspace
                .create_session(project, "Agent", "", agency_core::Provider::Codex, role)
                .unwrap();
            workspace.session(id).unwrap().clone()
        };
        let worker = create(SessionRole::Worker);
        let manager = create(SessionRole::Coordinator);
        let mut subsession = worker.clone();
        subsession.subsession = true;
        let mut review = worker.clone();
        review.worktree_review = true;
        [worker, manager, subsession, review]
    }

    #[test]
    fn preferences_leave_agency_mechanics_to_agencys_own_text() {
        for doc in YOURS {
            assert!(!doc.default.is_empty());
            for mechanic in ["`", "agency.", "agency ", "_", "exit"] {
                assert!(
                    !doc.default.contains(mechanic),
                    "{mechanic:?} in {}",
                    doc.id
                );
            }
        }
    }

    #[test]
    fn edited_instructions_reach_the_sessions_they_are_for() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let [worker, manager, subsession, review] = sessions();
        let read = |session| session_instructions(session, root);
        let guide = format!("{}\n{}", GUIDE_INDEX.default, guide::index(root).unwrap());
        let guide = guide.as_str();
        let join = |docs: &[&str]| docs.join("\n\n");

        assert_eq!(
            read(&worker).unwrap(),
            join(&[
                WORKER.default,
                guide,
                WORKER_PREFERENCES.default,
                DELEGATION.default,
                ALREADY_NAMED.default
            ])
        );
        assert_eq!(
            read(&manager).unwrap(),
            join(&[MANAGER.default, MANAGER_PREFERENCES.default])
        );

        std::fs::create_dir_all(root.join("instructions/agency")).unwrap();
        let file = root.join("instructions/worker.md");
        std::fs::write(&file, "- Answer in French.\n").unwrap();
        assert_eq!(
            read(&subsession).unwrap(),
            join(&[
                WORKER.default,
                guide,
                "- Answer in French.",
                DELEGATION.default,
                SUBSESSION.default,
                ALREADY_NAMED.default
            ])
        );
        assert!(
            read(&manager)
                .unwrap()
                .ends_with(MANAGER_PREFERENCES.default)
        );

        // Clearing the instructions leaves no gap.
        std::fs::write(&file, "\n").unwrap();
        assert_eq!(
            read(&worker).unwrap(),
            join(&[
                WORKER.default,
                guide,
                DELEGATION.default,
                ALREADY_NAMED.default
            ])
        );

        // Agency's own text can be replaced too. The page list still follows
        // its introduction, and goes when the introduction does.
        std::fs::write(root.join("instructions/agency/worker.md"), "Be a worker.\n").unwrap();
        let index = root.join("instructions/agency/guide-index.md");
        std::fs::write(&index, "Pages:\n").unwrap();
        assert!(read(&worker).unwrap().starts_with(&format!(
            "Be a worker.\n\nPages:\n{}\n\n",
            guide::index(root).unwrap()
        )));
        std::fs::write(&index, "\n").unwrap();
        assert!(
            read(&worker)
                .unwrap()
                .starts_with(&format!("Be a worker.\n\n{}", DELEGATION.default))
        );

        // A broken edit stops only the sessions that would use it.
        std::fs::write(&file, [0xff]).unwrap();
        assert!(read(&worker).is_err());
        assert_eq!(read(&review).unwrap(), WORKTREE_REVIEW.default);
    }

    #[test]
    fn settings_can_show_every_prompt() {
        let mut ids: Vec<_> = all().map(|doc| doc.id).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), all().count(), "Two texts share an id");
        let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("prompts");
        for file in std::fs::read_dir(folder).unwrap() {
            let file = file.unwrap().path();
            // The guide's pages are listed by `guide::pages`.
            if file.is_dir() {
                continue;
            }
            let text = std::fs::read_to_string(&file).unwrap();
            assert!(
                all().any(|doc| doc.default == text.trim_end()),
                "{} is missing from YOURS and AGENCY",
                file.display()
            );
        }
        for doc in all() {
            assert!(
                !doc.default.is_empty() && !doc.when.is_empty(),
                "{}",
                doc.id
            );
        }
    }

    #[test]
    fn every_guide_page_a_prompt_points_to_exists() {
        let directory = tempfile::tempdir().unwrap();
        let pages = guide::pages(directory.path()).unwrap();
        for doc in AGENCY {
            for (at, found) in doc.default.match_indices("agency guide ") {
                let name: String = doc.default[at + found.len()..]
                    .chars()
                    .take_while(|c| c.is_ascii_lowercase() || *c == '-')
                    .collect();
                assert!(
                    name.is_empty() || pages.iter().any(|page| page.name == name),
                    "{}: no guide page named {name}",
                    doc.id
                );
            }
        }
    }

    /// Sent with every request: enough to know where it is and what it can
    /// ask for. Detail an agent can look up belongs in a guide page instead.
    #[test]
    fn a_workers_standing_instructions_stay_short() {
        let directory = tempfile::tempdir().unwrap();
        let [worker, ..] = sessions();
        let text = session_instructions(&worker, directory.path()).unwrap();
        assert!(text.len() < 1900, "{} bytes:\n{text}", text.len());
    }
}
