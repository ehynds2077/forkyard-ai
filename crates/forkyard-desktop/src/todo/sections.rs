//! The sections of a list: headings the user files todos and notes under.
//! Which of them are folded is this window's own business, so two windows on
//! one list can each show a different part of it.
use super::{
    GAP, GRIP, LEAD, Landing, MARK, ROUND, ROW, add_mark, add_todo_button, field_margin,
    field_shape,
    reorder::{paint_grip, quick_drag_origin},
    row_margin, zoom,
};
use crate::shared::theme;
use eframe::egui::{self, RichText};
use forkyard_core::{MAX_TODO_SECTION_NAME, MAX_TODO_TITLE, TodoSection};
use std::collections::BTreeSet;
use uuid::Uuid;

fn folded_id() -> egui::Id {
    egui::Id::unique("forkyard_folded_todo_sections")
}

/// The sections folded in this window. The app keeps them with the window's
/// layout, so they are still folded when it opens again.
pub fn folded(ctx: &egui::Context) -> BTreeSet<Uuid> {
    ctx.data(|data| data.get_temp(folded_id()))
        .unwrap_or_default()
}

pub fn set_folded(ctx: &egui::Context, sections: BTreeSet<Uuid>) {
    ctx.data_mut(|data| data.insert_temp(folded_id(), sections));
}

/// The section being dragged to another place among its list's sections.
pub struct DraggedSection {
    pub id: Uuid,
}

/// A section's name while it is typed: a new section's, or a new name for one.
pub struct Naming {
    /// The section being renamed. A new one has none yet.
    pub section: Option<Uuid>,
    pub name: String,
    pub focus: bool,
}

impl Naming {
    pub fn new(section: Option<&TodoSection>) -> Self {
        Self {
            section: section.map(|section| section.id),
            name: section
                .map(|section| section.name.clone())
                .unwrap_or_default(),
            focus: true,
        }
    }
}

/// What became of a line being typed.
#[derive(Debug, PartialEq)]
pub enum Typed {
    /// It is still being typed.
    Typing,
    /// It was entered, with this text.
    Entered(String),
    /// It was given up, or left empty.
    Closed,
}

/// A todo's title while it is typed under a section.
pub struct Adding {
    pub section: Uuid,
    pub title: String,
    pub focus: bool,
}

/// What a section's buttons and its menu ask for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Choice {
    /// Type a todo under it.
    Add,
    Rename,
    Delete,
}

pub struct Header {
    /// Where it is, and what draws behind it.
    pub place: Landing,
    /// It was clicked, which folds it or unfolds it.
    pub toggled: bool,
    pub choice: Option<Choice>,
    /// What became of the name being typed in it, if one is.
    pub named: Typed,
}

/// The width of each of a heading's two buttons, and the room between them.
const BUTTON: f32 = 24.0;
const BETWEEN_BUTTONS: f32 = 4.0;
/// The room a heading has above and below what is in it.
const PAD: i8 = 4;

/// The band a heading is drawn on, which sets it apart from the items under
/// it. It is lighter while the pointer is on the heading.
fn band(rect: egui::Rect, lit: bool) -> egui::epaint::RectShape {
    let fill = if lit { theme::edge() } else { theme::hover() };
    egui::epaint::RectShape::filled(rect, ROUND, fill)
}

