//! The Settings dialog. `view` holds the preferences its View page edits, which
//! the rest of the app reads.
mod cli_versions;
mod instructions;
mod looks;
mod markdown;
pub mod session_host;
pub mod view;
mod worktrees;
use crate::{app::update::release, session::form, shared::theme};
use cli_versions::CliVersions;
use eframe::egui::{self, Color32, RichText, Stroke};
use forkyard_core::{AgentPreset, Provider};
use forkyard_protocol::backend::PairingStatus;
use forkyard_protocol::client::Client;
use session_host::{Restart, SessionHost};
use view::{ProjectTree, SidebarItem, ViewSettings};
pub(crate) use worktrees::disk_usage::allocated_bytes;

pub enum SettingsAction {
    Update(release::Action),
    Save,
    OpenSession(forkyard_core::SessionId),
    Cancel,
    EnableCompanion,
    BeginPairing,
    CancelPairing,
    RestartHost { when_idle: bool },
    CancelHostRestart,
}

/// Categories listed in the dialog's sidebar.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum SettingsPage {
    General,
    View,
    Agents,
    Instructions,
    Worktrees,
    Companion,
    Host,
    About,
}

impl SettingsPage {
    const ALL: [Self; 8] = [
        Self::General,
        Self::View,
        Self::Agents,
        Self::Instructions,
        Self::Worktrees,
        Self::Companion,
        Self::Host,
        Self::About,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::View => "View",
            Self::Agents => "Agent CLIs",
            Self::Instructions => "Instructions",
            Self::Worktrees => "Worktrees",
            Self::Companion => "iPhone",
            Self::Host => "Session host",
            Self::About => "About",
        }
    }

    fn subtitle(self) -> &'static str {
        match self {
            Self::General => "Defaults for new agent sessions.",
            Self::View => "How Forkyard looks on this computer.",
            Self::Agents => "Coding agent command-line tools installed on this computer.",
            Self::Instructions => "What Forkyard tells your agents about how to work.",
            Self::Worktrees => "Forkyard-managed checkouts in your registered repositories.",
            Self::Companion => "Follow and answer your agents from the Forkyard iOS app.",
            Self::Host => "The background service that runs your agents and terminals.",
            Self::About => "The build of Forkyard you are running.",
        }
    }

    /// Names accepted by `forkyard screenshot --view settings:PAGE`.
    pub fn parse(name: &str) -> Option<Self> {
        let name = name.trim().to_ascii_lowercase();
        Self::ALL.into_iter().find(|page| {
            let id = match page {
                Self::General => "general",
                Self::View => "view",
                Self::Agents => "agents",
                Self::Instructions => "instructions",
                Self::Worktrees => "worktrees",
                Self::Companion => "iphone",
                Self::Host => "host",
                Self::About => "about",
            };
            id == name
        })
    }
}

pub struct SettingsDialog {
    default_provider: Option<Provider>,
    initial_default_provider: Option<Provider>,
    /// The saved preset new sessions start with, by name. `default_provider`
    /// is then its agent.
    default_preset: Option<String>,
    initial_default_preset: Option<String>,
    presets: Vec<AgentPreset>,
    default_worktree: bool,
    initial_default_worktree: bool,
    view: ViewSettings,
    initial_view: ViewSettings,
    pub error: Option<String>,
    cli_versions: CliVersions,
    copied_update: Option<Provider>,
    pub page: SettingsPage,
    instructions: instructions::InstructionsView,
    /// Closing was attempted while instruction edits were unsaved.
    keep_open: bool,
    worktrees: worktrees::WorktreesView,
    /// Restart now was chosen while work was in progress; ask before interrupting it.
    confirm_host_restart: bool,
    /// The size Settings is drawn at: the chosen one, once its slider is let go.
    shown_scale: f32,
    /// The Settings size slider is being dragged.
    holding_scale: bool,
}

const SIDEBAR_WIDTH: f32 = 212.0;
const FOOTER_HEIGHT: f32 = 64.0;
const RADIUS: u8 = 14;

impl SettingsDialog {
    pub fn new(
        default_provider: Option<Provider>,
        default_worktree: bool,
        view: ViewSettings,
    ) -> Self {
        Self {
            default_provider,
            initial_default_provider: default_provider,
            default_preset: None,
            initial_default_preset: None,
            presets: vec![],
            default_worktree,
            initial_default_worktree: default_worktree,
            initial_view: view.clone(),
            shown_scale: view.settings_scale,
            holding_scale: false,
            view,
            error: None,
            cli_versions: CliVersions::new(),
            copied_update: None,
            page: SettingsPage::General,
            instructions: Default::default(),
            keep_open: false,
            worktrees: Default::default(),
            confirm_host_restart: false,
        }
    }

    /// Offer the saved presets as defaults, beside the agents.
    pub fn with_presets(mut self, presets: &[AgentPreset], default: Option<&AgentPreset>) -> Self {
        self.presets = presets.to_vec();
        self.default_preset = default.map(|preset| preset.name.clone());
        self.initial_default_preset = self.default_preset.clone();
        self
    }

    fn dirty(&self) -> bool {
        SettingsPage::ALL
            .into_iter()
            .any(|page| self.page_dirty(page))
    }

    fn page_dirty(&self, page: SettingsPage) -> bool {
        match page {
            SettingsPage::General => {
                self.default_agent_changed()
                    || self.default_worktree != self.initial_default_worktree
            }
            SettingsPage::View => self.view != self.initial_view,
            SettingsPage::Instructions => self.instructions.dirty(),
            _ => false,
        }
    }

    fn default_agent_changed(&self) -> bool {
        self.default_provider != self.initial_default_provider
            || self.default_preset != self.initial_default_preset
    }

    pub fn save(&mut self, client: &mut Client, view: &mut ViewSettings) -> anyhow::Result<()> {
        if self.page_dirty(SettingsPage::View) {
            self.view.save(&client.data_root)?;
            *view = self.view.clone();
            self.initial_view = self.view.clone();
        }
        self.instructions.save(client)?;
        let worktree = (self.default_worktree != self.initial_default_worktree)
            .then_some(self.default_worktree);
        if self.default_agent_changed() {
            client.set_session_defaults(
                self.default_provider,
                self.default_preset.as_deref(),
                worktree,
            )
        } else if let Some(enabled) = worktree {
            client.set_default_worktree(enabled)
        } else {
            Ok(())
        }
    }

