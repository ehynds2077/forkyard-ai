//! The Changes tab: one comparison of a session folder, reviewed file by file
//! the way a pull request's changed files are.
mod comparison;
mod highlight;
mod patch;
mod review;
mod tree;
mod widgets;

use self::{
    comparison::{Controls, Mode},
    patch::DiffBody,
    review::{Options, Review},
    widgets::Icon,
};
use crate::{
    app::panes::{SessionPane, SessionView},
    shared::{controller::Controller, theme},
};
use eframe::egui;
use forkyard_core::SessionId;
use forkyard_git::changes::{BranchRefs, Changes, Comparison, Patch, PatchRequest};
use forkyard_protocol::backend::Command;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::mpsc,
};

type Reply<T> = Result<T, String>;
type Pending<T> = mpsc::Receiver<Reply<T>>;

/// How many files' diffs are read at once.
const LOADS: usize = 4;

/// How large the tab is drawn, as chosen in Settings → View. Every size in
/// these modules is written for 1.0 and multiplied by this.
fn zoom(ctx: &egui::Context) -> f32 {
    crate::settings::view::changes_scale(ctx)
}

/// Applies the zoom to the text sizes and spacing `ui` starts with. A popup
/// starts from the app's style, not from its button's, so each one does this too.
fn zoom_style(ui: &mut egui::Ui, z: f32) {
    crate::settings::view::scale_style(ui, z);
}

/// A few rows of a diff as the tab draws them, for trying out a size in Settings.
pub fn sample(ui: &mut egui::Ui, scale: f32) {
    let patch = Patch {
        text: concat!(
            "@@ -12,5 +12,6 @@ fn total(items: &[Item]) -> u64 {\n",
            "     let mut sum = 0;\n",
            "-    for item in items {\n",
            "+    // Archived items are not counted.\n",
            "+    for item in items.iter().filter(|item| !item.archived) {\n",
            "         sum += item.price;\n",
            "     }\n",
            "     sum\n",
        )
        .into(),
        notice: None,
    };
    let ctx = ui.ctx().clone();
    crate::settings::view::with_changes_scale(&ctx, scale, || {
        let rows = ui.scope(|ui| DiffBody::parse(patch, "sample.rs").show(ui, false));
        review::outline(ui, rows.response.rect);
    });
}

fn background<T: Send + 'static>(
    ctx: &egui::Context,
    work: impl FnOnce() -> anyhow::Result<T> + Send + 'static,
) -> Pending<T> {
    let (sender, receiver) = mpsc::channel();
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let _ = sender.send(work().map_err(|e| format!("{e:#}")));
        ctx.request_repaint();
    });
    receiver
}

fn receive<T>(receiver: &Pending<T>) -> Option<Reply<T>> {
    match receiver.try_recv() {
        Ok(result) => Some(result),
        Err(mpsc::TryRecvError::Empty) => None,
        Err(mpsc::TryRecvError::Disconnected) => {
            Some(Err("Git lookup stopped. Refresh to retry.".into()))
        }
    }
}

#[derive(Default)]
struct Snapshot {
    source: Option<(SessionId, usize, PathBuf)>,
    folder: usize,
    controls: Controls,
    selection: Option<Comparison>,
    branches_pending: Option<Pending<BranchRefs>>,
    branches_error: Option<String>,
    files_pending: Option<Pending<Changes>>,
    patches_pending: Vec<(usize, Pending<DiffBody>)>,
    error: Option<String>,
    review: Review,
    /// The frame in which this tab was last drawn.
    shown: u64,
}

impl Snapshot {
    fn poll(&mut self, preferred: Option<&str>) {
        if let Some(result) = self.branches_pending.as_ref().and_then(receive) {
            self.branches_pending = None;
            match result {
                Ok(refs) => self.controls.set_branches(refs, preferred),
                Err(error) => self.branches_error = Some(error),
            }
        }
        if let Some(result) = self.files_pending.as_ref().and_then(receive) {
            self.files_pending = None;
            match result {
                Ok(changes) => {
                    self.review.replace(changes);
                    self.error = None;
                }
                Err(error) => {
                    self.review = Review::default();
                    self.error = Some(error);
                }
            }
        }
        let review = &mut self.review;
        self.patches_pending
            .retain(|(index, pending)| match receive(pending) {
                Some(result) => {
                    review.loaded(*index, result);
                    false
                }
                None => true,
            });
    }
}

