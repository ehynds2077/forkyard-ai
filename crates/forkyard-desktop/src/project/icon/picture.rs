//! Reads an image file into the small square drawn as a project's icon.
use anyhow::{Context, Result, ensure};
use eframe::egui::{Color32, ColorImage};
use image::{DynamicImage, ImageReader, RgbaImage, imageops};
use resvg::{tiny_skia, usvg};
use std::{fs, io::Cursor, path::Path};

/// The files [`read`] can open.
pub const EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "gif", "webp", "ico", "icns", "svg"];
/// Sharp at every size an icon is drawn, on any screen.
const PIXELS: u32 = 128;
const MAX_BYTES: u64 = 30 * 1024 * 1024;

/// The longer side of an image, read from its header. A drawing beats any.
pub fn resolution(path: &Path) -> u32 {
    if is_svg(path) {
        return u32::MAX;
    }
    image::image_dimensions(path).map_or(0, |(width, height)| width.max(height))
}

fn is_svg(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("svg"))
}

pub fn read(path: &Path) -> Result<ColorImage> {
    let file = fs::metadata(path)?;
    ensure!(file.is_file(), "It is not a file");
    ensure!(
        file.len() <= MAX_BYTES,
        "It is larger than {} MB",
        MAX_BYTES / 1024 / 1024
    );
    let bytes = fs::read(path)?;
    let picture = if is_svg(path) {
        drawing(&bytes)?
    } else {
        let bytes = icns(&bytes).unwrap_or(&bytes);
        let picture = ImageReader::new(Cursor::new(bytes))
            .with_guessed_format()?
            .decode()?;
        premultiplied(picture)
    };
    square(picture)
}

/// Whether two icons are one picture, exported at different sizes.
pub fn alike(a: &ColorImage, b: &ColorImage) -> bool {
    let difference: u64 = a
        .pixels
        .iter()
        .zip(&b.pixels)
        .flat_map(|(a, b)| a.to_array().into_iter().zip(b.to_array()))
        .map(|(a, b)| u64::from(a.abs_diff(b)))
        .sum();
    difference < 4 * 4 * a.pixels.len() as u64
}

fn drawing(svg: &[u8]) -> Result<RgbaImage> {
    let tree = usvg::Tree::from_data(svg, &usvg::Options::default(), &usvg::Resolvers::default())?;
    let size = tree.size();
    // Larger than it is kept, because its margins are cut off.
    let scale = (4 * PIXELS) as f32 / size.width().max(size.height());
    let side = |length: f32| (length * scale).ceil().max(1.0) as u32;
    let (width, height) = (side(size.width()), side(size.height()));
    let mut pixels = tiny_skia::Pixmap::new(width, height).context("It has no size")?;
    let scale = tiny_skia::Transform::from_scale(scale, scale);
    resvg::render(&tree, scale, &mut pixels.as_mut());
    RgbaImage::from_raw(width, height, pixels.take()).context("It has no size")
}

/// The largest PNG in a macOS icon file, or none if this is not one.
fn icns(bytes: &[u8]) -> Option<&[u8]> {
    bytes.strip_prefix(b"icns")?;
    let mut largest: Option<&[u8]> = None;
    let mut at = 8;
    while let Some(header) = bytes.get(at..at + 8) {
        let length = u32::from_be_bytes([header[4], header[5], header[6], header[7]]) as usize;
        let Some(image) = bytes.get(at + 8..at + length.max(8)) else {
            break;
        };
        if image.starts_with(b"\x89PNG") && largest.is_none_or(|best| best.len() < image.len()) {
            largest = Some(image);
        }
        at += length.max(8);
    }
    largest
}

/// Colours weighted by their opacity, so that scaling does not darken edges.
fn premultiplied(picture: DynamicImage) -> RgbaImage {
    let mut picture = picture.into_rgba8();
    for pixel in picture.pixels_mut() {
        let [.., alpha] = pixel.0;
        for channel in &mut pixel.0[..3] {
            *channel = (u16::from(*channel) * u16::from(alpha) / 255) as u8;
        }
    }
    picture
}