    pub fn show(
        &mut self,
        ctx: &egui::Context,
        client: &Client,
        provider: Provider,
        host: &SessionHost,
        releases: &release::Releases,
    ) -> Option<SettingsAction> {
        if self.cli_versions.poll() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
        let mut action = None;
        // The size being chosen shows at once, except while its slider is held,
        // where the slider would move under the pointer.
        if !self.holding_scale {
            self.shown_scale = self.view.settings_scale;
        }
        let z = self.shown_scale;
        let frame = egui::Frame::window(&ctx.style_of(egui::Theme::Dark))
            .fill(theme::surface())
            .corner_radius(RADIUS)
            .inner_margin(0.0);
        let response = crate::settings::view::with_settings_scale(ctx, z, || {
            theme::modal(ctx, "app_settings")
            .frame(frame)
            .show(ctx, |ui| {
                let screen = ctx.content_rect().size();
                // Most of the window, within sizes that still read as a dialog.
                let size = egui::vec2(
                    (screen.x * 0.86).clamp(760.0, 1180.0).min(screen.x - 32.0),
                    (screen.y * 0.86).clamp(520.0, 860.0).min(screen.y - 32.0),
                )
                .max(egui::vec2(320.0, 240.0));
                ui.set_width(size.x);
                ui.set_height(size.y);
                crate::settings::view::scale_style(ui, z);
                ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0) * z;

                egui::Panel::left("settings_nav")
                    .exact_size(SIDEBAR_WIDTH * z)
                    .resizable(false)
                    .frame(
                        egui::Frame::new()
                            .fill(theme::inset())
                            .corner_radius(egui::CornerRadius {
                                nw: RADIUS,
                                sw: RADIUS,
                                ne: 0,
                                se: 0,
                            })
                            .inner_margin(egui::Margin {
                                left: 12,
                                right: 12,
                                top: 20,
                                bottom: 16,
                            }),
                    )
                    .show(ui, |ui| self.sidebar(ui));

                egui::Panel::bottom("settings_footer")
                    .exact_size(FOOTER_HEIGHT * z)
                    .resizable(false)
                    .frame(egui::Frame::new().inner_margin(egui::Margin::symmetric(28, 14)))
                    .show(ui, |ui| {
                        if let Some(a) = self.footer(ui) {
                            action = Some(a);
                        }
                    });

                egui::Frame::new()
                    .inner_margin(egui::Margin {
                        left: 32,
                        right: 24,
                        top: 22,
                        bottom: 0,
                    })
                    .show(ui, |ui| {
                        ui.set_min_size(ui.available_size());
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(self.page.label()).size(22.0 * z).strong());
                            form::close_button(ui);
                        });
                        ui.label(RichText::new(self.page.subtitle()).color(theme::subtle()));
                        ui.add_space(10.0);
                        if let Some(error) = &self.error {
                            notice(ui, error, theme::wait());
                        }
                        self.keep_open &= self.instructions.dirty();
                        if self.keep_open {
                            notice(
                                ui,
                                "Your instructions have unsaved changes. Save them, or choose Cancel to discard them.",
                                theme::wait(),
                            );
                        }
                        egui::ScrollArea::vertical()
                            .id_salt(("settings_page", self.page))
                            .auto_shrink([false, false])
                            .min_scrolled_height(0.0)
                            .show(ui, |ui| {
                                // Instructions has its own list of pages beside the text.
                                let width = z * if self.page == SettingsPage::Instructions {
                                    940.0_f32
                                } else {
                                    720.0
                                };
                                ui.set_max_width(width.min(ui.available_width()));
                                ui.add_space(4.0);
                                let page_action = match self.page {
                                    SettingsPage::General => {
                                        self.general(ui);
                                        None
                                    }
                                    SettingsPage::View => {
                                        self.view(ui);
                                        None
                                    }
                                    SettingsPage::Agents => {
                                        self.cli_updates(ui);
                                        None
                                    }
                                    SettingsPage::Instructions => {
                                        self.instructions.show(ui, &client.rpc());
                                        None
                                    }
                                    SettingsPage::Worktrees => {
                                        theme::compact_style(ui);
                                        crate::settings::view::scale_style(ui, z);
                                        self.worktrees.show(ui, &client.rpc(), provider);
                                        self.worktrees
                                            .take_opened()
                                            .map(SettingsAction::OpenSession)
                                    }
                                    SettingsPage::Companion => {
                                        companion(ui, client.companion_enabled, &client.pairing)
                                    }
                                    SettingsPage::Host => self.session_host(ui, host),
                                    SettingsPage::About => {
                                        about(ui, releases, self.dirty()).map(SettingsAction::Update)
                                    }
                                };
                                if page_action.is_some() {
                                    action = page_action;
                                }
                                ui.add_space(16.0);
                            });
                    });
            })
        });
        if response.should_close() {
            action = self.close();
        }
        action
    }

    /// Esc or a stray click must not discard text the user wrote.
    fn close(&mut self) -> Option<SettingsAction> {
        self.keep_open = self.instructions.dirty();
        (!self.keep_open).then_some(SettingsAction::Cancel)
    }

    fn sidebar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.add_space(6.0);
            let z = crate::settings::view::settings_scale(ui.ctx());
            theme::brand_mark(ui, 24.0 * z);
            ui.label(RichText::new("Settings").size(17.0 * z).strong());
        });
        let z = crate::settings::view::settings_scale(ui.ctx());
        ui.add_space(14.0 * z);
        ui.spacing_mut().item_spacing.y = 2.0 * z;
        for page in SettingsPage::ALL {
            let changed = self.page_dirty(page);
            if nav_item(ui, page, self.page == page, changed).clicked() {
                self.page = page;
            }
        }
        ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
            let commit = env!("FORKYARD_BUILD_COMMIT");
            let text = format!(
                "{} · {}",
                &commit[..commit.len().min(7)],
                env!("FORKYARD_BUILD_BRANCH"),
            );
            ui.horizontal(|ui| {
                ui.add_space(8.0);
                ui.add(
                    egui::Label::new(
                        RichText::new(&text)
                            .small()
                            .monospace()
                            .color(theme::subtle()),
                    )
                    .truncate(),
                )
                .on_hover_text(format!("Installed build: {text}"));
            });
        });
    }

    fn footer(&mut self, ui: &mut egui::Ui) -> Option<SettingsAction> {
        let mut action = None;
        ui.horizontal_centered(|ui| {
            if self.dirty() {
                theme::dot(ui, theme::wait());
                ui.label(RichText::new("Unsaved changes").color(theme::subtle()));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if self.dirty() {
                    if ui.add(theme::primary("Save changes")).clicked() {
                        action = Some(SettingsAction::Save);
                    }
                    if ui
                        .add(egui::Button::new("Cancel").min_size(egui::vec2(
                            0.0,
                            36.0 * crate::settings::view::settings_scale(ui.ctx()),
                        )))
                        .clicked()
                    {
                        action = Some(SettingsAction::Cancel);
                    }
                } else if ui
                    .add(egui::Button::new("Done").min_size(
                        egui::vec2(76.0, 36.0) * crate::settings::view::settings_scale(ui.ctx()),
                    ))
                    .clicked()
                {
                    action = Some(SettingsAction::Cancel);
                }
            });
        });
        action
    }

    /// The tree being chosen, which the sidebar shows before it is saved.
    pub fn project_tree(&self) -> ProjectTree {
        self.view.project_tree
    }

    /// The size being chosen, which the sidebar shows before it is saved.
    pub fn dashboard_badge_size(&self) -> f32 {
        self.view.dashboard_badge_size
    }

    /// The shift being chosen, which the whole window wears before it is saved.
    pub fn shift(&self) -> theme::Shift {
        self.view.shift
    }

    fn view(&mut self, ui: &mut egui::Ui) {
        use crate::settings::view::{
            DEFAULT_BADGE_SIZE, DEFAULT_TERMINAL_FONT, MAX_BADGE_SIZE, MAX_TERMINAL_FONT,
            MIN_BADGE_SIZE, MIN_TERMINAL_FONT, clamp_terminal_font,
        };
        section_label(ui, "Appearance");
        card(ui, |ui| {
            let tiles =
                |ui: &mut egui::Ui, name: &str, body: &mut dyn FnMut(&mut egui::Ui, f32)| {
                    ui.label(RichText::new(name).strong());
                    let width = ((ui.available_width() - 8.0) / 2.0)
                        .floor()
                        .clamp(110.0, 190.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        body(ui, width);
                    });
                };
            tiles(ui, "Theme", &mut |ui, width| {
                for shift in theme::Shift::ALL {
                    if shift.choice(ui, width, self.view.shift == shift).clicked() {
                        self.view.shift = shift;
                    }
                }
            });
            ui.add_space(6.0);
            tiles(ui, "Project tree", &mut |ui, width| {
                for tree in ProjectTree::ALL {
                    if tree
                        .choice(ui, width, self.view.project_tree == tree)
                        .clicked()
                    {
                        self.view.project_tree = tree;
                    }
                }
            });
        });
        ui.add_space(14.0);
        section_label(ui, "Sidebar");
        card(ui, |ui| {
            let mut first = true;
            for item in SidebarItem::ALL {
                if !std::mem::take(&mut first) {
                    row_divider(ui);
                }
                setting_row(ui, item.label(), item.description(), |ui| {
                    let mut shown = !self.view.is_hidden(item);
                    let label = format!("Show {} in the sidebar", item.label());
                    if toggle(ui, &mut shown, &label).changed() {
                        self.view.set_hidden(item, !shown);
                    }
                });
            }
            row_divider(ui);
            setting_row(
                ui,
                "Factory floor",
                "The animated scene at the foot of the sidebar",
                |ui| {
                    toggle(
                        ui,
                        &mut self.view.sidebar_factory,
                        "Show the factory floor in the sidebar",
                    );
                },
            );
            row_divider(ui);
            slider_row(
                ui,
                "Dashboard badges",
                "The size of the green ring and the yellow badge.",
                &mut self.view.dashboard_badge_size,
                MIN_BADGE_SIZE..=MAX_BADGE_SIZE,
                1.0,
                DEFAULT_BADGE_SIZE,
                " pt",
            );
            ui.add_space(6.0);
            dashboard_sample(ui, self.view.dashboard_badge_size);
        });
        footnote(
            ui,
            "You can also right-click a sidebar tab to choose which tabs to show. Search still opens hidden tabs. Manager sessions stay on the Dashboard.",
        );
        section_label(ui, "Terminal");
        card(ui, |ui| {
            setting_row(
                ui,
                "Text size",
                "Used by every terminal and agent pane.",
                |ui| {
                    let size = &mut self.view.terminal_font_size;
                    if ui
                        .add_enabled(*size < MAX_TERMINAL_FONT, egui::Button::new("+"))
                        .on_hover_text("Larger")
                        .clicked()
                    {
                        *size = clamp_terminal_font(*size + 1.0);
                    }
                    ui.add(
                        egui::DragValue::new(size)
                            .range(MIN_TERMINAL_FONT..=MAX_TERMINAL_FONT)
                            .speed(0.1)
                            .fixed_decimals(0)
                            .suffix(" pt"),
                    );
                    *size = clamp_terminal_font(*size);
                    if ui
                        .add_enabled(*size > MIN_TERMINAL_FONT, egui::Button::new("−"))
                        .on_hover_text("Smaller")
                        .clicked()
                    {
                        *size = clamp_terminal_font(*size - 1.0);
                    }
                },
            );
            ui.add_space(6.0);
            // A sample at the chosen size, so the change is visible before saving.
            egui::Frame::new()
                .fill(theme::inset())
                .stroke(Stroke::new(1.0, theme::edge()))
                .corner_radius(8)
                .inner_margin(egui::Margin::symmetric(12, 10))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.spacing_mut().item_spacing.y = 2.0;
                    let font = egui::FontId::monospace(self.view.terminal_font_size);
                    for (text, color) in [
                        ("$ cargo test --workspace", theme::title()),
                        ("   Compiling forkyard v0.1.0", theme::live()),
                        ("test result: ok. 142 passed; 0 failed", theme::subtle()),
                    ] {
                        ui.add(
                            egui::Label::new(RichText::new(text).font(font.clone()).color(color))
                                .truncate(),
                        );
                    }
                });
            if self.view.terminal_font_size != DEFAULT_TERMINAL_FONT {
                ui.add_space(2.0);
                if ui
                    .link(format!("Reset to {DEFAULT_TERMINAL_FONT:.0} pt"))
                    .clicked()
                {
                    self.view.terminal_font_size = DEFAULT_TERMINAL_FONT;
                }
            }
        });
        let mut note =
            "⌘+ and ⌘− still adjust a single terminal; ⌘0 returns it to this size.".to_owned();
        for adapter in forkyard_agents::adapters() {
            let smaller = -adapter.terminal_size_offset();
            if smaller > 0.0 {
                note.push_str(&format!(
                    " {} agent panes stay {smaller} pt smaller to fit its wider layout.",
                    adapter.provider().label()
                ));
            }
        }
        footnote(ui, &note);
        section_label(ui, "Size");
        card(ui, |ui| {
            self.holding_scale = scale_row(
                ui,
                "Settings",
                "Text and spacing in this window. It changes when you let go.",
                &mut self.view.settings_scale,
            )
            .dragged();
            row_divider(ui);
            scale_row(
                ui,
                "Todos",
                "Text and spacing in the Todos tab of every session and project.",
                &mut self.view.todos_scale,
            );
            row_divider(ui);
            scale_row(
                ui,
                "Changes",
                "Text and spacing in every session’s Changes tab.",
                &mut self.view.changes_scale,
            );
            ui.add_space(8.0);
            // The tab's own rows at the chosen size, so the change is visible before saving.
            crate::changes::sample(ui, self.view.changes_scale);
        });
    }

    fn general(&mut self, ui: &mut egui::Ui) {
        section_label(ui, "New sessions");
        card(ui, |ui| {
            setting_row(
                ui,
                "Default agent",
                "With no preference, new sessions start with the agent or preset you last used in this window.",
                |ui| {
                    let Self {
                        default_provider,
                        default_preset,
                        presets,
                        ..
                    } = self;
                    let selected = default_preset
                        .as_deref()
                        .or(default_provider.map(Provider::label))
                        .unwrap_or("No preference")
                        .to_owned();
                    theme::combo_box("default_agent")
                        .selected_text(selected)
                        .width(ui.available_width().min(190.0))
                        // Room for the agents and a few presets before it scrolls.
                        .height(420.0)
                        .truncate()
                        .show_ui(ui, |ui| {
                            let agents = std::iter::once(None).chain(
                                forkyard_agents::adapters()
                                    .iter()
                                    .map(|adapter| Some(adapter.provider())),
                            );
                            for agent in agents {
                                let chosen = default_preset.is_none() && *default_provider == agent;
                                let name = agent.map_or("No preference", Provider::label);
                                if ui.selectable_label(chosen, name).clicked() {
                                    *default_provider = agent;
                                    *default_preset = None;
                                }
                            }
                            if presets.is_empty() {
                                return;
                            }
                            ui.separator();
                            ui.label(RichText::new("Presets").small().color(theme::subtle()));
                            for preset in presets.iter() {
                                let chosen = default_preset.as_deref() == Some(&preset.name);
                                if ui
                                    .selectable_label(chosen, &preset.name)
                                    .on_hover_text(form::summary(preset))
                                    .clicked()
                                {
                                    *default_provider = Some(preset.provider);
                                    *default_preset = Some(preset.name.clone());
                                }
                            }
                        })
                        .response
                        .accessible_name("Default agent");
                },
            );
            row_divider(ui);
            setting_row(
                ui,
                "Create a worktree for each session",
                "Start each agent in its own branch and checkout. Folders without Git stay shared.",
                |ui| {
                    toggle(
                        ui,
                        &mut self.default_worktree,
                        "Create a worktree for each session",
                    );
                },
            );
        });
        footnote(
            ui,
            "You can change either choice when starting a session. To keep an agent with its model and effort as a preset, choose Save as preset there.",
        );
    }

    fn cli_updates(&mut self, ui: &mut egui::Ui) {
        let checking = self
            .cli_versions
            .rows
            .iter()
            .any(|row| row.version.is_none());
        ui.horizontal(|ui| {
            section_label(ui, "Installed versions");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add_enabled(!checking, egui::Button::new("Refresh").small())
                    .clicked()
                {
                    self.cli_versions = CliVersions::new();
                    self.copied_update = None;
                    ui.ctx().request_repaint();
                }
                if checking {
                    theme::working_indicator_colored(ui, theme::accent());
                }
            });
        });
        let mut copied = None;
        card(ui, |ui| {
            for (index, row) in self.cli_versions.rows.iter().enumerate() {
                if index > 0 {
                    row_divider(ui);
                }
                let (version, color) = match &row.version {
                    None => ("Checking…", theme::subtle()),
                    Some(Ok(version)) => (version.as_str(), theme::subtle()),
                    Some(Err(error)) => (error.as_str(), theme::wait()),
                };
                let installed = matches!(row.version, Some(Ok(_)));
                let command = row.update_command();
                let just_copied = self.copied_update == Some(row.provider);
                two_columns(
                    ui,
                    260.0,
                    |ui| {
                        ui.label(RichText::new(row.provider.label()).strong());
                        ui.add(
                            egui::Label::new(RichText::new(version).small().color(color))
                                .truncate(),
                        )
                        .on_hover_text(version);
                    },
                    |ui| {
                        let text = if just_copied { "Copied ✓" } else { command };
                        if ui
                            .add_enabled(
                                installed,
                                egui::Button::new(RichText::new(text).monospace().small().color(
                                    if just_copied {
                                        theme::live()
                                    } else {
                                        theme::title()
                                    },
                                )),
                            )
                            .on_hover_text(format!("Copy “{command}” to run in your terminal"))
                            .clicked()
                        {
                            ui.ctx().copy_text(command.into());
                            copied = Some(row.provider);
                        }
                    },
                );
            }
        });
        if copied.is_some() {
            self.copied_update = copied;
        }
        let mut note = "Click an update command to copy it, then run it in your terminal. These versions do not check for new releases.".to_owned();
        for adapter in forkyard_agents::adapters() {
            if adapter.hides_update_prompt() {
                note.push_str(&format!(
                    " Forkyard skips {}’s own update prompt when a session starts.",
                    adapter.provider().label()
                ));
            }
        }
        footnote(ui, &note);
    }
}

