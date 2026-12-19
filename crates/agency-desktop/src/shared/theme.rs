use eframe::egui::{self, Color32, RichText, Stroke};

pub const CANVAS: Color32 = Color32::from_rgb(25, 26, 32);
pub const SIDEBAR: Color32 = Color32::from_rgb(20, 21, 26);
pub const SURFACE: Color32 = Color32::from_rgb(34, 35, 44);
pub const HOVER: Color32 = Color32::from_rgb(44, 46, 57);
pub const BORDER: Color32 = Color32::from_rgb(53, 55, 67);
pub const TEXT: Color32 = Color32::from_rgb(237, 238, 244);
pub const MUTED: Color32 = Color32::from_rgb(158, 161, 178);
pub const ACCENT: Color32 = Color32::from_rgb(138, 180, 255);
pub const ACCENT_BG: Color32 = Color32::from_rgb(33, 46, 74);
pub const GREEN: Color32 = Color32::from_rgb(141, 206, 174);
pub const AMBER: Color32 = Color32::from_rgb(231, 190, 126);
/// A stopped session with something new for the user.
pub const ORANGE: Color32 = Color32::from_rgb(247, 150, 90);
/// A stopped session the user has already looked at.
pub const SEEN: Color32 = ACCENT;
pub const RED: Color32 = Color32::from_rgb(238, 152, 161);
pub const VIOLET: Color32 = Color32::from_rgb(190, 168, 255);

pub fn modal(ctx: &egui::Context, id: &'static str) -> egui::Modal {
    egui::Modal::new(egui::Id::unique(id))
        .frame(egui::Frame::window(&ctx.style_of(egui::Theme::Dark)).inner_margin(22.0))
}

