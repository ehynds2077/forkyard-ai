//! Parses one file's patch and draws it as unified or side-by-side rows.
//!
//! Long lines wrap inside their column, so a row's height depends on the
//! width. Heights are worked out for the whole file whenever the width or the
//! layout changes, and only the rows on screen are painted.
use super::{
    highlight::{Language, Span, State},
    zoom,
};
use crate::shared::theme;
use eframe::egui::{
    self, Color32,
    text::{LayoutJob, TextFormat, TextWrapping},
};
use forkyard_git::changes::Patch;
use std::ops::Range;

/// The size of the code before the tab's zoom.
const FONT: f32 = 12.0;

/// The height of one visual row of code at zoom `z`.
pub(super) fn row_height(z: f32) -> f32 {
    (20.0 * z).round()
}

fn hunk_height(z: f32) -> f32 {
    (28.0 * z).round()
}
/// A single minified source line can otherwise dominate text layout.
const LONGEST_LINE: usize = 4096;
/// Lines with other than ASCII text are laid out to learn their height, up to
/// this many per file. Past it their width is estimated.
const MEASURED: usize = 400;

/// What a patch is painted with: its own greens, reds and blues, which the
/// rest of the app has no use for.
struct Tints {
    added: Color32,
    added_number: Color32,
    added_word: Color32,
    removed: Color32,
    removed_number: Color32,
    removed_word: Color32,
    hunk: Color32,
    hunk_number: Color32,
    /// The side of a split row that has no line.
    empty: Color32,
    number: Color32,
}

const NIGHT: Tints = Tints {
    added: Color32::from_rgb(28, 47, 38),
    added_number: Color32::from_rgb(34, 68, 46),
    added_word: Color32::from_rgb(38, 92, 52),
    removed: Color32::from_rgb(56, 33, 39),
    removed_number: Color32::from_rgb(86, 40, 45),
    removed_word: Color32::from_rgb(122, 48, 52),
    hunk: Color32::from_rgb(28, 37, 55),
    hunk_number: Color32::from_rgb(32, 50, 82),
    empty: Color32::from_rgb(30, 31, 38),
    number: Color32::from_rgb(112, 116, 134),
};

const DAY: Tints = Tints {
    added: Color32::from_rgb(225, 243, 228),
    added_number: Color32::from_rgb(203, 234, 209),
    added_word: Color32::from_rgb(166, 220, 178),
    removed: Color32::from_rgb(251, 230, 227),
    removed_number: Color32::from_rgb(246, 209, 204),
    removed_word: Color32::from_rgb(240, 170, 164),
    hunk: Color32::from_rgb(229, 236, 245),
    hunk_number: Color32::from_rgb(211, 223, 238),
    empty: Color32::from_rgb(236, 235, 228),
    number: Color32::from_rgb(125, 133, 137),
};

fn tints() -> &'static Tints {
    match theme::shift() {
        theme::Shift::Night => &NIGHT,
        theme::Shift::Day => &DAY,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Context,
    Added,
    Removed,
    Hunk,
    /// Git's remark about the line above, such as a missing final newline.
    Note,
}

