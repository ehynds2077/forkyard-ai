mod palette;

pub use palette::*;

use eframe::egui::{self, Color32, FontFamily, FontId, RichText, Stroke};

pub fn modal(ctx: &egui::Context, id: &'static str) -> egui::Modal {
    egui::Modal::new(egui::Id::unique(id))
        .frame(egui::Frame::window(&ctx.global_style()).inner_margin(22.0))
}

/// The weights of Geist the designs use. Regular is the app's body text.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Weight {
    Regular,
    Medium,
    Semibold,
    Bold,
}

/// Geist at `size`. egui has no weights of its own, so each is a family.
pub fn font(size: f32, weight: Weight) -> FontId {
    let family = match weight {
        Weight::Regular => return FontId::proportional(size),
        Weight::Medium => "Geist Medium",
        Weight::Semibold => "Geist Semibold",
        Weight::Bold => "Geist Bold",
    };
    FontId::new(size, FontFamily::Name(family.into()))
}

/// IBM Plex Mono at `size`, for code, times and file names.
pub fn mono(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("Plex Mono".into()))
}

/// Its medium weight, for labels and counts.
pub fn mono_medium(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("Plex Mono Medium".into()))
}

/// A section label: small capitals in the label type, spaced out.
pub fn label_job(text: &str, color: Color32) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::default();
    job.append(
        &text.to_uppercase(),
        0.0,
        egui::TextFormat {
            font_id: mono_medium(11.0),
            color,
            extra_letter_spacing: 0.86,
            ..Default::default()
        },
    );
    job
}

const GEIST: &[u8] = include_bytes!("../../../../assets/fonts/Geist.ttf");
const PLEX_MONO: &[u8] = include_bytes!("../../../../assets/fonts/IBMPlexMono-Regular.ttf");
const PLEX_MONO_MEDIUM: &[u8] = include_bytes!("../../../../assets/fonts/IBMPlexMono-Medium.ttf");

fn install_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    // The platform's own typeface comes after Geist, for what Geist lacks.
    #[cfg(target_os = "macos")]
    if let Ok(bytes) = std::fs::read("/System/Library/Fonts/SFNS.ttf") {
        fonts
            .font_data
            .insert("system".into(), egui::FontData::from_owned(bytes).into());
        fonts
            .families
            .entry(FontFamily::Proportional)
            .or_default()
            .insert(0, "system".into());
        if let Ok(bytes) = std::fs::read("/System/Library/Fonts/Menlo.ttc") {
            fonts
                .font_data
                .insert("terminal".into(), egui::FontData::from_owned(bytes).into());
            fonts
                .families
                .entry(FontFamily::Monospace)
                .or_default()
                .insert(0, "terminal".into());
        }
        // System fallbacks go ahead of egui's own last-resort icon and emoji
        // fonts, whose glyphs are a full em wide and spill out of the cell.
        // Apple Symbols has Claude Code's tool-output connector (⎿); STIX Two
        // Math has the media symbols it uses for messages and modes (⏺ ⏵ ⏸).
        let monospace = fonts.families.entry(FontFamily::Monospace).or_default();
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
    let fallback = fonts.families[&FontFamily::Proportional].clone();
    for (name, weight) in [
        ("Geist", 400.0),
        ("Geist Medium", 500.0),
        ("Geist Semibold", 600.0),
        ("Geist Bold", 700.0),
    ] {
        let mut data = egui::FontData::from_static(GEIST);
        data.tweak.coords.push("wght", weight);
        fonts.font_data.insert(name.into(), data.into());
        let mut family = fallback.clone();
        family.insert(0, name.into());
        fonts.families.insert(FontFamily::Name(name.into()), family);
    }
    fonts
        .families
        .entry(FontFamily::Proportional)
        .or_default()
        .insert(0, "Geist".into());
    // A terminal keeps the platform's monospace, which has the box drawing
    // and symbols its programs use. Plex Mono falls back on it.
    let monospace = fonts.families[&FontFamily::Monospace].clone();
    for (name, bytes) in [
        ("Plex Mono", PLEX_MONO),
        ("Plex Mono Medium", PLEX_MONO_MEDIUM),
    ] {
        fonts
            .font_data
            .insert(name.into(), egui::FontData::from_static(bytes).into());
        let mut family = monospace.clone();
        family.insert(0, name.into());
        fonts.families.insert(FontFamily::Name(name.into()), family);
    }
    ctx.set_fonts(fonts);
}

