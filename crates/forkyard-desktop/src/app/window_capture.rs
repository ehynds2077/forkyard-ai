//! Answers `forkyard screenshot` requests: the backend lists pending captures in
//! each snapshot, and the GUI renders its own frame to a PNG. No OS screen
//! capture is involved, so no Screen Recording permission is needed and it works
//! while the window is covered or, in a hidden Preview, not on screen at all. A
//! request can carry pointer input, which is played to egui as if it came from
//! the mouse; the real pointer is not moved.

use crate::shared::controller::Controller;
use anyhow::{Context, Result};
use eframe::egui;
use forkyard_protocol::backend::{Command, PointerAction, ScreenshotInput, ScreenshotRequest};
use std::{
    collections::{HashMap, VecDeque},
    path::Path,
    time::Instant,
};
use uuid::Uuid;

/// Frames to let a freshly opened view lay itself out before capturing. A
/// window that was not being painted gets as many to catch up with its data.
const SETTLE_FRAMES: u32 = 3;

#[derive(Default)]
pub struct WindowCapture {
    /// Requests in progress, with frames since they were seen. Kept until the
    /// backend stops listing them, so a request is never captured twice.
    started: HashMap<Uuid, Progress>,
    /// Input for the coming frame; see `inject`.
    next_input: Vec<egui::Event>,
}

struct Progress {
    frames: u32,
    /// Wait `SETTLE_FRAMES` before the input and the capture.
    settle: bool,
    seen: Instant,
    /// Input still to play.
    input: VecDeque<Play>,
    /// When the last of it was played, and how long the window then gets to
    /// react before the capture.
    played: Option<Instant>,
    react: f32,
    captured: bool,
    /// Frame at which the screenshot was requested.
    captured_at: u32,
    /// The capture opened a view; close it again afterwards.
    close: bool,
}

/// One stretch of the input a request carries.
#[derive(Debug, PartialEq)]
enum Play {
    /// Events for one frame.
    Frame(Vec<egui::Event>),
    /// Wait for what the last click opened to finish appearing.
    Settle,
}

/// What the app should do this frame on behalf of captures.
#[derive(Default)]
pub struct Actions {
    /// Views to open, with the request that asked for them.
    pub open: Vec<(Uuid, String)>,
    /// Close the dialogs a capture opened.
    pub close: bool,
}

impl WindowCapture {
    pub fn poll(&mut self, ctx: &egui::Context, controller: &Controller) -> Actions {
        let pending = &controller.screenshots;
        self.started
            .retain(|id, _| pending.iter().any(|request| request.id == *id));
        let mut actions = Actions::default();
        // A window nobody can see gets only logic ticks. A capture needs the
        // frames in between as well: dialogs lay out and fade in over several,
        // and input is applied one frame at a time.
        let unpainted = ctx.input(|input| input.viewport().visible()) == Some(false);
        if !pending.is_empty() {
            ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaintWhileHidden);
        }
        for request in pending {
            let style = ctx.global_style();
            // Let a newly opened dialog or menu finish fading in: frames alone
            // pass quickly in an optimized build.
            let fade = style.animation_time + 0.15;
            let progress = self.started.entry(request.id).or_insert_with(|| {
                if let Some(view) = &request.view {
                    actions.open.push((request.id, view.clone()));
                }
                let hovers = request
                    .input
                    .iter()
                    .any(|step| step.action == PointerAction::Hover);
                Progress {
                    frames: 0,
                    settle: request.view.is_some() || unpainted,
                    seen: Instant::now(),
                    input: input_frames(&request.input, ctx.pixels_per_point()),
                    played: None,
                    // A tooltip appears only once the pointer has rested.
                    react: fade
                        + if hovers {
                            style.interaction.tooltip_delay + 0.1
                        } else {
                            0.0
                        },
                    captured: false,
                    captured_at: 0,
                    close: request.view.is_some(),
                }
            });
            progress.frames += 1;
            let wait = if progress.settle { SETTLE_FRAMES } else { 1 };
            let settled = request.view.is_none() || progress.seen.elapsed().as_secs_f32() > fade;
            if progress.frames >= wait && settled {
                let since_input = progress
                    .played
                    .map_or(f32::INFINITY, |at| at.elapsed().as_secs_f32());
                match progress.input.front() {
                    Some(Play::Settle) if since_input > fade => {
                        progress.input.pop_front();
                    }
                    // One request's input at a time.
                    Some(Play::Frame(_)) if self.next_input.is_empty() => {
                        if let Some(Play::Frame(events)) = progress.input.pop_front() {
                            self.next_input = events;
                        }
                        progress.played = Some(Instant::now());
                    }
                    None if !progress.captured && since_input > progress.react => {
                        progress.captured = true;
                        progress.captured_at = progress.frames;
                        capture(ctx, controller, request);
                    }
                    _ => {}
                }
            }
            // The screenshot is of the frame after the request; close after it.
            if progress.close && progress.captured && progress.frames >= progress.captured_at + 2 {
                progress.close = false;
                actions.close = true;
            }
            ctx.request_repaint();
        }
        actions
    }

    /// Adds the input being played to what the coming frame receives.
    pub fn inject(&mut self, raw_input: &mut egui::RawInput) {
        raw_input.events.append(&mut self.next_input);
    }

    /// Report a request that cannot be served, e.g. an unknown view.
    pub fn fail(&mut self, controller: &Controller, id: Uuid, error: String) {
        if let Some(progress) = self.started.get_mut(&id) {
            progress.captured = true;
            progress.close = false;
            progress.input.clear();
        }
        let rpc = controller.rpc();
        std::thread::spawn(move || {
            let _ = rpc.call::<serde_json::Value>(Command::CompleteScreenshot {
                id,
                error: Some(error),
            });
        });
    }
}