pub fn install(ctx: &egui::Context) {
    ctx.set_theme(egui::Theme::Dark);
    let mut fonts = egui::FontDefinitions::default();
    // Use the platform's native UI typeface when available; egui supplies the fallback.
    #[cfg(target_os = "macos")]
    if let Ok(bytes) = std::fs::read("/System/Library/Fonts/SFNS.ttf") {
        fonts
            .font_data
            .insert("system".into(), egui::FontData::from_owned(bytes).into());
        fonts
            .families
            .entry(egui::FontFamily::Proportional)
            .or_default()
            .insert(0, "system".into());
        if let Ok(bytes) = std::fs::read("/System/Library/Fonts/Menlo.ttc") {
            fonts
                .font_data
                .insert("terminal".into(), egui::FontData::from_owned(bytes).into());
            fonts
                .families
                .entry(egui::FontFamily::Monospace)
                .or_default()
                .insert(0, "terminal".into());
        }
        // System fallbacks go ahead of egui's own last-resort icon and emoji
        // fonts, whose glyphs are a full em wide and spill out of the cell.
        // Apple Symbols has Claude Code's tool-output connector (⎿); STIX Two
        // Math has the media symbols it uses for messages and modes (⏺ ⏵ ⏸).
        let monospace = fonts
            .families
            .entry(egui::FontFamily::Monospace)
            .or_default();
        let mut position = monospace
            .iter()
            .position(|name| name == "egui-icons")
            .unwrap_or(monospace.len());
        for (name, path) in [
            (
                "unicode",
                "/System/Library/Fonts/Supplemental/Arial Unicode.ttf",
            ),
            ("symbols", "/System/Library/Fonts/Apple Symbols.ttf"),
            ("math", "/System/Library/Fonts/Supplemental/STIXTwoMath.otf"),
        ] {
            if let Ok(bytes) = std::fs::read(path) {
                fonts
                    .font_data
                    .insert(name.into(), egui::FontData::from_owned(bytes).into());
                monospace.insert(position, name.into());
                position += 1;
            }
        }
    }
    crate::app::sidebar::install_fonts(&mut fonts);
    ctx.set_fonts(fonts);
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = CANVAS;
    visuals.window_fill = SURFACE;
    visuals.extreme_bg_color = SIDEBAR;
    visuals.faint_bg_color = SURFACE;
    visuals.text_edit_bg_color = Some(SIDEBAR);
    visuals.override_text_color = Some(TEXT);
    visuals.weak_text_color = Some(MUTED);
    visuals.selection.bg_fill = ACCENT_BG;
    visuals.selection.stroke = Stroke::new(1.0, ACCENT);
    visuals.hyperlink_color = ACCENT;
    visuals.window_stroke = Stroke::new(1.0, BORDER);
    visuals.window_corner_radius = 14.into();
    visuals.menu_corner_radius = 8.into();
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, MUTED);
    for widget in [
        &mut visuals.widgets.inactive,
        &mut visuals.widgets.hovered,
        &mut visuals.widgets.active,
        &mut visuals.widgets.open,
    ] {
        widget.corner_radius = 7.into();
        widget.fg_stroke = Stroke::new(1.0, TEXT);
        widget.bg_stroke = Stroke::new(1.0, BORDER);
        widget.expansion = 0.0;
    }
    visuals.widgets.inactive.bg_fill = SURFACE;
    visuals.widgets.inactive.weak_bg_fill = SURFACE;
    visuals.widgets.hovered.bg_fill = HOVER;
    visuals.widgets.hovered.weak_bg_fill = HOVER;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, MUTED);
    visuals.widgets.active.bg_fill = ACCENT_BG;
    visuals.widgets.active.weak_bg_fill = ACCENT_BG;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, ACCENT);
    visuals.widgets.open.bg_fill = ACCENT_BG;
    visuals.widgets.open.weak_bg_fill = ACCENT_BG;
    ctx.set_visuals(visuals);
    ctx.global_style_mut(|style| {
        style.spacing.item_spacing = egui::vec2(8.0, 8.0);
        style.spacing.button_padding = egui::vec2(12.0, 8.0);
        style.spacing.interact_size.y = 32.0;
        style.spacing.window_margin = egui::Margin::same(22);
        for (kind, size) in [
            (egui::TextStyle::Body, 14.0),
            (egui::TextStyle::Button, 13.0),
            (egui::TextStyle::Small, 12.0),
            (egui::TextStyle::Heading, 24.0),
        ] {
            style
                .text_styles
                .insert(kind, egui::FontId::proportional(size));
        }
    });
}

pub fn compact_style(ui: &mut egui::Ui) {
    use egui::TextStyle;

    let style = ui.style_mut();
    for (kind, size) in [
        (TextStyle::Heading, 18.0),
        (TextStyle::Body, 12.0),
        (TextStyle::Button, 12.0),
        (TextStyle::Small, 11.0),
        (TextStyle::Monospace, 11.0),
    ] {
        if let Some(font) = style.text_styles.get_mut(&kind) {
            font.size = size;
        }
    }
    style.spacing.item_spacing = egui::vec2(6.0, 3.0);
    style.spacing.button_padding = egui::vec2(7.0, 2.0);
    style.spacing.interact_size.y = 22.0;
}

/// Popup areas start from the global style, not their toolbar's compact spacing.
/// A menu config also carries these dimensions through to its submenus.
fn compact_menu_style(style: &mut egui::Style) {
    egui::containers::menu::menu_style(style);
    style.spacing.item_spacing = egui::vec2(6.0, 2.0);
    style.spacing.button_padding = egui::vec2(8.0, 2.0);
    style.spacing.interact_size.y = 24.0;
}

/// Use these constructors for popup entry points so menus share one density.
/// Nested `ui.menu_button` calls inherit the configured style automatically.
pub fn menu_button(button: egui::Button<'_>) -> egui::containers::menu::MenuButton<'_> {
    egui::containers::menu::MenuButton::from_button(button)
        .config(egui::containers::menu::MenuConfig::new().style(compact_menu_style))
}

pub fn context_menu(response: &egui::Response) -> egui::Popup<'_> {
    egui::Popup::context_menu(response).style(compact_menu_style)
}

