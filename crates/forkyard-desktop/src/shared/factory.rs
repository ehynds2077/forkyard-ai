//! The factory's scenery and assembly line. The sidebar shows the original
//! staffed stations. The dashboard brings its own crew and repeats the
//! window bay to make room for them.
use super::{art::Agent, theme};
use eframe::egui::{self, Color32, Pos2, Rect, TextureHandle, Ui, Vec2, pos2, vec2};
use std::time::Duration;

/// The floor as it was drawn, in points.
pub const SIZE: Vec2 = vec2(960.0, 168.0);
/// One turn of the line, in milliseconds: the forklift drives a crate up to
/// the robot, lifts it, backs away, brakes, lowers its forks and comes back.
const LOOP: f32 = 6000.0;
/// Pixel art moves in whole pixels, so a few frames a second is all it shows.
const FRAME: Duration = Duration::from_millis(50);
const WHOLE: Rect = Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0));

/// How a value gets to a key from the one before it.
#[derive(Clone, Copy)]
enum Ease {
    Linear,
    In,
    Out,
    InOut,
}

impl Ease {
    fn at(self, through: f32) -> f32 {
        match self {
            Self::Linear => through,
            Self::In => through * through,
            Self::Out => through * (2.0 - through),
            Self::InOut => through * through * (3.0 - 2.0 * through),
        }
    }
}

/// A value at a time in the loop, and how it is reached.
type Key = (f32, f32, Ease);

/// The value `keys` give at `time`. They start at 0 and end at the loop's end.
fn along(keys: &[Key], time: f32) -> f32 {
    for pair in keys.windows(2) {
        let ((from, start, _), (to, end, ease)) = (pair[0], pair[1]);
        if time <= to {
            let through = ((time - from) / (to - from)).clamp(0.0, 1.0);
            return start + (end - start) * ease.at(through);
        }
    }
    keys.last().map_or(0.0, |key| key.1)
}

/// One of `values` for `every` milliseconds, then the next, round and round.
fn step(values: &[f32], every: f32, time: f32) -> f32 {
    values[(time / every) as usize % values.len()]
}

/// As `step`, but gliding from each value to the next.
fn swing(values: &[f32], every: f32, time: f32) -> f32 {
    let turns = time / every;
    let index = turns as usize;
    let from = values[index % values.len()];
    let to = values[(index + 1) % values.len()];
    from + (to - from) * Ease::InOut.at(turns.fract())
}

use Ease::{In, InOut, Linear, Out};

