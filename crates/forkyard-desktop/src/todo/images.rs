//! The images of a list of todos: choosing new ones, and the small pictures
//! of those attached. Reading, decoding and encoding happen on other threads.
use crate::{settings::view::todos_scale, shared::theme};
use anyhow::{Context, Result, ensure};
use eframe::egui;
use forkyard_core::{ImageFormat, MAX_TODO_IMAGE_BYTES, MAX_TODO_IMAGES, TodoImage};
use forkyard_protocol::backend::{MAX_NEW_TODO_IMAGES_BYTES, NewTodoImage};
use image::{DynamicImage, ImageDecoder, ImageReader, RgbaImage};
use std::{
    collections::HashMap,
    io::Cursor,
    path::{Path, PathBuf},
    sync::mpsc,
};
use uuid::Uuid;

/// What an image is being attached to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Place {
    /// The new item being written.
    Draft,
    Item(Uuid),
}

/// An image chosen but not yet saved with its todo.
#[derive(Clone, Debug)]
pub struct NewImage {
    /// Names its thumbnail. The backend gives the saved image an ID of its own.
    pub id: Uuid,
    pub file: NewTodoImage,
}

/// Images that were read for a place, and why any others were not.
pub struct Arrived {
    pub place: Place,
    pub images: Vec<NewImage>,
    pub error: Option<String>,
}

enum Thumbnail {
    Loading,
    Ready(egui::TextureHandle),
    /// The file is missing or cannot be decoded.
    Failed,
}

enum Message {
    Picked(Place, Vec<PathBuf>),
    Read(Place, Result<(NewTodoImage, egui::ColorImage)>),
    /// Every image of one choice has been read.
    Done(Place),
    Thumbnail(Uuid, Result<egui::ColorImage>),
}

pub struct Images {
    /// The workspace's data folder, which has the saved images.
    root: PathBuf,
    thumbnails: HashMap<Uuid, Thumbnail>,
    /// Saved images being decoded.
    loading: usize,
    /// Choices being read, by where their images go.
    reading: Vec<Place>,
    picking: bool,
    sender: mpsc::Sender<Message>,
    receiver: mpsc::Receiver<Message>,
}

impl Default for Images {
    fn default() -> Self {
        Self::new(PathBuf::new())
    }
}

/// A large screenshot takes tens of megabytes to decode, so only a few at once.
const MAX_LOADING: usize = 2;
/// The height of a thumbnail, before the size chosen for the Todos tab. Its width follows the image's, within limits.
const HEIGHT: f32 = 52.0;
/// The longer side of the picture a thumbnail is drawn from, for sharp screens.
const PIXELS: u32 = 256;