struct Line {
    text: Range<u32>,
    kind: Kind,
    old: Option<u32>,
    new: Option<u32>,
    /// Estimated width in character cells.
    cells: u32,
    /// Every character is one cell wide, so rows can be counted without laying the text out.
    uniform: bool,
    spans: Range<u32>,
    /// The bytes that differ from the line this one replaced or was replaced by.
    mark: Range<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Row {
    /// A hunk header or a note across the full width.
    Full(u32),
    /// One line of the unified layout.
    One(u32),
    /// The old and the new line that sit side by side.
    Pair(Option<u32>, Option<u32>),
}

struct Geometry {
    split: bool,
    columns: u32,
    zoom: f32,
    rows: Vec<Row>,
    /// The top of every row, then the bottom of the last.
    tops: Vec<f32>,
}

pub(super) struct DiffBody {
    /// The text of every line, tabs expanded, without Git's line prefixes.
    text: String,
    lines: Vec<Line>,
    spans: Vec<Span>,
    /// What Git reported about the file instead of, or besides, changed lines.
    notes: Vec<String>,
    max_number: u32,
    pub additions: u64,
    pub deletions: u64,
    notice: Option<String>,
    geometry: Option<Geometry>,
}

fn hunk_start(header: &str) -> Option<(u32, u32)> {
    let mut words = header.strip_prefix("@@ ")?.split_ascii_whitespace();
    let start = |range: &str, sign| {
        range
            .strip_prefix(sign)?
            .split(',')
            .next()?
            .parse::<u32>()
            .ok()
    };
    Some((start(words.next()?, '-')?, start(words.next()?, '+')?))
}

/// The differing middle of two lines that share a start or an end.
fn changed_middle(old: &str, new: &str) -> Option<(Range<u32>, Range<u32>)> {
    let prefix: usize = old
        .chars()
        .zip(new.chars())
        .take_while(|(a, b)| a == b)
        .map(|(a, _)| a.len_utf8())
        .sum();
    let suffix: usize = old[prefix..]
        .chars()
        .rev()
        .zip(new[prefix..].chars().rev())
        .take_while(|(a, b)| a == b)
        .map(|(a, _)| a.len_utf8())
        .sum();
    let shared = |text: &str| {
        text[..prefix]
            .chars()
            .chain(text[text.len() - suffix..].chars())
            .any(|c| !c.is_whitespace())
    };
    // Lines with nothing but indentation in common are simply different lines.
    if !shared(old) || prefix + suffix == old.len().max(new.len()) {
        return None;
    }
    let middle = |text: &str| prefix as u32..(text.len() - suffix) as u32;
    Some((middle(old), middle(new)))
}

impl DiffBody {
    /// `path` selects the syntax colours.
    pub fn parse(patch: Patch, path: &str) -> Self {
        let language = Language::of(path);
        let mut body = Self {
            text: String::with_capacity(patch.text.len()),
            lines: Vec::new(),
            spans: Vec::new(),
            notes: Vec::new(),
            max_number: 1,
            additions: 0,
            deletions: 0,
            notice: patch.notice,
            geometry: None,
        };
        let mut cursor = None;
        // An open comment or string on the old and on the new side.
        let mut open = (State::default(), State::default());
        let mut modes = (None, None);
        for record in patch.text.split_inclusive('\n') {
            let line = record.trim_end_matches(['\r', '\n']);
            if line.starts_with("diff --git ") {
                cursor = None;
                continue;
            }
            if let Some(starts) = hunk_start(line) {
                cursor = Some(starts);
                open = Default::default();
                body.push(Kind::Hunk, line, None, None);
                continue;
            }
            let Some((left, right)) = &mut cursor else {
                if let Some(mode) = line.strip_prefix("old mode ") {
                    modes.0 = Some(mode);
                } else if let Some(mode) = line.strip_prefix("new mode ") {
                    modes.1 = Some(mode);
                } else if line.starts_with("Binary files ") {
                    body.notes.push("Binary file not shown.".into());
                } else if !line.is_empty()
                    && ![
                        "index ",
                        "--- ",
                        "+++ ",
                        "new file mode ",
                        "deleted file mode ",
                        "similarity index ",
                        "dissimilarity index ",
                        "rename from ",
                        "rename to ",
                        "copy from ",
                        "copy to ",
                    ]
                    .iter()
                    .any(|prefix| line.starts_with(prefix))
                {
                    body.notes.push(line.to_owned());
                }
                continue;
            };
            let (kind, content) = match line.as_bytes().first() {
                Some(b'+') => (Kind::Added, &line[1..]),
                Some(b'-') => (Kind::Removed, &line[1..]),
                Some(b' ') => (Kind::Context, &line[1..]),
                // A context line whose trailing space was stripped in transit.
                None => (Kind::Context, ""),
                _ => (Kind::Note, line.trim_start_matches(['\\', ' '])),
            };
            let (old, new) = match kind {
                Kind::Added => (None, Some(right)),
                Kind::Removed => (Some(left), None),
                Kind::Context => (Some(left), Some(right)),
                _ => (None, None),
            };
            let numbers = [old, new].map(|n| {
                n.map(|n| {
                    *n += 1;
                    *n - 1
                })
            });
            let index = body.push(kind, content, numbers[0], numbers[1]);
            let Some(language) = language else { continue };
            let range = body.lines[index].text.clone();
            let text = &body.text[range.start as usize..range.end as usize];
            if text.len() > 1000 || kind == Kind::Note {
                continue;
            }
            let start = body.spans.len() as u32;
            match kind {
                Kind::Removed => language.line(text, &mut open.0, &mut body.spans),
                Kind::Added => language.line(text, &mut open.1, &mut body.spans),
                _ => {
                    // Both files contain a context line, and each may read it differently.
                    if open.0 != open.1 {
                        language.line(text, &mut open.0, &mut Vec::new());
                        language.line(text, &mut open.1, &mut body.spans);
                    } else {
                        language.line(text, &mut open.1, &mut body.spans);
                        open.0 = open.1;
                    }
                }
            }
            body.lines[index].spans = start..body.spans.len() as u32;
        }
        if let (Some(old), Some(new)) = modes {
            body.notes
                .push(format!("File mode changed from {old} to {new}."));
        }
        body.mark_changed_words();
        body
    }

