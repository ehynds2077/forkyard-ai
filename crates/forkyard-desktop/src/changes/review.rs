//! The changed files of one comparison: a toolbar, a file tree and one card per file.
use super::{
    Reply,
    patch::{DiffBody, message, row_height},
    tree::{self, Entry, Node},
    widgets::{self, Icon},
    zoom, zoom_style,
};
use crate::shared::theme;
use eframe::egui::{self, RichText, Stroke, pos2, vec2};
use forkyard_git::changes::{ChangedFile, Changes};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

const RADIUS: u8 = 6;
/// A diff with more changed lines than this waits for a click.
const LARGE: u64 = 1500;
/// Diffs are fetched ahead of scrolling for this many files.
const AHEAD: usize = 150;

/// The height of a file's header at zoom `z`.
fn header_height(z: f32) -> f32 {
    (36.0 * z).round()
}

/// The space between two files' cards at zoom `z`.
fn gap(z: f32) -> f32 {
    (14.0 * z).round()
}

/// How every Changes tab lays out its diffs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Options {
    pub split: bool,
    pub tree: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            split: false,
            tree: true,
        }
    }
}

pub(super) struct FileSection {
    pub change: ChangedFile,
    pub body: Option<Reply<DiffBody>>,
    /// The diff was read before the last refresh. It stays until its replacement arrives.
    pub stale: bool,
    path: String,
    open: bool,
    viewed: bool,
    /// Why the diff waits for a click instead of loading with the rest.
    held: Option<&'static str>,
    /// Whether the card's body was on screen in the last frame.
    visible: bool,
    /// The height the file took in the list in the last frame: none for a file
    /// behind its folder's row, unless it is the first of them.
    height: Option<f32>,
    /// The collapsed folder whose row stands in for this file, as a row of the tree.
    folder: Option<usize>,
}

impl FileSection {
    fn new(change: ChangedFile) -> Self {
        let path = change.path.label().into_owned();
        Self {
            held: held(&change, &path),
            change,
            path,
            body: None,
            stale: false,
            open: true,
            viewed: false,
            visible: false,
            height: None,
            folder: None,
        }
    }

    /// Added and deleted lines. Git counts none for an untracked file until its diff is read.
    fn counts(&self) -> Option<(u64, u64)> {
        self.change.counts.or(match &self.body {
            Some(Ok(body)) if self.change.status == '?' => Some((body.additions, body.deletions)),
            _ => None,
        })
    }
}

fn held(change: &ChangedFile, path: &str) -> Option<&'static str> {
    let name = path.rsplit('/').next().unwrap_or(path);
    let generated = name.ends_with(".lock")
        || name.ends_with(".min.js")
        || name.ends_with(".min.css")
        || name.ends_with(".snap")
        || matches!(name, "package-lock.json" | "pnpm-lock.yaml" | "go.sum");
    if change.status == 'D' {
        Some("This file was deleted.")
    } else if generated {
        Some("Generated files are not rendered by default.")
    } else if change
        .counts
        .is_some_and(|(added, deleted)| added + deleted > LARGE)
    {
        Some("Large diffs are not rendered by default.")
    } else {
        None
    }
}

#[derive(Default)]
pub(super) struct Review {
    pub base: String,
    pub files: Vec<FileSection>,
    nodes: Vec<Node>,
    /// Folders collapsed in the tree, by path.
    folded: HashSet<String>,
    filter: String,
    /// The file at the top of the diff list.
    current: Option<usize>,
    /// The file chosen in the tree. It stays the highlighted one until the list
    /// is scrolled, because a file near the end cannot reach the top.
    picked: Option<usize>,
    jump: Option<usize>,
}

enum HeaderAction {
    Toggle,
    Viewed(bool),
}

impl Review {
    pub fn replace(&mut self, changes: Changes) {
        let mut previous: HashMap<_, _> = self
            .files
            .drain(..)
            .map(|section| {
                (
                    (section.change.path.clone(), section.change.status),
                    section,
                )
            })
            .collect();
        self.base = changes.base;
        self.jump = None;
        self.current = None;
        self.picked = None;
        let (files, nodes) = tree::build(changes.files);
        self.nodes = nodes;
        self.files = files
            .into_iter()
            .map(|change| {
                let key = (change.path.clone(), change.status);
                let Some(old) = previous.remove(&key) else {
                    return FileSection::new(change);
                };
                // A file that changed again has to be looked at again.
                let same = old.change.counts == change.counts;
                let mut section = FileSection::new(change);
                section.body = old.body.filter(|body| body.is_ok());
                section.stale = section.body.is_some();
                section.viewed = old.viewed && same;
                section.open = old.open || old.viewed && !same;
                section.held = old.held.and(section.held);
                section.height = old.height;
                section
            })
            .collect();
        self.refold();
    }

    /// Notes on every file the outermost collapsed folder that holds it.
    fn refold(&mut self) {
        for section in &mut self.files {
            section.folder = None;
        }
        let mut index = 0;
        while index < self.nodes.len() {
            match &self.nodes[index].entry {
                Entry::Folder { path, end } if self.folded.contains(path) => {
                    for node in &self.nodes[index + 1..*end] {
                        if let Entry::File(file) = node.entry {
                            self.files[file].folder = Some(index);
                        }
                    }
                    index = *end;
                }
                _ => index += 1,
            }
        }
    }

    /// Opens every collapsed folder around a file.
    fn reveal(&mut self, file: usize) {
        let Some(at) = self
            .nodes
            .iter()
            .position(|node| node.entry == Entry::File(file))
        else {
            return;
        };
        let mut opened = false;
        for node in &self.nodes[..at] {
            if let Entry::Folder { path, end } = &node.entry
                && *end > at
            {
                opened |= self.folded.remove(path);
            }
        }
        if opened {
            self.refold();
        }
    }

    /// The file whose diff to read next: one on screen first, then the others
    /// in order. `busy` tells which are already being read.
    pub fn wanted(&self, busy: impl Fn(usize) -> bool) -> Option<usize> {
        let mut missing = self.files.iter().enumerate().filter(|(index, section)| {
            section.open
                && section.folder.is_none()
                && section.held.is_none()
                && (section.body.is_none() || section.stale)
                && !busy(*index)
        });
        let first = missing.next()?;
        if first.1.visible {
            return Some(first.0);
        }
        missing
            .find(|(_, section)| section.visible)
            .or(Some(first).filter(|(index, _)| *index < AHEAD))
            .map(|(index, _)| index)
    }

