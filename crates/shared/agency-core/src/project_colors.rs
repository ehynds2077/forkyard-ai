use crate::{Project, ProjectId};
use std::collections::BTreeMap;

/// Opaque sRGB badge colors shared by the desktop and companion snapshots.
pub fn project_colors(projects: &[Project]) -> BTreeMap<ProjectId, [u8; 3]> {
    const PALETTE: [[u8; 3]; 8] = [
        [144, 191, 255], // Blue
        [118, 218, 196], // Teal
        [241, 210, 128], // Gold
        [193, 171, 255], // Violet
        [255, 168, 154], // Coral
        [185, 217, 128], // Lime
        [239, 168, 217], // Pink
        [134, 218, 238], // Cyan
    ];
    let mut colors = BTreeMap::new();
    // Resolve collisions across the full workspace, including inactive projects.
    // Names, session order, search, and status filters never affect the colors.
    for project in projects {
        let preferred = (project.id.as_u128() % PALETTE.len() as u128) as usize;
        let color = (0..)
            .map(|offset| {
                if offset < PALETTE.len() {
                    PALETTE[(preferred + offset) % PALETTE.len()]
                } else {
                    additional_color(offset)
                }
            })
            .find(|color| !colors.values().any(|existing| existing == color))
            .expect("An unused project color");
        colors.insert(project.id, color);
    }
    colors
}

fn additional_color(offset: usize) -> [u8; 3] {
    // Preserve the desktop's existing linear HSV colors, then encode as sRGB.
    let hue = (offset as f32 * 0.618_034).fract() * 6.0;
    let fraction = hue.fract();
    let saturation = 0.45;
    let value = 0.95;
    let low = value * (1.0 - saturation);
    let falling = value * (1.0 - fraction * saturation);
    let rising = value * (1.0 - (1.0 - fraction) * saturation);
    let rgb = match hue.floor() as usize % 6 {
        0 => [value, rising, low],
        1 => [falling, value, low],
        2 => [low, value, rising],
        3 => [low, falling, value],
        4 => [rising, low, value],
        _ => [value, low, falling],
    };
    // All channels are above the linear segment of the sRGB transfer curve.
    rgb.map(|channel| (269.025 * channel.powf(1.0 / 2.4) - 14.025 + 0.5) as u8)
}
