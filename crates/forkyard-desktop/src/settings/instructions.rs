//! A small wiki of what agents are told: the user's own instructions, the
//! guide pages agents read when they need them, and what Forkyard says about
//! its own commands. Pages are shown formatted, and every one can be edited.
use super::{card, footnote, markdown, notice, section_label};
use crate::shared::theme;
use eframe::egui::{self, RichText};
use forkyard_protocol::{
    backend::{
        Command, guide,
        instructions::{Editable, Instructions},
    },
    client::{Client, Rpc},
};
use std::sync::mpsc;

const LIST_WIDTH: f32 = 168.0;

#[derive(Default)]
pub(super) struct InstructionsView {
    /// The user's instructions, then guide pages, then Forkyard's own text.
    docs: Vec<Doc>,
    loaded: bool,
    selected: usize,
    /// Show the selected page's Markdown source instead of the formatted page.
    editing: bool,
    /// List Forkyard's own text, which is long and rarely changed.
    show_fixed: bool,
    pending: Option<mpsc::Receiver<Result<Instructions, String>>>,
    error: Option<String>,
}

enum Source {
    /// How the user likes agents to work.
    Yours(Editable),
    /// A guide page as saved, or nothing for one the user is adding.
    Page(Option<guide::Page>),
    /// What Forkyard says about its own commands and limits.
    Forkyard(Editable),
}

struct Doc {
    source: Source,
    /// A guide page's name, which only a new page can change.
    name: String,
    summary: String,
    text: String,
    /// Keep the user's edit although Forkyard's default has changed.
    keep: bool,
    /// Delete this guide page when saving.
    removed: bool,
}

impl Doc {
    fn text(saved: Editable, forkyard: bool) -> Self {
        Self {
            name: String::new(),
            summary: String::new(),
            text: saved.text.clone(),
            source: if forkyard {
                Source::Forkyard(saved)
            } else {
                Source::Yours(saved)
            },
            keep: false,
            removed: false,
        }
    }

    fn page(saved: guide::Page) -> Self {
        Self {
            name: saved.name.clone(),
            summary: saved.content.summary.clone(),
            text: saved.content.text.clone(),
            source: Source::Page(Some(saved)),
            keep: false,
            removed: false,
        }
    }

    fn new_page() -> Self {
        Self {
            source: Source::Page(None),
            name: String::new(),
            summary: String::new(),
            text: "# New page\n\n".into(),
            keep: false,
            removed: false,
        }
    }

    fn title(&self) -> &str {
        match &self.source {
            Source::Yours(saved) | Source::Forkyard(saved) => &saved.title,
            Source::Page(_) if self.name.is_empty() => "New page",
            Source::Page(_) => &self.name,
        }
    }

    fn content(&self) -> guide::Content {
        guide::Content {
            summary: self.summary.clone(),
            text: self.text.clone(),
        }
    }

    fn dirty(&self) -> bool {
        match &self.source {
            Source::Yours(saved) | Source::Forkyard(saved) => self.text != saved.text || self.keep,
            Source::Page(Some(saved)) => {
                self.removed || self.keep || self.content() != saved.content
            }
            Source::Page(None) => !self.removed,
        }
    }

    /// A new page the user discarded before it was ever saved.
    fn discarded(&self) -> bool {
        self.removed && matches!(self.source, Source::Page(None))
    }

    /// Forkyard's own version, as a summary and text.
    fn default(&self) -> Option<(&str, &str)> {
        match &self.source {
            Source::Yours(saved) | Source::Forkyard(saved) => Some(("", &saved.default)),
            Source::Page(Some(saved)) => saved
                .default
                .as_ref()
                .map(|default| (default.summary.as_str(), default.text.as_str())),
            _ => None,
        }
    }

    fn is_default(&self) -> bool {
        self.default()
            .is_some_and(|default| default == (self.summary.trim(), self.text.trim()))
    }

    fn use_default(&mut self) {
        let default = self
            .default()
            .map(|(summary, text)| (summary.to_owned(), text.to_owned()));
        if let Some(default) = default {
            (self.summary, self.text) = default;
        }
    }