/// A menu that opens under a button drawn by the caller, such as an icon.
pub fn popup_menu(response: &egui::Response) -> egui::Popup<'_> {
    egui::Popup::menu(response).style(compact_menu_style)
}

pub fn combo_box<'a>(id_salt: impl egui::AsIdSalt) -> egui::ComboBox<'a> {
    egui::ComboBox::from_id_salt(id_salt).popup_style(compact_menu_style.into())
}

/// A dropdown with a search field in it. Only a click outside closes it: one on
/// the field, to type, is not a choice.
pub fn search_combo_box<'a>(id_salt: impl egui::AsIdSalt) -> egui::ComboBox<'a> {
    combo_box(id_salt).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
}

/// Whether Enter was pressed to add, save or send what is typed, taking the
/// press. Shift+Enter is left for the field, where it starts a new line:
/// egui's own check for a bare Enter takes that one too.
pub fn submit_key(input: &mut egui::InputState) -> bool {
    let events = input.events.len();
    input.events.retain(|event| {
        !matches!(
            event,
            egui::Event::Key { key: egui::Key::Enter, pressed: true, modifiers, .. }
                if !modifiers.shift
        )
    });
    input.events.len() < events
}

pub fn primary(text: &str) -> egui::Button<'_> {
    egui::Button::new(RichText::new(text).color(SIDEBAR).strong())
        .fill(ACCENT)
        .min_size(egui::vec2(0.0, 36.0))
}

pub fn badge(ui: &mut egui::Ui, text: &str, color: Color32) {
    egui::Frame::new()
        .fill(color.gamma_multiply(0.12))
        .corner_radius(5)
        .inner_margin(egui::Margin::symmetric(7, 3))
        .show(ui, |ui| {
            ui.label(RichText::new(text).size(11.0).color(color));
        });
}

pub fn dot(ui: &mut egui::Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(8.0, 14.0), egui::Sense::hover());
    ui.painter().circle_filled(rect.center(), 3.0, color);
}

/// A quiet activity ring; no progress percentage is implied. Only visible
/// indicators request animation frames, and a zero animation time stays still.
pub fn paint_working(ui: &egui::Ui, center: egui::Pos2, size: f32) {
    paint_working_colored(ui, center, size, GREEN);
}

pub fn paint_working_colored(ui: &egui::Ui, center: egui::Pos2, size: f32, color: Color32) {
    let rect = egui::Rect::from_center_size(center, egui::Vec2::splat(size));
    if !ui.is_rect_visible(rect) {
        return;
    }
    let animate = ui.style().animation_time > 0.0;
    let angle = if animate {
        ui.input(|i| i.time) as f32 * 2.4
    } else {
        0.0
    };
    let radius = size / 2.0 - 1.0;
    ui.painter()
        .circle_stroke(center, radius, Stroke::new(1.4, color.gamma_multiply(0.2)));
    let points = (0..=20)
        .map(|step| {
            let phase = angle + step as f32 / 20.0 * std::f32::consts::TAU * 0.7;
            center + egui::vec2(phase.cos(), phase.sin()) * radius
        })
        .collect();
    ui.painter()
        .add(egui::Shape::line(points, Stroke::new(1.4, color)));
    if animate {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(50));
    }
}

pub fn working_indicator(ui: &mut egui::Ui) -> egui::Response {
    working_indicator_colored(ui, GREEN)
}

pub fn working_indicator_colored(ui: &mut egui::Ui, color: Color32) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(8.0, 14.0), egui::Sense::hover());
    paint_working_colored(ui, rect.center(), 11.0, color);
    response
}

const BRAND_MARK_PNG: &[u8] = include_bytes!("../../../../assets/agency-mark.png");

