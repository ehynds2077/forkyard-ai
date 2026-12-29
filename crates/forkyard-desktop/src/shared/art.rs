//! The drawings bundled with the app: line icons, the three agents and the mark.
use super::theme;
use eframe::egui::{self, Color32, Pos2, Rect, Stroke, TextureHandle, Ui, Vec2, pos2, vec2};
use forkyard_core::SessionId;
use std::{sync::Arc, time::Duration};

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
    pub const CLOCK: Self = icon!("clock-3");
    pub const CHECKED: Self = icon!("circle-check");
    pub const PENDING: Self = icon!("pending");
    pub const BRANCH: Self = icon!("branch");
    pub const MANAGER: Self = icon!("bot");
    pub const ADD: Self = icon!("plus");
    pub const FILTER: Self = icon!("list-filter");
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

pub fn star(ui: &Ui, center: Pos2, size: f32, color: Color32, filled: bool) {
    ui.painter().text(
        center,
        egui::Align2::CENTER_CENTER,
        if filled { "★" } else { "☆" },
        egui::FontId::proportional(size),
        color,
    );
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

/// A commit follows the branch into the trunk while a merge runs.
pub fn merging(ui: &Ui, center: Pos2) {
    if !ui.is_rect_visible(Rect::from_center_size(center, Vec2::splat(18.0))) {
        return;
    }
    let ink = theme::violet();
    Icon::BRANCH.paint(ui, center, 16.0, ink);
    if ui.style().animation_time <= 0.0 {
        return;
    }
    // The two nodes on the 16-point icon are 4 points either side of center.
    let phase = (ui.input(|i| i.time) * 0.6).fract() as f32;
    let t = (phase / 0.75).min(1.0);
    let angle = t * t * (3.0 - 2.0 * t) * std::f32::consts::FRAC_PI_2;
    let (sin, cos) = angle.sin_cos();
    let dot = center - vec2(4.0, 4.0) + vec2(cos, sin) * 8.0;
    // Let the dot spread and fade as it arrives.
    let landing = (phase - 0.75).max(0.0) * 4.0;
    let color = ink.gamma_multiply(1.0 - landing);
    ui.painter()
        .circle_filled(dot, 3.8 + landing * 1.5, color.gamma_multiply(0.28));
    ui.painter().circle_filled(dot, 2.1, color);
    ui.ctx().request_repaint_after(Duration::from_millis(50));
}

/// The dot that says an agent is waiting for you.
pub fn waiting(ui: &Ui, center: Pos2) {
    ui.painter().circle_filled(center, 3.5, theme::wait());
}

/// The blue counterpart to the waiting dot, once the user has read the turn.
pub fn lounging(ui: &Ui, center: Pos2) {
    ui.painter().circle_filled(center, 3.5, theme::lounge());
}

/// The number in a badge `size` tall, and how wide the badge is: a circle for
/// one or two digits, and longer for more.
fn badge_text(ui: &Ui, size: f32, count: usize, ink: Color32) -> (Arc<egui::Galley>, f32) {
    let text = if count > 99 {
        "99+".to_owned()
    } else {
        count.to_string()
    };
    let digits = text.len();
    let font = theme::mono_medium(size * if digits == 1 { 0.6 } else { 0.51 });
    let galley = ui.painter().layout_no_wrap(text, font, ink);
    let width = if digits > 2 {
        (galley.size().x + size * 0.5).max(size)
    } else {
        size
    };
    (galley, width)
}

/// How wide a badge for `count` is.
pub fn badge_width(ui: &Ui, size: f32, count: usize) -> f32 {
    badge_text(ui, size, count, Color32::WHITE).1
}

/// How many agents wait for the user, in a filled badge that ends at `right`.
pub fn waiting_badge(ui: &Ui, right: Pos2, size: f32, count: usize) {
    let (galley, width) = badge_text(ui, size, count, theme::ink());
    let rect = Rect::from_center_size(right - vec2(width * 0.5, 0.0), vec2(width, size));
    ui.painter().rect_filled(rect, size * 0.5, theme::yellow());
    ui.painter()
        .galley(rect.center() - galley.size() * 0.5, galley, theme::ink());
}

/// How many agents are working, inside a turning ring that ends at `right`.
pub fn working_badge(ui: &Ui, right: Pos2, size: f32, count: usize) {
    const POINTS: usize = 40;
    /// The share of the ring that is lit.
    const LIT: f32 = 0.625;
    let (galley, width) = badge_text(ui, size, count, theme::title());
    let rect = Rect::from_center_size(right - vec2(width * 0.5, 0.0), vec2(width, size));
    if !ui.is_rect_visible(rect) {
        return;
    }
    let line = size * 0.09;
    let live = theme::live();
    ui.painter().rect(
        rect,
        size * 0.5,
        live.gamma_multiply(0.14),
        Stroke::new(line, live.gamma_multiply(0.3)),
        egui::StrokeKind::Inside,
    );
    let mut turn = 0.0;
    if ui.style().animation_time > 0.0 {
        // As fast as the ring beside a session.
        turn = (ui.input(|input| input.time) * 2.4 / std::f64::consts::TAU).fract() as f32;
        ui.ctx().request_repaint_after(Duration::from_millis(50));
    }
    let track = rect.shrink(line * 0.5);
    let points = (0..=POINTS)
        .map(|i| around(track, turn + LIT * i as f32 / POINTS as f32))
        .collect();
    ui.painter()
        .add(egui::Shape::line(points, Stroke::new(line, live)));
    ui.painter()
        .galley(rect.center() - galley.size() * 0.5, galley, theme::title());
}

/// The point a share `at` of the way round `rect`, whose ends are half
/// circles, clockwise from where its top edge starts.
fn around(rect: Rect, at: f32) -> Pos2 {
    let radius = rect.height() * 0.5;
    let straight = (rect.width() - rect.height()).max(0.0);
    let bend = std::f32::consts::PI * radius;
    let mut along = at.rem_euclid(1.0) * 2.0 * (straight + bend);
    let (left, right) = (rect.left() + radius, rect.left() + radius + straight);
    if along < straight {
        return pos2(left + along, rect.top());
    }
    along -= straight;
    if along < bend {
        let (sin, cos) = (along / radius).sin_cos();
        return pos2(right + radius * sin, rect.center().y - radius * cos);
    }
    along -= bend;
    if along < straight {
        return pos2(right - along, rect.bottom());
    }
    let (sin, cos) = ((along - straight) / radius).sin_cos();
    pos2(left - radius * sin, rect.center().y + radius * cos)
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
    pub(crate) fn size(self) -> Vec2 {
        match self {
            Self::Sunglasses => vec2(20.0, 24.0),
            Self::Headphones => vec2(28.0, 22.0),
            Self::Beanie => vec2(16.0, 22.0),
        }
    }

    pub(crate) fn texture(self, ctx: &egui::Context) -> TextureHandle {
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
