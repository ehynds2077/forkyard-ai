mod disk_usage;

use crate::shared::theme;
use disk_usage::DiskUsage;
use eframe::egui::{self, RichText};
use forkyard_core::{Provider, SessionId};
use forkyard_protocol::{
    backend::{
        Command,
        worktrees::{Entry, Inventory},
    },
    client::Rpc,
};
use std::{
    path::PathBuf,
    sync::mpsc,
    time::{Duration, Instant},
};

enum Response {
    Listing(Inventory),
    Inventory(Inventory),
    Review(SessionId),
}

struct Pending {
    receiver: mpsc::Receiver<Result<Response, String>>,
    label: &'static str,
}

#[derive(Default)]
pub(super) struct WorktreesView {
    inventory: Option<Inventory>,
    usage: DiskUsage,
    pending: Option<Pending>,
    error: Option<String>,
    expanded: Option<PathBuf>,
    confirming: bool,
    delete_ignored: bool,
    opened: Option<SessionId>,
    show_active: bool,
    refreshed: Option<Instant>,
}

impl WorktreesView {
    fn request(&mut self, rpc: &Rpc, ctx: &egui::Context, command: Command) {
        let rpc = rpc.clone();
        let ctx = ctx.clone();
        let (send, receiver) = mpsc::channel();
        let label = match &command {
            Command::CleanupWorktrees { .. } => "Opening cleanup session…",
            Command::RemoveWorktree { .. } => "Removing worktree…",
            _ => "Scanning worktrees…",
        };
        self.pending = Some(Pending { receiver, label });
        self.confirming = false;
        self.delete_ignored = false;
        self.error = None;
        std::thread::spawn(move || {
            let result = (|| {
                match command {
                    Command::CleanupWorktrees { .. } => {
                        return rpc.call::<SessionId>(command).map(Response::Review);
                    }
                    Command::Worktrees => {}
                    _ => rpc.call::<()>(command)?,
                }
                let listing = rpc.call::<Inventory>(Command::ListWorktrees)?;
                if listing.busy || !listing.entries.iter().any(|e| e.inspection_pending) {
                    return Ok(Response::Inventory(listing));
                }
                if send.send(Ok(Response::Listing(listing))).is_err() {
                    anyhow::bail!("Worktree view closed");
                }
                ctx.request_repaint();
                rpc.call::<Inventory>(Command::Worktrees)
                    .map(Response::Inventory)
            })()
            .map_err(|error: anyhow::Error| format!("{error:#}"));
            let _ = send.send(result);
            ctx.request_repaint();
        });
    }

    pub(super) fn show(&mut self, ui: &mut egui::Ui, rpc: &Rpc, provider: Provider) {
        if let Some(pending) = &mut self.pending {
            let result = match pending.receiver.try_recv() {
                Ok(result) => Some(result),
                Err(mpsc::TryRecvError::Disconnected) => {
                    Some(Err("Worktree request stopped. Refresh to try again.".into()))
                }
                Err(mpsc::TryRecvError::Empty) => None,
            };
            if let Some(result) = result {
                if matches!(result, Ok(Response::Listing(_))) {
                    pending.label = "Checking local files…";
                    ui.ctx().request_repaint();
                } else {
                    self.pending = None;
                    self.refreshed = Some(Instant::now());
                }
                match result {
                    Ok(Response::Listing(mut listing)) => {
                        self.usage.sort(&mut listing.entries);
                        self.inventory = Some(listing);
                    }
                    Ok(Response::Inventory(mut inventory)) => {
                        self.usage.sort(&mut inventory.entries);
                        self.usage.invalidate();
                        self.inventory = Some(inventory);
                    }
                    Ok(Response::Review(id)) => self.opened = Some(id),
                    Err(error) => {
                        self.error = Some(error);
                        if let Some(inventory) = &mut self.inventory {
                            for entry in inventory
                                .entries
                                .iter_mut()
                                .filter(|e| e.inspection_pending)
                            {
                                entry.inspection_pending = false;
                                entry.blocked =
                                    Some("Refresh to check local files before removal.".into());
                            }
                        }
                    }
                }
            }
        }
        let busy = self.inventory.as_ref().is_some_and(|i| i.busy);
        if self.pending.is_none()
            && self.error.is_none()
            && (self.inventory.is_none()
                || (busy
                    && self
                        .refreshed
                        .is_none_or(|t| t.elapsed() >= Duration::from_millis(500))))
        {
            self.request(rpc, ui.ctx(), Command::Worktrees);
        }
        if busy {
            ui.ctx().request_repaint_after(Duration::from_millis(500));
        }
        let measured = self.usage.poll();
        if self.pending.is_none()
            && !busy
            && let Some(inventory) = &mut self.inventory
            && !self
                .usage
                .measure_next(&inventory.entries, self.show_active, ui.ctx())
            && measured
        {
            self.usage.sort(&mut inventory.entries);
        }
        if let Some(command) = self.content(ui, provider) {
            self.request(rpc, ui.ctx(), command);
        }
    }

