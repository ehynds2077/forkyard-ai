//! The dialog that brings a conversation started outside Forkyard into it. It
//! works with every agent whose adapter says where its conversations are.
use crate::shared::theme;
use eframe::egui::{self, RichText};
use forkyard_agents::SavedConversation;
use forkyard_core::{Provider, Workspace};
use forkyard_protocol::{backend::Command, client::Rpc};
use std::{path::PathBuf, sync::mpsc};

type Found = Result<Vec<SavedConversation>, String>;

struct Source {
    provider: Provider,
    home: PathBuf,
    pending: Option<mpsc::Receiver<Found>>,
    error: Option<String>,
}

pub struct ImportDialog {
    /// The agents to look in, and the folder each keeps its data in.
    sources: Vec<Source>,
    conversations: Vec<SavedConversation>,
    filter: Option<Provider>,
    rpc: Rpc,
    requested_id: Option<String>,
    query: String,
    selected: usize,
    focus: bool,
    pub error: Option<String>,
}

impl ImportDialog {
    /// Lists every agent's conversations.
    pub fn new(rpc: Rpc, ctx: &egui::Context) -> Self {
        let sources = forkyard_agents::importable()
            .filter_map(|(provider, store)| Some((provider, store.home().ok()?)))
            .collect();
        Self::open(rpc, sources, None, ctx)
    }

    /// Lists one agent's, or brings in the one conversation asked for.
    pub fn from(
        rpc: Rpc,
        provider: Provider,
        home: PathBuf,
        id: Option<String>,
        ctx: &egui::Context,
    ) -> Self {
        Self::open(rpc, vec![(provider, home)], id, ctx)
    }

    fn open(
        rpc: Rpc,
        sources: Vec<(Provider, PathBuf)>,
        requested_id: Option<String>,
        ctx: &egui::Context,
    ) -> Self {
        let mut dialog = Self {
            sources: sources
                .into_iter()
                .map(|(provider, home)| Source {
                    provider,
                    home,
                    pending: None,
                    error: None,
                })
                .collect(),
            conversations: vec![],
            filter: None,
            rpc,
            requested_id,
            query: String::new(),
            selected: 0,
            focus: true,
            error: None,
        };
        dialog.refresh(ctx);
        dialog
    }

    fn refresh(&mut self, ctx: &egui::Context) {
        self.selected = 0;
        self.conversations.clear();
        self.error = None;
        // A slow or unavailable CLI should not prevent browsing another agent.
        for source in &mut self.sources {
            let (sender, receiver) = mpsc::channel();
            let rpc = self.rpc.clone();
            let request = Command::Conversations {
                provider: source.provider,
                home: source.home.clone(),
                id: self.requested_id.clone(),
            };
            let ctx = ctx.clone();
            source.pending = Some(receiver);
            source.error = None;
            std::thread::spawn(move || {
                let _ = sender.send(rpc.call(request).map_err(|error| format!("{error:#}")));
                ctx.request_repaint();
            });
        }
    }

    /// Returns the one conversation that was asked for, once it is found.
    pub fn poll(&mut self) -> Option<SavedConversation> {
        for source in &mut self.sources {
            let Some(pending) = &source.pending else {
                continue;
            };
            match pending.try_recv() {
                Ok(Ok(found)) => {
                    self.conversations.extend(found);
                    self.conversations
                        .sort_by_key(|c| std::cmp::Reverse(c.updated_at));
                }
                Ok(Err(error)) => source.error = Some(error),
                Err(mpsc::TryRecvError::Empty) => continue,
                Err(mpsc::TryRecvError::Disconnected) => {
                    source.error = Some("The list stopped loading. Try Refresh.".into());
                }
            }
            source.pending = None;
            if source.error.is_none() && self.requested_id.take().is_some() {
                return self.conversations.first().cloned();
            }
        }
        None
    }

    /// The folder the agent of a listed conversation keeps its data in.
    pub fn home(&self, conversation: &SavedConversation) -> Option<PathBuf> {
        self.sources
            .iter()
            .find(|source| source.provider == conversation.provider)
            .map(|source| source.home.clone())
    }

