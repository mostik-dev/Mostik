//! How the messages of the chats look, computed by a plugin ([`Permission::Looks`](crate::Permission)).
//!
//! Mostik asks the plugin for a [`Look`] ([`PluginCall::Look`](crate::PluginCall::Look)) as the user turns it on and as
//! they change the plugin's settings or the theme. It tells the plugin every kind of message there can be ([`Kind`]):
//! whose it is, where in its group, whether it was read; and the plugin answers how each is drawn ([`Message`]): a grid
//! of columns and rows, where in it the parts of the message are, and the panels under them. So the plugin computes all
//! of the design and learns nothing of the messages: which of them there are, and in which chats, stays with Mostik.
//!
//! All that is drawn is the plugin's: what is where, the sizes, the colours, the shapes, the shadows. Mostik has no
//! ready ones. What was written, the names, the times and the marks are Mostik's own parts, and it sees to it that they
//! stay true and stay to be read ([`Look::problem`]): no part is left out or covered, it is seen who wrote a message, a
//! mark of a read message is by a read one only, the chat does not move as others read it, and a colour text does not
//! read on is moved toward the theme by the same rules the plugin has ([`Theme::nearest`], [`Theme::ink`]).

use serde::{Deserialize, Serialize};

use crate::limits::*;
use crate::scene::Theme;

pub mod paint;

use paint::{Color, Ground};

/// The size of the letters of a time that has none of its own, in pixels.
const TIME_SIZE: u8 = 12;
/// How wide a column of the rest with nothing in it is in the narrowest chat (see `look::columns` of the window), and how
/// much farther from the left the user's own messages begin there, where that alone tells them from others'.
const NARROW_REST: u16 = NARROW / 10;
const NARROW_APART: u16 = MIN_APART as u16 / 4;
/// The room at the side of a message sent on, in it.
const QUOTED: u16 = 16;
/// The least a picture of an album is wide and high, and how many times wider than high, or higher than wide, at the most.
const MIN_PICTURE: f64 = 48.0;
const MAX_FORM: f64 = 2.5;
/// How large the mark is.
const CHECK_SIZE: u16 = 14;
/// How far down over a message its buttons come (`.msg-actions` in `main.css`).
const BUTTONS_DOWN: u16 = 24;

/// What a message is: all a look is told of one. Nothing else tells one from another: not who wrote it, nor what.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Kind {
    /// The user's own.
    pub own: bool,
    /// In a chat with one person, or with oneself.
    pub direct: bool,
    /// A bot's.
    pub bot: bool,
    /// The first of its group, and the last ([`Look::group`]).
    pub first: bool,
    pub last: bool,
    pub content: Content,
    /// Of the user's own: whether somebody has read it. None where Telemost does not tell, and with "Show read receipts"
    /// off in Preferences: no mark is drawn then, whatever the look says.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub read: Option<bool>,
}

/// What there is in a message.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Content {
    /// Words, whatever else there is.
    #[default]
    Words,
    /// Pictures or a sticker alone.
    Pictures,
    /// No words: a file, a voice message, a message sent on.
    Other,
}

impl Kind {
    /// Every kind there can be, in the order a plugin is asked of them.
    pub fn all() -> impl Iterator<Item = Kind> {
        const CONTENTS: [Content; 3] = [Content::Words, Content::Pictures, Content::Other];
        // Whose it is: another person's, a bot's, the user's own with what is known of its reads.
        const OF: [(bool, bool, Option<bool>); 5] = [
            (false, false, None),
            (false, true, None),
            (true, false, None),
            (true, false, Some(false)),
            (true, false, Some(true)),
        ];
        (0..OF.len() * 24).map(|n| {
            let (own, bot, read) = OF[n / 24];
            Kind {
                own,
                bot,
                read,
                direct: n & 1 != 0,
                first: n & 2 != 0,
                last: n & 4 != 0,
                content: CONTENTS[n % 24 / 8],
            }
        })
    }

    /// Its place in [`Kind::all`].
    pub fn place(self) -> usize {
        let of = match (self.own, self.read) {
            (false, _) => usize::from(self.bot),
            (true, None) => 2,
            (true, Some(read)) => 3 + usize::from(read),
        };
        let content = match self.content {
            Content::Words => 0,
            Content::Pictures => 1,
            Content::Other => 2,
        };
        of * 24 + content * 8 + usize::from(self.direct) + 2 * usize::from(self.first) + 4 * usize::from(self.last)
    }
}

/// How the messages are drawn.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Look {
    /// Messages of one author in a row are a group while less than so many minutes are between two of them: 0 for each on
    /// its own, [`MAX_GROUP_MINUTES`] for all of a day.
    pub group: u16,
    /// How what is written is set.
    #[serde(default, skip_serializing_if = "same")]
    pub text: Text,
    /// The outlines of panels ([`Panel::shape`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shapes: Vec<ShapeDecl>,
    /// The colours of [`Ink::Author`]: each author has one of them, the same in every chat.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub names: Vec<Color>,
    /// How the pictures of a message with several of them stand, by how many they are: those of a number that is not here
    /// stand in rows as they are, small.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub albums: Vec<Album>,
    /// Each way a message is drawn, once.
    pub messages: Vec<Message>,
    /// Which of [`Look::messages`] each kind the plugin was asked of is drawn by, in the order it was asked.
    pub of: Vec<u8>,
}

/// How what is written is set, in all messages: in Mostik's fonts, a little smaller or larger.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
pub struct Text {
    /// In the font whose letters are all as wide, as in a terminal.
    pub mono: bool,
    /// In percent of Mostik's size: [`MIN_TEXT_SIZE`] to [`MAX_TEXT_SIZE`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<u8>,
}

