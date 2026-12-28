pub(crate) mod disk_usage;

use crate::shared::theme;
use disk_usage::DiskUsage;
use eframe::egui::{self, RichText};
use forkyard_core::{Provider, SessionId};
use forkyard_protocol::{
    backend::{
        Command,
        worktrees::{Entry, Inventory, WorktreeRef},
    },
    client::Rpc,
};
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::mpsc,
    time::{Duration, Instant},
};

/// Requests that check local files at one time. Each asks about a few
/// worktrees of one repository, so rows fill in as the answers arrive.
const CHECKS: usize = 4;
const BATCH: usize = 3;
/// How often to ask whether a removal has finished.
const REMOVAL_POLL: Duration = Duration::from_millis(400);

enum Event {
    Listed(Result<Inventory, String>),
    /// An answer about the worktrees `asked`: to fill in their rows, or
    /// (`poll`) to follow the ones being removed.
    Checked {
        asked: Vec<PathBuf>,
        poll: bool,
        result: Result<Inventory, String>,
    },
    /// Whether the backend took a request to remove this worktree.
    Removal {
        path: PathBuf,
        result: Result<(), String>,
    },
    Opened(Result<SessionId, String>),
}

/// Answers from the requests this page has running, each with the number of
/// the listing it was made for.
struct Inbox {
    send: mpsc::Sender<(u64, Event)>,
    receive: mpsc::Receiver<(u64, Event)>,
}

impl Default for Inbox {
    fn default() -> Self {
        let (send, receive) = mpsc::channel();
        Self { send, receive }
    }
}

#[derive(Default)]
pub(super) struct WorktreesView {
    inventory: Option<Inventory>,
    usage: DiskUsage,
    inbox: Inbox,
    /// Raised by each listing, so answers about the list it replaced are dropped.
    listed: u64,
    listing: bool,
    /// Worktrees a check has asked about and not yet heard of.
    checking: HashSet<PathBuf>,
    checks: usize,
    /// Whether a check of this listing has been answered.
    answered: bool,
    /// Worktrees being removed: true once the backend has taken the request.
    removing: HashMap<PathBuf, bool>,
    polling: bool,
    polled: Option<Instant>,
    opening: bool,
    error: Option<String>,
    expanded: Option<PathBuf>,
    /// Whether the dialog that asks before removing the open worktree is up.
    confirming: bool,
    /// Whether that dialog has just opened, and Cancel is still to be focused.
    focus_cancel: bool,
    delete_ignored: bool,
    opened: Option<SessionId>,
    show_active: bool,
}

fn call<T: serde::de::DeserializeOwned>(rpc: &Rpc, command: Command) -> Result<T, String> {
    rpc.call(command).map_err(|error| format!("{error:#}"))
}

fn reference(entry: &Entry) -> WorktreeRef {
    WorktreeRef {
        repository: entry.repository.clone(),
        path: entry.path.clone(),
    }
}

/// Leave a worktree whose files could not be checked for a refresh.
fn unchecked(entry: &mut Entry) {
    entry.inspection_pending = false;
    entry.blocked = Some("Refresh to check local files before removal.".into());
}

