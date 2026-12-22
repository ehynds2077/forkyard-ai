//! The Git view owns its refresh and reference selection independently of its container.
use crate::{
    app::panes::ProjectFilter,
    shared::{controller::Controller, theme},
};
use eframe::egui::{self, RichText};
use forkyard_core::{ProjectId, SessionId};
use forkyard_git::overview::{Distance, Overview, Reference, Repository, Row};
use forkyard_protocol::backend::Command;
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::mpsc,
    time::{Duration, Instant},
};

const REFRESH_INTERVAL: Duration = Duration::from_secs(30);

#[derive(Default)]
pub struct GitOverview {
    snapshot: Option<Overview>,
    requested_projects: Option<BTreeMap<ProjectId, bool>>,
    references: BTreeMap<PathBuf, Reference>,
    pending: Option<mpsc::Receiver<(Instant, Result<Overview, String>)>>,
    checked: Option<Instant>,
    fetches: BTreeMap<PathBuf, Fetch>,
    error: Option<String>,
}

struct Fetch {
    branch: String,
    when: Instant,
    result: Result<Option<String>, String>,
}

impl GitOverview {
    fn refresh(
        &mut self,
        controller: &Controller,
        ctx: &egui::Context,
        fetch: Option<PathBuf>,
        projects: BTreeMap<ProjectId, bool>,
    ) {
        let (sender, receiver) = mpsc::channel();
        self.pending = Some(receiver);
        let project_ids = projects.keys().copied().collect();
        self.requested_projects = Some(projects);
        let references = self.references.clone();
        let rpc = controller.rpc();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let result = rpc
                .call(Command::GitOverview {
                    references,
                    fetch,
                    projects: Some(project_ids),
                })
                .map_err(|e| format!("{e:#}"));
            let _ = sender.send((Instant::now(), result));
            ctx.request_repaint();
        });
    }

    fn poll(&mut self) {
        let Some(receiver) = &self.pending else {
            return;
        };
        let (checked, result) = match receiver.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => (
                Instant::now(),
                Err("Git refresh stopped unexpectedly".into()),
            ),
        };
        self.pending = None;
        self.checked = Some(checked);
        match result {
            Ok(mut snapshot) => {
                for repo in &mut snapshot.repositories {
                    if let (Some(branch), Some(result)) = (&repo.remote, repo.fetch_result.take()) {
                        self.fetches.insert(
                            repo.id.clone(),
                            Fetch {
                                branch: branch.clone(),
                                when: checked,
                                result: result.map(|_| remote_commit(repo).map(str::to_owned)),
                            },
                        );
                    }
                }
                self.snapshot = Some(snapshot);
                self.error = None;
            }
            Err(error) => self.error = Some(error),
        }
    }

    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        controller: &Controller,
        filter: &mut ProjectFilter,
    ) -> Option<SessionId> {
        self.poll();
        let busy = self.pending.is_some();
        let mut refresh = false;
        let mut fetch = None;
        let mut open = None;
        let projects = egui::Frame::new()
            .inner_margin(egui::Margin::symmetric(10, 5))
            .show(ui, |ui| {
                theme::compact_style(ui);
                ui.horizontal(|ui| {
                    ui.heading("Git");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        refresh = ui
                            .add_enabled(
                                !busy,
                                egui::Button::new(if busy { "Refreshing…" } else { "Refresh" }),
                            )
                            .on_hover_text(
                                "Reread local branches, untracked files, and cached remote refs",
                            )
                            .clicked();
                        theme::combo_box("git_project_filter")
                            .selected_text(format!("{} projects", filter.label()))
                            .show_ui(ui, |ui| {
                                for choice in [
                                    ProjectFilter::Active,
                                    ProjectFilter::Inactive,
                                    ProjectFilter::All,
                                ] {
                                    ui.selectable_value(
                                        filter,
                                        choice,
                                        format!("{} projects", choice.label()),
                                    );
                                }
                            });
                    });
                });
                let projects = controller
                    .workspace
                    .projects
                    .iter()
                    .filter(|project| filter.includes(project))
                    .map(|project| (project.id, project.inactive))
                    .collect();
                if self.requested_projects.as_ref() != Some(&projects) {
                    self.snapshot = None;
                    self.error = None;
                    refresh = true;
                }
                ui.separator();
                if let Some(error) = &self.error {
                    ui.colored_label(theme::wait(), format!("Refresh failed · {error}"));
                }
                egui::ScrollArea::vertical()
                    .id_salt("git_overview")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let Some(snapshot) = &self.snapshot else {
                            if self.error.is_none() {
                                ui.weak("Reading session branches…");
                            }
                            return;
                        };
                        if snapshot.repositories.is_empty() {
                            ui.strong(match filter {
                                ProjectFilter::Active => "No Git repositories in active projects",
                                ProjectFilter::Inactive => {
                                    "No Git repositories in inactive projects"
                                }
                                ProjectFilter::All => "No Git repositories",
                            });
                        }
                        let mut previous_section = None;
                        for repo in &snapshot.repositories {
                            if *filter == ProjectFilter::All
                                && previous_section != Some(repo.inactive)
                            {
                                ui.strong(if repo.inactive {
                                    "Inactive projects"
                                } else {
                                    "Active projects"
                                });
                                previous_section = Some(repo.inactive);
                            }
                            ui.push_id(&repo.id, |ui| {
                                let requested =
                                    self.references.get(&repo.id).cloned().unwrap_or_default();
                                let mut selection = requested.clone();
                                let action = repository_ui(
                                    ui,
                                    repo,
                                    &mut selection,
                                    self.fetches.get(&repo.id),
                                    busy,
                                );
                                if action.fetch {
                                    fetch = Some(repo.id.clone());
                                    refresh = true;
                                }
                                if selection != requested {
                                    self.references.insert(repo.id.clone(), selection);
                                    refresh = true;
                                }
                                open = action.open.or(open);
                            });
                            ui.add_space(3.0);
                            ui.separator();
                        }
                        if !snapshot.unavailable.is_empty() {
                            ui.collapsing(
                                format!("Unavailable folders ({})", snapshot.unavailable.len()),
                                |ui| {
                                    for entry in &snapshot.unavailable {
                                        if let Some(id) = entry.session {
                                            if ui.link(&entry.name).clicked() {
                                                open = Some(id);
                                            }
                                        } else {
                                            ui.strong(&entry.name);
                                        }
                                        ui.weak(&entry.detail);
                                    }
                                },
                            );
                        }
                    });
                projects
            })
            .inner;
        let remaining = self.checked.map_or(Duration::ZERO, |t| {
            REFRESH_INTERVAL.saturating_sub(t.elapsed())
        });
        if !busy && (refresh || remaining.is_zero()) && controller.connected() {
            self.refresh(controller, ui.ctx(), fetch, projects);
        } else if !busy && !remaining.is_zero() {
            ui.ctx().request_repaint_after(remaining);
        }
        open
    }
}