/// Loads the fonts and dresses the app for the shift that is on.
pub fn install(ctx: &egui::Context) {
    install_fonts(ctx);
    apply(ctx);
}

/// Changes shift: every colour asked for from now on is the new shift's.
pub fn set_shift(ctx: &egui::Context, shift: Shift) {
    if palette::shift() != shift {
        palette::set(shift);
        apply(ctx);
    }
}

fn apply(ctx: &egui::Context) {
    let day = shift() == Shift::Day;
    let p = palette();
    ctx.set_theme(if day {
        egui::Theme::Light
    } else {
        egui::Theme::Dark
    });
    let mut visuals = if day {
        egui::Visuals::light()
    } else {
        egui::Visuals::dark()
    };
    visuals.panel_fill = p.canvas;
    visuals.window_fill = p.surface;
    visuals.extreme_bg_color = p.inset;
    visuals.faint_bg_color = p.surface;
    visuals.code_bg_color = p.inset;
    visuals.text_edit_bg_color = Some(p.inset);
    visuals.override_text_color = Some(p.body);
    visuals.weak_text_color = Some(p.subtle);
    visuals.selection.bg_fill = p.select;
    visuals.selection.stroke = Stroke::new(1.0, p.accent);
    visuals.hyperlink_color = p.accent;
    visuals.window_stroke = Stroke::new(1.0, p.edge);
    visuals.window_corner_radius = 12.into();
    visuals.menu_corner_radius = 12.into();
    // Whatever floats over the page is a card with one soft shadow.
    let shadow = egui::Shadow {
        offset: [0, 14],
        blur: 50,
        spread: 5,
        color: Color32::from_black_alpha(if day { 0x26 } else { 0x47 }),
    };
    visuals.window_shadow = shadow;
    visuals.popup_shadow = shadow;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, p.edge);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, p.subtle);
    for widget in [
        &mut visuals.widgets.inactive,
        &mut visuals.widgets.hovered,
        &mut visuals.widgets.active,
        &mut visuals.widgets.open,
    ] {
        widget.corner_radius = 7.into();
        widget.fg_stroke = Stroke::new(1.0, p.title);
        widget.bg_stroke = Stroke::new(1.0, p.edge);
        widget.expansion = 0.0;
    }
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, p.body);
    visuals.widgets.inactive.bg_fill = p.raised;
    visuals.widgets.inactive.weak_bg_fill = p.raised;
    visuals.widgets.hovered.bg_fill = p.hover;
    visuals.widgets.hovered.weak_bg_fill = p.hover;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, p.dim);
    visuals.widgets.active.bg_fill = p.select;
    visuals.widgets.active.weak_bg_fill = p.select;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, p.yellow);
    visuals.widgets.open.bg_fill = p.select;
    visuals.widgets.open.weak_bg_fill = p.select;
    ctx.set_visuals(visuals);
    ctx.global_style_mut(|style| {
        style.spacing.item_spacing = egui::vec2(8.0, 8.0);
        style.spacing.button_padding = egui::vec2(12.0, 8.0);
        style.spacing.interact_size.y = 32.0;
        style.spacing.window_margin = egui::Margin::same(22);
        for (kind, font) in [
            (egui::TextStyle::Body, font(14.0, Weight::Regular)),
            (egui::TextStyle::Button, font(13.0, Weight::Medium)),
            (egui::TextStyle::Small, font(12.0, Weight::Regular)),
            (egui::TextStyle::Heading, font(24.0, Weight::Semibold)),
        ] {
            style.text_styles.insert(kind, font);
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

/// The field of a dialog that renames something. The name is selected when
/// the dialog opens, so that typing replaces it. Returns the field, and
/// whether Enter was pressed in it.
pub fn name_field(
    ui: &mut egui::Ui,
    id: &'static str,
    name: &mut String,
    select: &mut bool,
) -> (egui::Response, bool) {
    let id = egui::Id::unique(id);
    let enter = ui.memory(|memory| memory.has_focus(id))
        && ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
    let mut output = egui::TextEdit::singleline(name)
        .id(id)
        .desired_width(f32::INFINITY)
        .show(ui);
    if *select {
        output.response.request_focus();
        output
            .state
            .cursor
            .set_char_range(Some(egui::text::CCursorRange::select_all_str(name)));
        output.state.store(ui.ctx(), output.response.id);
        *select = false;
    }
    (output.response.response, enter)
}

pub fn primary(text: &str) -> egui::Button<'_> {
    egui::Button::new(
        RichText::new(text)
            .color(ink())
            .font(font(13.0, Weight::Semibold)),
    )
    .fill(yellow())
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
    working_indicator_colored(ui, live())
}

pub fn working_indicator_colored(ui: &mut egui::Ui, color: Color32) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(8.0, 14.0), egui::Sense::hover());
    paint_working_colored(ui, rect.center(), 11.0, color);
    response
}