impl WorktreesView {
    fn spawn(&self, ctx: &egui::Context, work: impl FnOnce() -> Event + Send + 'static) {
        let send = self.inbox.send.clone();
        let listed = self.listed;
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = send.send((listed, work()));
            ctx.request_repaint();
        });
    }

    fn list(&mut self, rpc: &Rpc, ctx: &egui::Context) {
        self.listed += 1;
        self.listing = true;
        self.checking.clear();
        self.checks = 0;
        self.answered = false;
        let rpc = rpc.clone();
        self.spawn(ctx, move || {
            Event::Listed(call(&rpc, Command::ListWorktrees))
        });
    }

    /// The next rows to check: the open one first, then down the list, a few
    /// of one repository together.
    fn next_batch(&self, size: usize) -> Vec<WorktreeRef> {
        let Some(inventory) = &self.inventory else {
            return vec![];
        };
        let waiting = |entry: &&Entry| {
            entry.inspection_pending
                && !self.checking.contains(&entry.path)
                && !self.removing.contains_key(&entry.path)
        };
        let open = |entry: &&Entry| self.expanded.as_ref() == Some(&entry.path);
        let waiting_entries = || inventory.entries.iter().filter(waiting);
        let Some(first) = waiting_entries()
            .find(open)
            .or_else(|| waiting_entries().next())
        else {
            return vec![];
        };
        let others = waiting_entries()
            .filter(|entry| entry.path != first.path && entry.repository == first.repository);
        std::iter::once(first)
            .chain(others)
            .take(size)
            .map(reference)
            .collect()
    }

    fn check_next(&mut self, rpc: &Rpc, ctx: &egui::Context) {
        if self.listing {
            return;
        }
        // An older backend checks every worktree for each request. Ask once,
        // for one row, until an answer shows what it sends.
        let (limit, size) = if self.answered {
            (CHECKS, BATCH)
        } else {
            (1, 1)
        };
        while self.checks < limit {
            let worktrees = self.next_batch(size);
            if worktrees.is_empty() {
                break;
            }
            let asked: Vec<_> = worktrees.iter().map(|w| w.path.clone()).collect();
            self.checks += 1;
            self.checking.extend(asked.iter().cloned());
            let rpc = rpc.clone();
            self.spawn(ctx, move || Event::Checked {
                asked,
                poll: false,
                result: call(&rpc, Command::InspectWorktrees { worktrees }),
            });
        }
    }

    /// Ask about the worktrees being removed until each has gone or stayed.
    fn follow_removals(&mut self, rpc: &Rpc, ctx: &egui::Context) {
        let Some(inventory) = &self.inventory else {
            return;
        };
        if self.polling {
            return;
        }
        let worktrees: Vec<_> = inventory
            .entries
            .iter()
            .filter(|entry| self.removing.get(&entry.path) == Some(&true))
            .map(reference)
            .collect();
        if worktrees.is_empty() {
            return;
        }
        if let Some(wait) = self
            .polled
            .and_then(|at| REMOVAL_POLL.checked_sub(at.elapsed()))
        {
            ctx.request_repaint_after(wait);
            return;
        }
        let asked = worktrees.iter().map(|w| w.path.clone()).collect();
        self.polling = true;
        let rpc = rpc.clone();
        self.spawn(ctx, move || Event::Checked {
            asked,
            poll: true,
            result: call(&rpc, Command::InspectWorktrees { worktrees }),
        });
    }

    fn receive(&mut self, listed: u64, event: Event) {
        match event {
            Event::Listed(_) | Event::Checked { poll: false, .. } if listed != self.listed => {}
            Event::Listed(result) => {
                self.listing = false;
                match result {
                    Ok(mut listing) => {
                        self.usage.sort(&mut listing.entries);
                        for path in listing.removing.iter().flatten() {
                            self.removing.entry(path.clone()).or_insert(true);
                        }
                        self.removing
                            .retain(|path, _| listing.entries.iter().any(|e| e.path == *path));
                        self.inventory = Some(listing);
                    }
                    Err(error) => self.error = Some(error),
                }
            }
            Event::Checked {
                asked,
                poll,
                result,
            } => {
                if poll {
                    self.polling = false;
                    self.polled = Some(Instant::now());
                } else {
                    self.checks = self.checks.saturating_sub(1);
                    self.answered = true;
                    for path in &asked {
                        self.checking.remove(path);
                    }
                }
                match result {
                    Ok(answer) => self.merge(asked, answer),
                    Err(error) => {
                        self.error = Some(error);
                        let unanswered = self.inventory.iter_mut().flat_map(|i| &mut i.entries);
                        // Stop asking: the rows still waiting would fail the same way.
                        for entry in unanswered.filter(|e| !poll && e.inspection_pending) {
                            unchecked(entry);
                        }
                    }
                }
            }
            Event::Removal { path, result } => match result {
                Ok(()) => {
                    if let Some(taken) = self.removing.get_mut(&path) {
                        *taken = true;
                        self.polled = Some(Instant::now());
                    }
                }
                Err(error) => {
                    self.removing.remove(&path);
                    self.error = Some(error);
                }
            },
            Event::Opened(result) => {
                self.opening = false;
                match result {
                    Ok(id) => self.opened = Some(id),
                    Err(error) => self.error = Some(error),
                }
            }
        }
    }

    /// Take an answer about the worktrees `asked`. One still being removed
    /// keeps its row, one the backend no longer lists loses it, and no other
    /// row is touched.
    fn merge(&mut self, asked: Vec<PathBuf>, answer: Inventory) {
        let Some(inventory) = &mut self.inventory else {
            return;
        };
        inventory.busy = answer.busy;
        inventory.message = answer.message;
        let complete = answer.errors.is_empty();
        if !complete {
            self.error = Some(answer.errors.join("\n"));
        }
        let mut answered = HashSet::new();
        // An older backend answers with every worktree: take all it sent.
        for fresh in answer.entries {
            answered.insert(fresh.path.clone());
            if let Some(entry) = inventory.entries.iter_mut().find(|e| e.path == fresh.path) {
                *entry = fresh;
            }
        }
        for path in asked {
            let going = match &answer.removing {
                Some(removing) => removing.contains(&path),
                // An older backend says only that a cleanup is running.
                None => answer.busy && self.removing.contains_key(&path),
            };
            if going {
                self.removing.insert(path, true);
                continue;
            }
            self.removing.remove(&path);
            if answered.contains(&path) {
                continue;
            }
            if !complete {
                if let Some(entry) = inventory.entries.iter_mut().find(|e| e.path == path) {
                    unchecked(entry);
                }
                continue;
            }
            inventory.entries.retain(|entry| entry.path != path);
            self.usage.forget(&path);
            if self.expanded.as_ref() == Some(&path) {
                self.expanded = None;
                self.confirming = false;
                self.delete_ignored = false;
            }
        }
    }

    fn act(&mut self, rpc: &Rpc, ctx: &egui::Context, command: Command) {
        self.confirming = false;
        self.delete_ignored = false;
        self.error = None;
        let rpc = rpc.clone();
        match &command {
            Command::RemoveWorktree { path, .. } => {
                let path = path.clone();
                self.removing.insert(path.clone(), false);
                self.spawn(ctx, move || Event::Removal {
                    result: call(&rpc, command),
                    path,
                });
            }
            Command::CleanupWorktrees { .. } => {
                self.opening = true;
                self.spawn(ctx, move || Event::Opened(call(&rpc, command)));
            }
            _ => {
                self.usage.remeasure();
                self.list(&rpc, ctx);
            }
        }
    }

    pub(super) fn show(&mut self, ui: &mut egui::Ui, rpc: &Rpc, provider: Provider) {
        while let Ok((listed, event)) = self.inbox.receive.try_recv() {
            self.receive(listed, event);
        }
        let ctx = ui.ctx().clone();
        if self.inventory.is_none() && !self.listing && self.error.is_none() {
            self.list(rpc, &ctx);
        }
        self.check_next(rpc, &ctx);
        self.follow_removals(rpc, &ctx);
        let measured = self.usage.poll();
        if !self.listing
            && let Some(inventory) = &mut self.inventory
            && !self
                .usage
                .measure_next(&inventory.entries, self.show_active, &ctx)
            && measured
        {
            self.usage.sort(&mut inventory.entries);
        }
        if let Some(command) = self.content(ui, provider) {
            self.act(rpc, &ctx, command);
        }
    }

    /// What the page is doing now, most pressing first.
    fn activity(&self) -> Option<String> {
        let unchecked = self
            .inventory
            .iter()
            .flat_map(|i| &i.entries)
            .filter(|e| e.inspection_pending && !self.removing.contains_key(&e.path));
        Some(if self.opening {
            "Opening cleanup session…".into()
        } else if self.listing {
            "Scanning worktrees…".into()
        } else if self.removing.len() == 1 {
            "Removing worktree…".into()
        } else if !self.removing.is_empty() {
            format!("Removing {} worktrees…", self.removing.len())
        } else if let Some(left) = std::num::NonZero::new(unchecked.count()) {
            format!("Checking local files… {left} left")
        } else if self.usage.measuring() {
            "Measuring disk space…".into()
        } else {
            return None;
        })
    }

    fn content(&mut self, ui: &mut egui::Ui, provider: Provider) -> Option<Command> {
        let inventory = self.inventory.as_ref();
        let idle = !self.opening && self.removing.is_empty();
        let mut command =
            cleanup_header(ui, provider, idle).then_some(Command::CleanupWorktrees { provider });
        let unused = inventory.map(|i| {
            i.entries
                .iter()
                .filter(|e| e.archived || e.orphaned)
                .count()
        });
        let total = inventory.map(|i| i.entries.len());
        ui.add_space(3.0);
        ui.horizontal(|ui| {
            for (all, label, count) in [(false, "Unused", unused), (true, "All worktrees", total)] {
                let text = count.map_or_else(|| label.to_owned(), |n| format!("{label}  {n}"));
                if ui
                    .selectable_value(&mut self.show_active, all, text)
                    .changed()
                {
                    self.confirming = false;
                    self.delete_ignored = false;
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add_enabled(!self.listing, egui::Button::new("Refresh"))
                    .clicked()
                {
                    command = Some(Command::Worktrees);
                }
            });
        });

        // This line is always there, so the rows below hold still under the
        // pointer while checks and removals start and finish.
        let message = inventory.and_then(|i| i.message.as_deref());
        ui.horizontal_wrapped(|ui| {
            ui.set_min_height(ui.spacing().interact_size.y);
            if let Some(label) = self.activity() {
                theme::working_indicator_colored(ui, theme::accent());
                ui.weak(label);
            } else if let Some(message) = message {
                ui.label(RichText::new(message).color(theme::subtle()));
            }
        });
        if let Some(error) = &self.error {
            ui.add(egui::Label::new(RichText::new(error).color(theme::wait())).wrap());
        }
        let Some(inventory) = inventory else {
            return command;
        };
        for error in &inventory.errors {
            ui.add(egui::Label::new(RichText::new(error).color(theme::wait())).wrap());
        }
        let mut entries = inventory
            .entries
            .iter()
            .filter(|e| self.show_active || e.orphaned || e.archived)
            .peekable();
        if entries.peek().is_none() {
            empty_state(ui, self.show_active, !inventory.errors.is_empty());
        }
        for entry in entries {
            ui.push_id(&entry.path, |ui| {
                ui.separator();
                let expanded = self.expanded.as_ref() == Some(&entry.path);
                let removing = self.removing.contains_key(&entry.path);
                if entry_header(ui, entry, &self.usage, expanded, removing).clicked() {
                    self.expanded = (!expanded).then(|| entry.path.clone());
                    self.confirming = false;
                    self.delete_ignored = false;
                }
                if self.expanded.as_ref() == Some(&entry.path)
                    && entry_details(ui, entry, !removing)
                {
                    self.confirming = true;
                    self.focus_cancel = true;
                    self.delete_ignored = false;
                }
            });
        }
        if self.confirming {
            // The dialog goes with the worktree it asks about: one that left
            // the list, or that can no longer be removed, takes it along.
            let asked = self
                .expanded
                .as_ref()
                .and_then(|path| inventory.entries.iter().find(|e| e.path == *path))
                .filter(|e| removable(e) && !self.removing.contains_key(&e.path));
            let (removal, dismissed) = match asked {
                Some(entry) => removal_dialog(
                    ui.ctx(),
                    entry,
                    &mut self.delete_ignored,
                    &mut self.focus_cancel,
                ),
                None => (None, true),
            };
            if removal.is_some() || dismissed {
                self.confirming = false;
                self.delete_ignored = false;
            }
            if removal.is_some() {
                command = removal;
            }
        }
        command
    }

    pub(super) fn take_opened(&mut self) -> Option<SessionId> {
        self.opened.take()
    }
}