/// The app icon's tile, wherever the brand appears inside the window.
pub fn brand_mark(ui: &mut egui::Ui, size: f32) {
    let (rect, _) = ui.allocate_exact_size(egui::Vec2::splat(size), egui::Sense::hover());
    let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
    ui.painter()
        .image(brand_texture(ui.ctx()).id(), rect, uv, Color32::WHITE);
}

fn brand_texture(ctx: &egui::Context) -> egui::TextureHandle {
    let id = egui::Id::unique("agency-brand-mark");
    if let Some(texture) = ctx.data(|data| data.get_temp::<egui::TextureHandle>(id)) {
        return texture;
    }
    let image = brand_image();
    // Mipmaps keep the pixel art crisp at sidebar sizes.
    let options = egui::TextureOptions::LINEAR.with_mipmap_mode(Some(egui::TextureFilter::Linear));
    let texture = ctx.load_texture("agency-brand-mark", image, options);
    ctx.data_mut(|data| data.insert_temp(id, texture.clone()));
    texture
}

fn brand_image() -> egui::ColorImage {
    let icon = eframe::icon_data::from_png_bytes(BRAND_MARK_PNG)
        .expect("The bundled brand mark is a valid PNG");
    egui::ColorImage::from_rgba_unmultiplied(
        [icon.width as usize, icon.height as usize],
        &icon.rgba,
    )
}

pub enum FeatureIcon {
    Agents,
    Worktree,
    Terminal,
}

pub fn feature_icon(ui: &mut egui::Ui, icon: FeatureIcon) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(30.0, 40.0), egui::Sense::hover());
    let origin = rect.center() - egui::vec2(10.0, 10.0);
    let p = ui.painter();
    let stroke = Stroke::new(1.5, MUTED);
    let point = |x, y| origin + egui::vec2(x, y);
    match icon {
        FeatureIcon::Agents => {
            p.rect_stroke(
                egui::Rect::from_min_size(point(1.0, 5.0), egui::vec2(18.0, 14.0)),
                4,
                stroke,
                egui::StrokeKind::Inside,
            );
            p.line_segment([point(10.0, 1.0), point(10.0, 5.0)], stroke);
            p.circle_filled(point(7.0, 11.0), 1.2, MUTED);
            p.circle_filled(point(13.0, 11.0), 1.2, MUTED);
        }
        FeatureIcon::Worktree => {
            p.line_segment([point(5.0, 5.0), point(5.0, 16.0)], stroke);
            p.line_segment([point(5.0, 12.0), point(15.0, 7.0)], stroke);
            for (x, y) in [(5.0, 3.0), (5.0, 18.0), (15.0, 5.0)] {
                p.circle_stroke(point(x, y), 2.5, stroke);
            }
        }
        FeatureIcon::Terminal => {
            p.rect_stroke(
                egui::Rect::from_min_size(point(0.0, 3.0), egui::vec2(21.0, 16.0)),
                3,
                stroke,
                egui::StrokeKind::Inside,
            );
            p.line_segment([point(5.0, 8.0), point(8.0, 11.0)], stroke);
            p.line_segment([point(8.0, 11.0), point(5.0, 14.0)], stroke);
            p.line_segment([point(11.0, 14.0), point(16.0, 14.0)], stroke);
        }
    }
}

/// What a form's field chooses. Each has its own icon and colour, so that a
/// form of dropdowns does not read as one control repeated.
#[derive(Clone, Copy)]
pub enum FieldIcon {
    Project,
    Agent,
    Model,
    Effort,
}

impl FieldIcon {
    pub fn color(self) -> Color32 {
        match self {
            Self::Project => ACCENT,
            Self::Agent => GREEN,
            Self::Model => VIOLET,
            Self::Effort => AMBER,
        }
    }
}

/// A field's name with its icon before it. The response is the name's, for
/// `labelled_by`.
pub fn field_label(ui: &mut egui::Ui, icon: FieldIcon, name: &str) -> egui::Response {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let (rect, _) = ui.allocate_exact_size(egui::vec2(14.0, 16.0), egui::Sense::hover());
        paint_field_icon(ui, rect.center(), icon, icon.color());
        ui.strong(name)
    })
    .inner
}

