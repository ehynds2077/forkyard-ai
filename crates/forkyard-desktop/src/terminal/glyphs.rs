//! Box-drawing and block-element characters drawn as geometry, as dedicated
//! terminals do. Font glyphs for these stop short of the cell edges whenever
//! the line height exceeds the font's own, which breaks borders into dashes and
//! leaves seams through block art such as Claude Code's logo.
use eframe::egui::{Color32, Pos2, Rect, Shape, Stroke, pos2, vec2};

/// Arm weights, as `[up, right, down, left]`.
type Arms = [u8; 4];
const NONE: u8 = 0;
const LIGHT: u8 = 1;
const HEAVY: u8 = 2;
const DOUBLE: u8 = 3;

/// Appends shapes for `c` filling `cell`, or returns false so the caller uses
/// the font.
pub fn paint(shapes: &mut Vec<Shape>, c: char, cell: Rect, color: Color32) -> bool {
    match c as u32 {
        0x2580..=0x259F => {
            block(shapes, c as u32, cell, color);
            true
        }
        0x2500..=0x257F => box_drawing(shapes, c as u32, cell, color),
        _ => false,
    }
}

fn light_width(cell: Rect) -> f32 {
    (cell.width() / 8.0).round().max(1.0)
}

fn fill(shapes: &mut Vec<Shape>, rect: Rect, color: Color32) {
    shapes.push(Shape::rect_filled(rect, 0.0, color));
}

fn block(shapes: &mut Vec<Shape>, code: u32, cell: Rect, color: Color32) {
    let (x0, y0, w, h) = (cell.left(), cell.top(), cell.width(), cell.height());
    let part = |left: f32, top: f32, right: f32, bottom: f32| {
        Rect::from_min_max(
            pos2(x0 + w * left, y0 + h * top),
            pos2(x0 + w * right, y0 + h * bottom),
        )
    };
    let eighth = |n: u32| n as f32 / 8.0;
    match code {
        0x2580 => fill(shapes, part(0.0, 0.0, 1.0, 0.5), color),
        // Lower one eighth through full block.
        0x2581..=0x2588 => fill(
            shapes,
            part(0.0, 1.0 - eighth(code - 0x2580), 1.0, 1.0),
            color,
        ),
        // Left seven eighths through left one eighth.
        0x2589..=0x258F => fill(shapes, part(0.0, 0.0, eighth(0x2590 - code), 1.0), color),
        0x2590 => fill(shapes, part(0.5, 0.0, 1.0, 1.0), color),
        0x2591..=0x2593 => fill(
            shapes,
            cell,
            color.gamma_multiply((code - 0x2590) as f32 * 0.25),
        ),
        0x2594 => fill(shapes, part(0.0, 0.0, 1.0, eighth(1)), color),
        0x2595 => fill(shapes, part(1.0 - eighth(1), 0.0, 1.0, 1.0), color),
        _ => {
            // Quadrants: upper left, upper right, lower left, lower right.
            const QUADRANTS: [u8; 10] = [
                0b0100, 0b1000, 0b0001, 0b1101, 0b1001, 0b0111, 0b1011, 0b0010, 0b0110, 0b1110,
            ];
            let bits = QUADRANTS[(code - 0x2596) as usize];
            for (bit, [left, top]) in [[0.0, 0.0], [0.5, 0.0], [0.0, 0.5], [0.5, 0.5]]
                .into_iter()
                .enumerate()
            {
                if bits & (1 << bit) != 0 {
                    fill(shapes, part(left, top, left + 0.5, top + 0.5), color);
                }
            }
        }
    }
}