impl SettingsDialog {
    fn session_host(&mut self, ui: &mut egui::Ui, host: &SessionHost) -> Option<SettingsAction> {
        let mut action = None;
        section_label(ui, "Status");
        card(ui, |ui| {
            let (title, color, badge) = match &host.info {
                None => ("Checking…", theme::subtle(), None),
                Some(Err(_)) => ("Not running", theme::wait(), None),
                Some(Ok(info)) if info.responding == Some(false) => {
                    ("Not responding", theme::wait(), None)
                }
                Some(Ok(info)) => match info.current {
                    Some(false) => (
                        "Running an older build",
                        theme::wait(),
                        Some(("Restart to update", theme::wait())),
                    ),
                    Some(true) => (
                        "Running",
                        theme::live(),
                        Some(("Up to date", theme::live())),
                    ),
                    None => ("Running", theme::live(), None),
                },
            };
            let detail = match &host.info {
                Some(Ok(info)) => match info.started {
                    Some(started) => {
                        format!("PID {} · started {}", info.pid, started_label(started))
                    }
                    None => format!("PID {}", info.pid),
                },
                Some(Err(error)) => error.clone(),
                None => String::new(),
            };
            setting_row_colored(ui, title, color, &detail, |ui| {
                if let Some((text, color)) = badge {
                    theme::badge(ui, text, color);
                }
            });
        });
        ui.add_space(14.0);
        section_label(ui, "Restart");
        card(ui, |ui| match &host.restart {
            Some(Restart::Running(_)) => {
                self.confirm_host_restart = false;
                setting_row(
                    ui,
                    "Restarting…",
                    "Stopping the backend and session host, then starting them from the installed app.",
                    |ui| {
                        theme::working_indicator(ui);
                    },
                );
            }
            Some(Restart::WhenIdle { .. }) => {
                self.confirm_host_restart = false;
                let detail = if host.blockers.is_empty() {
                    "Everything is idle. Restarting in a few seconds.".to_owned()
                } else {
                    format!("Waiting for {}.", host.blockers.join("; "))
                };
                setting_row(ui, "Restart when idle", &detail, |ui| {
                    if ui.button("Cancel").clicked() {
                        action = Some(SettingsAction::CancelHostRestart);
                    }
                    theme::working_indicator(ui);
                });
            }
            None if self.confirm_host_restart && !host.blockers.is_empty() => {
                notice(
                    ui,
                    &format!(
                        "Restarting now interrupts {}. Their conversations resume afterwards, but work in progress stops.",
                        host.blockers.join("; ")
                    ),
                    theme::wait(),
                );
                ui.horizontal(|ui| {
                    if ui.add(theme::primary("Restart anyway")).clicked() {
                        self.confirm_host_restart = false;
                        action = Some(SettingsAction::RestartHost { when_idle: false });
                    }
                    if ui.button("Wait until idle").clicked() {
                        self.confirm_host_restart = false;
                        action = Some(SettingsAction::RestartHost { when_idle: true });
                    }
                    if ui.button("Cancel").clicked() {
                        self.confirm_host_restart = false;
                    }
                });
            }
            None => {
                let detail = if host.blockers.is_empty() {
                    "Stops every agent and terminal, then starts them again from the installed app. Agents resume their conversations.".to_owned()
                } else {
                    format!("Busy now: {}.", host.blockers.join("; "))
                };
                ui.label(RichText::new("Restart session host").strong());
                ui.add(
                    egui::Label::new(RichText::new(detail).small().color(theme::subtle())).wrap(),
                );
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if ui
                        .add(theme::primary("Restart when idle").min_size(egui::vec2(0.0, 30.0)))
                        .clicked()
                    {
                        action = Some(SettingsAction::RestartHost { when_idle: true });
                    }
                    if ui
                        .add(egui::Button::new("Restart now").min_size(egui::vec2(0.0, 30.0)))
                        .clicked()
                    {
                        if host.blockers.is_empty() {
                            action = Some(SettingsAction::RestartHost { when_idle: false });
                        } else {
                            self.confirm_host_restart = true;
                        }
                    }
                });
            }
        });
        footnote(
            ui,
            "The session host keeps agents and terminals running while Forkyard's window and backend restart or update, so updates to the host itself apply only after it restarts. Restarting closes terminals.",
        );
        action
    }
}