impl Images {
    pub fn new(root: PathBuf) -> Self {
        let (sender, receiver) = mpsc::channel();
        Self {
            root,
            thumbnails: HashMap::new(),
            loading: 0,
            reading: vec![],
            picking: false,
            sender,
            receiver,
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Whether images chosen for a place are still being read.
    pub fn reading(&self, place: Place) -> bool {
        self.reading.contains(&place)
    }

    /// Asks for image files with the system's dialog.
    pub fn pick(&mut self, ctx: &egui::Context, place: Place) {
        if std::mem::replace(&mut self.picking, true) {
            return;
        }
        let (sender, ctx) = (self.sender.clone(), ctx.clone());
        std::thread::spawn(move || {
            let files = rfd::FileDialog::new()
                .set_title("Attach images")
                .add_filter("Images", &["png", "jpg", "jpeg", "gif", "webp"])
                .pick_files();
            let _ = sender.send(Message::Picked(place, files.unwrap_or_default()));
            ctx.request_repaint();
        });
    }

    pub fn read_files(&mut self, ctx: &egui::Context, place: Place, files: Vec<PathBuf>) {
        self.read(ctx, place, files, |path| read_file(&path));
    }

    /// Reads the images pasted in this frame, if there were any.
    pub fn paste(&mut self, ui: &egui::Ui, place: Place) {
        let mut pasted = vec![];
        ui.input_mut(|input| {
            input.events.retain(|event| match event {
                egui::Event::PasteImage(image) => {
                    pasted.push(image.clone());
                    false
                }
                _ => true,
            });
        });
        if !pasted.is_empty() {
            self.read(ui.ctx(), place, pasted, |image| read_pasted(&image));
        }
    }

    fn read<T: Send + 'static>(
        &mut self,
        ctx: &egui::Context,
        place: Place,
        sources: Vec<T>,
        read: fn(T) -> Result<NewTodoImage>,
    ) {
        self.reading.push(place);
        let (sender, ctx) = (self.sender.clone(), ctx.clone());
        std::thread::spawn(move || {
            for source in sources {
                let image = read(source).and_then(|file| {
                    let thumbnail = thumbnail(&file.data)
                        .with_context(|| format!("{} could not be opened", file.name))?;
                    Ok((file, thumbnail))
                });
                let _ = sender.send(Message::Read(place, image));
            }
            let _ = sender.send(Message::Done(place));
            ctx.request_repaint();
        });
    }

    /// What has been read since this was last called.
    pub fn poll(&mut self, ctx: &egui::Context) -> Vec<Arrived> {
        let mut arrived: Vec<Arrived> = vec![];
        while let Ok(message) = self.receiver.try_recv() {
            match message {
                Message::Picked(place, files) => {
                    self.picking = false;
                    if !files.is_empty() {
                        self.read_files(ctx, place, files);
                    }
                }
                Message::Read(place, image) => {
                    let index = arrived.iter().position(|a| a.place == place);
                    let index = index.unwrap_or_else(|| {
                        arrived.push(Arrived {
                            place,
                            images: vec![],
                            error: None,
                        });
                        arrived.len() - 1
                    });
                    match image {
                        Ok((file, picture)) => {
                            let id = Uuid::new_v4();
                            self.show(ctx, id, Ok(picture));
                            arrived[index].images.push(NewImage { id, file });
                        }
                        Err(error) => arrived[index].error = Some(format!("{error:#}")),
                    }
                }
                Message::Done(place) => {
                    if let Some(index) = self.reading.iter().position(|p| *p == place) {
                        self.reading.remove(index);
                    }
                }
                Message::Thumbnail(id, picture) => {
                    self.loading = self.loading.saturating_sub(1);
                    self.show(ctx, id, picture);
                }
            }
        }
        arrived
    }

    fn show(&mut self, ctx: &egui::Context, id: Uuid, picture: Result<egui::ColorImage>) {
        let thumbnail = match picture {
            Ok(picture) => Thumbnail::Ready(ctx.load_texture(
                format!("todo-image-{id}"),
                picture,
                egui::TextureOptions::LINEAR,
            )),
            Err(_) => Thumbnail::Failed,
        };
        self.thumbnails.insert(id, thumbnail);
    }

    /// Starts reading a saved image the first time it is on screen.
    fn load(&mut self, ctx: &egui::Context, image: &TodoImage) {
        if self.thumbnails.contains_key(&image.id) || self.loading >= MAX_LOADING {
            return;
        }
        self.loading += 1;
        self.thumbnails.insert(image.id, Thumbnail::Loading);
        let (id, path) = (image.id, image.path(&self.root));
        let (sender, ctx) = (self.sender.clone(), ctx.clone());
        std::thread::spawn(move || {
            let picture = std::fs::read(path)
                .map_err(Into::into)
                .and_then(|bytes| thumbnail(&bytes));
            let _ = sender.send(Message::Thumbnail(id, picture));
            ctx.request_repaint();
        });
    }

    /// The images saved with a todo. Clicking one opens it in the system's viewer.
    pub fn saved(&mut self, ui: &mut egui::Ui, images: &[TodoImage]) {
        strip(ui, |ui| {
            for image in images {
                let response = self.saved_thumbnail(ui, image);
                if response.clicked() {
                    let _ = open::that_detached(image.path(&self.root));
                }
            }
        });
    }

    /// The images of an item being written, saved ones first, each with a
    /// button to take it off. Returns the one whose button was clicked.
    pub fn editable(
        &mut self,
        ui: &mut egui::Ui,
        saved: &[&TodoImage],
        new: &[NewImage],
    ) -> Option<Uuid> {
        let mut removed = None;
        if saved.is_empty() && new.is_empty() {
            return removed;
        }
        strip(ui, |ui| {
            for image in saved {
                let response = self.saved_thumbnail(ui, image);
                if remove_button(ui, response.rect, image.id, &image.name) {
                    removed = Some(image.id);
                } else if response.clicked() {
                    let _ = open::that_detached(image.path(&self.root));
                }
            }
            for image in new {
                let picture = self.thumbnails.get(&image.id);
                let response = paint(ui, picture, &image.file.name, egui::Sense::hover());
                if remove_button(ui, response.rect, image.id, &image.file.name) {
                    removed = Some(image.id);
                }
            }
        });
        removed
    }

    fn saved_thumbnail(&mut self, ui: &mut egui::Ui, image: &TodoImage) -> egui::Response {
        let picture = self.thumbnails.get(&image.id);
        let response = paint(ui, picture, &image.name, egui::Sense::click());
        if ui.is_rect_visible(response.rect) {
            self.load(ui.ctx(), image);
        }
        response.on_hover_cursor(egui::CursorIcon::PointingHand)
    }
}

/// Adds images to those waiting to be saved with an item that already has
/// `saved` others. Returns why any were left out.
pub fn accept(waiting: &mut Vec<NewImage>, saved: usize, images: Vec<NewImage>) -> Option<String> {
    let mut error = None;
    for image in images {
        let size = waiting.iter().map(|w| w.file.data.len()).sum::<usize>();
        if saved + waiting.len() >= MAX_TODO_IMAGES {
            error = Some(format!("Attach up to {MAX_TODO_IMAGES} images to one item"));
        } else if size + image.file.data.len() > MAX_NEW_TODO_IMAGES_BYTES {
            error = Some(format!(
                "Attach up to {} MB of images at a time",
                MAX_NEW_TODO_IMAGES_BYTES / 1024 / 1024
            ));
        } else {
            waiting.push(image);
        }
    }
    error
}

fn strip(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    let z = todos_scale(ui.ctx());
    ui.add_space(2.0 * z);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0) * z;
        add(ui);
    });
    ui.add_space(2.0 * z);
}

