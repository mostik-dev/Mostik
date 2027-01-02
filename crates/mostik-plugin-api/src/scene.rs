//! What is behind the messages of the chats, computed by a plugin ([`Permission::Backdrop`](crate::Permission)): the
//! ground, the figures over it, and how each of them moves.
//!
//! Mostik asks the plugin for a [`Backdrop`] ([`PluginCall::Backdrop`](crate::PluginCall::Backdrop)) as the user turns
//! it on, changes the plugin's settings or the theme, and when the plugin said to ask again; it plays the scene by
//! itself until the next one: no code of the plugin runs as it moves. For it the plugin gets the time, the colours of
//! the [`Theme`], the language and its own settings, and nothing else: it learns nothing of the messages, the chats or
//! the window.
//!
//! All that is drawn is the plugin's: its colours, where it is, what is over what, how it goes. Mostik's is only that
//! the messages stay to be read and nothing harms: everything is under them, a colour text does not read on is moved
//! toward the theme by the same rules the plugin has ([`Theme::nearest`], [`Theme::faint`]), and [`Scene::problem`]
//! refuses what is too much of it, too large or changes so fast that it could flash. All stands still with the window
//! out of sight and where the system asks for less motion: of the last the plugin knows, and may give a scene for it.
//! What it does in a window that is seen but not in use is the plugin's to say ([`Rest`]).

use serde::{Deserialize, Serialize};

use crate::limits::*;
pub use crate::look::paint::Ground;
use crate::look::paint::{self, Color};

/// The steps between a colour and the one it is moved to.
const STEPS: u32 = 64;

/// The colours of the user's theme, for a plugin to make its own of.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Theme {
    /// It is the dark mode of it.
    pub dark: bool,
    /// The ground of the chat.
    pub ground: Color,
    /// A little off the ground, as blocks in the chat are.
    pub surface: Color,
    /// The ground tinted with the colour of the theme.
    pub accent: Color,
    /// The colour of the theme itself: that of its selected chat.
    pub main: Color,
    /// The sidebar, beside the chat in both modes: grey in a theme that has a colour only in what is selected.
    pub side: Color,
    /// The lines around what is in the chat.
    pub border: Color,
    pub inks: Inks,
}

/// The colours of what is written over a backdrop and in a look.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Inks {
    pub text: Color,
    /// Names, and text in bold.
    pub strong: Color,
    /// Times, and what else is by the way.
    pub muted: Color,
    pub link: Color,
    pub code: Color,
    /// What was not sent.
    pub fail: Color,
}

impl Inks {
    /// These, in the order of [`all`](Self::all).
    pub fn of([text, strong, muted, link, code, fail]: [Color; 6]) -> Self {
        Self {
            text,
            strong,
            muted,
            link,
            code,
            fail,
        }
    }

    pub fn all(&self) -> [Color; 6] {
        [self.text, self.strong, self.muted, self.link, self.code, self.fail]
    }
}

impl Theme {
    /// Whether all that is written reads on `c`, at 4.5:1 or as well as on the theme's own ground, and `c` is not far
    /// from that ground: a ground or a light of a scene is drawn as it is then.
    pub fn reads(&self, c: Color) -> bool {
        let on = |c: Color, i: &Color| paint::contrast(i.0, c.0);
        let ink = |i: &Color| on(c, i) >= paint::MIN_INK.min(on(self.ground, i)) - 1e-9;
        self.inks.all().iter().all(ink) && paint::contrast(self.ground.0, c.0) <= paint::MAX_GROUND
    }

    /// The colour nearest to `want` that all reads on ([`Theme::reads`]): what is drawn for a ground of it.
    pub fn nearest(&self, want: Color) -> Color {
        toward(self.ground, want, |c| self.reads(c)).unwrap_or(self.ground)
    }

    /// The ground nearest to `want` that all reads on, between its colours too: what is drawn for it. Where nothing between
    /// two of them would read it is of the first alone.
    pub fn nearest_ground(&self, want: &Ground) -> Ground {
        between(want, |c| Some(self.nearest(c)), |c| self.reads(c)).unwrap_or(self.ground.into())
    }

    /// The same of a shape of a look, which lies on the colours `under` it: it is as faint on each of them as those of a
    /// backdrop, not to be taken for a mark. None where they are too far from each other: no such shape is drawn.
    pub fn nearest_shape(&self, want: &Ground, under: &[Color]) -> Option<Ground> {
        let ends = paint::ends(under.iter().map(|c| c.0));
        let fits = |c: Color| self.reads(c) && ends.iter().all(|u| paint::contrast(*u, c.0) <= paint::MAX_TEXTURE);
        let from = |c| {
            [self.ground, *under.first()?]
                .into_iter()
                .find_map(|base| toward(base, c, fits))
        };
        between(want, from, fits)
    }

    /// The colour nearest to `want` that is faint on each of `under`, so that what is drawn by it is not read as a word
    /// or a mark: what is drawn for a shape, and for a dot that stays. All reads on it as it fades too, and it is not seen as
    /// a flash however fast its stripes go past. None where they are too far from each other.
    pub fn faint(&self, want: Color, under: &[Color]) -> Option<Color> {
        let base = *under.first()?;
        let ends = paint::ends(under.iter().map(|c| c.0));
        toward(base, want, |c| {
            let near = ends.iter().all(|u| paint::contrast(*u, c.0) <= paint::MAX_TEXTURE);
            near && under.iter().all(|u| self.fades(*u, c) && !paint::flashes(u.0, c.0))
        })
    }

    /// Whether all reads on `c` over `under`, however much of it there is.
    pub fn fades(&self, under: Color, c: Color) -> bool {
        paint::shades(under.0, c.0).all(|s| self.reads(Color(s)))
    }
}

/// The colour nearest to `want` on the way to it from `base` that `fits`.
fn toward(base: Color, want: Color, fits: impl Fn(Color) -> bool) -> Option<Color> {
    let on_the_way = |i| base.mix(want, f64::from(i) / f64::from(STEPS));
    (0..=STEPS).rev().map(on_the_way).find(|c| fits(*c))
}

/// Ground `want` with each of its colours made `near`: of the first alone where what is between two of them does not fit,
/// for it may be darker or lighter there than at either.
fn between(want: &Ground, near: impl Fn(Color) -> Option<Color>, fits: impl Fn(Color) -> bool) -> Option<Ground> {
    let mut g = Ground {
        colors: want.colors.iter().map(|c| near(*c)).collect::<Option<_>>()?,
        ..*want
    };
    if !g.steps(64).into_iter().all(fits) {
        g.colors.truncate(1);
    }
    Some(g)
}