/// A field's icon, about 14×14 and centred on `center`. Each is a solid
/// shape, built from convex pieces that overlap so no seam shows between them.
pub fn paint_field_icon(ui: &egui::Ui, center: egui::Pos2, icon: FieldIcon, color: Color32) {
    let painter = ui.painter();
    let at = |x: f32, y: f32| center + egui::vec2(x, y);
    let fill = |points: Vec<egui::Pos2>| {
        painter.add(egui::Shape::convex_polygon(points, color, Stroke::NONE));
    };
    match icon {
        FieldIcon::Project => {
            // A folder: its tab, then the body the tab sits on.
            painter.rect_filled(
                egui::Rect::from_min_max(at(-6.5, -5.5), at(-0.5, 0.0)),
                1.5,
                color,
            );
            fill(vec![
                at(-1.5, -5.5),
                at(0.8, -3.2),
                at(0.8, 0.0),
                at(-1.5, 0.0),
            ]);
            painter.rect_filled(
                egui::Rect::from_min_max(at(-6.5, -3.2), at(6.5, 5.5)),
                1.5,
                color,
            );
        }
        FieldIcon::Agent => {
            // A robot's head, with the eyes cut out of it.
            painter.line_segment([at(0.0, -5.0), at(0.0, -2.0)], Stroke::new(1.4, color));
            painter.circle_filled(at(0.0, -5.6), 1.4, color);
            painter.rect_filled(
                egui::Rect::from_min_max(at(-6.0, -2.8), at(6.0, 6.0)),
                2.5,
                color,
            );
            let behind = ui.visuals().window_fill;
            painter.circle_filled(at(-2.5, 1.4), 1.3, behind);
            painter.circle_filled(at(2.5, 1.4), 1.3, behind);
        }
        FieldIcon::Model => {
            // A sparkle and a smaller one: each star is two crossed diamonds.
            for (x, y, radius) in [(-1.2, 1.2, 5.6), (4.4, -4.2, 2.6)] {
                let waist = radius * 0.27;
                for (across, up) in [(radius, waist), (waist, radius)] {
                    fill(vec![
                        at(x - across, y),
                        at(x, y - up),
                        at(x + across, y),
                        at(x, y + up),
                    ]);
                }
            }
        }
        FieldIcon::Effort => {
            // A lightning bolt: two triangles, one over the other.
            fill(vec![at(2.2, -7.0), at(-4.6, 1.4), at(1.6, 1.4)]);
            fill(vec![at(-2.2, 7.0), at(-1.6, -1.4), at(4.6, -1.4)]);
        }
    }
}

/// A small gear icon (about 14×14) centred on `center`.
pub fn paint_gear(painter: &egui::Painter, center: egui::Pos2, color: Color32) {
    let stroke = egui::Stroke::new(1.4, color);
    for i in 0..8 {
        let angle = i as f32 * std::f32::consts::TAU / 8.0;
        let dir = egui::vec2(angle.cos(), angle.sin());
        painter.line_segment(
            [center + dir * 4.6, center + dir * 7.0],
            Stroke::new(2.4, color),
        );
    }
    painter.circle_stroke(center, 4.8, stroke);
    painter.circle_stroke(center, 1.9, stroke);
}

/// The space either side of a split button's contents, and between its icon
/// and its name.
pub const SPLIT_PADDING: f32 = 9.0;
pub const SPLIT_GAP: f32 = 6.0;
/// The size of the icon a split button starts with.
pub const SPLIT_ICON: f32 = 9.0;
/// The width of the part of a split button that opens its menu.
pub const SPLIT_MENU: f32 = 22.0;