/// A section's heading: a band with an arrow that says whether it is folded,
/// its name and how many items are under it. Clicking it folds it, and
/// dragging it moves the section. Its buttons show while the pointer is on it.
pub fn header(
    ui: &mut egui::Ui,
    section: &TodoSection,
    count: usize,
    folded: bool,
    naming: Option<&mut Naming>,
) -> Header {
    let z = zoom(ui.ctx());
    let height = MARK.y * z;
    let quick_press = quick_drag_origin(ui);
    let held = egui::DragAndDrop::payload::<DraggedSection>(ui.ctx())
        .is_some_and(|drag| drag.id == section.id);
    let background = ui.painter().add(egui::Shape::Noop);
    let renaming = naming.is_some();
    let mut toggled = false;
    let mut choice = None;
    let mut named = Typed::Typing;
    let mut arrow = egui::Rect::NOTHING;
    let mut buttons = None;
    let frame = egui::Frame::new()
        .inner_margin(row_margin(z, PAD))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().interact_size.y = height;
            ui.spacing_mut().button_padding = egui::vec2(4.0, 2.0) * z;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = GAP * z;
                let buttons_width = (2.0 * BUTTON + BETWEEN_BUTTONS) * z;
                let width = (ui.available_width() - buttons_width - GAP * z).max(40.0);
                let across = egui::Layout::left_to_right(egui::Align::Center);
                let lead = ui.allocate_ui_with_layout(egui::vec2(width, height), across, |ui| {
                    ui.set_width(width);
                    arrow = arrow_slot(ui, renaming);
                    match naming {
                        Some(naming) => named = name_field(ui, naming),
                        None => {
                            let color = if folded {
                                theme::subtle()
                            } else {
                                theme::title()
                            };
                            name_and_count(ui, &section.name, count, color);
                        }
                    }
                });
                // A name being typed takes the clicks itself.
                if !renaming {
                    let id = ui.make_persistent_id("fold");
                    let lead = ui.interact(lead.response.rect, id, egui::Sense::click_and_drag());
                    drag_source(&lead, section, quick_press);
                    let label = format!("Section {}", section.name);
                    lead.widget_info(|| {
                        egui::WidgetInfo::selected(
                            egui::Role::Button,
                            ui.is_enabled(),
                            !folded,
                            &label,
                        )
                    });
                    toggled = lead.clicked();
                    theme::context_menu(&lead).show(|ui| menu(ui, &mut choice));
                    lead.on_hover_cursor(egui::CursorIcon::PointingHand);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = BETWEEN_BUTTONS * z;
                    let button = || {
                        egui::Button::new("")
                            .min_size(egui::vec2(BUTTON * z, height))
                            .frame_when_inactive(false)
                    };
                    let (more, open) =
                        theme::menu_button(button()).ui(ui, |ui| menu(ui, &mut choice));
                    let label = format!("Actions for the section {}", section.name);
                    more.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), &label)
                    });
                    let more = more.on_hover_text("Rename or delete");
                    let add = ui.add(button());
                    let label = format!("Add a todo to {}", section.name);
                    add.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), &label)
                    });
                    let add = add.on_hover_text("Add a todo to this section");
                    if add.clicked() {
                        choice = Some(Choice::Add);
                    }
                    let shown = open.is_some() || more.has_focus() || add.has_focus();
                    buttons = Some((add.rect, more.rect, shown));
                });
            });
        });
    let rect = frame.response.rect;
    let dragging = egui::DragAndDrop::has_any_payload(ui.ctx());
    // As it is under the pointer for as long as its menu is open, or one of
    // its buttons has the keyboard.
    let lit =
        (ui.rect_contains_pointer(rect) && !dragging) || buttons.is_some_and(|(_, _, shown)| shown);
    ui.painter().set(background, band(rect, lit));
    let color = if lit { theme::body() } else { theme::subtle() };
    paint_arrow(ui.painter(), arrow.center(), z, folded, color);
    if let Some((add, more, _)) = buttons
        && lit
    {
        let stroke = egui::Stroke::new(1.4 * z, theme::body());
        for arm in [egui::vec2(4.5, 0.0), egui::vec2(0.0, 4.5)] {
            let arm = arm * z;
            ui.painter()
                .line_segment([add.center() - arm, add.center() + arm], stroke);
        }
        paint_more(ui.painter(), more.center(), z, theme::body());
    }
    if !renaming {
        let grip = egui::Rect::from_min_size(
            rect.min + egui::vec2((LEAD - GRIP) * z, 0.0),
            egui::vec2(GRIP * z, rect.height()),
        );
        let id = ui.make_persistent_id("grip");
        let response = ui.interact(grip, id, egui::Sense::drag());
        drag_source(&response, section, quick_press);
        if lit || held {
            let color = if held {
                theme::accent()
            } else {
                theme::subtle()
            };
            paint_grip(ui.painter(), grip.center(), z, color);
        }
        response
            .on_hover_cursor(egui::CursorIcon::Grab)
            .on_hover_text("Drag to move the section and what is in it");
    }
    Header {
        place: Landing { rect, background },
        toggled,
        choice,
        named,
    }
}

