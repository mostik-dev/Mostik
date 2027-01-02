//! What a look draws with that is its own: colours, set to the user's theme by Mostik, and outlines, of which
//! Mostik makes the pictures itself.
//!
//! A colour of a plugin is only a wish. [`tone`] moves it toward the ground of the theme till the text of the theme
//! reads on it as well as on that ground, and till it stands out of what lies under it by little: it is a ground,
//! not a picture, and what a shape draws by it is too faint to be taken for a mark or a word of Mostik's.
//!
//! An outline is SVG path data. [`Outline::parse`] reads its commands and numbers and nothing else, and
//! [`Outline::svg`] writes a picture of them from Mostik's own text: of what the plugin wrote only these and its colours
//! reach a style or a picture.

use serde::{Deserialize, Serialize};

use super::Shadow;
use crate::limits;

/// A colour: red, green and blue.
pub type Rgb = [u8; 3];

/// A colour as a scene and a theme have it: `#rrggbb`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Color(pub Rgb);

impl Color {
    /// Of a number as it is written: `Color::rgb(0xff8a2a)`.
    pub const fn rgb(v: u32) -> Self {
        let [_, r, g, b] = v.to_be_bytes();
        Self([r, g, b])
    }

    /// This one with `part` (0 to 1) of `other` in it.
    pub fn mix(self, other: Self, part: f64) -> Self {
        Self(mix(self.0, other.0, part))
    }
}

impl TryFrom<String> for Color {
    type Error = &'static str;

    fn try_from(s: String) -> Result<Self, Self::Error> {
        parse_hex(&s).map(Self).ok_or("a colour is #rrggbb")
    }
}

impl From<Color> for String {
    fn from(c: Color) -> Self {
        hex(c.0)
    }
}

/// What is drawn of colours: one all over it, or from one to the next.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Ground {
    /// One to four.
    pub colors: Vec<Color>,
    /// Where they go, in degrees as in CSS: 180 from the top down.
    #[serde(default)]
    pub angle: u16,
}

impl Ground {
    pub fn new(colors: impl Into<Vec<Color>>, angle: u16) -> Self {
        Self {
            colors: colors.into(),
            angle,
        }
    }

    /// Its colours and those between them: what is over it may lie on any.
    pub fn shades(&self) -> Vec<Color> {
        self.steps(BETWEEN)
    }

    /// The same, by `n` from one of its colours to the next.
    pub(crate) fn steps(&self, n: u8) -> Vec<Color> {
        match self.colors.as_slice() {
            [one] => vec![*one],
            all => all
                .windows(2)
                .flat_map(|p| steps(p[0].0, p[1].0, n))
                .map(Color)
                .collect(),
        }
    }

    /// Why it is refused.
    pub fn problem(&self) -> Option<&'static str> {
        let fits = (1..=limits::MAX_GROUND_COLORS).contains(&self.colors.len()) && self.angle < 360;
        (!fits).then_some("a ground has one to four colours, at an angle under 360")
    }
}

impl From<Color> for Ground {
    fn from(c: Color) -> Self {
        Self::new([c], 0)
    }
}

/// How well text must read on a ground, and on what the theme itself has under it as well as there.
pub const MIN_INK: f64 = 4.5;
/// How far a ground of a look may stand out of what lies under it: the chat, or its backdrop.
pub const MAX_GROUND: f64 = 2.0;
/// How far a shape may stand out of what lies under it: of a look, or of the texture of a backdrop.
pub const MAX_TEXTURE: f64 = 1.4;

/// `#rrggbb`, and nothing else.
pub fn parse_hex(s: &str) -> Option<Rgb> {
    let hex = s
        .strip_prefix('#')
        .filter(|h| h.len() == 6 && h.bytes().all(|b| b.is_ascii_hexdigit()))?;
    let byte = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok();
    Some([byte(0)?, byte(2)?, byte(4)?])
}

pub fn hex(c: Rgb) -> String {
    format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2])
}

