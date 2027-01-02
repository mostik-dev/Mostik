//! What is behind the messages of the chats: the scene of the plugin whose backdrop the user turned on
//! ([`mostik_plugin_api::scene`]). The plugin computes it and Mostik plays it: its colours are kept to what text reads
//! on ([`toned`]), its motions become a style sheet of the page ([`Played`]), and its figures stand between the ground
//! and the feed ([`Behind`]). No text of the plugin gets to a style or a picture: all is written here, of numbers.

use std::fmt::Write as _;
use std::sync::Arc;

use leptos::ev;
use leptos::prelude::*;

use super::asked::{self, Answer, Asked};
use super::painted::{self, Known, Sheet};
use super::state::{Ctx, ctx};
use super::timers::on_visibility;
use crate::bridge::look::paint::{self, Color, Rgb};
use crate::bridge::scene::{Figure, Frame, Motion, Picture, Rest, Theme};
use crate::bridge::{self, Scene};

/// The backdrop on the page.
#[derive(Clone, PartialEq)]
pub struct Backdrop {
    pub scene: Arc<Scene>,
    played: Arc<Played>,
    /// What it does while another window is in use.
    unfocused: Rest,
}

/// The colour of figure `n` of a scene in the styles, or its picture where it is a shape: set by [`toned`].
fn ink_var(n: usize) -> String {
    format!("--scene-i{n}")
}

/// A scene in colours that text reads on in a theme.
#[derive(Debug, Default, PartialEq)]
pub(super) struct Toned {
    pub vars: Vec<(String, String)>,
    /// All the colours a message may lie on.
    pub under: Vec<Rgb>,
}

/// The style variables of `scene` in theme `t`, every value written here. Its colours are the plugin's, as near to them
/// as text reads; a figure that cannot be made so is left out. Dots are bright as they go, not where all stands `still`.
pub(super) fn toned(scene: &Scene, t: &Theme, still: bool) -> Toned {
    let ground = t.nearest_ground(&scene.ground);
    let mut out = Toned {
        vars: vec![("--scene-ground".into(), painted::gradient(&ground))],
        under: ground.shades().iter().map(|c| c.0).collect(),
    };
    // What each colour came to, for a light and for what is faint; and the pictures made, by the figure that has each.
    let stirs = scene.stirs();
    let (mut lights, mut faint) = (Known::default(), Known::default());
    let mut pictures: Vec<(&str, Rgb, usize)> = Vec::new();
    for (n, f) in scene.figures.iter().enumerate() {
        let ink = match f.picture {
            // It covers no letter and stays under none: it is as bright as it asks.
            Picture::Dot(_) if !still && scene.goes(f) => Some(f.color.0),
            Picture::Glow(_) => lights.get(f.color, |c| lit(*c, t, &mut out.under, stirs)),
            _ => faint.get(f.color, |c| {
                let under: Vec<Color> = out.under.iter().map(|c| Color(*c)).collect();
                let ink = t.faint(*c, &under).map(|c| c.0);
                out.under.extend(ink);
                ink
            }),
        };
        let Some(ink) = ink else { continue };
        let value = match &f.picture {
            Picture::Shape(id) | Picture::Tile(id) => {
                if let Some((_, _, of)) = pictures.iter().find(|(s, c, _)| s == id && *c == ink) {
                    format!("var({})", ink_var(*of))
                } else {
                    let shape = scene.shapes.iter().find(|s| s.id == *id);
                    let Some(outline) = shape.and_then(|s| paint::Outline::parse(&s.path, s.size).ok()) else {
                        continue;
                    };
                    let size = shape.map_or([0, 0], |s| s.size);
                    pictures.push((id, ink, n));
                    format!("url(\"{}\")", paint::data_uri(&outline.svg(size, Some(ink), None)))
                }
            }
            _ => paint::hex(ink),
        };
        out.vars.push((ink_var(n), value));
    }
    out
}

