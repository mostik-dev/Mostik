//! A plugin's picture: what of it the contract checks without drawing it. Mostik decodes the
//! picture and draws it anew before it is shown, so only its size and form matter here.

use crate::limits::{MAX_ICON_BYTES, MAX_ICON_SIDE, MIN_ICON_SIDE};

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";

/// Why `icon` (a file in base64) is no picture of a plugin: a square PNG of
/// [`MIN_ICON_SIDE`] to [`MAX_ICON_SIDE`] pixels, at most [`MAX_ICON_BYTES`] large.
pub fn icon_problem(icon: &str) -> Option<String> {
    let Some(png) = icon_png(icon) else {
        return Some(format!(
            "not a PNG file of at most {} KB in base64",
            MAX_ICON_BYTES >> 10
        ));
    };
    // The header comes first: its length, `IHDR`, the width and the height.
    let side = |at: usize| {
        png.get(at..at + 4)
            .and_then(|b| b.try_into().ok())
            .map(u32::from_be_bytes)
    };
    match (png.get(12..16), side(16), side(20)) {
        (Some(b"IHDR"), Some(w), Some(h)) if w == h && (MIN_ICON_SIDE..=MAX_ICON_SIDE).contains(&w) => None,
        _ => Some(format!("not a square PNG of {MIN_ICON_SIDE} to {MAX_ICON_SIDE} pixels")),
    }
}

/// The PNG file of `icon`, when it is one in base64 within the size.
pub fn icon_png(icon: &str) -> Option<Vec<u8>> {
    // Four characters for three bytes, padding included.
    if icon.len() > MAX_ICON_BYTES.div_ceil(3) * 4 {
        return None;
    }
    decode(icon).filter(|b| b.len() <= MAX_ICON_BYTES && b.starts_with(PNG))
}

/// Standard base64 with its padding; nothing else (no line breaks, no other alphabet).
fn decode(s: &str) -> Option<Vec<u8>> {
    let bytes = s.as_bytes();
    if bytes.is_empty() || !bytes.len().is_multiple_of(4) {
        return None;
    }
    let value = |b: u8| match b {
        b'A'..=b'Z' => Some(b - b'A'),
        b'a'..=b'z' => Some(b - b'a' + 26),
        b'0'..=b'9' => Some(b - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    };
    let last = bytes.len() / 4 - 1;
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
    for (i, four) in bytes.as_chunks::<4>().0.iter().enumerate() {
        let pad = match (four[2], four[3]) {
            (b'=', b'=') => 2,
            (_, b'=') => 1,
            _ => 0,
        };
        if pad > 0 && i != last {
            return None;
        }
        let mut n = 0u32;
        for &b in &four[..4 - pad] {
            n = n << 6 | u32::from(value(b)?);
        }
        n <<= 6 * pad as u32;
        // The bits padding leaves over are zero: one file has one form.
        let three = n.to_be_bytes();
        let kept = 3 - pad;
        if three[1 + kept..].iter().any(|&b| b != 0) {
            return None;
        }
        out.extend_from_slice(&three[1..1 + kept]);
    }
    Some(out)
}

/// Standard base64: what [`decode`] reads.
#[cfg(any(test, feature = "guest"))]
pub(crate) fn encode(bytes: &[u8]) -> String {
    const ABC: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let sign = |c: &[u8], i: usize| {
        let n = (0..3).fold(0u32, |n, i| n << 8 | u32::from(c.get(i).copied().unwrap_or(0)));
        if i > c.len() {
            '='
        } else {
            ABC[(n >> (18 - 6 * i) & 63) as usize] as char
        }
    };
    let four = |c: &[u8]| (0..4).map(|i| sign(c, i)).collect::<String>();
    bytes.chunks(3).map(four).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A PNG header of `w` by `h` in base64: the start of a file is all that is read here.
    fn header(w: u32, h: u32) -> String {
        let mut png = PNG.to_vec();
        png.extend_from_slice(&13u32.to_be_bytes());
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&w.to_be_bytes());
        png.extend_from_slice(&h.to_be_bytes());
        png.extend_from_slice(&[8, 6, 0, 0, 0]);
        encode(&png)
    }

    #[test]
    fn base64_reads_as_written() {
        for bytes in [&b"f"[..], b"fo", b"foo", b"foob", b"\x00\xff\x10"] {
            assert_eq!(decode(&encode(bytes)).as_deref(), Some(bytes));
        }
        for bad in ["", "Zg=", "Zg==Zg==", "Zh==", "Zm\n8", "Zm8-", "===="] {
            assert_eq!(decode(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn a_picture_is_a_small_square_png() {
        assert_eq!(icon_problem(&header(64, 64)), None);
        assert_eq!(icon_problem(&header(256, 256)), None);
        for (w, h) in [(64, 32), (16, 16), (257, 257), (0, 0), (u32::MAX, u32::MAX)] {
            assert!(icon_problem(&header(w, h)).is_some(), "{w}x{h}");
        }
        assert!(icon_problem(&encode(b"GIF89a")).is_some());
        assert!(icon_problem(&encode(PNG)).is_some());
        let mut large = PNG.to_vec();
        large.resize(MAX_ICON_BYTES + 1, 0);
        assert!(icon_png(&encode(&large)).is_none());
    }
}
