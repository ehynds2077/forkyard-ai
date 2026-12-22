use crate::shared::theme;
use eframe::egui::{self, RichText};
use forkyard_core::{ProjectId, Session};
use forkyard_protocol::{
    backend::{
        Command,
        worktrees::{DeletionPreview, WorktreeDisposition},
    },
    client::Rpc,
};
use std::{path::PathBuf, sync::mpsc, time::Duration};

/// The managed worktrees a deletion would remove, shown before it is confirmed.
pub(crate) struct DeletionReview {
    pub worktrees: Vec<PathBuf>,
    pending: Option<mpsc::Receiver<Result<Vec<DeletionPreview>, String>>>,
    entries: Result<Vec<DeletionPreview>, String>,
    /// What is being deleted: "session" or "project".
    subject: &'static str,
    /// For a project, the session each worktree belongs to.
    owners: Vec<(PathBuf, String)>,
}

fn worktree_paths(session: &Session) -> impl Iterator<Item = PathBuf> + '_ {
    session
        .worktree
        .iter()
        .chain(session.additional_worktrees.iter().map(|t| &t.worktree))
        .map(|t| t.path.clone())
}

impl DeletionReview {
    pub fn ready(&self) -> bool {
        self.pending.is_none()
    }

    pub fn new(session: &Session, rpc: Rpc) -> Self {
        Self::start(
            worktree_paths(session).collect(),
            Command::PreviewSessionDeletion(session.id),
            "session",
            rpc,
        )
    }

    /// Every managed worktree of the project's sessions, reviewed together.
    pub fn for_project<'a>(
        project: ProjectId,
        sessions: impl Iterator<Item = &'a Session>,
        rpc: Rpc,
    ) -> Self {
        let owners: Vec<_> = sessions
            .flat_map(|session| worktree_paths(session).map(|path| (path, session.title.clone())))
            .collect();
        Self {
            owners: owners.clone(),
            ..Self::start(
                owners.into_iter().map(|(path, _)| path).collect(),
                Command::PreviewProjectDeletion(project),
                "project",
                rpc,
            )
        }
    }

    fn start(worktrees: Vec<PathBuf>, preview: Command, subject: &'static str, rpc: Rpc) -> Self {
        let pending = (!worktrees.is_empty()).then(|| {
            let (send, recv) = mpsc::channel();
            std::thread::spawn(move || {
                let _ = send.send(rpc.call(preview).map_err(|e| format!("{e:#}")));
            });
            recv
        });
        Self {
            worktrees,
            pending,
            entries: Ok(vec![]),
            subject,
            owners: vec![],
        }
    }

    fn poll(&mut self, ctx: &egui::Context) {
        let Some(request) = &self.pending else { return };
        self.entries = match request.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(Duration::from_millis(75));
                return;
            }
            Err(mpsc::TryRecvError::Disconnected) => Err("Worktree inspection stopped.".into()),
        };
        self.pending = None;
        if let Ok(entries) = &self.entries {
            self.worktrees = entries
                .iter()
                .filter(|entry| matches!(entry.disposition, WorktreeDisposition::Remove(_)))
                .map(|entry| entry.path.clone())
                .collect();
        }
    }

    pub fn show(&mut self, ui: &mut egui::Ui) {
        self.poll(ui.ctx());
        if self.worktrees.is_empty() && self.entries.as_ref().is_ok_and(Vec::is_empty) {
            return;
        }
        if !self.worktrees.is_empty() {
            ui.add_space(6.0);
            ui.label(RichText::new(format!("Deleting this {} also permanently deletes its managed worktrees and everything in them, including uncommitted changes, untracked files, and ignored files.", self.subject)).color(theme::wait()));
        }
        ui.add_space(6.0);
        egui::ScrollArea::vertical()
            .max_height((ui.ctx().content_rect().height() * 0.35).min(250.0))
            .auto_shrink([false, true])
            .show(ui, |ui| {
                if self.pending.is_some() {
                    ui.weak("Checking worktrees for local files…");
                } else if let Ok(entries) = &self.entries {
                    for entry in entries {
                        let owner = self.owners.iter().find(|(path, _)| *path == entry.path);
                        show_entry(ui, entry, owner.map(|(_, title)| title.as_str()));
                    }
                } else if let Err(reason) = &self.entries {
                    ui.label(format!("Couldn’t list local files. {reason}"));
                    for path in &self.worktrees {
                        ui.weak(path.display().to_string());
                    }
                }
            });
    }
}