/// The light of colour `want` over `under`, to which its shades are added: as near to it as text reads on every one
/// between it and all it lies on, which it fades into; where the lights change fast (`stirs`), so near to these too that it
/// is seen as no flash. None where there is none.
fn lit(want: Color, t: &Theme, under: &mut Vec<Rgb>, stirs: bool) -> Option<Rgb> {
    let of = |k: u32| t.ground.mix(want, f64::from(k) / 20.0);
    let c = (1..=20).rev().map(of).find(|c| {
        let fits = |u: &Rgb| t.fades(Color(*u), *c) && !(stirs && paint::flashes(*u, c.0));
        under.iter().all(fits)
    })?;
    *under = under.iter().flat_map(|u| paint::shades(*u, c.0)).collect();
    under.sort_unstable();
    under.dedup();
    Some(c.0)
}

/// A scene as the page plays it, in no colours: the same where only they change, so that nothing begins anew.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Played {
    /// The motions, and what each figure is and how it goes, by the classes below.
    css: String,
    /// The classes of the elements of each figure, one in another.
    figures: Vec<Vec<String>>,
}

/// `v` as the styles write it, with no more of it than shows.
fn num(v: f32) -> String {
    let s = format!("{v:.3}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s.is_empty() || s == "-0" {
        "0".into()
    } else {
        s.into()
    }
}

/// The frames of `m`: what never changes in it is left out, so that the page does not work on it.
fn keyframes(m: &Motion) -> String {
    let fades = m.frames.iter().any(|f| f.opacity != 1.0);
    let moves = m
        .frames
        .iter()
        .any(|f| (f.x, f.y, f.right, f.down) != (0.0, 0.0, 0.0, 0.0));
    let grows = m.frames.iter().any(|f| f.scale != [1.0, 1.0]);
    let turns = m.frames.iter().any(|f| f.turn != 0.0);
    let mut out = String::new();
    for f in &m.frames {
        let _ = write!(out, "{}%{{", num(f.at));
        if fades {
            let _ = write!(out, "opacity:{};", num(f.opacity));
        }
        if moves || grows || turns {
            out.push_str("transform:");
            if moves {
                let far = |percent: f32, unit: &str, px: f32| format!("calc({}{unit} + {}px)", num(percent), num(px));
                let _ = write!(
                    out,
                    "translate({},{})",
                    far(f.right, "cqw", f.x),
                    far(f.down, "cqh", f.y)
                );
            }
            if turns {
                let _ = write!(out, " rotate({}deg)", num(f.turn));
            }
            // Of its own width and height, before it is turned.
            if grows {
                let _ = write!(out, " scale({},{})", num(f.scale[0]), num(f.scale[1]));
            }
            out.push(';');
        }
        out.push('}');
    }
    out
}

/// How figure `f`, the scene's `n`th, is drawn, but where it is and how it goes.
fn picture(scene: &Scene, n: usize, f: &Figure) -> String {
    let ink = format!("var({})", ink_var(n));
    let sized = |id: &str| {
        let shape = scene.shapes.iter().find(|s| s.id == id);
        shape.map_or([0, 0], |s| s.size)
    };
    match &f.picture {
        Picture::Dot([w, h]) => format!(
            "width:{}px;height:{}px;border-radius:50%;background:{ink}",
            num(*w),
            num(*h)
        ),
        Picture::Glow([w, h]) => {
            let part = |n: u8| format!("color-mix(in srgb,{ink} {n}%,transparent)");
            format!(
                "width:{}cqw;height:{}px;background:radial-gradient(50% 50% at 50% 50%,{ink},{} 42%,{} 74%,transparent)",
                num(*w),
                num(*h),
                part(66),
                part(24),
            )
        }
        Picture::Shape(id) => {
            let [w, h] = sized(id);
            format!("width:{w}px;height:{h}px;background:{ink} 0 0/{w}px {h}px no-repeat")
        }
        Picture::Tile(id) => {
            let [w, h] = sized(id);
            format!("translate:none;background:{ink} 0 0/{w}px {h}px repeat")
        }
    }
}