/// What a plugin answers with.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Backdrop {
    /// None for the theme's own ground.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scene: Option<Scene>,
    /// In how many minutes to ask the plugin again, up to [`MAX_SCENE_MINUTES`]; without it, only as its settings or the
    /// theme change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub again: Option<u16>,
    /// What it does while another window is in use and Mostik's is still seen.
    #[serde(default, skip_serializing_if = "Rest::plays")]
    pub unfocused: Rest,
}

/// Whether a backdrop goes on.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Rest {
    #[default]
    Play,
    /// It stands where it is, as with [`Scene::still`], and goes on from there.
    Still,
}

impl Rest {
    fn plays(&self) -> bool {
        *self == Self::Play
    }
}

impl Backdrop {
    pub fn new(scene: Option<Scene>) -> Self {
        Self {
            scene,
            ..Self::default()
        }
    }

    /// What it does while another window is in use.
    pub fn unfocused(mut self, rest: Rest) -> Self {
        self.unfocused = rest;
        self
    }

    /// Asked for again in `minutes`.
    pub fn again(mut self, minutes: u16) -> Self {
        self.again = Some(minutes);
        self
    }

    /// Why it is refused.
    pub fn problem(&self) -> Option<&'static str> {
        if self.again.is_some_and(|m| !(1..=MAX_SCENE_MINUTES).contains(&m)) {
            return Some("a backdrop is asked for again in a minute to a day");
        }
        self.scene.as_ref()?.problem()
    }
}

/// A backdrop in motion.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Scene {
    pub ground: Ground,
    /// Up to [`MAX_LOOK_SHAPES`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shapes: Vec<Outline>,
    /// Ways to move, of which the figures name theirs: up to [`MAX_SCENE_MOTIONS`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub motions: Vec<Motion>,
    /// Up to [`MAX_SCENE_FIGURES`], each over those before it. The lights come first: what is over them is as faint as the
    /// colours below it let it be.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub figures: Vec<Figure>,
    /// It stands where it is, its dots as faint as shapes: for a switch of the plugin's by which the user stops it. The
    /// same scene with this off goes on from there.
    #[serde(default, skip_serializing_if = "crate::is_false")]
    pub still: bool,
}

/// A shape of the scene: SVG path data of so many pixels, as the outlines of a look are
/// ([`paint::Outline`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Outline {
    /// Lowercase letters, digits and `-`.
    pub id: String,
    pub size: [u16; 2],
    pub path: String,
}

/// Something drawn over the ground.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Figure {
    pub picture: Picture,
    pub color: Color,
    /// Where its middle is, in percent of the width and the height of the chat; a tile covers it all and has none.
    #[serde(default)]
    pub at: [f32; 2],
    /// Up to [`MAX_SCENE_MOVES`] at once, each in a time of its own. Only the last may turn it or change its size.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub moves: Vec<Move>,
}

/// What a figure is.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Picture {
    /// An oval of so many pixels, up to [`MAX_DOT`]: too small to cover a letter, so that it is as bright as it asks
    /// while it goes ([`Scene::goes`]).
    Dot([f32; 2]),
    /// A soft light, of a width in percent of the chat's and a height in pixels, brightest in the middle.
    Glow([f32; 2]),
    /// A shape of the scene, in its size: faint, so that it is not read as a word or a mark.
    Shape(String),
    /// A shape of the scene repeated all over the chat, as faint.
    Tile(String),
}

/// A way to move, played again and again.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Motion {
    /// Lowercase letters, digits and `-`.
    pub id: String,
    /// Two to [`MAX_SCENE_FRAMES`], from 0 to 100.
    pub frames: Vec<Frame>,
}

/// How a figure is at a point of a motion; between two it goes from one to the other.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
pub struct Frame {
    /// When, in percent of the motion's time.
    pub at: f32,
    /// How far from its place to the right and down, in pixels.
    #[serde(skip_serializing_if = "none")]
    pub x: f32,
    #[serde(skip_serializing_if = "none")]
    pub y: f32,
    /// How far besides, in percent of the width and the height of the chat.
    #[serde(skip_serializing_if = "none")]
    pub right: f32,
    #[serde(skip_serializing_if = "none")]
    pub down: f32,
    /// 0 to 1.
    #[serde(skip_serializing_if = "whole")]
    pub opacity: f32,
    /// How wide and how high, of its size, before it is turned; below 0 it is turned over.
    #[serde(skip_serializing_if = "own_size")]
    pub scale: [f32; 2],
    /// In degrees, clockwise.
    #[serde(skip_serializing_if = "none")]
    pub turn: f32,
}

impl Default for Frame {
    fn default() -> Self {
        Self {
            at: 0.0,
            x: 0.0,
            y: 0.0,
            right: 0.0,
            down: 0.0,
            opacity: 1.0,
            scale: [1.0, 1.0],
            turn: 0.0,
        }
    }
}

/// A motion a figure goes by.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Move {
    pub motion: String,
    /// In how many seconds, [`MIN_SCENE_SECS`] to [`MAX_SCENE_SECS`].
    pub secs: f32,
    /// What part of it, the way back included, has gone as the scene begins, 0 to 1: so that figures of one motion do
    /// not go together.
    #[serde(default, skip_serializing_if = "none")]
    pub from: f32,
    /// There and back, rather than from the start again.
    #[serde(default, skip_serializing_if = "crate::is_false")]
    pub back: bool,
    /// It sets out and stops softly at each frame, rather than going evenly.
    #[serde(default, skip_serializing_if = "crate::is_false")]
    pub soft: bool,
}

fn none(v: &f32) -> bool {
    *v == 0.0
}

fn whole(v: &f32) -> bool {
    *v == 1.0
}

fn own_size(v: &[f32; 2]) -> bool {
    *v == [1.0, 1.0]
}

impl Figure {
    pub fn new(picture: Picture, color: Color, at: [f32; 2]) -> Self {
        Self {
            picture,
            color,
            at,
            moves: Vec::new(),
        }
    }

    /// It goes by `m` too, carried by its moves before.
    pub fn goes(mut self, m: Move) -> Self {
        self.moves.push(m);
        self
    }
}

impl Move {
    /// Motion `motion` in `secs` seconds, `from` of it gone at the start.
    pub fn new(motion: &str, secs: f32, from: f32) -> Self {
        Self {
            motion: motion.into(),
            secs,
            from,
            ..Self::default()
        }
    }

    /// There and back, softly.
    pub fn swings(mut self) -> Self {
        (self.back, self.soft) = (true, true);
        self
    }

    /// Softly.
    pub fn softly(mut self) -> Self {
        self.soft = true;
        self
    }
}