/// Cuts off empty margins, so that every icon fills its place, and puts a
/// shape that would vanish into a light or a dark sidebar on a tile.
fn square(picture: RgbaImage) -> Result<ColorImage> {
    let (mut left, mut top, mut right, mut bottom) = (u32::MAX, u32::MAX, 0, 0);
    let mut solid = 0_u64;
    let mut light = 0_u64;
    for (x, y, pixel) in picture.enumerate_pixels() {
        let [red, green, blue, alpha] = pixel.0.map(u64::from);
        // Below this it is a shadow.
        if alpha >= 128 {
            (left, top) = (left.min(x), top.min(y));
            (right, bottom) = (right.max(x), bottom.max(y));
            solid += 1;
            light += (red * 3 + green * 6 + blue) / 10;
        }
    }
    ensure!(solid > 0, "Nothing in it can be seen");
    let (width, height) = (right - left + 1, bottom - top + 1);
    ensure!(
        width.max(height) * 5 <= width.min(height) * 8,
        "It is too wide or too tall for an icon"
    );
    let side = width.max(height);
    let light = light / solid;
    let bare = solid * 100 < u64::from(side) * u64::from(side) * 85;
    let tile = match light {
        _ if !bare => None,
        ..64 => Some(image::Rgba([255; 4])),
        225.. => Some(image::Rgba([32, 32, 36, 255])),
        _ => None,
    };
    let inner = if tile.is_some() {
        PIXELS * 3 / 4
    } else {
        PIXELS
    };
    let scaled = |length: u32| (length * inner / side).max(1);
    let cut = imageops::crop_imm(&picture, left, top, width, height).to_image();
    let shape = imageops::resize(
        &cut,
        scaled(width),
        scaled(height),
        imageops::FilterType::CatmullRom,
    );
    let mut icon = ColorImage::filled(
        [PIXELS as usize; 2],
        tile.map_or(Color32::TRANSPARENT, |tile| {
            Color32::from_rgb(tile[0], tile[1], tile[2])
        }),
    );
    let (x, y) = ((PIXELS - shape.width()) / 2, (PIXELS - shape.height()) / 2);
    for (column, row, pixel) in shape.enumerate_pixels() {
        let [red, green, blue, alpha] = pixel.0;
        let under = &mut icon[((x + column) as usize, (y + row) as usize)];
        *under = under.blend(Color32::from_rgba_premultiplied(red, green, blue, alpha));
    }
    Ok(icon)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    fn save(name: &str, bytes: &[u8]) -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(name);
        fs::write(&path, bytes).unwrap();
        (dir, path)
    }

    fn png(picture: &RgbaImage) -> Vec<u8> {
        let mut bytes = vec![];
        picture
            .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
            .unwrap();
        bytes
    }

    const MIDDLE: (usize, usize) = (PIXELS as usize / 2, PIXELS as usize / 2);

    #[test]
    fn the_margin_around_an_icon_is_cut_off() {
        let mut picture = RgbaImage::new(200, 200);
        for x in 50..150 {
            for y in 50..150 {
                picture.put_pixel(x, y, Rgba([200, 40, 40, 255]));
            }
        }
        let (_dir, path) = save("icon.png", &png(&picture));
        let icon = read(&path).unwrap();
        assert_eq!(icon.size, [PIXELS as usize; 2]);
        assert_eq!(icon[(0, 0)], Color32::from_rgb(200, 40, 40));
    }

    #[test]
    fn a_drawing_in_one_dark_colour_is_put_on_a_light_tile() {
        let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">
            <circle cx="12" cy="12" r="8"/></svg>"#;
        let (_dir, path) = save("icon.svg", svg.as_bytes());
        let icon = read(&path).unwrap();
        assert_eq!(icon[(0, 0)], Color32::WHITE);
        assert_eq!(icon[MIDDLE], Color32::BLACK);
        // One in a colour that shows on any background has none.
        let (_dir, path) = save(
            "icon.svg",
            svg.replace("<circle", "<circle fill=\"#e07020\"")
                .as_bytes(),
        );
        assert_eq!(read(&path).unwrap()[(0, 0)], Color32::TRANSPARENT);
    }

    #[test]
    fn a_mac_icon_file_gives_its_largest_image() {
        let image = |size, color| png(&RgbaImage::from_pixel(size, size, Rgba(color)));
        let mut noisy = RgbaImage::from_pixel(64, 64, Rgba([0, 90, 200, 255]));
        for x in 0..8 {
            noisy.put_pixel(x, x, Rgba([x as u8, 90, 200, 255]));
        }
        let mut file = b"icns\0\0\0\0".to_vec();
        for (kind, body) in [
            (b"TOC ", vec![0; 8]),
            (b"ic11", image(16, [200, 0, 0, 255])),
            (b"ic07", png(&noisy)),
        ] {
            file.extend(kind);
            file.extend((body.len() as u32 + 8).to_be_bytes());
            file.extend(body);
        }
        // A file cut short still gives what is there.
        file.extend(b"ic08\xff\xff\xff\xff");
        let (_dir, path) = save("Shop.icns", &file);
        assert_eq!(read(&path).unwrap()[MIDDLE], Color32::from_rgb(0, 90, 200));
    }

    #[test]
    fn one_picture_at_two_sizes_is_alike_and_another_is_not() {
        let icon = |size, color| {
            let picture = RgbaImage::from_fn(size, size, |x, y| {
                let middle = (size / 4..size * 3 / 4).contains(&x) && y > size / 2;
                Rgba(if middle { [250, 250, 250, 255] } else { color })
            });
            let (_dir, path) = save("icon.png", &png(&picture));
            read(&path).unwrap()
        };
        let green = [20, 160, 90, 255];
        assert!(alike(&icon(512, green), &icon(64, green)));
        assert!(!alike(&icon(512, green), &icon(512, [90, 60, 220, 255])));
    }

    #[test]
    fn a_wordmark_and_an_empty_image_are_not_icons() {
        let wide = RgbaImage::from_pixel(300, 60, Rgba([9, 90, 200, 255]));
        for picture in [wide, RgbaImage::new(64, 64)] {
            let (_dir, path) = save("logo.png", &png(&picture));
            assert!(read(&path).is_err());
        }
        let (_dir, path) = save("logo.png", b"not an image");
        assert!(read(&path).is_err());
    }
}
