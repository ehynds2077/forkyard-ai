//! The two blue sidebars share all geometry below the title.
mod art;

use super::{looks, model::Model, style::Nav};
use crate::settings::view::{SidebarAppearance as Style, SidebarItem};
use eframe::egui::{
    self, Align2, Color32, FontFamily, FontId, Mesh, Painter, Rect, Response, Ui, pos2, vec2,
};

pub(super) use art::{Icon, footer};
pub(super) const TOP: Color32 = Color32::from_rgb(7, 17, 47);
const MIDDLE: Color32 = Color32::from_rgb(9, 30, 73);
const BOTTOM: Color32 = Color32::from_rgb(10, 45, 102);
const ICE: Color32 = Color32::from_rgb(204, 220, 243);

/// Named families keep the rest of Agency on its usual platform fonts.
pub(crate) fn install_fonts(fonts: &mut egui::FontDefinitions) {
    let fallback = fonts.families[&FontFamily::Proportional].clone();
    let geist = include_bytes!("../../../../../assets/sidebar/Geist.ttf").as_slice();
    let space = include_bytes!("../../../../../assets/sidebar/SpaceGrotesk.ttf").as_slice();
    for (name, bytes, weight) in [
        ("Geist", geist, 400.),
        ("Geist Medium", geist, 500.),
        ("Geist Semibold", geist, 600.),
        ("Space Grotesk", space, 700.),
    ] {
        let mut data = egui::FontData::from_static(bytes);
        data.tweak.coords.push("wght", weight);
        fonts.font_data.insert(name.into(), data.into());
        let mut family = fallback.clone();
        family.insert(0, name.into());
        fonts.families.insert(FontFamily::Name(name.into()), family);
    }
}

pub(super) fn font(size: f32, medium: bool) -> FontId {
    let name = if medium { "Geist Medium" } else { "Geist" };
    FontId::new(size, FontFamily::Name(name.into()))
}

fn gradient(p: &Painter, rect: Rect, colors: [Color32; 4]) {
    let mut mesh = Mesh::default();
    for (pos, color) in [
        rect.left_top(),
        rect.right_top(),
        rect.left_bottom(),
        rect.right_bottom(),
    ]
    .into_iter()
    .zip(colors)
    {
        mesh.colored_vertex(pos, color);
    }
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(2, 1, 3);
    p.add(mesh);
}

pub(super) fn background(p: &Painter, rect: Rect, marked: bool) {
    let (top, bottom) = rect.split_top_bottom_at_y(rect.top() + 0.54 * rect.height());
    gradient(p, top, [TOP, TOP, MIDDLE, MIDDLE]);
    gradient(p, bottom, [MIDDLE, MIDDLE, BOTTOM, BOTTOM]);
    if marked {
        let height = rect.height().min(50.);
        let head = Rect::from_min_size(rect.min, vec2(rect.width(), height));
        let start = Color32::from_rgb(24, 54, 101);
        let middle = Color32::from_rgb(17, 39, 80);
        let end = Color32::from_rgb(14, 33, 68);
        let (left, right) = head.split_left_right_at_x(head.left() + head.width() * 0.62);
        gradient(p, left, [start, middle, start, middle]);
        gradient(p, right, [middle, end, middle, end]);
        let line = Rect::from_min_max(head.left_bottom() - vec2(0., 1.), head.max);
        let bright = Color32::from_rgb(73, 110, 166);
        let dark = Color32::from_rgb(29, 49, 86);
        gradient(p, line, [bright, dark, bright, dark]);
    }
}

pub(super) fn miniature(ui: &Ui, rect: Rect, style: Style) {
    let p = ui.painter();
    let marked = style == Style::AgentMark;
    background(p, rect, false);
    let block = |x, y, w, h, fill| {
        p.rect_filled(
            Rect::from_min_size(rect.min + vec2(x, y), vec2(w, h)),
            1,
            fill,
        );
    };
    if marked {
        block(0., 0., rect.width(), 10., Color32::from_rgb(24, 54, 101));
        Icon::MARK.scaled(ui, rect.min + vec2(9., 5.), 0.4);
    }
    block(
        if marked { 15. } else { 6. },
        4.,
        rect.width() * 0.3,
        3.,
        if marked { ICE } else { Color32::WHITE },
    );
    let dashboard = Rect::from_min_size(rect.min + vec2(5., 12.), vec2(rect.width() - 10., 7.));
    art::dashboard_selection(ui, dashboard, 1.);
    block(8., 15., rect.width() * 0.4, 1., ICE);
    for (y, w) in [(22., 0.32), (27., 0.49), (32., 0.37)] {
        block(8., y, rect.width() * w, 1.5, style.muted());
    }
    for (i, agent) in Icon::TRIO.into_iter().enumerate() {
        agent.scaled(
            ui,
            rect.min + vec2(rect.width() * 0.25 * (i + 1) as f32, 39.),
            0.2,
        );
    }
}