/// How far the forklift is from where it starts.
const FORKLIFT: [Key; 6] = [
    (0.0, 0.0, Linear),
    (750.0, 35.0, Out),
    (2000.0, 35.0, Linear),
    (3900.0, -52.0, InOut),
    (5150.0, -52.0, Linear),
    (6000.0, 0.0, In),
];
/// How far its forks are raised.
const FORKS: [Key; 6] = [
    (0.0, 0.0, Linear),
    (1000.0, 0.0, Linear),
    (1680.0, -22.0, InOut),
    (4120.0, -22.0, Linear),
    (4800.0, 0.0, InOut),
    (6000.0, 0.0, Linear),
];
/// The driver rocks as the forklift starts and stops.
const DRIVER: [Key; 15] = [
    (0.0, 0.0, InOut),
    (380.0, 1.0, InOut),
    (720.0, 0.0, InOut),
    (820.0, 1.0, InOut),
    (1000.0, 0.0, InOut),
    (1600.0, -2.0, InOut),
    (2180.0, 0.0, InOut),
    (2850.0, 1.0, InOut),
    (3150.0, 0.0, InOut),
    (3770.0, 1.0, InOut),
    (3960.0, 0.0, InOut),
    (4250.0, -2.0, InOut),
    (4780.0, 0.0, InOut),
    (5600.0, 1.0, InOut),
    (6000.0, 0.0, InOut),
];
/// A lug on each wheel goes round as the wheels turn: where it is, across
/// and down from the top of its circle.
const LUG: [(f32, f32, f32); 15] = [
    (0.0, 0.0, 0.0),
    (260.0, 4.729, 3.376),
    (500.0, 4.46, 7.261),
    (750.0, 2.705, 9.205),
    (2000.0, 2.705, 9.205),
    (2350.0, 4.316, 7.524),
    (2650.0, 4.456, 2.732),
    (2950.0, -2.74, 0.818),
    (3230.0, -4.546, 7.081),
    (3600.0, 0.392, 9.985),
    (3900.0, 3.059, 8.955),
    (5150.0, 3.059, 8.955),
    (5480.0, 0.042, 10.0),
    (5760.0, -4.732, 6.616),
    (6000.0, 0.0, 0.0),
];
/// How far the robot's arm is raised, from rest to all the way.
const ARM: [Key; 10] = [
    (0.0, 0.0, Linear),
    (380.0, 0.0, Linear),
    (1170.0, 1.0, InOut),
    (1830.0, 1.0, Linear),
    (2580.0, 0.0, InOut),
    (3350.0, 0.0, Linear),
    (4150.0, 1.0, InOut),
    (4820.0, 1.0, Linear),
    (5520.0, 0.0, InOut),
    (6000.0, 0.0, Linear),
];
/// The operator's glove taps the control board.
const GLOVE: [Key; 13] = [
    (0.0, 0.0, InOut),
    (260.0, -5.0, InOut),
    (600.0, 0.0, InOut),
    (1650.0, 0.0, Linear),
    (1940.0, -5.0, InOut),
    (2200.0, 0.0, InOut),
    (3180.0, 0.0, Linear),
    (3420.0, -5.0, InOut),
    (3770.0, 0.0, InOut),
    (4720.0, 0.0, Linear),
    (4970.0, -5.0, InOut),
    (5200.0, 0.0, InOut),
    (6000.0, 0.0, Linear),
];
/// Steam off the developer's mug: it rises and thins three times a loop.
const STEAM: [Key; 4] = [
    (0.0, 0.15, InOut),
    (550.0, 0.65, InOut),
    (1800.0, 0.0, InOut),
    (2000.0, 0.15, InOut),
];

/// What moves on the floor, and so how.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Part {
    ServerActivity,
    Forearm,
    Developer,
    /// Still, but in front of the developer, so not part of the background.
    Keyboard,
    HandLeft,
    HandRight,
    Cursor,
    Steam,
    Chassis,
    Lift,
    Driver,
    Cab,
    Beacon,
    BeaconSpill,
    Lug,
    Gripper,
    Operator,
    Glove,
    BoardLamp,
    ConveyorLeds,
}

/// Where a part is at one moment, from where it was drawn.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Pose {
    offset: Vec2,
    opacity: f32,
    /// Radians it is turned about its middle, anticlockwise.
    turn: f32,
}

