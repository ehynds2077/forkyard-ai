//! Forkyard's colours. There is one set for each shift; widgets ask for a
//! colour by what it is for and get the one for the shift that is on.
use eframe::egui::Color32;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};

/// The app's two looks: graphite at night, warm paper by day.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Shift {
    #[default]
    Night,
    Day,
}

impl Shift {
    pub const ALL: [Self; 2] = [Self::Night, Self::Day];

    pub fn label(self) -> &'static str {
        match self {
            Self::Night => "Night shift",
            Self::Day => "Day shift",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::Night => "Graphite, for a dim room",
            Self::Day => "Warm paper, for a bright one",
        }
    }

    pub fn palette(self) -> &'static Palette {
        match self {
            Self::Night => &NIGHT,
            Self::Day => &DAY,
        }
    }
}

pub struct Palette {
    /// Behind the dashboard and every session.
    pub canvas: Color32,
    pub sidebar: Color32,
    /// Cards, fields and windows that sit on the canvas.
    pub surface: Color32,
    /// Menus and buttons at rest.
    pub raised: Color32,
    /// Behind code, file lists and anything set into the canvas.
    pub inset: Color32,
    /// What you wrote, in a conversation.
    pub chat: Color32,
    pub hover: Color32,
    /// The lightest rule, between rows of one list.
    pub fine: Color32,
    /// Borders and dividers.
    pub edge: Color32,
    /// Headings, names and whatever is selected or under the pointer.
    pub title: Color32,
    pub body: Color32,
    /// Secondary text.
    pub subtle: Color32,
    /// Labels, counts and times.
    pub dim: Color32,
    /// Separators in text, and placeholders.
    pub faint: Color32,
    /// Selected text and links.
    pub accent: Color32,
    /// Behind what is selected.
    pub select: Color32,
    /// The safety yellow of buttons that do the main thing.
    pub yellow: Color32,
    /// Text on the yellow.
    pub ink: Color32,
    /// An agent is working.
    pub live: Color32,
    /// An agent is waiting for you.
    pub wait: Color32,
    /// A stopped agent whose last turn you've read.
    pub lounge: Color32,
    pub red: Color32,
    /// A stopped session with something new for you.
    pub orange: Color32,
    pub violet: Color32,
    /// Behind an agent's figure, which is drawn for a dark background.
    pub tile: Color32,
}

const fn hex(value: u32) -> Color32 {
    Color32::from_rgb((value >> 16) as u8, (value >> 8) as u8, value as u8)
}

pub const NIGHT: Palette = Palette {
    canvas: hex(0x121417),
    sidebar: hex(0x1b1e22),
    surface: hex(0x1b1f24),
    raised: hex(0x24292f),
    inset: hex(0x181b20),
    chat: hex(0x252b34),
    hover: hex(0x282d34),
    fine: hex(0x262a30),
    edge: hex(0x343941),
    title: hex(0xf5f6f3),
    body: hex(0xe0e3e6),
    subtle: hex(0xa0a9b5),
    dim: hex(0x89939e),
    faint: hex(0x59616d),
    accent: hex(0xffd156),
    select: hex(0x39332a),
    yellow: hex(0xffcb45),
    ink: hex(0x1a1b1e),
    live: hex(0x66dab2),
    wait: hex(0xffca50),
    lounge: hex(0x69afff),
    red: hex(0xff8c83),
    orange: hex(0xf7965a),
    violet: hex(0xbea8ff),
    tile: Color32::TRANSPARENT,
};

pub const DAY: Palette = Palette {
    canvas: hex(0xf7f6f0),
    sidebar: hex(0xeae9e1),
    surface: hex(0xffffff),
    raised: hex(0xf1f0e9),
    inset: hex(0xf1f2ed),
    chat: hex(0xe8eae7),
    hover: hex(0xe2e1d6),
    fine: hex(0xe2e1d6),
    edge: hex(0xd2d2c7),
    title: hex(0x181b1e),
    body: hex(0x31383b),
    subtle: hex(0x565f66),
    dim: hex(0x626b6e),
    faint: hex(0xa2a8a6),
    accent: hex(0x805717),
    select: hex(0xffdf84),
    yellow: hex(0xffc634),
    ink: hex(0x16191b),
    live: hex(0x147254),
    wait: hex(0x986100),
    lounge: hex(0x1b63be),
    red: hex(0xbd443b),
    orange: hex(0xb4551f),
    violet: hex(0x6a4fc0),
    tile: hex(0x33415c),
};

static DAYLIGHT: AtomicBool = AtomicBool::new(false);

pub fn shift() -> Shift {
    if DAYLIGHT.load(Ordering::Relaxed) {
        Shift::Day
    } else {
        Shift::Night
    }
}

pub(super) fn set(shift: Shift) {
    DAYLIGHT.store(shift == Shift::Day, Ordering::Relaxed);
}

pub fn palette() -> &'static Palette {
    shift().palette()
}

macro_rules! colors {
    ($($name:ident),* $(,)?) => {
        $(pub fn $name() -> Color32 {
            palette().$name
        })*
    };
}

colors!(
    canvas, sidebar, surface, raised, inset, chat, hover, fine, edge, title, body, subtle, dim,
    faint, accent, select, yellow, ink, live, wait, lounge, red, orange, violet, tile,
);

#[cfg(test)]
mod tests {
    use super::*;

    /// WCAG contrast of two opaque colours.
    fn contrast(a: Color32, b: Color32) -> f32 {
        let luminance = |c: Color32| {
            let channel = |v: u8| {
                let v = v as f32 / 255.0;
                if v <= 0.03928 {
                    v / 12.92
                } else {
                    ((v + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * channel(c.r()) + 0.7152 * channel(c.g()) + 0.0722 * channel(c.b())
        };
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn text_is_readable_on_every_background_in_both_shifts() {
        for shift in Shift::ALL {
            let p = shift.palette();
            for (name, background) in [
                ("canvas", p.canvas),
                ("sidebar", p.sidebar),
                ("surface", p.surface),
                ("raised", p.raised),
                ("inset", p.inset),
                ("chat", p.chat),
            ] {
                for (ink, color, least) in [
                    ("title", p.title, 7.0),
                    ("body", p.body, 7.0),
                    ("subtle", p.subtle, 4.5),
                    ("dim", p.dim, 4.0),
                    ("live", p.live, 4.0),
                    ("wait", p.wait, 4.0),
                    ("lounge", p.lounge, 4.0),
                    ("red", p.red, 4.0),
                ] {
                    let ratio = contrast(color, background);
                    assert!(
                        ratio >= least,
                        "{}: {ink} on {name} is {ratio:.1}",
                        shift.label()
                    );
                }
            }
            assert!(contrast(p.ink, p.yellow) >= 7.0);
            assert!(contrast(p.accent, p.select) >= 4.5);
        }
    }
}