/// How fast `value` of `m`'s frames changes at the most by move `by`, in a second: on the average between two frames.
fn rate(m: &Motion, by: &Move, value: impl Fn(&Frame) -> f32) -> f32 {
    let of = |w: &[Frame]| (value(&w[1]) - value(&w[0])).abs() / ((w[1].at - w[0].at) / 100.0 * by.secs);
    m.frames.windows(2).map(of).fold(0.0, f32::max)
}

impl Motion {
    /// Its first frame and its last: where there is no way back, it goes from the one to the other at once.
    fn ends(&self) -> [&Frame; 2] {
        [&self.frames[0], &self.frames[self.frames.len() - 1]]
    }

    /// The most it makes a figure of its size, wide and high.
    fn size(&self) -> [f32; 2] {
        [0, 1].map(|i| self.frames.iter().map(|f| f.scale[i].abs()).fold(0.0, f32::max))
    }

    /// The least it makes it where it is seen: nothing on the way to where it is turned over.
    fn least(&self) -> [f32; 2] {
        [0, 1].map(|i| {
            let sizes = || self.frames.iter().filter(|f| f.opacity > 0.0).map(|f| f.scale[i]);
            let one_way = sizes().all(|s| s > 0.0) || sizes().all(|s| s < 0.0);
            sizes()
                .map(f32::abs)
                .fold(if one_way { f32::INFINITY } else { 0.0 }, f32::min)
        })
    }

    fn problem(&self) -> Option<&'static str> {
        let f = &self.frames;
        if !(2..=MAX_SCENE_FRAMES).contains(&f.len()) {
            return Some("a motion has 2 to 12 frames");
        }
        if f[0].at != 0.0 || f[f.len() - 1].at != 100.0 || !f.windows(2).all(|w| w[1].at - w[0].at >= 1.0) {
            return Some("the frames of a motion go from 0 to 100, by one or more");
        }
        let within = |v: f32, most: f32| v.abs() <= most;
        let ok = f.iter().all(|f| {
            within(f.x, MAX_SCENE_PIXELS)
                && within(f.y, MAX_SCENE_PIXELS)
                && within(f.right, MAX_SCENE_PERCENT)
                && within(f.down, MAX_SCENE_PERCENT)
                && (0.0..=1.0).contains(&f.opacity)
                && f.scale.iter().all(|s| within(*s, MAX_SCENE_SCALE))
                && within(f.turn, MAX_SCENE_TURN)
        });
        (!ok).then_some("a frame moves a figure too far, or has an opacity not of 0 to 1")
    }
}

impl Scene {
    /// Motion `id` of the scene, by its number.
    pub fn motion_at(&self, id: &str) -> Option<usize> {
        self.motions.iter().position(|m| m.id == id)
    }

    fn motion(&self, m: &Move) -> Option<&Motion> {
        self.motions.iter().find(|x| x.id == m.motion)
    }

