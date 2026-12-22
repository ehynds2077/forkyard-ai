use super::{widgets, zoom, zoom_style};
use crate::shared::theme;
use eframe::egui;
use forkyard_git::changes::{BranchRefs, Comparison};

#[derive(Clone, Copy, Default, Eq, PartialEq)]
pub(super) enum Mode {
    #[default]
    Branches,
    Unstaged,
}

/// What is typed into a branch selector to narrow its list.
#[derive(Default)]
struct Search {
    query: String,
    /// The selector was closed when last drawn, so the field takes the keyboard as it opens.
    closed: bool,
}

#[derive(Default)]
pub(super) struct Controls {
    pub mode: Mode,
    pub branches: Option<BranchRefs>,
    base: Option<String>,
    // None follows the checkout's HEAD, including a detached HEAD.
    head: Option<String>,
    base_search: Search,
    head_search: Search,
}

impl Controls {
    pub fn set_branches(&mut self, branches: BranchRefs, preferred: Option<&str>) {
        if self.base.is_none() {
            let find = |name: &str| {
                if let Some(r) = branches
                    .names
                    .iter()
                    .find(|r| *r == name || short_name(r) == name)
                {
                    return Some(r.clone());
                }
                // A project target can exist only as a fetched remote branch.
                let mut remotes = branches.names.iter().filter(|r| {
                    r.strip_prefix("refs/remotes/")
                        .and_then(|s| s.split_once('/'))
                        .is_some_and(|(_, branch)| branch == name)
                });
                let first = remotes.next()?;
                remotes.next().is_none().then(|| first.clone())
            };
            self.base = match preferred {
                Some(name) => find(name),
                None => find("main")
                    .or_else(|| find("master"))
                    .or_else(|| branches.current.clone()),
            };
        }
        self.branches = Some(branches);
    }

    pub fn selection(&self) -> Option<Comparison> {
        Some(match self.mode {
            Mode::Unstaged => Comparison::Unstaged,
            Mode::Branches if self.branches.as_ref().is_none_or(|r| r.names.is_empty()) => {
                return None;
            }
            Mode::Branches => Comparison::Branches {
                base: self.base.clone()?,
                head: self.head.clone().unwrap_or_else(|| "HEAD".into()),
            },
        })
    }

    pub fn show(&mut self, ui: &mut egui::Ui) {
        let z = zoom(ui.ctx());
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(8.0, 6.0) * z;
            widgets::segmented(
                ui,
                "mode",
                &mut self.mode,
                &[
                    (
                        Mode::Branches,
                        "Branches",
                        "Committed changes on the compare branch since its common ancestor with the base",
                    ),
                    (
                        Mode::Unstaged,
                        "Unstaged",
                        "Compare files on disk with the staging area. Includes untracked files.",
                    ),
                ],
            );
            match self.mode {
                Mode::Branches => {
                    let Some(branches) = &self.branches else {
                        return;
                    };
                    if branches.names.is_empty() {
                        note(
                            ui,
                            "No branches to compare yet. Open Unstaged to review working files.",
                        );
                        return;
                    }
                    // Beside the mode buttons where both selectors fit there, otherwise on
                    // the next line. A wrapping row reports its whole width as available.
                    let row = ui.max_rect();
                    let beside = row.right() - ui.cursor().min.x;
                    let room = if beside >= 260.0 * z {
                        beside
                    } else {
                        row.width()
                    };
                    let width = ((room - 40.0 * z) * 0.5).clamp(110.0 * z, 240.0 * z);
                    picker(
                        ui,
                        ("base", "Branch to merge into"),
                        width,
                        branches,
                        &mut self.base,
                        &mut self.base_search,
                        false,
                    );
                    ui.label(egui::RichText::new("←").color(theme::subtle()));
                    picker(
                        ui,
                        ("compare", "Branch whose committed changes you want to review"),
                        width,
                        branches,
                        &mut self.head,
                        &mut self.head_search,
                        true,
                    );
                }
                Mode::Unstaged => {
                    note(
                        ui,
                        "Working files compared with the staging area, including untracked files.",
                    );
                }
            }
        });
    }
}