fn cleanup_header(ui: &mut egui::Ui, provider: Provider, enabled: bool) -> bool {
    let clicked = ui.horizontal(|ui| {
        let z = crate::settings::view::settings_scale(ui.ctx());
        ui.label(RichText::new("Worktree cleanup").size(15.0 * z).strong())
            .on_hover_text("Archiving removes clean, unused checkouts once their terminals stop. Restoring a session recreates its checkout from its branch.");
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add_enabled(enabled, theme::primary("Clean up with AI").min_size(egui::vec2(0.0, 24.0)))
                .on_hover_text(format!("Open one cleanup session under Miscellaneous using your {} account. It can access unused worktrees and their repositories.", provider.label()))
                .clicked()
        }).inner
    }).inner;
    ui.add(
        egui::Label::new(
            RichText::new(format!(
                "{} cleans up unused checkouts and asks which local files to keep.",
                provider.label()
            ))
            .color(theme::subtle()),
        )
        .wrap(),
    );
    clicked
}

fn empty_state(ui: &mut egui::Ui, all: bool, partial: bool) {
    let panel = egui::Frame::new()
        .fill(theme::canvas())
        .corner_radius(8)
        .inner_margin(8);
    panel.show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.strong(match (all, partial) {
            (true, true) => "No worktrees in the scanned repositories",
            (false, true) => "No unused worktrees in the scanned repositories",
            (true, false) => "No managed worktrees",
            (false, false) => "No unused worktrees",
        });
        let detail = if partial {
            "Refresh to retry the repositories listed above."
        } else if all {
            "Checkouts created for sessions in your registered repositories appear here."
        } else {
            "Archiving a session removes its clean checkout after its terminals stop. You can restore it from its branch."
        };
        ui.add(egui::Label::new(RichText::new(detail).color(theme::subtle())).wrap());
    });
}