    fn push(&mut self, kind: Kind, content: &str, old: Option<u32>, new: Option<u32>) -> usize {
        let start = self.text.len();
        let mut cells = 0;
        let mut uniform = true;
        for (count, c) in content.chars().enumerate() {
            if count == LONGEST_LINE {
                self.notice
                    .get_or_insert_with(|| "Long lines are shortened to 4,096 characters.".into());
                break;
            }
            if c == '\t' {
                let width = 4 - cells % 4;
                self.text.extend(std::iter::repeat_n(' ', width as usize));
                cells += width;
            } else {
                self.text.push(c);
                uniform &= matches!(c, ' '..='~');
                cells += if c.is_ascii() { 1 } else { 2 };
            }
        }
        match kind {
            Kind::Added => self.additions += 1,
            Kind::Removed => self.deletions += 1,
            _ => {}
        }
        self.max_number = self.max_number.max(old.max(new).unwrap_or_default());
        self.lines.push(Line {
            text: start as u32..self.text.len() as u32,
            kind,
            old,
            new,
            cells,
            uniform,
            spans: 0..0,
            mark: 0..0,
        });
        self.lines.len() - 1
    }

    fn content(&self, line: &Line) -> &str {
        &self.text[line.text.start as usize..line.text.end as usize]
    }

    /// The removed lines directly followed by as many added lines, in order.
    fn replaced_runs(&self) -> impl Iterator<Item = (Range<usize>, Range<usize>)> + '_ {
        let mut i = 0;
        std::iter::from_fn(move || {
            while i < self.lines.len() {
                let run = |from: usize, kind| {
                    from + self.lines[from..]
                        .iter()
                        .take_while(|l| l.kind == kind)
                        .count()
                };
                let removed = i..run(i, Kind::Removed);
                let added = removed.end..run(removed.end, Kind::Added);
                i = added.end.max(i + 1);
                if !removed.is_empty() || !added.is_empty() {
                    return Some((removed, added));
                }
            }
            None
        })
    }

    fn mark_changed_words(&mut self) {
        let runs: Vec<_> = self
            .replaced_runs()
            .filter(|(removed, added)| removed.len() == added.len())
            .collect();
        for (removed, added) in runs {
            for (old, new) in removed.zip(added) {
                let marks = changed_middle(
                    self.content(&self.lines[old]),
                    self.content(&self.lines[new]),
                );
                if let Some((before, after)) = marks {
                    self.lines[old].mark = before;
                    self.lines[new].mark = after;
                }
            }
        }
    }