#[derive(Default)]
struct Action {
    fetch: bool,
    open: Option<SessionId>,
}

fn repository_ui(
    ui: &mut egui::Ui,
    repo: &Repository,
    selected: &mut Reference,
    fetch: Option<&Fetch>,
    busy: bool,
) -> Action {
    let mut action = Action::default();
    ui.add_space(3.0);
    repository_heading(ui, repo);
    if let Some(remote) = &repo.remote {
        if let (Some(local), Some(d)) = (
            repo.rows.iter().find(|r| r.key == Reference::Local),
            repo.local_vs_remote,
        ) {
            let status = if d == Distance::default() {
                format!("Local {} matches {remote}", local.branch)
            } else {
                match (d.behind, d.ahead) {
                    (behind, 0) => format!(
                        "Local {} is {behind} {} behind {remote}",
                        local.branch,
                        if behind == 1 { "commit" } else { "commits" }
                    ),
                    (0, ahead) => format!(
                        "Local {} is {ahead} {} ahead of {remote}",
                        local.branch,
                        if ahead == 1 { "commit" } else { "commits" }
                    ),
                    _ => format!(
                        "Local {} has diverged from {remote} · {}",
                        local.branch,
                        distance_label(d)
                    ),
                }
            };
            ui.colored_label(
                if d.behind > 0 {
                    theme::wait()
                } else {
                    theme::title()
                },
                status,
            );
        }
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(!busy, egui::Button::new("Fetch latest").small())
                .on_hover_text(format!(
                    "Fetch the tip of {remote} and refresh these comparisons"
                ))
                .clicked()
            {
                action.fetch = true;
            }
            let fetch = fetch.filter(|f| &f.branch == remote);
            let commit = remote_commit(repo);
            let cached = commit.is_some();
            let label = match fetch {
                Some(f) if f.result.is_err() => format!(
                    "Fetch failed · {}",
                    if cached {
                        "showing cached ref"
                    } else {
                        "remote tip unknown"
                    }
                ),
                Some(f) if f.result.as_ref().is_ok_and(|tip| tip.as_deref() == commit) => {
                    let minutes = f.when.elapsed().as_secs() / 60;
                    let age = if minutes == 0 {
                        "just now".into()
                    } else {
                        format!("{minutes} min ago")
                    };
                    if cached {
                        format!("Last fetched {age}")
                    } else {
                        format!("Remote branch absent when checked {age}")
                    }
                }
                _ if cached => "Using cached remote ref".into(),
                _ => format!("No cached tip for {remote}"),
            };
            ui.weak(label);
        });
        if let Some(Err(error)) = fetch.filter(|f| &f.branch == remote).map(|f| &f.result) {
            ui.colored_label(theme::wait(), error);
        }
    } else if !repo.base.is_empty() && repo.issues.is_empty() {
        ui.weak(format!("Local base {} · no remote comparison", repo.base));
    }
    for issue in &repo.issues {
        ui.colored_label(theme::wait(), issue);
    }

    let baseline = repo.rows.iter().find(|r| r.key == repo.reference);
    ui.horizontal_wrapped(|ui| {
        ui.label("Compare with");
        ui.add_enabled_ui(!busy, |ui| {
            theme::combo_box("reference")
                .selected_text(
                    baseline.map_or_else(|| "Choose a reference".into(), reference_label),
                )
                .width(ui.available_width().clamp(70.0, 320.0))
                .truncate()
                .show_ui(ui, |ui| {
                    theme::compact_style(ui);
                    ui.selectable_value(
                        selected,
                        Reference::Default,
                        "Project base (prefer remote)",
                    );
                    for row in repo.rows.iter().filter(|r| r.commit.is_some()) {
                        ui.selectable_value(selected, row.key.clone(), reference_label(row));
                    }
                });
        });
    });
    let scale = repo
        .rows
        .iter()
        .filter_map(|r| r.distance)
        .map(|d| d.ahead.max(d.behind))
        .max()
        .unwrap_or(1)
        .max(1);
    ui.spacing_mut().item_spacing.y = 2.0;
    for row in &repo.rows {
        ui.push_id(&row.key, |ui| {
            if branch_row(
                ui,
                row,
                scale,
                baseline.is_some_and(|b| b.key == row.key),
                repo.untracked_count(row),
            ) && let Reference::Session(id, _) = row.key
            {
                action.open = Some(id);
            }
        });
    }
    action
}