/// How much light a part of a colour gives. Asked thousands of times as a scene is set to a theme: worked out once.
fn linear(c: u8) -> f64 {
    static ALL: std::sync::OnceLock<Vec<f64>> = std::sync::OnceLock::new();
    let of = |c: u8| {
        let c = f64::from(c) / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    ALL.get_or_init(|| (0..=u8::MAX).map(of).collect())[usize::from(c)]
}

/// The relative luminance of WCAG.
pub fn luminance(c: Rgb) -> f64 {
    0.2126 * linear(c[0]) + 0.7152 * linear(c[1]) + 0.0722 * linear(c[2])
}

/// The contrast ratio of WCAG, from 1 to 21.
pub fn contrast(a: Rgb, b: Rgb) -> f64 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// `a` with `t` of `b` in it.
pub fn mix(a: Rgb, b: Rgb, t: f64) -> Rgb {
    let one = |i: usize| {
        (f64::from(a[i]) * (1.0 - t) + f64::from(b[i]) * t)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    [one(0), one(1), one(2)]
}

/// `c` as near as it reads on every one of `grounds`: as well as `strong`, the strong text of the theme, does, if not at
/// [`MIN_INK`].
pub fn ink_on(c: Rgb, strong: Rgb, grounds: &[Rgb]) -> Rgb {
    let reads = |c: Rgb| {
        grounds
            .iter()
            .all(|g| contrast(c, *g) >= MIN_INK.min(contrast(strong, *g)) - 1e-9)
    };
    (0..=20)
        .map(|k| mix(c, strong, f64::from(k) / 20.0))
        .find(|c| reads(*c))
        .unwrap_or(strong)
}

/// The darkest of `colors` and the lightest: what stands out of all of them the most stands out of these.
pub fn ends(colors: impl Iterator<Item = Rgb> + Clone) -> Vec<Rgb> {
    let by_light = |a: &Rgb, b: &Rgb| luminance(*a).total_cmp(&luminance(*b));
    colors
        .clone()
        .min_by(by_light)
        .into_iter()
        .chain(colors.max_by(by_light))
        .collect()
}

/// Those of `colors` that no other is lighter than in red, in green and in blue, and those that none is darker than: whatever
/// is laid over all of them alike, the lightest and the darkest come of these.
pub fn edges(mut colors: Vec<Rgb>) -> Vec<Rgb> {
    let sum = |c: &Rgb| c.iter().map(|v| u32::from(*v)).sum::<u32>();
    let over = |a: &Rgb, b: &Rgb| a != b && a.iter().zip(b).all(|(a, b)| a >= b);
    colors.sort_unstable_by_key(|c| (sum(c), *c));
    colors.dedup();
    let (mut light, mut dark): (Vec<Rgb>, Vec<Rgb>) = (Vec::new(), Vec::new());
    // One over another has a larger sum: it comes after it.
    for c in colors.iter().rev() {
        if !light.iter().any(|o| over(o, c)) {
            light.push(*c);
        }
    }
    for c in &colors {
        if !dark.iter().any(|o| over(c, o)) && !light.contains(c) {
            dark.push(*c);
        }
    }
    dark.extend(light);
    dark
}

/// Whether going from `a` to `b` and back again and again is seen as flashes, where it is large: as WCAG has them, by a
/// tenth of the most light there is where the darker is not light itself, or to a strong red.
pub fn flashes(a: Rgb, b: Rgb) -> bool {
    let (la, lb) = (luminance(a), luminance(b));
    let red = |c: Rgb| {
        let [r, g, b] = c.map(linear);
        (r >= 0.8 * (r + g + b), (r - g - b).max(0.0))
    };
    let ((ra, a), (rb, b)) = (red(a), red(b));
    ((la - lb).abs() >= 0.1 && la.min(lb) < 0.8) || ((ra || rb) && (a - b).abs() > 1.0 / 16.0)
}

/// The colours from `a` to `b`, as a gradient between them has, or `b` as it comes over `a`.
pub fn shades(a: Rgb, b: Rgb) -> impl Iterator<Item = Rgb> {
    steps(a, b, BETWEEN)
}

const BETWEEN: u8 = 8;

fn steps(a: Rgb, b: Rgb, n: u8) -> impl Iterator<Item = Rgb> {
    (0..=n).map(move |k| mix(a, b, f64::from(k) / f64::from(n)))
}

/// An outline: SVG path data Mostik has read.
#[derive(Debug, Clone, PartialEq)]
pub struct Outline(Vec<(u8, Vec<f32>)>);

/// How many numbers each command of a path takes.
fn arity(command: u8) -> Option<usize> {
    Some(match command.to_ascii_uppercase() {
        b'Z' => 0,
        b'H' | b'V' => 1,
        b'M' | b'L' | b'T' => 2,
        b'S' | b'Q' => 4,
        b'C' => 6,
        b'A' => 7,
        _ => return None,
    })
}

impl Outline {
    /// The path of `d`, within a picture of `size`; why it is refused else. Commands and numbers only, the numbers
    /// near the picture, few of them, few parts.
    pub fn parse(d: &str, size: [u16; 2]) -> Result<Self, &'static str> {
        if d.len() > limits::MAX_PATH_BYTES {
            return Err("a path is too long");
        }
        let bound = f32::from(size[0].max(size[1])) * 2.0;
        let mut segments: Vec<(u8, Vec<f32>)> = Vec::new();
        let mut rest = d.as_bytes();
        let mut command: Option<u8> = None;
        let (mut numbers, mut parts) = (0usize, 0usize);
        loop {
            while let [b' ' | b',' | b'\t' | b'\n' | b'\r', tail @ ..] = rest {
                rest = tail;
            }
            let Some(&next) = rest.first() else { break };
            let c = if next.is_ascii_alphabetic() {
                rest = &rest[1..];
                arity(next).ok_or("a path has only the commands of SVG")?;
                next
            } else {
                // Numbers go on the command before: an `M` goes on as an `L`.
                match command.ok_or("a path begins with a command")? {
                    b'M' => b'L',
                    b'm' => b'l',
                    b'Z' | b'z' => return Err("a number after Z"),
                    c => c,
                }
            };
            if segments.is_empty() && !matches!(c, b'M' | b'm') {
                return Err("a path begins with M");
            }
            if matches!(c, b'M' | b'm') {
                parts += 1;
                if parts > limits::MAX_PATH_PARTS {
                    return Err("a path has too many parts");
                }
            }
            let n = arity(c).unwrap_or(0);
            let mut args = Vec::with_capacity(n);
            for i in 0..n {
                while let [b' ' | b',' | b'\t' | b'\n' | b'\r', tail @ ..] = rest {
                    rest = tail;
                }
                let len = number_len(rest);
                let text = std::str::from_utf8(&rest[..len]).map_err(|_| "a path has only numbers")?;
                let v: f32 = text.parse().map_err(|_| "a command of a path lacks its numbers")?;
                rest = &rest[len..];
                let flag = c.eq_ignore_ascii_case(&b'a') && (i == 3 || i == 4);
                if !v.is_finite() || v.abs() > bound || (flag && v != 0.0 && v != 1.0) {
                    return Err("a number of a path is out of its picture");
                }
                args.push(v);
            }
            numbers += n;
            if numbers > limits::MAX_PATH_NUMBERS {
                return Err("a path has too many numbers");
            }
            segments.push((c, args));
            if segments.len() > limits::MAX_PATH_SEGMENTS {
                return Err("a path has too many commands");
            }
            command = Some(c);
        }
        if segments.is_empty() {
            return Err("a path is empty");
        }
        Ok(Self(segments))
    }

    /// The path data again, as Mostik writes it.
    pub fn data(&self) -> String {
        let mut out = String::new();
        for (c, args) in &self.0 {
            out.push(char::from(*c));
            for (i, v) in args.iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                let v = format!("{v:.2}");
                let v = v.trim_end_matches('0').trim_end_matches('.');
                out.push_str(if v == "-0" || v.is_empty() { "0" } else { v });
            }
        }
        out
    }

    /// A picture of `size` of this outline filled with `fill` and drawn round with `line`, of one pixel.
    pub fn svg(&self, size: [u16; 2], fill: Option<Rgb>, line: Option<Rgb>) -> String {
        let paint = |c: Option<Rgb>| c.map_or_else(|| "none".to_owned(), hex);
        format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w}\" height=\"{h}\" viewBox=\"0 0 {w} {h}\">\
             <path d=\"{d}\" fill=\"{fill}\" stroke=\"{line}\" stroke-width=\"1\"/></svg>",
            w = size[0],
            h = size[1],
            d = self.data(),
            fill = paint(fill),
            line = paint(line),
        )
    }

    /// A picture of the shadow `s` of this outline, `filled` or its line alone, larger than `size` by its reach on each side.
    /// It is as soft as that of a box: a blur is twice the deviation. It is of what is drawn of the outline, cut to its picture:
    /// else it would come over the message above.
    pub fn shadow(&self, size: [u16; 2], filled: bool, s: &Shadow) -> String {
        let (far, [w, h]) = (s.reach(), size.map(|n| n + 2 * s.reach()));
        let color = hex(s.color.0);
        format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w}\" height=\"{h}\" viewBox=\"-{far} -{far} {w} {h}\">\
             <filter id=\"s\" filterUnits=\"userSpaceOnUse\" x=\"-{far}\" y=\"-{far}\" width=\"{w}\" height=\"{h}\">\
             <feGaussianBlur stdDeviation=\"{soft}\"/></filter>\
             <g filter=\"url(#s)\" opacity=\"{part}\"><g transform=\"translate(0 {down})\"><svg width=\"{wide}\" height=\"{high}\">\
             <path d=\"{d}\" fill=\"{fill}\" stroke=\"{line}\"/></svg></g></g></svg>",
            wide = size[0],
            high = size[1],
            soft = f32::from(s.blur) / 2.0,
            part = f32::from(s.part) / 100.0,
            d = self.data(),
            down = s.down,
            fill = if filled { &color } else { "none" },
            line = if filled { "none" } else { &color },
        )
    }
}

