use crate::shared::theme;
use alacritty_terminal::{
    grid::{Dimensions, Scroll},
    index::{Column, Line, Point, Side},
    selection::{Selection, SelectionType},
    term::{TermMode, cell::Flags, color::Colors},
    vte::ansi::{Color, CursorShape, NamedColor},
};
use eframe::egui::{self, Color32, Event, Key, Modifiers, PointerButton, Rect};
use forkyard_protocol::terminal::ConsoleView;
use forkyard_protocol::terminal::terminal_color;
#[cfg(test)]
use forkyard_session_host::PtyConsole;

#[derive(Default)]
struct TerminalActions {
    bytes: Vec<u8>,
    focus: bool,
    paste: bool,
    copy: bool,
}

pub struct TerminalWidget {
    /// Fixed difference from the Settings → View size for this kind of pane.
    size_offset: f32,
    /// This pane's own ⌘+/⌘− adjustment; ⌘0 clears it.
    zoom: f32,
    wheel: f32,
    last_frame: Option<u64>,
    preedit: String,
    mouse_button: Option<u8>,
    last_mouse: Option<(usize, usize)>,
    focused: bool,
    pending: TerminalActions,
}

impl Default for TerminalWidget {
    fn default() -> Self {
        Self::with_size_offset(0.0)
    }
}

impl TerminalWidget {
    /// A pane drawn `size_offset` points larger or smaller than the chosen
    /// terminal text size.
    pub fn with_size_offset(size_offset: f32) -> Self {
        Self {
            size_offset,
            zoom: 0.0,
            wheel: 0.0,
            last_frame: None,
            preedit: String::new(),
            mouse_button: None,
            last_mouse: None,
            focused: false,
            pending: TerminalActions::default(),
        }
    }

    fn font_size(&self, ctx: &egui::Context) -> f32 {
        crate::settings::view::clamp_terminal_font(
            crate::settings::view::terminal_font_size(ctx) + self.size_offset + self.zoom,
        )
    }

    /// Steps this pane one point larger or smaller, within the allowed range.
    fn step_zoom(&mut self, ctx: &egui::Context, delta: f32) {
        let base = crate::settings::view::terminal_font_size(ctx) + self.size_offset;
        let size = crate::settings::view::clamp_terminal_font(base + self.zoom + delta);
        self.zoom = size - base;
    }

    pub fn recently_visible(&self, frame: u64) -> bool {
        self.last_frame
            .is_some_and(|last| last >= frame.saturating_sub(1))
    }
    pub fn request_focus(&mut self) {
        self.pending.focus = true;
    }

    pub fn menu(&mut self, ui: &mut egui::Ui, alive: bool) {
        if ui.button("Copy selection").clicked() {
            self.pending.copy = true;
            ui.close();
        }
        if ui.add_enabled(alive, egui::Button::new("Paste")).clicked() {
            self.pending.paste = true;
            ui.close();
        }
        for (label, byte) in [("Send Escape", 0x1b), ("Send Ctrl+C", 3), ("Send Tab", 9)] {
            if ui.add_enabled(alive, egui::Button::new(label)).clicked() {
                self.pending.bytes.push(byte);
                self.pending.focus = true;
                ui.close();
            }
        }
        ui.separator();
        ui.horizontal(|ui| {
            ui.label("Text size");
            if ui.small_button("−").clicked() {
                self.step_zoom(ui.ctx(), -1.0);
            }
            ui.label(format!("{:.0}", self.font_size(ui.ctx())));
            if ui.small_button("+").clicked() {
                self.step_zoom(ui.ctx(), 1.0);
            }
            if ui
                .small_button("Reset")
                .on_hover_text("Use the size from Settings → View")
                .clicked()
            {
                self.zoom = 0.0;
            }
        });
        ui.weak("⌘C copy · ⌘V paste · ⌘+/− text size");
    }

    fn input_id(pane: uuid::Uuid) -> egui::Id {
        egui::Id::unique(("terminal_input", pane))
    }

