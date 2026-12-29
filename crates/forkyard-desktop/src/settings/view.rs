//! Display preferences for this computer's Forkyard windows.
//!
//! Kept apart from the backend's `settings.json`: the backend rewrites that file
//! from its own copy, and these preferences only matter to the app.

use crate::{app::extensions::Builtin, shared::theme::Shift};
use anyhow::{Context, Result};
use eframe::egui;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

pub const MIN_TERMINAL_FONT: f32 = 9.0;
pub const MAX_TERMINAL_FONT: f32 = 28.0;
pub const DEFAULT_TERMINAL_FONT: f32 = 14.0;

/// The Changes tab, the Todos tab and Settings are each drawn at their own
/// share of their designed size.
pub const MIN_CHANGES_SCALE: f32 = 0.6;
pub const MAX_CHANGES_SCALE: f32 = 1.5;
pub const DEFAULT_CHANGES_SCALE: f32 = 1.0;

/// How tall the two counts on the sidebar's Dashboard row are.
pub const MIN_BADGE_SIZE: f32 = 18.0;
pub const MAX_BADGE_SIZE: f32 = 28.0;
pub const DEFAULT_BADGE_SIZE: f32 = 22.0;

/// How the sidebar's project tree marks what opens and closes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectTree {
    /// Disclosure triangles.
    Classic,
    /// Folders for projects, stacked pages for sessions with subsessions.
    #[default]
    Refined,
}

impl ProjectTree {
    pub const ALL: [Self; 2] = [Self::Classic, Self::Refined];

    pub fn label(self) -> &'static str {
        match self {
            Self::Classic => "Classic",
            Self::Refined => "Refined",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::Classic => "Triangles open and close projects",
            Self::Refined => "Folders open and close projects",
        }
    }
}

/// Sidebar tabs that can be hidden. Dashboard always stays, so there is always
/// a tab to right-click to bring the others back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SidebarItem {
    Git,
    Manager,
}

impl SidebarItem {
    /// In sidebar order.
    pub const ALL: [Self; 2] = [Self::Git, Self::Manager];