    fn default_changed(&self) -> bool {
        match &self.source {
            Source::Yours(saved) | Source::Forkyard(saved) => saved.default_changed,
            Source::Page(Some(saved)) => saved.default_changed,
            _ => false,
        }
    }

    fn file(&self) -> Option<&std::path::Path> {
        match &self.source {
            Source::Yours(saved) | Source::Forkyard(saved) => saved.file.as_deref(),
            Source::Page(Some(saved)) => saved.file.as_deref(),
            _ => None,
        }
    }

    fn save(&mut self, client: &mut Client) -> anyhow::Result<()> {
        match &self.source {
            Source::Yours(saved) | Source::Forkyard(saved) => {
                let forkyard = matches!(self.source, Source::Forkyard(_));
                let saved = client.set_instructions(&saved.id, &saved.text, &self.text)?;
                *self = Self::text(saved, forkyard);
            }
            Source::Page(saved) => {
                let name = self.name.trim().to_owned();
                let content = (!self.removed).then(|| self.content());
                let pages = client.set_guide_page(
                    &name,
                    saved.as_ref().map(|saved| &saved.content),
                    content.as_ref(),
                )?;
                match pages.into_iter().find(|page| page.name == name) {
                    Some(page) => *self = Self::page(page),
                    None => {
                        self.source = Source::Page(None);
                        self.removed = true;
                    }
                }
            }
        }
        Ok(())
    }
}

impl InstructionsView {
    pub(super) fn dirty(&self) -> bool {
        self.docs.iter().any(Doc::dirty)
    }

    pub(super) fn save(&mut self, client: &mut Client) -> anyhow::Result<()> {
        let result = self
            .docs
            .iter_mut()
            .filter(|doc| doc.dirty())
            .try_for_each(|doc| doc.save(client));
        self.tidy();
        result
    }

    /// Forget discarded pages, keeping the selection on the same page.
    fn tidy(&mut self) {
        let before = self.docs[..self.selected.min(self.docs.len())]
            .iter()
            .filter(|doc| doc.discarded())
            .count();
        self.docs.retain(|doc| !doc.discarded());
        self.selected = (self.selected - before).min(self.docs.len().saturating_sub(1));
    }