    pub fn is_empty(&self) -> bool {
        self.lines.is_empty() && self.notes.is_empty() && self.notice.is_none()
    }

    fn arrange(
        &mut self,
        split: bool,
        columns: u32,
        zoom: f32,
        mut measure: impl FnMut(&str) -> u32,
    ) {
        let (row_height, hunk) = (row_height(zoom), hunk_height(zoom));
        let mut rows = Vec::with_capacity(self.lines.len());
        if split {
            let mut covered = 0;
            for (removed, added) in self.replaced_runs() {
                for i in covered..removed.start {
                    rows.push(match self.lines[i].kind {
                        Kind::Hunk | Kind::Note => Row::Full(i as u32),
                        _ => Row::Pair(Some(i as u32), Some(i as u32)),
                    });
                }
                for k in 0..removed.len().max(added.len()) {
                    let side =
                        |range: &Range<usize>| (k < range.len()).then(|| (range.start + k) as u32);
                    rows.push(Row::Pair(side(&removed), side(&added)));
                }
                covered = added.end;
            }
            for i in covered..self.lines.len() {
                rows.push(match self.lines[i].kind {
                    Kind::Hunk | Kind::Note => Row::Full(i as u32),
                    _ => Row::Pair(Some(i as u32), Some(i as u32)),
                });
            }
        } else {
            rows.extend(
                self.lines
                    .iter()
                    .enumerate()
                    .map(|(i, line)| match line.kind {
                        Kind::Hunk | Kind::Note => Row::Full(i as u32),
                        _ => Row::One(i as u32),
                    }),
            );
        }
        let mut measured = 0;
        let mut wrapped = |index: u32| {
            let line = &self.lines[index as usize];
            if line.uniform {
                return wrapped_rows(self.content(line), columns);
            }
            if measured < MEASURED {
                measured += 1;
                return measure(self.content(line)).max(1);
            }
            line.cells.div_ceil(columns).max(1)
        };
        let mut tops = Vec::with_capacity(rows.len() + 1);
        let mut top = 0.0;
        for row in &rows {
            tops.push(top);
            top += match *row {
                Row::Full(i) if self.lines[i as usize].kind == Kind::Hunk => hunk,
                Row::Full(_) => row_height,
                Row::One(i) => row_height * wrapped(i) as f32,
                Row::Pair(old, new) => {
                    row_height * old.map_or(1, &mut wrapped).max(new.map_or(1, &mut wrapped)) as f32
                }
            };
        }
        tops.push(top);
        self.geometry = Some(Geometry {
            split,
            columns,
            zoom,
            rows,
            tops,
        });
    }

    pub fn show(&mut self, ui: &mut egui::Ui, split: bool) {
        for note in &self.notes {
            message(ui, note);
        }
        if !self.lines.is_empty() {
            self.show_lines(ui, split);
        }
        if let Some(notice) = &self.notice {
            message(ui, notice);
        }
    }