fn show_entry(ui: &mut egui::Ui, entry: &DeletionPreview, session: Option<&str>) {
    ui.separator();
    let repository = entry
        .repository
        .file_name()
        .unwrap_or(entry.repository.as_os_str())
        .to_string_lossy();
    match session {
        Some(session) => ui.strong(format!("{session} · {repository}")),
        None => ui.strong(repository),
    };
    ui.weak(entry.path.display().to_string());
    match &entry.disposition {
        WorktreeDisposition::Remove(Ok(files)) => {
            if files.changed.is_empty() && files.untracked.is_empty() && files.ignored.is_empty() {
                ui.label("Clean worktree");
            }
            for (label, paths) in [
                ("Uncommitted changes", &files.changed),
                ("Untracked", &files.untracked),
                ("Ignored", &files.ignored),
            ] {
                if !paths.is_empty() {
                    ui.strong(label);
                    for path in paths {
                        ui.monospace(path);
                    }
                }
            }
            if files.omitted > 0 {
                ui.weak(format!("… and {} more", files.omitted));
            }
        }
        WorktreeDisposition::Remove(Err(reason)) => {
            ui.label(format!("Couldn’t list local files. {reason}"));
        }
        WorktreeDisposition::Keep(reason) => {
            ui.label(format!("Worktree will be kept. {reason}"));
        }
        WorktreeDisposition::AlreadyRemoved => {
            ui.label("Already removed");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::management::{SessionAction, SessionCommand, SessionDialog};

    #[test]
    fn delete_dialog_shows_local_files_and_confirms_only_the_listed_removals() {
        let id = uuid::Uuid::new_v4();
        let (send, pending) = mpsc::channel();
        let removable = PathBuf::from("/worktrees/one");
        let locked = PathBuf::from("/worktrees/two");
        let mut dialog = SessionDialog {
            action: SessionAction::Delete(id),
            name: "Feature".into(),
            focus: true,
            error: None,
            deletion: Some(DeletionReview {
                worktrees: vec![removable.clone(), locked.clone()],
                pending: Some(pending),
                entries: Ok(vec![]),
                subject: "session",
                owners: vec![],
            }),
        };
        let ctx = egui::Context::default();
        let mut draw = |events| {
            let mut command = None;
            let mut frame = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(780.0, 800.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| command = dialog.show(ui.ctx()).0,
            );
            frame.textures_delta.clear();
            (frame, command)
        };
        for _ in 0..3 {
            assert!(draw(vec![]).1.is_none());
        }
        send.send(Ok(vec![
            DeletionPreview {
                repository: "/repo".into(),
                path: removable.clone(),
                disposition: WorktreeDisposition::Remove(Ok(
                    forkyard_git::worktree_cleanup::LocalFiles {
                        ignored: vec!["local.db".into()],
                        ..Default::default()
                    },
                )),
            },
            DeletionPreview {
                repository: "/other".into(),
                path: locked,
                disposition: WorktreeDisposition::Keep("Locked in Git".into()),
            },
        ]))
        .unwrap();
        for _ in 0..3 {
            assert!(draw(vec![]).1.is_none());
        }
        let (frame, _) = draw(vec![]);
        let text = |label: &str| {
            frame.shapes.iter().find_map(|shape| match &shape.shape {
                egui::Shape::Text(t) if t.galley.text().contains(label) => {
                    Some(t.pos + t.galley.size() / 2.0)
                }
                _ => None,
            })
        };
        assert!(text("permanently deletes its managed worktrees").is_some());
        assert!(text("local.db").is_some());
        assert!(text("Locked in Git").is_some());
        let pos = frame
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(t) if t.galley.text() == "Delete session" => {
                    Some(t.pos + t.galley.size() / 2.0)
                }
                _ => None,
            })
            .unwrap();
        let click = |pressed| {
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ]
        };
        let _ = draw(click(true));
        assert!(
            matches!(draw(click(false)).1, Some(SessionCommand::Delete(session, paths)) if session == id && paths == [removable])
        );
    }
}