impl Part {
    fn pose(self, time: f32) -> Pose {
        // Whole pixels, and the same ones for every part of the forklift.
        let forklift = along(&FORKLIFT, time).round();
        let arm = along(&ARM, time);
        let (mut x, mut y, mut opacity) = (0.0, 0.0, 1.0);
        match self {
            Self::Keyboard => {}
            Self::ServerActivity => opacity = step(&[1.0, 0.65, 0.22], 1000.0 / 3.0, time),
            Self::Cursor => opacity = step(&[1.0, 0.02], 500.0, time),
            Self::ConveyorLeds => opacity = step(&[1.0, 0.23], 500.0, time),
            Self::BoardLamp => {
                let lit = time < 1170.0 || (2580.0..4150.0).contains(&time) || time >= 5520.0;
                opacity = if lit { 1.0 } else { 0.15 };
            }
            Self::HandLeft => y = step(&[0.0, 3.0], 1000.0 / 6.0, time),
            Self::HandRight => y = step(&[0.0, -3.0], 1000.0 / 6.0, time),
            Self::Developer => y = swing(&[0.0, 2.0], 500.0, time),
            Self::Operator => y = swing(&[0.0, -2.0], 750.0, time),
            Self::Glove => y = along(&GLOVE, time),
            Self::Steam => {
                let puff = time % 2000.0;
                opacity = along(&STEAM, puff);
                y = -9.0 * (puff / 1800.0).min(1.0);
            }
            Self::Chassis | Self::Cab => x = forklift,
            Self::Lift => (x, y) = (forklift, along(&FORKS, time)),
            Self::Driver => (x, y) = (forklift, along(&DRIVER, time)),
            Self::Beacon => {
                x = forklift;
                opacity = swing(&[1.0, 0.32], 375.0, time);
            }
            Self::BeaconSpill => {
                x = forklift;
                opacity = swing(&[0.86, 0.09], 375.0, time);
            }
            Self::Lug => {
                let (mut across, mut down) = (0.0, 0.0);
                for pair in LUG.windows(2) {
                    let ((from, x0, y0), (to, x1, y1)) = (pair[0], pair[1]);
                    if time <= to {
                        let through = ((time - from) / (to - from)).clamp(0.0, 1.0);
                        across = x0 + (x1 - x0) * through;
                        down = y0 + (y1 - y0) * through;
                        break;
                    }
                }
                (x, y) = (forklift + across, down);
            }
            Self::Forearm => {
                // It keeps its angle between pixels: a turned arm has none to keep.
                return Pose {
                    offset: vec2(2.2, -5.85) * arm,
                    opacity: 1.0,
                    turn: 0.157_08 * arm,
                };
            }
            Self::Gripper => (x, y) = (3.6 * arm, -11.6 * arm),
        }
        Pose {
            offset: vec2(x.round(), y.round()),
            opacity,
            turn: 0.0,
        }
    }
}

/// Something on the floor that moves or blinks, where it was drawn.
struct Layer {
    name: &'static str,
    png: &'static [u8],
    size: Vec2,
    at: Vec2,
    part: Part,
}