fn repository_heading(ui: &mut egui::Ui, repo: &Repository) {
    let count: usize = repo.untracked.values().map(|w| w.files.len()).sum();
    if count == 0 {
        ui.label(RichText::new(&repo.name).size(15.0).strong())
            .on_hover_text(repo.path.display().to_string());
        return;
    }
    let noun = if count == 1 { "file" } else { "files" };
    let title = format!("{}   ·   {count} untracked {noun}", repo.name);
    egui::CollapsingHeader::new(RichText::new(title).size(15.0).strong())
        .id_salt("untracked_files")
        .show(ui, |ui| {
            for (root, checkout) in &repo.untracked {
                let session = repo
                    .rows
                    .iter()
                    .find(|row| matches!(row.key, Reference::Session(..)) && row.path == *root);
                let name = session
                    .map(|row| row.title.as_str())
                    .or_else(|| root.file_name().and_then(|s| s.to_str()))
                    .unwrap_or("Checkout");
                let label = match &checkout.branch {
                    Some(branch) => format!("{name} · {branch}"),
                    None => name.to_owned(),
                };
                ui.strong(label).on_hover_text(root.display().to_string());
                let height = ui.text_style_height(&egui::TextStyle::Monospace);
                egui::ScrollArea::vertical()
                    .id_salt(root)
                    .max_height(160.0)
                    .auto_shrink([false, true])
                    .show_rows(ui, height, checkout.files.len(), |ui, rows| {
                        for path in &checkout.files[rows] {
                            let label = if path.chars().any(char::is_control) {
                                path.escape_debug().to_string()
                            } else {
                                path.clone()
                            };
                            ui.add(egui::Label::new(RichText::new(&label).monospace()).truncate())
                                .on_hover_text(label);
                        }
                    });
            }
        })
        .header_response
        .on_hover_text(repo.path.display().to_string());
}

fn remote_commit(repo: &Repository) -> Option<&str> {
    repo.rows
        .iter()
        .find(|r| r.key == Reference::Remote)?
        .commit
        .as_deref()
}

