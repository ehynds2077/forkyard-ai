use super::TerminalState;
use super::{TerminalCursor, TerminalFrame, TerminalInfo, TerminalKey};
use alacritty_terminal::{
    grid::{Dimensions, Row},
    index::{Column, Line, Point},
    term::{TermMode, cell::Cell},
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use uuid::Uuid;

/// Changed rows against an exact acknowledged frame. Older peers continue to
/// receive full frames unless they explicitly opt in through TerminalCursor.
#[derive(Clone, Serialize, Deserialize)]
pub struct TerminalDelta {
    base_revision: u64,
    pub revision: u64,
    lines: usize,
    columns: usize,
    history: usize,
    rows: Vec<(i32, Row<Cell>)>,
    cursor: (i32, usize),
    modes: u32,
    cursor_style: u8,
    colors: Vec<Option<(u8, u8, u8)>>,
    title: String,
    error: Option<String>,
    exit_code: Option<u32>,
}

impl TerminalDelta {
    fn between(previous: &TerminalFrame, next: &TerminalFrame) -> Option<Self> {
        let grid = &next.grid;
        if grid.screen_lines() != previous.grid.screen_lines()
            || grid.columns() != previous.grid.columns()
            || grid.history_size() != previous.grid.history_size()
            || (previous.modes ^ next.modes) & TermMode::ALT_SCREEN.bits() != 0
        {
            return None;
        }
        let mut rows = Vec::new();
        for line in -(grid.history_size() as i32)..grid.screen_lines() as i32 {
            if grid[Line(line)] != previous.grid[Line(line)] {
                // Full redraws and scrolling are cheaper as ordinary snapshots.
                if rows.len() >= (grid.total_lines() / 2).min(256) {
                    return None;
                }
                rows.push((line, grid[Line(line)].clone()));
            }
        }
        Some(Self {
            base_revision: previous.revision,
            revision: next.revision,
            lines: grid.screen_lines(),
            columns: grid.columns(),
            history: grid.history_size(),
            rows,
            cursor: next.cursor,
            modes: next.modes,
            cursor_style: next.cursor_style,
            colors: next.colors.clone(),
            title: next.title.clone(),
            error: next.error.clone(),
            exit_code: next.exit_code,
        })
    }

    /// Leave the revision untouched on a missed base so the next poll requests
    /// a full frame. Never apply rows to a different screen or connection.
    pub fn apply(self, state: &mut TerminalState) -> bool {
        let grid = state.term.grid();
        if state.revision != self.base_revision
            || grid.screen_lines() != self.lines
            || grid.columns() != self.columns
            || grid.history_size() != self.history
            || (state.term.mode().bits() ^ self.modes) & TermMode::ALT_SCREEN.bits() != 0
            || self.rows.iter().any(|(line, row)| {
                *line < -(self.history as i32)
                    || *line >= self.lines as i32
                    || row.len() != self.columns
            })
        {
            return false;
        }
        // Same screen and dimensions: retain the existing history allocation.
        super::frame::apply_terminal_attributes(state, self.modes, self.cursor_style, &self.colors);
        for (line, row) in self.rows {
            state.term.grid_mut()[Line(line)] = row;
        }
        state.term.grid_mut().cursor.point = Point::new(Line(self.cursor.0), Column(self.cursor.1));
        state.title = self.title;
        state.error = self.error;
        state.exit_code = self.exit_code;
        state.revision = self.revision;
        true
    }
}

/// One bounded baseline per terminal, shared by viewers. A lagging viewer or
/// another viewer's newer baseline simply falls back to a full snapshot.
#[derive(Default)]
pub struct TerminalFrameCache(HashMap<TerminalKey, CachedFrame>);

struct CachedFrame {
    generation: Uuid,
    frame: TerminalFrame,
    delta: Option<TerminalDelta>,
}

impl TerminalFrameCache {
    pub fn capture(
        &mut self,
        key: TerminalKey,
        generation: Uuid,
        state: &TerminalState,
        cursor: Option<&TerminalCursor>,
    ) -> (Option<TerminalFrame>, Option<TerminalDelta>) {
        if cursor.is_some_and(|c| c.generation == generation && c.revision == state.revision) {
            return (None, None);
        }
        let previous = self.0.get(&key);
        if let Some(cached) = previous
            && cached.generation == generation
            && cached.frame.revision == state.revision
        {
            // A viewer may poll again before applying the preceding response.
            // Resend the same delta instead of forcing a full history transfer.
            if let Some(delta) = &cached.delta
                && cursor.is_some_and(|c| {
                    c.supports_deltas
                        && c.generation == generation
                        && c.revision == delta.base_revision
                })
            {
                return (None, Some(delta.clone()));
            }
            return (Some(cached.frame.clone()), None);
        }
        let next = TerminalFrame::capture(state);
        let delta = previous.and_then(|cached| {
            cursor
                .filter(|c| {
                    c.supports_deltas
                        && c.generation == generation
                        && cached.generation == generation
                        && c.revision == cached.frame.revision
                })
                .and_then(|_| TerminalDelta::between(&cached.frame, &next))
        });
        let frame = delta.is_none().then(|| next.clone());
        self.0.insert(
            key,
            CachedFrame {
                generation,
                frame: next,
                delta: delta.clone(),
            },
        );
        (frame, delta)
    }

    pub fn retain(&mut self, terminals: &[TerminalInfo]) {
        self.0.retain(|key, cached| {
            terminals
                .iter()
                .any(|t| t.key == *key && t.generation == cached.generation)
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::{
        grid::Scroll,
        index::Side,
        selection::{Selection, SelectionType},
    };

    fn cursor(revision: u64) -> TerminalCursor {
        TerminalCursor {
            key: TerminalKey {
                session: Uuid::new_v4(),
                shell: false,
            },
            generation: Uuid::new_v4(),
            revision,
            supports_deltas: true,
        }
    }

    fn capture(
        cache: &mut TerminalFrameCache,
        state: &TerminalState,
        cursor: &TerminalCursor,
    ) -> (Option<TerminalFrame>, Option<TerminalDelta>) {
        cache.capture(cursor.key, cursor.generation, state, Some(cursor))
    }

    #[test]
    fn typing_sends_one_row_and_preserves_scrollback_and_terminal_metadata() {
        let mut host = TerminalState::new(20, 80);
        for line in 0..2100 {
            host.process(format!("line {line}\r\n").as_bytes());
        }
        let mut cache = TerminalFrameCache::default();
        let mut cursor = cursor(0);
        let (frame, delta) = capture(&mut cache, &host, &cursor);
        assert!(delta.is_none());
        let mut viewer = TerminalState::new(20, 80);
        frame.unwrap().apply(&mut viewer);
        viewer.term.scroll_display(Scroll::Delta(12));
        let mut selection = Selection::new(
            SelectionType::Simple,
            Point::new(Line(-12), Column(0)),
            Side::Left,
        );
        selection.update(Point::new(Line(-12), Column(3)), Side::Right);
        viewer.term.selection = Some(selection);
        assert_eq!(viewer.term.selection_to_string().as_deref(), Some("line"));
        cursor.revision = host.revision;
        host.process("\x1b[31m世界e\u{301}\x1b[5 q\x1b[?2004h\x1b]0;Updated title\x07".as_bytes());
        let (frame, delta) = capture(&mut cache, &host, &cursor);
        assert!(frame.is_none());
        let delta = delta.unwrap();
        assert_eq!(delta.rows.len(), 1);
        let wire = serde_json::to_vec(&delta).unwrap();
        let (repeated_frame, repeated_delta) = capture(&mut cache, &host, &cursor);
        assert!(repeated_frame.is_none());
        assert_eq!(serde_json::to_vec(&repeated_delta.unwrap()).unwrap(), wire);
        let full = TerminalFrame::capture(&host);
        assert!(wire.len() * 100 < serde_json::to_vec(&full).unwrap().len());
        let delta: TerminalDelta = serde_json::from_slice(&wire).unwrap();
        assert!(delta.apply(&mut viewer));
        assert_eq!(viewer.term.grid().display_offset(), 12);
        assert_eq!(viewer.term.selection_to_string().as_deref(), Some("line"));
        assert_eq!(viewer.term.grid().history_size(), 2000);
        for line in -2000..20 {
            assert_eq!(viewer.term.grid()[Line(line)], full.grid[Line(line)]);
        }
        assert_eq!(
            viewer.term.grid().cursor.point,
            host.term.grid().cursor.point
        );
        assert_eq!(viewer.term.cursor_style(), host.term.cursor_style());
        assert_eq!(viewer.term.mode(), host.term.mode());
        assert_eq!(viewer.title, host.title);
        assert_eq!(viewer.revision, host.revision);
    }

    #[test]
    fn skipped_updates_recover_with_a_full_frame_without_applying_a_wrong_base() {
        let mut host = TerminalState::new(20, 80);
        let mut cache = TerminalFrameCache::default();
        let mut cursor = cursor(0);
        let mut viewer = TerminalState::new(20, 80);
        capture(&mut cache, &host, &cursor)
            .0
            .unwrap()
            .apply(&mut viewer);
        cursor.revision = host.revision;
        host.process(b"first");
        let missed = capture(&mut cache, &host, &cursor).1.unwrap();
        host.process(b"second");
        let (frame, delta) = capture(&mut cache, &host, &cursor);
        assert!(delta.is_none());
        frame.unwrap().apply(&mut viewer);
        let before = viewer.contents();
        assert!(!missed.apply(&mut viewer));
        assert_eq!(viewer.contents(), before);
        assert!(before.contains("firstsecond"));
    }

    #[test]
    fn old_peers_resizes_screen_switches_and_new_generations_get_full_frames() {
        let mut host = TerminalState::new(20, 80);
        let mut cache = TerminalFrameCache::default();
        let mut cursor = cursor(0);
        capture(&mut cache, &host, &cursor);
        cursor.revision = host.revision;
        let mut legacy = serde_json::to_value(&cursor).unwrap();
        legacy.as_object_mut().unwrap().remove("supports_deltas");
        let legacy: TerminalCursor = serde_json::from_value(legacy).unwrap();
        assert!(!legacy.supports_deltas);
        host.process(b"a");
        let (full, delta) = capture(&mut cache, &host, &legacy);
        assert!(full.is_some() && delta.is_none());

        cursor.revision = host.revision;
        host.process(b"\x1b[?1049h");
        let (full, delta) = capture(&mut cache, &host, &cursor);
        assert!(full.is_some() && delta.is_none());

        cursor.revision = host.revision;
        host.term
            .resize(crate::terminal::TerminalSize { rows: 30, cols: 90 });
        host.process(b"resized");
        let (full, delta) = capture(&mut cache, &host, &cursor);
        assert!(full.is_some() && delta.is_none());

        cursor.revision = host.revision;
        let (full, delta) = cache.capture(cursor.key, Uuid::new_v4(), &host, Some(&cursor));
        assert!(full.is_some() && delta.is_none());
        cache.retain(&[]);
        assert!(cache.0.is_empty());
    }

    #[test]
    fn invalid_changed_rows_leave_the_viewer_untouched() {
        let mut host = TerminalState::new(20, 80);
        let before = TerminalFrame::capture(&host);
        host.process(b"changed");
        let mut delta = TerminalDelta::between(&before, &TerminalFrame::capture(&host)).unwrap();
        delta.rows[0].0 = 20;
        let mut viewer = TerminalState::new(20, 80);
        before.apply(&mut viewer);
        let revision = viewer.revision;
        assert!(!delta.apply(&mut viewer));
        assert_eq!(viewer.revision, revision);
        assert!(!viewer.contents().contains("changed"));
    }
}