/// What `scene` is on the page.
fn played(scene: &Scene) -> Played {
    let mut out = Played::default();
    for (i, m) in scene.motions.iter().enumerate() {
        let _ = write!(out.css, "@keyframes scene-{i}{{{}}}", keyframes(m));
    }
    for (n, f) in scene.figures.iter().enumerate() {
        let tile = matches!(f.picture, Picture::Tile(_));
        if tile {
            // Over each edge of the chat by as far as it goes from it.
            let far = |of: fn(&Frame) -> f32| -> f32 {
                let motions = f.moves.iter().filter_map(|m| scene.motion_at(&m.motion));
                let most = |i: usize| scene.motions[i].frames.iter().map(of).fold(0.0, f32::max);
                motions.map(most).sum()
            };
            let edges = [far(|f| f.y), far(|f| -f.x), far(|f| -f.y), far(|f| f.x)].map(|n| format!("{}px", num(-n)));
            let _ = write!(out.css, ".scene .f{n}{{inset:{}}}", edges.join(" "));
        } else {
            let _ = write!(out.css, ".scene .f{n}{{left:{}%;top:{}%}}", num(f.at[0]), num(f.at[1]));
        }
        let mut elements: Vec<String> = Vec::new();
        for (k, m) in f.moves.iter().enumerate() {
            let Some(motion) = scene.motion_at(&m.motion) else {
                continue;
            };
            let _ = write!(
                out.css,
                ".scene .f{n}m{k}{{animation:scene-{motion} {}s {} {}s infinite {} var(--scene-play,running)}}",
                num(m.secs),
                if m.soft { "ease-in-out" } else { "linear" },
                num(-m.from * m.secs * if m.back { 2.0 } else { 1.0 }),
                if m.back { "alternate" } else { "normal" },
            );
            elements.push(format!("f{n}m{k}"));
        }
        let _ = write!(out.css, ".scene .p{n}{{{}}}", picture(scene, n, f));
        match elements.last_mut() {
            Some(last) => *last = format!("{last} p{n} picture"),
            None => elements.push(format!("p{n} picture")),
        }
        elements[0] = format!("{} f{n}", elements[0]);
        if tile {
            for inner in &mut elements[1..] {
                inner.push_str(" all");
            }
        }
        out.figures.push(elements);
    }
    out
}

/// The scene of the user's backdrop, between the ground of the chat (`chat-body`) and its feed.
#[component]
pub(super) fn Behind() -> impl IntoView {
    let c = ctx();
    let played = Memo::new(move |_| c.backdrop.with(|b| b.now.as_ref().map(|b| b.played.clone())));
    let figure = |elements: &Vec<String>| {
        elements.iter().rev().fold(None::<AnyView>, |inner, class| {
            Some(view! { <b class=class.clone()>{inner}</b> }.into_any())
        })
    };
    move || {
        played.get().map(|p| {
            view! {
                <div class="scene" aria-hidden="true">
                    {p.figures.iter().map(figure).collect_view()}
                </div>
            }
        })
    }
}