    fn show_lines(&mut self, ui: &mut egui::Ui, split: bool) {
        let z = zoom(ui.ctx());
        let font = egui::FontId::monospace(FONT * z);
        let cell = ui.fonts_mut(|fonts| fonts.glyph_width(&font, '0'));
        let digits = (1 + self.max_number.ilog10()).max(3);
        let width = ui.available_width();
        let number = (cell * digits as f32 + 18.0 * z).round();
        let sides = if split { 2.0 } else { 1.0 };
        let numbers = if split { number } else { number * 2.0 };
        // The sign sits between the numbers and the text.
        let lead = (cell + 16.0 * z).round();
        let room = width / sides - numbers - lead - 8.0 * z;
        // Half a cell of slack keeps the count of characters per row exact.
        let columns = ((room - cell * 0.5) / cell).floor().max(8.0) as u32;
        let wrap = (columns as f32 + 0.5) * cell;
        if self
            .geometry
            .as_ref()
            .is_none_or(|g| g.split != split || g.columns != columns || g.zoom != z)
        {
            let measure_font = font.clone();
            self.arrange(split, columns, z, |text| {
                let job =
                    LayoutJob::simple(text.to_owned(), measure_font.clone(), theme::title(), wrap);
                ui.fonts_mut(|fonts| fonts.layout_job(job)).rows.len() as u32
            });
        }
        let geometry = self.geometry.as_ref().expect("arranged above");
        let height = *geometry.tops.last().unwrap_or(&0.0);
        let (rect, _) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
        let visible = ui.clip_rect().intersect(rect);
        if !visible.is_positive() {
            return;
        }
        let first = geometry
            .tops
            .partition_point(|top| rect.top() + top <= visible.top())
            .saturating_sub(1);
        let end = geometry
            .tops
            .partition_point(|top| rect.top() + top < visible.bottom())
            .min(geometry.rows.len());
        let metrics = Metrics {
            font,
            z,
            row: row_height(z),
            lead,
            wrap,
        };
        let middle = rect.center().x.round();
        for index in first..end {
            let row = egui::Rect::from_min_max(
                egui::pos2(rect.left(), rect.top() + geometry.tops[index]),
                egui::pos2(rect.right(), rect.top() + geometry.tops[index + 1]),
            );
            match geometry.rows[index] {
                Row::Full(line) => {
                    self.full_row(ui, row, &self.lines[line as usize], numbers, z);
                }
                Row::One(line) => {
                    let line = &self.lines[line as usize];
                    let (fill, gutter) = fills(line.kind);
                    let painter = ui.painter();
                    painter.rect_filled(row, 0, fill);
                    let mut gutter_area = row;
                    gutter_area.set_width(numbers);
                    painter.rect_filled(gutter_area, 0, gutter);
                    for (value, column) in [(line.old, 1.0), (line.new, 2.0)] {
                        metrics.number(ui, row.left() + column * number, row.top(), value);
                    }
                    let mut code = row;
                    code.min.x = gutter_area.right();
                    self.code(ui, (index, false), code, line, &metrics);
                }
                Row::Pair(old, new) => {
                    for (line, left, right, salt) in [
                        (old, row.left(), middle, false),
                        (new, middle, row.right(), true),
                    ] {
                        let side = egui::Rect::from_min_max(
                            egui::pos2(left, row.top()),
                            egui::pos2(right, row.bottom()),
                        );
                        let Some(line) = line.map(|i| &self.lines[i as usize]) else {
                            ui.painter().rect_filled(side, 0, tints().empty);
                            continue;
                        };
                        let (fill, gutter) = fills(line.kind);
                        ui.painter().rect_filled(side, 0, fill);
                        let mut gutter_area = side;
                        gutter_area.set_width(number);
                        ui.painter().rect_filled(gutter_area, 0, gutter);
                        let value = if salt { line.new } else { line.old };
                        metrics.number(ui, gutter_area.right(), row.top(), value);
                        let mut code = side;
                        code.min.x = gutter_area.right();
                        self.code(ui, (index, salt), code, line, &metrics);
                    }
                    // Hunk headers span both sides, so the divider stops at them.
                    ui.painter().vline(
                        middle,
                        row.y_range(),
                        egui::Stroke::new(1.0, theme::edge()),
                    );
                }
            }
        }
    }

    fn full_row(&self, ui: &egui::Ui, row: egui::Rect, line: &Line, gutter: f32, z: f32) {
        let painter = ui.painter().with_clip_rect(row.intersect(ui.clip_rect()));
        let left = row.left() + gutter;
        let (fill, size) = if line.kind == Kind::Hunk {
            let mut numbers = row;
            numbers.set_width(gutter);
            painter.rect_filled(row, 0, tints().hunk);
            painter.rect_filled(numbers, 0, tints().hunk_number);
            (tints().hunk, FONT)
        } else {
            (theme::canvas(), FONT - 1.0)
        };
        if line.kind != Kind::Hunk {
            painter.rect_filled(row, 0, fill);
        }
        painter.text(
            egui::pos2(left + 10.0 * z, row.center().y),
            egui::Align2::LEFT_CENTER,
            self.content(line),
            egui::FontId::monospace(size * z),
            theme::subtle(),
        );
    }

