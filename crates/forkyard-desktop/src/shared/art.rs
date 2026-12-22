//! The drawings bundled with the app: line icons, the three agents and the mark.
use super::theme;
use eframe::egui::{self, Color32, Pos2, Rect, TextureHandle, Ui, Vec2, pos2, vec2};
use forkyard_core::SessionId;
use std::time::Duration;

const WHOLE: Rect = Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0));

fn texture(
    ctx: &egui::Context,
    name: &'static str,
    png: &'static [u8],
    options: egui::TextureOptions,
) -> TextureHandle {
    let id = egui::Id::unique(("forkyard_art", name));
    if let Some(texture) = ctx.data(|d| d.get_temp::<TextureHandle>(id)) {
        return texture;
    }
    let image = eframe::icon_data::from_png_bytes(png).expect("Bundled PNG");
    let image = egui::ColorImage::from_rgba_unmultiplied(
        [image.width as usize, image.height as usize],
        &image.rgba,
    );
    let texture = ctx.load_texture(name, image, options);
    ctx.data_mut(|d| d.insert_temp(id, texture.clone()));
    texture
}

/// A Lucide line icon. The PNGs are white, four times their drawn size, and
/// take the colour they are painted with.
#[derive(Clone, Copy)]
pub struct Icon {
    name: &'static str,
    png: &'static [u8],
}

macro_rules! icon {
    ($name:literal) => {
        Icon {
            name: $name,
            png: include_bytes!(concat!("../../../../assets/icons/", $name, ".png")),
        }
    };
}

impl Icon {
    pub const SETTINGS: Self = icon!("settings");
    pub const MORE: Self = icon!("ellipsis");
    pub const DASHBOARD: Self = icon!("layout-dashboard");
    pub const WORKING: Self = icon!("loader-circle");
    pub const BRANCH: Self = icon!("branch");
    pub const MANAGER: Self = icon!("bot");
    pub const ADD: Self = icon!("plus");
    pub const FOLDER_OPEN: Self = icon!("folder-open");
    pub const FOLDER: Self = icon!("folder");
    pub const FILES: Self = icon!("files");
    pub const PLAY: Self = icon!("play");
    pub const OPEN: Self = icon!("arrow-up-right");
    pub const TERMINAL: Self = icon!("terminal");
    pub const SEND: Self = icon!("arrow-up");

    fn texture(self, ctx: &egui::Context) -> TextureHandle {
        texture(ctx, self.name, self.png, egui::TextureOptions::LINEAR)
    }

    /// Draws the icon `size` points across, centred on `center`.
    pub fn paint(self, ui: &Ui, center: Pos2, size: f32, color: Color32) {
        let rect = Rect::from_center_size(center, Vec2::splat(size));
        if ui.is_rect_visible(rect) {
            ui.painter()
                .image(self.texture(ui.ctx()).id(), rect, WHOLE, color);
        }
    }

    /// The icon, turning. It stays still when animations are off.
    pub fn spinning(self, ui: &Ui, center: Pos2, size: f32, color: Color32) {
        let rect = Rect::from_center_size(center, Vec2::splat(size));
        if !ui.is_rect_visible(rect) {
            return;
        }
        let mut mesh = egui::Mesh::with_texture(self.texture(ui.ctx()).id());
        mesh.add_rect_with_uv(rect, WHOLE, color);
        if ui.style().animation_time > 0.0 {
            let angle = ui.input(|input| input.time) as f32 * 2.4;
            mesh.rotate(egui::emath::Rot2::from_angle(angle), center);
            ui.ctx().request_repaint_after(Duration::from_millis(50));
        }
        ui.painter().add(mesh);
    }
}

/// The Forkyard mark: a forklift carrying a crate. Its yellow is deeper by day.
pub fn mark(ui: &Ui, rect: Rect) {
    if !ui.is_rect_visible(rect) {
        return;
    }
    let (name, png): (_, &'static [u8]) = match theme::shift() {
        theme::Shift::Night => (
            "mark-night",
            include_bytes!("../../../../assets/logo/mark-night.png"),
        ),
        theme::Shift::Day => (
            "mark-day",
            include_bytes!("../../../../assets/logo/mark-day.png"),
        ),
    };
    let texture = texture(ui.ctx(), name, png, egui::TextureOptions::LINEAR);
    ui.painter()
        .image(texture.id(), rect, WHOLE, Color32::WHITE);
}

/// The turning ring that says an agent is working.
pub fn working(ui: &Ui, center: Pos2, size: f32) {
    Icon::WORKING.spinning(ui, center, size, theme::live());
}

/// The dot that says an agent is waiting for you.
pub fn waiting(ui: &Ui, center: Pos2) {
    ui.painter().circle_filled(center, 3.5, theme::wait());
}

/// One of the three pixel agents. Each session keeps the same one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Agent {
    Sunglasses,
    Headphones,
    Beanie,
}

impl Agent {
    pub const ALL: [Self; 3] = [Self::Sunglasses, Self::Headphones, Self::Beanie];

    pub fn of(session: SessionId) -> Self {
        Self::ALL[(session.as_u128() % 3) as usize]
    }

    /// The size the figure was drawn at, in points.
    fn size(self) -> Vec2 {
        match self {
            Self::Sunglasses => vec2(20.0, 24.0),
            Self::Headphones => vec2(28.0, 22.0),
            Self::Beanie => vec2(16.0, 22.0),
        }
    }

    fn texture(self, ctx: &egui::Context) -> TextureHandle {
        let (name, png): (_, &'static [u8]) = match self {
            Self::Sunglasses => (
                "agent-sunglasses",
                include_bytes!("../../../../assets/agents/sunglasses.png"),
            ),
            Self::Headphones => (
                "agent-headphones",
                include_bytes!("../../../../assets/agents/headphones.png"),
            ),
            Self::Beanie => (
                "agent-beanie",
                include_bytes!("../../../../assets/agents/propeller-beanie.png"),
            ),
        };
        texture(ctx, name, png, egui::TextureOptions::LINEAR)
    }

    /// Draws the figure in the middle of `tile`, at `scale` of its drawn
    /// size. By day the tile is filled, because the figures are drawn for a
    /// dark background.
    pub fn tile(self, ui: &Ui, tile: Rect, radius: f32, scale: f32) {
        if !ui.is_rect_visible(tile) {
            return;
        }
        let center = tile.center();
        ui.painter().rect_filled(tile, radius, theme::tile());
        let figure = Rect::from_center_size(center, (self.size() * scale).round());
        ui.painter()
            .image(self.texture(ui.ctx()).id(), figure, WHOLE, Color32::WHITE);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_keeps_its_agent_and_all_three_are_used() {
        let ids: Vec<_> = (0..30u128).map(SessionId::from_u128).collect();
        for id in &ids {
            assert_eq!(Agent::of(*id), Agent::of(*id));
        }
        for agent in Agent::ALL {
            assert!(ids.iter().any(|id| Agent::of(*id) == agent));
        }
    }
}