    pub fn loaded(&mut self, index: usize, body: Reply<DiffBody>) {
        if let Some(section) = self.files.get_mut(index) {
            section.body = Some(body);
            section.stale = false;
        }
    }

    fn select(&mut self, index: usize) {
        self.reveal(index);
        self.files[index].open = true;
        self.jump = Some(index);
        self.picked = Some(index);
    }

    /// The file the tree highlights.
    fn highlighted(&self) -> Option<usize> {
        self.picked.or(self.current)
    }

    fn tree(&mut self, ui: &mut egui::Ui) -> bool {
        let z = zoom(ui.ctx());
        ui.add(
            egui::TextEdit::singleline(&mut self.filter)
                .hint_text("Filter files…")
                .desired_width(f32::INFINITY),
        );
        ui.add_space(4.0 * z);
        let needle = self.filter.trim().to_lowercase();
        let matched: Vec<bool> = self
            .files
            .iter()
            .map(|section| {
                needle.is_empty()
                    || section.path.to_lowercase().contains(&needle)
                    || section
                        .change
                        .previous
                        .as_ref()
                        .is_some_and(|p| p.label().to_lowercase().contains(&needle))
            })
            .collect();
        let mut picked = None;
        let mut toggled = None;
        let highlighted = self.highlighted();
        egui::ScrollArea::vertical()
            .id_salt("paths")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                let mut index = 0;
                let mut any = false;
                while index < self.nodes.len() {
                    let node = &self.nodes[index];
                    match &node.entry {
                        Entry::Folder { path, end } => {
                            let shown = self.nodes[index + 1..*end]
                                .iter()
                                .any(|n| matches!(n.entry, Entry::File(file) if matched[file]));
                            if !shown {
                                index = *end;
                                continue;
                            }
                            any = true;
                            // A filter shows its matches wherever they are.
                            let open = !needle.is_empty() || !self.folded.contains(path);
                            let row = Row {
                                folder: Some(open),
                                // A closed folder stands for the file in view inside it.
                                selected: !open
                                    && highlighted
                                        .is_some_and(|file| self.files[file].folder == Some(index)),
                                dim: true,
                                ..Default::default()
                            };
                            if tree_row(ui, node, row, z).on_hover_text(path).clicked()
                                && needle.is_empty()
                            {
                                if !self.folded.remove(path) {
                                    self.folded.insert(path.clone());
                                }
                                toggled = Some(index);
                            }
                            index = if open { index + 1 } else { *end };
                        }
                        Entry::File(file) => {
                            index += 1;
                            if !matched[*file] {
                                continue;
                            }
                            any = true;
                            let section = &self.files[*file];
                            let status = section.change.status;
                            let selected = highlighted == Some(*file);
                            let row = Row {
                                status: Some(status),
                                selected,
                                dim: section.viewed,
                                ..Default::default()
                            };
                            if tree_row(ui, node, row, z)
                                .on_hover_text(format!(
                                    "{} · {}",
                                    section.path,
                                    widgets::status_label(status)
                                ))
                                .clicked()
                            {
                                picked = Some(*file);
                            }
                        }
                    }
                }
                if !any {
                    ui.weak("No matching files.");
                }
            });
        if let Some(file) = picked {
            self.select(file);
        }
        if let Some(folder) = toggled {
            // The diff list folds the same files away, behind one row.
            self.refold();
            let top = self
                .current
                .filter(|file| self.files[*file].folder == Some(folder));
            if top.is_some() {
                // The rows in view are the ones that closed: show the row that replaced them.
                self.jump = top;
            }
        }
        picked.is_some()
    }

    fn toolbar(&mut self, ui: &mut egui::Ui, options: &mut Options, wide: bool) {
        let count = self.files.len();
        let files = format!("{count} {}", if count == 1 { "file" } else { "files" });
        let (mut added, mut deleted) = (0, 0);
        for (plus, minus) in self.files.iter().filter_map(FileSection::counts) {
            added += plus;
            deleted += minus;
        }
        let viewed = self.files.iter().filter(|s| s.viewed).count();
        let z = zoom(ui.ctx());
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0 * z;
            if wide {
                let hint = if options.tree {
                    "Hide file tree"
                } else {
                    "Show file tree"
                };
                if ui
                    .add(Icon::Sidebar.button(options.tree))
                    .on_hover_text(hint)
                    .clicked()
                {
                    options.tree = !options.tree;
                }
                ui.label(RichText::new(format!("{files} changed")).strong());
            } else {
                theme::menu_button(egui::Button::new(format!("{files} ▾"))).ui(ui, |ui| {
                    zoom_style(ui, z);
                    ui.set_width((260.0 * z).min(ui.ctx().content_rect().width() - 28.0));
                    ui.set_max_height(340.0 * z);
                    if self.tree(ui) {
                        ui.close();
                    }
                });
            }
            widgets::diffstat(ui, added, deleted, wide);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let more = ui.add(Icon::More.button(false));
                theme::popup_menu(&more).show(|ui| {
                    zoom_style(ui, z);
                    ui.set_min_width(170.0 * z);
                    let open = self.files.iter().filter(|s| s.open).count();
                    let folded = self.files.iter().any(|s| s.folder.is_some());
                    if ui
                        .add_enabled(
                            open < count || folded,
                            egui::Button::new("Expand all files"),
                        )
                        .clicked()
                    {
                        self.files.iter_mut().for_each(|s| s.open = true);
                        self.folded.clear();
                        self.refold();
                    }
                    if ui
                        .add_enabled(open > 0, egui::Button::new("Collapse all files"))
                        .clicked()
                    {
                        self.files.iter_mut().for_each(|s| s.open = false);
                    }
                    ui.separator();
                    if ui
                        .add_enabled(viewed < count, egui::Button::new("Mark all as viewed"))
                        .clicked()
                    {
                        for section in &mut self.files {
                            section.viewed = true;
                            section.open = false;
                        }
                    }
                    if ui
                        .add_enabled(viewed > 0, egui::Button::new("Clear viewed"))
                        .clicked()
                    {
                        for section in &mut self.files {
                            section.open |= section.viewed;
                            section.viewed = false;
                        }
                    }
                });
                widgets::segmented(
                    ui,
                    "layout",
                    &mut options.split,
                    &[
                        (false, "Unified", "Old and new lines in one column"),
                        (
                            true,
                            "Split",
                            "Old lines on the left, new lines on the right",
                        ),
                    ],
                );
                if wide {
                    let (bar, _) =
                        ui.allocate_exact_size(vec2(54.0, 6.0) * z, egui::Sense::hover());
                    ui.painter().rect_filled(bar, 3, theme::edge());
                    let mut done = bar;
                    done.set_width(bar.width() * viewed as f32 / count.max(1) as f32);
                    ui.painter().rect_filled(done, 3, theme::accent());
                    ui.label(
                        RichText::new(format!("{viewed} / {count} viewed"))
                            .size(12.0 * z)
                            .color(theme::subtle()),
                    );
                }
            });
        });
    }

    pub fn show(&mut self, ui: &mut egui::Ui, options: &mut Options) {
        let z = zoom(ui.ctx());
        let wide = ui.available_width() >= 590.0 * z;
        self.toolbar(ui, options, wide);
        ui.add_space(4.0 * z);
        if wide && options.tree {
            // A width dragged at one size of the tab would not suit another.
            let id = ui.scope_id().with(("file_sidebar", z.to_bits()));
            egui::Panel::left(id)
                .resizable(true)
                .default_size(230.0 * z)
                .size_range(140.0 * z..=(ui.available_width() * 0.45).min(400.0 * z))
                // The cards have borders of their own; a line shows while the edge is dragged.
                .show_separator_line(false)
                .frame(egui::Frame::new().inner_margin(egui::Margin {
                    right: 8,
                    ..Default::default()
                }))
                .show(ui, |ui| self.tree(ui));
        }
        self.cards(ui, options.split);
    }

    fn cards(&mut self, ui: &mut egui::Ui, split: bool) {
        let jump = self.jump.take();
        let mut current = None;
        // The folder whose row was clicked, to open it again.
        let mut unfolded = None;
        let z = zoom(ui.ctx());
        let (header, gap) = (header_height(z), gap(z));
        // Set before the scroll area exists: it offsets a jump by the spacing it starts with.
        ui.spacing_mut().item_spacing.y = 0.0;
        let output = egui::ScrollArea::vertical()
            .id_salt("patches")
            .auto_shrink([false, false])
            // Jumps and corrections land at once; an animation would show the wrong rows first.
            .animated(false)
            // Room for the scroll bar that floats over the content.
            .content_margin(egui::Margin {
                left: 4,
                right: 10,
                ..Default::default()
            })
            .show_viewport(ui, |ui, viewport| {
                let top = ui.max_rect().top() + viewport.top();
                let width = ui.available_width();
                // How far cards have moved since the last frame, and how much of
                // that happened above the view.
                let (mut moved, mut drift) = (0.0, 0.0);
                let mut index = 0;
                while index < self.files.len() {
                    let start = ui.cursor().top();
                    // A collapsed folder is one row for all the files it holds.
                    let (rect, files) = if let Some(folder) = self.files[index].folder {
                        let hidden = self.files[index..]
                            .iter()
                            .take_while(|section| section.folder == Some(folder))
                            .count();
                        let Entry::Folder { path, .. } = &self.nodes[folder].entry else {
                            unreachable!("a file is folded into a folder");
                        };
                        let hidden = &mut self.files[index..index + hidden];
                        hidden
                            .iter_mut()
                            .for_each(|section| section.visible = false);
                        let (row, clicked) = ui
                            .push_id(("folder", path), |ui| {
                                folder_row(ui, width, path, hidden, z)
                            })
                            .inner;
                        if clicked {
                            unfolded = Some(path.clone());
                        }
                        (row, hidden.len())
                    } else {
                        let section = &mut self.files[index];
                        let id = egui::IdSalt::new((&section.change.path, section.change.status));
                        let card = ui
                            .push_id(id, |ui| section.card(ui, width, top, split, z))
                            .inner;
                        (card, 1)
                    };
                    if jump.is_some_and(|file| (index..index + files).contains(&file)) {
                        ui.scroll_to_rect_animation(
                            rect,
                            Some(egui::Align::Min),
                            egui::style::ScrollAnimation::none(),
                        );
                    }
                    if current.is_none() && rect.bottom() - header > top {
                        current = Some(index);
                    }
                    ui.add_space(gap);
                    let end = ui.cursor().top();
                    for (offset, section) in self.files[index..index + files].iter_mut().enumerate()
                    {
                        // The first file carries the row; the others take no room after it.
                        let (start, height) = if offset == 0 {
                            (start, end - start)
                        } else {
                            (end, 0.0)
                        };
                        if let Some(before) = section.height {
                            // Only what ended above the view pushes what is in view.
                            if start - moved + (before - gap).max(0.0) <= top + 0.5 {
                                drift += height - before;
                            }
                            moved += height - before;
                        }
                        section.height = Some(height);
                    }
                    index += files;
                }
                if jump.is_some() {
                    // Show the destination now instead of one frame late.
                    ui.ctx().request_discard("Changes: jump to a file");
                } else if f32::abs(drift) >= 0.5 {
                    // Follow the rows that were in view, as a browser anchors a page.
                    ui.scroll_with_delta_animation(
                        vec2(0.0, -drift),
                        egui::style::ScrollAnimation::none(),
                    );

                    ui.ctx()
                        .request_discard("Changes: keep the diff in view in place");
                }
            });
        self.current = current;
        if let Some(path) = unfolded {
            self.folded.remove(&path);
            self.refold();
        }
        let area = output.inner_rect;
        let scrolled = ui.input(|input| {
            let over = |pos: Option<egui::Pos2>| pos.is_some_and(|pos| area.contains(pos));
            input.smooth_scroll_delta.y != 0.0 && over(input.pointer.hover_pos())
                || input.pointer.any_down() && over(input.pointer.interact_pos())
        });
        if scrolled {
            self.picked = None;
        }
    }
}