fn short_name(reference: &str) -> &str {
    reference
        .strip_prefix("refs/heads/")
        .or_else(|| reference.strip_prefix("refs/remotes/"))
        .unwrap_or(reference)
}

/// What the chosen mode compares, beside the mode buttons.
fn note(ui: &mut egui::Ui, text: &str) {
    let size = 12.5 * zoom(ui.ctx());
    ui.label(egui::RichText::new(text).color(theme::subtle()).size(size));
}

/// A branch selector labelled the way a pull request names its two sides.
fn picker(
    ui: &mut egui::Ui,
    (side, hint): (&'static str, &str),
    width: f32,
    refs: &BranchRefs,
    selected: &mut Option<String>,
    search: &mut Search,
    allow_head: bool,
) {
    let z = zoom(ui.ctx());
    let current = refs.current.as_deref().map_or_else(
        || "Current checkout (HEAD)".into(),
        |name| format!("{} (current)", short_name(name)),
    );
    let text = selected
        .as_deref()
        .map(short_name)
        .unwrap_or(if allow_head {
            &current
        } else {
            "Choose a branch…"
        });
    let font = egui::FontId::proportional(12.0 * z);
    let mut label = egui::text::LayoutJob::default();
    label.append(
        &format!("{side}: "),
        0.0,
        egui::TextFormat::simple(font.clone(), theme::subtle()),
    );
    label.append(text, 0.0, egui::TextFormat::simple(font, theme::title()));
    let popup = theme::search_combo_box(side)
        .width(width)
        // The list below scrolls by itself, so that the field stays above it.
        .height(f32::INFINITY)
        .truncate()
        .selected_text(label)
        .show_ui(ui, |ui| {
            // Branches at the size of the selector, not of a menu: more of them fit.
            let style = ui.style_mut();
            for kind in [egui::TextStyle::Body, egui::TextStyle::Button] {
                if let Some(font) = style.text_styles.get_mut(&kind) {
                    font.size = 12.5;
                }
            }
            style.spacing.interact_size.y = 22.0;
            zoom_style(ui, z);
            let field = ui.add(
                egui::TextEdit::singleline(&mut search.query)
                    .hint_text("Find branch…")
                    .desired_width(f32::INFINITY),
            );
            if std::mem::take(&mut search.closed) {
                field.request_focus();
            }
            // Enter takes the first branch listed.
            let mut entered = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let needle = search.query.trim().to_lowercase();
            let mut any = false;
            egui::ScrollArea::vertical()
                .max_height(300.0 * z)
                .show(ui, |ui| {
                    let mut choice = |ui: &mut egui::Ui, name: &str, value: Option<&String>| {
                        any = true;
                        let chosen = ui
                            .selectable_label(selected.as_ref() == value, name)
                            .clicked();
                        if chosen || std::mem::take(&mut entered) {
                            *selected = value.cloned();
                            ui.close();
                        }
                    };
                    if allow_head && current.to_lowercase().contains(&needle) {
                        choice(ui, &current, None);
                    }
                    for (prefix, label) in [
                        ("refs/heads/", "Local"),
                        ("refs/remotes/", "Remote (cached)"),
                    ] {
                        let mut heading = false;
                        for r in &refs.names {
                            let Some(name) = r.strip_prefix(prefix) else {
                                continue;
                            };
                            if !name.to_lowercase().contains(&needle) {
                                continue;
                            }
                            if !heading {
                                ui.weak(label);
                                heading = true;
                            }
                            choice(ui, name, Some(r));
                        }
                    }
                    if !any {
                        ui.weak("No matching branches");
                    }
                });
            if entered {
                // Nothing matched, so the field keeps the keyboard for another try.
                field.request_focus();
            }
        });
    popup.response.on_hover_text(hint);
    if popup.inner.is_none() {
        search.query.clear();
        search.closed = true;
    }
}