fn started_label(started: std::time::SystemTime) -> String {
    let age = started.elapsed().unwrap_or_default().as_secs();
    match age {
        0..60 => "just now".into(),
        60..3600 => format!("{}m ago", age / 60),
        3600..86400 => format!("{}h ago", age / 3600),
        _ => format!("{}d ago", age / 86400),
    }
}

fn companion(ui: &mut egui::Ui, enabled: bool, pairing: &PairingStatus) -> Option<SettingsAction> {
    let mut action = None;
    section_label(ui, "Local discovery");
    card(ui, |ui| {
        setting_row(
            ui,
            "Find this computer from your iPhone",
            "The Forkyard iOS app finds this computer on the same Wi-Fi or local network. Pairing uses an encrypted connection.",
            |ui| {
                if enabled {
                    theme::badge(ui, "On", theme::live());
                } else if ui
                    .add(theme::primary("Enable").min_size(egui::vec2(0.0, 30.0)))
                    .clicked()
                {
                    action = Some(SettingsAction::EnableCompanion);
                }
            },
        );
    });
    if !enabled {
        return action;
    }
    ui.add_space(14.0);
    section_label(ui, "Pairing");
    card(ui, |ui| match pairing {
        PairingStatus::Active { code, seconds_left } => {
            ui.vertical_centered(|ui| {
                ui.add_space(6.0);
                ui.label(RichText::new("Enter this code on your iPhone").color(theme::subtle()));
                ui.add_space(4.0);
                egui::Frame::new()
                    .fill(theme::inset())
                    .stroke(Stroke::new(1.0, theme::edge()))
                    .corner_radius(10)
                    .inner_margin(egui::Margin::symmetric(22, 10))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(format!("{} {}", &code[..3], &code[3..]))
                                .monospace()
                                .size(34.0 * crate::settings::view::settings_scale(ui.ctx()))
                                .strong()
                                .color(theme::accent()),
                        );
                    });
                ui.add_space(2.0);
                ui.label(
                    RichText::new(format!(
                        "Expires in {}:{:02}",
                        seconds_left / 60,
                        seconds_left % 60
                    ))
                    .small()
                    .color(theme::subtle()),
                );
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    // Centre the button row under the code.
                    let width = 300.0_f32.min(ui.available_width());
                    ui.add_space((ui.available_width() - width).max(0.0) / 2.0);
                    if ui.button("Copy code").clicked() {
                        ui.ctx().copy_text(code.clone());
                    }
                    if ui.button("New code").clicked() {
                        action = Some(SettingsAction::BeginPairing);
                    }
                    if ui.button("Cancel pairing").clicked() {
                        action = Some(SettingsAction::CancelPairing);
                    }
                });
            });
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_secs(1));
        }
        status => {
            let (title, detail, color) = match status {
                PairingStatus::Expired => (
                    "Code expired",
                    "Generate a new code to pair.",
                    theme::wait(),
                ),
                PairingStatus::Locked => (
                    "Attempt limit reached",
                    "Generate a new code to pair.",
                    theme::wait(),
                ),
                PairingStatus::Paired => (
                    "iPhone paired",
                    "Pair another device with a new code.",
                    theme::live(),
                ),
                _ => (
                    "Pair an iPhone",
                    "Show a six-digit code to enter in the Forkyard iOS app.",
                    theme::title(),
                ),
            };
            setting_row_colored(ui, title, color, detail, |ui| {
                if ui
                    .add(theme::primary("Pair iPhone").min_size(egui::vec2(0.0, 30.0)))
                    .clicked()
                {
                    action = Some(SettingsAction::BeginPairing);
                }
            });
        }
    });
    action
}