/// One thumbnail, or the space for it until it has loaded.
fn paint(
    ui: &mut egui::Ui,
    thumbnail: Option<&Thumbnail>,
    name: &str,
    sense: egui::Sense,
) -> egui::Response {
    let texture = match thumbnail {
        Some(Thumbnail::Ready(texture)) => Some(texture),
        _ => None,
    };
    let aspect = texture.map_or(1.4, |texture| texture.aspect_ratio());
    let width = (HEIGHT * aspect).clamp(40.0, 110.0);
    let z = todos_scale(ui.ctx());
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, HEIGHT) * z, sense);
    let failed = matches!(thumbnail, Some(Thumbnail::Failed));
    if ui.is_rect_visible(rect) {
        if let Some(texture) = texture {
            // An image too wide or too tall for the limits is cropped to its middle.
            let shown = width / HEIGHT;
            let size = if aspect > shown {
                egui::vec2(shown / aspect, 1.0)
            } else {
                egui::vec2(1.0, aspect / shown)
            };
            let uv = egui::Rect::from_center_size(egui::pos2(0.5, 0.5), size);
            ui.painter().add(
                egui::epaint::RectShape::filled(rect, 6, egui::Color32::WHITE)
                    .with_texture(texture.id(), uv),
            );
        } else {
            ui.painter().rect_filled(rect, 6, theme::canvas());
            let color = if failed {
                theme::wait()
            } else {
                theme::subtle()
            };
            paint_icon(ui.painter(), rect.center(), z, color);
        }
        let border = if response.hovered() && response.sense.senses_click() {
            theme::accent()
        } else {
            theme::edge()
        };
        ui.painter().rect_stroke(
            rect,
            6,
            egui::Stroke::new(1.0, border),
            egui::StrokeKind::Inside,
        );
    }
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Image, ui.is_enabled(), format!("Image: {name}"))
    });
    if failed {
        response.on_hover_text(format!("{name} could not be opened"))
    } else {
        response.on_hover_text(name)
    }
}