impl FileSection {
    /// Draws the card at the cursor and returns its rectangle.
    fn card(&mut self, ui: &mut egui::Ui, width: f32, top: f32, split: bool, z: f32) -> egui::Rect {
        let height = header_height(z);
        let (slot, _) = ui.allocate_exact_size(vec2(width, height), egui::Sense::hover());
        self.visible = false;
        if self.open {
            let body = egui::Frame::new()
                .inner_margin(egui::Margin {
                    left: 1,
                    right: 1,
                    top: 0,
                    bottom: 1,
                })
                .show(ui, |ui| self.body(ui, split, z))
                .response
                .rect;
            self.visible = ui.is_rect_visible(body);
        }
        let card = egui::Rect::from_min_max(slot.min, pos2(slot.right(), ui.cursor().top()));
        if !ui.is_rect_visible(card) {
            return card;
        }
        outline(ui, card);
        // The header stays in view for as long as any of its file is.
        let pinned = slot.top().max(top).min(card.bottom() - height);
        let header = egui::Rect::from_min_size(pos2(slot.left(), pinned), slot.size());
        match self.header(ui, header, pinned > slot.top() + 0.5, z) {
            Some(HeaderAction::Toggle) => self.open = !self.open,
            Some(HeaderAction::Viewed(viewed)) => {
                self.viewed = viewed;
                self.open = !viewed;
            }
            None => return card,
        }
        if pinned > slot.top() + 0.5 {
            // Closing a file from its pinned header leaves that header at the top.
            ui.scroll_to_rect_animation(
                slot,
                Some(egui::Align::Min),
                egui::style::ScrollAnimation::none(),
            );
        }
        card
    }