/// From the back of the floor to the front.
const LAYERS: [Layer; 21] = [
    Layer {
        name: "server-activity",
        png: include_bytes!("../../../../assets/factory/server-activity.png"),
        size: vec2(16.0, 29.0),
        at: vec2(302.0, 89.0),
        part: Part::ServerActivity,
    },
    Layer {
        name: "robot-forearm",
        png: include_bytes!("../../../../assets/factory/robot-forearm.png"),
        size: vec2(72.0, 35.0),
        at: vec2(745.0, 58.0),
        part: Part::Forearm,
    },
    Layer {
        name: "developer",
        png: include_bytes!("../../../../assets/factory/developer.png"),
        size: vec2(56.0, 44.0),
        at: vec2(182.0, 74.0),
        part: Part::Developer,
    },
    Layer {
        name: "keyboard",
        png: include_bytes!("../../../../assets/factory/keyboard.png"),
        size: vec2(40.0, 5.0),
        at: vec2(157.0, 111.0),
        part: Part::Keyboard,
    },
    Layer {
        name: "hand-left",
        png: include_bytes!("../../../../assets/factory/hand-left.png"),
        size: vec2(12.0, 7.0),
        at: vec2(172.0, 107.0),
        part: Part::HandLeft,
    },
    Layer {
        name: "hand-right",
        png: include_bytes!("../../../../assets/factory/hand-right.png"),
        size: vec2(11.0, 8.0),
        at: vec2(192.0, 107.0),
        part: Part::HandRight,
    },
    Layer {
        name: "cursor",
        png: include_bytes!("../../../../assets/factory/cursor.png"),
        size: vec2(11.0, 2.0),
        at: vec2(132.0, 94.0),
        part: Part::Cursor,
    },
    Layer {
        name: "steam",
        png: include_bytes!("../../../../assets/factory/steam.png"),
        size: vec2(9.0, 12.0),
        at: vec2(229.0, 86.0),
        part: Part::Steam,
    },
    Layer {
        name: "forklift-chassis",
        png: include_bytes!("../../../../assets/factory/forklift-chassis.png"),
        size: vec2(184.0, 98.0),
        at: vec2(348.0, 52.0),
        part: Part::Chassis,
    },
    Layer {
        name: "forklift-lift",
        png: include_bytes!("../../../../assets/factory/forklift-lift.png"),
        size: vec2(86.0, 43.0),
        at: vec2(517.0, 80.0),
        part: Part::Lift,
    },
    Layer {
        name: "driver",
        png: include_bytes!("../../../../assets/factory/driver.png"),
        size: vec2(40.0, 48.0),
        at: vec2(420.0, 70.0),
        part: Part::Driver,
    },
    Layer {
        name: "forklift-cab-details",
        png: include_bytes!("../../../../assets/factory/forklift-cab-details.png"),
        size: vec2(125.0, 73.0),
        at: vec2(351.0, 49.0),
        part: Part::Cab,
    },
    Layer {
        name: "beacon",
        png: include_bytes!("../../../../assets/factory/beacon.png"),
        size: vec2(14.0, 10.0),
        at: vec2(406.0, 46.0),
        part: Part::Beacon,
    },
    Layer {
        name: "beacon-spill",
        png: include_bytes!("../../../../assets/factory/beacon-spill.png"),
        size: vec2(70.0, 60.0),
        at: vec2(378.0, 21.0),
        part: Part::BeaconSpill,
    },
    Layer {
        name: "wheel-lug-rear",
        png: include_bytes!("../../../../assets/factory/wheel-lug-rear.png"),
        size: vec2(4.0, 4.0),
        at: vec2(380.0, 128.0),
        part: Part::Lug,
    },
    Layer {
        name: "wheel-lug-front",
        png: include_bytes!("../../../../assets/factory/wheel-lug-front.png"),
        size: vec2(4.0, 4.0),
        at: vec2(482.0, 126.0),
        part: Part::Lug,
    },
    Layer {
        name: "gripper",
        png: include_bytes!("../../../../assets/factory/gripper.png"),
        size: vec2(37.0, 32.0),
        at: vec2(792.0, 93.0),
        part: Part::Gripper,
    },
    Layer {
        name: "operator",
        png: include_bytes!("../../../../assets/factory/operator.png"),
        size: vec2(32.0, 44.0),
        at: vec2(646.0, 106.0),
        part: Part::Operator,
    },
    Layer {
        name: "operator-glove",
        png: include_bytes!("../../../../assets/factory/operator-glove.png"),
        size: vec2(12.0, 9.0),
        at: vec2(676.0, 118.0),
        part: Part::Glove,
    },
    Layer {
        name: "board-lamp",
        png: include_bytes!("../../../../assets/factory/board-lamp.png"),
        size: vec2(5.0, 3.0),
        at: vec2(688.0, 110.0),
        part: Part::BoardLamp,
    },
    Layer {
        name: "conveyor-leds",
        png: include_bytes!("../../../../assets/factory/conveyor-leds.png"),
        size: vec2(165.0, 3.0),
        at: vec2(779.0, 138.0),
        part: Part::ConveyorLeds,
    },
];

fn texture(ctx: &egui::Context, name: &'static str, png: &'static [u8]) -> TextureHandle {
    let id = egui::Id::unique(("forkyard_factory", name));
    if let Some(texture) = ctx.data(|d| d.get_temp::<TextureHandle>(id)) {
        return texture;
    }
    let image = eframe::icon_data::from_png_bytes(png).expect("Bundled PNG");
    let image = egui::ColorImage::from_rgba_unmultiplied(
        [image.width as usize, image.height as usize],
        &image.rgba,
    );
    // Enlarged, the pixels stay square; reduced, they blend.
    let options = egui::TextureOptions {
        magnification: egui::TextureFilter::Nearest,
        minification: egui::TextureFilter::Linear,
        ..Default::default()
    };
    let texture = ctx.load_texture(name, image, options);
    ctx.data_mut(|d| d.insert_temp(id, texture.clone()));
    texture
}

/// How far through the loop the floor is, in milliseconds. Still when
/// animations are off, and while the window is in the background.
pub(crate) fn moment(ui: &Ui) -> f32 {
    if ui.style().animation_time <= 0.0 {
        return 0.0;
    }
    if ui.input(|input| input.focused) {
        ui.ctx().request_repaint_after(FRAME);
    }
    at_time(ui.input(|input| input.time))
}

