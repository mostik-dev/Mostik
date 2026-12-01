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
}

impl Drawn {
    /// Draws `icon` (a file in base64) when it is not the one drawn last.
    pub(super) fn draw(&mut self, icon: Option<&str>) {
        let of = icon.map(|i| Sha256::digest(i.as_bytes()).into());
        if self.of != of {
            self.of = of;
            self.shown = icon.and_then(drawn);
        }
    }

    pub(super) fn shown(&self) -> Option<String> {
        self.shown.clone()
    }
}

/// The `data:` address of `icon` drawn anew; none when it does not decode.
fn drawn(icon: &str) -> Option<String> {
    let png = mostik_plugin_api::icon_png(icon).filter(|_| mostik_plugin_api::icon_problem(icon).is_none())?;
    let side = mostik_plugin_api::limits::MAX_ICON_SIDE;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(side);
    limits.max_image_height = Some(side);
    limits.max_alloc = Some(MAX_ALLOC);
    let mut reader = image::ImageReader::with_format(std::io::Cursor::new(png), image::ImageFormat::Png);
    reader.limits(limits);
    let picture = reader.decode().ok()?;
    let picture = picture.resize_exact(SIDE, SIDE, image::imageops::FilterType::Lanczos3);
    let mut out = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(picture.to_rgba8())
        .write_to(&mut out, image::ImageFormat::Png)
        .ok()?;
    let base64 = base64::engine::general_purpose::STANDARD.encode(out.into_inner());
    Some(format!("data:image/png;base64,{base64}"))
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
        let shown = drawn(&given).unwrap();
        let base64 = shown.strip_prefix("data:image/png;base64,").unwrap();
        let bytes = base64::engine::general_purpose::STANDARD.decode(base64).unwrap();
        let read = image::load_from_memory(&bytes).unwrap();
        assert_eq!((read.width(), read.height()), (SIDE, SIDE));
        assert_ne!(base64, given);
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