/// An outline in a picture of `size` pixels. Under a panel the picture is cut in nine by `slice`: the corners stay as they
/// are, the sides and the middle are stretched or repeated to its size, as `border-image` does.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ShapeDecl {
    /// Lowercase letters, digits and `-`.
    pub id: String,
    /// Its width and height, 16 to 256.
    pub size: [u16; 2],
    /// What of it, in pixels from the top, the right, the bottom and the left, is a corner or a side; the middle is
    /// left. At most 48 each.
    #[serde(default)]
    pub slice: [u16; 4],
    #[serde(default)]
    pub repeat: Repeat,
    /// SVG path data: the commands `M L H V C S Q T A Z`, small or capital, and numbers.
    pub path: String,
}

/// How the sides and the middle of a shape fill a panel.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Repeat {
    #[default]
    Stretch,
    /// Repeated a whole number of times, each a little stretched: the bumps of a cloud.
    Round,
    Repeat,
}

/// How so many pictures of a message stand: in a grid, each in a cell of it and cut to that.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Album {
    /// How wide all of it is, in pixels, where there is room.
    pub width: u16,
    pub columns: u8,
    /// How high a row is, in percent of a column's width.
    pub high: u16,
    /// Between the pictures, and the corners of each, in pixels.
    #[serde(default)]
    pub gap: u8,
    #[serde(default)]
    pub round: u8,
    /// Where each picture is in the grid: as many of these as there are pictures. See [`Album::flow`].
    pub pictures: Vec<Cell>,
}

impl Album {
    /// Where pictures over so many columns and rows each are in a grid of `columns`: each in the first place there is after
    /// the one before it.
    pub fn flow(columns: u8, pictures: &[[u8; 2]]) -> Vec<Cell> {
        let mut out: Vec<Cell> = Vec::new();
        let (mut x, mut y) = (0, 0);
        for [w, h] in pictures {
            let w = (*w).min(columns);
            loop {
                if x + w > columns {
                    (x, y) = (0, y + 1);
                }
                let cell = Cell::of([x, x + w], [y, y + h]);
                if !out.iter().any(|o| o.meets(cell)) {
                    out.push(cell);
                    break;
                }
                x += 1;
            }
        }
        out
    }

    pub fn rows(&self) -> u8 {
        self.pictures.iter().map(|c| c.down[1]).max().unwrap_or(0)
    }

    /// How high all of it is, in pixels, where it is as wide as it asks.
    pub fn height(&self) -> f64 {
        let row = self.column(f64::from(self.width)) * f64::from(self.high) / 100.0;
        row * f64::from(self.rows()) + self.between(self.rows())
    }

    fn between(&self, n: u8) -> f64 {
        f64::from(n.saturating_sub(1)) * f64::from(self.gap)
    }

    /// How wide a column is where all of it is `wide`.
    fn column(&self, wide: f64) -> f64 {
        (wide - self.between(self.columns)) / f64::from(self.columns)
    }

    /// How wide and high each picture is where all of it is `wide`: it keeps its form, and the room between them. None where
    /// that room alone is as large.
    fn sizes(&self, wide: f64) -> Option<Vec<[f64; 2]>> {
        let rows = f64::from(self.rows());
        let row = (self.height() * wide / f64::from(self.width) - self.between(self.rows())) / rows;
        let column = self.column(wide);
        let over = |n: [u8; 2], one: f64| one * f64::from(n[1] - n[0]) + self.between(n[1] - n[0]);
        let of = |c: &Cell| [over(c.across, column), over(c.down, row)];
        (row > 0.0 && column > 0.0).then(|| self.pictures.iter().map(of).collect())
    }

    /// Whether its pictures are still pictures where all of it is `wide`: each wide and high enough, and no strip.
    fn seen(&self, wide: f64, least: f64) -> bool {
        let sizes = self.sizes(wide).unwrap_or(vec![[0.0; 2]]);
        let fits = |[w, h]: &[f64; 2]| w.min(*h) >= least && w.max(*h) <= MAX_FORM * w.min(*h);
        sizes.iter().all(fits)
    }
}

/// How a message is drawn: a grid as wide as the chat, its parts in it, and the panels under them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Message {
    /// The room over it and under it, in pixels.
    #[serde(default)]
    pub space: [u8; 2],
    pub columns: Vec<Column>,
    pub rows: Vec<Row>,
    /// Each over those before it, all of them under the parts.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub panels: Vec<Panel>,
    /// The author's picture.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub face: Option<Face>,
    /// The name, the time and the mark.
    pub lines: Vec<Line>,
    /// What was written: every [`Part`], once. A message has some of them; the place of one it has not takes no room.
    pub parts: Vec<Place>,
}

/// A column of a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Column {
    /// So many pixels.
    Px(u8),
    /// As wide as what is in it, up to so many pixels.
    UpTo(u16),
    /// What the others leave, shared by all of these, and so many pixels at the least.
    Rest(u8),
}

/// A row of a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Row {
    Px(u8),
    /// As high as what is in it.
    Fit,
}

/// A place in the grid: from which column up to which, and from which row, counted from 0; the last is not in it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Cell {
    pub across: [u8; 2],
    pub down: [u8; 2],
}

impl Cell {
    /// Column `x` of row `y`.
    pub fn at(x: u8, y: u8) -> Self {
        Self::of([x, x + 1], [y, y + 1])
    }

    pub fn of(across: [u8; 2], down: [u8; 2]) -> Self {
        Self { across, down }
    }

    /// Whether the two have a place in common.
    pub fn meets(self, o: Self) -> bool {
        let meet = |a: [u8; 2], b: [u8; 2]| a[0] < b[1] && b[0] < a[1];
        meet(self.across, o.across) && meet(self.down, o.down)
    }

    /// Whether it is in a grid of so many columns and rows.
    fn fits(self, columns: usize, rows: usize) -> bool {
        let of = |a: [u8; 2], n: usize| a[0] < a[1] && usize::from(a[1]) <= n;
        of(self.across, columns) && of(self.down, rows)
    }

    fn columns(self) -> std::ops::Range<usize> {
        usize::from(self.across[0])..usize::from(self.across[1])
    }
}

/// Where in its place something stands.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Align {
    /// All of it.
    #[default]
    Fill,
    Start,
    Middle,
    End,
}