fn at_time(seconds: f64) -> f32 {
    ((seconds.max(0.0) * 1000.0) % f64::from(LOOP)) as f32
}

/// A vertical slice of the original backdrop, in drawing coordinates.
fn backdrop(ui: &Ui, rect: Rect, from: f32, to: f32, corners: egui::CornerRadius) {
    // By day the sky in the windows is light. The floor itself is as dark.
    let (name, png): (_, &'static [u8]) = match theme::shift() {
        theme::Shift::Night => (
            "background-night",
            include_bytes!("../../../../assets/factory/background-night.png"),
        ),
        theme::Shift::Day => (
            "background-day",
            include_bytes!("../../../../assets/factory/background-day.png"),
        ),
    };
    let uv = Rect::from_min_max(pos2(from / SIZE.x, 0.0), pos2(to / SIZE.x, 1.0));
    ui.painter().add(
        egui::epaint::RectShape::filled(rect, corners, Color32::WHITE)
            .with_texture(texture(ui.ctx(), name, png).id(), uv),
    );
}

fn equipment(ui: &Ui, rect: Rect, offset: f32, time: f32, staffed: bool) {
    let scale = rect.height() / SIZE.y;
    let origin = rect.min - vec2(offset * scale, 0.0);
    let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
    for layer in &LAYERS {
        // An empty cab stays parked. The cab details include the driver's hand.
        let pose = match layer.part {
            _ if staffed => layer.part.pose(time),
            Part::Chassis | Part::Lift | Part::Lug => layer.part.pose(0.0),
            Part::Forearm
            | Part::Gripper
            | Part::BoardLamp
            | Part::ConveyorLeds
            | Part::ServerActivity => layer.part.pose(time),
            _ => continue,
        };
        let place = Rect::from_min_size(
            origin + (layer.at + pose.offset) * scale,
            layer.size * scale,
        );
        if pose.opacity <= 0.0 || !rect.intersects(place.expand(layer.size.x * scale)) {
            continue;
        }
        let mut mesh = egui::Mesh::with_texture(texture(ui.ctx(), layer.name, layer.png).id());
        mesh.add_rect_with_uv(place, WHOLE, Color32::WHITE.gamma_multiply(pose.opacity));
        if pose.turn != 0.0 {
            mesh.rotate(egui::emath::Rot2::from_angle(-pose.turn), place.center());
        }
        painter.add(mesh);
    }
}

pub fn empty(ui: &Ui, rect: Rect) {
    backdrop(ui, rect, 0.0, SIZE.x, 10.into());
    equipment(ui, rect, 0.0, moment(ui), false);
}

/// Fit the skyline to the floor, keeping the robot and conveyor at the
/// right end if there's room. Return the area available for workstations.
pub fn hall(ui: &Ui, rect: Rect, needed: f32, time: f32) -> Rect {
    const ROBOT: f32 = 674.0;
    const WINDOW: f32 = 338.0;
    let scale = rect.height() / SIZE.y;
    let machine_width = (SIZE.x - ROBOT) * scale;
    let mut room = rect;
    if room.width() - needed >= machine_width {
        room.max.x -= machine_width;
        let machine = Rect::from_min_max(room.right_top(), rect.max);
        let right = egui::CornerRadius {
            ne: 10,
            se: 10,
            ..Default::default()
        };
        backdrop(ui, machine, ROBOT, SIZE.x, right);
        equipment(ui, machine, ROBOT, time, false);
    }
    let bays = (room.width() / ((ROBOT - WINDOW) * scale)).round().max(1.0) as usize;
    let width = room.width() / bays as f32;
    for i in 0..bays {
        let mut bay = room;
        bay.min.x += i as f32 * width;
        bay.max.x = bay.min.x + width;
        let left = if i == 0 { 10 } else { 0 };
        let right = if i + 1 == bays && room == rect { 10 } else { 0 };
        let corners = egui::CornerRadius {
            nw: left,
            sw: left,
            ne: right,
            se: right,
        };
        backdrop(ui, bay, WINDOW, ROBOT, corners);
    }
    room
}