/// The Forkyard mark, `height` tall, wherever the brand appears in the window.
pub fn brand_mark(ui: &mut egui::Ui, height: f32) {
    // The mark is drawn 43 by 36.
    let size = egui::vec2(height * 43.0 / 36.0, height);
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    crate::shared::art::mark(ui, rect);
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
    let stroke = Stroke::new(1.5, subtle());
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
            p.circle_filled(point(7.0, 11.0), 1.2, subtle());
            p.circle_filled(point(13.0, 11.0), 1.2, subtle());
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
    Preset,
}

impl FieldIcon {
    pub fn color(self) -> Color32 {
        match self {
            Self::Project => accent(),
            Self::Agent => live(),
            Self::Model => violet(),
            Self::Effort => wait(),
            Self::Preset => orange(),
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
        FieldIcon::Preset => {
            // A star: a pentagon with a triangle on each side. It sits a
            // little low, where its points make it look centred.
            let corner = |turns: f32, radius: f32| {
                let angle = (turns / 10.0 - 0.25) * std::f32::consts::TAU;
                at(radius * angle.cos(), 0.6 + radius * angle.sin())
            };
            let inner: Vec<_> = (0..5).map(|i| corner(2.0 * i as f32 + 1.0, 3.1)).collect();
            for (i, &after) in inner.iter().enumerate() {
                let before = inner[(i + 4) % 5];
                fill(vec![before, corner(2.0 * i as f32, 7.2), after]);
            }
            fill(inner);
        }
    }
}

/// The space either side of a split button's contents, and between its icon
/// and its name.
pub const SPLIT_PADDING: f32 = 8.0;
pub const SPLIT_GAP: f32 = 6.0;
/// The size of the icon a split button starts with.
pub const SPLIT_ICON: f32 = 15.3;
/// The width of the part of a split button that opens its menu.
pub const SPLIT_MENU: f32 = 18.0;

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
    // A tool is its icon and its name. The part under the pointer is all
    // that is filled in.
    let corners = |left: bool, right: bool| egui::CornerRadius {
        nw: if left { 6 } else { 0 },
        sw: if left { 6 } else { 0 },
        ne: if right { 6 } else { 0 },
        se: if right { 6 } else { 0 },
    };
    let parts = [
        (&main, main_rect, corners(true, !split), open && !split),
        (&menu, menu_rect, corners(!split, true), open),
    ];
    for (response, part, corners, open) in parts.into_iter().take(1 + usize::from(split)) {
        let fill = if open {
            select()
        } else if response.is_pointer_button_down_on() {
            hover()
        } else if response.hovered() || response.has_focus() {
            raised()
        } else {
            continue;
        };
        ui.painter().rect_filled(part, corners, fill);
    }
    let enabled = ui.is_enabled();
    if split {
        let ink = if !enabled {
            faint()
        } else if open || menu.hovered() {
            title()
        } else {
            dim()
        };
        paint_chevron_down(ui.painter(), menu_rect.center(), ink);
    }
    let icon = egui::pos2(
        main_rect.left() + SPLIT_PADDING + SPLIT_ICON / 2.0,
        main_rect.center().y,
    );
    let ink = if enabled { body() } else { faint() };
    ui.painter().galley_with_override_text_color(
        egui::pos2(
            icon.x + SPLIT_ICON / 2.0 + SPLIT_GAP,
            main_rect.center().y - label.size().y / 2.0,
        ),
        label.clone(),
        ink,
    );
    SplitButton {
        main,
        menu,
        menu_rect,
        icon,
    }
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