fn box_drawing(shapes: &mut Vec<Shape>, code: u32, cell: Rect, color: Color32) -> bool {
    match code {
        0x2504..=0x250B | 0x254C..=0x254F => {
            let (index, dashes) = match code {
                0x2504..=0x2507 => (code - 0x2504, 3),
                0x2508..=0x250B => (code - 0x2508, 4),
                _ => (code - 0x254C, 2),
            };
            let vertical = index >= 2;
            let weight = if index % 2 == 0 { LIGHT } else { HEAVY };
            dashed(shapes, cell, color, vertical, weight, dashes);
            true
        }
        0x256D..=0x2570 => {
            // Rounded corners: ╭ ╮ ╯ ╰ as (horizontal direction, vertical direction).
            let (sx, sy) =
                [(1.0, 1.0), (-1.0, 1.0), (-1.0, -1.0), (1.0, -1.0)][(code - 0x256D) as usize];
            arc(shapes, cell, color, sx, sy);
            true
        }
        0x2571..=0x2573 => {
            let stroke = Stroke::new(light_width(cell), color);
            if code != 0x2572 {
                shapes.push(Shape::line_segment(
                    [cell.left_bottom(), cell.right_top()],
                    stroke,
                ));
            }
            if code != 0x2571 {
                shapes.push(Shape::line_segment(
                    [cell.left_top(), cell.right_bottom()],
                    stroke,
                ));
            }
            true
        }
        _ => match arms(code) {
            Some(arms) => {
                lines(shapes, cell, color, arms);
                true
            }
            None => false,
        },
    }
}

fn arms(code: u32) -> Option<Arms> {
    // Each entry is "up right down left" in the order the Unicode block lists them.
    const TABLE: &[(u32, &str)] = &[
        (0x2500, "0101 0202 1010 2020"),
        (
            0x250C,
            "0110 0210 0120 0220 0011 0012 0021 0022 1100 1200 2100 2200 1001 1002 2001 2002",
        ),
        (
            0x251C,
            "1110 1210 2110 1120 2120 2210 1220 2220 1011 1012 2011 1021 2021 2012 1022 2022",
        ),
        (
            0x252C,
            "0111 0112 0211 0212 0121 0122 0221 0222 1101 1102 1201 1202 2101 2102 2201 2202",
        ),
        (
            0x253C,
            "1111 1112 1211 1212 2111 1121 2121 2112 2211 1122 1221 2212 1222 2122 2221 2222",
        ),
        (
            0x2550,
            "0303 3030 0310 0130 0330 0013 0031 0033 1300 3100 3300 1003 3001 3003",
        ),
        (
            0x255E,
            "1310 3130 3330 1013 3031 3033 0313 0131 0333 1303 3101 3303 1313 3131 3333",
        ),
        (
            0x2574,
            "0001 1000 0100 0010 0002 2000 0200 0020 0201 1020 0102 2010",
        ),
    ];
    TABLE.iter().find_map(|(start, entries)| {
        let entry = entries.split(' ').nth(code.checked_sub(*start)? as usize)?;
        let mut arms = [NONE; 4];
        for (arm, digit) in arms.iter_mut().zip(entry.bytes()) {
            *arm = digit - b'0';
        }
        Some(arms)
    })
}

fn lines(shapes: &mut Vec<Shape>, cell: Rect, color: Color32, arms: Arms) {
    let light = light_width(cell);
    let center = cell.center();
    let gap = light.max(cell.width() / 6.0).round();
    // Arms meet at the center; extend each by half the widest crossing arm so
    // corners close without notches.
    let widest = |arms: [u8; 2]| {
        arms.iter()
            .map(|&w| match w {
                HEAVY => light,
                DOUBLE => gap + light / 2.0,
                LIGHT => light / 2.0,
                _ => 0.0,
            })
            .fold(0.0, f32::max)
    };
    let vertical_overlap = widest([arms[1], arms[3]]);
    let horizontal_overlap = widest([arms[0], arms[2]]);
    for (index, weight) in arms.into_iter().enumerate() {
        if weight == NONE {
            continue;
        }
        let thickness = if weight == HEAVY { light * 2.0 } else { light };
        let offsets: &[f32] = if weight == DOUBLE {
            &[-gap, gap]
        } else {
            &[0.0]
        };
        for &offset in offsets {
            let rect = match index {
                0 | 2 => {
                    let x = center.x + offset - thickness / 2.0;
                    let (top, bottom) = if index == 0 {
                        (cell.top(), center.y + vertical_overlap)
                    } else {
                        (center.y - vertical_overlap, cell.bottom())
                    };
                    Rect::from_min_max(pos2(x, top), pos2(x + thickness, bottom))
                }
                _ => {
                    let y = center.y + offset - thickness / 2.0;
                    let (left, right) = if index == 3 {
                        (cell.left(), center.x + horizontal_overlap)
                    } else {
                        (center.x - horizontal_overlap, cell.right())
                    };
                    Rect::from_min_max(pos2(left, y), pos2(right, y + thickness))
                }
            };
            fill(shapes, rect, color);
        }
    }
}