/// The height of the station at the foot of the sidebar.
pub const STATION_HEIGHT: f32 = SIZE.y;

/// The station `agent` works at, filling `rect` from its left edge.
pub fn station(ui: &Ui, rect: Rect, agent: Agent) {
    if !ui.is_rect_visible(rect) {
        return;
    }
    let scale = rect.height() / SIZE.y;
    // Where each agent stands on the floor.
    let offset: f32 = match agent {
        Agent::Headphones => 0.0,
        Agent::Sunglasses => 326.0,
        Agent::Beanie => 622.0,
    };
    // A wide sidebar sees further along the line, never past its end.
    let offset = offset.min(SIZE.x - rect.width() / scale).max(0.0);
    let mut floor = rect;
    floor.max.x = floor.right().min(rect.left() + (SIZE.x - offset) * scale);
    backdrop(ui, floor, offset, offset + floor.width() / scale, 0.into());
    equipment(ui, rect, offset, moment(ui), true);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_loop_lasts_six_seconds_and_ends_as_it_began() {
        assert_eq!(at_time(0.0), 0.0);
        assert_eq!(at_time(2.5), 2500.0);
        assert_eq!(at_time(6.0), 0.0);
        assert_eq!(at_time(13.25), 1250.0);
        for layer in &LAYERS {
            let start = layer.part.pose(0.0);
            let end = layer.part.pose(LOOP - 0.5);
            // Nothing jumps as the loop comes round, but the typing hands
            // and the steam, which starts again from the mug.
            assert!(
                layer.part == Part::Steam || (start.offset - end.offset).length() <= 3.0,
                "{}: {start:?} {end:?}",
                layer.name
            );
            assert_eq!(start.turn, 0.0);
        }
    }

    #[test]
    fn the_forklift_moves_as_one_and_its_forks_rise_only_at_the_robot() {
        for time in (0..6000).step_by(50).map(|ms| ms as f32) {
            let chassis = Part::Chassis.pose(time).offset;
            for part in [Part::Cab, Part::Beacon, Part::BeaconSpill] {
                assert_eq!(part.pose(time).offset, chassis, "{part:?} at {time}");
            }
            assert_eq!(Part::Lift.pose(time).offset.x, chassis.x);
            assert_eq!(Part::Driver.pose(time).offset.x, chassis.x);
            assert_eq!(chassis.y, 0.0);
            if Part::Lift.pose(time).offset.y < 0.0 {
                assert!((1000.0..=4800.0).contains(&time), "{time}");
            }
        }
        assert_eq!(Part::Chassis.pose(1500.0).offset.x, 35.0);
        assert_eq!(Part::Chassis.pose(4500.0).offset.x, -52.0);
        assert_eq!(Part::Lift.pose(3000.0).offset.y, -22.0);
        // The lug goes round a wheel: never more than its circle from the hub.
        for time in (0..6000).step_by(50).map(|ms| ms as f32) {
            let lug = Part::Lug.pose(time).offset - Part::Chassis.pose(time).offset;
            assert!((lug - vec2(0.0, 5.0)).length() <= 6.5, "{lug:?} at {time}");
        }
    }

    #[test]
    fn everything_stays_on_the_floor_all_the_way_round() {
        for layer in &LAYERS {
            for time in (0..6000).step_by(25).map(|ms| ms as f32) {
                let pose = layer.part.pose(time);
                let at = layer.at + pose.offset;
                assert!(
                    at.x >= 0.0 && at.x + layer.size.x <= SIZE.x,
                    "{} at {time}",
                    layer.name
                );
                assert!(
                    at.y >= -6.0 && at.y + layer.size.y <= SIZE.y,
                    "{} at {time}",
                    layer.name
                );
                assert!((0.0..=1.0).contains(&pose.opacity), "{}", layer.name);
            }
        }
        let names: std::collections::BTreeSet<_> = LAYERS.iter().map(|l| l.name).collect();
        assert_eq!(names.len(), LAYERS.len());
    }
}