/// Three dots in a row: what opens a menu of more to do.
pub fn paint_more(painter: &egui::Painter, center: egui::Pos2, z: f32, color: egui::Color32) {
    for x in [-4.0, 0.0, 4.0] {
        painter.circle_filled(center + egui::vec2(x * z, 0.0), 1.2 * z, color);
    }
}

/// Makes a part of a section's heading something to drag the section by.
fn drag_source(response: &egui::Response, section: &TodoSection, quick_press: Option<egui::Pos2>) {
    if response.drag_started_by(egui::PointerButton::Primary)
        || quick_press.is_some_and(|pos| response.interact_rect.contains(pos))
    {
        egui::DragAndDrop::set_payload(&response.ctx, DraggedSection { id: section.id });
    }
}

/// The room for a heading's arrow, where an item has its mark. A field that
/// follows it starts short of where a name would, so that what is typed in it
/// sits where the name does.
fn arrow_slot(ui: &mut egui::Ui, field: bool) -> egui::Rect {
    let z = zoom(ui.ctx());
    if field {
        ui.spacing_mut().item_spacing.x = GAP * z - ui.spacing().button_padding.x;
    }
    ui.allocate_exact_size(MARK * z, egui::Sense::hover()).0
}

/// A heading's name as a label: small capitals, spaced out.
fn label(name: &str, z: f32, color: egui::Color32) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::default();
    job.append(
        &name.to_uppercase(),
        0.0,
        egui::TextFormat {
            font_id: theme::font(11.0 * z, theme::Weight::Semibold),
            color,
            extra_letter_spacing: 0.88 * z,
            ..Default::default()
        },
    );
    job
}

/// The name, cut short where it is too long for the count to follow it.
fn name_and_count(ui: &mut egui::Ui, name: &str, count: usize, color: egui::Color32) {
    let z = zoom(ui.ctx());
    let count = egui::WidgetText::from(
        RichText::new(count.to_string())
            .font(theme::font(11.0 * z, theme::Weight::Medium))
            .color(theme::subtle()),
    )
    .into_galley(
        ui,
        Some(egui::TextWrapMode::Extend),
        f32::INFINITY,
        egui::TextStyle::Body,
    );
    ui.spacing_mut().item_spacing.x = 8.0 * z;
    let room = (ui.available_width() - count.size().x - ui.spacing().item_spacing.x).max(20.0);
    let height = ui.available_height();
    ui.allocate_ui(egui::vec2(room, height), |ui| {
        ui.add(
            egui::Label::new(label(name, z, color))
                .truncate()
                .selectable(false),
        );
    });
    ui.add(egui::Label::new(count).selectable(false));
}

/// The heading of what is not a section of the user's own, such as the
/// finished todos: a band with an arrow, a name and a count, quieter than a
/// section's. Returns whether it was clicked, which folds it or unfolds it.
pub fn plain_header(ui: &mut egui::Ui, name: &str, count: usize, folded: bool) -> bool {
    let z = zoom(ui.ctx());
    let height = MARK.y * z;
    let background = ui.painter().add(egui::Shape::Noop);
    let mut arrow = egui::Rect::NOTHING;
    let frame = egui::Frame::new()
        .inner_margin(row_margin(z, PAD))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().interact_size.y = height;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = GAP * z;
                arrow = arrow_slot(ui, false);
                name_and_count(ui, name, count, theme::dim());
            });
        });
    let rect = frame.response.rect;
    let id = ui.make_persistent_id(("fold", name));
    let response = ui.interact(rect, id, egui::Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), !folded, name)
    });
    let lit = response.hovered();
    ui.painter().set(background, band(rect, lit));
    let color = if lit { theme::body() } else { theme::dim() };
    paint_arrow(ui.painter(), arrow.center(), z, folded, color);
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
}