/// Asks the plugin for its scene as the user turns it on, changes its settings or the theme, and when it said to; and plays
/// it as the window is in sight and in use.
pub(super) fn ask_as_it_changes(c: Ctx) {
    let wanted = Memo::new(move |_| {
        let calm = c.calm.get();
        c.settings.with(|s| {
            c.plugins.with(|p| {
                c.theme
                    .with(|t| Asked::new(p, s.backdrop.as_ref(), |p| p.backdrop, t.as_ref(), calm, s.lang))
            })
        })
    });
    on_visibility(move |_| play(c));
    // As another window comes into use or this one again: where it rests then, its dots are as faint as shapes.
    let turned = move || {
        play(c);
        let bright = |b: &Backdrop| {
            let dot = |f: &Figure| matches!(f.picture, Picture::Dot(_)) && b.scene.goes(f);
            b.unfocused == Rest::Still && b.scene.figures.iter().any(dot)
        };
        if c.backdrop.with_untracked(|b| b.now.as_ref().is_some_and(bright)) {
            painted::paint_soon(c);
        }
    };
    let _ = window_event_listener(ev::focus, move |_| turned());
    let _ = window_event_listener(ev::blur, move |_| turned());
    let ask = async |asked: Asked| {
        let backdrop = bridge::plugin_backdrop(asked.of, asked.theme, asked.calm, asked.lang).await?;
        // Checked by the backend too: what is no scene is not drawn, wherever it came from.
        let now = backdrop.scene.filter(|s| s.problem().is_none()).map(|scene| Backdrop {
            played: Arc::new(played(&scene)),
            scene: Arc::new(scene),
            unfocused: backdrop.unfocused,
        });
        Ok(Answer {
            now,
            again: backdrop.again.map(|m| f64::from(m) * 60.0),
        })
    };
    asked::ask_as_it_changes(c, wanted, c.backdrop, ask, |c| {
        // Where the page can have no such styles, the ground is there without its figures.
        let css = |b: &Backdrop| painted::adopt(Sheet::Scene, &b.played.css);
        c.backdrop.with_untracked(|b| b.now.as_ref().map(css));
        painted::paint(c);
        play(c);
    });
}

/// Whether the scene on the page stands still: as its plugin says, of a window not in use too, or as the system asks for
/// less motion.
pub(super) fn stands(c: Ctx) -> bool {
    let rests = |b: &Backdrop| b.unfocused == Rest::Still && !document().has_focus().unwrap_or(true);
    let said = |b: &Backdrop| b.scene.still || rests(b);
    c.calm.get_untracked() || c.backdrop.with_untracked(|b| b.now.as_ref().is_some_and(said))
}

/// Plays the scene or stops it where it is: as it [`stands`], and out of sight.
pub(super) fn play(c: Ctx) {
    let Some(root) = document().document_element() else {
        return;
    };
    let style = wasm_bindgen::JsCast::unchecked_ref::<web_sys::HtmlElement>(&root).style();
    let _ = if stands(c) || document().hidden() {
        style.set_property("--scene-play", "paused")
    } else {
        style.remove_property("--scene-play").map(|_| ())
    };
}

#[cfg(test)]
pub(super) mod tests {
    use serde_json::json;

    use super::*;
    use crate::app::look::tests::theme;
    use crate::bridge::scene::{Inks, Move};

    /// A cold sky with falling flakes, a warm light below, sparks and a still star.
    pub fn sample() -> Scene {
        serde_json::from_value(json!({
            "shapes": [{"id": "flake", "size": [96, 64], "path": "M4 4 L8 4 L8 8 Z"}],
            "ground": {"colors": ["#05070f", "#141a2a"], "angle": 180},
            "motions": [
                {"id": "fall", "frames": [{"at": 0}, {"at": 100, "x": -96, "y": 64}]},
                {"id": "rise", "frames": [{"at": 0, "y": 24}, {"at": 100, "down": -90}]},
                {"id": "out", "frames": [{"at": 0, "opacity": 0}, {"at": 50}, {"at": 100, "opacity": 0}]},
                {"id": "sway", "frames": [{"at": 0, "x": -11, "scale": [1, 0.5]}, {"at": 100, "x": 11}]}],
            "figures": [
                {"picture": {"glow": [58, 40]}, "color": "#6a1a08", "at": [50, 100], "moves": [{"motion": "out", "secs": 4}]},
                {"picture": {"tile": "flake"}, "color": "#ffffff", "moves": [{"motion": "fall", "secs": 6}, {"motion": "out", "secs": 7}]},
                {"picture": {"dot": [4, 6]}, "color": "#ff8a2a", "at": [20, 100], "moves": [
                    {"motion": "rise", "secs": 9, "from": 0.5}, {"motion": "out", "secs": 9},
                    {"motion": "sway", "secs": 2, "from": 0.25, "back": true, "soft": true}]},
                {"picture": {"dot": [4, 6]}, "color": "#ff8a2a", "at": [70, 30]},
                {"picture": {"shape": "flake"}, "color": "#ffffff", "at": [50, 50]}]
        }))
        .unwrap()
    }