/// One line of text, cut short with an ellipsis where it is wider than `width`.
pub fn one_line(
    ui: &egui::Ui,
    text: &str,
    font: egui::FontId,
    color: Color32,
    width: f32,
) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple(text.to_owned(), font, color, width.max(0.0));
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    ui.painter().layout_job(job)
}

/// The room a split button takes for a name this wide.
pub fn split_button_width(label: f32, split: bool) -> f32 {
    let menu = if split { SPLIT_MENU } else { 0.0 };
    SPLIT_PADDING + SPLIT_ICON + SPLIT_GAP + label + SPLIT_PADDING + menu
}

/// A split button as drawn, but for its icon.
pub struct SplitButton {
    /// The part that acts.
    pub main: egui::Response,
    /// The part that opens the menu: `main` itself for a button that is all menu.
    pub menu: egui::Response,
    pub menu_rect: egui::Rect,
    /// Where the icon goes, before the name.
    pub icon: egui::Pos2,
}

/// A button in two parts under one outline, as the toolbar's Run and Open
/// are: an icon and a name that act when clicked, and with `split` a narrow
/// part beside them that opens a menu. Without `split` the whole button opens
/// the menu. The caller draws the icon and shows the menu.
pub fn split_button(
    ui: &mut egui::Ui,
    id: &str,
    label: &std::sync::Arc<egui::Galley>,
    split: bool,
) -> SplitButton {
    let size = egui::vec2(
        split_button_width(label.size().x, split),
        ui.spacing().interact_size.y,
    );
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    let id = ui.make_persistent_id(id);
    let (main_rect, menu_rect) = if split {
        rect.split_left_right_at_x(rect.right() - SPLIT_MENU)
    } else {
        (rect, rect)
    };
    let main = ui.interact(main_rect, id.with("main"), egui::Sense::click());
    let menu = if split {
        ui.interact(menu_rect, id.with("menu"), egui::Sense::click())
    } else {
        main.clone()
    };
    let open = egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&menu));
    let visuals = &ui.visuals().widgets;
    let radius = visuals.inactive.corner_radius.nw;
    // One outline around both parts, then whichever is under the pointer.
    ui.painter().rect(
        rect,
        radius,
        visuals.inactive.weak_bg_fill,
        visuals.inactive.bg_stroke,
        egui::StrokeKind::Inside,
    );
    let corners = |left: bool, right: bool| egui::CornerRadius {
        nw: if left { radius } else { 0 },
        sw: if left { radius } else { 0 },
        ne: if right { radius } else { 0 },
        se: if right { radius } else { 0 },
    };
    let parts = [
        (&main, main_rect, corners(true, !split), open && !split),
        (&menu, menu_rect, corners(!split, true), open),
    ];
    for (response, part, corners, open) in parts.into_iter().take(1 + usize::from(split)) {
        let state = if open {
            &visuals.open
        } else if response.is_pointer_button_down_on() {
            &visuals.active
        } else if response.hovered() {
            &visuals.hovered
        } else {
            continue;
        };
        ui.painter().rect(
            part,
            corners,
            state.weak_bg_fill,
            state.bg_stroke,
            egui::StrokeKind::Inside,
        );
    }
    if split {
        ui.painter().line_segment(
            [
                menu_rect.left_top() + egui::vec2(0.0, 1.0),
                menu_rect.left_bottom() - egui::vec2(0.0, 1.0),
            ],
            visuals.inactive.bg_stroke,
        );
        paint_chevron_down(ui.painter(), menu_rect.center(), MUTED);
    }
    let icon = egui::pos2(
        main_rect.left() + SPLIT_PADDING + SPLIT_ICON / 2.0,
        main_rect.center().y,
    );
    ui.painter().galley(
        egui::pos2(
            icon.x + SPLIT_ICON / 2.0 + SPLIT_GAP,
            main_rect.center().y - label.size().y / 2.0,
        ),
        label.clone(),
        TEXT,
    );
    SplitButton {
        main,
        menu,
        menu_rect,
        icon,
    }
}