#[derive(Default)]
pub struct ChangesView {
    snapshots: HashMap<uuid::Uuid, Snapshot>,
    /// Read from disk when the first Changes tab is drawn.
    options: Option<Options>,
}

fn options_path(data_root: &Path) -> PathBuf {
    data_root.join("changes-view.json")
}

/// These only affect how diffs are laid out, so a missing or unreadable file means the defaults.
fn load_options(data_root: &Path) -> Options {
    std::fs::read(options_path(data_root))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

impl SessionView for ChangesView {
    fn key(&self) -> &'static str {
        "diff"
    }
    fn title(&self) -> &'static str {
        "Changes"
    }

    fn ui(&mut self, ui: &mut egui::Ui, controller: &mut Controller, pane: &mut SessionPane) {
        let folders = match controller.workspace.working_folders(pane.session) {
            Ok(folders) if !folders.is_empty() => folders,
            Ok(_) => {
                ui.weak("Session folder unavailable.");
                return;
            }
            Err(error) => {
                ui.colored_label(theme::wait(), error.to_string());
                return;
            }
        };
        let Ok(session) = controller.workspace.session(pane.session) else {
            return;
        };
        let options = self
            .options
            .get_or_insert_with(|| load_options(&controller.data_root));
        let snapshot = self.snapshots.entry(pane.id).or_default();
        snapshot.folder = snapshot.folder.min(folders.len() - 1);
        let z = zoom(ui.ctx());
        ui.spacing_mut().item_spacing = egui::vec2(6.0, 4.0);
        ui.spacing_mut().interact_size.y = 22.0;
        ui.spacing_mut().button_padding = egui::vec2(7.0, 3.0);
        zoom_style(ui, z);
        let project = controller
            .workspace
            .projects
            .iter()
            .find(|p| p.id == session.project_id);
        let folder_name = |index: usize| {
            let path = &folders[index];
            if index == 0 && session.worktree.as_ref().is_some_and(|w| &w.path == path) {
                return session
                    .folders
                    .first()
                    .map(|folder| &folder.path)
                    .or_else(|| project.map(|p| &p.repository))
                    .unwrap_or(path);
            }
            session
                .additional_worktrees
                .iter()
                .find(|w| &w.worktree.path == path)
                .map(|w| &w.repository)
                .unwrap_or(path)
        };
        // A tab that was hidden shows what has changed since, as a reloaded page would.
        let frame = ui.ctx().cumulative_frame_nr();
        let reading = snapshot.files_pending.is_some() || snapshot.branches_pending.is_some();
        let mut refresh = snapshot.source.is_some() && !reading && snapshot.shown + 1 < frame;
        snapshot.shown = frame;
        ui.add_space(4.0 * z);
        // Refresh keeps the top right corner however the controls beside it wrap.
        let row = ui.available_rect_before_wrap();
        let corner = egui::Rect::from_min_size(
            egui::pos2(row.right() - 28.0 * z, row.top() + 1.0),
            widgets::ICON * z,
        );
        let mut refresher = ui.new_child(egui::UiBuilder::new().max_rect(corner));
        if reading {
            refresher.spinner();
        } else {
            refresh |= refresher
                .add(Icon::Refresh.button(false))
                .on_hover_text("Refresh")
                .clicked();
        }
        let folder = snapshot.folder;
        let id = pane.session;
        let source = (id, folder, folders[folder].clone());
        if snapshot.source.as_ref() != Some(&source) {
            // Drop every receiver from the previous folder before applying any results.
            let mode = snapshot.controls.mode;
            *snapshot = Snapshot {
                source: Some(source),
                folder,
                shown: frame,
                ..Default::default()
            };
            snapshot.controls.mode = mode;
            refresh = true;
        }
        let selected_repo = folder_name(folder);
        // The project's target now; the session's saved copy may predate a change.
        let preferred = project
            .and_then(|p| p.target_for(selected_repo))
            .or_else(|| {
                session
                    .folders
                    .iter()
                    .find(|f| f.path == *selected_repo)
                    .and_then(|f| f.target_branch.as_deref())
            })
            .or_else(|| {
                let project = project?;
                if project.repository == *selected_repo {
                    project.base_branch()
                } else {
                    project
                        .additional_folders
                        .iter()
                        .find(|f| f.path == *selected_repo)?
                        .target_branch
                        .as_deref()
                }
            });
        snapshot.poll(preferred);
        let previous_mode = snapshot.controls.mode;
        ui.scope(|ui| {
            ui.set_max_width(row.width() - 36.0 * z);
            if folders.len() > 1 {
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("Folder").color(theme::subtle()));
                    let selected = folder_name(snapshot.folder);
                    theme::combo_box("diff_folder")
                        .width(ui.available_width().clamp(60.0 * z, 220.0 * z))
                        .truncate()
                        .selected_text(
                            selected
                                .file_name()
                                .unwrap_or(selected.as_os_str())
                                .to_string_lossy(),
                        )
                        .show_ui(ui, |ui| {
                            zoom_style(ui, z);
                            for index in 0..folders.len() {
                                ui.selectable_value(
                                    &mut snapshot.folder,
                                    index,
                                    folder_name(index).display().to_string(),
                                );
                            }
                        });
                });
            }
            snapshot.controls.show(ui);
        });
        if snapshot.controls.mode == Mode::Branches && (refresh || previous_mode != Mode::Branches)
        {
            snapshot.branches_error = None;
            let rpc = controller.rpc();
            snapshot.branches_pending = Some(background(ui.ctx(), move || {
                rpc.call(Command::ChangeBranches {
                    session: id,
                    folder,
                })
            }));
        }
        let selection = snapshot.controls.selection();
        if selection != snapshot.selection {
            snapshot.review = Review::default();
            snapshot.files_pending = None;
            snapshot.error = None;
            snapshot.selection = selection.clone();
            refresh = true;
        }
        if refresh && let Some(comparison) = selection.clone() {
            // Diffs read for the previous list would land on the wrong files.
            snapshot.patches_pending.clear();
            snapshot.error = None;
            let rpc = controller.rpc();
            snapshot.files_pending = Some(background(ui.ctx(), move || {
                rpc.call(Command::Changes {
                    session: id,
                    folder,
                    comparison,
                    patch: None,
                })
            }));
        }
        ui.add_space(2.0 * z);
        ui.separator();
        if snapshot.controls.mode == Mode::Branches
            && let Some(error) = &snapshot.branches_error
        {
            ui.colored_label(theme::wait(), error);
        }
        if let Some(error) = &snapshot.error {
            ui.colored_label(theme::wait(), error);
        }
        if snapshot.review.base.is_empty() {
            if snapshot.files_pending.is_some() {
                patch::message(ui, "Reading changed files…");
            }
            return;
        }
        if snapshot.review.files.is_empty() {
            patch::message(
                ui,
                match snapshot.controls.mode {
                    Mode::Branches => "The compare branch introduces no file changes.",
                    Mode::Unstaged => "No unstaged changes.",
                },
            );
            return;
        }
        let before = *options;
        ui.push_id((&snapshot.source, &selection), |ui| {
            snapshot.review.show(ui, options)
        });
        if *options != before
            && let Ok(bytes) = serde_json::to_vec_pretty(options)
        {
            // Losing a layout preference is not worth interrupting a review.
            let _ = std::fs::write(options_path(&controller.data_root), bytes);
        }
        let Some(comparison) = selection else {
            return;
        };
        while snapshot.files_pending.is_none() && snapshot.patches_pending.len() < LOADS {
            let reading = &snapshot.patches_pending;
            let Some(index) = snapshot
                .review
                .wanted(|index| reading.iter().any(|(pending, _)| *pending == index))
            else {
                break;
            };
            let rpc = controller.rpc();
            let file = snapshot.review.files[index].change.clone();
            let request = PatchRequest {
                base: snapshot.review.base.clone(),
                file,
            };
            let comparison = comparison.clone();
            snapshot.patches_pending.push((
                index,
                background(ui.ctx(), move || {
                    let path = request.file.path.label().into_owned();
                    let patch: Patch = rpc.call(Command::Changes {
                        session: id,
                        folder,
                        comparison,
                        patch: Some(request),
                    })?;
                    Ok(DiffBody::parse(patch, &path))
                }),
            ));
        }
    }
}