    /// The moves of `f` with their motions.
    fn moves<'a>(&'a self, f: &'a Figure) -> impl Iterator<Item = (&'a Move, &'a Motion)> {
        f.moves.iter().filter_map(|m| Some((m, self.motion(m)?)))
    }

    /// Whether dot `f` goes over the chat all the time: to a side, or up and down, only one of its moves takes it, by
    /// [`MIN_TRAVEL`] pixels or more before it turns back, and at [`MIN_SPEED`] pixels a second or more. One that does not
    /// go so is drawn as faint as a shape: it may stay under a letter.
    pub fn goes(&self, f: &Figure) -> bool {
        self.travel(f).is_some()
    }

    /// How far dot `f` that [`goes`](Self::goes) does so before it turns back or begins again, in pixels at the least.
    fn travel(&self, f: &Figure) -> Option<f32> {
        // Where a frame has it: in pixels, and in percent of the chat.
        let across: fn(&Frame) -> (f32, f32) = |f| (f.x, f.right);
        let down: fn(&Frame) -> (f32, f32) = |f| (f.y, f.down);
        let ways = [across, down].into_iter().filter_map(|place| {
            let goes = |m: &Motion| m.frames.windows(2).any(|w| place(&w[0]) != place(&w[1]));
            let mut that_way = self.moves(f).filter(|(_, m)| goes(m));
            let (Some((by, motion)), None) = (that_way.next(), that_way.next()) else {
                return None;
            };
            // How far it has gone one way, and the least it did before it turned.
            let (mut run, mut least) = (0.0f32, f32::INFINITY);
            let quick = motion.frames.windows(2).all(|w| {
                let (a, b) = (place(&w[0]), place(&w[1]));
                let (px, percent) = (b.0 - a.0, b.1 - a.1);
                // Pixels against percent keep it in its place in a chat of some size.
                let step = if px * percent < 0.0 {
                    0.0
                } else {
                    px + percent * PERCENT
                };
                let turned = run * step < 0.0;
                if turned {
                    (run, least) = (0.0, least.min(run.abs()));
                }
                run += step;
                step.abs() >= MIN_SPEED * by.secs * (w[1].at - w[0].at) / 100.0
            });
            least = least.min(run.abs());
            (quick && least >= MIN_TRAVEL).then_some(least)
        });
        ways.reduce(f32::max)
    }

    /// Whether the dots that go could together stay under a letter, bright as they are: one after another in a row, longer
    /// than they go.
    fn covers_on(&self) -> bool {
        let side = |f: &Figure| match f.picture {
            Picture::Dot([w, h]) => {
                let [wide, high] = self.grown(f);
                (w * wide).max(h * high)
            }
            _ => 0.0,
        };
        let dots = self.figures.iter().filter(|f| matches!(f.picture, Picture::Dot(_)));
        let mut rows: Vec<(f32, f32)> = dots.filter_map(|f| Some((self.travel(f)?, side(f)))).collect();
        rows.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut long = 0.0;
        rows.into_iter().any(|(far, side)| {
            long += side;
            long > far
        })
    }

    /// The most `f` is of its size, wide and high, by its moves.
    fn grown(&self, f: &Figure) -> [f32; 2] {
        self.moves(f).last().map_or([1.0, 1.0], |(_, m)| m.size())
    }

    /// How many times over figure `f` covers a chat of 900 by 600 pixels.
    fn covers(&self, f: &Figure) -> f32 {
        let [wide, high] = self.grown(f);
        match &f.picture {
            Picture::Dot(_) => 0.0,
            Picture::Glow([w, h]) => w * wide / 100.0 * h * high / 600.0,
            Picture::Shape(id) => {
                let of = |s: &Outline| f32::from(s.size[0]) * wide * f32::from(s.size[1]) * high / 540_000.0;
                self.shapes.iter().find(|s| s.id == *id).map_or(0.0, of)
            }
            Picture::Tile(_) => 1.0,
        }
    }

    /// Why this scene is refused: it names what it does not have, or it is past the limits.
    pub fn problem(&self) -> Option<&'static str> {
        let shapes = self.shapes.iter().map(|s| (&*s.id, s.size, &*s.path));
        if let Some(problem) = paint::shapes_problem(shapes).or_else(|| self.ground.problem()) {
            return Some(problem);
        }
        if self.motions.len() > MAX_SCENE_MOTIONS {
            return Some("too many motions");
        }
        for (i, m) in self.motions.iter().enumerate() {
            if !crate::slug_ok(&m.id) || self.motions[..i].iter().any(|x| x.id == m.id) {
                return Some("a motion has a bad or repeated id");
            }
            if let Some(problem) = m.problem() {
                return Some(problem);
            }
        }
        if self.figures.len() > MAX_SCENE_FIGURES {
            return Some("too many figures");
        }
        let lit = |f: &&Figure| matches!(f.picture, Picture::Glow(_));
        let lights: Vec<Color> = self.figures.iter().filter(lit).map(|f| f.color).collect();
        if lights.len() > MAX_SCENE_GLOWS {
            return Some("too many glows");
        }
        if self.figures.iter().take_while(lit).count() < lights.len() {
            return Some("the glows come before the other figures");
        }
        let several = |mut all: Vec<Color>| {
            all.sort_unstable();
            all.dedup();
            all.len()
        };
        if several(lights) > MAX_GLOW_COLORS {
            return Some("glows of too many colours");
        }
        if several(self.figures.iter().map(|f| f.color).collect()) > MAX_SCENE_COLORS {
            return Some("figures of too many colours");
        }
        if let Some(problem) = self.figures.iter().find_map(|f| self.figure_problem(f)) {
            return Some(problem);
        }
        if self.covers_on() {
            return Some(
                "the dots that go are as bright as they ask: one after another they are no longer than they go",
            );
        }
        let cover: f32 = self.figures.iter().map(|f| self.covers(f)).sum();
        (cover > MAX_SCENE_COVER).then_some("the figures cover the chat more than three times over")
    }

    fn figure_problem(&self, f: &Figure) -> Option<&'static str> {
        if f.moves.len() > MAX_SCENE_MOVES {
            return Some("too many moves of a figure");
        }
        for m in &f.moves {
            if self.motion(m).is_none() {
                return Some("a figure names a motion the scene does not have");
            }
            if !(MIN_SCENE_SECS..=MAX_SCENE_SECS).contains(&m.secs) || !(0.0..=1.0).contains(&m.from) {
                return Some("a move takes half a second to an hour, from a part of 0 to 1");
            }
        }
        let last = f.moves.len().saturating_sub(1);
        let turns = |m: &Motion| m.frames.iter().any(|f| f.turn != 0.0 || f.scale != [1.0, 1.0]);
        if self.moves(f).take(last).any(|(_, m)| turns(m)) {
            return Some("only the last move of a figure turns it or changes its size");
        }
        let [wide, high] = self.grown(f);
        let dot = matches!(f.picture, Picture::Dot(_));
        for (by, m) in self.moves(f) {
            let [a, b] = m.ends();
            let unseen = a.opacity == 0.0 && b.opacity == 0.0;
            if !by.back && !unseen && (a.opacity, a.scale) != (b.opacity, b.scale) {
                return Some("a motion with no way back ends as light and as large as it begins, or is not seen there");
            }
        }
        // How much light there is changes slowly, so that nothing flashes.
        if self.fade(f) > ROUND * if dot { MAX_DOT_FADE } else { MAX_FADE } {
            return Some("a figure comes and goes too fast");
        }
        if !dot && let Some(problem) = self.drift_problem(f) {
            return Some(problem);
        }
        if !f.at.iter().all(|v| (-50.0..=150.0).contains(v)) {
            return Some("a figure is out of the chat");
        }
        match &f.picture {
            Picture::Dot([w, h]) => {
                let fits = |v: f32, grown: f32| (1.0..=MAX_DOT).contains(&v) && v * grown <= ROUND * MAX_DOT;
                (!fits(*w, wide) || !fits(*h, high)).then_some("a dot is 1 to 8 pixels, and no more as it grows")
            }
            Picture::Glow([w, h]) => (!(5.0..=200.0).contains(w) || !(8.0..=600.0).contains(h))
                .then_some("a glow is 5 to 200 percent of the chat wide and 8 to 600 pixels high"),
            Picture::Shape(id) | Picture::Tile(id) => {
                if !self.shapes.iter().any(|s| s.id == *id) {
                    return Some("a figure names a shape the scene does not have");
                }
                let tile = matches!(f.picture, Picture::Tile(_));
                tile.then(|| self.tile_problem(f)).flatten()
            }
        }
    }

    /// How much of its light or of its size `f` gains or loses in a second at the most, by all of its moves.
    fn fade(&self, f: &Figure) -> f32 {
        let one = |(by, m): (&Move, &Motion)| {
            let size = rate(m, by, |f| f.scale[0]).max(rate(m, by, |f| f.scale[1]));
            rate(m, by, |f| f.opacity).max(size)
        };
        self.moves(f).map(one).sum()
    }

    /// Whether the light of a place may change by more than [`MAX_FADE`] in a second by all of the glows together: then they
    /// are drawn in colours that make no flash, however they go. Otherwise they are as bright as text reads on.
    pub fn stirs(&self) -> bool {
        self.figures.iter().map(|f| self.stir(f)).sum::<f32>() > ROUND * MAX_FADE
    }

    /// By how much of its light glow `f` may change a place in a second, at the most: as it fades and grows, which counts the
    /// less the smaller it is, as it goes past, and as it turns.
    fn stir(&self, f: &Figure) -> f32 {
        let Picture::Glow([w, h]) = f.picture else {
            return 0.0;
        };
        let ([wide, high], [most_wide, most_high]) = self
            .moves(f)
            .last()
            .map_or(([1.0; 2], [1.0; 2]), |(_, m)| (m.least(), m.size()));
        let part = |far: f32, of: f32| if far > 0.0 { far / of } else { 0.0 };
        let grows = |of: fn(&Frame) -> f32| self.moves(f).map(|(by, m)| rate(m, by, of)).sum::<f32>();
        let fades = grows(|f| f.opacity) + part(grows(|f| f.scale[0]), wide) + part(grows(|f| f.scale[1]), high);
        let [x, y] = self.speed(f, [|f| f.x, |f| f.y]);
        let [right, down] = self.speed(f, [|f| f.right, |f| f.down]);
        let turned = self.moves(f).any(|(_, m)| m.frames.iter().any(|f| f.turn != 0.0));
        let past = if turned {
            // Across it, whichever way it lies; and its ends go the farther the longer it is.
            let turn = self.speed(f, [|f| f.turn, |_| 0.0])[0].to_radians();
            let long = (w * WIDE * most_wide).max(h * most_high);
            let goes = x + right * WIDE + y + down * TALL + turn * long / 2.0;
            part(goes, (w * PERCENT * wide).min(h * high))
        } else {
            part(x / PERCENT + right, w * wide) + part(y + down * TALL, h * high)
        };
        fades * (self.covers(f) / FLASH).min(1.0) + STEEP * past
    }

    /// How fast `f` goes to a side and up or down at the most, by all of its moves: `of` tells it of a frame.
    fn speed(&self, f: &Figure, of: [fn(&Frame) -> f32; 2]) -> [f32; 2] {
        of.map(|value| {
            let one = |(by, m): (&Move, &Motion)| rate(m, by, value) * if by.soft { SOFT } else { 1.0 };
            self.moves(f).map(one).sum()
        })
    }

    /// A large figure goes and turns slowly, and is not seen where it begins again elsewhere.
    fn drift_problem(&self, f: &Figure) -> Option<&'static str> {
        // A tile is the same one piece further, and any figure after a whole turn.
        let piece = match &f.picture {
            Picture::Tile(id) => self.shapes.iter().find(|s| s.id == *id).map(|s| s.size.map(f32::from)),
            _ => None,
        };
        let same =
            |a: f32, b: f32, piece: Option<f32>| a == b || piece.is_some_and(|p| ((b - a) / p).fract().abs() < 1e-3);
        for (_, m) in self.moves(f).filter(|(by, _)| !by.back) {
            let [a, b] = m.ends();
            let goes_on = same(a.x, b.x, piece.map(|p| p[0]))
                && same(a.y, b.y, piece.map(|p| p[1]))
                && (a.right, a.down) == (b.right, b.down)
                && same(a.turn, b.turn, Some(360.0));
            if !goes_on && a.opacity > 0.0 {
                return Some("a glow or a shape that begins again elsewhere has an opacity of 0 there");
            }
        }
        let [x, y] = self.speed(f, [|f| f.x, |f| f.y]);
        if let Some([w, h]) = piece {
            return (x / w + y / h > ROUND * MAX_TILES_PAST)
                .then_some("more than three pieces of a tile go past a point in a second");
        }
        let [right, down] = self.speed(f, [|f| f.right, |f| f.down]);
        let part = |px: f32, percent: f32| px / MAX_DRIFT + percent / MAX_DRIFT_PERCENT;
        let turn = self.speed(f, [|f| f.turn, |_| 0.0])[0];
        (part(x, right).hypot(part(y, down)) > ROUND || turn > ROUND * MAX_DRIFT_TURN)
            .then_some("a glow or a shape goes or turns too fast")
    }

    /// A tile goes by pixels only, and not far: it is drawn over the edges of the chat by as much.
    fn tile_problem(&self, f: &Figure) -> Option<&'static str> {
        if f.at != [0.0, 0.0] {
            return Some("a tile covers the chat and has no place");
        }
        let flat = |f: &Frame| (f.right, f.down, f.turn, f.scale) == (0.0, 0.0, 0.0, [1.0, 1.0]);
        let far = |of: fn(&Frame) -> f32| -> f32 {
            let most = |m: &Motion| m.frames.iter().map(|f| of(f).abs()).fold(0.0, f32::max);
            self.moves(f).map(|(_, m)| most(m)).sum()
        };
        let near = far(|f| f.x).max(far(|f| f.y)) <= f32::from(MAX_SHAPE_SIZE);
        let all = near && self.moves(f).all(|(_, m)| m.frames.iter().all(flat));
        (!all).then_some("a tile goes by up to 256 pixels in all and fades, and neither turns nor grows")
    }
}