/// An arrow pointing up and out, `size` across and centred on `center`: what
/// opens something in another app.
pub fn paint_open(painter: &egui::Painter, center: egui::Pos2, size: f32, color: Color32) {
    let half = size / 2.0 - 0.5;
    let stroke = Stroke::new(1.4, color);
    let tip = center + egui::vec2(half, -half);
    painter.line_segment([center + egui::vec2(-half, half), tip], stroke);
    painter.add(egui::Shape::line(
        vec![
            center + egui::vec2(-half * 0.3, -half),
            tip,
            center + egui::vec2(half, half * 0.3),
        ],
        stroke,
    ));
}

/// A play triangle `size` tall, centred on `center`: what runs a command.
pub fn paint_play(painter: &egui::Painter, center: egui::Pos2, size: f32, color: Color32) {
    let half = size / 2.0;
    painter.add(egui::Shape::convex_polygon(
        vec![
            center + egui::vec2(-half * 0.75, -half),
            center + egui::vec2(half * 0.9, 0.0),
            center + egui::vec2(-half * 0.75, half),
        ],
        color,
        Stroke::NONE,
    ));
}

/// A dot in a soft ring, centred on `center`: something is running.
pub fn paint_running(painter: &egui::Painter, center: egui::Pos2, color: Color32) {
    painter.circle_filled(center, 5.5, color.gamma_multiply(0.22));
    painter.circle_filled(center, 3.0, color);
}

/// A small chevron pointing down, centred on `center`: what opens a menu.
pub fn paint_chevron_down(painter: &egui::Painter, center: egui::Pos2, color: Color32) {
    painter.add(egui::Shape::line(
        vec![
            center + egui::vec2(-3.5, -1.75),
            center + egui::vec2(0.0, 1.75),
            center + egui::vec2(3.5, -1.75),
        ],
        Stroke::new(1.4, color),
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enter_submits_and_shift_enter_is_left_for_a_new_line() {
        let ctx = egui::Context::default();
        let press = |modifiers, pressed| {
            let mut submitted = false;
            let mut left = 0;
            let mut output = ctx.run_ui(
                egui::RawInput {
                    events: vec![egui::Event::Key {
                        key: egui::Key::Enter,
                        physical_key: None,
                        pressed,
                        repeat: false,
                        modifiers,
                    }],
                    ..Default::default()
                },
                |ui| {
                    submitted = ui.input_mut(submit_key);
                    left = ui.input(|input| input.events.len());
                },
            );
            output.textures_delta.clear();
            (submitted, left)
        };
        // A press that submits is taken, so the field under it starts no line.
        assert_eq!(press(egui::Modifiers::NONE, true), (true, 0));
        assert_eq!(press(egui::Modifiers::COMMAND, true), (true, 0));
        assert_eq!(press(egui::Modifiers::SHIFT, true), (false, 1));
        assert_eq!(
            press(egui::Modifiers::SHIFT | egui::Modifiers::COMMAND, true),
            (false, 1)
        );
        // Letting go of the key is not a second press.
        assert_eq!(press(egui::Modifiers::NONE, false), (false, 1));
    }

    #[test]
    fn brand_mark_is_a_square_image() {
        let image = brand_image();
        assert!(image.size[0] >= 128);
        assert_eq!(image.size[0], image.size[1]);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn terminal_font_covers_claude_code_symbols() {
        let ctx = egui::Context::default();
        install(&ctx);
        ctx.run_ui(Default::default(), |_| {})
            .textures_delta
            .clear();
        let font = egui::FontId::monospace(13.0);
        for c in "⏺⏵⏸⎿⎯⧉✻✽✶✳✢❯↯✔✘☐☒◐●⚠✓✗⬢…".chars()
        {
            assert!(
                ctx.fonts_mut(|f| f.has_glyph(&font, c)),
                "{c} U+{:04X}",
                c as u32
            );
        }
    }
}