fn about(
    ui: &mut egui::Ui,
    updates: &release::Releases,
    dirty_settings: bool,
) -> Option<release::Action> {
    let mut action = None;
    let commit = env!("FORKYARD_BUILD_COMMIT");
    let dirty = env!("FORKYARD_BUILD_DIRTY") == "true";
    section_label(ui, "Installed build");
    card(ui, |ui| {
        ui.horizontal(|ui| {
            let z = crate::settings::view::settings_scale(ui.ctx());
            theme::brand_mark(ui, 36.0 * z);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0 * z;
                ui.label(RichText::new("Forkyard").size(16.0 * z).strong());
                ui.label(
                    RichText::new(format!(
                        "Version {} · Build {}",
                        release::CURRENT,
                        &commit[..commit.len().min(7)]
                    ))
                    .color(theme::subtle()),
                );
            });
            if dirty {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    theme::badge(ui, "Uncommitted source", theme::wait());
                });
            }
        });
        if updates.packaged {
            return;
        }
        ui.add_space(6.0);
        row_divider(ui);
        for (index, (label, value)) in [
            ("Branch", env!("FORKYARD_BUILD_BRANCH")),
            ("Commit", commit),
            ("Source", env!("FORKYARD_BUILD_SOURCE_ROOT")),
        ]
        .into_iter()
        .enumerate()
        {
            if index > 0 {
                row_divider(ui);
            }
            ui.horizontal(|ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(72.0, 22.0),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.set_min_width(72.0);
                        ui.label(RichText::new(label).color(theme::subtle()));
                    },
                );
                ui.add(egui::Label::new(RichText::new(value).monospace()).truncate())
                    .on_hover_text(value);
            });
        }
    });
    ui.add_space(14.0);
    section_label(ui, "Updates");
    card(ui, |ui| {
        let view = updates.view();
        setting_row_colored(
            ui,
            &view.title,
            if view.warning {
                theme::wait()
            } else {
                theme::title()
            },
            &view.detail,
            |ui| {
                if let Some((label, command)) = view.button {
                    let restart = command == release::Action::Install;
                    let button = if restart {
                        theme::primary(label)
                    } else {
                        egui::Button::new(label)
                    };
                    if ui
                        .add_enabled(!restart || !dirty_settings, button)
                        .on_disabled_hover_text("Save or discard your settings before restarting.")
                        .clicked()
                    {
                        action = Some(command);
                    }
                } else {
                    theme::working_indicator(ui);
                }
            },
        );
        if updates.packaged {
            row_divider(ui);
            let mut automatic = updates.automatic;
            let detail = if cfg!(target_os = "macos") {
                "Download updates in the background. You choose when to restart."
            } else {
                "Let me know when a new version is available."
            };
            setting_row(ui, "Automatic updates", detail, |ui| {
                toggle(ui, &mut automatic, "Automatic updates");
            });
            if automatic != updates.automatic {
                action = Some(release::Action::Automatic(automatic));
            }
        }
    });
    ui.add_space(6.0);
    ui.hyperlink_to("Release notes and downloads", release::RELEASES);
    action
}

fn nav_item(
    ui: &mut egui::Ui,
    page: SettingsPage,
    selected: bool,
    changed: bool,
) -> egui::Response {
    let z = crate::settings::view::settings_scale(ui.ctx());
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), 34.0 * z),
        egui::Sense::click(),
    );
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let fill = if selected {
            theme::select()
        } else if response.hovered() {
            theme::hover()
        } else {
            Color32::TRANSPARENT
        };
        painter.rect_filled(rect, 8, fill);
        let color = if selected {
            theme::accent()
        } else {
            theme::subtle()
        };
        paint_icon(
            painter,
            page,
            egui::pos2(rect.left() + 20.0 * z, rect.center().y),
            color,
        );
        painter.text(
            egui::pos2(rect.left() + 38.0 * z, rect.center().y),
            egui::Align2::LEFT_CENTER,
            page.label(),
            egui::FontId::proportional(13.5 * z),
            if selected {
                theme::title()
            } else {
                theme::title().gamma_multiply(0.85)
            },
        );
        if changed {
            painter.circle_filled(
                egui::pos2(rect.right() - 14.0 * z, rect.center().y),
                3.0 * z,
                theme::wait(),
            );
        }
    }
    response
}

/// Small line icons for the sidebar, drawn in a 16×16 box around `center`.
fn paint_icon(painter: &egui::Painter, page: SettingsPage, center: egui::Pos2, color: Color32) {
    let stroke = Stroke::new(1.4, color);
    let p = |x: f32, y: f32| center + egui::vec2(x, y);
    match page {
        SettingsPage::General => {
            // Sliders.
            for (y, knob) in [(-4.5, 3.0), (0.0, -3.5), (4.5, 1.5)] {
                painter.line_segment([p(-7.0, y), p(7.0, y)], stroke);
                painter.circle_filled(p(knob, y), 2.6, theme::inset());
                painter.circle_stroke(p(knob, y), 2.2, stroke);
            }
        }
        SettingsPage::View => {
            // A display on a stand.
            painter.rect_stroke(
                egui::Rect::from_center_size(p(0.0, -1.5), egui::vec2(16.0, 11.0)),
                2.5,
                stroke,
                egui::StrokeKind::Middle,
            );
            painter.line_segment([p(0.0, 4.0), p(0.0, 7.0)], stroke);
            painter.line_segment([p(-4.0, 7.0), p(4.0, 7.0)], stroke);
        }
        SettingsPage::Agents => {
            painter.rect_stroke(
                egui::Rect::from_center_size(p(0.0, 0.0), egui::vec2(15.0, 12.0)),
                3,
                stroke,
                egui::StrokeKind::Middle,
            );
            painter.line_segment([p(-4.0, -2.0), p(-1.5, 0.5)], stroke);
            painter.line_segment([p(-1.5, 0.5), p(-4.0, 3.0)], stroke);
            painter.line_segment([p(0.5, 3.0), p(4.0, 3.0)], stroke);
        }
        SettingsPage::Instructions => {
            // A page of text.
            painter.rect_stroke(
                egui::Rect::from_center_size(p(0.0, 0.0), egui::vec2(12.0, 15.0)),
                2.5,
                stroke,
                egui::StrokeKind::Middle,
            );
            for (y, right) in [(-3.5, 3.0), (0.0, 3.0), (3.5, 0.5)] {
                painter.line_segment([p(-3.0, y), p(right, y)], stroke);
            }
        }
        SettingsPage::Worktrees => {
            painter.line_segment([p(-3.5, -4.5), p(-3.5, 5.0)], stroke);
            painter.line_segment([p(-3.5, 2.5), p(3.5, -1.5)], stroke);
            for (x, y) in [(-3.5, -6.0), (-3.5, 6.0), (3.5, -3.5)] {
                painter.circle_filled(p(x, y), 2.0, theme::inset());
                painter.circle_stroke(p(x, y), 1.8, stroke);
            }
        }
        SettingsPage::Companion => {
            painter.rect_stroke(
                egui::Rect::from_center_size(p(0.0, 0.0), egui::vec2(10.0, 16.0)),
                2.5,
                stroke,
                egui::StrokeKind::Middle,
            );
            painter.line_segment([p(-1.5, 5.5), p(1.5, 5.5)], stroke);
        }
        SettingsPage::Host => {
            // Two stacked servers.
            for y in [-3.8, 3.8] {
                painter.rect_stroke(
                    egui::Rect::from_center_size(p(0.0, y), egui::vec2(15.0, 6.0)),
                    2.0,
                    stroke,
                    egui::StrokeKind::Middle,
                );
                painter.circle_filled(p(-3.8, y), 1.1, color);
            }
        }
        SettingsPage::About => {
            painter.circle_stroke(p(0.0, 0.0), 7.0, stroke);
            painter.line_segment([p(0.0, -0.5), p(0.0, 3.8)], stroke);
            painter.circle_filled(p(0.0, -3.4), 1.0, color);
        }
    }
}