/// The length of the number `s` begins with: a sign, digits with a point, an exponent.
fn number_len(s: &[u8]) -> usize {
    let mut i = 0;
    if matches!(s.first(), Some(b'+' | b'-')) {
        i += 1;
    }
    let digits = |i: &mut usize| {
        while s.get(*i).is_some_and(u8::is_ascii_digit) {
            *i += 1;
        }
    };
    digits(&mut i);
    if s.get(i) == Some(&b'.') {
        i += 1;
        digits(&mut i);
    }
    if matches!(s.get(i), Some(b'e' | b'E')) {
        let mut j = i + 1;
        if matches!(s.get(j), Some(b'+' | b'-')) {
            j += 1;
        }
        if s.get(j).is_some_and(u8::is_ascii_digit) {
            i = j;
            digits(&mut i);
        }
    }
    i
}

/// `svg` as the address of a picture, in base64.
pub fn data_uri(svg: &str) -> String {
    format!("data:image/svg+xml;base64,{}", crate::icon::encode(svg.as_bytes()))
}

/// Why the shapes `all` are refused: the ID, the size and the path of each.
pub(crate) fn shapes_problem<'a>(all: impl Iterator<Item = (&'a str, [u16; 2], &'a str)>) -> Option<&'static str> {
    let mut ids: Vec<&str> = Vec::new();
    for (id, size, path) in all {
        if !crate::slug_ok(id) || ids.contains(&id) {
            return Some("a shape has a bad or repeated id");
        }
        ids.push(id);
        if !size
            .iter()
            .all(|n| (limits::MIN_SHAPE_SIZE..=limits::MAX_SHAPE_SIZE).contains(n))
        {
            return Some("a shape is 16 to 256 pixels wide and high");
        }
        if let Err(e) = Outline::parse(path, size) {
            return Some(e);
        }
    }
    (ids.len() > limits::MAX_LOOK_SHAPES).then_some("too many shapes")
}