fn entry_header(
    ui: &mut egui::Ui,
    entry: &Entry,
    usage: &DiskUsage,
    expanded: bool,
    removing: bool,
) -> egui::Response {
    let title = entry.session.as_deref().unwrap_or(&entry.branch);
    let size = usage.label(&entry.path);
    let owner = if entry.preview {
        "Preview workspace"
    } else if entry.orphaned {
        "No session"
    } else if entry.archived {
        "Archived"
    } else {
        "Active session"
    };
    let (status, color) = if removing {
        ("Removing…", theme::subtle())
    } else if !entry.orphaned && !entry.archived {
        ("In use", theme::subtle())
    } else if entry.inspection_pending {
        ("Checking…", theme::subtle())
    } else if entry.blocked.is_some() {
        ("Blocked", theme::wait())
    } else if !entry.ignored_paths.is_empty() {
        ("Review files", theme::wait())
    } else {
        ("Ready to remove", theme::live())
    };
    let mut frame = egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(3, 1))
        .corner_radius(6)
        .begin(ui);
    let row = frame
        .content_ui
        .scope_builder(egui::UiBuilder::new().sense(egui::Sense::click()), |ui| {
            ui.style_mut().interaction.selectable_labels = false;
            ui.horizontal(|ui| {
                ui.set_min_width(ui.available_width());
                let (_, icon) =
                    ui.allocate_exact_size(egui::Vec2::splat(12.0), egui::Sense::hover());
                egui::collapsing_header::paint_default_icon(ui, f32::from(expanded), &icon);
                let width = ui.available_width();
                let wide = width >= 450.0;
                let gap = ui.spacing().item_spacing.x;
                // Wide enough for "Ready to remove", or each such row would
                // push the next one further right.
                let status_width = 112.0;
                let size_width = 56.0;
                let remaining = width - status_width - size_width - gap;
                let project_width = if wide { remaining * 0.38 } else { 0.0 };
                let name_width =
                    (remaining - project_width - if wide { 2.0 * gap } else { gap }).max(0.0);
                let project_label = |ui: &mut egui::Ui| {
                    let text = RichText::new(format!("{} · {owner}", entry.project))
                        .small()
                        .color(theme::subtle());
                    ui.add(egui::Label::new(text).truncate());
                };
                ui.allocate_ui_with_layout(
                    egui::vec2(name_width, 20.0),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_min_width(name_width);
                        ui.spacing_mut().item_spacing.y = 0.0;
                        ui.add(egui::Label::new(RichText::new(title).strong()).truncate());
                        if !wide {
                            project_label(ui);
                        }
                    },
                );
                if wide {
                    ui.allocate_ui_with_layout(
                        egui::vec2(project_width, 20.0),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.set_min_width(project_width);
                            project_label(ui);
                        },
                    );
                }
                ui.allocate_ui_with_layout(
                    egui::vec2(size_width, 20.0),
                    egui::Layout::right_to_left(egui::Align::Center),
                    |ui| {
                        ui.label(RichText::new(&size).small().color(theme::subtle()))
                            .on_hover_text("Size on disk · largest first");
                    },
                );
                theme::dot(ui, color);
                ui.label(RichText::new(status).small().color(color));
            });
        })
        .response;
    if row.hovered() || row.has_focus() {
        frame.frame.fill = theme::hover();
    }
    frame.end(ui);
    row.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::Role::DisclosureTriangle,
            ui.is_enabled(),
            format!(
                "{title}, {}, {owner}, {size} on disk, {status}",
                entry.project
            ),
        )
    });
    ui.ctx()
        .accesskit_node_builder(row.id, |node| node.set_expanded(expanded));
    row.on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(format!("{title}\n{}", entry.project))
}