pub(super) fn brand(ui: &Ui, rect: Rect, marked: bool) {
    let (family, size, tracking) = if marked {
        Icon::MARK.paint(ui, rect.left_center() + vec2(20., 0.));
        ("Space Grotesk", 21., -0.84)
    } else {
        ("Geist Semibold", 18., -0.36)
    };
    let mut job = egui::text::LayoutJob::default();
    for (index, letter) in ["A", "g", "e", "n", "c", "y"].into_iter().enumerate() {
        let color = if marked {
            Color32::from_rgb(213, 231, 255)
                .lerp_to_gamma(Color32::from_rgb(158, 195, 255), index as f32 / 5.)
        } else {
            Color32::from_rgb(236, 240, 247)
        };
        job.append(
            letter,
            0.,
            egui::TextFormat {
                font_id: FontId::new(size, FontFamily::Name(family.into())),
                color,
                extra_letter_spacing: tracking,
                ..Default::default()
            },
        );
    }
    let galley = ui.painter().layout_job(job);
    let x = if marked { 38. } else { 10. };
    ui.painter().galley(
        rect.left_center() + vec2(x, -galley.size().y * 0.5),
        galley,
        ICE,
    );
}

fn dashboard_counts(ui: &Ui, rect: Rect, model: &Model<'_>) -> f32 {
    let compact = rect.width() < 196.;
    let size = if compact { 11.5 } else { 13. };
    let mut x = rect.right() - 13.;
    for (count, working) in [(model.waiting, false), (model.working, true)] {
        let value = if count > 99 {
            "99+".to_string()
        } else {
            count.to_string()
        };
        let bounds = ui.painter().text(
            pos2(x, rect.center().y),
            Align2::RIGHT_CENTER,
            value,
            font(size, true),
            if working {
                ICE
            } else {
                Color32::from_rgb(219, 233, 255)
            },
        );
        let radius = if working { 6. } else { 3. };
        let gap = if compact && count > 99 { 2. } else { 4. };
        let center = bounds.left_center() - vec2(radius + gap, 0.);
        if !working {
            Icon::WAITING_COUNT.paint(ui, center);
        } else if count == 0 {
            Icon::IDLE_COUNT.paint(ui, center);
        } else {
            Icon::WORKING_COUNT.spinning(ui, center);
        }
        x = center.x - radius - if compact { 5. } else { 9. };
    }
    x
}

pub(super) fn navigation(
    ui: &mut Ui,
    style: Style,
    nav: Nav,
    label: &str,
    selected: bool,
    model: &Model<'_>,
) -> Response {
    let dashboard = nav == Nav::Dashboard;
    let (rect, response) = ui.allocate_exact_size(
        vec2(ui.available_width(), if dashboard { 39. } else { 32. }),
        egui::Sense::click(),
    );
    let p = ui.painter();
    let hot = response.hovered() || response.has_focus();
    let ink = if selected || hot {
        Color32::WHITE
    } else {
        Color32::from_rgb(213, 220, 232)
    };
    let icon = match nav {
        Nav::Dashboard if selected => Icon::DASHBOARD_SELECTED,
        Nav::Dashboard => Icon::DASHBOARD,
        Nav::Tab(SidebarItem::Git) => Icon::GIT,
        Nav::Tab(SidebarItem::Manager) => Icon::MANAGER,
    };
    if selected && !dashboard {
        p.rect_filled(rect, 7, looks::selected(style));
    } else if hot && (!selected || response.has_focus()) {
        p.rect_filled(rect, 7, looks::hover(style));
    }
    let mut title = rect;
    if dashboard {
        let opacity = ui.ctx().animate_bool_with_time_and_easing(
            response.id.with("selection"),
            selected,
            if ui.style().animation_time > 0. {
                0.15
            } else {
                0.
            },
            egui::emath::easing::quadratic_out,
        );
        if opacity > 0. {
            art::dashboard_selection(ui, rect, opacity);
        }
        title.max.x = dashboard_counts(ui, rect, model);
    }
    let compact = dashboard && title.width() < 115.;
    let show_icon = title.width() >= 99.;
    let left = if !show_icon {
        9.
    } else if compact {
        30.
    } else {
        37.
    };
    if show_icon {
        icon.paint(
            ui,
            rect.left_center()
                + vec2(
                    if compact {
                        15.
                    } else if dashboard {
                        20.
                    } else {
                        19.
                    },
                    0.,
                ),
        );
    }
    title.min.x += left;
    let size = if compact { 12.5 } else { 14. };
    let face = if dashboard && selected {
        FontId::new(size, FontFamily::Name("Geist Semibold".into()))
    } else {
        font(size, dashboard)
    };
    looks::title(ui, title, label, face, ink);
    response
}
