//! A plugin's picture as the page gets it. The file is the plugin's, so the page never gets it: it
//! is decoded here, within bounds, and drawn anew in one size.

use base64::Engine;
use sha2::{Digest, Sha256};

/// The side of the picture the page gets: what it shows at 32 pixels stays sharp on a dense screen.
const SIDE: u32 = 96;
/// The most memory decoding one may take: a picture of the largest side, with room to spare.
const MAX_ALLOC: u64 = 4 * 1024 * 1024;

/// The picture drawn from a record's, kept until the record has another.
#[derive(Debug, Default)]
pub(super) struct Drawn {
    of: Option<[u8; 32]>,
    shown: Option<String>,
    plain: bool,
}

impl Drawn {
    /// Draws `icon` (a file in base64) when it is not the one drawn last.
    pub(super) fn draw(&mut self, icon: Option<&str>) {
        let of = icon.map(|i| Sha256::digest(i.as_bytes()).into());
        if self.of != of {
            self.of = of;
            let drawn = icon.and_then(drawn);
            self.plain = drawn.as_ref().is_some_and(|d| d.1);
            self.shown = drawn.map(|d| d.0);
        }
    }

    pub(super) fn shown(&self) -> Option<String> {
        self.shown.clone()
    }

    pub(super) fn plain(&self) -> bool {
        self.plain
    }
}

/// The darkest a pixel of a shape may not be and how much of it must be seen through, in parts of
/// 255 and in percent: black on nothing, as the signs of the interface are drawn.
const PLAIN_DARK: u8 = 24;
const PLAIN_CLEAR: usize = 10;

/// Whether `picture` is only a shape: all that is seen of it is black, on nothing.
fn plain(picture: &image::RgbaImage) -> bool {
    let seen = |p: &image::Rgba<u8>| p[3] > 8;
    let clear = picture.pixels().filter(|p| !seen(p)).count();
    let all = (picture.width() * picture.height()) as usize;
    let mut shape = picture.pixels().filter(|p| seen(p)).peekable();
    shape.peek().is_some()
        && clear * 100 >= all * PLAIN_CLEAR
        && shape.all(|p| p.0[..3].iter().all(|c| *c <= PLAIN_DARK))
}

/// The PNG file `png` drawn as a manifest's picture is: the catalog's pictures are those of the
/// plugins' manifests.
pub(super) fn of_png(png: &[u8]) -> Option<(String, bool)> {
    drawn(&base64::engine::general_purpose::STANDARD.encode(png))
}

/// The `data:` address of `icon` drawn anew, and whether it is only a shape; none when it does not
/// decode.
fn drawn(icon: &str) -> Option<(String, bool)> {
    let (picture, plain) = picture(icon)?;
    let base64 = base64::engine::general_purpose::STANDARD.encode(png(&picture)?);
    Some((format!("data:image/png;base64,{base64}"), plain))
}

/// The colour a picture that is only a shape takes in a window of the system: that of the text there.
const SHAPE: [u8; 3] = [0xd1, 0xd2, 0xd3];

/// `icon` drawn anew as a PNG file for a window of the system (`window.rs`): a shape in the colour of its
/// text, since the window is dark.
pub(super) fn for_window(icon: &str) -> Option<Vec<u8>> {
    let (mut picture, plain) = picture(icon)?;
    if plain {
        for pixel in picture.pixels_mut() {
            pixel.0[..3].copy_from_slice(&SHAPE);
        }
    }
    png(&picture)
}

/// `icon` decoded within bounds and drawn in [`SIDE`], and whether it is only a shape.
fn picture(icon: &str) -> Option<(image::RgbaImage, bool)> {
    let png = mostik_plugin_api::icon_png(icon).filter(|_| mostik_plugin_api::icon_problem(icon).is_none())?;
    let side = mostik_plugin_api::limits::MAX_ICON_SIDE;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(side);
    limits.max_image_height = Some(side);
    limits.max_alloc = Some(MAX_ALLOC);
    let mut reader = image::ImageReader::with_format(std::io::Cursor::new(png), image::ImageFormat::Png);
    reader.limits(limits);
    let picture = reader.decode().ok()?;
    let plain = plain(&picture.to_rgba8());
    let picture = picture.resize_exact(SIDE, SIDE, image::imageops::FilterType::Lanczos3);
    Some((picture.to_rgba8(), plain))
}

fn png(picture: &image::RgbaImage) -> Option<Vec<u8>> {
    let mut out = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(picture.clone())
        .write_to(&mut out, image::ImageFormat::Png)
        .ok()?;
    Some(out.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(side: u32) -> String {
        let mut out = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgba8(side, side)
            .write_to(&mut out, image::ImageFormat::Png)
            .unwrap();
        base64::engine::general_purpose::STANDARD.encode(out.into_inner())
    }

    #[test]
    fn a_picture_is_drawn_anew_in_one_size() {
        let given = picture(48);
        let (shown, _) = drawn(&given).unwrap();
        let base64 = shown.strip_prefix("data:image/png;base64,").unwrap();
        let bytes = base64::engine::general_purpose::STANDARD.decode(base64).unwrap();
        let read = image::load_from_memory(&bytes).unwrap();
        assert_eq!((read.width(), read.height()), (SIDE, SIDE));
        assert_ne!(base64, given);
    }

    #[test]
    fn a_black_shape_on_nothing_is_drawn_as_the_text_is() {
        let made = |of: fn(u32, u32) -> [u8; 4]| image::RgbaImage::from_fn(64, 64, |x, y| image::Rgba(of(x, y)));
        assert!(plain(&made(|x, _| [0, 0, 0, if x < 32 { 255 } else { 0 }])));
        // A soft edge too, and what colour the clear part has does not matter.
        assert!(plain(&made(|x, _| if x < 32 {
            [10, 10, 10, (x * 8) as u8]
        } else {
            [255, 0, 0, 0]
        })));
        assert!(!plain(&made(|_, _| [0, 0, 0, 0])));
        assert!(!plain(&made(|_, _| [0, 0, 0, 255])));
        assert!(!plain(&made(|x, _| [200, 0, 0, if x < 32 { 255 } else { 0 }])));
    }

    #[test]
    fn what_is_no_picture_is_not_drawn() {
        assert_eq!(drawn("nonsense"), None);
        assert_eq!(drawn(&picture(16)), None);
        assert_eq!(drawn(&picture(512)), None);
        // A header of a picture with nothing behind it.
        let cut: String = picture(64).chars().take(44).collect();
        assert_eq!(drawn(&cut), None);
    }

    #[test]
    fn a_record_s_new_picture_replaces_the_old() {
        let mut icon = Drawn::default();
        icon.draw(None);
        assert_eq!(icon.shown(), None);
        icon.draw(Some(&picture(64)));
        assert!(icon.shown().is_some());
        icon.draw(Some("nonsense"));
        assert_eq!(icon.shown(), None);
    }
}