fn section_label(ui: &mut egui::Ui, text: &str) {
    ui.label(
        RichText::new(text.to_uppercase())
            .size(11.0 * crate::settings::view::settings_scale(ui.ctx()))
            .strong()
            .extra_letter_spacing(0.6)
            .color(theme::subtle()),
    );
}

fn card<R>(ui: &mut egui::Ui, content: impl FnOnce(&mut egui::Ui) -> R) -> R {
    egui::Frame::new()
        .fill(theme::canvas())
        .stroke(Stroke::new(1.0, theme::edge()))
        .corner_radius(10)
        .inner_margin(egui::Margin::symmetric(16, 14))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            content(ui)
        })
        .inner
}

fn row_divider(ui: &mut egui::Ui) {
    ui.add_space(2.0);
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 1.0), egui::Sense::hover());
    ui.painter().hline(
        rect.x_range(),
        rect.center().y,
        Stroke::new(1.0, theme::edge()),
    );
    ui.add_space(2.0);
}

fn footnote(ui: &mut egui::Ui, text: &str) {
    ui.add_space(2.0);
    ui.add(egui::Label::new(RichText::new(text).small().color(theme::subtle())).wrap());
    ui.add_space(14.0);
}

fn notice(ui: &mut egui::Ui, text: &str, color: Color32) {
    egui::Frame::new()
        .fill(color.gamma_multiply(0.1))
        .stroke(Stroke::new(1.0, color.gamma_multiply(0.4)))
        .corner_radius(8)
        .inner_margin(egui::Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.add(egui::Label::new(RichText::new(text).color(color)).wrap());
        });
    ui.add_space(6.0);
}

/// Text on the left that wraps, a control on the right reserving `control_width`.
fn two_columns(
    ui: &mut egui::Ui,
    control_width: f32,
    text: impl FnOnce(&mut egui::Ui),
    control: impl FnOnce(&mut egui::Ui),
) {
    let width = ui.available_width();
    let z = crate::settings::view::settings_scale(ui.ctx());
    let control_width = (control_width * z).min(width * 0.5);
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 3.0;
            ui.set_width((width - control_width - 16.0).max(80.0));
            text(ui);
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), control);
    });
}

fn setting_row(ui: &mut egui::Ui, title: &str, detail: &str, control: impl FnOnce(&mut egui::Ui)) {
    setting_row_colored(ui, title, theme::title(), detail, control);
}

fn setting_row_colored(
    ui: &mut egui::Ui,
    title: &str,
    color: Color32,
    detail: &str,
    control: impl FnOnce(&mut egui::Ui),
) {
    two_columns(
        ui,
        150.0,
        |ui| {
            ui.label(RichText::new(title).strong().color(color));
            ui.add(egui::Label::new(RichText::new(detail).small().color(theme::subtle())).wrap());
        },
        control,
    );
}

/// A size from 60% to 150% of the designed one. Returns the slider's response.
fn scale_row(ui: &mut egui::Ui, title: &str, detail: &str, scale: &mut f32) -> egui::Response {
    use crate::settings::view::{
        DEFAULT_CHANGES_SCALE, MAX_CHANGES_SCALE, MIN_CHANGES_SCALE, clamp_changes_scale,
    };
    let mut percent = (*scale * 100.0).round();
    let response = slider_row(
        ui,
        title,
        detail,
        &mut percent,
        MIN_CHANGES_SCALE * 100.0..=MAX_CHANGES_SCALE * 100.0,
        5.0,
        DEFAULT_CHANGES_SCALE * 100.0,
        "%",
    );
    *scale = clamp_changes_scale(percent / 100.0);
    response
}

/// A size as a slider with its value and a way back to `default`. Returns the
/// slider's response.
#[allow(clippy::too_many_arguments)]
fn slider_row(
    ui: &mut egui::Ui,
    title: &str,
    detail: &str,
    size: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    step: f64,
    default: f32,
    unit: &str,
) -> egui::Response {
    let z = crate::settings::view::settings_scale(ui.ctx());
    let mut slider = None;
    let changed = *size != default;
    let mut reset = false;
    two_columns(
        ui,
        230.0,
        |ui| {
            ui.label(RichText::new(title).strong());
            ui.add(egui::Label::new(RichText::new(detail).small().color(theme::subtle())).wrap());
            reset = changed && ui.link(format!("Reset to {default:.0}{unit}")).clicked();
        },
        |ui| {
            // Filled from the right: the value keeps its place, the slider leads to it.
            let height = ui.spacing().interact_size.y;
            let (value, _) =
                ui.allocate_exact_size(egui::vec2(40.0 * z, height), egui::Sense::hover());
            ui.spacing_mut().slider_width = 160.0 * z;
            // The handle is sized from the height of the row.
            ui.spacing_mut().interact_size.y = 22.0 * z;
            // A rail that shows on the card, filled up to the handle.
            let visuals = ui.visuals_mut();
            visuals.widgets.inactive.bg_fill = theme::edge();
            visuals.selection.bg_fill = theme::accent();
            let response = ui
                .add(
                    egui::Slider::new(size, range)
                        .step_by(step)
                        .show_value(false)
                        .trailing_fill(true)
                        .handle_shape(egui::style::HandleShape::Circle),
                )
                .on_hover_text(format!("Size of {title}"));
            ui.painter().text(
                value.right_center(),
                egui::Align2::RIGHT_CENTER,
                format!("{size:.0}{unit}"),
                egui::TextStyle::Body.resolve(ui.style()),
                theme::title(),
            );
            slider = Some(response);
        },
    );
    if reset {
        *size = default;
    }
    slider.expect("the control column is always drawn")
}

/// The sidebar's Dashboard row with its badges at `size`, so a choice is
/// visible before saving even when no agent is working or waiting.
fn dashboard_sample(ui: &mut egui::Ui, size: f32) {
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width().min(252.0), 42.0),
        egui::Sense::hover(),
    );
    ui.painter().rect(
        rect,
        8,
        theme::sidebar(),
        Stroke::new(1.0, theme::edge()),
        egui::StrokeKind::Inside,
    );
    let middle = rect.left_center();
    crate::shared::art::Icon::DASHBOARD.paint(
        ui,
        middle + egui::vec2(20.5, 0.0),
        17.0,
        theme::subtle(),
    );
    let name = ui.painter().text(
        middle + egui::vec2(40.0, 0.0),
        egui::Align2::LEFT_CENTER,
        "Dashboard",
        theme::font(14.0, theme::Weight::Medium),
        theme::body(),
    );
    let room = egui::Rect::from_x_y_ranges(name.left()..=rect.right() - 12.0, rect.y_range());
    crate::app::sidebar::dashboard_badges(ui, room, name.width(), size, 3, 2);
}