/// How to play the input. egui decides what is under the pointer from the
/// frame before, so a click takes a frame to arrive, one to press and one to
/// release. The next step then waits for what the click opened.
fn input_frames(input: &[ScreenshotInput], pixels_per_point: f32) -> VecDeque<Play> {
    let mut frames = VecDeque::new();
    for step in input {
        let pos = egui::pos2(step.x, step.y) / pixels_per_point;
        frames.push_back(Play::Frame(vec![egui::Event::PointerMoved(pos)]));
        let button = match step.action {
            PointerAction::Click => egui::PointerButton::Primary,
            PointerAction::RightClick => egui::PointerButton::Secondary,
            PointerAction::Hover => continue,
        };
        for pressed in [true, false] {
            frames.push_back(Play::Frame(vec![egui::Event::PointerButton {
                pos,
                button,
                pressed,
                modifiers: egui::Modifiers::NONE,
            }]));
        }
        frames.push_back(Play::Settle);
    }
    // The capture has its own wait after the last step.
    if frames.back() == Some(&Play::Settle) {
        frames.pop_back();
    }
    frames
}

fn capture(ctx: &egui::Context, controller: &Controller, request: &ScreenshotRequest) {
    let rpc = controller.rpc();
    let (id, path) = (request.id, request.path.clone());
    ctx.request_screenshot(move |image| {
        // Encoding a large frame takes a moment; keep it off the UI thread.
        std::thread::spawn(move || {
            let error = write_png(&image, &path).err().map(|e| format!("{e:#}"));
            let _ = rpc.call::<serde_json::Value>(Command::CompleteScreenshot { id, error });
        });
    });
}

fn write_png(image: &egui::ColorImage, path: &Path) -> Result<()> {
    let [width, height] = image.size;
    let mut rgba = Vec::with_capacity(width * height * 4);
    for pixel in &image.pixels {
        rgba.extend_from_slice(&pixel.to_srgba_unmultiplied());
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).with_context(|| format!("Create {}", parent.display()))?;
    }
    let directory = path.parent().unwrap_or(Path::new("."));
    let mut file = tempfile::NamedTempFile::new_in(directory)?;
    {
        let mut encoder = png::Encoder::new(&mut file, width as u32, height as u32);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header()?;
        writer.write_image_data(&rgba)?;
    }
    file.persist(path)
        .with_context(|| format!("Write {}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn played_input_right_clicks_and_clicks_what_the_screenshot_shows_at_that_pixel() {
        let ctx = egui::Context::default();
        let scale = 2.0;
        let mut chosen = 0;
        // Draws a frame and returns where the screenshot would show `label`.
        let mut draw = |events: Vec<egui::Event>, label: &str| {
            let mut frame = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(400.0, 300.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let target = ui.button("Target");
                    crate::shared::theme::context_menu(&target).show(|ui| {
                        if ui.button("Choose").clicked() {
                            chosen += 1;
                            ui.close();
                        }
                    });
                },
            );
            frame.textures_delta.clear();
            frame.shapes.iter().find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == label => {
                    let center = text.pos + text.galley.size() / 2.0;
                    Some((center.x * scale, center.y * scale))
                }
                _ => None,
            })
        };
        let mut play = |action, (x, y): (f32, f32), then: &str| {
            let step = ScreenshotInput { action, x, y };
            for play in input_frames(&[step], scale) {
                match play {
                    Play::Frame(events) => draw(events, then),
                    Play::Settle => unreachable!("a single step has nothing to wait for"),
                };
            }
            // The capture follows a pause, during which frames keep coming.
            draw(vec![], then);
            draw(vec![], then)
        };
        let target = play(PointerAction::Hover, (2.0, 2.0), "Target").unwrap();
        // Resting on the button opens nothing; right-clicking opens its menu.
        assert!(play(PointerAction::Hover, target, "Choose").is_none());
        let item = play(PointerAction::RightClick, target, "Choose").unwrap();
        assert!(play(PointerAction::Click, item, "Choose").is_none());
        assert_eq!(chosen, 1);
    }

    #[test]
    fn chained_steps_wait_for_what_the_previous_click_opened() {
        let step = |action| ScreenshotInput {
            action,
            x: 10.0,
            y: 20.0,
        };
        let plays = |input: &[ScreenshotInput]| {
            input_frames(input, 1.0)
                .iter()
                .map(|play| match play {
                    Play::Frame(_) => 'f',
                    Play::Settle => '|',
                })
                .collect::<String>()
        };
        use PointerAction::{Click, Hover, RightClick};
        assert_eq!(plays(&[step(RightClick), step(Click)]), "fff|fff");
        assert_eq!(plays(&[step(Click), step(Hover)]), "fff|f");
        assert_eq!(plays(&[step(Hover)]), "f");
    }

    #[test]
    fn writes_a_readable_png() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("nested/shot.png");
        let image = egui::ColorImage::new([3, 2], vec![egui::Color32::from_rgb(10, 20, 30); 6]);
        write_png(&image, &path).unwrap();
        let decoder =
            png::Decoder::new(std::io::BufReader::new(std::fs::File::open(&path).unwrap()));
        let mut reader = decoder.read_info().unwrap();
        let mut buffer = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut buffer).unwrap();
        assert_eq!((info.width, info.height), (3, 2));
        assert_eq!(&buffer[..4], &[10, 20, 30, 255]);
    }
}