/// What is at a limit by the numbers it is written in may come out a little over it.
const ROUND: f32 = 1.001;

/// What part of a chat a glow covers to be large enough for a flash: the square of it, of which the middle, a third, is light.
const FLASH: f32 = 0.125;

/// How much of its light a glow loses at the most from its middle to a side, for each of its sizes: see its picture in the
/// window (`backdrop::picture`).
const STEEP: f32 = 2.7;

/// A percent of the width of a chat, and of its height, in pixels, in a large window.
const WIDE: f32 = 20.0;
const TALL: f32 = 10.0;

/// How much faster than on the average one goes between two frames that are left and reached softly.
const SOFT: f32 = 1.75;

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// A sky with stars, a glow below, and a spark that rises, sways and goes out.
    fn sample() -> Scene {
        serde_json::from_value(json!({
            "shapes": [{"id": "star", "size": [96, 96], "path": "M10 18 l3 0 l0 3 Z"}],
            "ground": {"colors": ["#0b0f1b"], "angle": 180},
            "motions": [
                {"id": "rise", "frames": [{"at": 0, "y": 24}, {"at": 100, "down": -90}]},
                {"id": "sway", "frames": [{"at": 0, "x": -11}, {"at": 100, "x": 11}]},
                {"id": "out", "frames": [{"at": 0, "opacity": 0}, {"at": 7}, {"at": 100, "opacity": 0}]},
                {"id": "fall", "frames": [{"at": 0}, {"at": 100, "y": 96}]}
            ],
            "figures": [
                {"picture": {"glow": [58, 40]}, "color": "#6a1a08", "at": [50, 100], "moves": [{"motion": "out", "secs": 12, "soft": true}]},
                {"picture": {"tile": "star"}, "color": "#dfe8f2", "moves": [{"motion": "fall", "secs": 6}]},
                {"picture": {"dot": [3, 4.5]}, "color": "#6a1a08", "at": [20, 100], "moves": [
                    {"motion": "rise", "secs": 9, "from": 0.4}, {"motion": "sway", "secs": 2, "back": true}, {"motion": "out", "secs": 9}]},
                {"picture": {"shape": "star"}, "color": "#dfe8f2", "at": [70, 30]}
            ]
        }))
        .unwrap()
    }

    #[test]
    fn a_scene_has_its_limits() {
        assert_eq!(sample().problem(), None);
        // What is as it is without a word is not written.
        let json = serde_json::to_string(&sample()).unwrap();
        assert!(
            !json.contains("scale") && !json.contains("still") && !json.contains("null"),
            "{json}"
        );
        assert_eq!(serde_json::from_str::<Scene>(&json).unwrap(), sample());
        assert!(serde_json::from_str::<Scene>(&json.replacen("\"ground\"", "\"css\":\"x\",\"ground\"", 1)).is_err());
        for bad in ["red", "#0b0f1", "#0b0f1b;", "url(x)"] {
            assert!(
                serde_json::from_str::<Scene>(&json.replacen("#0b0f1b", bad, 1)).is_err(),
                "{bad}"
            );
        }
        let of = |again: Option<u16>| {
            let b = Backdrop::new(None);
            again.map_or(b.clone(), |m| b.again(m)).problem()
        };
        let rests = Backdrop::new(None).unfocused(Rest::Still);
        assert_eq!(serde_json::to_string(&rests).unwrap(), r#"{"unfocused":"still"}"#);
        assert_eq!(serde_json::to_string(&Backdrop::new(None)).unwrap(), "{}");
        assert!(of(None).is_none() && of(Some(1)).is_none() && of(Some(0)).is_some() && of(Some(1441)).is_some());
        type Change = fn(&mut Scene);
        let cases: Vec<(&str, Change)> = vec![
            ("no ground", |s| s.ground.colors.clear()),
            ("angle", |s| s.ground.angle = 360),
            ("five colours", |s| s.ground.colors = vec![Color::default(); 5]),
            ("repeated shape", |s| s.shapes.push(s.shapes[0].clone())),
            ("small shape", |s| s.shapes[0].size = [15, 96]),
            ("a glow over a figure", |s| s.figures.swap(0, 1)),
            ("bad path", |s| s.shapes[0].path = "M0 0 url(x)".into()),
            ("unknown shape", |s| {
                s.figures[3].picture = Picture::Shape("gone".into())
            }),
            ("unknown tile", |s| s.figures[1].picture = Picture::Tile("gone".into())),
            ("unknown motion", |s| s.figures[1].moves[0].motion = "gone".into()),
            ("repeated motion", |s| s.motions[1].id = "rise".into()),
            ("one frame", |s| s.motions[0].frames.truncate(1)),
            ("no end", |s| s.motions[0].frames[1].at = 99.0),
            ("frames back", |s| s.motions[2].frames[1].at = 0.0),
            ("too far", |s| s.motions[0].frames[1].down = -201.0),
            ("not a number", |s| s.motions[0].frames[1].x = f32::NAN),
            ("opacity", |s| s.motions[2].frames[1].opacity = 1.1),
            ("large dot", |s| s.figures[2].picture = Picture::Dot([4.0, 8.5])),
            ("a dot that grows large", |s| {
                s.figures[2].picture = Picture::Dot([5.0, 5.0]);
                s.motions[2].frames[1].scale = [2.0, 1.0];
            }),
            ("a figure out of the chat", |s| s.figures[3].at = [151.0, 0.0]),
            ("a place of a tile", |s| s.figures[1].at = [10.0, 0.0]),
            ("a tile that turns", |s| s.motions[3].frames[1].turn = 90.0),
            ("a tile past its edge", |s| s.motions[3].frames[1].y = 257.0),
            ("a tile too fast", |s| {
                s.motions[3].frames[1].y = 256.0;
                s.figures[1].moves[0].secs = 0.8;
            }),
            ("too short", |s| s.figures[0].moves[0].secs = 0.4),
            ("too long", |s| s.figures[0].moves[0].secs = 3601.0),
            ("from", |s| s.figures[0].moves[0].from = 1.5),
            ("high glow", |s| s.figures[0].picture = Picture::Glow([50.0, 601.0])),
            ("too many moves", |s| {
                let m = s.figures[2].moves[0].clone();
                s.figures[2].moves.push(m)
            }),
            ("too many figures", |s| {
                s.figures = vec![s.figures[3].clone(); MAX_SCENE_FIGURES + 1]
            }),
            ("too many colours", |s| {
                let of = |i: u32| Figure {
                    color: Color::rgb(i),
                    ..s.figures[3].clone()
                };
                s.figures = (0..17).map(of).collect()
            }),
            ("too many tiles", |s| s.figures = vec![s.figures[1].clone(); 4]),
            // One after another they would be a bright line, longer than they go.
            ("a row of bright dots", |s| {
                s.figures[2].picture = Picture::Dot([5.0, 7.0]);
                s.figures = vec![s.figures[2].clone(); 50];
            }),
            ("a short row that goes to and fro", |s| {
                s.motions[0].frames = vec![
                    Frame::default(),
                    Frame {
                        at: 100.0,
                        x: 60.0,
                        ..Frame::default()
                    },
                ];
                s.figures[2].moves.truncate(1);
                s.figures[2].picture = Picture::Dot([8.0, 5.0]);
                s.figures = vec![s.figures[2].clone(); 8];
            }),
            ("a tile that goes far by two moves", |s| {
                s.motions[3].frames[1].y = 192.0;
                let again = s.figures[1].moves[0].clone();
                s.figures[1].moves.push(again);
            }),
            ("large glows", |s| {
                s.figures[0].picture = Picture::Glow([200.0, 600.0]);
                s.figures.insert(0, s.figures[0].clone());
            }),
            ("a move that turns it before another", |s| {
                s.motions[1].frames[1].turn = 90.0
            }),
            ("too many glows", |s| {
                s.figures = vec![s.figures[0].clone(); MAX_SCENE_GLOWS + 1]
            }),
        ];
        for (what, change) in cases {
            let mut s = sample();
            change(&mut s);
            assert!(s.problem().is_some(), "{what}");
        }
    }

    /// What is large comes, goes and turns slowly, by all of its moves together: so nothing flashes, whatever its frames.
    #[test]
    fn nothing_changes_fast() {
        // The glow has these frames in `secs`, there and back or not.
        let glow = |frames: serde_json::Value, secs: f32, back: bool| {
            let mut s = sample();
            s.motions[2].frames = serde_json::from_value(frames).unwrap();
            s.figures.truncate(1);
            s.figures[0].moves[0] = Move {
                back,
                ..Move::new("out", secs, 0.0)
            };
            s
        };
        let fits = |s: &Scene| s.problem().is_none();
        let breath = || json!([{"at": 0, "opacity": 0}, {"at": 100}]);
        assert!(fits(&glow(breath(), 1.0, true)) && !fits(&glow(breath(), 0.8, true)));
        // It begins again with a jump.
        assert!(!fits(&glow(breath(), 60.0, false)));
        assert!(!fits(&glow(
            json!([{"at": 0, "scale": [1, 1]}, {"at": 100, "scale": [1, 2]}]),
            60.0,
            false
        )));
        // A flash in a long rest, and one between two plateaus.
        assert!(!fits(&glow(
            json!([{"at": 0}, {"at": 1, "opacity": 0}, {"at": 2}, {"at": 100}]),
            60.0,
            false
        )));
        // It may end small where it is not seen.
        let gone = |opacity: f32| json!([{"at": 0, "opacity": opacity}, {"at": 50}, {"at": 100, "opacity": opacity, "scale": [0.2, 0.2]}]);
        assert!(fits(&glow(gone(0.0), 9.0, false)) && !fits(&glow(gone(0.1), 9.0, false)));
        // Its size gives as much light as its opacity, and two moves twice as much.
        assert!(!fits(&glow(
            json!([{"at": 0}, {"at": 100, "scale": [1, 0]}]),
            0.8,
            true
        )));
        let mut s = glow(breath(), 1.5, true);
        assert!(fits(&s));
        let twice = s.figures[0].moves[0].clone();
        s.figures[0].moves.push(twice);
        assert!(!fits(&s));
        // A dot may twinkle, and not faster than three times a second.
        for (secs, ok) in [(0.5f32, true), (0.3, false)] {
            let mut s = glow(
                json!([{"at": 0}, {"at": 50, "opacity": 0}, {"at": 100}]),
                secs.max(0.5),
                false,
            );
            s.figures[0].picture = Picture::Dot([3.0, 3.0]);
            if !ok {
                s.motions[2].frames[1].at = 20.0;
            }
            assert_eq!(fits(&s), ok, "{secs}");
        }
        // It turns by a quarter in a second, goes by 120 pixels or an eighth of the chat, and more slowly if softly.
        assert!(fits(&glow(json!([{"at": 0}, {"at": 100, "turn": 360}]), 4.0, false)));
        assert!(!fits(&glow(json!([{"at": 0}, {"at": 100, "turn": 360}]), 3.9, false)));
        assert!(fits(&glow(json!([{"at": 0}, {"at": 100, "x": 120}]), 1.0, true)));
        assert!(!fits(&glow(
            json!([{"at": 0}, {"at": 100, "x": 120, "right": 1}]),
            1.0,
            true
        )));
        assert!(!fits(&glow(json!([{"at": 0}, {"at": 100, "right": 100}]), 0.5, true)));
        let mut s = glow(json!([{"at": 0}, {"at": 100, "x": 120}]), 1.0, true);
        s.figures[0].moves[0].soft = true;
        assert!(!fits(&s));
        // It begins again elsewhere where it is not seen.
        let far = |opacity: f32| {
            let end = |at: f32, x: f32| json!({"at": at, "x": x, "opacity": opacity});
            glow(
                json!([end(0.0, 0.0), {"at": 50, "x": 50}, end(100.0, 100.0)]),
                20.0,
                false,
            )
        };
        assert!(fits(&far(0.0)) && !fits(&far(0.5)));
        // A tile begins again one piece further, and three pieces of it pass in a second.
        let tile = |y: f32, secs: f32| {
            let mut s = sample();
            s.motions[3].frames[1].y = y;
            s.figures[1].moves[0].secs = secs;
            s.shapes[0].size = [96, 32];
            s.shapes[0].path = "M10 8 l3 0 l0 3 Z".into();
            s
        };
        assert!(fits(&tile(96.0, 6.0)) && !fits(&tile(100.0, 6.0)));
        assert!(fits(&tile(64.0, 0.7)) && !fits(&tile(64.0, 0.6)));
        // To a side at the same time, twice as many.
        let mut s = tile(64.0, 1.0);
        assert!(fits(&s));
        s.motions[3].frames[1].x = 192.0;
        assert!(!fits(&s));
    }

    /// Glows that change the light of a place fast, all together, are told from those that do it slowly: the first are drawn
    /// too faint for a flash.
    #[test]
    fn glows_that_stir() {
        let of = |n: usize, size: [f32; 2], frames: serde_json::Value, secs: f32, back: bool| {
            let mut s = sample();
            s.motions[2].frames = serde_json::from_value(frames).unwrap();
            let at = |k: usize| Move {
                back,
                ..Move::new("out", secs, k as f32 / n as f32)
            };
            let glow = |k| Figure::new(Picture::Glow(size), Color::rgb(0xffffff), [50.0, 50.0]).goes(at(k));
            s.figures = (0..n).map(glow).collect();
            assert_eq!(s.problem(), None);
            s.stirs()
        };
        // Large ones that come and go in turn, and small ones, which are no flash.
        let breath = || json!([{"at": 0, "opacity": 0}, {"at": 100}]);
        assert!(!of(1, [100.0, 200.0], breath(), 1.0, true) && of(3, [100.0, 200.0], breath(), 1.0, true));
        assert!(!of(8, [100.0, 200.0], breath(), 9.0, true) && !of(3, [50.0, 40.0], breath(), 1.5, true));
        // One that goes by, and a row of them.
        let falls = |to: f32| json!([{"at": 0}, {"at": 100, "y": to}]);
        assert!(!of(1, [100.0, 120.0], falls(120.0), 9.0, true) && of(1, [100.0, 120.0], falls(120.0), 1.0, true));
        assert!(of(8, [100.0, 120.0], falls(120.0), 9.0, true));
        // A tenth as high, it goes past the sooner, also where it lies across its way; so does one turned over.
        let low = |scale: [f32; 2], x: f32, y: f32, turn: f32| {
            let end = |at: u8, scale: f32, k: f32| json!({"at": at, "x": x * k, "y": y * k, "turn": turn, "scale": [1, scale]});
            json!([end(0, scale[0], 0.0), end(100, scale[1], 1.0)])
        };
        assert!(!of(1, [100.0, 120.0], low([1.0, 1.0], 0.0, 40.0, 0.0), 6.0, true));
        assert!(of(1, [100.0, 120.0], low([0.1, 0.1], 0.0, 40.0, 0.0), 6.0, true));
        assert!(!of(1, [100.0, 120.0], low([0.1, 0.1], 40.0, 0.0, 0.0), 6.0, true));
        assert!(of(1, [100.0, 120.0], low([0.1, 0.1], 40.0, 0.0, 90.0), 6.0, true));
        assert!(of(1, [100.0, 120.0], low([-0.5, 0.5], 0.0, 40.0, 0.0), 6.0, true));
        // Sixteen times as high and back, by a little of its whole size.
        let grows =
            json!([{"at": 0, "scale": [2, 0.01]}, {"at": 50, "scale": [2, 0.16]}, {"at": 100, "scale": [2, 0.01]}]);
        assert!(of(1, [100.0, 600.0], grows, 0.5, false));
        // A long one that turns, and a round one.
        let turn = || json!([{"at": 0}, {"at": 100, "turn": 360}]);
        assert!(of(1, [100.0, 60.0], turn(), 9.0, false) && !of(1, [15.0, 300.0], turn(), 120.0, false));
        // It may come from nothing where it is not seen.
        let comes = json!([
            {"at": 0, "opacity": 0, "scale": [1, 0]}, {"at": 25}, {"at": 75, "y": 40}, {"at": 100, "y": 40, "opacity": 0, "scale": [1, 0]}
        ]);
        assert!(!of(1, [50.0, 120.0], comes, 20.0, true));
    }

    /// Only a dot that goes over the chat all the time is as bright as it asks.
    #[test]
    fn a_dot_that_stays_is_not_bright() {
        let s = sample();
        assert!(s.goes(&s.figures[2]));
        assert!(!s.goes(&s.figures[3]) && !s.goes(&s.figures[0]));
        type Change = fn(&mut Scene);
        let cases: [(&str, Change); 6] = [
            ("it sways by 22 pixels", |s| drop(s.figures[2].moves.remove(0))),
            ("it goes for an hour", |s| s.figures[2].moves[0].secs = 3600.0),
            ("it waits, and then goes at once", |s| {
                let mut wait = s.motions[0].frames[0];
                wait.at = 99.0;
                s.motions[0].frames.insert(1, wait);
            }),
            ("it goes back by another move", |s| {
                s.motions[1].frames = vec![
                    Frame {
                        down: -90.0,
                        ..Frame::default()
                    },
                    Frame {
                        at: 100.0,
                        ..Frame::default()
                    },
                ]
            }),
            ("pixels against percent", |s| s.motions[0].frames[1].y = 456.0),
            ("by 20 pixels up", |s| {
                s.motions[0].frames = vec![
                    Frame {
                        y: 20.0,
                        ..Frame::default()
                    },
                    Frame {
                        at: 100.0,
                        ..Frame::default()
                    },
                ]
            }),
        ];
        for (what, change) in cases {
            let mut s = sample();
            change(&mut s);
            assert_eq!(s.problem(), None, "{what}");
            assert!(!s.goes(&s.figures[2]), "{what}");
        }
    }

    fn inks([text, muted, link]: [u32; 3]) -> Inks {
        Inks::of([text, text, muted, link, text, link].map(Color::rgb))
    }

    /// Nothing is hard to read between two colours of a ground either, and what is so stays as it is.
    #[test]
    fn a_ground_reads_all_over() {
        let mut t = Theme {
            dark: true,
            ground: Color::rgb(0x1b1f27),
            inks: inks([0xd5dae3, 0x95a1b5, 0x82b5ee]),
            ..Theme::default()
        };
        for want in [[0x1f2e49, 0x24405f], [0xff0000, 0x00ff00], [0xffffff, 0x000000]] {
            let g = t.nearest_ground(&Ground::new(want.map(Color::rgb), 135));
            assert!(g.shades().into_iter().all(|c| t.reads(c)), "{g:?}");
            assert_eq!((g.angle, t.nearest_ground(&g)), (135, g.clone()));
        }
        // Black reads on red and on green, not on the brown between them.
        (t.ground, t.inks) = (Color::rgb(0x808080), inks([0; 3]));
        let g = Ground::new([0xff0000, 0x00a000].map(Color::rgb), 0);
        assert!(g.colors.iter().all(|c| t.reads(*c)) && !g.shades().into_iter().all(|c| t.reads(c)));
        assert_eq!(t.nearest_ground(&g), g.colors[0].into());
    }

    /// What is faint is seen as no flash, however fast it goes past or comes and goes: not on white, nor in red.
    #[test]
    fn what_is_faint_does_not_flash() {
        let of = |dark, ground, text| Theme {
            dark,
            ground: Color::rgb(ground),
            inks: inks([text; 3]),
            ..Theme::default()
        };
        for t in [of(true, 0x1b1f27, 0xd5dae3), of(false, 0xffffff, 0x1d1c1d)] {
            for want in [0x000000, 0xffffff, 0xff0000, 0x0000ff].map(Color::rgb) {
                let Some(c) = t.faint(want, &[t.ground]) else { continue };
                assert!(!paint::flashes(t.ground.0, c.0), "{want:?} {c:?}");
            }
        }
        assert!(paint::flashes([0; 3], [0xff; 3]) && paint::flashes([0xff, 0, 0], [0; 3]));
        assert!(!paint::flashes([0xff; 3], [0xf0; 3]) && !paint::flashes([0x1b, 0x1f, 0x27], [0x30; 3]));
    }

    /// A plugin has the rules Mostik draws by: what they give reads and is faint, and stays as it is by them.
    #[test]
    fn a_plugin_makes_colours_of_a_theme() {
        let of = |dark: bool, ground, of: [u32; 3]| Theme {
            dark,
            ground: Color::rgb(ground),
            main: Color::rgb(0x1164a3),
            inks: inks(of),
            ..Theme::default()
        };
        for t in [
            of(true, 0x1b1f27, [0xd5dae3, 0x95a1b5, 0x82b5ee]),
            of(false, 0xffffff, [0x1d1c1d, 0x616061, 0x1264a3]),
        ] {
            assert!(t.reads(t.ground));
            for want in [0x000000, 0xffffff, 0xff0000, 0x00ff00, 0x808080].map(Color::rgb) {
                let c = t.nearest(want);
                assert!(t.reads(c) && t.nearest(c) == c, "{want:?} {c:?}");
                // A shape is faint on what it lies on, not only on the ground of the theme.
                let on = [t.ground, t.nearest(Color::rgb(0x8090b0))];
                if let Some(shape) = t.nearest_shape(&want.into(), &on) {
                    let far = |u: &Color| paint::contrast(u.0, shape.colors[0].0) <= paint::MAX_TEXTURE + 1e-9;
                    assert!(t.reads(shape.colors[0]) && on.iter().all(far), "{want:?} {shape:?}");
                    assert_eq!(t.nearest_shape(&shape, &on).as_ref(), Some(&shape));
                }
                let faint = t.faint(want, &[t.ground, c]);
                if let Some(f) = faint {
                    let far = |u: Color| paint::contrast(u.0, f.0);
                    assert!(
                        t.reads(f) && far(t.ground) <= paint::MAX_TEXTURE + 1e-9 && far(c) <= paint::MAX_TEXTURE + 1e-9
                    );
                    assert_eq!(t.faint(f, &[t.ground, c]), faint);
                }
            }
        }
        // Between black and white there is nothing faint on both.
        let t = of(true, 0x1b1f27, [0xd5dae3; 3]);
        assert_eq!(t.nearest_shape(&t.surface.into(), &[0, 0xffffff].map(Color::rgb)), None);
        assert_eq!(Color::rgb(0xff8a2a).mix(Color::default(), 0.5), Color([128, 69, 21]));
        assert_eq!(serde_json::to_string(&Color::rgb(0x0a00ff)).unwrap(), "\"#0a00ff\"");
    }
}