/// A ground under some of the parts.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Panel {
    pub cell: Cell,
    /// Of one colour or of a few, over all of the panel.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fill: Option<Ground>,
    /// A line of a pixel around it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<Color>,
    /// Its corners in pixels, clockwise from the one at the top on the left.
    #[serde(default)]
    pub round: [u8; 4],
    /// One of [`Look::shapes`] in place of the box with its corners.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shape: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shadow: Option<Shadow>,
}

/// A shadow under a panel.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Shadow {
    /// How far down it is and how soft, in pixels: 12 together at the most.
    pub down: u8,
    pub blur: u8,
    pub color: Color,
    /// How much of it there is, in percent: 40 at the most.
    pub part: u8,
}

impl Shadow {
    /// How far it is seen around what it is of, in pixels.
    pub fn reach(&self) -> u16 {
        u16::from(self.down) + u16::from(self.blur)
    }

    /// What `under` is where it falls on it.
    pub fn over(&self, under: Color) -> Color {
        under.mix(self.color, f64::from(self.part) / 100.0)
    }
}

/// The author's picture, with the sign of their presence.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Face {
    pub cell: Cell,
    /// In pixels, [`MIN_FACE_SIZE`] to [`MAX_FACE_SIZE`].
    pub size: u8,
    /// Its corners in percent of it: 50 for a circle.
    #[serde(default)]
    pub round: u8,
    #[serde(default)]
    pub x: Align,
    #[serde(default)]
    pub y: Align,
}

/// Small things in a row: the name, the time, the mark.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Line {
    pub items: Vec<Item>,
    pub at: At,
    /// Between two of them, in pixels.
    #[serde(default)]
    pub gap: u8,
    /// How large the letters are, in pixels, [`MIN_LINE_SIZE`] to [`MAX_LINE_SIZE`]; without it, as Mostik has them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u8>,
    /// The room around it: over, on the right, under, on the left, in pixels.
    #[serde(default)]
    pub pad: [u8; 4],
    #[serde(default)]
    pub x: Align,
    #[serde(default)]
    pub y: Align,
}

/// Where a [`Line`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum At {
    Cell(Cell),
    /// On the first line of what is written, before it, as in a log: `12:30 Ada: text`.
    Lead,
    /// At the end of the last line of what is written where there is room for it, else under it.
    Tail,
}

impl Default for At {
    fn default() -> Self {
        Self::Cell(Cell::default())
    }
}

/// A small thing of a [`Line`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "is", rename_all = "snake_case", deny_unknown_fields)]
pub enum Item {
    /// The author's name, with their status and the mark of a bot.
    Name { ink: Ink },
    /// The time it was sent. With `hover` its place is empty till the pointer comes to the message.
    Time {
        ink: Ink,
        #[serde(default)]
        hover: bool,
    },
    /// The mark by the user's own message.
    Check { mark: Mark, ink: Ink },
}

/// The mark by a message of the user's own.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mark {
    /// None, with its place kept: it may come as the message is read.
    #[default]
    None,
    /// One check: sent.
    One,
    /// Two of them: only by a message somebody has read.
    Two,
}

/// The colour of a small thing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub enum Ink {
    Of(Color),
    /// `author`: the author's own of [`Look::names`]. For a name only.
    Author,
}

impl TryFrom<String> for Ink {
    type Error = &'static str;

    fn try_from(s: String) -> Result<Self, Self::Error> {
        if s == "author" {
            return Ok(Self::Author);
        }
        Color::try_from(s).map(Self::Of)
    }
}

impl From<Ink> for String {
    fn from(i: Ink) -> Self {
        match i {
            Ink::Author => "author".into(),
            Ink::Of(c) => c.into(),
        }
    }
}

/// A part of what was written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Part {
    /// That it is important or pinned.
    Marks,
    /// The message it replies to.
    Quote,
    Text,
    /// A voice message or a sticker.
    Voice,
    /// Messages sent on.
    Forwarded,
    /// Pictures, videos and files.
    Files,
    Reactions,
    /// The line of its thread.
    Thread,
}

impl Part {
    /// All of them, in the order Mostik itself has them in.
    pub const ALL: [Part; 8] = [
        Part::Marks,
        Part::Quote,
        Part::Text,
        Part::Voice,
        Part::Forwarded,
        Part::Files,
        Part::Reactions,
        Part::Thread,
    ];
}

/// Where a part is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Place {
    pub part: Part,
    pub cell: Cell,
    /// As [`Line::pad`]: only where the message has the part.
    #[serde(default)]
    pub pad: [u8; 4],
    #[serde(default)]
    pub x: Align,
}

/// A side of the chat.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Start,
    End,
}

fn same<T: Default + PartialEq>(v: &T) -> bool {
    *v == T::default()
}

/// Building one, for a plugin.
impl Message {
    pub fn new(columns: impl Into<Vec<Column>>) -> Self {
        Self {
            columns: columns.into(),
            ..Self::default()
        }
    }

    /// Adds a row at the end and tells its number.
    pub fn row(&mut self, row: Row) -> u8 {
        self.rows.push(row);
        (self.rows.len() - 1) as u8
    }

    /// Puts `parts` one under another in columns `across`, each in a new row, with `over` pixels over each that is there.
    pub fn stack(&mut self, parts: &[Part], across: [u8; 2], over: u8) {
        for part in parts {
            let y = self.row(Row::Fit);
            self.parts.push(Place {
                part: *part,
                cell: Cell::of(across, [y, y + 1]),
                pad: [over, 0, 0, 0],
                x: Align::Fill,
            });
        }
    }
}

impl Look {
    /// A look by which `draw` tells how each of `kinds` is drawn: groups of five minutes, as Mostik has them.
    pub fn new(kinds: &[Kind], draw: impl Fn(Kind) -> Message) -> Self {
        let mut look = Self {
            group: 5,
            ..Self::default()
        };
        for k in kinds {
            let m = draw(*k);
            let at = look.messages.iter().position(|o| *o == m).unwrap_or_else(|| {
                look.messages.push(m);
                look.messages.len() - 1
            });
            look.of.push(at as u8);
        }
        look
    }
}