/// An arrowhead that points down at what is under a heading, or along a
/// folded heading.
fn paint_arrow(
    painter: &egui::Painter,
    center: egui::Pos2,
    z: f32,
    folded: bool,
    color: egui::Color32,
) {
    let points = if folded {
        [(-1.75, -3.5), (1.75, 0.0), (-1.75, 3.5)]
    } else {
        [(-3.5, -1.75), (0.0, 1.75), (3.5, -1.75)]
    };
    painter.add(egui::Shape::line(
        points
            .iter()
            .map(|(x, y)| center + egui::vec2(*x, *y) * z)
            .collect(),
        egui::Stroke::new(1.5 * z, color),
    ));
}

/// The menu behind a heading's ⋯ and its right click.
fn menu(ui: &mut egui::Ui, choice: &mut Option<Choice>) {
    let z = zoom(ui.ctx());
    crate::settings::view::scale_style(ui, z);
    ui.set_min_width(140.0 * z);
    if ui.button("Add a todo…").clicked() {
        *choice = Some(Choice::Add);
        ui.close();
    }
    if ui.button("Rename…").clicked() {
        *choice = Some(Choice::Rename);
        ui.close();
    }
    ui.separator();
    if ui
        .button("Delete section")
        .on_hover_text("Its todos and notes stay on the list, in no section")
        .clicked()
    {
        *choice = Some(Choice::Delete);
        ui.close();
    }
}

/// The keys a line being typed takes for itself. egui would take the focus
/// away on Escape before the line could tell it from a click somewhere else.
const KEEPS_ESCAPE: egui::EventFilter = egui::EventFilter {
    tab: false,
    horizontal_arrows: true,
    vertical_arrows: true,
    escape: true,
};

/// The field a section's name is typed into. Enter keeps the name, and so
/// does clicking somewhere else; Escape gives it up.
fn name_field(ui: &mut egui::Ui, naming: &mut Naming) -> Typed {
    let z = zoom(ui.ctx());
    let id = ui.make_persistent_id("section_name");
    let focused = ui.memory(|memory| memory.has_focus(id));
    let cancel = focused
        && ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
    let enter = focused && ui.input_mut(theme::submit_key);
    let mut output = egui::TextEdit::singleline(&mut naming.name)
        .id(id)
        .hint_text("Section name")
        .event_filter(KEEPS_ESCAPE)
        .char_limit(MAX_TODO_SECTION_NAME)
        .font(egui::FontId::proportional(13.0 * z))
        .desired_width(ui.available_width().min(320.0 * z))
        .show(ui);
    if std::mem::take(&mut naming.focus) {
        output.response.request_focus();
        output
            .state
            .cursor
            .set_char_range(Some(egui::text::CCursorRange::select_all_str(&naming.name)));
        output.state.store(ui.ctx(), output.response.id);
        return Typed::Typing;
    }
    let name = naming.name.trim();
    if cancel {
        Typed::Closed
    } else if enter || output.response.lost_focus() {
        match name {
            "" => Typed::Closed,
            name => Typed::Entered(name.to_owned()),
        }
    } else {
        Typed::Typing
    }
}

/// The quiet line after the last section that adds another: a plus where an
/// item has its mark, and its words where an item has its title. Returns
/// whether it was clicked.
pub fn add_button(ui: &mut egui::Ui) -> bool {
    let z = zoom(ui.ctx());
    egui::Frame::new()
        .inner_margin(row_margin(z, 3))
        .show(ui, |ui| {
            let words = egui::WidgetText::from(RichText::new("Add section").size(12.0 * z))
                .into_galley(
                    ui,
                    Some(egui::TextWrapMode::Extend),
                    f32::INFINITY,
                    egui::TextStyle::Body,
                );
            let size = egui::vec2((MARK.x + GAP) * z + words.size().x, MARK.y * z);
            let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
            let color = if response.hovered() {
                theme::body()
            } else {
                theme::dim()
            };
            let plus = egui::pos2(rect.left() + MARK.x * z / 2.0, rect.center().y);
            for arm in [egui::vec2(4.0, 0.0), egui::vec2(0.0, 4.0)] {
                let arm = arm * z;
                ui.painter()
                    .line_segment([plus - arm, plus + arm], egui::Stroke::new(1.3 * z, color));
            }
            let at = egui::pos2(
                rect.left() + (MARK.x + GAP) * z,
                rect.center().y - words.size().y / 2.0,
            );
            ui.painter()
                .galley_with_override_text_color(at, words, color);
            response.widget_info(|| {
                egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), "Add section")
            });
            response
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text("Add a heading to file todos and notes under")
                .clicked()
        })
        .inner
}

