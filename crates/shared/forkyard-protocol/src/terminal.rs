//! Terminal emulation independent of the PTY and the desktop renderer.
use alacritty_terminal::{
    Term,
    event::{Event, EventListener, WindowSize},
    grid::Dimensions,
    index::{Column, Line, Point},
    term::{Config, Osc52},
    vte::ansi::{NamedColor, Processor, Rgb, StdSyncHandler},
};
use anyhow::Result;
use std::{
    sync::{Arc, Mutex, mpsc},
    time::Instant,
};

mod delta;
mod frame;
pub use delta::{TerminalDelta, TerminalFrameCache};
pub use frame::{TerminalCursor, TerminalFrame, TerminalInfo, TerminalKey};

pub struct TerminalEvents(mpsc::Sender<Event>);
impl EventListener for TerminalEvents {
    fn send_event(&self, event: Event) {
        let _ = self.0.send(event);
    }
}

pub struct TerminalSize {
    pub rows: usize,
    pub cols: usize,
}
impl Dimensions for TerminalSize {
    fn total_lines(&self) -> usize {
        self.rows
    }
    fn screen_lines(&self) -> usize {
        self.rows
    }
    fn columns(&self) -> usize {
        self.cols
    }
}

pub struct TerminalState {
    pub term: Term<TerminalEvents>,
    pub title: String,
    pub error: Option<String>,
    pub exit_code: Option<u32>,
    pub cell_size: (u16, u16),
    pub revision: u64,
    processor: Processor<StdSyncHandler>,
    events: mpsc::Receiver<Event>,
}

impl TerminalState {
    pub fn new(rows: usize, cols: usize) -> Self {
        let (sender, events) = mpsc::channel();
        Self {
            term: Term::new(
                Config {
                    scrolling_history: 20_000,
                    // Use the conventional xterm input protocol. Do not advertise
                    // extended keyboard modes until the UI implements all of them.
                    kitty_keyboard: false,
                    osc52: Osc52::Disabled,
                    ..Config::default()
                },
                &TerminalSize { rows, cols },
                TerminalEvents(sender),
            ),
            title: String::new(),
            error: None,
            exit_code: None,
            cell_size: (8, 20),
            revision: 1,
            processor: Processor::new(),
            events,
        }
    }

    pub fn process(&mut self, bytes: &[u8]) -> Vec<u8> {
        self.revision = self.revision.wrapping_add(1);
        self.processor.advance(&mut self.term, bytes);
        self.replies()
    }

    pub fn finish(&mut self) {
        self.revision = self.revision.wrapping_add(1);
        self.processor.stop_sync(&mut self.term);
        self.replies();
    }

    /// A missing synchronized-update terminator must never freeze the display.
    pub fn flush_expired(&mut self) -> Option<Vec<u8>> {
        if self
            .processor
            .sync_timeout()
            .sync_timeout()
            .is_some_and(|t| t <= Instant::now())
        {
            self.revision = self.revision.wrapping_add(1);
            self.processor.stop_sync(&mut self.term);
            Some(self.replies())
        } else {
            None
        }
    }

    fn replies(&mut self) -> Vec<u8> {
        let mut replies = Vec::new();
        for event in self.events.try_iter() {
            let response = match event {
                Event::PtyWrite(text) => text,
                Event::ColorRequest(index, format) => {
                    format(self.term.colors()[index].unwrap_or_else(|| terminal_color(index)))
                }
                Event::TextAreaSizeRequest(format) => format(WindowSize {
                    num_lines: self.term.screen_lines() as u16,
                    num_cols: self.term.columns() as u16,
                    cell_width: self.cell_size.0,
                    cell_height: self.cell_size.1,
                }),
                Event::Title(title) => {
                    self.title = title;
                    continue;
                }
                Event::ResetTitle => {
                    self.title.clear();
                    continue;
                }
                _ => continue,
            };
            replies.extend_from_slice(response.as_bytes());
        }
        replies
    }

    pub fn contents(&self) -> String {
        let top = -(self.term.grid().display_offset() as i32);
        self.term.bounds_to_string(
            Point::new(Line(top), Column(0)),
            Point::new(
                Line(top + self.term.screen_lines() as i32 - 1),
                Column(self.term.columns() - 1),
            ),
        )
    }
}