impl Message {
    pub fn items(&self) -> impl Iterator<Item = &Item> {
        self.lines.iter().flat_map(|l| &l.items)
    }

    fn named(&self) -> bool {
        self.items().any(|i| matches!(i, Item::Name { .. }))
    }

    pub fn mark(&self) -> Option<Mark> {
        self.items().find_map(|i| match i {
            Item::Check { mark, .. } => Some(*mark),
            _ => None,
        })
    }

    pub fn place(&self, part: Part) -> Option<&Place> {
        self.parts.iter().find(|p| p.part == part)
    }

    /// On which side of the chat all that was written is, to be seen: there is always some room on the other, and none on
    /// this one but for a picture.
    pub fn side(&self) -> Option<Side> {
        let of = |p: &Place| {
            let [from, to] = p.cell.across.map(usize::from);
            let rest = |of: &[Column]| {
                of.iter()
                    .filter_map(|c| match c {
                        Column::Rest(least) => Some(*least),
                        _ => None,
                    })
                    .max()
            };
            let (before, within) = (self.columns.get(..from)?, self.columns.get(from..to)?);
            match (rest(before), rest(within), rest(self.columns.get(to..)?)) {
                (Some(n), None, None) if n >= MIN_APART => Some(Side::End),
                (None, None, Some(n)) if n >= MIN_APART => Some(Side::Start),
                _ => None,
            }
        };
        let mut sides = self.written().map(of);
        let first = sides.next()??;
        sides.all(|s| s == Some(first)).then_some(first)
    }

    /// The panels line `l` may lie on in part or in whole.
    pub fn under(&self, l: &Line) -> impl Iterator<Item = &Panel> {
        let cell = match l.at {
            At::Cell(cell) => Some(cell),
            At::Lead | At::Tail => self.place(Part::Text).map(|p| p.cell),
        };
        self.panels
            .iter()
            .filter(move |p| cell.is_some_and(|c| p.cell.meets(c)))
    }

    /// The parts of what was written but what tells of it.
    fn written(&self) -> impl Iterator<Item = &Place> {
        self.parts.iter().filter(|p| p.part != Part::Marks)
    }

    /// Those of which a message with this in it has one: words, or one of the others.
    fn content(&self, of: Content) -> impl Iterator<Item = &Place> {
        let words = of == Content::Words;
        self.parts.iter().filter(move |p| match p.part {
            Part::Text => words,
            Part::Voice | Part::Forwarded | Part::Files => !words,
            _ => false,
        })
    }

    /// The pixels of so many of its rows.
    fn high(&self, rows: std::ops::Range<u8>) -> u16 {
        let px = |r: &Row| match r {
            Row::Px(n) => u16::from(*n),
            Row::Fit => 0,
        };
        self.rows[usize::from(rows.start)..usize::from(rows.end)]
            .iter()
            .map(px)
            .sum()
    }

    /// How far what is in it is from the messages over it and under it, in pixels at the least.
    fn edges(&self) -> [u16; 2] {
        let rows = self.rows.len() as u8;
        let of = |mut all: std::ops::Range<u8>| all.find(|r| self.rows[usize::from(*r)] == Row::Fit);
        let (first, last) = (
            of(0..rows),
            (0..rows).rev().find(|r| self.rows[usize::from(*r)] == Row::Fit),
        );
        [
            u16::from(self.space[0]) + self.high(0..first.unwrap_or(0)),
            u16::from(self.space[1]) + self.high(last.map_or(0, |r| r + 1)..rows),
        ]
    }

    /// Whether line `l` of a message with `content` in it is by its place a line of the next message, or of the one before:
    /// a gap between it and what was written is no less than that to these, which are `near` their own edges.
    fn torn(&self, l: &Line, content: Content, near: [u16; 2]) -> bool {
        let At::Cell(cell) = l.at else { return false };
        let pad = |of: &[u8; 4], side: usize| u16::from(of[side]);
        let rows = match l.y {
            Align::Fill | Align::Start => [cell.down[0]; 2],
            Align::Middle => [cell.down[0], cell.down[1] - 1],
            Align::End => [cell.down[1] - 1; 2],
        };
        // The widest gap on the way by `rows`, from the one it is in: there may be other lines on it. The sides of what is on
        // the way that face it, and that do not.
        let gap = |rows: &mut dyn Iterator<Item = u8>, p: &Place, [near, far]: [usize; 2]| {
            let (mut gap, mut widest) = (pad(&l.pad, far), 0);
            for (n, row) in rows.enumerate() {
                gap += self.high(row..row + 1);
                let there = |o: &&Line| matches!(o.at, At::Cell(c) if (c.down[0]..c.down[1]).contains(&row));
                if let Some(o) = self.lines.iter().find(there).filter(|_| n > 0) {
                    widest = widest.max(gap + pad(&o.pad, near));
                    gap = pad(&o.pad, far);
                }
            }
            widest.max(gap + pad(&p.pad, near))
        };
        let all = self.rows.len() as u8;
        let far = |r: u8, p: &Place| {
            let [first, last] = p.cell.down;
            if r < first {
                let away = near[1] + u16::from(self.space[0]) + self.high(0..r) + pad(&l.pad, 0);
                gap(&mut (r..first), p, [0, 2]) >= away
            } else if r >= last {
                let away = near[0] + u16::from(self.space[1]) + self.high(r + 1..all) + pad(&l.pad, 2);
                gap(&mut (last..r + 1).rev(), p, [2, 0]) >= away
            } else {
                false
            }
        };
        rows.into_iter().any(|r| self.content(content).any(|p| far(r, p)))
    }

