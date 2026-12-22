//! What one process sends another to show a terminal: a whole screen, or with
//! `TerminalDelta` only the rows that changed.
use super::{TerminalSize, TerminalState};
use forkyard_core::SessionId;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::TerminalDelta;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub struct TerminalKey {
    /// Runtime slot ID: the session for an agent, or the terminal tab's ID for
    /// a shell. The wire name is retained for compatibility with existing hosts.
    pub session: SessionId,
    pub shell: bool,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct TerminalCursor {
    pub key: TerminalKey,
    pub generation: Uuid,
    pub revision: u64,
    #[serde(default)]
    pub supports_deltas: bool,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct TerminalInfo {
    pub key: TerminalKey,
    pub generation: Uuid,
    pub alive: bool,
    /// The tab was opened to run a project command, which is starting or
    /// still going.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub busy: bool,
    pub process_id: Option<u32>,
    pub owner: Option<Uuid>,
    pub frame: Option<TerminalFrame>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delta: Option<TerminalDelta>,
}

/// A render snapshot of the authoritative emulator, with a bounded scrollback.
/// The backend alone interprets output and answers terminal queries.
#[derive(Clone, Serialize, Deserialize)]
pub struct TerminalFrame {
    pub revision: u64,
    pub grid: alacritty_terminal::grid::Grid<alacritty_terminal::term::cell::Cell>,
    pub cursor: (i32, usize),
    pub modes: u32,
    pub cursor_style: u8,
    pub colors: Vec<Option<(u8, u8, u8)>>,
    pub title: String,
    pub error: Option<String>,
    pub exit_code: Option<u32>,
}

impl TerminalFrame {
    pub fn capture(state: &TerminalState) -> Self {
        use alacritty_terminal::{
            grid::{Dimensions, Grid, Scroll},
            index::Line,
            vte::ansi::CursorShape,
        };
        let source = state.term.grid();
        // Long-running sessions can retain 20,000 lines. Copy only the window
        // we actually transmit instead of cloning that history and discarding it.
        let mut grid = if source.history_size() > 2000 {
            let mut grid = Grid::new(source.screen_lines(), source.columns(), 2000);
            grid.initialize_all();
            for line in -2000..source.screen_lines() as i32 {
                grid[Line(line)].clone_from(&source[Line(line)]);
            }
            grid.cursor = source.cursor.clone();
            grid.saved_cursor = source.saved_cursor.clone();
            grid.scroll_display(Scroll::Delta(source.display_offset().min(2000) as i32));
            grid
        } else {
            source.clone()
        };
        grid.update_history(2000);
        grid.truncate();
        let style = state.term.cursor_style();
        let shape = match style.shape {
            CursorShape::Beam => 5,
            CursorShape::Underline => 3,
            _ => 1,
        };
        Self {
            revision: state.revision,
            cursor: (grid.cursor.point.line.0, grid.cursor.point.column.0),
            grid,
            modes: state.term.mode().bits(),
            cursor_style: shape + u8::from(!style.blinking),
            colors: (0..269)
                .map(|i| state.term.colors()[i].map(|c| (c.r, c.g, c.b)))
                .collect(),
            title: state.title.clone(),
            error: state.error.clone(),
            exit_code: state.exit_code,
        }
    }
    pub fn apply(self, state: &mut TerminalState) {
        use alacritty_terminal::{
            grid::{Dimensions, Scroll},
            index::{Column, Line, Point},
        };
        let offset = state.term.grid().display_offset();
        let selection = state.term.selection.take();
        let same_size = state.term.columns() == self.grid.columns()
            && state.term.screen_lines() == self.grid.screen_lines();
        state.term.resize(TerminalSize {
            rows: self.grid.screen_lines(),
            cols: self.grid.columns(),
        });
        apply_terminal_attributes(state, self.modes, self.cursor_style, &self.colors);
        *state.term.grid_mut() = self.grid;
        state.term.grid_mut().cursor.point = Point::new(Line(self.cursor.0), Column(self.cursor.1));
        state.term.scroll_display(Scroll::Bottom);
        if offset > 0 {
            state
                .term
                .scroll_display(Scroll::Delta(offset.min(i32::MAX as usize) as i32));
        }
        if same_size {
            state.term.selection = selection;
        }
        state.title = self.title;
        state.error = self.error;
        state.exit_code = self.exit_code;
        state.revision = self.revision;
    }
}

pub(super) fn apply_terminal_attributes(
    state: &mut TerminalState,
    modes: u32,
    cursor_style: u8,
    colors: &[Option<(u8, u8, u8)>],
) {
    use alacritty_terminal::{
        term::TermMode,
        vte::ansi::{Handler, Rgb},
    };
    let mode = TermMode::from_bits_retain(modes);
    // Set modes before installing the grid because alternate-screen switches swap grids.
    for (flag, number) in [
        (TermMode::SHOW_CURSOR, 25),
        (TermMode::APP_CURSOR, 1),
        (TermMode::BRACKETED_PASTE, 2004),
        (TermMode::SGR_MOUSE, 1006),
        (TermMode::MOUSE_REPORT_CLICK, 1000),
        (TermMode::MOUSE_DRAG, 1002),
        (TermMode::MOUSE_MOTION, 1003),
        (TermMode::UTF8_MOUSE, 1005),
        (TermMode::FOCUS_IN_OUT, 1004),
        (TermMode::ALT_SCREEN, 1049),
        (TermMode::ALTERNATE_SCROLL, 1007),
    ] {
        state.process(
            format!(
                "\x1b[?{number}{}",
                if mode.contains(flag) { 'h' } else { 'l' }
            )
            .as_bytes(),
        );
    }
    state.process(if mode.contains(TermMode::APP_KEYPAD) {
        b"\x1b="
    } else {
        b"\x1b>"
    });
    state.process(format!("\x1b[{} q", cursor_style).as_bytes());
    for (i, color) in colors.iter().copied().enumerate() {
        if let Some((r, g, b)) = color {
            state.term.set_color(i, Rgb { r, g, b });
        } else {
            state.term.reset_color(i);
        }
    }
}