    fn value(t: &Toned, name: &str) -> Option<String> {
        t.vars.iter().find(|(n, _)| n == name).map(|(_, v)| v.clone())
    }

    fn colour(t: &Toned, name: &str) -> Rgb {
        paint::parse_hex(&value(t, name).unwrap_or_default()).unwrap_or_else(|| panic!("{name}: {:?}", t.vars))
    }

    /// Lights that change fast are too faint for a flash, all together too; slow ones are as they ask.
    #[test]
    fn fast_lights_make_no_flash() {
        for dark in [false, true] {
            let t = theme(dark);
            let of = |secs: f32| {
                let mut scene = sample();
                scene.figures.truncate(1);
                scene.ground.colors = vec![t.ground];
                scene.figures[0].picture = Picture::Glow([100.0, 200.0]);
                scene.figures[0].color = Color::rgb(if dark { 0x8a0000 } else { 0x70a0ff });
                scene.figures[0].moves = vec![Move::new("breath", secs, 0.0).swings()];
                scene.motions = vec![Motion {
                    id: "breath".into(),
                    frames: vec![
                        Frame {
                            opacity: 0.0,
                            ..Frame::default()
                        },
                        Frame {
                            at: 100.0,
                            ..Frame::default()
                        },
                    ],
                }];
                let twin = scene.figures[0].clone();
                scene.figures.push(twin);
                assert_eq!(scene.problem(), None);
                colour(&toned(&scene, &t, false), "--scene-i0")
            };
            let (slow, fast) = (of(9.0), of(1.0));
            assert!(paint::flashes(t.ground.0, slow), "{dark} {slow:?}");
            assert!(
                !paint::flashes(t.ground.0, fast) && fast != t.ground.0,
                "{dark} {fast:?}"
            );
        }
    }