    /// Returns whether this pane should own the PTY's size (there can be splits).
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        console: &mut impl ConsoleView,
        pane: uuid::Uuid,
        owner: bool,
    ) -> anyhow::Result<bool> {
        let id = Self::input_id(pane);
        let alive = console.is_alive();
        let TerminalActions {
            mut bytes,
            focus: focus_terminal,
            mut paste,
            mut copy,
        } = std::mem::take(&mut self.pending);
        let mut bottom = false;
        let font_size = self.font_size(ui.ctx());
        let font = egui::FontId::monospace(font_size);
        let cell = egui::vec2(
            ui.fonts_mut(|f| f.glyph_width(&font, 'M')).max(1.0),
            (font_size * 1.4).ceil(),
        );
        let (_, outer) = ui.allocate_space(ui.available_size().max(egui::vec2(40.0, 40.0)));
        let rect = Rect::from_min_max(
            outer.min + egui::vec2(8.0, 6.0),
            outer.max - egui::vec2(12.0, 6.0),
        );
        let response = ui.interact(rect, id, egui::Sense::click_and_drag());
        let frame = ui.ctx().cumulative_frame_nr();
        let appeared = self.last_frame.is_none_or(|last| frame > last + 1);
        self.last_frame = Some(frame);
        if response.clicked()
            || response.drag_started()
            || ((appeared || focus_terminal || paste || copy) && ui.is_enabled())
        {
            response.request_focus();
        }
        let focused = ui.memory(|m| m.has_focus(id)) && ui.input(|i| i.focused) && ui.is_enabled();
        if focused {
            lock_terminal_focus(ui.ctx(), id);
        }
        if response.clicked() || response.drag_started() {
            console.claim()?;
        }
        let owns_size = owner || response.clicked() || response.drag_started();
        if owns_size {
            console.resize(
                (rect.height() / cell.y).floor().max(2.0) as u16,
                (rect.width() / cell.x).floor().max(10.0) as u16,
            )?;
        }
        let mut state = console
            .state()
            .lock()
            .map_err(|_| anyhow::anyhow!("Terminal unavailable"))?;
        response.widget_info(|| {
            let text = state.contents();
            let mut info =
                egui::WidgetInfo::text_edit(ui.is_enabled(), &text, &text, "Interactive terminal");
            info.label = Some("Interactive terminal".into());
            info
        });
        state.cell_size = (cell.x.round() as u16, cell.y.round() as u16);
        let term = &mut state.term;
        let mode = *term.mode();
        let modifiers = ui.input(|i| i.modifiers);
        let mouse_reporting =
            mode.intersects(TermMode::MOUSE_MODE) && !modifiers.shift && alive && ui.is_enabled();
        let pointer = ui.input(|i| i.pointer.interact_pos());
        let columns = term.columns();
        let rows = term.screen_lines();
        let point_at = |pos: egui::Pos2, offset: usize| {
            let x = ((pos.x - rect.min.x) / cell.x).clamp(0.0, columns as f32 - 0.001);
            let y = ((pos.y - rect.min.y) / cell.y).clamp(0.0, rows as f32 - 0.001);
            (
                Point::new(Line(y as i32 - offset as i32), Column(x as usize)),
                if x.fract() < 0.5 {
                    Side::Left
                } else {
                    Side::Right
                },
            )
        };
        if !mouse_reporting
            && response.dragged_by(PointerButton::Primary)
            && let Some(pos) = pointer
        {
            let scroll = if pos.y < rect.top() {
                1
            } else if pos.y > rect.bottom() {
                -1
            } else {
                0
            };
            if scroll != 0 {
                term.scroll_display(Scroll::Delta(scroll));
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(30));
            }
        }
        let position = pointer.map(|p| point_at(p, term.grid().display_offset()));
        if !mouse_reporting {
            if let Some((point, side)) = position {
                if response.triple_clicked() {
                    term.selection = Some(Selection::new(SelectionType::Lines, point, side));
                } else if response.double_clicked() {
                    term.selection = Some(Selection::new(SelectionType::Semantic, point, side));
                } else if response.drag_started_by(PointerButton::Primary) {
                    let origin = ui
                        .input(|i| i.pointer.press_origin())
                        .unwrap_or(pointer.unwrap());
                    let (anchor, side) = point_at(origin, term.grid().display_offset());
                    term.selection = Some(Selection::new(
                        if modifiers.alt {
                            SelectionType::Block
                        } else {
                            SelectionType::Simple
                        },
                        anchor,
                        side,
                    ));
                } else if response.clicked_by(PointerButton::Primary) {
                    term.selection = None;
                }
                if response.dragged_by(PointerButton::Primary)
                    && let Some(selection) = &mut term.selection
                {
                    selection.update(point, side);
                }
            }
            theme::context_menu(&response).show(|ui| {
                if ui
                    .add_enabled(
                        term.selection_to_string().is_some(),
                        egui::Button::new("Copy selection"),
                    )
                    .clicked()
                {
                    copy = true;
                    ui.close();
                }
                if ui.button("Copy visible screen").clicked() {
                    let top = -(term.grid().display_offset() as i32);
                    ui.ctx().copy_text(term.bounds_to_string(
                        Point::new(Line(top), Column(0)),
                        Point::new(
                            Line(top + term.screen_lines() as i32 - 1),
                            Column(term.columns() - 1),
                        ),
                    ));
                    ui.close();
                }
                if ui.add_enabled(alive, egui::Button::new("Paste")).clicked() {
                    paste = true;
                    ui.close();
                }
                if ui.button("Scroll to bottom").clicked() {
                    bottom = true;
                    ui.close();
                }
                if ui.button("Reset text size").clicked() {
                    self.zoom = 0.0;
                    ui.close();
                }
            });
        }
        if response.hovered() {
            ui.ctx().set_cursor_icon(if mouse_reporting {
                egui::CursorIcon::Default
            } else {
                egui::CursorIcon::Text
            });
            self.wheel += ui.input(|i| i.smooth_scroll_delta.y) / cell.y;
            let lines = self.wheel.trunc() as i32;
            self.wheel -= lines as f32;
            if lines != 0 {
                if mouse_reporting {
                    let (point, _) = pointer.map(|p| point_at(p, 0)).unwrap();
                    for _ in 0..lines.unsigned_abs().min(100) {
                        bytes.extend(mouse_bytes(
                            if lines > 0 { 64 } else { 65 },
                            point.column.0,
                            point.line.0 as usize,
                            false,
                            mode,
                            modifiers,
                        ));
                    }
                } else if mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL)
                    && !modifiers.shift
                {
                    for _ in 0..lines.unsigned_abs().min(100) {
                        bytes.extend(key_bytes(
                            if lines > 0 {
                                Key::ArrowUp
                            } else {
                                Key::ArrowDown
                            },
                            Modifiers::NONE,
                            mode.contains(TermMode::APP_CURSOR),
                        ));
                    }
                } else {
                    term.scroll_display(Scroll::Delta(lines));
                }
            }
        }
        if mouse_reporting {
            for event in ui.input(|i| i.events.clone()) {
                match event {
                    Event::PointerButton {
                        pos,
                        button,
                        pressed,
                        modifiers,
                    } if (rect.contains(pos) || self.mouse_button.is_some()) => {
                        let code = match button {
                            PointerButton::Primary => 0,
                            PointerButton::Middle => 1,
                            PointerButton::Secondary => 2,
                            _ => continue,
                        };
                        let col = ((pos.x - rect.min.x) / cell.x)
                            .clamp(0.0, term.columns() as f32 - 1.0)
                            as usize;
                        let row = ((pos.y - rect.min.y) / cell.y)
                            .clamp(0.0, term.screen_lines() as f32 - 1.0)
                            as usize;
                        bytes.extend(mouse_bytes(code, col, row, !pressed, mode, modifiers));
                        self.mouse_button = pressed.then_some(code);
                        self.last_mouse = Some((col, row));
                    }
                    Event::PointerMoved(pos)
                        if rect.contains(pos)
                            && (mode.contains(TermMode::MOUSE_MOTION)
                                || (mode.contains(TermMode::MOUSE_DRAG)
                                    && self.mouse_button.is_some())) =>
                    {
                        let col = ((pos.x - rect.min.x) / cell.x)
                            .clamp(0.0, term.columns() as f32 - 1.0)
                            as usize;
                        let row = ((pos.y - rect.min.y) / cell.y)
                            .clamp(0.0, term.screen_lines() as f32 - 1.0)
                            as usize;
                        if self.last_mouse != Some((col, row)) {
                            bytes.extend(mouse_bytes(
                                self.mouse_button.unwrap_or(3) + 32,
                                col,
                                row,
                                false,
                                mode,
                                modifiers,
                            ));
                            self.last_mouse = Some((col, row));
                        }
                    }
                    _ => {}
                }
            }
        } else {
            self.mouse_button = None;
            self.last_mouse = None;
        }
        if mode.contains(TermMode::FOCUS_IN_OUT) && focused != self.focused && alive {
            // Announce focus before the key. ESC followed by a focus report in
            // the same write can be decoded as an Alt-prefixed escape sequence.
            let report = if focused { b"\x1b[I" } else { b"\x1b[O" };
            bytes.splice(0..0, report.iter().copied());
        }
        self.focused = focused;

        let mut input_actions = Vec::new();
        if focused {
            let events = ui.input_mut(|i| {
                let mut events = Vec::new();
                i.events.retain(|e| {
                    if matches!(
                        e,
                        Event::Text(_)
                            | Event::Paste(_)
                            | Event::Copy
                            | Event::Cut
                            | Event::Key { .. }
                            | Event::Ime(_)
                    ) {
                        events.push(e.clone());
                        false
                    } else {
                        true
                    }
                });
                events
            });
            for event in events {
                match event {
                    Event::Copy | Event::Cut
                        if !cfg!(target_os = "macos")
                            && modifiers.ctrl
                            && !modifiers.shift
                            && alive =>
                    {
                        bytes.push(if matches!(event, Event::Copy) { 3 } else { 24 });
                        bottom = true;
                        term.selection = None;
                    }
                    Event::Copy | Event::Cut => copy = true,
                    Event::Paste(_)
                        if !cfg!(target_os = "macos")
                            && modifiers.ctrl
                            && !modifiers.shift
                            && alive =>
                    {
                        bytes.push(22);
                        bottom = true;
                    }
                    Event::Paste(text) if alive => {
                        input_actions.push((std::mem::take(&mut bytes), Some(text)));
                        bottom = true;
                        term.selection = None;
                    }
                    Event::Text(text)
                        if alive
                            && self.preedit.is_empty()
                            && !modifiers.ctrl
                            && !modifiers.mac_cmd =>
                    {
                        if modifiers.alt && !cfg!(target_os = "macos") {
                            bytes.push(0x1b);
                        }
                        bytes.extend_from_slice(text.as_bytes());
                        bottom = true;
                        term.selection = None;
                    }
                    Event::Ime(egui::ImeEvent::Preedit { text, .. }) => self.preedit = text,
                    Event::Ime(egui::ImeEvent::Commit(text)) => {
                        self.preedit.clear();
                        if alive {
                            bytes.extend_from_slice(text.as_bytes());
                            bottom = true;
                            term.selection = None;
                        }
                    }
                    Event::Key {
                        key,
                        pressed: true,
                        modifiers,
                        ..
                    } if self.preedit.is_empty() => {
                        if !cfg!(target_os = "macos")
                            && modifiers.ctrl
                            && modifiers.shift
                            && key == Key::C
                        {
                            copy = true;
                        } else if !cfg!(target_os = "macos")
                            && modifiers.ctrl
                            && modifiers.shift
                            && key == Key::V
                        {
                            paste = true;
                        } else if modifiers.command
                            && matches!(key, Key::Plus | Key::Equals | Key::Minus | Key::Num0)
                        {
                            match key {
                                Key::Minus => self.step_zoom(ui.ctx(), -1.0),
                                Key::Num0 => self.zoom = 0.0,
                                _ => self.step_zoom(ui.ctx(), 1.0),
                            }
                        } else if modifiers.shift
                            && matches!(key, Key::PageUp | Key::PageDown | Key::Home | Key::End)
                        {
                            term.scroll_display(match key {
                                Key::PageUp => Scroll::PageUp,
                                Key::PageDown => Scroll::PageDown,
                                Key::Home => Scroll::Top,
                                _ => Scroll::Bottom,
                            });
                        } else if alive {
                            let input =
                                key_bytes(key, modifiers, mode.contains(TermMode::APP_CURSOR));
                            if !input.is_empty() {
                                bytes.extend(input);
                                bottom = true;
                                term.selection = None;
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        if copy && let Some(text) = term.selection_to_string() {
            ui.ctx().copy_text(text);
        }
        if bottom {
            term.scroll_display(Scroll::Bottom);
        }
        if paste {
            ui.memory_mut(|m| m.request_focus(id));
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::RequestPaste);
        }

        let history = term.grid().history_size();
        let offset = term.grid().display_offset();
        if history > 0 {
            let track = Rect::from_min_max(
                egui::pos2(outer.right() - 9.0, rect.top()),
                egui::pos2(outer.right() - 3.0, rect.bottom()),
            );
            let height = (track.height() * term.screen_lines() as f32
                / (history + term.screen_lines()) as f32)
                .max(24.0)
                .min(track.height());
            let bar = ui.interact(track, id.with("scrollbar"), egui::Sense::click_and_drag());
            if (bar.clicked() || bar.dragged())
                && let Some(pos) = bar.interact_pointer_pos()
            {
                let fraction = ((pos.y - track.top() - height * 0.5)
                    / (track.height() - height).max(1.0))
                .clamp(0.0, 1.0);
                let next = ((1.0 - fraction) * history as f32).round() as i32;
                term.scroll_display(Scroll::Delta(next - offset as i32));
            }
            let top = track.top()
                + (track.height() - height)
                    * (1.0 - term.grid().display_offset() as f32 / history as f32);
            ui.painter().rect_filled(
                Rect::from_min_size(
                    egui::pos2(track.left(), top),
                    egui::vec2(track.width(), height),
                ),
                3.0,
                theme::NIGHT.edge,
            );
        }
        let painter = ui.painter().with_clip_rect(rect);
        painter.rect_filled(rect, 0.0, background());
        let content = term.renderable_content();
        let cursor = content.cursor;
        let mut backgrounds = Backgrounds::default();
        let mut decorations = Vec::new();
        // Center the font's line within the taller cell.
        let text_inset = ((cell.y - ui.fonts_mut(|f| f.row_height(&font))) / 2.0)
            .max(0.0)
            .round();
        let mut text = TextRuns::new(cell.x, egui::vec2(0.0, text_inset));
        for indexed in content.display_iter {
            let c = indexed.cell;
            let row = indexed.point.line.0 + content.display_offset as i32;
            let column = indexed.point.column.0;
            let origin = rect.min + egui::vec2(column as f32 * cell.x, row as f32 * cell.y);
            let cell_rect = Rect::from_min_size(origin, cell);
            let mut fg = color(c.fg, content.colors);
            let mut bg = color(c.bg, content.colors);
            if c.flags.contains(Flags::INVERSE) {
                std::mem::swap(&mut fg, &mut bg);
            }
            if c.flags.contains(Flags::DIM) {
                fg = fg.gamma_multiply(0.66);
            }
            if content.selection.is_some_and(|s| s.contains(indexed.point)) {
                bg = theme::NIGHT.select;
                fg = theme::NIGHT.title;
            }
            backgrounds.cell(cell_rect, bg);
            let spacer = c
                .flags
                .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER);
            if c.c == ' ' || c.flags.contains(Flags::HIDDEN) {
                if !spacer {
                    text.blank(row, column);
                }
            } else if !spacer {
                let mut format = egui::TextFormat {
                    font_id: font.clone(),
                    color: fg,
                    italics: c.flags.contains(Flags::ITALIC),
                    ..Default::default()
                };
                if c.flags.contains(Flags::BOLD) {
                    format.color = fg.gamma_multiply(1.15);
                }
                let zerowidth = c.zerowidth();
                if c.c.is_ascii_graphic() && zerowidth.is_none() {
                    text.ascii(ui.ctx(), row, column, origin, c.c, format);
                } else if !super::glyphs::paint(&mut text.shapes, c.c, cell_rect, fg) {
                    let mut chars = c.c.to_string();
                    chars.extend(zerowidth.into_iter().flatten());
                    text.cell(ui.ctx(), origin, chars, format);
                }
            }
            let width = cell.x
                * if c.flags.contains(Flags::WIDE_CHAR) {
                    2.0
                } else {
                    1.0
                };
            if c.flags.intersects(Flags::ALL_UNDERLINES) {
                decorations.push(egui::Shape::line_segment(
                    [
                        origin + egui::vec2(0.0, cell.y - 2.0),
                        origin + egui::vec2(width, cell.y - 2.0),
                    ],
                    egui::Stroke::new(1.0, fg),
                ));
            }
            if c.flags.contains(Flags::STRIKEOUT) {
                decorations.push(egui::Shape::line_segment(
                    [
                        origin + egui::vec2(0.0, cell.y * 0.5),
                        origin + egui::vec2(width, cell.y * 0.5),
                    ],
                    egui::Stroke::new(1.0, fg),
                ));
            }
        }
        backgrounds.flush();
        if !backgrounds.mesh.is_empty() {
            painter.add(egui::Shape::mesh(backgrounds.mesh));
        }
        painter.extend(decorations);
        text.flush(ui.ctx());
        painter.extend(text.shapes);
        let cursor_origin = rect.min
            + egui::vec2(
                cursor.point.column.0 as f32 * cell.x,
                (cursor.point.line.0 + content.display_offset as i32) as f32 * cell.y,
            );
        let cursor_rect = Rect::from_min_size(cursor_origin, cell);
        if alive && cursor.shape != CursorShape::Hidden && rect.intersects(cursor_rect) {
            match cursor.shape {
                CursorShape::Beam if focused => {
                    painter.rect_filled(
                        Rect::from_min_size(cursor_origin, egui::vec2(2.0, cell.y)),
                        0.0,
                        theme::NIGHT.title,
                    );
                }
                CursorShape::Underline if focused => {
                    painter.line_segment(
                        [cursor_rect.left_bottom(), cursor_rect.right_bottom()],
                        egui::Stroke::new(2.0, theme::NIGHT.title),
                    );
                }
                _ => {
                    painter.rect_stroke(
                        cursor_rect,
                        0.0,
                        egui::Stroke::new(
                            1.0,
                            if focused {
                                theme::NIGHT.title
                            } else {
                                theme::NIGHT.subtle
                            },
                        ),
                        egui::StrokeKind::Inside,
                    );
                }
            }
        }
        if focused && alive {
            ui.output_mut(|o| {
                o.ime = Some(egui::output::IMEOutput {
                    purpose: egui::IMEPurpose::Normal,
                    rect,
                    cursor_rect,
                    should_interrupt_composition: false,
                })
            });
            if !self.preedit.is_empty() {
                let galley = painter.layout_no_wrap(self.preedit.clone(), font, theme::NIGHT.title);
                painter.rect_filled(
                    Rect::from_min_size(cursor_origin, galley.size()),
                    0.0,
                    theme::NIGHT.select,
                );
                painter.galley(cursor_origin, galley, theme::NIGHT.title);
            }
        }
        if let Some(error) = &state.error {
            painter.text(
                rect.left_bottom(),
                egui::Align2::LEFT_BOTTOM,
                error,
                egui::FontId::proportional(12.0),
                theme::NIGHT.wait,
            );
        }
        if !alive && let Some(code) = state.exit_code {
            painter.text(
                rect.right_bottom(),
                egui::Align2::RIGHT_BOTTOM,
                format!("Exited · {code}"),
                egui::FontId::proportional(12.0),
                theme::NIGHT.subtle,
            );
        }
        drop(state);
        if alive {
            input_actions.push((bytes, None));
            for (bytes, pasted) in input_actions {
                if !bytes.is_empty() {
                    console.write(&bytes)?;
                }
                if let Some(text) = pasted {
                    console.paste(&text, false)?;
                }
            }
        }
        Ok(response.clicked() || response.drag_started())
    }
}

/// Cell backgrounds as one rectangle per run of a color within a row, in a
/// single mesh. Cells on the default background leave the pane fill showing.
/// Drawing every cell separately produced thousands of anti-aliased shapes.
#[derive(Default)]
struct Backgrounds {
    mesh: egui::Mesh,
    run: Option<(Rect, Color32)>,
}

impl Backgrounds {
    fn cell(&mut self, cell: Rect, color: Color32) {
        if let Some((run, run_color)) = &mut self.run
            && *run_color == color
            && run.top() == cell.top()
            && (run.right() - cell.left()).abs() < 0.01
        {
            run.max.x = cell.max.x;
            return;
        }
        self.flush();
        if color != background() {
            self.run = Some((cell, color));
        }
    }

    fn flush(&mut self) {
        if let Some((rect, color)) = self.run.take() {
            self.mesh.add_colored_rect(rect, color);
        }
    }
}

/// Text shapes for a frame. Adjacent printable ASCII cells of a row that share
/// a style are laid out as one galley, which a monospaced font advances by
/// exactly one cell per character, instead of one galley per cell.
struct TextRuns {
    shapes: Vec<egui::Shape>,
    run: Option<TextRun>,
    cell_width: f32,
    inset: egui::Vec2,
}

struct TextRun {
    row: i32,
    /// The column after the run, including blanks not yet added to `text`.
    end: usize,
    origin: egui::Pos2,
    text: String,
    columns: usize,
    blanks: usize,
    format: egui::TextFormat,
}

impl TextRuns {
    fn new(cell_width: f32, inset: egui::Vec2) -> Self {
        Self {
            shapes: Vec::new(),
            run: None,
            cell_width,
            inset,
        }
    }

    fn ascii(
        &mut self,
        ctx: &egui::Context,
        row: i32,
        column: usize,
        origin: egui::Pos2,
        c: char,
        format: egui::TextFormat,
    ) {
        if let Some(run) = &mut self.run
            && run.row == row
            && run.end == column
            && run.format == format
        {
            run.text.extend(std::iter::repeat_n(' ', run.blanks));
            run.text.push(c);
            run.columns += run.blanks + 1;
            run.blanks = 0;
            run.end += 1;
            return;
        }
        self.flush(ctx);
        self.run = Some(TextRun {
            row,
            end: column + 1,
            origin,
            text: c.to_string(),
            columns: 1,
            blanks: 0,
            format,
        });
    }

    /// A blank cell continues the current run; trailing blanks are never drawn.
    fn blank(&mut self, row: i32, column: usize) {
        if let Some(run) = &mut self.run
            && run.row == row
            && run.end == column
        {
            run.blanks += 1;
            run.end += 1;
        }
    }

    /// Text that is not plain ASCII, such as symbols from fallback fonts whose
    /// advance differs from a cell, keeps a galley at its own cell.
    fn cell(
        &mut self,
        ctx: &egui::Context,
        origin: egui::Pos2,
        text: String,
        format: egui::TextFormat,
    ) {
        let galley =
            ctx.fonts_mut(|f| f.layout_job(egui::text::LayoutJob::single_section(text, format)));
        let color = galley.job.sections[0].format.color;
        self.shapes
            .push(egui::Shape::galley(origin + self.inset, galley, color));
    }

    fn flush(&mut self, ctx: &egui::Context) {
        let Some(run) = self.run.take() else {
            return;
        };
        let galley = ctx.fonts_mut(|f| {
            f.layout_job(egui::text::LayoutJob::single_section(
                run.text,
                run.format.clone(),
            ))
        });
        if (galley.size().x - run.columns as f32 * self.cell_width).abs() <= 0.5 {
            let color = run.format.color;
            self.shapes
                .push(egui::Shape::galley(run.origin + self.inset, galley, color));
            return;
        }
        // A font without uniform ASCII advances would drift off the grid.
        for (index, c) in galley.job.text.chars().enumerate() {
            if c != ' ' {
                let origin = run.origin + egui::vec2(index as f32 * self.cell_width, 0.0);
                self.cell(ctx, origin, c.to_string(), run.format.clone());
            }
        }
    }
}

/// What a terminal is drawn on. It is dark in both shifts, and its own ink
/// is the night's: the programs in it are told so, and choose colours for it.
fn background() -> Color32 {
    let rgb = terminal_color(NamedColor::Background as usize);
    Color32::from_rgb(rgb.r, rgb.g, rgb.b)
}

fn color(value: Color, colors: &Colors) -> Color32 {
    let rgb = match value {
        Color::Spec(rgb) => rgb,
        Color::Named(name) => {
            colors[name as usize].unwrap_or_else(|| terminal_color(name as usize))
        }
        Color::Indexed(index) => {
            colors[index as usize].unwrap_or_else(|| terminal_color(index as usize))
        }
    };
    Color32::from_rgb(rgb.r, rgb.g, rgb.b)
}

fn mouse_bytes(
    button: u8,
    col: usize,
    row: usize,
    release: bool,
    mode: TermMode,
    modifiers: Modifiers,
) -> Vec<u8> {
    let modifiers =
        u8::from(modifiers.shift) * 4 + u8::from(modifiers.alt) * 8 + u8::from(modifiers.ctrl) * 16;
    if mode.contains(TermMode::SGR_MOUSE) {
        format!(
            "\x1b[<{};{};{}{}",
            button + modifiers,
            col + 1,
            row + 1,
            if release { 'm' } else { 'M' }
        )
        .into_bytes()
    } else {
        let code = if release { 3 } else { button };
        let mut result = vec![0x1b, b'[', b'M', 32 + code + modifiers];
        if mode.contains(TermMode::UTF8_MOUSE) {
            for coordinate in [col, row] {
                let mut buffer = [0; 4];
                result.extend_from_slice(
                    char::from_u32((coordinate.min(2014) + 33) as u32)
                        .unwrap()
                        .encode_utf8(&mut buffer)
                        .as_bytes(),
                );
            }
        } else {
            if col > 222 || row > 222 {
                return Vec::new();
            }
            result.extend([col as u8 + 33, row as u8 + 33]);
        }
        result
    }
}

fn lock_terminal_focus(ctx: &egui::Context, id: egui::Id) {
    ctx.memory_mut(|memory| {
        memory.set_focus_lock_filter(
            id,
            egui::EventFilter {
                tab: true,
                horizontal_arrows: true,
                vertical_arrows: true,
                escape: true,
            },
        )
    });
}

fn key_bytes(key: Key, modifiers: Modifiers, application_cursor: bool) -> Vec<u8> {
    if modifiers.mac_cmd {
        return vec![];
    }
    if modifiers.ctrl {
        let name = format!("{key:?}");
        if name.len() == 1 && name.as_bytes()[0].is_ascii_alphabetic() {
            return vec![name.as_bytes()[0].to_ascii_uppercase() - b'A' + 1];
        }
        let control = match key {
            Key::Space | Key::Num2 => Some(0),
            Key::OpenBracket => Some(27),
            Key::Backslash => Some(28),
            Key::CloseBracket => Some(29),
            Key::Num6 => Some(30),
            Key::Minus => Some(31),
            Key::Backspace => Some(8),
            _ => None,
        };
        if let Some(byte) = control {
            return vec![byte];
        }
    }
    let normal = match key {
        Key::Enter if modifiers.shift => "\x1b\r",
        Key::ArrowLeft if modifiers.alt => "\x1bb",
        Key::ArrowRight if modifiers.alt => "\x1bf",
        Key::Enter => "\r",
        Key::Backspace => "\x7f",
        Key::Escape => "\x1b",
        Key::Tab if modifiers.shift => "\x1b[Z",
        Key::Tab => "\t",
        Key::Insert => "\x1b[2~",
        Key::Delete => "\x1b[3~",
        Key::PageUp => "\x1b[5~",
        Key::PageDown => "\x1b[6~",
        Key::F1 => "\x1bOP",
        Key::F2 => "\x1bOQ",
        Key::F3 => "\x1bOR",
        Key::F4 => "\x1bOS",
        Key::F5 => "\x1b[15~",
        Key::F6 => "\x1b[17~",
        Key::F7 => "\x1b[18~",
        Key::F8 => "\x1b[19~",
        Key::F9 => "\x1b[20~",
        Key::F10 => "\x1b[21~",
        Key::F11 => "\x1b[23~",
        Key::F12 => "\x1b[24~",
        Key::ArrowUp | Key::ArrowDown | Key::ArrowRight | Key::ArrowLeft | Key::Home | Key::End => {
            let suffix = match key {
                Key::ArrowUp => 'A',
                Key::ArrowDown => 'B',
                Key::ArrowRight => 'C',
                Key::ArrowLeft => 'D',
                Key::Home => 'H',
                _ => 'F',
            };
            let modifier = 1
                + u8::from(modifiers.shift)
                + 2 * u8::from(modifiers.alt)
                + 4 * u8::from(modifiers.ctrl);
            return if modifier > 1 {
                format!("\x1b[1;{modifier}{suffix}").into_bytes()
            } else if application_cursor {
                format!("\x1bO{suffix}").into_bytes()
            } else {
                format!("\x1b[{suffix}").into_bytes()
            };
        }
        _ => return vec![],
    };
    let mut bytes = normal.as_bytes().to_vec();
    if modifiers.alt && !matches!(key, Key::Escape | Key::ArrowLeft | Key::ArrowRight) {
        bytes.insert(0, 0x1b);
    }
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn selection_copy_and_menu_focus_work_across_frames() {
        let directory = tempfile::tempdir().unwrap();
        let mut plan = forkyard_agents::shell_plan(directory.path());
        if cfg!(windows) {
            plan.args = vec![
                "-NoLogo".into(),
                "-NoProfile".into(),
                "-Command".into(),
                "Start-Sleep -Seconds 60".into(),
            ];
        } else {
            plan.executable = "/bin/sh".into();
            plan.args = vec!["-c".into(), "sleep 60".into()];
        }
        let mut console = PtyConsole::spawn(
            &plan,
            &directory.path().join("terminal.log"),
            std::sync::Arc::new(|| {}),
            |_| {},
        )
        .unwrap();
        let mut widget = TerminalWidget::default();
        let ctx = egui::Context::default();
        let pane = uuid::Uuid::new_v4();
        let (rect, escape) = {
            let mut draw = |events| {
                let mut rect = Rect::NOTHING;
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(500.0, 300.0),
                        )),
                        events,
                        ..Default::default()
                    },
                    |ui| {
                        egui::CentralPanel::default().show(ui, |ui| {
                            let id = TerminalWidget::input_id(pane);
                            widget.menu(ui, true);
                            widget.show(ui, &mut console, pane, true).unwrap();
                            rect = ui.ctx().read_response(id).unwrap().rect;
                        });
                    },
                );
                output.textures_delta.clear();
                (rect, output)
            };
            let (rect, output) = draw(vec![]);
            let escape = output
                .shapes
                .iter()
                .find_map(|clipped| {
                    if let egui::Shape::Text(text) = &clipped.shape
                        && text.galley.text() == "Send Escape"
                    {
                        Some(text.pos + text.galley.size() * 0.5)
                    } else {
                        None
                    }
                })
                .expect("Send Escape menu item");
            (rect, escape)
        };
        console.state.lock().unwrap().process(b"hello world");
        let width = ctx.fonts_mut(|f| f.glyph_width(&egui::FontId::monospace(14.0), 'M'));
        let start = rect.min + egui::vec2(0.1, 5.0);
        let end = rect.min + egui::vec2(width * 4.9, 5.0);
        let mut output_commands = vec![];
        for events in [
            vec![
                Event::PointerMoved(start),
                Event::PointerButton {
                    pos: start,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
            ],
            vec![Event::PointerMoved(end)],
            vec![Event::PointerButton {
                pos: end,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            }],
            vec![Event::Copy],
        ] {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(500.0, 300.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        widget.menu(ui, true);
                        widget.show(ui, &mut console, pane, true).unwrap();
                    });
                },
            );
            output_commands.extend(output.platform_output.commands.clone());
            output.textures_delta.clear();
        }
        assert_eq!(
            console
                .state()
                .lock()
                .unwrap()
                .term
                .selection_to_string()
                .as_deref(),
            Some("hello")
        );
        assert!(
            output_commands
                .iter()
                .any(|c| matches!(c, egui::OutputCommand::CopyText(text) if text == "hello"))
        );
        console.state.lock().unwrap().process(b"\x1b[?1004h");
        for pressed in [true, false] {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(500.0, 300.0),
                    )),
                    events: vec![
                        Event::PointerMoved(escape),
                        Event::PointerButton {
                            pos: escape,
                            button: PointerButton::Primary,
                            pressed,
                            modifiers: Modifiers::NONE,
                        },
                    ],
                    ..Default::default()
                },
                |ui| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        widget.menu(ui, true);
                        if !pressed {
                            assert_eq!(widget.pending.bytes, [0x1b]);
                        }
                        widget.show(ui, &mut console, pane, true).unwrap();
                    });
                },
            );
            output.textures_delta.clear();
        }
        assert!(
            widget.focused,
            "Send Escape must return keyboard focus to the terminal"
        );
    }

    #[test]
    fn mouse_reports_include_position_modifiers_and_release() {
        assert_eq!(
            mouse_bytes(0, 4, 7, false, TermMode::SGR_MOUSE, Modifiers::NONE),
            b"\x1b[<0;5;8M"
        );
        assert_eq!(
            mouse_bytes(0, 4, 7, true, TermMode::SGR_MOUSE, Modifiers::CTRL),
            b"\x1b[<16;5;8m"
        );
        assert_eq!(
            mouse_bytes(64, 4, 7, false, TermMode::SGR_MOUSE, Modifiers::NONE),
            b"\x1b[<64;5;8M"
        );
        assert!(mouse_bytes(0, 223, 0, false, TermMode::NONE, Modifiers::NONE).is_empty());
    }
    #[test]
    fn navigation_and_control_keys_preserve_terminal_semantics() {
        assert_eq!(key_bytes(Key::Escape, Modifiers::NONE, false), b"\x1b");
        assert_eq!(key_bytes(Key::Tab, Modifiers::NONE, false), b"\t");
        assert_eq!(key_bytes(Key::C, Modifiers::CTRL, false), vec![3]);
        assert_eq!(key_bytes(Key::ArrowUp, Modifiers::NONE, true), b"\x1bOA");
        assert_eq!(
            key_bytes(Key::ArrowLeft, Modifiers::CTRL, false),
            b"\x1b[1;5D"
        );
    }

    fn text_runs(draw: impl FnOnce(&egui::Context, &mut TextRuns, egui::FontId)) -> TextRuns {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        ctx.set_pixels_per_point(2.0);
        let mut runs = None;
        let mut draw = Some(draw);
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let font = egui::FontId::monospace(14.0);
            let width = ui.fonts_mut(|f| f.glyph_width(&font, 'M'));
            let mut text = TextRuns::new(width, egui::Vec2::ZERO);
            if let Some(draw) = draw.take() {
                draw(ui.ctx(), &mut text, font);
            }
            text.flush(ui.ctx());
            runs = Some(text);
        });
        output.textures_delta.clear();
        runs.unwrap()
    }

    fn format(font: &egui::FontId, color: Color32) -> egui::TextFormat {
        egui::TextFormat::simple(font.clone(), color)
    }

    #[test]
    fn ascii_runs_place_every_character_on_its_cell() {
        let line: String = (b'!'..=b'~').map(char::from).collect();
        let mut width = 0.0;
        let text = text_runs(|ctx, text, font| {
            width = text.cell_width;
            for (column, c) in line.chars().enumerate() {
                let origin = egui::pos2(column as f32 * width, 0.0);
                text.ascii(ctx, 0, column, origin, c, format(&font, Color32::WHITE));
            }
        });
        assert_eq!(
            text.shapes.len(),
            1,
            "the line was split or fell back to cells"
        );
        let egui::Shape::Text(shape) = &text.shapes[0] else {
            panic!("expected text");
        };
        let glyphs = &shape.galley.rows[0].row.glyphs;
        assert_eq!(glyphs.len(), line.len());
        // A glyph's position is its physical pixel; the bitmap carries the
        // subpixel offset. Drift from the grid would exceed one pixel.
        for (column, glyph) in glyphs.iter().enumerate() {
            assert!(
                (glyph.pos.x - column as f32 * width).abs() < 0.5,
                "{:?} at {} is off its cell at {}",
                glyph.chr,
                glyph.pos.x,
                column as f32 * width
            );
        }
    }

    #[test]
    fn runs_keep_inner_blanks_and_split_on_style_rows_and_gaps() {
        let text = text_runs(|ctx, text, font| {
            let white = format(&font, Color32::WHITE);
            let red = format(&font, Color32::RED);
            let mut put = |row, column, c, format: &egui::TextFormat| {
                let origin = egui::pos2(column as f32 * text.cell_width, row as f32 * 20.0);
                if c == ' ' {
                    text.blank(row, column);
                } else {
                    text.ascii(ctx, row, column, origin, c, format.clone());
                }
            };
            for (column, c) in "ab  cd  ".chars().enumerate() {
                put(0, column, c, &white);
            }
            put(0, 8, 'e', &red);
            // Column 10 does not follow column 8, so a cell between them was not text.
            put(0, 10, 'f', &red);
            put(1, 0, 'g', &red);
        });
        let texts: Vec<_> = text
            .shapes
            .iter()
            .map(|shape| match shape {
                egui::Shape::Text(shape) => shape.galley.job.text.clone(),
                _ => panic!("expected text"),
            })
            .collect();
        assert_eq!(texts, ["ab  cd", "e", "f", "g"]);
    }

    #[test]
    fn backgrounds_merge_runs_and_skip_the_default_color() {
        let mut backgrounds = Backgrounds::default();
        let cell = |row: f32, column: f32| {
            Rect::from_min_size(egui::pos2(column * 8.4, row * 20.0), egui::vec2(8.4, 20.0))
        };
        for column in 0..4 {
            backgrounds.cell(cell(0.0, column as f32), background());
        }
        for column in 4..8 {
            backgrounds.cell(cell(0.0, column as f32), Color32::RED);
        }
        backgrounds.cell(cell(0.0, 8.0), Color32::BLUE);
        backgrounds.cell(cell(1.0, 0.0), Color32::BLUE);
        backgrounds.flush();
        let quads: Vec<_> = backgrounds
            .mesh
            .vertices
            .chunks(4)
            .map(|quad| {
                let rect = Rect::from_points(&quad.iter().map(|v| v.pos).collect::<Vec<_>>());
                (rect, quad[0].color)
            })
            .collect();
        assert_eq!(
            quads,
            [
                (cell(0.0, 4.0).union(cell(0.0, 7.0)), Color32::RED),
                (cell(0.0, 8.0), Color32::BLUE),
                (cell(1.0, 0.0), Color32::BLUE),
            ]
        );
    }

    /// Frame cost of a full, mostly default-background screen such as an agent
    /// transcript. Run with `--release -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn terminal_frame_cost() {
        use std::time::{Duration, Instant};
        let directory = tempfile::tempdir().unwrap();
        let mut plan = forkyard_agents::shell_plan(directory.path());
        plan.executable = "/bin/sh".into();
        plan.args = vec!["-c".into(), "sleep 60".into()];
        let mut console = PtyConsole::spawn(
            &plan,
            &directory.path().join("terminal.log"),
            std::sync::Arc::new(|| {}),
            |_| {},
        )
        .unwrap();
        let mut widget = TerminalWidget::default();
        let ctx = egui::Context::default();
        theme::install(&ctx);
        ctx.set_pixels_per_point(2.0);
        let pane = uuid::Uuid::new_v4();
        let mut frame = |console: &mut PtyConsole| {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1400.0, 900.0),
                    )),
                    ..Default::default()
                },
                |ui| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        widget.show(ui, console, pane, true).unwrap();
                    });
                },
            );
            output.textures_delta.clear();
            output
        };
        for _ in 0..3 {
            frame(&mut console);
        }
        let (rows, columns) = {
            let state = console.state().lock().unwrap();
            (state.term.screen_lines(), state.term.columns())
        };
        let mut screen = String::new();
        for row in 0..rows {
            let line = match row % 12 {
                0 => format!("╭{}╮", "─".repeat(columns - 2)),
                11 => format!("╰{}╯", "─".repeat(columns - 2)),
                4 => "\x1b[42;30m+ let changed = changes.observe(&result);\x1b[K\x1b[0m".into(),
                5 => "\x1b[41;30m- wake();\x1b[K\x1b[0m".into(),
                6 => "\x1b[1;34m⏺\x1b[0m Bash(cargo test --locked -p forkyard-backend)".into(),
                _ => format!(
                    "  \x1b[2m⎿\x1b[0m  {} \x1b[33m{row}\x1b[0m {}",
                    "Running tests/backend.rs target/debug/deps/backend ok".repeat(2),
                    "passed; 0 failed",
                ),
            };
            let line: String = line.chars().take(columns + 24).collect();
            screen.push_str(&line);
            if row + 1 < rows {
                screen.push_str("\r\n");
            }
        }
        console.state.lock().unwrap().process(screen.as_bytes());
        for _ in 0..5 {
            frame(&mut console);
        }
        let iterations = 100;
        let (mut ui_time, mut tessellate_time) = (Duration::ZERO, Duration::ZERO);
        let (mut shapes, mut vertices) = (0, 0);
        for _ in 0..iterations {
            let start = Instant::now();
            let output = frame(&mut console);
            ui_time += start.elapsed();
            shapes = output.shapes.len();
            let start = Instant::now();
            let primitives = ctx.tessellate(output.shapes, output.pixels_per_point);
            tessellate_time += start.elapsed();
            vertices = primitives
                .iter()
                .map(|p| match &p.primitive {
                    egui::epaint::Primitive::Mesh(mesh) => mesh.vertices.len(),
                    _ => 0,
                })
                .sum::<usize>();
        }
        println!(
            "{rows}x{columns} terminal: ui {:?}, tessellate {:?} per frame; {shapes} shapes, {vertices} vertices",
            ui_time / iterations,
            tessellate_time / iterations,
        );
    }

    #[test]
    fn escape_tab_and_arrows_reach_a_focused_terminal_across_frames() {
        let ctx = egui::Context::default();
        let id = egui::Id::unique("test_terminal");
        // egui installs filters after a widget has held focus for one frame.
        for frame in 0..2 {
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let response = ui.interact(ui.max_rect(), id, egui::Sense::click());
                    if frame == 0 {
                        response.request_focus();
                    }
                    lock_terminal_focus(ui.ctx(), id);
                });
            });
            output.textures_delta.clear();
        }
        for key in [Key::Escape, Key::Tab, Key::ArrowDown, Key::ArrowLeft] {
            let input = egui::RawInput {
                events: vec![Event::Key {
                    key,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                }],
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let response = ui.interact(ui.max_rect(), id, egui::Sense::click());
                    assert!(response.has_focus(), "{key:?} stole terminal focus");
                    assert!(ui.input(|i| i.key_pressed(key)));
                    lock_terminal_focus(ui.ctx(), id);
                });
            });
            output.textures_delta.clear();
        }
    }
}