/// Shared by rendering and OSC color replies, so applications see the colors
/// actually used by the host.
pub fn terminal_color(index: usize) -> Rgb {
    const BASIC: [[u8; 3]; 16] = [
        [20, 21, 26],
        [205, 82, 82],
        [120, 180, 140],
        [220, 190, 110],
        [110, 145, 210],
        [180, 135, 200],
        [110, 185, 190],
        [210, 215, 220],
        [105, 115, 125],
        [240, 125, 125],
        [160, 215, 170],
        [245, 220, 155],
        [155, 185, 240],
        [210, 170, 235],
        [155, 220, 225],
        [245, 248, 250],
    ];
    let [r, g, b] = match index {
        0..=15 => BASIC[index],
        16..=231 => {
            let n = (index - 16) as u8;
            let channel = |v| if v == 0 { 0 } else { 55 + 40 * v };
            [channel(n / 36), channel((n % 36) / 6), channel(n % 6)]
        }
        232..=255 => [8 + (index as u8 - 232) * 10; 3],
        i if i == NamedColor::Background as usize => [20, 21, 26],
        259..=266 => BASIC[index - 259].map(|v| (f32::from(v) * 0.66) as u8),
        _ => [237, 238, 244],
    };
    Rgb { r, g, b }
}

/// Rendering can use a real console in tests or a remote console in a GUI.
pub trait ConsoleView {
    fn state(&self) -> &Arc<Mutex<TerminalState>>;
    fn is_alive(&self) -> bool;
    fn write(&self, bytes: &[u8]) -> Result<()>;
    fn paste(&self, text: &str, submit: bool) -> Result<()>;
    fn resize(&mut self, rows: u16, cols: u16) -> Result<()>;
    fn claim(&self) -> Result<()> {
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::{
        grid::Scroll,
        index::Side,
        selection::{Selection, SelectionType},
        term::TermMode,
    };

    #[test]
    fn alternate_screen_restores_shell_and_scrollback() {
        let mut state = TerminalState::new(3, 20);
        for i in 0..8 {
            state.process(format!("line-{i}\r\n").as_bytes());
        }
        let shell = state.contents();
        state.process(b"\x1b[?1049h\x1b[2J\x1b[HTUI");
        assert!(state.term.mode().contains(TermMode::ALT_SCREEN));
        assert!(state.contents().starts_with("TUI"));
        assert!(!state.contents().contains("line-"));
        state.process(b"\x1b[?1049l");
        assert_eq!(state.contents(), shell);
        state.term.scroll_display(Scroll::Top);
        assert!(state.contents().starts_with("line-0"));
    }

    #[test]
    fn resize_reflows_wrapped_text_and_selection_preserves_unicode() {
        let mut state = TerminalState::new(5, 8);
        state.process("hello世界abcde".as_bytes());
        state.term.resize(TerminalSize { rows: 5, cols: 24 });
        assert!(state.contents().starts_with("hello世界abcde"));
        let mut selection = Selection::new(
            SelectionType::Simple,
            Point::new(Line(0), Column(5)),
            Side::Left,
        );
        selection.update(Point::new(Line(0), Column(8)), Side::Right);
        state.term.selection = Some(selection);
        assert_eq!(state.term.selection_to_string().as_deref(), Some("世界"));
    }

    #[test]
    fn terminal_replies_use_real_cursor_size_and_colors() {
        let mut state = TerminalState::new(30, 100);
        let replies = state.process(b"\x1b[4;9H\x1b[6n\x1b[18t\x1b]11;?\x07");
        let replies = String::from_utf8(replies).unwrap();
        assert!(replies.contains("\x1b[4;9R"), "{replies:?}");
        assert!(replies.contains("\x1b[8;30;100t"), "{replies:?}");
        assert!(replies.contains("rgb:1414/1515/1a1a"), "{replies:?}");
    }

    #[test]
    fn incomplete_synchronized_redraw_is_flushed_after_timeout() {
        let mut state = TerminalState::new(3, 20);
        state.process(b"\x1b[?2026hready");
        let deadline = Instant::now() + std::time::Duration::from_secs(2);
        while state.flush_expired().is_none() {
            assert!(
                Instant::now() < deadline,
                "Synchronized output remained frozen"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(state.contents().contains("ready"));
    }
}