    fn content(&mut self, ui: &mut egui::Ui, provider: Provider) -> Option<Command> {
        let inventory = self.inventory.as_ref();
        let busy = inventory.is_some_and(|i| i.busy);
        let available = self.pending.is_none() && !busy;
        let mut command = cleanup_header(ui, provider, available)
            .then_some(Command::CleanupWorktrees { provider });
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
                    .add_enabled(self.pending.is_none(), egui::Button::new("Refresh"))
                    .clicked()
                {
                    command = Some(Command::Worktrees);
                }
            });
        });

        if let Some(label) = self
            .pending
            .as_ref()
            .map(|p| p.label)
            .or(busy.then_some("Cleanup is running…"))
            .or(self.usage.measuring().then_some("Measuring disk space…"))
        {
            ui.horizontal(|ui| {
                theme::working_indicator_colored(ui, theme::accent());
                ui.weak(label);
            });
        }
        if let Some(error) = &self.error {
            ui.add(egui::Label::new(RichText::new(error).color(theme::wait())).wrap());
        }
        let Some(inventory) = inventory else {
            return command;
        };
        if let Some(message) = &inventory.message {
            ui.add(egui::Label::new(RichText::new(message).color(theme::subtle())).wrap());
        }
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
                if entry_header(ui, entry, &self.usage, expanded).clicked() {
                    self.expanded = (!expanded).then(|| entry.path.clone());
                    self.confirming = false;
                    self.delete_ignored = false;
                }
                if self.expanded.as_ref() == Some(&entry.path) {
                    let removal = entry_details(
                        ui,
                        entry,
                        available,
                        &mut self.confirming,
                        &mut self.delete_ignored,
                    );
                    if removal.is_some() {
                        command = removal;
                    }
                }
            });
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
    let (status, color) = if !entry.orphaned && !entry.archived {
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
                let status_width = 96.0;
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

fn entry_details(
    ui: &mut egui::Ui,
    entry: &Entry,
    available: bool,
    confirming: &mut bool,
    delete_ignored: &mut bool,
) -> Option<Command> {
    let mut command = None;
    let panel = egui::Frame::new()
        .fill(theme::canvas())
        .corner_radius(8)
        .inner_margin(8);
    panel.show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 3.0;
        ui.add(egui::Label::new(RichText::new(&entry.branch).monospace()).wrap());
        ui.add(egui::Label::new(RichText::new(entry.path.display().to_string()).small().color(theme::subtle())).wrap());
        if let Some(reason) = &entry.blocked {
            ui.add(egui::Label::new(RichText::new(reason).color(theme::wait())).wrap());
        } else if !entry.ignored_paths.is_empty() {
            let count = entry.ignored_paths.len();
            egui::CollapsingHeader::new(format!("{count} ignored {}", if count == 1 { "entry" } else { "entries" })).id_salt("ignored_files").show(ui, |ui| {
                for path in &entry.ignored_paths {
                    ui.add(egui::Label::new(RichText::new(path).monospace().small()).wrap());
                }
            });
        }
        ui.horizontal_wrapped(|ui| {
            if ui.button("Copy path").clicked() {
                ui.ctx().copy_text(entry.path.display().to_string());
            }
            if !*confirming && entry.blocked.is_none() && !entry.inspection_pending && ui.add_enabled(available, egui::Button::new("Remove…")).clicked() {
                *confirming = true;
                *delete_ignored = false;
            }
        });
        if *confirming {
            ui.separator();
            ui.strong("Remove this worktree?");
            ui.add(egui::Label::new("This removes the checkout from disk. Its branch and session history will remain available.").wrap());
            if !entry.ignored_paths.is_empty() {
                ui.add(egui::Label::new(RichText::new("Ignored files can include local data and credentials. Move anything you want to keep outside this checkout first.").color(theme::wait())).wrap());
                ui.checkbox(delete_ignored, "Also permanently delete the listed ignored files");
            }
            ui.horizontal_wrapped(|ui| {
                if ui.button("Keep worktree").clicked() {
                    *confirming = false;
                }
                let ready = available && !entry.inspection_pending && entry.blocked.is_none() && (entry.ignored_paths.is_empty() || *delete_ignored);
                if ui.add_enabled(ready, egui::Button::new(RichText::new("Remove worktree").color(theme::red()))).clicked() {
                    command = Some(Command::RemoveWorktree { path: entry.path.clone(), delete_ignored: *delete_ignored });
                }
            });
        }
    });
    command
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

    #[test]
    fn expanding_another_worktree_clears_removal_consent() {
        let entries = ["First session", "Second session"].map(entry);
        let mut view = WorktreesView {
            inventory: Some(Inventory {
                entries: entries.to_vec(),
                ..Default::default()
            }),
            ..Default::default()
        };
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let mut draw = |events| {
            let mut command = None;
            let mut output = ctx.run_ui(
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
                    command = view.content(ui, Provider::Codex);
                },
            );
            output.textures_delta.clear();
            (output, command)
        };
        let mut click = |label: &str| {
            let (frame, _) = draw(vec![]);
            let pos = frame
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) if text.galley.text() == label => {
                        Some(text.pos + text.galley.size() / 2.0)
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("Missing control {label}"));
            let mut result = None;
            for pressed in [true, false] {
                let (_, command) = draw(vec![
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
        };
        let consent = "Also permanently delete the listed ignored files";
        click("First session");
        click("Remove…");
        click(consent);
        click("Second session");
        click("Remove…");
        assert!(click("Remove worktree").is_none());
        click(consent);
        assert!(
            matches!(click("Remove worktree"), Some(Command::RemoveWorktree { path, delete_ignored: true }) if path == entries[1].path)
        );
    }
}