/// The heading of a section that has no name yet, where the line to add one was.
pub fn new_section(ui: &mut egui::Ui, naming: &mut Naming) -> Typed {
    let z = zoom(ui.ctx());
    let background = ui.painter().add(egui::Shape::Noop);
    let mut arrow = egui::Rect::NOTHING;
    let frame = egui::Frame::new()
        .inner_margin(row_margin(z, PAD))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            // As in a heading, where the same field renames a section.
            ui.spacing_mut().interact_size.y = MARK.y * z;
            ui.spacing_mut().button_padding = egui::vec2(4.0, 2.0) * z;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = GAP * z;
                arrow = arrow_slot(ui, true);
                name_field(ui, naming)
            })
            .inner
        });
    ui.painter()
        .set(background, band(frame.response.rect, false));
    paint_arrow(ui.painter(), arrow.center(), z, false, theme::subtle());
    frame.inner
}

/// What stands under the heading of a section with nothing in it, so there is
/// somewhere to drop an item. Returns where it is.
pub fn placeholder(ui: &mut egui::Ui) -> Landing {
    let z = zoom(ui.ctx());
    let background = ui.painter().add(egui::Shape::Noop);
    let rect = egui::Frame::new()
        .inner_margin(row_margin(z, 3))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().interact_size.y = MARK.y * z;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = GAP * z;
                ui.allocate_exact_size(MARK * z, egui::Sense::hover());
                let text = RichText::new("Drop a todo here")
                    .size(12.0 * z)
                    .color(theme::dim());
                ui.add(egui::Label::new(text).selectable(false));
            });
        })
        .response
        .rect;
    Landing { rect, background }
}

/// The line a todo is typed into under a section: the list's own line for a
/// new item, as it is while it is typed into. Enter adds the todo and leaves
/// the line there for the next one.
pub fn adding_row(ui: &mut egui::Ui, adding: &mut Adding, section: &str) -> (Typed, egui::Rect) {
    let z = zoom(ui.ctx());
    let id = ui.make_persistent_id("add_to_section");
    let focused = ui.memory(|memory| memory.has_focus(id));
    let cancel = focused
        && ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
    let enter = focused && ui.input_mut(theme::submit_key);
    let ready = !adding.title.trim().is_empty();
    let background = ui.painter().add(egui::Shape::Noop);
    let mut add = false;
    // A press on the plus is not one somewhere else, which would close the line.
    let mut on_mark = false;
    let frame = egui::Frame::new()
        .inner_margin(field_margin(z))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().button_padding = egui::vec2(8.0, 3.0) * z;
            ui.spacing_mut().interact_size.y = ROW * z;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = GAP * z;
                let mark = add_mark(ui);
                on_mark = mark.is_pointer_button_down_on() || mark.clicked();
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    add = add_todo_button(ui, ready)
                        .on_hover_text("Add it to this section (Enter)")
                        .clicked();
                    ui.add(
                        egui::TextEdit::singleline(&mut adding.title)
                            .id(id)
                            .frame(egui::Frame::NONE)
                            .hint_text(
                                RichText::new(format!("Add a todo to {section}…"))
                                    .color(theme::subtle()),
                            )
                            .event_filter(KEEPS_ESCAPE)
                            .char_limit(MAX_TODO_TITLE)
                            .font(egui::FontId::proportional(14.0 * z))
                            .align(egui::Align2::LEFT_CENTER)
                            .desired_width(ui.available_width()),
                    )
                })
                .inner
            })
            .inner
        });
    let rect = frame.response.rect;
    ui.painter().set(background, field_shape(rect));
    let field = frame.inner;
    if std::mem::take(&mut adding.focus) || on_mark {
        field.request_focus();
        return (Typed::Typing, rect);
    }
    let title = adding.title.trim();
    let typed = if cancel || (field.lost_focus() && title.is_empty()) {
        Typed::Closed
    } else if (enter || add) && !title.is_empty() {
        Typed::Entered(title.to_owned())
    } else {
        Typed::Typing
    };
    (typed, rect)
}