/// Whether nothing found so far stands in the way of removing this worktree.
fn removable(entry: &Entry) -> bool {
    entry.blocked.is_none() && !entry.inspection_pending
}

/// What the open row shows under its header. True when its removal is asked for.
fn entry_details(ui: &mut egui::Ui, entry: &Entry, available: bool) -> bool {
    let mut remove = false;
    let panel = egui::Frame::new()
        .fill(theme::canvas())
        .corner_radius(8)
        .inner_margin(8);
    panel.show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 3.0;
        ui.add(egui::Label::new(RichText::new(&entry.branch).monospace()).wrap());
        ui.add(
            egui::Label::new(
                RichText::new(entry.path.display().to_string())
                    .small()
                    .color(theme::subtle()),
            )
            .wrap(),
        );
        if let Some(reason) = &entry.blocked {
            ui.add(egui::Label::new(RichText::new(reason).color(theme::wait())).wrap());
        } else if !entry.ignored_paths.is_empty() {
            let count = entry.ignored_paths.len();
            egui::CollapsingHeader::new(format!(
                "{count} ignored {}",
                if count == 1 { "entry" } else { "entries" }
            ))
            .id_salt("ignored_files")
            .show(ui, |ui| {
                for path in &entry.ignored_paths {
                    ui.add(egui::Label::new(RichText::new(path).monospace().small()).wrap());
                }
            });
        }
        ui.horizontal_wrapped(|ui| {
            if ui.button("Copy path").clicked() {
                ui.ctx().copy_text(entry.path.display().to_string());
            }
            remove = removable(entry)
                && ui
                    .add_enabled(available, egui::Button::new("Remove…"))
                    .clicked();
        });
    });
    remove
}