    /// Whether the time of line `l`, seen only with the pointer over the message, may lie under the buttons that come with
    /// it: over its top, at the right, or at the left where the message is on the right.
    fn under_buttons(&self, l: &Line) -> bool {
        let hovered = |i: &Item| matches!(i, Item::Time { hover: true, .. });
        if !l.items.iter().any(hovered) {
            return false;
        }
        let At::Cell(cell) = l.at else { return true };
        if u16::from(self.space[0]) + self.high(0..cell.down[0]) >= BUTTONS_DOWN {
            return false;
        }
        let end = self.side() == Some(Side::End);
        // What takes the rest of the chat before the time takes it to the other side, under the buttons.
        let pushed = self.columns[..usize::from(cell.across[0])]
            .iter()
            .any(|c| matches!(c, Column::Rest(_)));
        let beside = |p: &Place| {
            if end {
                p.cell.across[1] <= cell.across[0]
            } else {
                !pushed && cell.across[1] <= p.cell.across[0]
            }
        };
        let content = || self.content(Content::Words).chain(self.content(Content::Other));
        !content().all(beside) && !content().all(|p| p.cell.down[1] <= cell.down[0])
    }

    /// How far column `at` is from the left edge of the chat, in pixels: a column of the rest takes `rest` of it at the most,
    /// one as wide as what is in it all it may, or nothing.
    fn left_of(&self, at: u8, rest: u16, filled: bool) -> u16 {
        let one = |c: &Column| match *c {
            Column::Px(n) => u16::from(n),
            Column::Rest(n) => u16::from(n).min(rest),
            Column::UpTo(n) => n * u16::from(filled),
        };
        self.columns[..usize::from(at)]
            .iter()
            .map(one)
            .fold(0, u16::saturating_add)
    }

    /// How far from it each part of what was written begins.
    fn begins(&self, rest: u16, filled: bool) -> impl Iterator<Item = u16> {
        let of = move |p: &Place| {
            self.left_of(p.cell.across[0], rest, filled)
                .saturating_add(p.pad[3].into())
        };
        self.written().map(of)
    }

    /// How far from it the picture of the author is, where it is before all that was written.
    fn faced(&self) -> Option<u16> {
        let f = self.face.as_ref()?;
        let before = self.written().all(|p| f.cell.across[1] <= p.cell.across[0]);
        let room = self.pixels(f.cell).saturating_sub(f.size.into());
        before.then(|| self.left_of(f.cell.across[0], u16::MAX, true).saturating_add(room))
    }