#[cfg(test)]
mod tests {
    use super::*;

    const WHITE: Rgb = [255, 255, 255];

    #[test]
    fn colours_are_written_one_way() {
        assert_eq!(parse_hex("#3390eC"), Some([0x33, 0x90, 0xec]));
        for bad in ["3390ec", "#39e", "#3390ec00", "#gg90ec", "red", "url(x)", "#3390e "] {
            assert_eq!(parse_hex(bad), None, "{bad}");
        }
        assert_eq!(hex([0, 15, 255]), "#000fff");
        assert!((contrast(WHITE, [0, 0, 0]) - 21.0).abs() < 1e-9);
        assert!((contrast(WHITE, WHITE) - 1.0).abs() < 1e-9);
    }

    /// What gives the lightest and the darkest of all under a shadow of any colour is kept, and nothing else.
    #[test]
    fn the_edges_of_many_colours() {
        let dark_to_light = edges(shades([0x10; 3], [0x80; 3]).collect());
        assert_eq!(dark_to_light, [[0x10; 3], [0x80; 3]]);
        // The red is neither the darkest nor the lightest, and is the lightest under a red shadow.
        let all = vec![
            [0x1b, 0x1f, 0x27],
            [0x74, 0, 0],
            [0, 0, 0xc0],
            [0x74, 0, 0],
            [0x10, 0, 0],
        ];
        let kept = edges(all.clone());
        assert_eq!(kept.len(), 4, "{kept:?}");
        for over in [[0xff, 0, 0], [0, 0xff, 0], [0, 0, 0xff], [0; 3], [0xff; 3]] {
            let shaded = |of: &[Rgb]| {
                ends(of.iter().map(|c| mix(*c, over, 0.4)))
                    .into_iter()
                    .map(luminance)
                    .collect::<Vec<_>>()
            };
            assert_eq!(shaded(&all), shaded(&kept), "{over:?}");
        }
    }