/// Asks before a checkout is removed from disk. Returns the removal once it is
/// confirmed, and whether the dialog was dismissed.
fn removal_dialog(
    ctx: &egui::Context,
    entry: &Entry,
    delete_ignored: &mut bool,
    focus_cancel: &mut bool,
) -> (Option<Command>, bool) {
    let mut command = None;
    let z = crate::settings::view::settings_scale(ctx);
    let response = theme::modal(ctx, "worktree_removal_dialog").show(ctx, |ui| {
        // A dialog starts from the app's style, not from the page it is over.
        crate::settings::view::scale_style(ui, z);
        ui.set_width((420.0 * z).min(ctx.content_rect().width() - 64.0));
        ui.heading("Remove worktree?");
        ui.add_space(8.0);
        let title = entry.session.as_deref().unwrap_or(&entry.branch);
        ui.add(egui::Label::new(RichText::new(title).strong()).wrap());
        ui.add(egui::Label::new(RichText::new(entry.path.display().to_string()).weak()).wrap());
        ui.add_space(4.0);
        ui.add(egui::Label::new("This removes the checkout from disk. Its branch and session history will remain available.").wrap());
        if !entry.ignored_paths.is_empty() {
            ui.add_space(6.0);
            ui.add(egui::Label::new(RichText::new("Ignored files can include local data and credentials. Move anything you want to keep outside this checkout first.").color(theme::wait())).wrap());
            let count = entry.ignored_paths.len();
            ui.add_space(2.0);
            ui.strong(format!(
                "{count} ignored {}",
                if count == 1 { "entry" } else { "entries" }
            ));
            let listed = egui::Frame::new()
                .fill(theme::canvas())
                .corner_radius(6)
                .inner_margin(8);
            listed.show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                egui::ScrollArea::vertical()
                    .max_height((ctx.content_rect().height() * 0.3).min(160.0 * z))
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        for path in &entry.ignored_paths {
                            ui.add(egui::Label::new(RichText::new(path).monospace()).wrap());
                        }
                    });
            });
            ui.checkbox(delete_ignored, "Also permanently delete the listed ignored files");
        }
        ui.add_space(18.0);
        ui.horizontal(|ui| {
            let cancel = ui.button("Cancel");
            if cancel.clicked() {
                ui.close();
            }
            if *focus_cancel {
                // Enter must never accidentally confirm a removal.
                cancel.request_focus();
                *focus_cancel = false;
            }
            let remove = egui::Button::new(
                RichText::new("Remove worktree")
                    .color(theme::ink())
                    .strong(),
            )
            .fill(theme::red());
            let ready = entry.ignored_paths.is_empty() || *delete_ignored;
            if ui.add_enabled(ready, remove).clicked() {
                command = Some(Command::RemoveWorktree {
                    path: entry.path.clone(),
                    delete_ignored: *delete_ignored,
                });
            }
        });
    });
    (command, response.should_close())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str) -> Entry {
        Entry {
            repository: "/repo".into(),
            project: "Project".into(),
            path: PathBuf::from("/worktrees").join(name),
            session: Some(name.into()),
            branch: format!("forkyard/{name}"),
            archived: true,
            orphaned: false,
            blocked: None,
            ignored_paths: vec![".env.local".into()],
            inspection_pending: false,
            preview: false,
        }
    }

    #[test]
    fn sorts_by_measured_disk_usage_with_unavailable_worktrees_last() {
        let temp = tempfile::tempdir().unwrap();
        let mut entries = ["missing", "empty", "large", "also missing"].map(entry);
        entries[2].archived = false;
        for e in &mut entries {
            e.path = temp.path().join(e.session.as_ref().unwrap());
        }
        std::fs::create_dir(&entries[1].path).unwrap();
        std::fs::create_dir(&entries[2].path).unwrap();
        std::fs::write(entries[2].path.join("data"), vec![42; 256 * 1024]).unwrap();
        let mut usage = DiskUsage::default();
        let ctx = egui::Context::default();
        let deadline = Instant::now() + Duration::from_secs(10);
        while usage.measure_next(&entries, false, &ctx) {
            usage.poll();
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(usage.label(&entries[2].path), "—");
        while usage.measure_next(&entries, true, &ctx) {
            usage.poll();
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        }
        usage.sort(&mut entries);
        assert_eq!(
            entries.map(|e| e.session.unwrap()),
            ["large", "empty", "missing", "also missing"]
        );
    }

    fn view(entries: &[Entry]) -> WorktreesView {
        WorktreesView {
            inventory: Some(Inventory {
                entries: entries.to_vec(),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    /// The backend's answer about the worktrees `asked`.
    fn answer(view: &mut WorktreesView, asked: &[&Entry], poll: bool, answer: Inventory) {
        let asked = asked.iter().map(|entry| entry.path.clone()).collect();
        let result = Ok(answer);
        view.receive(
            view.listed,
            Event::Checked {
                asked,
                poll,
                result,
            },
        );
    }

    fn rows(view: &WorktreesView) -> Vec<&str> {
        let entries = &view.inventory.as_ref().unwrap().entries;
        entries
            .iter()
            .filter_map(|e| e.session.as_deref())
            .collect()
    }

    /// Draws the page and clicks its controls by the text they show.
    struct Page {
        ctx: egui::Context,
        view: WorktreesView,
    }

    impl Page {
        fn new(view: WorktreesView) -> Self {
            let ctx = egui::Context::default();
            theme::install(&ctx);
            Self { ctx, view }
        }

        fn draw(&mut self, events: Vec<egui::Event>) -> (egui::FullOutput, Option<Command>) {
            let mut command = None;
            let mut output = self.ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(340.0, 1400.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| {
                    theme::compact_style(ui);
                    command = self.view.content(ui, Provider::Codex);
                },
            );
            output.textures_delta.clear();
            (output, command)
        }

        fn find(&mut self, label: &str) -> Option<egui::Pos2> {
            let (frame, _) = self.draw(vec![]);
            frame.shapes.iter().find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == label => {
                    Some(text.pos + text.galley.size() / 2.0)
                }
                _ => None,
            })
        }

        fn click(&mut self, label: &str) -> Option<Command> {
            let pos = self
                .find(label)
                .unwrap_or_else(|| panic!("Missing control {label}"));
            let mut result = None;
            for pressed in [true, false] {
                let (_, command) = self.draw(vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ]);
                result = command.or(result);
            }
            result
        }
    }

    #[test]
    fn removal_is_asked_in_a_dialog_that_enter_or_a_click_outside_only_dismisses() {
        let mut entries = ["First session", "Second session"].map(entry);
        entries[0].ignored_paths.clear();
        let mut page = Page::new(view(&entries));
        page.click("First session");
        assert!(page.find("Remove worktree?").is_none());
        page.click("Remove…");
        assert!(page.find("Remove worktree?").is_some());
        // Enter goes to Cancel, never to the button that removes.
        let enter = egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        assert!(page.draw(vec![enter]).1.is_none());
        assert!(page.find("Remove worktree?").is_none());

        // The page behind the dialog is out of reach while it asks.
        page.click("Remove…");
        assert!(page.click("Second session").is_none());
        assert!(page.find("Remove worktree?").is_none());
        assert_eq!(page.view.expanded.as_ref(), Some(&entries[0].path));

        page.click("Remove…");
        assert!(
            matches!(page.click("Remove worktree"), Some(Command::RemoveWorktree { path, delete_ignored: false }) if path == entries[0].path)
        );
        assert!(page.find("Remove worktree?").is_none());
    }

    #[test]
    fn consent_to_delete_ignored_files_is_asked_again_for_each_removal() {
        let entries = ["First session", "Second session"].map(entry);
        let mut page = Page::new(view(&entries));
        let consent = "Also permanently delete the listed ignored files";
        page.click("First session");
        page.click("Remove…");
        assert!(page.find(".env.local").is_some());
        page.click(consent);
        page.click("Cancel");
        page.click("Second session");
        page.click("Remove…");
        assert!(page.click("Remove worktree").is_none());
        page.click(consent);
        assert!(
            matches!(page.click("Remove worktree"), Some(Command::RemoveWorktree { path, delete_ignored: true }) if path == entries[1].path)
        );
    }

    #[test]
    fn a_checked_worktree_can_be_removed_while_others_wait_and_another_right_after() {
        let mut entries = ["First session", "Second session", "Third session"].map(entry);
        for entry in &mut entries {
            entry.ignored_paths.clear();
        }
        entries[2].inspection_pending = true;
        let mut page = Page::new(view(&entries));
        page.view.checks = 1;
        page.view.checking.insert(entries[2].path.clone());
        assert!(page.find("Checking local files… 1 left").is_some());
        assert!(page.find("Checking…").is_some());

        page.click("First session");
        page.click("Remove…");
        let Some(Command::RemoveWorktree { path, .. }) = page.click("Remove worktree") else {
            panic!("the checked worktree could not be removed")
        };
        assert_eq!(path, entries[0].path);
        // The request is on its way: the row says so, and the next can be chosen.
        page.view.removing.insert(path, false);
        assert!(page.find("Removing…").is_some());
        assert!(page.find("Removing worktree…").is_some());
        page.click("Second session");
        page.click("Remove…");
        assert!(
            matches!(page.click("Remove worktree"), Some(Command::RemoveWorktree { path, .. }) if path == entries[1].path)
        );
    }

    #[test]
    fn rows_are_checked_a_few_at_a_time_starting_with_the_open_one() {
        let mut entries = ["a", "b", "c", "d", "e"].map(entry);
        for entry in &mut entries[..4] {
            entry.inspection_pending = true;
        }
        entries[1].repository = "/other".into();
        let mut view = view(&entries);
        let batch = |view: &WorktreesView, size| -> Vec<PathBuf> {
            view.next_batch(size).into_iter().map(|w| w.path).collect()
        };
        let paths = |names: &[usize]| -> Vec<PathBuf> {
            names.iter().map(|i| entries[*i].path.clone()).collect()
        };
        // Down the list, with the others of the first one's repository.
        assert_eq!(batch(&view, 3), paths(&[0, 2, 3]));
        assert_eq!(batch(&view, 1), paths(&[0]));
        view.expanded = Some(entries[3].path.clone());
        assert_eq!(batch(&view, 2), paths(&[3, 0]));
        view.expanded = Some(entries[1].path.clone());
        assert_eq!(batch(&view, 3), paths(&[1]));
        // Not one already asked about, being removed, or checked.
        view.expanded = Some(entries[4].path.clone());
        view.checking.insert(entries[0].path.clone());
        view.removing.insert(entries[2].path.clone(), true);
        assert_eq!(batch(&view, 3), paths(&[1]));
        view.checking.insert(entries[1].path.clone());
        assert_eq!(batch(&view, 3), paths(&[3]));
    }

    #[test]
    fn an_answer_fills_in_its_rows_and_leaves_the_rest_as_they_were() {
        let mut entries = ["a", "b", "c"].map(entry);
        entries[0].inspection_pending = true;
        entries[1].inspection_pending = true;
        let mut view = view(&entries);
        let checked = Entry {
            inspection_pending: false,
            blocked: Some("Local changes".into()),
            ..entries[0].clone()
        };
        let reply = Inventory {
            entries: vec![checked],
            removing: Some(vec![]),
            ..Default::default()
        };
        answer(&mut view, &[&entries[0]], false, reply);
        let listed = &view.inventory.as_ref().unwrap().entries;
        assert_eq!(listed[0].blocked.as_deref(), Some("Local changes"));
        assert!(!listed[0].inspection_pending);
        assert!(listed[1].inspection_pending);
        assert!(!listed[2].inspection_pending && listed[2].blocked.is_none());

        // An answer for a list that a refresh has since replaced is dropped.
        let late = Inventory {
            removing: Some(vec![]),
            ..Default::default()
        };
        let asked = vec![entries[1].path.clone()];
        let stale = Event::Checked {
            asked,
            poll: false,
            result: Ok(late),
        };
        view.receive(view.listed + 1, stale);
        assert_eq!(rows(&view), ["a", "b", "c"]);
    }

    #[test]
    fn a_removed_worktree_leaves_the_list_and_no_other_row_is_checked_again() {
        let entries = ["a", "b", "c"].map(entry);
        let mut view = view(&entries);
        view.expanded = Some(entries[1].path.clone());
        view.removing.insert(entries[1].path.clone(), false);
        let taken = Event::Removal {
            path: entries[1].path.clone(),
            result: Ok(()),
        };
        view.receive(view.listed, taken);

        let going = Inventory {
            busy: true,
            removing: Some(vec![entries[1].path.clone()]),
            ..Default::default()
        };
        answer(&mut view, &[&entries[1]], true, going);
        assert_eq!(rows(&view), ["a", "b", "c"]);
        assert!(view.removing.contains_key(&entries[1].path));

        let gone = Inventory {
            removing: Some(vec![]),
            message: Some("Worktree cleanup complete. Git branches were kept.".into()),
            ..Default::default()
        };
        answer(&mut view, &[&entries[1]], true, gone);
        assert_eq!(rows(&view), ["a", "c"]);
        assert!(view.removing.is_empty() && view.expanded.is_none());
        assert!(view.next_batch(BATCH).is_empty());
        let listed = &view.inventory.as_ref().unwrap().entries;
        assert!(listed.iter().all(|e| !e.inspection_pending));
        assert!(listed.iter().all(|e| e.ignored_paths == [".env.local"]));
    }

    #[test]
    fn a_worktree_that_was_kept_stays_listed_with_the_reason() {
        let entries = ["a", "b"].map(entry);
        let mut view = view(&entries);
        view.removing.insert(entries[0].path.clone(), true);
        let kept = Entry {
            blocked: Some("This worktree is locked in Git".into()),
            ignored_paths: vec![],
            ..entries[0].clone()
        };
        let reply = Inventory {
            entries: vec![kept],
            removing: Some(vec![]),
            message: Some("Worktree retained: locked. Review Worktrees in Settings.".into()),
            ..Default::default()
        };
        answer(&mut view, &[&entries[0]], true, reply);
        assert_eq!(rows(&view), ["a", "b"]);
        assert!(view.removing.is_empty());
        let inventory = view.inventory.as_ref().unwrap();
        assert!(
            inventory.entries[0]
                .blocked
                .as_ref()
                .unwrap()
                .contains("locked")
        );
        assert!(inventory.message.as_ref().unwrap().contains("retained"));

        // A request the backend refused frees the row at once.
        view.removing.insert(entries[1].path.clone(), false);
        let refused = Event::Removal {
            path: entries[1].path.clone(),
            result: Err("Archive this session before removing its worktree".into()),
        };
        view.receive(view.listed, refused);
        assert!(view.removing.is_empty());
        assert!(
            view.error
                .as_ref()
                .unwrap()
                .contains("Archive this session")
        );
    }

    #[test]
    fn an_older_backend_that_answers_with_every_worktree_fills_in_the_whole_list() {
        let mut entries = ["a", "b", "c"].map(entry);
        for entry in &mut entries {
            entry.inspection_pending = true;
        }
        let mut view = view(&entries);
        let checked = |entry: &Entry| Entry {
            inspection_pending: false,
            ..entry.clone()
        };
        // It was asked about one row and scanned them all.
        let all = Inventory {
            entries: entries.iter().map(checked).collect(),
            ..Default::default()
        };
        answer(&mut view, &[&entries[0]], false, all);
        assert!(view.next_batch(BATCH).is_empty());

        // It says only that it is busy, then lists what is left.
        view.removing.insert(entries[1].path.clone(), true);
        let busy = Inventory {
            entries: entries.iter().map(checked).collect(),
            busy: true,
            ..Default::default()
        };
        answer(&mut view, &[&entries[1]], true, busy);
        assert!(view.removing.contains_key(&entries[1].path));
        let done = Inventory {
            entries: vec![checked(&entries[0]), checked(&entries[2])],
            ..Default::default()
        };
        answer(&mut view, &[&entries[1]], true, done);
        assert_eq!(rows(&view), ["a", "c"]);
        assert!(view.removing.is_empty());
    }
}