    /// Where what was written is from side to side: its columns, and where in them each part is.
    fn across(&self) -> impl PartialEq + use<'_> {
        let of = |part| self.place(part).map(|p| (p.cell.across, p.x, p.pad[1], p.pad[3]));
        (&self.columns, Part::ALL.map(of))
    }

    /// What gives it its size and place, and what of it is there: all but its colours and what the mark is. A shape draws
    /// more than a colour does: whether it is seen is kept too.
    fn uncoloured(&self) -> Self {
        let mut m = self.clone();
        for p in &mut m.panels {
            let shaped = p.shape.is_some();
            p.fill = p.fill.take().filter(|_| shaped).map(|_| Ground::default());
            p.line = p.line.filter(|_| shaped).map(|_| Color::default());
            if let Some(s) = &mut p.shadow {
                s.color = Color::default();
            }
        }
        for i in m.lines.iter_mut().flat_map(|l| &mut l.items) {
            let none = Ink::Of(Color::default());
            *i = match *i {
                Item::Name { .. } => Item::Name { ink: none },
                Item::Time { hover, .. } => Item::Time { ink: none, hover },
                Item::Check { .. } => Item::Check {
                    mark: Mark::None,
                    ink: none,
                },
            };
        }
        m
    }

    /// Why its grid is refused.
    fn grid_problem(&self) -> Option<&'static str> {
        if self.columns.is_empty() || self.columns.len() > MAX_LOOK_COLUMNS || self.rows.len() > MAX_LOOK_ROWS {
            return Some("a message has 1 to 12 columns and up to 24 rows");
        }
        let mut taken = 0u16;
        for c in &self.columns {
            match c {
                Column::Px(n) if *n > MAX_LOOK_COLUMN => return Some("a column of pixels has 48 at the most"),
                Column::UpTo(n) if !(1..=MAX_BLOCK_WIDE).contains(n) => {
                    return Some("a column is up to 960 pixels wide");
                }
                Column::Px(n) | Column::Rest(n) => taken += u16::from(*n),
                Column::UpTo(_) => {}
            }
        }
        if taken > MAX_LOOK_TAKEN {
            return Some("its columns take too much of a narrow chat: 128 pixels at the most besides what is written");
        }
        let large = |n: &[u8]| n.iter().any(|n| *n > MAX_LOOK_PIXELS);
        let rows = self
            .rows
            .iter()
            .any(|r| matches!(r, Row::Px(n) if *n > MAX_LOOK_PIXELS));
        if rows
            || large(&self.space)
            || self.panels.iter().any(|p| large(&p.round))
            || self.lines.iter().any(|l| large(&l.pad) || large(&[l.gap]))
            || self.parts.iter().any(|p| large(&p.pad))
        {
            return Some("too many pixels");
        }
        None
    }

    fn cells_problem(&self) -> Option<&'static str> {
        let (columns, rows) = (self.columns.len(), self.rows.len());
        let fits = |c: Cell| c.fits(columns, rows);
        let lines = self.lines.iter().filter_map(|l| match l.at {
            At::Cell(cell) => Some(cell),
            At::Lead | At::Tail => None,
        });
        let parts = self.parts.iter().map(|p| p.cell);
        let taken: Vec<Cell> = lines.chain(parts).chain(self.face.iter().map(|f| f.cell)).collect();
        if !self
            .panels
            .iter()
            .map(|p| p.cell)
            .chain(taken.iter().copied())
            .all(fits)
        {
            return Some("a cell is out of the grid of its message");
        }
        if taken
            .iter()
            .enumerate()
            .any(|(i, c)| taken[..i].iter().any(|o| o.meets(*c)))
        {
            return Some("two parts of a message are in one place");
        }
        // One in rows of pixels only would lie over what is under it.
        let high = |c: &Cell| self.rows[usize::from(c.down[0])..usize::from(c.down[1])].contains(&Row::Fit);
        if !taken.iter().all(high) {
            return Some("a part of a message needs a row as high as it is");
        }
        None
    }

    /// The pixels of the columns of `cell` that are of so many.
    fn pixels(&self, cell: Cell) -> u16 {
        let px = |c: &Column| match c {
            Column::Px(n) => u16::from(*n),
            _ => 0,
        };
        self.columns[cell.columns()].iter().map(px).sum()
    }

    /// Whether what is in `cell`, with the room `pad` around it, has room in a chat of any width: the rest of the chat, which no
    /// other column shares then, or a column as wide as it; and what is beside it takes few pixels, however much is in there.
    fn roomy(&self, cell: Cell, pad: [u8; 4]) -> bool {
        let rest = |c: &Column| matches!(c, Column::Rest(_));
        let wide = |c: &Column| matches!(c, Column::UpTo(n) if *n >= MIN_BLOCK_WIDE);
        let within = &self.columns[cell.columns()];
        // Columns of the rest take it all from the others with them.
        let fits = if within.iter().any(rest) {
            !self.beside(cell).any(rest)
        } else {
            within.iter().any(wide)
        };
        fits && self.taken(cell, pad) <= MAX_LOOK_TAKEN
    }

    /// The columns that are not of `cell`.
    fn beside(&self, cell: Cell) -> impl Iterator<Item = &Column> {
        let across = cell.columns();
        self.columns[..across.start].iter().chain(&self.columns[across.end..])
    }

    /// How many pixels these take at the most, with the room `pad` around what is in `cell`.
    fn taken(&self, cell: Cell, pad: [u8; 4]) -> u16 {
        let of = |c: &Column| match c {
            Column::Px(n) | Column::Rest(n) => u16::from(*n),
            Column::UpTo(n) => *n,
        };
        self.beside(cell).map(of).fold(sides(pad), u16::saturating_add)
    }

    /// How wide an album is in the narrowest chat, in a message sent on too.
    fn album_room(&self) -> u16 {
        let of = |part| self.place(part).map_or(0, |p| self.taken(p.cell, p.pad));
        NARROW.saturating_sub(of(Part::Files).max(of(Part::Forwarded) + QUOTED))
    }

    /// Why there is no room for some of it, or its name is not where it tells who wrote the message.
    fn room_problem(&self) -> Option<&'static str> {
        if !self.parts.iter().all(|p| self.roomy(p.cell, p.pad)) {
            return Some(
                "what was written needs a column of up to 320 pixels or more, or the rest of the chat, and 128 pixels at the \
                 most beside it",
            );
        }
        for l in &self.lines {
            let named = l.items.iter().any(|i| matches!(i, Item::Name { .. }));
            let above = match l.at {
                At::Cell(cell) => {
                    // "12:30" is about three letters wide.
                    let wide = |i: &Item| match i {
                        Item::Name { .. } => u16::MAX,
                        Item::Time { .. } => 3 * u16::from(l.size.unwrap_or(TIME_SIZE)),
                        Item::Check { .. } => CHECK_SIZE,
                    };
                    let needs = l.items.iter().map(wide).max().unwrap_or(0) as u32;
                    if !self.roomy(cell, l.pad) && u32::from(self.pixels(cell)) < needs + u32::from(sides(l.pad)) {
                        return Some(
                            "a name needs as much room as what was written, a time columns of 3 letters of it",
                        );
                    }
                    cell.down[0]
                }
                At::Lead => self.place(Part::Text).map_or(0, |p| p.cell.down[0]),
                At::Tail if named => return Some("the name comes before what was written"),
                At::Tail => 0,
            };
            if self.under_buttons(l) {
                return Some(
                    "a time seen under the pointer is beside what was written or below it, clear of the buttons",
                );
            }
            // Under it, it would be taken for that of the next message.
            if named && self.written().any(|p| p.part != Part::Quote && p.cell.down[0] < above) {
                return Some("the name comes before what was written");
            }
        }
        None
    }

    /// Why its parts are refused.
    fn parts_problem(&self) -> Option<&'static str> {
        if self.panels.len() > MAX_LOOK_PANELS || self.lines.len() > MAX_LOOK_LINES {
            return Some("a message has up to 4 panels and 4 lines");
        }
        if Part::ALL
            .iter()
            .any(|part| self.parts.iter().filter(|p| p.part == *part).count() != 1)
        {
            return Some("every part of what was written has one place");
        }
        if self
            .lines
            .iter()
            .filter_map(|l| l.size)
            .any(|n| !(MIN_LINE_SIZE..=MAX_LINE_SIZE).contains(&n))
        {
            return Some("the letters of a line are 10 to 18 pixels");
        }
        let count = |of: fn(&Item) -> bool| self.items().filter(|i| of(i)).count();
        if count(|i| matches!(i, Item::Time { .. })) != 1 {
            return Some("a message has its time, once");
        }
        if count(|i| matches!(i, Item::Name { .. })) > 1 || count(|i| matches!(i, Item::Check { .. })) > 1 {
            return Some("a message has its name and its mark once");
        }
        if self.items().any(|i| {
            matches!(
                i,
                Item::Time { ink: Ink::Author, .. } | Item::Check { ink: Ink::Author, .. }
            )
        }) {
            return Some("the colour of the author is for a name only");
        }
        if let Some(problem) = self.cells_problem() {
            return Some(problem);
        }
        if let Some(problem) = self.room_problem() {
            return Some(problem);
        }
        if let Some(f) = &self.face {
            if !(MIN_FACE_SIZE..=MAX_FACE_SIZE).contains(&f.size) || f.round > 50 {
                return Some("a picture of the author is 24 to 40 pixels, its corners up to 50 percent of it");
            }
            if self.pixels(f.cell) < u16::from(f.size) {
                return Some("the picture of the author needs columns of pixels as wide as it is");
            }
        }
        if let Some(problem) = self
            .panels
            .iter()
            .filter_map(|p| p.fill.as_ref())
            .find_map(Ground::problem)
        {
            return Some(problem);
        }
        // What is under a shape is the chat then, whose colours are known: on another ground it could be seen as a mark.
        let over = |(i, p): (usize, &Panel)| p.shape.is_some() && self.panels[..i].iter().any(|o| o.cell.meets(p.cell));
        if self.panels.iter().enumerate().any(over) {
            return Some("a shape lies on the chat, not over another panel");
        }
        let deep = |s: &Shadow| s.reach() > MAX_SHADOW || s.part > MAX_SHADOW_PART;
        let mut shadows = self.panels.iter().filter_map(|p| p.shadow.as_ref());
        if shadows.next().is_some_and(deep) || shadows.next().is_some() {
            return Some(
                "a message has one shadow, which reaches 12 pixels at the most, and there is 40 percent of it",
            );
        }
        None
    }
}

