//! Markdown for instructions an agent reads exactly as written: `highlight`
//! colours the source for an editor, and `render` lays it out for reading.
//! Both cover the Markdown these texts use, not the whole language.
use crate::shared::theme;
use eframe::egui::{
    self, Color32, FontId,
    epaint::text::VariationCoords,
    text::{LayoutJob, TextFormat},
};

const SIZE: f32 = 14.0;

#[derive(Clone, Copy, PartialEq)]
enum Style {
    Body,
    Heading,
    Marker,
    Bold,
    Code,
}

impl Style {
    fn format(self, scale: f32) -> TextFormat {
        self.sized(SIZE * scale)
    }

    fn sized(self, size: f32) -> TextFormat {
        let (color, weight): (Color32, f32) = match self {
            Self::Body => (theme::title().gamma_multiply(0.88), 400.0),
            Self::Heading => (theme::title(), 700.0),
            Self::Marker => (theme::accent(), 600.0),
            Self::Bold => (theme::title(), 700.0),
            Self::Code => (theme::live(), 400.0),
        };
        TextFormat {
            font_id: if self == Self::Code {
                FontId::monospace(size - 1.5)
            } else {
                FontId::proportional(size)
            },
            color,
            // Fonts without a weight axis ignore this; the color still differs.
            coords: VariationCoords::new([(b"wght", weight)]),
            line_height: Some(size + 6.0),
            ..Default::default()
        }
    }
}

/// Lay out `text` with its Markdown syntax coloured. Every character is kept,
/// so the result can back a text editor.
/// `scale` is the size Settings is drawn at.
pub(super) fn highlight(text: &str, wrap_width: f32, scale: f32) -> LayoutJob {
    let mut job = LayoutJob::default();
    job.wrap.max_width = wrap_width;
    for (style, part) in spans(text) {
        job.append(part, 0.0, style.format(scale));
    }
    if text.is_empty() {
        // An empty job has no row, which would collapse the cursor.
        job.append("", 0.0, Style::Body.format(scale));
    }
    job
}

#[derive(Debug, PartialEq)]
enum Block {
    Heading(usize, String),
    Paragraph(String),
    /// A list item: how far it is indented, its bullet or number, its text.
    Item(usize, String, String),
    Code(String),
}

/// Lines that follow a paragraph or list item without a blank line join it.
fn blocks(text: &str) -> Vec<Block> {
    let mut blocks = Vec::new();
    let mut fenced = false;
    let mut open = false;
    for line in text.lines() {
        let content = line.trim_start();
        let indent = line.len() - content.len();
        if content.starts_with("```") {
            fenced = !fenced;
            open = false;
            if fenced {
                blocks.push(Block::Code(String::new()));
            }
        } else if fenced {
            if let Some(Block::Code(code)) = blocks.last_mut() {
                if !code.is_empty() {
                    code.push('\n');
                }
                code.push_str(line);
            }
        } else if content.is_empty() {
            open = false;
        } else if is_heading(content) {
            let title = content.trim_start_matches('#');
            blocks.push(Block::Heading(
                content.len() - title.len(),
                title.trim().into(),
            ));
            open = false;
        } else if list_marker(content) > 0 {
            let (marker, item) = content.split_at(list_marker(content));
            let marker = match marker.trim() {
                "-" | "*" | "+" => "•",
                ">" => "",
                number => number,
            };
            blocks.push(Block::Item(indent, marker.into(), item.trim().into()));
            open = true;
        } else {
            match blocks.last_mut() {
                Some(Block::Paragraph(text) | Block::Item(_, _, text)) if open => {
                    text.push(' ');
                    text.push_str(content.trim_end());
                }
                _ => blocks.push(Block::Paragraph(content.trim_end().into())),
            }
            open = true;
        }
    }
    blocks
}

/// Inline Markdown without its `**` and backticks.
fn rendered(text: &str, size: f32, base: Style, wrap_width: f32) -> LayoutJob {
    let mut job = LayoutJob::default();
    job.wrap.max_width = wrap_width;
    let mut spans = Vec::new();
    inline(text, &mut spans);
    for (style, part) in spans {
        let (style, part) = match style {
            Style::Bold => (Style::Bold, part.trim_matches('*')),
            Style::Code => (Style::Code, part.trim_matches('`')),
            _ => (base, part),
        };
        job.append(part, 0.0, style.sized(size));
    }
    job
}