    /// Whatever a scene asks for, text reads on all of it, and its shapes are faint; a dot is bright only as it goes.
    #[test]
    fn text_reads_on_a_scene() {
        for dark in [false, true] {
            let t = theme(dark);
            let mut scene = sample();
            assert_eq!(scene.problem(), None);
            for (a, b) in [
                (0xc4d0ec, 0x05070f),
                (0xffffff, 0x000000),
                (0xff0000, 0x00ff00),
                (0x0000ff, 0xffff00),
            ] {
                scene.ground.colors = [a, b].map(Color::rgb).to_vec();
                let p = toned(&scene, &t, false);
                for c in &p.under {
                    assert!(t.reads(Color(*c)), "{a:x} {b:x} {dark}: {c:?}");
                }
                let light = value(&p, "--scene-i0");
                assert!(light.is_none_or(|c| p.under.contains(&paint::parse_hex(&c).unwrap())));
            }
            let mut scene = sample();
            if !dark {
                scene.ground.colors = [0xc4d0ec, 0xdfe8f2].map(Color::rgb).to_vec();
                scene.figures[0].color = Color::rgb(0xffc4a6);
                scene.figures[1].color = Color::default();
                scene.figures[4].color = Color::default();
            }
            let p = toned(&scene, &t, false);
            // The light is warm over a cold sky too.
            let fire = colour(&p, "--scene-i0");
            assert!(fire[0] > fire[2] + 16, "{fire:?}");
            assert_eq!(value(&p, "--scene-i2").as_deref(), Some("#ff8a2a"));
            let sky = value(&p, "--scene-ground").unwrap();
            let sky: Vec<Rgb> = sky.split(['(', ',', ')', ' ']).filter_map(paint::parse_hex).collect();
            let faint = |ink: Rgb| {
                sky.iter()
                    .all(|s| paint::contrast(*s, ink) <= paint::MAX_TEXTURE + 1e-9)
            };
            assert!(!sky.is_empty() && faint(colour(&p, "--scene-i3")));
            // Where all stands, the one that would go is as the one that stays.
            let stands = toned(&scene, &t, true);
            assert_eq!(value(&stands, "--scene-i2"), value(&p, "--scene-i3"));
            // One picture for the figures of one shape and colour.
            assert!(value(&p, "--scene-i1").is_some_and(|v| v.starts_with("url(")));
            assert_eq!(value(&p, "--scene-i4").as_deref(), Some("var(--scene-i1)"));
            for (name, v) in &p.vars {
                assert!(name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'), "{name}");
                let v = v.replacen("data:image/svg+xml;base64,", "", 1);
                assert!(!v.contains(['<', '>', ';', '{', '}', '\\']), "{v}");
            }
            // What the plugin made by the rules of the theme is drawn as it is.
            let made = t.nearest(t.main.mix(Color::rgb(0x0e1422), 0.8));
            scene.ground.colors = vec![made];
            assert_eq!(colour_of_ground(&toned(&scene, &t, false)), made.0);
        }
        // A theme whose text does not read on its own ground: nothing is worse than it.
        let mut t = theme(true);
        t.inks = Inks::of([t.ground; 6]);
        assert_eq!(toned(&sample(), &t, false).vars[0].0, "--scene-ground");
    }

    fn colour_of_ground(t: &Toned) -> Rgb {
        let v = value(t, "--scene-ground").unwrap();
        v.split(['(', ',', ')', ' ']).find_map(paint::parse_hex).unwrap()
    }

    /// The motions and the figures become styles of Mostik's own text, each figure over those before it, and a tile is
    /// larger than the chat by as far as it goes.
    #[test]
    fn a_scene_is_played_by_its_numbers() {
        let p = played(&sample());
        let has = |what: &str| assert!(p.css.contains(what), "{what}\n{}", p.css);
        has(
            "@keyframes scene-0{0%{transform:translate(calc(0cqw + 0px),calc(0cqh + 0px));}100%{transform:translate(calc(0cqw + -96px),calc(0cqh + 64px));}}",
        );
        // Only what changes is played.
        has("@keyframes scene-2{0%{opacity:0;}50%{opacity:1;}100%{opacity:0;}}");
        has("translate(calc(0cqw + -11px),calc(0cqh + 0px)) scale(1,0.5);}");
        has("inset:-64px -96px 0px 0px}");
        has("scene-1 9s linear -4.5s infinite normal var(--scene-play,running)");
        has("scene-3 2s ease-in-out -1s infinite alternate var(--scene-play,running)");
        assert_eq!(p.figures[0], ["f0m0 p0 picture f0"]);
        assert_eq!(p.figures[1], ["f1m0 f1", "f1m1 p1 picture all"]);
        assert_eq!(p.figures[2], ["f2m0 f2", "f2m1", "f2m2 p2 picture"]);
        assert_eq!((&p.figures[3], p.figures.len()), (&vec!["p3 picture f3".to_owned()], 5));
        // Standing still or in other colours it is the same: nothing begins anew.
        let mut other = Scene {
            still: true,
            ..sample()
        };
        other.figures.iter_mut().for_each(|f| f.color = Color::default());
        assert_eq!(played(&other), p);
        assert_eq!(
            [num(-0.0), num(1.0), num(-0.12345), num(100.0)],
            ["0", "1", "-0.123", "100"]
        );
    }
}
