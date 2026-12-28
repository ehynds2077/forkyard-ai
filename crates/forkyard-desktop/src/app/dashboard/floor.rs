//! The live crew. One fixed hit area per session, independent of the pose
//! the agent is in. Coordinates below are in the factory artwork's pixels.
use super::{Entry, Section};
use crate::{
    session::activity::Group,
    shared::{art::Agent, factory, theme},
};
use eframe::egui::{self, Color32, Painter, Pos2, Rect, Sense, Ui, pos2, vec2};
use forkyard_core::SessionId;

const DESK: f32 = 120.0;
// A place at the railing and an armchair take the same room.
const NARROW: f32 = 88.0;
const HEIGHT: f32 = factory::SIZE.y;
const EDGE: f32 = 12.0;
const MAX_HEIGHT: f32 = 224.0;

fn span(count: usize, working: usize) -> f32 {
    working as f32 * DESK + (count - working) as f32 * NARROW + 2.0 * EDGE
}

struct Layout {
    columns: usize,
    rows: usize,
    scale: f32,
}

impl Layout {
    // Find the largest sprites that fit. Workers come first, so the first
    // floor always needs the most space. Another floor costs vertical space
    // even when there are no desks on it.
    fn fit(width: f32, count: usize, working: usize) -> Self {
        let mut best = Self {
            columns: count,
            rows: 1,
            scale: 0.0,
        };
        let preferred = (width / 880.0).clamp(0.85, 1.15);
        for rows in 1..=count {
            let limit = (MAX_HEIGHT / (rows as f32 * HEIGHT)).min(preferred);
            if limit <= best.scale {
                break;
            }
            let columns = count.div_ceil(rows);
            let scale = limit.min(width / span(columns, columns.min(working)));
            if scale > best.scale {
                best = Self {
                    columns,
                    rows,
                    scale,
                };
            }
        }
        best
    }
}

pub(super) fn show(ui: &mut Ui, width: f32, entries: &[Entry]) -> Option<SessionId> {
    let mut crew: Vec<_> = entries
        .iter()
        .filter(|e| e.section() == Section::Working)
        .collect();
    let working = crew.len();
    crew.extend(entries.iter().filter(|e| e.section() == Section::Waiting));
    crew.extend(entries.iter().filter(|e| e.section() == Section::Lounging));
    if crew.is_empty() {
        let (rect, _) =
            ui.allocate_exact_size(factory::SIZE * (width / factory::SIZE.x), Sense::hover());
        if ui.is_rect_visible(rect) {
            factory::empty(ui, rect);
        }
        return None;
    }
    let Layout {
        columns,
        rows,
        scale,
    } = Layout::fit(width, crew.len(), working);
    let height = HEIGHT * scale;
    let (rect, _) = ui.allocate_exact_size(vec2(width, rows as f32 * height), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return None;
    }
    let time = factory::moment(ui);
    let mut open = None;
    for (row, agents) in crew.chunks(columns).enumerate() {
        let floor = Rect::from_min_size(
            rect.min + vec2(0.0, row as f32 * height),
            vec2(width, height),
        );
        if !ui.is_rect_visible(floor) {
            continue;
        }
        let painter = ui.painter().with_clip_rect(floor.intersect(ui.clip_rect()));
        let desks = working.saturating_sub(row * columns).min(agents.len());
        let needed = span(agents.len(), desks);
        let room = factory::hall(ui, floor, needed * scale, time);
        let spare = (room.width() / scale - needed).max(0.0);
        let station = |x: f32| Station {
            painter: &painter,
            origin: room.min + vec2(x * scale, 0.0),
            scale,
        };
        let sides = if spare >= 124.0 {
            station(36.0).server(time);
            station(room.width() / scale - 36.0).plant();
            62.0
        } else {
            0.0
        };
        // Give the narrow stations room for task names before spreading the desks.
        let narrow = agents.len() - desks;
        let free = spare - 2.0 * sides;
        let wider = (free / narrow.max(1) as f32).min(DESK - NARROW);
        let extra = ((free - wider * narrow as f32) / agents.len() as f32).min(50.0);
        let mut x = EDGE + (spare - wider * narrow as f32 - extra * agents.len() as f32) / 2.0;
        for entry in agents {
            let pitch = if entry.activity.working {
                DESK
            } else {
                NARROW + wider
            } + extra;
            let booth = station(x + pitch / 2.0);
            if booth.show(ui, entry, pitch, time) {
                open = Some(entry.id);
            }
            x += pitch;
        }
    }
    open
}

