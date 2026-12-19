//! The original pixel agents and symbols exported at 4× for high-DPI displays.
use eframe::egui::{self, Color32, Pos2, Rect, TextureHandle, Ui, Vec2, pos2, vec2};
use std::time::Duration;

#[derive(Clone, Copy)]
pub(in crate::app::sidebar) struct Icon {
    name: &'static str,
    png: &'static [u8],
    size: Vec2,
}

macro_rules! icon {
    ($name:literal, $w:expr, $h:expr) => {
        Icon {
            name: $name,
            png: include_bytes!(concat!("../../../../../../assets/sidebar/", $name, ".png")),
            size: vec2($w, $h),
        }
    };
}

impl Icon {
    pub const MARK: Self = icon!("agent-mark", 20., 18.);
    pub const SETTINGS: Self = icon!("settings", 15.3, 15.3);
    pub const MORE: Self = icon!("ellipsis", 15.3, 15.3);
    pub const DASHBOARD: Self = icon!("layout-dashboard", 16., 16.);
    pub const DASHBOARD_SELECTED: Self = icon!("layout-dashboard-selected", 16., 16.);
    pub const IDLE_COUNT: Self = icon!("working-count", 10.2, 10.2);
    pub const WORKING_COUNT: Self = icon!("working", 12., 12.);
    pub const WAITING_COUNT: Self = icon!("waiting-count", 6., 6.);
    pub const GIT: Self = icon!("branch", 14.4, 14.4);
    pub const MANAGER: Self = icon!("bot", 15.3, 15.3);
    pub const ADD: Self = icon!("plus", 15.3, 15.3);
    pub const OPEN: Self = icon!("folder-open", 16.15, 16.15);
    pub const CLOSED: Self = icon!("folder", 15.2, 15.2);
    pub const FILES: Self = icon!("files", 12.75, 12.75);
    pub const WORKING: Self = icon!("working", 13., 13.);
    pub const WAITING: Self = icon!("waiting", 13., 16.);
    pub(super) const TRIO: [Self; 3] = [
        icon!("sunglasses", 30., 36.),
        icon!("headphones", 42., 33.),
        icon!("propeller-beanie", 24., 33.),
    ];

    fn texture(self, ui: &Ui) -> TextureHandle {
        texture(ui, self.name, || {
            let icon = eframe::icon_data::from_png_bytes(self.png).expect("Bundled sidebar PNG");
            egui::ColorImage::from_rgba_unmultiplied(
                [icon.width as usize, icon.height as usize],
                &icon.rgba,
            )
        })
    }

    pub fn paint(self, ui: &Ui, center: Pos2) {
        self.scaled(ui, center, 1.0);
    }

    pub(super) fn scaled(self, ui: &Ui, center: Pos2, scale: f32) {
        let rect = Rect::from_center_size(center, self.size * scale);
        if ui.is_rect_visible(rect) {
            ui.painter().image(
                self.texture(ui).id(),
                rect,
                Rect::from_min_max(Pos2::ZERO, pos2(1., 1.)),
                Color32::WHITE,
            );
        }
    }

    pub fn spinning(self, ui: &Ui, center: Pos2) {
        let rect = Rect::from_center_size(center, self.size);
        if !ui.is_rect_visible(rect) {
            return;
        }
        let mut mesh = egui::Mesh::with_texture(self.texture(ui).id());
        mesh.add_rect_with_uv(
            rect,
            Rect::from_min_max(Pos2::ZERO, pos2(1., 1.)),
            Color32::WHITE,
        );
        if ui.style().animation_time > 0.0 {
            let angle = ui.input(|input| input.time) as f32 * 2.4;
            mesh.rotate(egui::emath::Rot2::from_angle(angle), center);
            ui.ctx().request_repaint_after(Duration::from_millis(50));
        }
        ui.painter().add(mesh);
    }
}

fn texture(ui: &Ui, name: &'static str, image: impl FnOnce() -> egui::ColorImage) -> TextureHandle {
    let id = egui::Id::unique(("sidebar_art", name));
    if let Some(texture) = ui.data(|d| d.get_temp::<TextureHandle>(id)) {
        return texture;
    }
    let texture = ui
        .ctx()
        .load_texture(name, image(), egui::TextureOptions::LINEAR);
    ui.data_mut(|d| d.insert_temp(id, texture.clone()));
    texture
}

pub(super) fn dashboard_selection(ui: &Ui, rect: Rect, opacity: f32) {
    // Interpolate between the three stops inside egui's rounded rectangle.
    let wash = texture(ui, "dashboard-selection", || {
        let stops = [89, 52, 4].map(|a| Color32::from_rgba_unmultiplied(96, 158, 255, a));
        egui::ColorImage::new([3, 1], stops.to_vec())
    });
    let uv = Rect::from_min_max(pos2(1. / 6., 0.), pos2(5. / 6., 1.));
    let scale = rect.height() / 39.;
    ui.painter().add(
        egui::epaint::RectShape::filled(
            rect,
            (8. * scale).round() as u8,
            Color32::WHITE.gamma_multiply(opacity),
        )
        .with_texture(wash.id(), uv),
    );
    ui.painter().rect_filled(
        Rect::from_center_size(
            rect.left_center() + vec2(3.5 * scale, 0.),
            vec2((3. * scale).max(1.), 19. * scale),
        ),
        2,
        Color32::from_rgb(182, 215, 255).gamma_multiply(opacity),
    );
}

// Each hop has a short pause at its peak, then the next agent takes off.
fn hop(time: f32) -> f32 {
    let t = if time < 0.135 {
        (0.135 - time) / 0.135
    } else {
        (time - 0.145).max(0.) / 0.145
    };
    (1. - t * t).max(0.)
}

pub(in crate::app::sidebar) fn footer(ui: &mut Ui, rect: Rect) {
    let id = ui.make_persistent_id("sidebar_agents");
    let response = ui.interact(rect, id, egui::Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Button, true, "Replay agent animation")
    });
    let now = ui.input(|i| i.time);
    let animate = ui.style().animation_time > 0.;
    // clicked() reads pointer input through the same context lock held by data_mut.
    let replay = response.clicked();
    let start = ui.data_mut(|d| {
        let start = d.get_temp_mut_or_insert_with(id, || now + 0.75);
        if replay {
            *start = now;
        }
        *start
    });
    let time = (now - start) as f32;
    if animate && ui.is_rect_visible(rect) {
        if time < 0. {
            ui.ctx()
                .request_repaint_after(Duration::from_secs_f32(-time));
        } else if time < 0.94 {
            ui.ctx().request_repaint();
        }
    }
    let baseline = rect.bottom() - 21.;
    for (i, actor) in Icon::TRIO.into_iter().enumerate() {
        let phase = if animate {
            hop(time - i as f32 * 0.325)
        } else {
            0.
        };
        let x = rect.left() + rect.width() * (i as f32 + 1.) / 4.;
        let lift = (phase * (9. + 3. * i as f32)).round();
        ui.painter().rect_filled(
            Rect::from_center_size(pos2(x, baseline + 2.), vec2(24. - phase * 10., 2.)),
            0,
            Color32::from_black_alpha((115. - 69. * phase) as u8),
        );
        actor.paint(ui, pos2(x, baseline - actor.size.y * 0.5 - lift));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn three_hops_return_to_rest_and_do_not_loop() {
        for (time, expected) in [(-0.5, 0.), (0., 0.), (0.14, 1.), (0.30, 0.), (2., 0.)] {
            assert!((hop(time) - expected).abs() < 0.001);
        }
    }
}