    fn body(&mut self, ui: &mut egui::Ui, split: bool, z: f32) {
        if let Some(reason) = self.held {
            ui.vertical_centered(|ui| {
                ui.add_space(14.0 * z);
                if ui.link("Load diff").clicked() {
                    self.held = None;
                }
                ui.add_space(2.0 * z);
                ui.label(RichText::new(reason).color(theme::subtle()).size(12.0 * z));
                ui.add_space(14.0 * z);
            });
            return;
        }
        let status = self.change.status;
        match &mut self.body {
            Some(Ok(body)) if body.is_empty() => message(
                ui,
                match status {
                    'R' | 'C' => "File renamed without changes.",
                    'A' | '?' | 'D' => "Empty file.",
                    _ => "No changes to show. Refresh to update the file list.",
                },
            ),
            Some(Ok(body)) => body.show(ui, split),
            Some(Err(error)) => {
                ui.add_space(8.0 * z);
                ui.horizontal(|ui| {
                    ui.add_space(12.0 * z);
                    ui.colored_label(theme::wait(), error.as_str());
                });
                ui.add_space(8.0 * z);
            }
            None => {
                // Close to the height the diff will have, so the list moves little when it arrives.
                let lines = self
                    .change
                    .counts
                    .map_or(4, |(added, deleted)| added + deleted + 7);
                let height = lines.min(40) as f32 * row_height(z);
                let (rect, _) = ui
                    .allocate_exact_size(vec2(ui.available_width(), height), egui::Sense::hover());
                if ui.is_rect_visible(rect) {
                    ui.painter().text(
                        pos2(rect.center().x, rect.top() + (height / 2.0).min(40.0 * z)),
                        egui::Align2::CENTER_CENTER,
                        "Loading diff…",
                        egui::FontId::proportional(12.0 * z),
                        theme::subtle(),
                    );
                }
            }
        }
    }