/// The × on the corner of a thumbnail.
fn remove_button(ui: &egui::Ui, thumbnail: egui::Rect, id: Uuid, name: &str) -> bool {
    let z = todos_scale(ui.ctx());
    let center = thumbnail.right_top() + egui::vec2(-10.0, 10.0) * z;
    let response = ui.interact(
        egui::Rect::from_center_size(center, egui::Vec2::splat(20.0 * z)),
        ui.scope_id().with(("remove", id)),
        egui::Sense::click(),
    );
    let color = if response.hovered() || response.has_focus() {
        theme::title()
    } else {
        theme::subtle()
    };
    ui.painter().circle(
        center,
        7.5 * z,
        theme::inset(),
        egui::Stroke::new(1.0, theme::edge()),
    );
    for x in [-2.5, 2.5] {
        ui.painter().line_segment(
            [
                center + egui::vec2(x, -2.5) * z,
                center + egui::vec2(-x, 2.5) * z,
            ],
            egui::Stroke::new(1.3 * z, color),
        );
    }
    let label = format!("Remove {name}");
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), &label));
    response.on_hover_text(label).clicked()
}

/// A framed picture of a hill under the sun, drawn `z` times its usual size.
pub fn paint_icon(painter: &egui::Painter, center: egui::Pos2, z: f32, color: egui::Color32) {
    let stroke = egui::Stroke::new(1.2 * z, color);
    let frame = egui::Rect::from_center_size(center, egui::vec2(15.0, 12.0) * z);
    painter.rect_stroke(frame, 2.0 * z, stroke, egui::StrokeKind::Inside);
    painter.circle_filled(center + egui::vec2(-3.4, -2.2) * z, 1.3 * z, color);
    painter.line(
        [
            (-6.0, 4.0),
            (-2.5, 0.5),
            (0.0, 2.6),
            (3.0, -1.2),
            (6.2, 2.4),
        ]
        .map(|(x, y)| center + egui::vec2(x, y) * z)
        .to_vec(),
        stroke,
    );
}

fn read_file(path: &Path) -> Result<NewTodoImage> {
    let name = path
        .file_name()
        .map_or("Image".into(), |name| name.to_string_lossy().into_owned());
    let read = || format!("Read {name}");
    let size = std::fs::metadata(path).with_context(read)?.len();
    ensure!(
        size <= MAX_TODO_IMAGE_BYTES as u64,
        "{name} is larger than {} MB",
        MAX_TODO_IMAGE_BYTES / 1024 / 1024
    );
    let data = std::fs::read(path).with_context(read)?;
    ensure!(
        ImageFormat::of(&data).is_some(),
        "{name} is not a PNG, JPEG, GIF or WebP image"
    );
    Ok(NewTodoImage { name, data })
}

/// A copied image has no file, so it is saved as a PNG.
fn read_pasted(image: &egui::ColorImage) -> Result<NewTodoImage> {
    let data = png(image)?;
    ensure!(
        data.len() <= MAX_TODO_IMAGE_BYTES,
        "The copied image is larger than {} MB",
        MAX_TODO_IMAGE_BYTES / 1024 / 1024
    );
    Ok(NewTodoImage {
        name: "Pasted image.png".into(),
        data,
    })
}

pub fn png(image: &egui::ColorImage) -> Result<Vec<u8>> {
    let [width, height] = image.size;
    let pixels = image
        .pixels
        .iter()
        .flat_map(|pixel| pixel.to_srgba_unmultiplied())
        .collect();
    let picture = RgbaImage::from_raw(width as u32, height as u32, pixels)
        .context("The copied image is incomplete")?;
    let mut data = vec![];
    picture.write_to(&mut Cursor::new(&mut data), image::ImageFormat::Png)?;
    Ok(data)
}

fn thumbnail(bytes: &[u8]) -> Result<egui::ColorImage> {
    let mut decoder = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()?
        .into_decoder()?;
    // A photo can be stored on its side, with a note of which way is up.
    let orientation = decoder.orientation()?;
    let mut picture = DynamicImage::from_decoder(decoder)?;
    if picture.width().max(picture.height()) > PIXELS {
        picture = picture.thumbnail(PIXELS, PIXELS);
    }
    picture.apply_orientation(orientation);
    let picture = picture.to_rgba8();
    Ok(egui::ColorImage::from_rgba_unmultiplied(
        [picture.width() as usize, picture.height() as usize],
        picture.as_raw(),
    ))
}