struct Station<'a> {
    painter: &'a Painter,
    /// Center of this station, at the very top of the floor.
    origin: Pos2,
    scale: f32,
}

fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

impl Station<'_> {
    fn rect(&self, x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect::from_min_size(
            self.origin + vec2(x, y) * self.scale,
            vec2(w, h) * self.scale,
        )
    }

    fn block(&self, x: f32, y: f32, w: f32, h: f32, color: u32) {
        self.painter
            .rect_filled(self.rect(x, y, w, h), 0, rgb(color));
    }

    fn show(&self, ui: &Ui, entry: &Entry, pitch: f32, time: f32) -> bool {
        let hit = self.rect(-pitch / 2.0, 30.0, pitch, 122.0);
        let response = ui.interact(
            hit,
            ui.scope_id().with(("factory", entry.id)),
            Sense::click(),
        );
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), entry.open_label())
        });
        let highlight = response.hovered() || response.has_focus();
        if highlight {
            self.painter
                .rect_filled(hit.shrink(2.0), 5, Color32::from_white_alpha(24));
            self.block(-pitch / 2.0 + 4.0, 150.0, pitch - 8.0, 4.0, 0xffd05a);
        }
        // A session keeps its costume, screen colour and beat even when
        // neighboring agents leave or the window changes size.
        let seed = entry.id.as_bytes();
        let tick = ((time / 100.0) as usize + usize::from(seed[15]) * 17) % 60;
        let agent = Agent::of(entry.id);
        let starting = matches!(
            entry.activity.label,
            "Queued" | "Starting" | "Setting up" | "Reconnecting"
        );
        let bubble_y = match entry.section() {
            Section::Working => {
                self.desk(agent, tick, usize::from(seed[0]), starting);
                39.0
            }
            Section::Waiting => {
                self.wait(agent, tick, highlight);
                60.0
            }
            Section::Lounging => {
                self.lounge(agent, tick);
                48.0
            }
            Section::Other => return false,
        };
        self.bubble(ui, entry, pitch, bubble_y, starting, highlight);
        response
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_ui(|ui| {
                ui.strong(format!("{} · {}", entry.project, entry.title));
                ui.label(entry.activity.status_label().as_ref());
                ui.label(&entry.activity.detail);
            })
            .clicked()
    }

    fn figure(&self, agent: Agent, x: f32, feet: f32, facing_left: bool, stride: f32) {
        let size = agent.size() * 2.0;
        let rect = self.rect(x - size.x / 2.0, feet - size.y, size.x, size.y);
        let (l, r) = if facing_left { (1.0, 0.0) } else { (0.0, 1.0) };
        let mut sprite = egui::Mesh::with_texture(agent.texture(self.painter.ctx()).id());
        // All three costumes have their feet in the bottom four pixels.
        let ankles = 1.0 - 4.0 / size.y;
        let (body, shoes) = rect.split_top_bottom_at_y(rect.bottom() - 4.0 * self.scale);
        sprite.add_rect_with_uv(
            body,
            Rect::from_min_max(pos2(l, 0.0), pos2(r, ankles)),
            Color32::WHITE,
        );
        let (left, right) = shoes.split_left_right_at_x(shoes.center().x);
        for (foot, from, to, lift) in [(left, l, 0.5, stride), (right, 0.5, r, -stride)] {
            let uv = Rect::from_min_max(pos2(from, ankles), pos2(to, 1.0));
            sprite.add_rect_with_uv(
                foot.translate(vec2(0.0, -lift.max(0.0) * self.scale)),
                uv,
                Color32::WHITE,
            );
        }
        self.painter.add(sprite);
    }

    fn desk(&self, agent: Agent, tick: usize, color: usize, starting: bool) {
        const COLORS: [u32; 5] = [0x69f0c0, 0x7cd9ff, 0xc3a5ff, 0xffb175, 0xff98b8];
        let screen = COLORS[color % COLORS.len()];
        let typing = !starting && tick % 30 < 23;
        let lean = if typing { 0.0 } else { -4.0 };
        let bob = if tick % 10 < 5 { 2.0 } else { 0.0 };
        self.block(-55.0, 146.0, 110.0, 4.0, 0x0e1620);
        self.block(-47.0, 124.0, 9.0, 26.0, 0x38505f);
        self.block(22.0, 124.0, 26.0, 26.0, 0x2c4353);
        self.block(25.0, 132.0, 20.0, 3.0, 0x172634);
        self.block(26.0, 141.0, 5.0, 3.0, screen);
        self.figure(agent, -20.0 + lean, 125.0 - bob, !typing, 0.0);

        // CRT, stand and a tiny scrolling terminal.
        self.block(22.0, 110.0, 8.0, 10.0, 0x415967);
        self.block(14.0, 117.0, 24.0, 3.0, 0x70848c);
        self.painter.rect_filled(
            self.rect(-2.0, 77.0, 56.0, 40.0),
            0,
            rgb(screen).gamma_multiply(0.10),
        );
        self.block(4.0, 81.0, 44.0, 32.0, 0x405869);
        self.block(7.0, 81.0, 38.0, 3.0, 0x718897);
        self.block(8.0, 85.0, 36.0, 23.0, 0x102130);
        self.block(39.0, 109.0, 5.0, 2.0, screen);
        for line in 0..3 {
            let w = [21.0, 11.0, 25.0, 16.0, 8.0][(line + tick / 6) % 5];
            self.block(12.0, 88.0 + line as f32 * 5.0, w, 2.0, screen);
        }
        if tick % 10 < 6 {
            self.block(12.0, 103.0, 6.0, 2.0, 0xffffff);
        }

        // Bench, keyboard, alternating hands.
        self.block(-55.0, 120.0, 110.0, 9.0, 0x324959);
        self.block(-55.0, 120.0, 110.0, 4.0, 0x708995);
        self.block(-37.0, 116.0, 40.0, 6.0, 0x93aaba);
        for i in 0..6 {
            self.block(-34.0 + i as f32 * 6.0, 116.0, 3.0, 2.0, 0x364658);
        }
        for i in 0..2 {
            let up = typing && (tick / 2 + i).is_multiple_of(2);
            let y = if up { 109.0 } else { 113.0 };
            let x = -32.0 + i as f32 * 19.0 + lean;
            self.block(x, y, 12.0, 8.0, 0x88aaff);
            self.block(x + 2.0, y, 8.0, 3.0, 0xd8eaff);
        }
    }

    fn wait(&self, agent: Agent, tick: usize, highlight: bool) {
        // Pace a few steps along the rail, then stop to look for a reply.
        let step = match tick {
            0..=9 => tick,
            10..=29 => 10,
            30..=39 => 40 - tick,
            _ => 0,
        };
        let x = step as f32 * 2.0 - 10.0;
        let walking = tick % 30 < 10;
        let stride = if walking {
            [0.0, 3.0, 0.0, -3.0][tick % 4]
        } else {
            0.0
        };
        let hop = if stride != 0.0 { 2.0 } else { 0.0 };
        self.block(-40.0, 125.0, 80.0, 4.0, 0x815f31);
        for post in [-40.0, 34.0] {
            self.block(post, 122.0, 6.0, 28.0, 0x526371);
            self.block(post, 122.0, 6.0, 8.0, 0xffc04a);
        }
        self.block(x - 22.0, 146.0, 44.0, 4.0, 0x0e1620);
        self.figure(agent, x, 150.0 - hop, tick >= 30, stride);
        if highlight || (15..24).contains(&tick) {
            let hand = x - agent.size().x - 5.0;
            let wave = if tick % 4 < 2 { 112.0 } else { 116.0 };
            self.block(hand + 4.0, wave + 6.0, 7.0, 8.0, 0x88aaff);
            self.block(hand, wave, 9.0, 9.0, 0xd8eaff);
        }
    }

    fn lounge(&self, agent: Agent, tick: usize) {
        // A low, overstuffed armchair. Let the agent sink into the cushion
        // and swing a foot every so often, on its own six-second beat.
        self.block(-39., 146., 78., 4., 0x0e1620);
        for x in [-31., 23.] {
            self.block(x, 141., 8., 7., 0xb57b4a);
        }
        self.block(-29., 94., 58., 44., 0x548fd2);
        self.block(-33., 98., 66., 40., 0x376aa8);
        self.block(-28., 103., 56., 29., 0x234776);
        self.block(-35., 129., 70., 15., 0x20406b);
        self.block(-27., 126., 54., 12., 0x467fc2);
        self.block(-26., 126., 52., 4., 0x78bcf6);
        let rise = if tick % 30 < 13 { 2. } else { 0. };
        let swing = match tick {
            9..=12 => 3.,
            16..=19 => -3.,
            _ => 0.,
        };
        self.figure(agent, -3., 136. - rise, tick >= 40, swing);
        for x in [-40., 24.] {
            self.block(x, 120., 16., 20., 0x305f9c);
            self.block(x + 2., 116., 12., 18., 0x508cce);
            self.block(x + 2., 116., 12., 4., 0x88caff);
        }

        // Coffee on the armrest, with two curls of rising steam.
        self.block(33., 107., 7., 7., 0xffb05c);
        self.block(33., 109., 5., 3., 0x203449);
        self.block(25., 105., 11., 11., 0xe58546);
        self.block(25., 105., 11., 3., 0xffde96);
        for phase in [tick % 20, (tick + 10) % 20] {
            let x = 29. + [0., 3., 1., -1.][phase / 5];
            self.block(x, 99. - phase as f32, 3., 5., 0xabccdc);
        }
    }

    // Each number is one five-pixel row of a status glyph. Narrow booths
    // keep just the glyph. The full task is always in the tooltip.
    fn bubble(&self, ui: &Ui, entry: &Entry, pitch: f32, y: f32, starting: bool, highlight: bool) {
        let (icon, color) = match entry.activity.group {
            Group::Attention => ([14, 17, 1, 2, 4, 0, 4], 0xffcc50),
            Group::Ready if entry.activity.lounging() => ([31, 1, 2, 4, 8, 16, 31], 0x78bcff),
            Group::Ready => ([0, 1, 3, 22, 28, 8, 0], 0xffcc50),
            Group::Offline => ([4, 4, 4, 4, 4, 0, 4], 0xff996b),
            _ if starting => ([31, 17, 10, 4, 10, 17, 31], 0x77f3c4),
            _ => ([16, 8, 4, 8, 16, 0, 7], 0x77f3c4),
        };
        let room = (pitch - 35.0) * self.scale;
        let label = (room >= 56.0 && self.scale >= 0.70).then(|| {
            let size = (12.0 * self.scale).clamp(11.0, 12.0);
            theme::one_line(
                ui,
                &entry.title,
                theme::font(size, theme::Weight::Medium),
                rgb(0xf0f5ff),
                room,
            )
        });
        let w = 26.0
            + label
                .as_ref()
                .map_or(0.0, |g| 2.0 + (g.size().x / self.scale).ceil());
        let x = -(w / 2.0).round();
        let border = if highlight { 0xffffff } else { color };
        self.block(x + 3.0, y, w - 6.0, 26.0, border);
        self.block(x, y + 3.0, w, 20.0, border);
        self.block(-4.0, y + 26.0, 8.0, 3.0, border);
        self.block(-4.0, y + 29.0, 4.0, 3.0, border);
        self.block(x + 3.0, y + 2.0, w - 6.0, 22.0, 0x111c2a);
        self.block(x + 2.0, y + 3.0, w - 4.0, 20.0, 0x111c2a);
        for (line, bits) in icon.iter().enumerate() {
            for bit in 0..5 {
                if bits & (16 >> bit) != 0 {
                    self.block(
                        x + 8.0 + bit as f32 * 2.0,
                        y + 6.0 + line as f32 * 2.0,
                        2.0,
                        2.0,
                        color,
                    );
                }
            }
        }
        if let Some(label) = label {
            let pos = self.origin + vec2(x + 22.0, y + 13.0) * self.scale
                - vec2(0.0, label.size().y / 2.0);
            self.painter.galley(pos, label, Color32::WHITE);
        }
    }

    fn server(&self, time: f32) {
        self.block(-23.0, 70.0, 46.0, 80.0, 0x324859);
        self.block(-23.0, 70.0, 46.0, 4.0, 0x556d7d);
        self.block(-20.0, 74.0, 40.0, 76.0, 0x0e1926);
        for i in 0..5 {
            let y = 79.0 + i as f32 * 14.0;
            let led = if (time as usize / 250 + i).is_multiple_of(3) {
                0x358973
            } else {
                0x7cf9cd
            };
            self.block(-17.0, y, 34.0, 10.0, 0x203042);
            self.block(-14.0, y + 3.0, 7.0, 3.0, led);
            self.block(3.0, y + 3.0, 11.0, 3.0, 0x496174);
        }
    }

    fn plant(&self) {
        self.block(-2.0, 93.0, 4.0, 36.0, 0x368166);
        for (x, y, leaf) in [
            (-20.0, 94.0, 0x57cc95),
            (4.0, 86.0, 0x88db99),
            (-22.0, 110.0, 0x379471),
            (6.0, 103.0, 0x56bb80),
        ] {
            self.block(x, y, 16.0, 10.0, leaf);
            self.block(x / 2.0, y + 7.0, 10.0, 8.0, leaf);
        }
        self.block(-13.0, 126.0, 26.0, 24.0, 0xa95638);
        self.block(-13.0, 130.0, 18.0, 20.0, 0xcb724c);
        self.block(-16.0, 125.0, 32.0, 6.0, 0xfba56d);
    }
}