    fn header(
        &mut self,
        ui: &mut egui::Ui,
        rect: egui::Rect,
        pinned: bool,
        z: f32,
    ) -> Option<HeaderAction> {
        let mut action = None;
        // Sensing drags as well keeps a drag on the header from selecting the text under it.
        let background = ui.interact(
            rect,
            ui.scope_id().with("header"),
            egui::Sense::click_and_drag(),
        );
        let radius = if pinned {
            egui::CornerRadius::ZERO
        } else if self.open {
            egui::CornerRadius {
                nw: RADIUS,
                ne: RADIUS,
                sw: 0,
                se: 0,
            }
        } else {
            RADIUS.into()
        };
        let fill = if background.hovered() {
            theme::hover()
        } else {
            theme::surface()
        };
        ui.painter().rect_filled(rect, radius, fill);
        ui.painter().rect_stroke(
            rect,
            radius,
            Stroke::new(1.0, theme::edge()),
            egui::StrokeKind::Inside,
        );
        if background.clicked() {
            action = Some(HeaderAction::Toggle);
        }
        let inner = rect.shrink2(vec2(10.0 * z, 0.0));
        let narrow = rect.width() < 430.0 * z;
        // The right side is laid out first, to learn how much room the path has.
        let mut right = ui.new_child(
            egui::UiBuilder::new()
                .id_salt("right")
                .max_rect(inner)
                .layout(egui::Layout::right_to_left(egui::Align::Center)),
        );
        right.spacing_mut().item_spacing.x = 8.0 * z;
        let mut viewed = self.viewed;
        let label = if narrow { "" } else { "Viewed" };
        if right
            .checkbox(&mut viewed, RichText::new(label).size(12.0 * z))
            .on_hover_text("Mark this file as viewed and collapse it")
            .changed()
        {
            action = Some(HeaderAction::Viewed(viewed));
        }
        if let Some((added, deleted)) = self.counts() {
            widgets::diffstat(&mut right, added, deleted, !narrow);
        }
        let mut left = ui.new_child(
            egui::UiBuilder::new()
                .id_salt("left")
                .max_rect(egui::Rect::from_min_max(
                    inner.min,
                    pos2(right.min_rect().left() - 8.0 * z, inner.bottom()),
                ))
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        let ui = &mut left;
        ui.spacing_mut().item_spacing.x = 6.0 * z;
        let (arrow, _) = ui.allocate_exact_size(vec2(14.0, 14.0) * z, egui::Sense::hover());
        widgets::chevron(ui.painter(), arrow.center(), self.open, theme::subtle(), z);
        let font = egui::FontId::monospace(12.0 * z);
        // The copy button follows the path.
        let room = (ui.available_width() - 34.0 * z).max(30.0);
        let mut job = egui::text::LayoutJob::default();
        if let Some(old) = &self.change.previous {
            let muted = egui::TextFormat::simple(font.clone(), theme::subtle());
            job.append(&format!("{} → ", old.label()), 0.0, muted);
        }
        let width = |text: &str| {
            ui.painter()
                .layout_no_wrap(text.to_owned(), font.clone(), theme::title())
                .size()
                .x
        };
        // The end of a path says the most, so a long one loses its leading folders.
        let mut shown = self.path.as_str();
        let taken = width(&job.text);
        let mut clipped = false;
        while taken + width(shown) + if clipped { width("…/") } else { 0.0 } > room {
            let Some((_, rest)) = shown.split_once('/') else {
                break;
            };
            shown = rest;
            clipped = true;
        }
        let text = egui::TextFormat::simple(font.clone(), theme::title());
        if clipped {
            job.append("…/", 0.0, text.clone());
        }
        job.append(shown, 0.0, text);
        job.wrap = egui::text::TextWrapping::truncate_at_width(room);
        let galley = ui.fonts_mut(|fonts| fonts.layout_job(job));
        ui.add(egui::Label::new(galley).selectable(false))
            .on_hover_text(&self.path);
        if ui
            .add(Icon::Copy.button(false))
            .on_hover_text("Copy path")
            .clicked()
        {
            ui.ctx().copy_text(self.path.clone());
        }
        action
    }
}

/// The row that stands in the diff list for the files of a collapsed folder.
/// Returns its rectangle and whether it was clicked, to open the folder.
fn folder_row(
    ui: &mut egui::Ui,
    width: f32,
    path: &str,
    files: &[FileSection],
    z: f32,
) -> (egui::Rect, bool) {
    let (rect, response) =
        ui.allocate_exact_size(vec2(width, header_height(z)), egui::Sense::click());
    if !ui.is_rect_visible(rect) {
        return (rect, false);
    }
    let count = files.len();
    let noun = if count == 1 { "file" } else { "files" };
    let response = response.on_hover_text(format!("Show the {count} {noun} in {path}"));
    let fill = if response.hovered() {
        theme::hover()
    } else {
        theme::surface()
    };
    ui.painter().rect_filled(rect, RADIUS, fill);
    ui.painter().rect_stroke(
        rect,
        RADIUS,
        Stroke::new(1.0, theme::edge()),
        egui::StrokeKind::Inside,
    );
    let inner = rect.shrink2(vec2(10.0 * z, 0.0));
    let mut right = ui.new_child(
        egui::UiBuilder::new()
            .id_salt("right")
            .max_rect(inner)
            .layout(egui::Layout::right_to_left(egui::Align::Center)),
    );
    right.spacing_mut().item_spacing.x = 8.0 * z;
    let (mut added, mut deleted) = (0, 0);
    for (plus, minus) in files.iter().filter_map(FileSection::counts) {
        added += plus;
        deleted += minus;
    }
    widgets::diffstat(&mut right, added, deleted, rect.width() >= 430.0 * z);
    right.label(
        RichText::new(format!("{count} {noun}"))
            .size(12.0 * z)
            .color(theme::subtle()),
    );
    let mut left = ui.new_child(
        egui::UiBuilder::new()
            .id_salt("left")
            .max_rect(egui::Rect::from_min_max(
                inner.min,
                pos2(right.min_rect().left() - 8.0 * z, inner.bottom()),
            ))
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    let ui = &mut left;
    ui.spacing_mut().item_spacing.x = 6.0 * z;
    let (arrow, _) = ui.allocate_exact_size(vec2(14.0, 14.0) * z, egui::Sense::hover());
    widgets::chevron(ui.painter(), arrow.center(), false, theme::subtle(), z);
    let (icon, _) = ui.allocate_exact_size(vec2(16.0, 14.0) * z, egui::Sense::hover());
    widgets::folder(ui.painter(), icon.center(), z);
    let name = RichText::new(path)
        .font(egui::FontId::monospace(12.0 * z))
        .color(theme::title());
    ui.add(egui::Label::new(name).truncate().selectable(false));
    (rect, response.clicked())
}

/// The border of a card, drawn over the rows it holds.
pub(super) fn outline(ui: &egui::Ui, card: egui::Rect) {
    // Rows are filled as rectangles; cover what that leaves outside the rounded corners.
    ui.painter().rect_stroke(
        card,
        RADIUS,
        Stroke::new(3.0, theme::canvas()),
        egui::StrokeKind::Outside,
    );
    ui.painter().rect_stroke(
        card,
        RADIUS,
        Stroke::new(1.0, theme::edge()),
        egui::StrokeKind::Inside,
    );
}

/// How one row of the file tree is drawn.
#[derive(Default)]
struct Row {
    /// Whether the folder is open; `None` for a file.
    folder: Option<bool>,
    status: Option<char>,
    selected: bool,
    /// Folders and files already viewed step back.
    dim: bool,
}

fn tree_row(ui: &mut egui::Ui, node: &Node, row: Row, z: f32) -> egui::Response {
    let Row {
        folder,
        status,
        selected,
        dim,
    } = row;
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), 26.0 * z), egui::Sense::click());
    if !ui.is_rect_visible(rect) {
        return response;
    }
    let painter = ui.painter();
    if selected {
        painter.rect_filled(rect, 6, theme::select());
        let bar = egui::Rect::from_min_size(
            pos2(rect.left(), rect.top() + 5.0 * z),
            vec2(3.0, rect.height() - 10.0 * z),
        );
        painter.rect_filled(bar, 2, theme::accent());
    } else if response.hovered() {
        painter.rect_filled(rect, 6, theme::hover());
    }
    let middle = rect.center().y;
    let mut left = rect.left() + (10.0 + node.depth as f32 * 12.0) * z;
    if let Some(open) = folder {
        widgets::chevron(
            painter,
            pos2(left + 4.0 * z, middle),
            open,
            theme::subtle(),
            z,
        );
        widgets::folder(painter, pos2(left + 20.0 * z, middle), z);
        left += 32.0 * z;
    } else {
        left += 14.0 * z;
    }
    let mut right = rect.right() - 8.0 * z;
    if let Some(code) = status {
        widgets::status(painter, pos2(right - 6.5 * z, middle), code, z);
        right -= 20.0 * z;
    }
    let color = if dim && !selected {
        theme::subtle()
    } else {
        theme::title()
    };
    let mut job = egui::text::LayoutJob::simple_singleline(
        node.label.clone(),
        egui::FontId::proportional(12.5 * z),
        color,
    );
    job.wrap = egui::text::TextWrapping::truncate_at_width((right - left).max(10.0));
    let galley = painter.layout_job(job);
    painter.galley(pos2(left, middle - galley.size().y / 2.0), galley, color);
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use forkyard_git::changes::{FilePath, Patch};

    fn changes(names: &[&str]) -> Changes {
        Changes {
            base: "sample".into(),
            files: names
                .iter()
                .map(|name| ChangedFile {
                    path: FilePath(name.as_bytes().to_vec()),
                    previous: None,
                    status: 'M',
                    counts: Some((1, 1)),
                })
                .collect(),
        }
    }

    fn patch(text: &str) -> Reply<DiffBody> {
        Ok(DiffBody::parse(
            Patch {
                text: text.into(),
                notice: None,
            },
            "a",
        ))
    }

    fn screen(width: f32, height: f32, events: Vec<egui::Event>) -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                vec2(width, height),
            )),
            events,
            ..Default::default()
        }
    }

    /// The centre of the text `label` as it was last painted.
    fn find(output: &egui::FullOutput, label: &str) -> Option<egui::Pos2> {
        output.shapes.iter().rev().find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text() == label => {
                Some(egui::Rect::from_min_size(t.pos, t.galley.size()).center())
            }
            _ => None,
        })
    }

    fn click(pos: egui::Pos2) -> [Vec<egui::Event>; 2] {
        let button = |pressed| egui::Event::PointerButton {
            pos,
            pressed,
            button: egui::PointerButton::Primary,
            modifiers: egui::Modifiers::NONE,
        };
        [
            vec![egui::Event::PointerMoved(pos), button(true)],
            vec![button(false)],
        ]
    }

    #[test]
    fn refresh_keeps_each_files_state_and_shows_its_old_diff_until_the_new_one_arrives() {
        let mut review = Review::default();
        review.replace(changes(&["a", "b", "c"]));
        review.files[0].open = false;
        review.files[1].viewed = true;
        review.files[1].open = false;
        review.loaded(2, patch("@@ -1 +1 @@\n-a\n+b\n"));
        let mut next = changes(&["b", "c", "d"]);
        // b changed again, so it is no longer viewed.
        next.files[0].counts = Some((5, 0));
        review.replace(next);
        let state: Vec<_> = review
            .files
            .iter()
            .map(|f| (f.path.as_str(), f.open, f.viewed, f.body.is_some(), f.stale))
            .collect();
        assert_eq!(
            state,
            [
                ("b", true, false, false, false),
                ("c", true, false, true, true),
                ("d", true, false, false, false),
            ]
        );
        // The stale diff is read again, after the missing one above it.
        assert_eq!(review.wanted(|_| false), Some(0));
        assert_eq!(review.wanted(|index| index == 0), Some(1));
        review.loaded(1, patch(""));
        assert!(!review.files[1].stale);
    }

    #[test]
    fn deleted_generated_and_large_diffs_wait_for_a_click() {
        let mut list = changes(&["src/a.rs", "Cargo.lock", "gone.rs", "big.rs"]);
        list.files[2].status = 'D';
        list.files[3].counts = Some((4000, 12));
        let mut review = Review::default();
        review.replace(list);
        let held: Vec<_> = review
            .files
            .iter()
            .map(|f| (f.path.as_str(), f.held.is_some()))
            .collect();
        assert_eq!(
            held,
            [
                ("src/a.rs", false),
                ("Cargo.lock", true),
                ("big.rs", true),
                ("gone.rs", true)
            ]
        );
        assert_eq!(review.wanted(|_| false), Some(0));
        assert_eq!(review.wanted(|index| index == 0), None);
    }

    #[test]
    fn both_branch_pickers_remain_interactive_above_a_populated_review() {
        use super::super::comparison::Controls;
        use forkyard_git::changes::{BranchRefs, Comparison};

        for width in [340.0, 840.0] {
            let ctx = egui::Context::default();
            theme::install(&ctx);
            let mut controls = Controls::default();
            controls.set_branches(
                BranchRefs {
                    names: ["main", "topic", "release"]
                        .map(|n| format!("refs/heads/{n}"))
                        .into(),
                    current: Some("refs/heads/topic".into()),
                },
                Some("main"),
            );
            let mut review = Review::default();
            let mut options = Options::default();
            review.replace(changes(&["a", "b"]));
            let mut draw = |controls: &mut Controls, events| {
                let mut output = ctx.run_ui(screen(width, 520.0, events), |ui| {
                    controls.show(ui);
                    ui.separator();
                    ui.push_id(controls.selection(), |ui| review.show(ui, &mut options));
                });
                output.textures_delta.clear();
                output
            };
            let mut click_label = |controls: &mut Controls, label: &str| {
                for _ in 0..3 {
                    draw(controls, vec![]);
                }
                let output = draw(controls, vec![]);
                let pos = find(&output, label)
                    .unwrap_or_else(|| panic!("Missing {label} at width {width}"));
                for events in click(pos) {
                    draw(controls, events);
                }
            };
            click_label(&mut controls, "base: main");
            click_label(&mut controls, "release");
            click_label(&mut controls, "compare: topic (current)");
            click_label(&mut controls, "main");
            assert_eq!(
                controls.selection(),
                Some(Comparison::Branches {
                    base: "refs/heads/release".into(),
                    head: "refs/heads/main".into()
                })
            );
        }
    }

    #[test]
    fn a_branch_selector_stays_open_while_its_search_field_is_clicked_and_typed_in() {
        use super::super::comparison::Controls;
        use forkyard_git::changes::{BranchRefs, Comparison};

        let ctx = egui::Context::default();
        theme::install(&ctx);
        let mut controls = Controls::default();
        controls.set_branches(
            BranchRefs {
                names: ["main", "topic", "release", "relay"]
                    .map(|n| format!("refs/heads/{n}"))
                    .into(),
                current: Some("refs/heads/topic".into()),
            },
            Some("main"),
        );
        let draw = |controls: &mut Controls, events| {
            let mut output = ctx.run_ui(screen(840.0, 520.0, events), |ui| controls.show(ui));
            output.textures_delta.clear();
            output
        };
        let settle = |controls: &mut Controls| {
            for _ in 0..3 {
                draw(controls, vec![]);
            }
            draw(controls, vec![])
        };
        let key = |key| egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        let closed = settle(&mut controls);
        for events in click(find(&closed, "base: main").expect("The base selector")) {
            draw(&mut controls, events);
        }
        let open = settle(&mut controls);
        // A click on the field is not a choice, however the pointer events arrive.
        let field = find(&open, "Find branch…").expect("The search field");
        for events in click(field) {
            draw(&mut controls, events);
        }
        draw(&mut controls, click(field).concat());
        let open = settle(&mut controls);
        assert!(find(&open, "relay").is_some(), "The click closed the list");

        draw(&mut controls, vec![egui::Event::Text("rel".into())]);
        let narrowed = settle(&mut controls);
        assert!(find(&narrowed, "release").is_some() && find(&narrowed, "relay").is_some());
        assert!(find(&narrowed, "topic").is_none() && find(&narrowed, "main").is_none());

        // Enter takes the first branch listed and closes the list.
        draw(&mut controls, vec![key(egui::Key::Enter)]);
        let chosen = settle(&mut controls);
        assert!(find(&chosen, "Find branch…").is_none());
        assert_eq!(
            controls.selection(),
            Some(Comparison::Branches {
                base: "refs/heads/release".into(),
                head: "HEAD".into()
            })
        );

        // The field has the keyboard as the list opens, and starts empty again.
        for events in
            click(find(&chosen, "compare: topic (current)").expect("The compare selector"))
        {
            draw(&mut controls, events);
        }
        settle(&mut controls);
        draw(&mut controls, vec![egui::Event::Text("mai".into())]);
        let narrowed = settle(&mut controls);
        assert!(find(&narrowed, "main").is_some() && find(&narrowed, "relay").is_none());
        for events in click(find(&narrowed, "main").expect("The match")) {
            draw(&mut controls, events);
        }
        assert_eq!(
            controls.selection(),
            Some(Comparison::Branches {
                base: "refs/heads/release".into(),
                head: "refs/heads/main".into()
            })
        );
    }

    #[test]
    fn the_branch_selectors_shrink_to_stay_beside_the_mode_buttons() {
        use super::super::comparison::Controls;
        use forkyard_git::changes::BranchRefs;

        for (zoom, width) in [(1.0, 560.0), (1.5, 900.0)] {
            let ctx = egui::Context::default();
            theme::install(&ctx);
            let mut controls = Controls::default();
            controls.set_branches(
                BranchRefs {
                    names: ["main", "topic"].map(|n| format!("refs/heads/{n}")).into(),
                    current: Some("refs/heads/topic".into()),
                },
                Some("main"),
            );
            let mut draw = || {
                let mut output = ctx.run_ui(screen(width, 300.0, vec![]), |ui| {
                    let ctx = ui.ctx().clone();
                    crate::settings::view::with_changes_scale(&ctx, zoom, || {
                        zoom_style(ui, zoom);
                        controls.show(ui);
                    })
                });
                output.textures_delta.clear();
                output
            };
            draw();
            let output = draw();
            let base = find(&output, "base: main").expect("The base selector");
            let compare = find(&output, "compare: topic (current)").expect("The compare selector");
            assert!(
                (base.y - compare.y).abs() < 1.0 && base.x < compare.x,
                "zoom {zoom}: base at {base:?}, compare at {compare:?}"
            );
        }
    }

    #[test]
    fn a_smaller_or_larger_tab_keeps_its_layout_and_its_controls() {
        for zoom in [0.6, 0.85, 1.5] {
            let ctx = egui::Context::default();
            theme::install(&ctx);
            let mut review = Review::default();
            let mut options = Options::default();
            review.replace(changes(&["src/a.rs", "src/b.rs"]));
            review.loaded(0, patch("@@ -1,2 +1,2 @@\n same\n-old\n+new\n"));
            let mut draw = |review: &mut Review, events| {
                let mut output = ctx.run_ui(screen(1400.0, 500.0, events), |ui| {
                    let ctx = ui.ctx().clone();
                    crate::settings::view::with_changes_scale(&ctx, zoom, || {
                        zoom_style(ui, zoom);
                        review.show(ui, &mut options)
                    })
                });
                output.textures_delta.clear();
                output
            };
            draw(&mut review, vec![]);
            let output = draw(&mut review, vec![]);
            let height = |label: &str| {
                output.shapes.iter().find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.text() == label => Some(t.galley.size().y),
                    _ => None,
                })
            };
            // A row of code is as tall as the zoom makes it, and the text fits in it.
            assert_eq!(height("same"), Some(row_height(zoom)), "zoom {zoom}");
            let label = height("0 / 2 viewed").expect("The viewed count");
            assert!(
                (12.0 * zoom..18.0 * zoom).contains(&label),
                "zoom {zoom}: a 12 pt label is {label} tall"
            );
            let viewed = find(&output, "Viewed").expect("A Viewed checkbox");
            for events in click(viewed) {
                draw(&mut review, events);
            }
            let output = draw(&mut review, vec![]);
            assert!(find(&output, "1 / 2 viewed").is_some(), "zoom {zoom}");
            assert!(!review.files[1].open, "zoom {zoom}");
        }
    }

    #[test]
    fn jumping_past_a_large_patch_requests_the_destination_in_both_layouts() {
        for width in [330.0, 850.0] {
            let ctx = egui::Context::default();
            let mut review = Review::default();
            let mut options = Options::default();
            review.replace(changes(&["a", "b", "c"]));
            review.loaded(
                0,
                patch(&format!(
                    "@@ -0,0 +1,8000 @@\n{}",
                    "+source line\n".repeat(8000)
                )),
            );
            review.loaded(1, patch("@@ -1 +1 @@\n-a\n+b\n"));
            let mut draw = |review: &mut Review| {
                let mut output = ctx.run_ui(screen(width, 440.0, vec![]), |ui| {
                    review.show(ui, &mut options)
                });
                output.textures_delta.clear();
                assert!(
                    output.shapes.len() < 1000,
                    "Offscreen patch lines were painted"
                );
                review.wanted(|_| false)
            };
            assert_eq!(draw(&mut review), Some(2));
            assert!(!review.files[2].visible);
            review.select(2);
            let reached = (0..5).any(|_| {
                draw(&mut review);
                review.files[2].visible
            });
            assert!(
                reached,
                "Failed to scroll to the selected file at width {width}"
            );
            // The last file cannot reach the top, yet it is the one that was chosen.
            assert_eq!(review.highlighted(), Some(2));
        }
    }

    #[test]
    fn a_diff_arriving_above_the_view_leaves_the_rows_in_view_where_they_were() {
        let ctx = egui::Context::default();
        let mut review = Review::default();
        let mut options = Options::default();
        review.replace(changes(&["a", "b", "c"]));
        let lines = |count: usize| {
            patch(&format!(
                "@@ -0,0 +1,{count} @@\n{}",
                "+line\n".repeat(count)
            ))
        };
        review.loaded(1, lines(300));
        review.loaded(2, lines(300));
        let mut draw = |review: &mut Review| {
            let mut output = ctx.run_ui(screen(700.0, 400.0, vec![]), |ui| {
                review.show(ui, &mut options)
            });
            output.textures_delta.clear();
            (find(&output, "a"), find(&output, "b"))
        };
        let first = draw(&mut review)
            .0
            .expect("The list starts at the first file");
        review.select(1);
        for _ in 0..3 {
            draw(&mut review);
        }
        let mut draw = |review: &mut Review| draw(review).1;
        let before = draw(&mut review).expect("The header of b is in view");
        assert!(
            (before.y - first.y).abs() < 0.5,
            "The chosen file stopped at {before:?}, not at the top of the list ({first:?})"
        );
        // The first file's diff arrives and is far taller than its placeholder.
        review.loaded(0, lines(500));
        let after = draw(&mut review).expect("The header of b stays in view");
        assert!(
            (after.y - before.y).abs() < 1.0,
            "The view moved from {before:?} to {after:?}"
        );
    }

    /// The centre of the text `label` where it was first painted: in the tree,
    /// which is drawn before the diffs.
    fn find_first(output: &egui::FullOutput, label: &str) -> Option<egui::Pos2> {
        output.shapes.iter().find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text() == label => {
                Some(egui::Rect::from_min_size(t.pos, t.galley.size()).center())
            }
            _ => None,
        })
    }

    #[test]
    fn a_folder_collapsed_in_the_tree_is_one_row_of_the_diff_list_until_it_is_opened() {
        let ctx = egui::Context::default();
        let mut review = Review::default();
        let mut options = Options::default();
        review.replace(changes(&["docs/a.md", "src/x.rs", "src/y.rs", "z.txt"]));
        let mut draw = |review: &mut Review, events| {
            let mut output = ctx.run_ui(screen(1000.0, 600.0, events), |ui| {
                review.show(ui, &mut options)
            });
            output.textures_delta.clear();
            output
        };
        draw(&mut review, vec![]);
        let output = draw(&mut review, vec![]);
        assert!(find(&output, "src/x.rs").is_some() && find(&output, "src/y.rs").is_some());
        assert!(find(&output, "2 files").is_none());
        let folder = find_first(&output, "src").expect("The folder is a row of the tree");

        for events in click(folder) {
            draw(&mut review, events);
        }
        let output = draw(&mut review, vec![]);
        assert!(
            find(&output, "src/x.rs").is_none() && find(&output, "src/y.rs").is_none(),
            "The folder's files are still listed"
        );
        assert!(find(&output, "2 files").is_some(), "No row for the folder");
        assert!(find(&output, "docs/a.md").is_some() && find(&output, "z.txt").is_some());
        // Nothing is read for a file that is not shown.
        review.loaded(0, patch("@@ -1 +1 @@\n-a\n+b\n"));
        assert_eq!(review.wanted(|_| false), Some(3));

        // The row opens the folder again, here and in the tree.
        let row = find(&output, "src").expect("The folder's row in the diff list");
        assert!(row.x > folder.x + 100.0, "The row is the tree's: {row:?}");
        for events in click(row) {
            draw(&mut review, events);
        }
        let output = draw(&mut review, vec![]);
        assert!(find(&output, "src/x.rs").is_some() && find(&output, "src/y.rs").is_some());
        assert!(find(&output, "2 files").is_none());
        assert_eq!(review.wanted(|_| false), Some(1));

        // So does going to one of its files.
        for events in click(folder) {
            draw(&mut review, events);
        }
        assert!(find(&draw(&mut review, vec![]), "src/y.rs").is_none());
        review.select(2);
        assert!(find(&draw(&mut review, vec![]), "src/y.rs").is_some());
    }

    #[test]
    fn collapsing_a_folder_keeps_the_rows_in_view_or_shows_the_row_that_replaced_them() {
        let ctx = egui::Context::default();
        let mut review = Review::default();
        let mut options = Options::default();
        review.replace(changes(&["src/a", "src/b", "y", "z"]));
        let lines = |count: usize| {
            patch(&format!(
                "@@ -0,0 +1,{count} @@\n{}",
                "+line\n".repeat(count)
            ))
        };
        for index in 0..4 {
            review.loaded(index, lines(120));
        }
        let mut draw = |review: &mut Review, events| {
            let mut output = ctx.run_ui(screen(1000.0, 400.0, events), |ui| {
                review.show(ui, &mut options)
            });
            output.textures_delta.clear();
            output
        };
        draw(&mut review, vec![]);
        let output = draw(&mut review, vec![]);
        let first = find(&output, "src/a").expect("The list starts at the first file");
        let folder = find_first(&output, "src").expect("The folder is a row of the tree");

        // A folder above the view closes and opens without moving what is in view.
        review.select(2);
        for _ in 0..3 {
            draw(&mut review, vec![]);
        }
        let before = find(&draw(&mut review, vec![]), "y").expect("The header of y is in view");
        assert!((before.y - first.y).abs() < 0.5, "y stopped at {before:?}");
        for round in ["closed", "opened"] {
            for events in click(folder) {
                draw(&mut review, events);
            }
            let after = find(&draw(&mut review, vec![]), "y").expect("y stays in view");
            assert!(
                (after.y - before.y).abs() < 1.0,
                "The view moved from {before:?} to {after:?} as the folder {round}"
            );
        }

        // Closing the folder of the file in view shows the folder's row in its place.
        review.select(1);
        for _ in 0..3 {
            draw(&mut review, vec![]);
        }
        assert!(find(&draw(&mut review, vec![]), "src/b").is_some());
        for events in click(folder) {
            draw(&mut review, events);
        }
        let output = draw(&mut review, vec![]);
        let row = find(&output, "src").expect("The folder's row in the diff list");
        assert!(row.x > folder.x + 100.0, "The row is the tree's: {row:?}");
        assert!(
            (row.y - first.y).abs() < 1.0,
            "The folder's row is at {row:?}, not at the top of the list ({first:?})"
        );
    }

    #[test]
    fn marking_a_file_viewed_collapses_it_and_counts_it() {
        let ctx = egui::Context::default();
        let mut review = Review::default();
        let mut options = Options::default();
        review.replace(changes(&["a", "b"]));
        review.loaded(0, patch("@@ -1 +1 @@\n-a\n+b\n"));
        let mut draw = |review: &mut Review, events| {
            let mut output = ctx.run_ui(screen(800.0, 500.0, events), |ui| {
                review.show(ui, &mut options)
            });
            output.textures_delta.clear();
            output
        };
        draw(&mut review, vec![]);
        let output = draw(&mut review, vec![]);
        assert!(find(&output, "0 / 2 viewed").is_some());
        let viewed = find(&output, "Viewed").expect("A Viewed checkbox");
        for events in click(viewed) {
            draw(&mut review, events);
        }
        let output = draw(&mut review, vec![]);
        let viewed: Vec<_> = review.files.iter().map(|f| (f.viewed, f.open)).collect();
        assert_eq!(viewed, [(false, true), (true, false)]);
        assert!(find(&output, "1 / 2 viewed").is_some());
    }
}