    #[test]
    fn an_outline_is_read_and_written_by_mostik() {
        let o = Outline::parse("M0,12 C0 5.4 5.4 0 12 0 L 36 0 a12 12 0 0 1 12 12 v12 h-48 z", [48, 24]).unwrap();
        assert_eq!(o.data(), "M0 12C0 5.4 5.4 0 12 0L36 0a12 12 0 0 1 12 12v12h-48z");
        // Numbers after M go on as lines, one number may follow another with its sign.
        assert_eq!(
            Outline::parse("M1 2 3 4-5-6", [16, 16]).unwrap().data(),
            "M1 2L3 4L-5 -6"
        );
        assert_eq!(Outline::parse("m1 2 3 4", [16, 16]).unwrap().data(), "m1 2l3 4");
        assert_eq!(Outline::parse("M1e1 .5", [16, 16]).unwrap().data(), "M10 0.5");
        let svg = o.svg([48, 24], Some([1, 2, 3]), None);
        assert!(svg.contains("fill=\"#010203\" stroke=\"none\""), "{svg}");
        let s = Shadow {
            down: 1,
            blur: 3,
            color: Color::rgb(0x0a0b0c),
            part: 18,
        };
        let shadow = o.shadow([48, 24], true, &s);
        for has in [
            "width=\"56\" height=\"32\" viewBox=\"-4 -4 56 32\"",
            "stdDeviation=\"1.5\"",
            "opacity=\"0.18\"",
            // Cut to the picture of the outline, and then let down.
            "<g transform=\"translate(0 1)\"><svg width=\"48\" height=\"24\"><path ",
            "fill=\"#0a0b0c\" stroke=\"none\"",
        ] {
            assert!(shadow.contains(has), "{has}: {shadow}");
        }
        assert!(
            o.shadow([48, 24], false, &s)
                .contains("fill=\"none\" stroke=\"#0a0b0c\"")
        );
        for bad in [
            "",
            "L1 1",
            "1 1",
            "M1",
            "M1 1 Z 2",
            "M1 1 X 2",
            "M1 1 L 1e9 0",
            "M1 1 L NaN 0",
            "M1 1 L inf 0",
            "M0 0 A 1 1 0 2 0 1 1",
            "M0 0 L1 1\"/><script>",
            "M0 0 L1 1; background:url(x)",
            "M0 0 L1 1 url(x)",
        ] {
            assert!(Outline::parse(bad, [16, 16]).is_err(), "{bad}");
        }
        let parts = "M0 0 L1 1 ".repeat(limits::MAX_PATH_PARTS + 1);
        assert!(Outline::parse(&parts, [16, 16]).is_err());
        let long = format!("M0 0{}", " L1 1".repeat(limits::MAX_PATH_SEGMENTS));
        assert!(Outline::parse(&long, [16, 16]).is_err());
        assert!(Outline::parse(&" ".repeat(limits::MAX_PATH_BYTES + 1), [16, 16]).is_err());
    }

    #[test]
    fn a_picture_is_an_address_of_its_own() {
        assert_eq!(data_uri("ab"), "data:image/svg+xml;base64,YWI=");
        assert_eq!(data_uri("abc"), "data:image/svg+xml;base64,YWJj");
        assert_eq!(data_uri("a"), "data:image/svg+xml;base64,YQ==");
    }
}