    fn load(&mut self, rpc: &Rpc, ctx: &egui::Context) {
        let (send, receiver) = mpsc::channel();
        self.pending = Some(receiver);
        let rpc = rpc.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let result = rpc
                .call(Command::Instructions)
                .map_err(|error| format!("{error:#}"));
            let _ = send.send(result);
            ctx.request_repaint();
        });
    }

    pub(super) fn set(&mut self, instructions: Instructions) {
        self.docs = instructions
            .yours
            .into_iter()
            .map(|saved| Doc::text(saved, false))
            .chain(instructions.guide.into_iter().map(Doc::page))
            .chain(
                instructions
                    .forkyard
                    .into_iter()
                    .map(|saved| Doc::text(saved, true)),
            )
            .collect();
        self.loaded = true;
        self.selected = 0;
        self.editing = false;
    }

    pub(super) fn show(&mut self, ui: &mut egui::Ui, rpc: &Rpc) {
        if let Some(pending) = &self.pending {
            match pending.try_recv() {
                Ok(Ok(instructions)) => {
                    self.pending = None;
                    self.set(instructions);
                }
                Ok(Err(error)) => {
                    self.pending = None;
                    self.error = Some(error);
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.pending = None;
                    self.error = Some("Could not read the instructions".into());
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        if let Some(error) = &self.error {
            notice(ui, error, theme::wait());
            if ui.button("Try again").clicked() {
                self.error = None;
            }
            return;
        }
        if !self.loaded {
            if self.pending.is_none() {
                self.load(rpc, ui.ctx());
            }
            theme::working_indicator(ui);
            return;
        }
        self.contents(ui);
    }

    pub(super) fn contents(&mut self, ui: &mut egui::Ui) {
        self.tidy();
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 20.0;
            ui.vertical(|ui| {
                ui.set_width(LIST_WIDTH * crate::settings::view::settings_scale(ui.ctx()));
                self.list(ui);
            });
            ui.vertical(|ui| {
                ui.set_width(ui.available_width());
                if let Some(doc) = self.docs.get_mut(self.selected) {
                    page(ui, self.selected, doc, &mut self.editing);
                }
            });
        });
    }

    fn list(&mut self, ui: &mut egui::Ui) {
        type Kind = fn(&Source) -> bool;
        let groups: [(&str, Kind); 3] = [
            ("Your instructions", |s| matches!(s, Source::Yours(_))),
            ("Guide", |s| matches!(s, Source::Page(_))),
            ("Sent by Forkyard", |s| matches!(s, Source::Forkyard(_))),
        ];
        ui.with_layout(egui::Layout::top_down_justified(egui::Align::LEFT), |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.spacing_mut().button_padding = egui::vec2(8.0, 5.0);
            for (title, kind) in groups {
                if title == "Sent by Forkyard" {
                    let arrow = if self.show_fixed { "⏷" } else { "⏵" };
                    let label =
                        RichText::new(format!("{arrow}  Sent by Forkyard")).color(theme::subtle());
                    if ui
                        .selectable_label(false, label)
                        .on_hover_text(
                            "What Forkyard tells agents about its own commands and limits",
                        )
                        .clicked()
                    {
                        self.show_fixed = !self.show_fixed;
                    }
                } else {
                    section_label(ui, title);
                    ui.add_space(2.0);
                }
                for (at, doc) in self.docs.iter().enumerate() {
                    let hidden = matches!(doc.source, Source::Forkyard(_))
                        && !self.show_fixed
                        && self.selected != at
                        && !doc.dirty();
                    if !kind(&doc.source) || hidden {
                        continue;
                    }
                    let mut label = RichText::new(doc.title());
                    if doc.removed {
                        label = label.strikethrough().color(theme::subtle());
                    } else if doc.dirty() {
                        label = label.color(theme::wait());
                    }
                    if ui.selectable_label(self.selected == at, label).clicked() {
                        if self.selected != at {
                            self.editing = false;
                        }
                        self.selected = at;
                    }
                }
                if title == "Guide"
                    && ui
                        .selectable_label(false, RichText::new("+ New page").color(theme::accent()))
                        .clicked()
                {
                    let at = self
                        .docs
                        .iter()
                        .position(|doc| matches!(doc.source, Source::Forkyard(_)))
                        .unwrap_or(self.docs.len());
                    self.docs.insert(at, Doc::new_page());
                    self.selected = at;
                    self.editing = true;
                }
                ui.add_space(12.0);
            }
        });
    }
}

/// One page: its title, what it is for, and its text to read or edit.
fn page(ui: &mut egui::Ui, at: usize, doc: &mut Doc, editing: &mut bool) {
    let is_page = matches!(doc.source, Source::Page(_));
    // Not the title, which changes while a new page is being named.
    ui.push_id(("instructions_page", at), |ui| {
        ui.horizontal(|ui| {
            let z = crate::settings::view::settings_scale(ui.ctx());
            ui.label(RichText::new(doc.title()).size(18.0 * z).strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if !doc.removed {
                    let label = if *editing { "Preview" } else { "Edit" };
                    if ui.button(label).clicked() {
                        *editing = !*editing;
                    }
                }
            });
        });
        let purpose = match &doc.source {
            Source::Yours(saved) => saved.when.clone(),
            // Forkyard's commands are described here, so a careless
            // edit can leave agents unable to use them.
            Source::Forkyard(saved) => format!(
                "{} Forkyard's commands depend on this text: if agents start misusing them, reset it to the default.",
                saved.when
            ),
            Source::Page(_) if doc.name.trim().is_empty() => {
                "Agents read a guide page only when they need it.".to_owned()
            }
            Source::Page(_) => format!(
                "Agents read this page only when they need it, by running: forkyard guide {}",
                doc.name.trim()
            ),
        };
        ui.add(egui::Label::new(RichText::new(purpose).small().color(theme::subtle())).wrap());
        ui.add_space(8.0);

        if doc.removed {
            notice(ui, "This page is deleted when you save.", theme::wait());
            if ui.button("Keep the page").clicked() {
                doc.removed = false;
            }
            return;
        }
        if doc.default_changed() && !doc.keep && !doc.is_default() {
            notice(
                ui,
                "Forkyard's default has changed since you edited this.",
                theme::wait(),
            );
            ui.horizontal(|ui| {
                if ui.button("Keep mine").clicked() {
                    doc.keep = true;
                }
                if ui.button("Use new default").clicked() {
                    doc.use_default();
                }
            });
            if let Some((_, default)) = doc.default() {
                egui::CollapsingHeader::new("New default").show(ui, |ui| read_only(ui, default));
            }
            ui.add_space(4.0);
        }

        card(ui, |ui| {
            if *editing {
                editor(ui, doc, is_page);
            } else {
                if is_page && !doc.summary.trim().is_empty() {
                    ui.add(
                        egui::Label::new(
                            RichText::new(format!("When to read it: {}", doc.summary.trim()))
                                .italics()
                                .color(theme::subtle()),
                        )
                        .wrap(),
                    );
                    ui.add_space(10.0);
                }
                if doc.text.trim().is_empty() {
                    ui.label(RichText::new("No instructions").color(theme::subtle()));
                } else {
                    markdown::render(ui, &doc.text);
                }
            }
        });
        status(ui, doc);
        ui.add_space(8.0);
        footnote(
            ui,
            "Changes reach new sessions in every project; a session that is already open may keep the instructions it started with. Rules for one project belong in its CLAUDE.md or AGENTS.md.",
        );
    });
}