    pub fn label(self) -> &'static str {
        match self {
            Self::Git => "Git",
            Self::Manager => "Manager",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::Git => "Compare session branches and worktree bases",
            Self::Manager => "Coordinate work across your projects",
        }
    }

    fn id(self) -> &'static str {
        match self {
            Self::Git => "git",
            Self::Manager => "manager",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ViewSettings {
    #[serde(default = "default_terminal_font")]
    pub terminal_font_size: f32,
    #[serde(default = "default_changes_scale")]
    pub changes_scale: f32,
    #[serde(default = "default_changes_scale")]
    pub todos_scale: f32,
    #[serde(default = "default_changes_scale")]
    pub settings_scale: f32,
    /// Night shift or Day shift.
    #[serde(default)]
    pub shift: Shift,
    #[serde(default)]
    pub project_tree: ProjectTree,
    /// Saved by name, so a tab this build does not know stays hidden for the
    /// build that does.
    #[serde(default)]
    hidden_sidebar_items: BTreeSet<String>,
    /// Keep IDs for views that aren't available in this build.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    favorite_views: BTreeSet<String>,
    /// The factory floor at the foot of the sidebar, and its animation.
    #[serde(default = "shown")]
    pub sidebar_factory: bool,
    #[serde(default = "default_badge_size")]
    pub dashboard_badge_size: f32,
    /// The app the toolbar's Open button opens in: the one chosen last. Saved
    /// by name, so a build that does not know it leaves it be.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    open_with: String,
}

fn default_terminal_font() -> f32 {
    DEFAULT_TERMINAL_FONT
}

fn default_changes_scale() -> f32 {
    DEFAULT_CHANGES_SCALE
}

fn default_badge_size() -> f32 {
    DEFAULT_BADGE_SIZE
}

fn shown() -> bool {
    true
}

impl Default for ViewSettings {
    fn default() -> Self {
        Self {
            terminal_font_size: DEFAULT_TERMINAL_FONT,
            changes_scale: DEFAULT_CHANGES_SCALE,
            todos_scale: DEFAULT_CHANGES_SCALE,
            settings_scale: DEFAULT_CHANGES_SCALE,
            shift: Shift::default(),
            project_tree: ProjectTree::default(),
            hidden_sidebar_items: BTreeSet::new(),
            favorite_views: BTreeSet::new(),
            sidebar_factory: true,
            dashboard_badge_size: DEFAULT_BADGE_SIZE,
            open_with: String::new(),
        }
    }
}

pub fn clamp_terminal_font(size: f32) -> f32 {
    size.round().clamp(MIN_TERMINAL_FONT, MAX_TERMINAL_FONT)
}

pub fn clamp_badge_size(size: f32) -> f32 {
    size.round().clamp(MIN_BADGE_SIZE, MAX_BADGE_SIZE)
}

/// Steps of 5%, which keep a row of code a whole number of points tall.
pub fn clamp_changes_scale(scale: f32) -> f32 {
    if !scale.is_finite() {
        return DEFAULT_CHANGES_SCALE;
    }
    ((scale * 20.0).round() / 20.0).clamp(MIN_CHANGES_SCALE, MAX_CHANGES_SCALE)
}

impl ViewSettings {
    /// Use the same order as the workspace menu.
    pub fn favorites(&self) -> impl Iterator<Item = Builtin> {
        Builtin::ALL
            .into_iter()
            .filter(|&view| self.is_favorite(view))
    }

    pub fn is_favorite(&self, view: Builtin) -> bool {
        self.favorite_views.contains(view.id())
    }

    pub fn set_favorite(&mut self, view: Builtin, favorite: bool) {
        if favorite {
            self.favorite_views.insert(view.id().into());
        } else {
            self.favorite_views.remove(view.id());
        }
    }

    pub fn is_hidden(&self, item: SidebarItem) -> bool {
        self.hidden_sidebar_items.contains(item.id())
    }

    pub fn set_hidden(&mut self, item: SidebarItem, hidden: bool) {
        if hidden {
            self.hidden_sidebar_items.insert(item.id().into());
        } else {
            self.hidden_sidebar_items.remove(item.id());
        }
    }

    pub fn open_with(&self) -> crate::app::open_in::Editor {
        crate::app::open_in::Editor::from_id(&self.open_with).unwrap_or_default()
    }

    pub fn set_open_with(&mut self, editor: crate::app::open_in::Editor) {
        self.open_with = editor.id().into();
    }

    pub fn path(data_root: &Path) -> PathBuf {
        data_root.join("view-settings.json")
    }

    /// Missing or unreadable preferences fall back to defaults: they only
    /// affect how things look, so they must never stop the app from opening.
    pub fn load(data_root: &Path) -> Self {
        let mut settings: Self = std::fs::read(Self::path(data_root))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        settings.terminal_font_size = clamp_terminal_font(settings.terminal_font_size);
        settings.dashboard_badge_size = clamp_badge_size(settings.dashboard_badge_size);
        settings.changes_scale = clamp_changes_scale(settings.changes_scale);
        settings.todos_scale = clamp_changes_scale(settings.todos_scale);
        settings.settings_scale = clamp_changes_scale(settings.settings_scale);
        settings
    }

    pub fn save(&self, data_root: &Path) -> Result<()> {
        let path = Self::path(data_root);
        let pending = data_root.join(format!(".view-settings-{}.tmp", uuid::Uuid::new_v4()));
        let result = (|| {
            std::fs::write(&pending, serde_json::to_vec_pretty(self)?)?;
            std::fs::rename(&pending, &path)?;
            Ok::<_, anyhow::Error>(())
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(&pending);
        }
        result.with_context(|| format!("Save {}", path.display()))
    }

    /// Makes these preferences visible to widgets drawn this frame.
    pub fn publish(&self, ctx: &egui::Context) {
        ctx.data_mut(|d| {
            d.insert_temp(terminal_font_id(), self.terminal_font_size);
            d.insert_temp(changes_scale_id(), self.changes_scale);
            d.insert_temp(todos_scale_id(), self.todos_scale);
            d.insert_temp(settings_scale_id(), self.settings_scale);
        });
    }
}

fn terminal_font_id() -> egui::Id {
    egui::Id::unique("forkyard_terminal_font_size")
}

/// The terminal text size chosen in Settings → View.
pub fn terminal_font_size(ctx: &egui::Context) -> f32 {
    ctx.data(|d| d.get_temp(terminal_font_id()))
        .unwrap_or(DEFAULT_TERMINAL_FONT)
}

fn changes_scale_id() -> egui::Id {
    egui::Id::unique("forkyard_changes_scale")
}

/// The size of the Changes tab chosen in Settings → View, where 1.0 is the designed size.
pub fn changes_scale(ctx: &egui::Context) -> f32 {
    ctx.data(|d| d.get_temp(changes_scale_id()))
        .unwrap_or(DEFAULT_CHANGES_SCALE)
}

/// Draws at another Changes size than the saved one, to preview a choice.
pub fn with_changes_scale<R>(ctx: &egui::Context, scale: f32, draw: impl FnOnce() -> R) -> R {
    with_scale(ctx, changes_scale_id(), scale, draw)
}

fn todos_scale_id() -> egui::Id {
    egui::Id::unique("forkyard_todos_scale")
}

/// The size of the Todos lists chosen in Settings → View, where 1.0 is the designed size.
pub fn todos_scale(ctx: &egui::Context) -> f32 {
    ctx.data(|d| d.get_temp(todos_scale_id()))
        .unwrap_or(DEFAULT_CHANGES_SCALE)
}

/// Draws at another Todos size than the saved one.
#[cfg(test)]
pub fn with_todos_scale<R>(ctx: &egui::Context, scale: f32, draw: impl FnOnce() -> R) -> R {
    with_scale(ctx, todos_scale_id(), scale, draw)
}

fn settings_scale_id() -> egui::Id {
    egui::Id::unique("forkyard_settings_scale")
}

/// The size of Settings chosen in Settings → View, where 1.0 is the designed size.
pub fn settings_scale(ctx: &egui::Context) -> f32 {
    ctx.data(|d| d.get_temp(settings_scale_id()))
        .unwrap_or(DEFAULT_CHANGES_SCALE)
}

/// Draws Settings at the size being chosen, before it is saved.
pub fn with_settings_scale<R>(ctx: &egui::Context, scale: f32, draw: impl FnOnce() -> R) -> R {
    with_scale(ctx, settings_scale_id(), scale, draw)
}

fn with_scale<R>(ctx: &egui::Context, id: egui::Id, scale: f32, draw: impl FnOnce() -> R) -> R {
    let saved = ctx.data(|d| d.get_temp::<f32>(id));
    ctx.data_mut(|d| d.insert_temp(id, scale));
    let drawn = draw();
    ctx.data_mut(|d| match saved {
        Some(saved) => {
            d.insert_temp(id, saved);
        }
        None => d.remove::<f32>(id),
    });
    drawn
}

/// Scales the text sizes and spacing `ui` starts with by `z`. A popup starts
/// from the app's style, not from its button's, so each one does this too.
pub fn scale_style(ui: &mut egui::Ui, z: f32) {
    if z == 1.0 {
        return;
    }
    let style = ui.style_mut();
    for font in style.text_styles.values_mut() {
        font.size *= z;
    }
    let spacing = &mut style.spacing;
    spacing.item_spacing *= z;
    spacing.button_padding *= z;
    spacing.interact_size *= z;
    spacing.icon_width *= z;
    spacing.icon_width_inner *= z;
    spacing.icon_spacing *= z;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saves_loads_and_clamps() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(ViewSettings::load(dir.path()), ViewSettings::default());
        let mut settings = ViewSettings {
            terminal_font_size: 12.0,
            changes_scale: 0.85,
            todos_scale: 1.25,
            settings_scale: 0.9,
            ..Default::default()
        };
        settings.set_hidden(SidebarItem::Git, true);
        settings.sidebar_factory = false;
        settings.dashboard_badge_size = 26.0;
        settings.save(dir.path()).unwrap();
        assert_eq!(ViewSettings::load(dir.path()), settings);
        std::fs::write(
            ViewSettings::path(dir.path()),
            r#"{"terminal_font_size": 400, "changes_scale": 0.02, "todos_scale": 9, "dashboard_badge_size": 90}"#,
        )
        .unwrap();
        let loaded = ViewSettings::load(dir.path());
        assert_eq!(loaded.terminal_font_size, MAX_TERMINAL_FONT);
        assert_eq!(loaded.changes_scale, MIN_CHANGES_SCALE);
        assert_eq!(loaded.todos_scale, MAX_CHANGES_SCALE);
        assert_eq!(loaded.settings_scale, DEFAULT_CHANGES_SCALE);
        assert_eq!(loaded.dashboard_badge_size, MAX_BADGE_SIZE);
        // Preferences saved before the factory could be turned off keep it.
        assert!(loaded.sidebar_factory);
        assert_eq!(clamp_changes_scale(0.87), 0.85);
        assert_eq!(clamp_changes_scale(f32::NAN), DEFAULT_CHANGES_SCALE);
        std::fs::write(ViewSettings::path(dir.path()), "not json").unwrap();
        assert_eq!(ViewSettings::load(dir.path()), ViewSettings::default());
    }

    #[test]
    fn widgets_read_the_published_size() {
        let ctx = egui::Context::default();
        assert_eq!(terminal_font_size(&ctx), DEFAULT_TERMINAL_FONT);
        ViewSettings {
            terminal_font_size: 11.0,
            ..Default::default()
        }
        .publish(&ctx);
        assert_eq!(terminal_font_size(&ctx), 11.0);
    }

    #[test]
    fn a_preview_draws_at_its_own_changes_size_and_leaves_the_saved_one() {
        let ctx = egui::Context::default();
        assert_eq!(changes_scale(&ctx), DEFAULT_CHANGES_SCALE);
        ViewSettings {
            changes_scale: 0.8,
            ..Default::default()
        }
        .publish(&ctx);
        assert_eq!(with_changes_scale(&ctx, 1.2, || changes_scale(&ctx)), 1.2);
        assert_eq!(changes_scale(&ctx), 0.8);
        assert_eq!(with_todos_scale(&ctx, 1.3, || todos_scale(&ctx)), 1.3);
        assert_eq!(todos_scale(&ctx), DEFAULT_CHANGES_SCALE);
        assert_eq!(with_settings_scale(&ctx, 0.7, || settings_scale(&ctx)), 0.7);
        assert_eq!(settings_scale(&ctx), DEFAULT_CHANGES_SCALE);
    }

    #[test]
    fn the_look_loads_from_old_preferences_and_remembers_every_choice() {
        let dir = tempfile::tempdir().unwrap();
        // Preferences from before the redesign named a sidebar that is gone.
        std::fs::write(
            ViewSettings::path(dir.path()),
            r#"{"terminal_font_size": 12, "sidebar_appearance": "navy", "hidden_sidebar_items": ["git"]}"#,
        )
        .unwrap();
        let mut settings = ViewSettings::load(dir.path());
        assert_eq!(settings.project_tree, ProjectTree::Refined);
        assert_eq!(settings.shift, Shift::Night);
        assert_eq!(settings.dashboard_badge_size, DEFAULT_BADGE_SIZE);
        for tree in ProjectTree::ALL {
            for shift in Shift::ALL {
                settings.project_tree = tree;
                settings.shift = shift;
                settings.save(dir.path()).unwrap();
                let loaded = ViewSettings::load(dir.path());
                assert_eq!((loaded.project_tree, loaded.shift), (tree, shift));
                assert!(loaded.is_hidden(SidebarItem::Git));
                assert_eq!(loaded.terminal_font_size, 12.0);
            }
        }
    }

    #[test]
    fn sidebar_tabs_show_until_hidden_and_unknown_ones_are_kept() {
        let dir = tempfile::tempdir().unwrap();
        // Preferences saved before tabs could be hidden show them all.
        std::fs::write(
            ViewSettings::path(dir.path()),
            r#"{"terminal_font_size": 12}"#,
        )
        .unwrap();
        let settings = ViewSettings::load(dir.path());
        assert!(
            SidebarItem::ALL
                .iter()
                .all(|item| !settings.is_hidden(*item))
        );

        // A tab from another build survives this one loading and saving.
        std::fs::write(
            ViewSettings::path(dir.path()),
            r#"{"hidden_sidebar_items": ["manager", "later"]}"#,
        )
        .unwrap();
        let mut settings = ViewSettings::load(dir.path());
        assert!(settings.is_hidden(SidebarItem::Manager));
        assert!(!settings.is_hidden(SidebarItem::Git));
        settings.set_hidden(SidebarItem::Manager, false);
        settings.set_hidden(SidebarItem::Git, true);
        settings.save(dir.path()).unwrap();
        let saved = std::fs::read_to_string(ViewSettings::path(dir.path())).unwrap();
        assert!(saved.contains("later") && saved.contains("git") && !saved.contains("manager"));
    }

    #[test]
    fn favorites_survive_restarts_and_skip_unavailable_views() {
        let dir = tempfile::tempdir().unwrap();
        let path = ViewSettings::path(dir.path());
        std::fs::write(&path, r#"{"hidden_sidebar_items":["git"]}"#).unwrap();
        assert!(ViewSettings::load(dir.path()).favorites().next().is_none());
        std::fs::write(
            &path,
            r#"{"hidden_sidebar_items":["git"],"favorite_views":["later","token_usage"]}"#,
        )
        .unwrap();
        let mut settings = ViewSettings::load(dir.path());
        assert!(settings.favorites().eq([Builtin::TokenUsage]));
        settings.set_favorite(Builtin::Performance, true);
        settings.set_favorite(Builtin::TokenUsage, false);
        settings.save(dir.path()).unwrap();
        let loaded = ViewSettings::load(dir.path());
        assert!(loaded.is_hidden(SidebarItem::Git));
        assert!(loaded.favorites().eq([Builtin::Performance]));
        assert!(loaded.favorite_views.contains("later"));
    }

    #[test]
    fn the_open_button_remembers_its_app_and_starts_with_vs_code() {
        use crate::app::open_in::Editor;
        let dir = tempfile::tempdir().unwrap();
        // Preferences saved before the choice was kept, and a first launch.
        assert_eq!(ViewSettings::default().open_with(), Editor::VsCode);
        std::fs::write(
            ViewSettings::path(dir.path()),
            r#"{"terminal_font_size": 12}"#,
        )
        .unwrap();
        let mut settings = ViewSettings::load(dir.path());
        assert_eq!(settings.open_with(), Editor::VsCode);
        assert_eq!(settings.terminal_font_size, 12.0);

        settings.set_open_with(Editor::CodeAtlas);
        settings.save(dir.path()).unwrap();
        assert_eq!(
            ViewSettings::load(dir.path()).open_with(),
            Editor::CodeAtlas
        );

        // An app only another build knows opens in VS Code here, and is kept.
        std::fs::write(ViewSettings::path(dir.path()), r#"{"open_with": "later"}"#).unwrap();
        let settings = ViewSettings::load(dir.path());
        assert_eq!(settings.open_with(), Editor::VsCode);
        settings.save(dir.path()).unwrap();
        let saved = std::fs::read_to_string(ViewSettings::path(dir.path())).unwrap();
        assert!(saved.contains("later"));
    }
}