/// Why these shapes are refused.
fn shapes_problem(shapes: &[ShapeDecl]) -> Option<&'static str> {
    let all = shapes.iter().map(|s| (&*s.id, s.size, &*s.path));
    paint::shapes_problem(all).or_else(|| {
        let fits = |sh: &ShapeDecl| {
            let ([w, h], [top, right, bottom, left]) = (sh.size, sh.slice);
            sh.slice.iter().all(|n| *n <= MAX_SHAPE_SLICE) && top + bottom < h && left + right < w
        };
        (!shapes.iter().all(fits)).then_some("a slice of a shape is 48 pixels at most and leaves it a middle")
    })
}

/// Why these albums are refused, where the narrowest is `narrow`.
fn albums_problem(albums: &[Album], narrow: u16) -> Option<&'static str> {
    for (i, a) in albums.iter().enumerate() {
        let n = a.pictures.len();
        if !(2..=MAX_ALBUM).contains(&n) || albums[..i].iter().any(|o| o.pictures.len() == n) {
            return Some("an album is of 2 to 10 pictures, one for each number of them");
        }
        let sized = (MIN_ALBUM_WIDE..=MAX_ALBUM_WIDE).contains(&a.width)
            && (1..=6).contains(&a.columns)
            && (25..=200).contains(&a.high)
            && a.gap <= MAX_LOOK_PIXELS
            && a.round <= MAX_LOOK_PIXELS;
        if !sized {
            return Some("an album is 160 to 480 pixels wide, of 1 to 6 columns, its rows 25 to 200 percent of one");
        }
        let fits = |c: &Cell| c.fits(usize::from(a.columns), MAX_LOOK_ROWS);
        let apart = |(i, c): (usize, &Cell)| !a.pictures[..i].iter().any(|o| o.meets(*c));
        if !a.pictures.iter().all(fits) || !a.pictures.iter().enumerate().all(apart) {
            return Some("each picture of an album has a place of its own in its grid");
        }
        // In a narrow chat too they are pictures, not dots.
        let wide = f64::from(a.width);
        if !a.seen(wide, MIN_PICTURE) || !a.seen(wide.min(narrow.into()), MIN_PICTURE / 2.0) {
            return Some(
                "a picture of an album is 48 pixels wide and high or more, half of it in a narrow chat, and up to two and a \
                 half times as wide as high or as high as wide",
            );
        }
        if a.height() > 2.0 * wide {
            return Some("an album is up to twice as high as it is wide");
        }
    }
    None
}

impl Look {
    /// How a message of kind `k` is drawn, and which of [`Look::messages`] that is.
    pub fn draws(&self, k: Kind) -> Option<(u8, &Message)> {
        let at = *self.of.get(k.place())?;
        Some((at, self.messages.get(usize::from(at))?))
    }

    /// Whether a message is drawn by who has read it.
    pub fn by_reads(&self) -> bool {
        Kind::all().any(|k| self.of.get(k.place()) != self.of.get(Kind { read: None, ..k }.place()))
    }

    /// Whether the side alone tells the user's own messages from the others' in every chat with one person (`direct`), or
    /// of several people: whatever they are, theirs are on the left and the user's on the right, and a long one of theirs
    /// begins nearer to the left edge, however narrow the chat.
    fn side_tells(&self, direct: bool) -> bool {
        let kinds = |own: bool| {
            let kinds = Kind::all().filter(move |k| (k.own, k.direct) == (own, direct));
            kinds.filter_map(|k| Some((k, self.draws(k)?.1)))
        };
        let stand = |own, side| kinds(own).all(|(_, m)| m.side() == Some(side));
        let at_left = |m: &Message| m.written().all(|p| matches!(p.x, Align::Fill | Align::Start));
        // Their messages begin with their pictures where every group has one, at its start or its end, and the user's have none.
        let faces = |ends: fn(&Kind) -> bool| -> Option<u16> {
            let of = kinds(false).filter(|(k, _)| ends(k)).map(|(_, m)| m.faced());
            of.collect::<Option<Vec<_>>>()?.into_iter().max()
        };
        let faces = faces(|k| k.first).or(faces(|k| k.last));
        let faces = faces.filter(|_| kinds(true).all(|(_, m)| m.face.is_none()));
        let apart = |(rest, least): (u16, u16)| {
            let own = kinds(true).flat_map(|(_, m)| m.begins(rest, false)).min();
            let theirs = kinds(false).flat_map(|(_, m)| m.begins(rest, true)).max();
            own.zip(theirs)
                .is_some_and(|(own, theirs)| own >= theirs.min(faces.unwrap_or(u16::MAX)).saturating_add(least))
        };
        stand(true, Side::End)
            && stand(false, Side::Start)
            && kinds(false).all(|(_, m)| at_left(m))
            && [(NARROW_REST, NARROW_APART), (u16::MAX, u16::from(MIN_APART))]
                .into_iter()
                .all(apart)
    }

    /// What gives all of the messages their sizes and places: the same where only the colours are others.
    pub fn uncoloured(&self) -> Self {
        Self {
            names: Vec::new(),
            messages: self.messages.iter().map(Message::uncoloured).collect(),
            ..self.clone()
        }
    }