/// Show `text` as a formatted page.
pub(super) fn render(ui: &mut egui::Ui, text: &str) {
    let z = crate::settings::view::settings_scale(ui.ctx());
    let label = |ui: &mut egui::Ui, text: &str, size: f32, base: Style| {
        let job = rendered(text, size, base, ui.available_width());
        ui.add(egui::Label::new(job).wrap().selectable(true));
    };
    ui.spacing_mut().item_spacing.y = 0.0;
    let mut in_list = false;
    for (at, block) in blocks(text).into_iter().enumerate() {
        // A list is set apart from the text after it, like a paragraph.
        let item = matches!(block, Block::Item(..));
        if in_list && !item {
            ui.add_space(4.0);
        }
        in_list = item;
        match block {
            Block::Heading(level, title) => {
                if at > 0 {
                    ui.add_space(8.0);
                }
                let size = z * match level {
                    1 => 19.0,
                    2 => 16.0,
                    _ => SIZE,
                };
                label(ui, &title, size, Style::Heading);
                ui.add_space(6.0);
            }
            Block::Paragraph(text) => {
                label(ui, &text, SIZE * z, Style::Body);
                ui.add_space(8.0);
            }
            Block::Item(indent, marker, text) => {
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    ui.add_space(2.0 + indent as f32 * 6.0);
                    if !marker.is_empty() {
                        ui.label(
                            egui::RichText::new(marker)
                                .size(SIZE * z)
                                .color(theme::accent()),
                        );
                    }
                    label(ui, &text, SIZE * z, Style::Body);
                });
                ui.add_space(5.0);
            }
            Block::Code(code) => {
                egui::Frame::new()
                    .fill(theme::surface())
                    .corner_radius(6)
                    .inner_margin(egui::Margin::symmetric(10, 8))
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        let mut job = LayoutJob::default();
                        job.wrap.max_width = ui.available_width();
                        job.append(&code, 0.0, Style::Code.format(z));
                        ui.add(egui::Label::new(job).wrap().selectable(true));
                    });
                ui.add_space(8.0);
            }
        }
    }
}

fn spans(text: &str) -> Vec<(Style, &str)> {
    let mut spans = Vec::new();
    let mut fenced = false;
    for line in text.split_inclusive('\n') {
        let content = line.trim_start();
        let indent = line.len() - content.len();
        if content.starts_with("```") {
            fenced = !fenced;
            spans.push((Style::Code, line));
        } else if fenced {
            spans.push((Style::Code, line));
        } else if is_heading(content) {
            spans.push((Style::Heading, line));
        } else {
            let marker = indent + list_marker(content);
            if marker > 0 {
                spans.push((Style::Marker, &line[..marker]));
            }
            inline(&line[marker..], &mut spans);
        }
    }
    spans
}

fn is_heading(line: &str) -> bool {
    let rest = line.trim_start_matches('#');
    (1..=6).contains(&(line.len() - rest.len())) && rest.starts_with(' ')
}

/// The length of a leading `- `, `* `, `+ `, `> ` or `1. `.
fn list_marker(line: &str) -> usize {
    let digits = line.bytes().take_while(u8::is_ascii_digit).count();
    let marker = if digits > 0 { digits + 1 } else { 1 };
    let Some((head, rest)) = line.split_at_checked(marker) else {
        return 0;
    };
    let known = if digits > 0 {
        head.ends_with(['.', ')'])
    } else {
        matches!(head, "-" | "*" | "+" | ">")
    };
    if known && rest.starts_with(' ') {
        marker + 1
    } else {
        0
    }
}

fn inline<'a>(mut text: &'a str, spans: &mut Vec<(Style, &'a str)>) {
    while !text.is_empty() {
        let next = [("`", Style::Code), ("**", Style::Bold)]
            .into_iter()
            .filter_map(|(mark, style)| {
                let start = text.find(mark)?;
                let inner = start + mark.len();
                let length = text[inner..].find(mark).filter(|length| *length > 0)?;
                Some((start, inner + length + mark.len(), style))
            })
            .min_by_key(|(start, ..)| *start);
        let Some((start, end, style)) = next else {
            spans.push((Style::Body, text));
            return;
        };
        if start > 0 {
            spans.push((Style::Body, &text[..start]));
        }
        spans.push((style, &text[start..end]));
        text = &text[end..];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn highlighting_styles_syntax_and_keeps_every_character() {
        use Style::*;
        for (text, expected) in [
            ("", vec![]),
            ("## Title\n", vec![(Heading, "## Title\n")]),
            ("#hash", vec![(Body, "#hash")]),
            (
                "- Run `cargo test` **first**.",
                vec![
                    (Marker, "- "),
                    (Body, "Run "),
                    (Code, "`cargo test`"),
                    (Body, " "),
                    (Bold, "**first**"),
                    (Body, "."),
                ],
            ),
            ("  12. Café", vec![(Marker, "  12. "), (Body, "Café")]),
            (
                "```\n# not a title\n```\ndone",
                vec![
                    (Code, "```\n"),
                    (Code, "# not a title\n"),
                    (Code, "```\n"),
                    (Body, "done"),
                ],
            ),
            // Unfinished syntax while typing stays plain.
            ("é `open", vec![(Body, "é `open")]),
            ("-", vec![(Body, "-")]),
            ("**** é", vec![(Body, "**** é")]),
        ] {
            let spans = spans(text);
            assert!(spans == expected, "{text:?}");
            assert_eq!(highlight(text, 400.0, 1.0).text, text);
        }
    }

    #[test]
    fn rendering_joins_wrapped_lines_and_drops_the_syntax() {
        use Block::*;
        let text = "# Title\nFirst line.\nSecond line.\n\n1. **One**\n   more\n- Two\n  - Nested\n\n```\n- code\n  kept\n```\n> Quote\nAfter";
        assert_eq!(
            blocks(text),
            vec![
                Heading(1, "Title".into()),
                Paragraph("First line. Second line.".into()),
                Item(0, "1.".into(), "**One** more".into()),
                Item(0, "•".into(), "Two".into()),
                Item(2, "•".into(), "Nested".into()),
                Code("- code\n  kept".into()),
                Item(0, "".into(), "Quote After".into()),
            ]
        );
        assert_eq!(
            rendered("Run `cargo test` **first**.", SIZE, Style::Body, 400.0).text,
            "Run cargo test first."
        );
    }
}