fn dashed(
    shapes: &mut Vec<Shape>,
    cell: Rect,
    color: Color32,
    vertical: bool,
    weight: u8,
    dashes: u32,
) {
    let thickness = light_width(cell) * if weight == HEAVY { 2.0 } else { 1.0 };
    let center = cell.center();
    let length = if vertical {
        cell.height()
    } else {
        cell.width()
    };
    let step = length / dashes as f32;
    for n in 0..dashes {
        let start = n as f32 * step + step * 0.2;
        let end = start + step * 0.6;
        let rect = if vertical {
            Rect::from_min_max(
                pos2(center.x - thickness / 2.0, cell.top() + start),
                pos2(center.x + thickness / 2.0, cell.top() + end),
            )
        } else {
            Rect::from_min_max(
                pos2(cell.left() + start, center.y - thickness / 2.0),
                pos2(cell.left() + end, center.y + thickness / 2.0),
            )
        };
        fill(shapes, rect, color);
    }
}

/// A quarter circle joining the cell's horizontal edge in direction `sx` to its
/// vertical edge in direction `sy`, then straight lines to the cell edges.
fn arc(shapes: &mut Vec<Shape>, cell: Rect, color: Color32, sx: f32, sy: f32) {
    let width = light_width(cell);
    let stroke = Stroke::new(width, color);
    let center = cell.center();
    let radius = (cell.width() / 2.0).min(cell.height() / 2.0);
    let pivot = center + vec2(sx * radius, sy * radius);
    let mut points: Vec<Pos2> = (0..=12)
        .map(|n| {
            let angle = n as f32 / 12.0 * std::f32::consts::FRAC_PI_2;
            pivot - vec2(sx * radius * angle.cos(), sy * radius * angle.sin())
        })
        .collect();
    // Continue straight to the vertical cell edge, and to the horizontal one
    // when the cell is wider than the arc.
    let vertical_end = pos2(center.x, if sy > 0.0 { cell.bottom() } else { cell.top() });
    let horizontal_end = pos2(if sx > 0.0 { cell.right() } else { cell.left() }, center.y);
    points.insert(0, vertical_end);
    if points
        .last()
        .is_some_and(|last| last.distance(horizontal_end) > 0.01)
    {
        points.push(horizontal_end);
    }
    shapes.push(Shape::line(points, stroke));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_box_and_block_character_is_drawn() {
        let cell = Rect::from_min_size(pos2(0.0, 0.0), vec2(8.0, 18.0));
        for code in 0x2500..=0x259F {
            let mut shapes = Vec::new();
            let c = char::from_u32(code).unwrap();
            assert!(
                paint(&mut shapes, c, cell, Color32::WHITE),
                "{c} U+{code:04X}"
            );
            assert!(!shapes.is_empty(), "{c} U+{code:04X}");
        }
        assert!(!paint(&mut Vec::new(), 'a', cell, Color32::WHITE));
    }

    #[test]
    fn box_arms_follow_the_unicode_names() {
        assert_eq!(arms(0x2500), Some([NONE, LIGHT, NONE, LIGHT])); // ─
        assert_eq!(arms(0x2502), Some([LIGHT, NONE, LIGHT, NONE])); // │
        assert_eq!(arms(0x250C), Some([NONE, LIGHT, LIGHT, NONE])); // ┌
        assert_eq!(arms(0x2518), Some([LIGHT, NONE, NONE, LIGHT])); // ┘
        assert_eq!(arms(0x253C), Some([LIGHT; 4])); // ┼
        assert_eq!(arms(0x254B), Some([HEAVY; 4])); // ╋
        assert_eq!(arms(0x2554), Some([NONE, DOUBLE, DOUBLE, NONE])); // ╔
        assert_eq!(arms(0x256C), Some([DOUBLE; 4])); // ╬
        assert_eq!(arms(0x257F), Some([HEAVY, NONE, LIGHT, NONE])); // ╿
    }

    #[test]
    fn full_block_fills_the_whole_cell() {
        let cell = Rect::from_min_size(pos2(3.0, 5.0), vec2(8.0, 18.0));
        let mut shapes = Vec::new();
        paint(&mut shapes, '█', cell, Color32::WHITE);
        let Shape::Rect(rect) = &shapes[0] else {
            panic!()
        };
        assert_eq!(rect.rect, cell);
    }
}