fn reference_label(row: &Row) -> String {
    match row.key {
        Reference::Session(..) => format!("{} · {}", row.title, row.branch),
        _ => row.branch.clone(),
    }
}

fn distance_label(d: Distance) -> String {
    match (d.behind, d.ahead) {
        (0, 0) => "Same commit".into(),
        (0, ahead) => format!("{ahead} ahead"),
        (behind, 0) => format!("{behind} behind"),
        (behind, ahead) => format!("{behind} behind, {ahead} ahead"),
    }
}

fn branch_row(ui: &mut egui::Ui, row: &Row, scale: u64, baseline: bool, untracked: usize) -> bool {
    let mut open = false;
    let compact = ui.available_width() < 460.0;
    let chart_width = (ui.available_width() * 0.43).clamp(100.0, 420.0);
    egui::Frame::new()
        .fill(if baseline {
            theme::select()
        } else {
            theme::surface()
        })
        .corner_radius(5)
        .inner_margin(egui::Margin::symmetric(8, 2))
        .show(ui, |ui| {
            let width = ui.available_width();
            let label_width = if compact {
                width
            } else {
                width - chart_width - ui.spacing().item_spacing.x
            };
            let labels = |ui: &mut egui::Ui| {
                ui.set_width(label_width.max(1.0));
                ui.spacing_mut().item_spacing.y = 1.0;
                let is_session = matches!(row.key, Reference::Session(..));
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                let title = RichText::new(&row.title).strong();
                let response = if is_session {
                    ui.link(title)
                } else {
                    ui.label(title)
                };
                open = is_session && response.clicked();
                response.on_hover_text(format!("{}\n{}", row.title, row.path.display()));
                let hash = row.commit.as_deref().unwrap_or_default();
                let short = hash.get(..8).unwrap_or(hash);
                ui.add(
                    egui::Label::new(
                        RichText::new(format!("{}  {short}", row.branch))
                            .monospace()
                            .color(theme::subtle()),
                    )
                    .truncate(),
                )
                .on_hover_text(format!(
                    "{}\n{}\n{}",
                    row.branch,
                    hash,
                    row.path.display()
                ));
            };
            if compact {
                ui.vertical(labels);
                chart(ui, row, width, scale, baseline, untracked);
            } else {
                ui.horizontal(|ui| {
                    ui.vertical(labels);
                    ui.vertical(|ui| chart(ui, row, chart_width, scale, baseline, untracked));
                });
            }
        });
    open
}

fn chart(ui: &mut egui::Ui, row: &Row, width: f32, scale: u64, baseline: bool, untracked: usize) {
    let mut label = match row.distance {
        Some(_) if baseline => "Reference".into(),
        Some(d) => distance_label(d),
        None => match (&row.key, &row.commit) {
            (Reference::Remote, None) => "No cached tip",
            (Reference::Local, None) => "Local ref unavailable",
            (_, None) => "No commit available",
            _ => "No comparison",
        }
        .into(),
    };
    if untracked > 0 {
        label.push_str(&format!(" · {untracked} untracked"));
    }
    let Some(d) = row.distance else {
        ui.weak(label);
        return;
    };
    ui.label(RichText::new(label).small().color(if d.behind > 0 {
        theme::wait()
    } else {
        theme::title()
    }));
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(width.max(1.0), 7.0), egui::Sense::hover());
    let center = rect.center();
    let half = (rect.width() / 2.0 - 3.0).max(1.0);
    let painter = ui.painter();
    painter.hline(
        rect.x_range(),
        center.y,
        egui::Stroke::new(1.0, theme::edge()),
    );
    painter.vline(
        center.x,
        rect.y_range(),
        egui::Stroke::new(1.0, theme::subtle()),
    );
    for (commits, direction, color) in [
        (d.behind, -1.0, theme::wait()),
        (d.ahead, 1.0, theme::live()),
    ] {
        if commits > 0 {
            let end = center
                + egui::vec2(
                    direction * (half * commits as f32 / scale as f32).max(2.0),
                    0.0,
                );
            painter.line_segment([center, end], egui::Stroke::new(3.0, color));
            painter.circle_filled(end, 2.5, color);
        }
    }
    if d == Distance::default() {
        painter.circle_filled(center, 3.0, theme::accent());
    }
    response.on_hover_text(format!(
        "{} commits only in the reference (left)\n{} commits only in this branch (right)",
        d.behind, d.ahead
    ));
}