    /// The sign and the selectable text of one line, inside `area`.
    fn code(
        &self,
        ui: &mut egui::Ui,
        salt: (usize, bool),
        area: egui::Rect,
        line: &Line,
        metrics: &Metrics,
    ) {
        let (sign, color) = match line.kind {
            Kind::Added => ("+", theme::live()),
            Kind::Removed => ("-", theme::red()),
            _ => ("", theme::subtle()),
        };
        if !sign.is_empty() {
            ui.painter().text(
                egui::pos2(
                    area.left() + 8.0 * metrics.z,
                    area.top() + metrics.row / 2.0,
                ),
                egui::Align2::LEFT_CENTER,
                sign,
                metrics.font.clone(),
                color,
            );
        }
        let text = self.content(line);
        if text.is_empty() {
            return;
        }
        let plain = TextFormat {
            font_id: metrics.font.clone(),
            color: theme::title(),
            line_height: Some(metrics.row),
            ..Default::default()
        };
        let word = match line.kind {
            Kind::Added => tints().added_word,
            Kind::Removed => tints().removed_word,
            _ => Color32::TRANSPARENT,
        };
        let mark = line.mark.start as usize..line.mark.end as usize;
        let mut job = LayoutJob {
            wrap: TextWrapping {
                max_width: metrics.wrap,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut append = |start: usize, end: usize, color: Color32| {
            for (from, to, marked) in [
                (start, end.min(mark.start), false),
                (start.max(mark.start), end.min(mark.end), true),
                (start.max(mark.end), end, false),
            ] {
                if from < to {
                    job.append(
                        &text[from..to],
                        0.0,
                        TextFormat {
                            color,
                            background: if marked { word } else { Color32::TRANSPARENT },
                            ..plain.clone()
                        },
                    );
                }
            }
        };
        let mut at = 0;
        for span in &self.spans[line.spans.start as usize..line.spans.end as usize] {
            let (start, end) = (span.start as usize, span.end as usize);
            append(at, start, theme::title());
            append(start, end, span.token.color());
            at = end;
        }
        append(at, text.len(), theme::title());
        let galley = ui.fonts_mut(|fonts| fonts.layout_job(job));
        let mut cell = ui.new_child(
            egui::UiBuilder::new()
                .id_salt(salt)
                .max_rect(egui::Rect::from_min_max(
                    egui::pos2(area.left() + metrics.lead, area.top()),
                    area.max,
                ))
                .layout(egui::Layout::top_down(egui::Align::Min)),
        );
        // An estimated height can be a row short; never draw over the next line.
        cell.shrink_clip_rect(area);
        cell.add(egui::Label::new(galley).selectable(true));
    }
}

/// How many rows text takes when a row holds at most `columns` characters, for text whose
/// characters are all one cell wide. A row ends where the text layout ends it: after its last
/// space, or else after a dash, or else after punctuation, or else where it is full.
fn wrapped_rows(text: &str, columns: u32) -> u32 {
    let columns = columns.max(1) as usize;
    let text = text.as_bytes();
    if text.len() <= columns {
        return 1;
    }
    let (mut space, mut dash, mut punctuation) = (None, None, None);
    let (mut start, mut rows) = (0, 1);
    for (index, &byte) in text.iter().enumerate() {
        if index + 1 - start > columns {
            start = space.or(dash).or(punctuation).unwrap_or(index - 1) + 1;
            rows += 1;
            for place in [&mut space, &mut dash, &mut punctuation] {
                *place = place.filter(|&at| at >= start);
            }
        }
        match byte {
            b' ' => space = Some(index),
            b'-' => dash = Some(index),
            _ if byte.is_ascii_punctuation() => punctuation = Some(index),
            _ => {}
        }
    }
    rows
}

struct Metrics {
    font: egui::FontId,
    /// The tab's zoom.
    z: f32,
    /// The height of one visual row.
    row: f32,
    /// From the numbers to the text.
    lead: f32,
    wrap: f32,
}

impl Metrics {
    fn number(&self, ui: &egui::Ui, right: f32, top: f32, value: Option<u32>) {
        if let Some(value) = value {
            ui.painter().text(
                egui::pos2(right - 9.0 * self.z, top + self.row / 2.0),
                egui::Align2::RIGHT_CENTER,
                value.to_string(),
                egui::FontId::monospace((FONT - 1.0) * self.z),
                tints().number,
            );
        }
    }
}

fn fills(kind: Kind) -> (Color32, Color32) {
    match kind {
        Kind::Added => (tints().added, tints().added_number),
        Kind::Removed => (tints().removed, tints().removed_number),
        _ => (theme::canvas(), theme::canvas()),
    }
}

/// A line of explanation where a file has no rows to show.
pub(super) fn message(ui: &mut egui::Ui, text: &str) {
    let z = zoom(ui.ctx());
    ui.allocate_ui_with_layout(
        egui::vec2(ui.available_width(), 34.0 * z),
        egui::Layout::centered_and_justified(egui::Direction::LeftToRight),
        |ui| {
            ui.label(
                egui::RichText::new(text)
                    .color(theme::subtle())
                    .size(12.0 * z),
            )
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body(text: &str) -> DiffBody {
        DiffBody::parse(
            Patch {
                text: text.into(),
                notice: None,
            },
            "sample.rs",
        )
    }

    #[test]
    fn hunk_numbers_follow_context_additions_deletions_and_multiple_hunks() {
        let body = body(
            "diff --git a/a b/a\n--- a/a\n+++ b/a\n@@ -5,2 +8,2 @@ fn sample()\n context\n---content\n+++content\n\\ No newline at end of file\n@@ -0,0 +22 @@\n+last\n",
        );
        let rows: Vec<_> = body
            .lines
            .iter()
            .map(|line| (line.kind, line.old, line.new))
            .collect();
        assert_eq!(
            rows,
            vec![
                (Kind::Hunk, None, None),
                (Kind::Context, Some(5), Some(8)),
                (Kind::Removed, Some(6), None),
                (Kind::Added, None, Some(9)),
                (Kind::Note, None, None),
                (Kind::Hunk, None, None),
                (Kind::Added, None, Some(22))
            ]
        );
        assert_eq!(body.content(&body.lines[2]), "--content");
        assert_eq!(body.content(&body.lines[4]), "No newline at end of file");
        assert_eq!((body.additions, body.deletions), (2, 1));
    }

    #[test]
    fn file_headers_become_notes_instead_of_rows() {
        let renamed =
            body("diff --git a/old b/new\nsimilarity index 100%\nrename from old\nrename to new\n");
        assert!(renamed.is_empty());
        let binary = body(
            "diff --git a/i.png b/i.png\nnew file mode 100644\nindex 000..111\nBinary files /dev/null and b/i.png differ\n",
        );
        assert_eq!(binary.notes, ["Binary file not shown."]);
        let mode = body("diff --git a/run b/run\nold mode 100644\nnew mode 100755\n");
        assert_eq!(mode.notes, ["File mode changed from 100644 to 100755."]);
    }

    #[test]
    fn a_replaced_line_marks_only_the_part_that_changed() {
        let body = body(
            "@@ -1,3 +1,3 @@\n-    let total = count(items);\n-fn a() {}\n+    let total = count_all(items);\n+struct B;\n context\n",
        );
        let marked = |index: usize| {
            let line = &body.lines[index];
            &body.content(line)[line.mark.start as usize..line.mark.end as usize]
        };
        assert_eq!(marked(1), "");
        assert_eq!(marked(3), "_all");
        // The second pair shares nothing, so neither line is marked.
        assert_eq!((marked(2), marked(4)), ("", ""));
    }

    #[test]
    fn tabs_expand_to_the_next_stop() {
        let body = body("@@ -0,0 +1 @@\n+\ta\tbc\n");
        assert_eq!(body.content(&body.lines[1]), "    a   bc");
    }

    #[test]
    fn split_rows_pair_replaced_lines_and_leave_gaps_for_the_rest() {
        let mut body = body(
            "@@ -1,4 +1,5 @@\n same\n-old one\n-old two\n+new one\n+new two\n+new three\n same\n-gone\n",
        );
        body.arrange(true, 80, 1.0, |_| 1);
        assert_eq!(
            body.geometry.as_ref().unwrap().rows,
            [
                Row::Full(0),
                Row::Pair(Some(1), Some(1)),
                Row::Pair(Some(2), Some(4)),
                Row::Pair(Some(3), Some(5)),
                Row::Pair(None, Some(6)),
                Row::Pair(Some(7), Some(7)),
                Row::Pair(Some(8), None),
            ]
        );
    }

    #[test]
    fn row_heights_match_how_the_text_wraps() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let mut lines = vec![
            "short".to_owned(),
            "let value = compute(first_argument, second_argument); ".repeat(9),
            format!("        {}", "unbroken".repeat(40)),
            format!(
                "see https://example.invalid/{} for more",
                "a/b-c.d".repeat(30)
            ),
            format!("{}   ", "trailing spaces after words ".repeat(7)),
            "-".repeat(300),
            "x ".repeat(200),
        ];
        // Words, gaps and punctuation of every length, so that rows end in every kind of place.
        let mut seed = 7_u32;
        let mut next = |below: u32| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 16) % below
        };
        for _ in 0..60 {
            let mut line = " ".repeat(next(12) as usize);
            for _ in 0..next(40) + 1 {
                line.push_str(&"w".repeat(next(30) as usize + 1));
                line.push_str(["", " ", "  ", "-", ".", "::", ", ", "(", ") "][next(9) as usize]);
            }
            lines.push(line);
        }
        let patch: String = lines.iter().map(|line| format!("+{line}\n")).collect();
        let mut body = body(&format!("@@ -0,0 +1,{} @@\n{patch}", lines.len()));
        // Every size the tab can be drawn at wraps where the text layout does.
        for (zoom, width) in [
            (1.0, 260.0),
            (1.0, 415.0),
            (1.0, 733.0),
            (1.0, 1280.0),
            (0.6, 415.0),
            (0.85, 733.0),
            (1.15, 733.0),
            (1.5, 1280.0),
        ] {
            for split in [false, true] {
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(width, 60_000.0),
                        )),
                        ..Default::default()
                    },
                    |ui| {
                        let ctx = ui.ctx().clone();
                        crate::settings::view::with_changes_scale(&ctx, zoom, || {
                            body.show(ui, split);
                        });
                        let geometry = body.geometry.as_ref().unwrap();
                        let font = egui::FontId::monospace(FONT * zoom);
                        let cell = ui.fonts_mut(|f| f.glyph_width(&font, '0'));
                        for (index, line) in lines.iter().enumerate() {
                            let job = LayoutJob::simple(
                                line.clone(),
                                font.clone(),
                                theme::title(),
                                (geometry.columns as f32 + 0.5) * cell,
                            );
                            let laid_out = ui.fonts_mut(|f| f.layout_job(job)).rows.len();
                            // Row 0 is the hunk header.
                            let height = geometry.tops[index + 2] - geometry.tops[index + 1];
                            assert_eq!(
                                height,
                                row_height(zoom) * laid_out as f32,
                                "zoom {zoom}, width {width}, split {split}, {} columns, line {line:?}",
                                geometry.columns
                            );
                        }
                    },
                );
                output.textures_delta.clear();
            }
        }
    }
}