    pub fn show(
        &mut self,
        ctx: &egui::Context,
        workspace: &Workspace,
    ) -> (Option<SavedConversation>, bool) {
        let mut open = None;
        let response = theme::modal(ctx, "import_session").show(ctx, |ui| {
            ui.set_width(660.0_f32.min(ctx.content_rect().width() - 64.0));
            ui.heading("Import a session");
            ui.weak("Continue a conversation you started outside Forkyard in its original folder.");
            ui.add_space(8.0);
            let input_id = egui::Id::unique("import_session_search");
            let focused = ui.memory(|memory| memory.has_focus(input_id));
            let (up, down, enter) = ui.input_mut(|i| {
                (
                    focused && i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp),
                    focused && i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown),
                    focused && i.consume_key(egui::Modifiers::NONE, egui::Key::Enter),
                )
            });
            ui.horizontal(|ui| {
                if self.sources.len() > 1 {
                    let before = self.filter;
                    theme::combo_box("import_agent")
                        .selected_text(self.filter.map_or("All agents", Provider::label))
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut self.filter, None, "All agents");
                            for source in &self.sources {
                                ui.selectable_value(&mut self.filter, Some(source.provider), source.provider.label());
                            }
                        });
                    if before != self.filter {
                        self.focus = true;
                        self.selected = 0;
                        self.error = None;
                    }
                }
                let edit = ui.add(
                    egui::TextEdit::singleline(&mut self.query)
                        .id(input_id)
                        .hint_text("Search by name, folder, or session ID…")
                        .desired_width((ui.available_width() - 85.0).max(100.0)),
                );
                if self.focus {
                    edit.request_focus();
                    self.focus = false;
                }
                if edit.changed() {
                    self.selected = 0;
                }
                if ui
                    .add_enabled(self.sources.iter().all(|s| s.pending.is_none()), egui::Button::new("Refresh"))
                    .clicked()
                {
                    self.refresh(ctx);
                }
            });
            let words = self
                .query
                .to_lowercase()
                .split_whitespace()
                .map(str::to_owned)
                .collect::<Vec<_>>();
            let sources = self.sources.iter().filter(|s| self.filter.is_none_or(|p| p == s.provider));
            let loading = sources.clone().any(|s| s.pending.is_some());
            let matches = self.conversations.iter()
                .filter(|c| self.filter.is_none_or(|p| p == c.provider))
                .filter(|conversation| {
                    if words.is_empty() {
                        return true;
                    }
                    let text = format!(
                        "{} {} {} {}",
                        conversation.provider.label(),
                        conversation.title(),
                        conversation.cwd.display(),
                        conversation.id
                    )
                    .to_lowercase();
                    words.iter().all(|word| text.contains(word))
                })
                .collect::<Vec<_>>();
            self.selected = self.selected.min(matches.len().saturating_sub(1));
            if !matches.is_empty() {
                if up {
                    self.selected = self.selected.saturating_sub(1);
                }
                if down {
                    self.selected = (self.selected + 1).min(matches.len() - 1);
                }
                if enter && !loading {
                    open = Some(matches[self.selected].clone());
                }
            }
            ui.add_space(8.0);
            egui::ScrollArea::vertical()
                .id_salt("import_session_results")
                .max_height((ctx.content_rect().height() - 330.0).clamp(130.0, 360.0))
                .show(ui, |ui| {
                    if loading {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label("Looking for saved conversations…");
                        });
                        return;
                    } else if matches.is_empty() {
                        ui.label(if words.is_empty() {
                            "No saved conversations found."
                        } else {
                            "No matching sessions."
                        });
                        ui.weak("Try another search, or refresh after starting a conversation.");
                    }
                    for (index, conversation) in matches.iter().enumerate() {
                        let (rect, response) = ui.allocate_exact_size(
                            egui::vec2(ui.available_width(), 60.0),
                            egui::Sense::click(),
                        );
                        let selected = self.selected == index;
                        let title = conversation.title();
                        let existing = workspace.sessions.iter().any(|s| {
                            s.provider == conversation.provider
                                && s.provider_session_id.as_deref() == Some(&conversation.id)
                        });
                        response.widget_info(|| {
                            egui::WidgetInfo::selected(
                                egui::Role::Button,
                                ui.is_enabled(),
                                selected,
                                format!("{title}, {}", conversation.cwd.display()),
                            )
                        });
                        ui.painter().rect_filled(
                            rect,
                            7,
                            if selected {
                                theme::select()
                            } else if response.hovered() {
                                theme::hover()
                            } else {
                                egui::Color32::TRANSPARENT
                            },
                        );
                        let age = if existing {
                            "In Forkyard".into()
                        } else {
                            updated_label(conversation.updated_at)
                        };
                        let label = ui.painter().text(
                            rect.right_top() + egui::vec2(-10.0, 10.0),
                            egui::Align2::RIGHT_TOP,
                            format!("{} · {age}", conversation.provider.label()),
                            egui::FontId::proportional(11.0),
                            theme::subtle(),
                        );
                        for (text, size, y, width, color) in [
                            (title, 14.0, 8.0, rect.width() - label.width() - 30.0, theme::title()),
                            (
                                conversation.cwd.display().to_string(),
                                12.0,
                                33.0,
                                rect.width() - 20.0,
                                theme::subtle(),
                            ),
                        ] {
                            let galley =
                                egui::WidgetText::from(RichText::new(text).size(size).color(color))
                                    .into_galley(
                                        ui,
                                        Some(egui::TextWrapMode::Truncate),
                                        width.max(20.0),
                                        egui::FontId::proportional(size),
                                    );
                            ui.painter()
                                .galley(rect.min + egui::vec2(10.0, y), galley, color);
                        }
                        if selected && (up || down) {
                            response.scroll_to_me(Some(egui::Align::Center));
                        }
                        if response.clicked() {
                            self.selected = index;
                        }
                        if response.double_clicked() {
                            open = Some((*conversation).clone());
                        }
                        response.on_hover_text(format!("{}\n{}", conversation.cwd.display(), conversation.id));
                    }
                });
            if let Some(error) = &self.error {
                ui.colored_label(theme::red(), error);
            } else if matches.is_empty() {
                for source in sources {
                    if let Some(error) = &source.error {
                        ui.colored_label(theme::red(), format!("{} · {error}", source.provider.label()));
                    }
                }
            }
            ui.add_space(8.0);
            ui.separator();
            ui.weak("If it is still open in another terminal, exit it there before you choose Resume in Forkyard.");
            ui.horizontal(|ui| {
                if ui.button("Cancel").clicked() {
                    ui.close();
                }
                if ui
                    .add_enabled(
                        !matches.is_empty() && !loading,
                        theme::primary("Open in Forkyard"),
                    )
                    .clicked()
                {
                    open = Some(matches[self.selected].clone());
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let plural = if matches.len() == 1 { "" } else { "s" };
                    ui.label(
                        RichText::new(format!("{} session{plural}", matches.len()))
                            .small()
                            .color(theme::subtle()),
                    );
                });
            });
            egui::CollapsingHeader::new("Import from inside the conversation").show(ui, |ui| {
                ui.weak("Ask the agent to run this command in the conversation you want to bring here:");
                for source in &self.sources {
                    let agent = forkyard_agents::adapter(source.provider).executable_name();
                    let command = format!("forkyard open {agent} --current");
                    ui.horizontal(|ui| {
                        ui.monospace(&command);
                        if ui.small_button("Copy").clicked() {
                            ui.ctx().copy_text(command.clone());
                        }
                    });
                    ui.weak(format!("Its saved conversations are in {}", source.home.display()));
                }
            });
        });
        (open, response.should_close())
    }
}

/// The agents a conversation can be imported from, as a list to read.
pub fn importable_agents() -> String {
    forkyard_agents::importable()
        .map(|(provider, _)| provider.label())
        .collect::<Vec<_>>()
        .join(", ")
}

fn updated_label(updated: i64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or_default();
    let age = now.saturating_sub(updated.max(0) as u64);
    match age {
        0..60 => "Just now".into(),
        60..3600 => format!("{}m ago", age / 60),
        3600..86400 => format!("{}h ago", age / 3600),
        _ => format!("{}d ago", age / 86400),
    }
}