    /// Why what it draws of a message there can be would not be true: it would not tell who wrote it, or say it was read
    /// when it was not. Nor do a colour and pictures tell who wrote it: not everyone sees a colour, and two people without
    /// a photo may have the same letters.
    fn untrue(&self) -> Option<&'static str> {
        let side_tells = [false, true].map(|direct| self.side_tells(direct));
        let edges = self.messages.iter().map(Message::edges);
        let near = edges
            .reduce(|a, b| [a[0].min(b[0]), a[1].min(b[1])])
            .unwrap_or_default();
        for k in Kind::all() {
            let Some((at, m)) = self.draws(k) else {
                return Some("every kind of message is drawn");
            };
            if k.first && !m.named() {
                if k.bot {
                    return Some("the first message of a bot in a group needs its name");
                }
                if !k.own && !k.direct {
                    return Some("in a chat of several people the first message of others in a group needs their name");
                }
                if !side_tells[usize::from(k.direct)] {
                    return Some(
                        "without names the user's messages must always be on the right and others' on the left, \
                         with some room on the other side, and long ones must begin farther from the left edge",
                    );
                }
            }
            let begins = |g: &Kind| g.first && (g.own, g.bot, g.direct) == (k.own, k.bot, k.direct);
            let mut begun = Kind::all().filter(begins).filter_map(|g| self.draws(g));
            let beside = |b: &Message| (m.side().is_some() && m.side() == b.side()) || m.across() == b.across();
            if !k.first && !m.named() && !begun.all(|(_, b)| beside(b)) {
                return Some(
                    "a message with no name that goes on a group is on the side the group begins on, or in the same columns",
                );
            }
            let tells = |l: &&Line| l.items.iter().any(|i| !matches!(i, Item::Time { .. }));
            if m.lines.iter().filter(tells).any(|l| m.torn(l, k.content, near)) {
                return Some(
                    "a name or a mark is nearer to what was written than to the message before it or after it",
                );
            }
            match m.mark() {
                Some(_) if !k.own => return Some("a mark is by the user's own messages only"),
                Some(Mark::Two) if k.read != Some(true) => {
                    return Some("two checks are only for a message that was read");
                }
                _ => {}
            }
            let unread = self.draws(Kind { read: None, ..k });
            if k.read.is_some() && unread.is_none_or(|(was, u)| was != at && u.uncoloured() != m.uncoloured()) {
                return Some("who has read a message may change its colours and mark only");
            }
        }
        None
    }

    /// Why this look is refused: it is past the limits, or by it something of a message there can be is not to be seen or
    /// is not true.
    pub fn problem(&self) -> Option<&'static str> {
        if self.group > MAX_GROUP_MINUTES {
            return Some("a group is of 0 to 1440 minutes");
        }
        if self
            .text
            .size
            .is_some_and(|n| !(MIN_TEXT_SIZE..=MAX_TEXT_SIZE).contains(&n))
        {
            return Some("the text is 90 to 120 percent of Mostik's");
        }
        if self.names.len() > MAX_NAME_COLORS {
            return Some("too many colours of names");
        }
        if let Some(problem) = shapes_problem(&self.shapes) {
            return Some(problem);
        }
        if self.of.len() != Kind::all().count() || self.messages.len() > self.of.len() {
            return Some("every kind of message is drawn by one of the messages");
        }
        let shaped = |p: &Panel| {
            p.shape
                .as_ref()
                .is_some_and(|id| !self.shapes.iter().any(|s| s.id == *id))
        };
        for m in &self.messages {
            if let Some(problem) = m.grid_problem().or_else(|| m.parts_problem()) {
                return Some(problem);
            }
            if m.panels.iter().any(shaped) {
                return Some("a panel names a shape the look does not have");
            }
        }
        let narrow = self.messages.iter().map(Message::album_room).min().unwrap_or(NARROW);
        if let Some(problem) = albums_problem(&self.albums, narrow) {
            return Some(problem);
        }
        let mut pictures = Vec::new();
        for p in self
            .messages
            .iter()
            .flat_map(|m| &m.panels)
            .filter(|p| p.shape.is_some())
        {
            let of = (&p.shape, &p.fill, p.line, p.shadow);
            if !pictures.contains(&of) {
                pictures.push(of);
            }
        }
        if pictures.len() > MAX_LOOK_GROUNDS {
            return Some("too many shapes in different colours and shadows");
        }
        let mut shadows: Vec<Shadow> = Vec::new();
        for s in self.messages.iter().flat_map(|m| &m.panels).filter_map(|p| p.shadow) {
            if !shadows.contains(&s) {
                shadows.push(s);
            }
        }
        if shadows.len() > MAX_LOOK_SHADOWS {
            return Some("too many different shadows");
        }
        self.untrue()
    }
}

/// The room at the sides of `pad`.
fn sides(pad: [u8; 4]) -> u16 {
    u16::from(pad[1]) + u16::from(pad[3])
}

impl Theme {
    /// The colour nearest to `want` that reads on each of `on`, at 4.5:1 or as well as the names of the theme do: what is
    /// drawn for a small thing on these.
    pub fn ink(&self, want: Color, on: &[Color]) -> Color {
        let on: Vec<paint::Rgb> = on.iter().map(|c| c.0).collect();
        Color(paint::ink_on(want.0, self.inks.strong.0, &on))
    }

    /// Shadow `s` with as much of it as is well where it falls on any of `under`: all reads there, also where that of the
    /// next message meets it, and it is as faint as a shape.
    pub fn shade(&self, s: &Shadow, under: &[Color]) -> Shadow {
        let of = |part| Shadow { part, ..*s };
        let fits = |s: &Shadow| {
            under.iter().all(|u| {
                let once = s.over(*u);
                paint::contrast(u.0, once.0) <= paint::MAX_TEXTURE && self.reads(once) && self.reads(s.over(once))
            })
        };
        (0..=s.part).rev().map(of).find(fits).unwrap_or(of(0))
    }
}

#[cfg(test)]
#[path = "look/tests.rs"]
mod tests;