/// An iOS-style switch for boolean settings.
fn toggle(ui: &mut egui::Ui, on: &mut bool, label: &str) -> egui::Response {
    let size = egui::vec2(38.0, 22.0) * crate::settings::view::settings_scale(ui.ctx());
    let (rect, mut response) = ui.allocate_exact_size(size, egui::Sense::click());
    if response.clicked() {
        *on = !*on;
        response.mark_changed();
    }
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Switch, ui.is_enabled(), *on, label)
    });
    if ui.is_rect_visible(rect) {
        let t = ui.ctx().animate_bool_responsive(response.id, *on);
        let radius = rect.height() / 2.0;
        let track = theme::edge().lerp_to_gamma(theme::accent(), t);
        let track = if response.hovered() {
            track.gamma_multiply(1.15)
        } else {
            track
        };
        ui.painter().rect_filled(rect, radius, track);
        let x = egui::lerp(rect.left() + radius..=rect.right() - radius, t);
        ui.painter().circle_filled(
            egui::pos2(x, rect.center().y),
            radius - 3.0,
            if *on { theme::inset() } else { theme::title() },
        );
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(
        ctx: &egui::Context,
        events: Vec<egui::Event>,
        mut contents: impl FnMut(&mut egui::Ui),
    ) -> egui::FullOutput {
        let input = egui::RawInput {
            events,
            ..Default::default()
        };
        let mut frame = ctx.run_ui(input, |ui| {
            ui.set_width(600.0);
            contents(ui);
        });
        frame.textures_delta.clear();
        frame
    }

    fn find(frame: &egui::FullOutput, label: &str) -> Option<egui::Pos2> {
        frame.shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.text() == label => {
                Some(text.galley.rect.translate(text.pos.to_vec2()).center())
            }
            _ => None,
        })
    }

    fn center(frame: &egui::FullOutput, label: &str) -> egui::Pos2 {
        find(frame, label).unwrap_or_else(|| panic!("Missing {label}"))
    }

    fn click(pos: egui::Pos2) -> Vec<egui::Event> {
        let mut events = vec![egui::Event::PointerMoved(pos)];
        for pressed in [true, false] {
            events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
        }
        events
    }

    #[test]
    fn instruction_edits_survive_closing_and_changed_defaults_can_be_kept_or_adopted() {
        use forkyard_protocol::backend::instructions::{Editable, Instructions};
        let loaded = || Instructions {
            yours: vec![Editable {
                id: "worker".into(),
                title: "Worker sessions".into(),
                when: "Sent to every worker session.".into(),
                text: "- Mine".into(),
                default: "- New default".into(),
                file: Some("/data/instructions/worker.md".into()),
                default_changed: true,
            }],
            forkyard: vec![],
            guide: vec![],
        };
        let mut dialog = SettingsDialog::new(None, true, ViewSettings::default());
        dialog.instructions.set(loaded());
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let draw = |dialog: &mut SettingsDialog, events| {
            frame(&ctx, events, |ui| {
                dialog.instructions.contents(ui);
                dialog.footer(ui);
            })
        };
        draw(&mut dialog, vec![]);
        let shown = draw(&mut dialog, vec![]);
        center(&shown, "Done");
        assert!(matches!(dialog.close(), Some(SettingsAction::Cancel)));

        // The page opens formatted; Edit shows its Markdown.
        center(&shown, "Mine");
        draw(&mut dialog, click(center(&shown, "Edit")));
        let shown = draw(&mut dialog, vec![]);
        center(&shown, "Preview");

        // Typing makes the page dirty, and closing keeps the dialog and the text.
        draw(&mut dialog, click(center(&shown, "- Mine")));
        let end = egui::Event::Key {
            key: egui::Key::ArrowDown,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::COMMAND,
        };
        draw(&mut dialog, vec![end, egui::Event::Text(" too".into())]);
        let typed = draw(&mut dialog, vec![]);
        center(&typed, "- Mine too");
        center(&typed, "Save changes");
        assert!(dialog.page_dirty(SettingsPage::Instructions));
        assert!(dialog.close().is_none());
        assert!(dialog.keep_open);

        // Adopting the new default settles the notice.
        draw(&mut dialog, click(center(&typed, "Use new default")));
        let adopted = draw(&mut dialog, vec![]);
        center(&adopted, "- New default");
        center(&adopted, "Forkyard's default");
        assert!(find(&adopted, "Keep mine").is_none());

        // Keeping the edit is itself a change to save.
        dialog.instructions.set(loaded());
        let shown = draw(&mut dialog, vec![]);
        center(&shown, "Done");
        draw(&mut dialog, click(center(&shown, "Keep mine")));
        draw(&mut dialog, click(center(&shown, "Edit")));
        let kept = draw(&mut dialog, vec![]);
        center(&kept, "- Mine");
        center(&kept, "Save changes");
        assert!(find(&kept, "Use new default").is_none());

        draw(&mut dialog, click(center(&kept, "Reset to default")));
        center(&draw(&mut dialog, vec![]), "- New default");
    }

    #[test]
    fn instructions_are_a_wiki_of_formatted_pages_that_can_be_added_to() {
        use forkyard_protocol::backend::{
            guide,
            instructions::{Editable, Instructions},
        };
        let content = guide::Content {
            summary: "When shipping.".into(),
            text: "# Merge queue\n\nRun `forkyard merge-queue`\nand **wait**.".into(),
        };
        let mut dialog = SettingsDialog::new(None, true, ViewSettings::default());
        let text = |id: &str, title: &str, text: &str| Editable {
            id: id.into(),
            title: title.into(),
            when: format!("Sent for {title}."),
            text: text.into(),
            default: text.into(),
            file: None,
            default_changed: false,
        };
        dialog.instructions.set(Instructions {
            yours: vec![text("worker", "Worker sessions", "- Mine")],
            guide: vec![guide::Page {
                name: "merge-queue".into(),
                default: Some(content.clone()),
                content,
                file: None,
                default_changed: false,
            }],
            forkyard: vec![text(
                "forkyard/merge-repair",
                "Merge repairs",
                "You are a **temporary** agent.",
            )],
        });
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let draw = |dialog: &mut SettingsDialog, events| {
            frame(&ctx, events, |ui| {
                dialog.instructions.contents(ui);
                dialog.footer(ui);
            })
        };
        draw(&mut dialog, vec![]);
        let shown = draw(&mut dialog, vec![]);

        // A guide page reads as a page, not as Markdown.
        draw(&mut dialog, click(center(&shown, "merge-queue")));
        let page = draw(&mut dialog, vec![]);
        center(&page, "Merge queue");
        center(&page, "Run forkyard merge-queue and wait.");
        center(&page, "When to read it: When shipping.");
        center(&page, "Forkyard's default");
        center(&page, "Edit");

        // Forkyard's own text is listed on request, and can be edited too.
        assert!(find(&page, "Merge repairs").is_none());
        draw(&mut dialog, click(center(&page, "⏵  Sent by Forkyard")));
        let page = draw(&mut dialog, vec![]);
        draw(&mut dialog, click(center(&page, "Merge repairs")));
        let fixed = draw(&mut dialog, vec![]);
        center(&fixed, "You are a temporary agent.");
        center(&fixed, "Forkyard's default");
        draw(&mut dialog, click(center(&fixed, "Edit")));
        let fixed = draw(&mut dialog, vec![]);
        center(&fixed, "You are a **temporary** agent.");
        center(&fixed, "Done");

        // A new page opens ready to write, and can be dropped again.
        draw(&mut dialog, click(center(&fixed, "+ New page")));
        let added = draw(&mut dialog, vec![]);
        center(&added, "Not saved yet");
        center(&added, "Save changes");
        center(&added, "Preview");
        draw(&mut dialog, click(center(&added, "Delete page")));
        let dropped = draw(&mut dialog, vec![]);
        assert!(find(&dropped, "New page").is_none());
        center(&dropped, "Done");

        // Deleting a saved page waits for Save, and can be undone.
        dialog.instructions.set(Instructions {
            yours: vec![],
            guide: vec![guide::Page {
                name: "release-notes".into(),
                content: guide::Content {
                    summary: "Before a release.".into(),
                    text: "# Notes".into(),
                },
                default: None,
                file: None,
                default_changed: false,
            }],
            forkyard: vec![],
        });
        let mine = draw(&mut dialog, vec![]);
        center(&mine, "Your page");
        draw(&mut dialog, click(center(&mine, "Delete page")));
        let deleted = draw(&mut dialog, vec![]);
        center(&deleted, "Save changes");
        draw(&mut dialog, click(center(&deleted, "Keep the page")));
        center(&draw(&mut dialog, vec![]), "Done");
    }

    #[test]
    fn view_page_previews_each_look_without_changing_tab_visibility() {
        let mut settings = ViewSettings::default();
        settings.set_hidden(SidebarItem::Manager, true);
        let mut dialog = SettingsDialog::new(None, true, settings.clone());
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let draw = |dialog: &mut SettingsDialog, events| frame(&ctx, events, |ui| dialog.view(ui));
        let shown = draw(&mut dialog, vec![]);
        for tree in ProjectTree::ALL {
            draw(&mut dialog, click(center(&shown, tree.label())));
            assert_eq!(dialog.project_tree(), tree);
            assert_eq!(
                dialog.page_dirty(SettingsPage::View),
                tree != settings.project_tree
            );
            assert!(dialog.view.is_hidden(SidebarItem::Manager));
        }
        draw(
            &mut dialog,
            click(center(&shown, settings.project_tree.label())),
        );
        for shift in theme::Shift::ALL {
            draw(&mut dialog, click(center(&shown, shift.label())));
            assert_eq!(dialog.shift(), shift);
            assert_eq!(
                dialog.page_dirty(SettingsPage::View),
                shift != settings.shift
            );
        }
        draw(&mut dialog, click(center(&shown, settings.shift.label())));
        assert_eq!(dialog.view, settings);
        assert!(!dialog.page_dirty(SettingsPage::View));
    }

    #[test]
    fn view_page_hides_sidebar_tabs_and_shows_them_again() {
        let mut dialog = SettingsDialog::new(None, true, ViewSettings::default());
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let draw = |dialog: &mut SettingsDialog, events| {
            frame(&ctx, events, |ui| {
                dialog.view(ui);
                dialog.footer(ui);
            })
        };
        draw(&mut dialog, vec![]);
        let shown = draw(&mut dialog, vec![]);
        center(&shown, "Done");
        // One switch per tab, in sidebar order, then the factory floor's.
        let switches = shown
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Rect(rect) if rect.rect.size() == egui::vec2(38.0, 22.0) => {
                    Some(rect.rect.center())
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(switches.len(), SidebarItem::ALL.len() + 1);
        center(&shown, "Factory floor");
        let factory = switches[SidebarItem::ALL.len()];
        draw(&mut dialog, click(factory));
        center(&draw(&mut dialog, vec![]), "Save changes");
        assert!(!dialog.view.sidebar_factory);
        draw(&mut dialog, click(factory));
        center(&draw(&mut dialog, vec![]), "Done");
        assert_eq!(dialog.view, ViewSettings::default());
        for (item, switch) in SidebarItem::ALL.into_iter().zip(switches) {
            center(&shown, item.label());
            draw(&mut dialog, click(switch));
            center(&draw(&mut dialog, vec![]), "Save changes");
            assert!(dialog.view.is_hidden(item));
            assert!(dialog.page_dirty(SettingsPage::View));

            draw(&mut dialog, click(switch));
            center(&draw(&mut dialog, vec![]), "Done");
            assert_eq!(dialog.view, ViewSettings::default());
        }
    }

    #[test]
    fn view_page_previews_the_dashboard_badges_and_can_reset_them() {
        let mut dialog = SettingsDialog::new(None, true, ViewSettings::default());
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let draw = |dialog: &mut SettingsDialog, events| {
            frame(&ctx, events, |ui| {
                dialog.view(ui);
                dialog.footer(ui);
            })
        };
        // How tall the sample draws the badge for waiting agents.
        let badge = |frame: &egui::FullOutput| {
            frame
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Rect(rect)
                        if rect.fill == theme::yellow()
                            && rect.rect.width() == rect.rect.height() =>
                    {
                        Some(rect.rect.height())
                    }
                    _ => None,
                })
                .expect("The sample badge")
        };
        draw(&mut dialog, vec![]);
        let shown = draw(&mut dialog, vec![]);
        assert_eq!(badge(&shown).round(), 22.0);
        center(&shown, "22 pt");
        assert!(find(&shown, "Reset to 22 pt").is_none());

        dialog.view.dashboard_badge_size = 28.0;
        let shown = draw(&mut dialog, vec![]);
        assert_eq!(badge(&shown).round(), 28.0);
        center(&shown, "Save changes");
        draw(&mut dialog, click(center(&shown, "Reset to 22 pt")));
        center(&draw(&mut dialog, vec![]), "Done");
        assert_eq!(dialog.view, ViewSettings::default());
    }

    #[test]
    fn view_page_previews_the_changes_size_and_can_reset_it() {
        let mut dialog = SettingsDialog::new(None, true, ViewSettings::default());
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let draw = |dialog: &mut SettingsDialog, events| {
            frame(&ctx, events, |ui| {
                dialog.view(ui);
                dialog.footer(ui);
            })
        };
        // How tall the sample draws one of its rows of code.
        let row = |frame: &egui::FullOutput| {
            frame
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) if text.galley.text() == "    sum" => {
                        Some(text.galley.size().y)
                    }
                    _ => None,
                })
                .expect("The sample diff")
        };
        draw(&mut dialog, vec![]);
        let shown = draw(&mut dialog, vec![]);
        assert_eq!(row(&shown), 20.0);
        center(&shown, "100%");
        assert!(find(&shown, "Reset to 100%").is_none());

        dialog.view.changes_scale = 0.8;
        let shown = draw(&mut dialog, vec![]);
        assert_eq!(row(&shown), 16.0);
        center(&shown, "80%");
        center(&shown, "Save changes");
        draw(&mut dialog, click(center(&shown, "Reset to 100%")));
        center(&draw(&mut dialog, vec![]), "Done");
        assert_eq!(dialog.view, ViewSettings::default());
    }

    #[test]
    fn default_agent_picker_can_select_each_agent_and_return_to_no_preference() {
        let mut dialog = SettingsDialog::new(None, true, ViewSettings::default());
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let mut draw = |events| {
            frame(&ctx, events, |ui| {
                dialog.general(ui);
                dialog.footer(ui);
            })
        };
        draw(vec![]);
        let mut selected = "No preference";
        for choice in forkyard_agents::adapters()
            .iter()
            .map(|a| a.provider().label())
            .chain(["No preference"])
        {
            let form = draw(vec![]);
            draw(click(center(&form, selected)));
            draw(vec![]);
            let menu = draw(vec![]);
            draw(click(center(&menu, choice)));
            let form = draw(vec![]);
            center(&form, choice);
            center(
                &form,
                if choice == "No preference" {
                    "Done"
                } else {
                    "Save changes"
                },
            );
            selected = choice;
        }
    }

    #[test]
    fn default_agent_picker_offers_saved_presets_beside_the_agents() {
        let preset = |name: &str, provider| AgentPreset {
            name: name.into(),
            provider,
            model: String::new(),
            reasoning_effort: "high".into(),
        };
        let presets = [
            preset("Deep", Provider::Codex),
            preset("Quick", Provider::Claude),
        ];
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let draw = |dialog: &mut SettingsDialog, events| {
            frame(&ctx, events, |ui| {
                dialog.general(ui);
                dialog.footer(ui);
            })
        };
        // Open the menu on what is chosen, then choose from it.
        let choose = |dialog: &mut SettingsDialog, selected: &str, choice: &str| {
            let form = draw(dialog, vec![]);
            draw(dialog, click(center(&form, selected)));
            draw(dialog, vec![]);
            let menu = draw(dialog, vec![]);
            center(&menu, "Presets");
            draw(dialog, click(center(&menu, choice)));
            draw(dialog, vec![])
        };
        let mut dialog = SettingsDialog::new(Some(Provider::Pi), true, ViewSettings::default())
            .with_presets(&presets, None);
        draw(&mut dialog, vec![]);

        // A preset brings its agent with it, which is what is left should the
        // preset be removed.
        let form = choose(&mut dialog, "Pi", "Deep");
        center(&form, "Deep");
        center(&form, "Save changes");
        assert_eq!(dialog.default_preset.as_deref(), Some("Deep"));
        assert_eq!(dialog.default_provider, Some(Provider::Codex));
        // An agent chosen after it is that agent alone.
        let form = choose(&mut dialog, "Deep", "Claude Code");
        center(&form, "Save changes");
        assert_eq!(dialog.default_preset, None);
        assert_eq!(dialog.default_provider, Some(Provider::Claude));
        let form = choose(&mut dialog, "Claude Code", "Pi");
        center(&form, "Done");

        // Opened on a default preset, the page names it and has nothing to save.
        let mut dialog = SettingsDialog::new(Some(Provider::Codex), true, ViewSettings::default())
            .with_presets(&presets, Some(&presets[0]));
        let form = draw(&mut dialog, vec![]);
        center(&form, "Deep");
        center(&form, "Done");
        // The same agent without its preset is a change.
        let form = choose(&mut dialog, "Deep", "Codex");
        center(&form, "Save changes");
        assert_eq!(dialog.default_preset, None);

        // With nothing saved the menu lists the agents alone.
        let mut dialog = SettingsDialog::new(None, true, ViewSettings::default());
        let form = draw(&mut dialog, vec![]);
        draw(&mut dialog, click(center(&form, "No preference")));
        draw(&mut dialog, vec![]);
        let menu = draw(&mut dialog, vec![]);
        center(&menu, "Antigravity");
        assert!(find(&menu, "Presets").is_none());
    }
}