fn editor(ui: &mut egui::Ui, doc: &mut Doc, is_page: bool) {
    let title = doc.title().to_owned();
    if is_page {
        if matches!(doc.source, Source::Page(None)) {
            ui.label(RichText::new("Name").small().color(theme::subtle()));
            ui.add(
                egui::TextEdit::singleline(&mut doc.name)
                    .desired_width(f32::INFINITY)
                    .hint_text("Lowercase letters, digits and hyphens, such as release-notes"),
            )
            .accessible_name("Page name");
            ui.add_space(4.0);
        }
        ui.label(
            RichText::new("When to read it")
                .small()
                .color(theme::subtle()),
        );
        ui.add(
            egui::TextEdit::singleline(&mut doc.summary)
                .desired_width(f32::INFINITY)
                .hint_text("One sentence, which is all an agent sees until it opens the page"),
        )
        .accessible_name(format!("{title} summary"));
        ui.add_space(4.0);
    }
    let mut layouter = |ui: &egui::Ui, text: &dyn egui::TextBuffer, width: f32| {
        let z = crate::settings::view::settings_scale(ui.ctx());
        ui.fonts_mut(|fonts| fonts.layout_job(markdown::highlight(text.as_str(), width, z)))
    };
    ui.add(
        egui::TextEdit::multiline(&mut doc.text)
            .layouter(&mut layouter)
            .desired_rows(match doc.source {
                Source::Yours(_) => 5,
                _ => 12,
            })
            .desired_width(f32::INFINITY)
            .margin(egui::Margin::symmetric(12, 10))
            .hint_text("No instructions"),
    )
    .accessible_name(format!("{title} instructions"));
}

/// Whether the page is Forkyard's or the user's, and how to go back.
fn status(ui: &mut egui::Ui, doc: &mut Doc) {
    let has_default = doc.default().is_some();
    let is_default = doc.is_default();
    ui.horizontal(|ui| {
        let state = match (&doc.source, has_default) {
            (Source::Page(None), _) => "Not saved yet",
            (_, false) => "Your page",
            _ if is_default => "Forkyard's default",
            _ => "Edited",
        };
        ui.label(RichText::new(state).small().color(theme::subtle()));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if has_default && !is_default && ui.link("Reset to default").clicked() {
                doc.use_default();
            }
            if !has_default && ui.link("Delete page").clicked() {
                doc.removed = true;
            }
            if let Some(file) = doc.file()
                && ui
                    .link("Open file")
                    .on_hover_text(file.display().to_string())
                    .clicked()
            {
                let _ = open::that_detached(file);
            }
        });
    });
}

fn read_only(ui: &mut egui::Ui, text: &str) {
    let z = crate::settings::view::settings_scale(ui.ctx());
    let job = markdown::highlight(text, ui.available_width(), z);
    ui.add(egui::Label::new(job).wrap().selectable(true));
    ui.add_space(6.0);
}
