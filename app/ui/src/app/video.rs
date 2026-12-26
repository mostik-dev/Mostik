//! A video file in the feed, as in Slack: a frame of it with its length and ▶ over it, the name
//! and "Download" above. A press plays it right in the message, with the player's own controls
//! (volume, seeking, speed, full screen), on Linux with ours (`video_bar`); one video plays at a time. A video that stops short (the
//! connection broke, or the system cannot play its format: WebKit tells them apart no better)
//! says so and offers to play it again from there or to download it. The video comes from the
//! backend (see `bridge::video_address`), a part at a time.

use leptos::ev;
use leptos::html;
use leptos::prelude::*;
use leptos::task::spawn_local;
use mostik_core::{Attachment, AttachmentKind, VideoHint};

use super::file_kind::FileKind;
use super::state::ctx;
use super::video_bar::VideoBar;
use crate::bridge;
use crate::i18n::tr;
use crate::icons::{I, Icon};

/// The height a video is fitted to, and the widest it gets, in pixels, as the web client has them.
const BOX_HEIGHT: f64 = 270.0;
const BOX_WIDTH_MAX: f64 = 480.0;
/// The narrowest frame: WebKit's controls drop the seek bar below about 210 pixels, so an upright
/// video gets black bars at its sides instead of a narrower frame.
const BOX_WIDTH_MIN: f64 = 240.0;

/// Whether attachment `a` is a video the feed shows with a player: a file named as a video or
/// one the sender's app said is one, with the size of its picture (an empty hint says nothing).
pub(super) fn is_video(a: &Attachment) -> bool {
    let hinted = a.video.is_some_and(|v| v.width > 0 && v.height > 0);
    a.kind == AttachmentKind::File && (hinted || FileKind::of(&a.name) == FileKind::Video)
}

/// The proportions of a video `width` by `height`, kept between 3:7 and 4:1 as the web client
/// keeps them; `None` when not known.
fn ratio(width: u32, height: u32) -> Option<f64> {
    (width > 0 && height > 0).then(|| (f64::from(width) / f64::from(height)).clamp(3.0 / 7.0, 4.0))
}

/// The size of the frame of a video: its own proportions, or 16:9 when the sender's app did not
/// say; an upright one in a frame no narrower than [`BOX_WIDTH_MIN`], with black bars.
fn box_size(hint: Option<VideoHint>) -> (f64, f64) {
    let ratio = hint.and_then(|h| ratio(h.width, h.height)).unwrap_or(16.0 / 9.0);
    let width = (BOX_HEIGHT * ratio).min(BOX_WIDTH_MAX);
    (width.max(BOX_WIDTH_MIN), width / ratio)
}

/// The frame of a video without a hint once its picture is known to be `width` by `height`: its
/// width, the height kept as it was (`height_was`), so the feed below does not move; the picture
/// is fitted in with black bars.
fn box_by_picture(width: u32, height: u32, height_was: f64) -> Option<(f64, f64)> {
    let ratio = ratio(width, height)?;
    Some(((height_was * ratio).clamp(BOX_WIDTH_MIN, BOX_WIDTH_MAX), height_was))
}

/// How long a video loaded with no size of its picture may take to tell it: then it has none.
const SIZE_WAIT: std::time::Duration = std::time::Duration::from_secs(3);

/// How long a video playing may stay where it is, in milliseconds: WebKit waits for ever for the
/// rest of an answer that broke off, saying nothing, and at times even says it has what it needs.
const STALL_MS: f64 = 30_000.0;

/// How long a video playing may stay where it is, with bytes there to go on with, before the player
/// is set going again, in milliseconds. WebKitGTK 2.50 and 2.52, those of the AppImage, at times stop
/// at the first frame a short video whose bytes all came before it began to play, saying they have
/// that frame and no more; a pause and a play set them going.
const NUDGE_MS: f64 = 1_500.0;

/// Where a video that stopped at `at` seconds goes on from when played again: from there, past
/// its first moments.
fn resume_point(at: f64) -> Option<f64> {
    (at.is_finite() && at > 0.5).then_some(at)
}

/// What the watch over a playing video ([`Watch`]) sees of the player.
#[derive(Clone, Copy, Debug)]
struct Seen {
    paused: bool,
    ended: bool,
    /// Where it is, in seconds.
    at: f64,
    /// Whether the window is shown.
    visible: bool,
    /// Whether the player says it has the frame of now and no more (`HAVE_CURRENT_DATA`), though
    /// it holds bytes to go on with ([`ahead`]).
    held_up: bool,
}

impl Seen {
    fn of(el: &web_sys::HtmlVideoElement) -> Self {
        let at = el.current_time();
        let held_up = el.ready_state() <= 2 && {
            let ranges = el.buffered();
            let buffered: Vec<(f64, f64)> = (0..ranges.length())
                .filter_map(|i| Some((ranges.start(i).ok()?, ranges.end(i).ok()?)))
                .collect();
            ahead(&buffered, at, el.duration())
        };
        Self {
            paused: el.paused(),
            ended: el.ended(),
            at,
            visible: crate::ops::document_visible(),
            held_up,
        }
    }

    /// Whether it is to move on: playing, in sight. A seek of a playing video too: WebKit may never
    /// end one whose bytes do not come, saying nothing.
    fn playing(self) -> bool {
        !self.paused && !self.ended && self.visible
    }
}

/// The watch over a playing video: whether it moves on. The time from when it began to play or
/// last moved counts; a pause, the end or the window hidden end the count, and playing on after
/// them begins a new one, as each seek does. One count at a time: a timer of an earlier one says
/// nothing.
#[derive(Clone, Copy, Debug, Default)]
struct Watch {
    /// The count of the counts and of what ended them.
    round: u64,
    /// Where the video was when it last moved, while a count goes on.
    at: Option<f64>,
    /// When that was, in milliseconds.
    moved: f64,
    /// Where the video was set going again ([`NUDGE_MS`]): not again there.
    nudged: Option<f64>,
}

/// What a timer of the watch finds.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Check {
    /// Its count is over.
    Over,
    /// The video has not moved for [`STALL_MS`].
    Stalled,
    /// To be looked at again in this many milliseconds.
    Later(f64),
}

impl Watch {
    /// The video plays from `at` seconds at `now` milliseconds: a new count, whose round the timer
    /// is set for.
    fn start(&mut self, at: f64, now: f64) -> u64 {
        self.round += 1;
        (self.at, self.moved) = (Some(at), now);
        self.round
    }

    /// The count going on, if any, is over.
    fn settle(&mut self) {
        self.round += 1;
        self.at = None;
    }

    /// The player goes: the next one may be set going again at the same place.
    fn released(&mut self) {
        self.settle();
        self.nudged = None;
    }

    /// The video is at `at` seconds at `now` milliseconds: when it has moved, the count goes from
    /// there.
    fn moved(&mut self, at: f64, now: f64) {
        if self.at.is_some_and(|was| (was - at).abs() >= 0.1) {
            (self.at, self.moved) = (Some(at), now);
        }
    }

    /// What the timer of count `round` finds of the player (`seen`) at `now` milliseconds.
    fn check(&mut self, round: u64, seen: Seen, now: f64) -> Check {
        if round != self.round || self.at.is_none() || !seen.playing() {
            return Check::Over;
        }
        self.moved(seen.at, now);
        let still = now - self.moved;
        if still >= STALL_MS {
            Check::Stalled
        } else {
            Check::Later(STALL_MS - still)
        }
    }
}

/// Whether the player holds bytes to go on from `at` seconds with, by its `buffered` ranges: a second
/// of them, or all that is left of a video `duration` seconds long.
fn ahead(buffered: &[(f64, f64)], at: f64, duration: f64) -> bool {
    buffered
        .iter()
        .any(|&(start, end)| start <= at + 0.1 && (end - at >= 1.0 || (duration.is_finite() && end >= duration - 0.1)))
}

/// What a timer setting a held up video going again ([`NUDGE_MS`]) finds.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Nudge {
    /// Its count is over, or the video was set going at this place already.
    Over,
    /// To be set going now.
    Now,
    /// To be looked at again in this many milliseconds.
    Later(f64),
}

impl Watch {
    /// What the timer of count `round` that sets a held up video going finds of the player (`seen`)
    /// at `now` milliseconds: once at a place, then the stall ([`STALL_MS`]) ends it if it stays.
    fn nudge(&mut self, round: u64, seen: Seen, now: f64) -> Nudge {
        let there = self.nudged.is_some_and(|was| (was - seen.at).abs() < 0.1);
        if round != self.round || self.at.is_none() || !seen.playing() || there {
            return Nudge::Over;
        }
        self.moved(seen.at, now);
        let still = now - self.moved;
        if still < NUDGE_MS {
            return Nudge::Later(NUDGE_MS - still);
        }
        if !seen.held_up {
            return Nudge::Later(NUDGE_MS);
        }
        self.nudged = Some(seen.at);
        Nudge::Now
    }
}

/// Plays `el`. A play the player refuses leaves it paused, as the user can see.
pub(super) fn start(el: &web_sys::HtmlVideoElement) {
    if let Ok(promise) = el.play() {
        spawn_local(async move {
            let _ = wasm_bindgen_futures::JsFuture::from(promise).await;
        });
    }
}

/// Looks at player `el` in `after` milliseconds for count `round` of `watch`: sets it going again when
/// it is held up ([`NUDGE_MS`]), again later while it plays; nothing once `same` says the card has
/// another player.
fn keep_going(
    el: web_sys::HtmlVideoElement,
    watch: StoredValue<Watch>,
    round: u64,
    after: f64,
    same: impl Fn(&web_sys::HtmlVideoElement) -> bool + Copy + 'static,
) {
    set_timeout(
        move || {
            if !same(&el) {
                return;
            }
            let seen = Seen::of(&el);
            match watch.try_update_value(|w| w.nudge(round, seen, monotonic_ms())) {
                Some(Nudge::Now) => {
                    let _ = el.pause();
                    start(&el);
                }
                Some(Nudge::Later(ms)) => keep_going(el, watch, round, ms, same),
                _ => {}
            }
        },
        std::time::Duration::from_millis(after.max(0.0) as u64),
    );
}

/// Looks at player `el` in `after` milliseconds for count `round` of `watch`: `fail` when it has
/// stalled, again later while it plays; nothing once `same` says the card has another player.
fn keep_watch(
    el: web_sys::HtmlVideoElement,
    watch: StoredValue<Watch>,
    round: u64,
    after: f64,
    same: impl Fn(&web_sys::HtmlVideoElement) -> bool + Copy + 'static,
    fail: impl Fn(&web_sys::HtmlVideoElement) + Copy + 'static,
) {
    set_timeout(
        move || {
            if !same(&el) {
                return;
            }
            let seen = Seen::of(&el);
            match watch.try_update_value(|w| w.check(round, seen, monotonic_ms())) {
                Some(Check::Stalled) => fail(&el),
                Some(Check::Later(ms)) => keep_watch(el, watch, round, ms, same, fail),
                _ => {}
            }
        },
        std::time::Duration::from_millis(after.max(0.0) as u64),
    );
}

/// How long a video played again may wait to be able to go on from where it stopped, in
/// milliseconds: then it plays from where it can.
const RESUME_WAIT_MS: f64 = 20_000.0;

/// Where a video played again is to go on from, until it gets there: the player may not seek
/// there until enough of the file is known, nor at once.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Resume {
    /// Where it is to go on from, in seconds.
    target: Option<f64>,
    /// It was asked to seek there, and has not begun to yet.
    asking: bool,
    /// Its seek there goes on.
    seeking: bool,
    /// When the player knew the length of the video (`loadedmetadata`), in milliseconds: the time
    /// to get there counts from then.
    since: Option<f64>,
}

impl Resume {
    /// The video stopped at `at` seconds: played again, it goes on from there, or from further on
    /// where it was to go and had not got yet.
    fn stopped(&mut self, at: f64) {
        let at = resume_point(at);
        let target = match (self.target, at) {
            (Some(target), Some(at)) => Some(target.max(at)),
            (target, at) => at.or(target),
        };
        *self = Self {
            target,
            ..Self::default()
        };
    }

    /// The player knows the length of the video, at `now` milliseconds.
    fn loaded(&mut self, now: f64) {
        self.since.get_or_insert(now);
    }

    /// The player may seek within `seekable` (its ranges, in seconds) at `now` milliseconds: where
    /// it is to seek to, once it can go there. Not before it knows the length of the video, nor
    /// [`RESUME_WAIT_MS`] after: then it stays where it is.
    fn go(&mut self, seekable: &[(f64, f64)], now: f64) -> Option<f64> {
        let target = self.target.filter(|_| !self.asking && !self.seeking)?;
        if now - self.since? > RESUME_WAIT_MS {
            self.target = None;
            return None;
        }
        let there = seekable.iter().any(|&(start, end)| start <= target && target <= end);
        self.asking = there;
        there.then_some(target)
    }

    /// The player begins a seek: the one it was asked, or one of the user's own buttons, which
    /// takes it elsewhere for good, also from a seek of its own going on.
    fn seeking(&mut self) {
        if self.asking {
            (self.asking, self.seeking) = (false, true);
        } else {
            *self = Self::default();
        }
    }

    /// A seek ended at `at` seconds: its own there, it has got where it was to go; short of it (the
    /// player held it to what it had), it is asked again once it can.
    fn seeked(&mut self, at: f64) {
        if self.seeking && self.target.is_some_and(|target| (at - target).abs() < 1.0) {
            self.target = None;
        }
        self.seeking = false;
    }
}

/// The time to count intervals by, in milliseconds: not moved by the system clock.
pub(super) fn monotonic_ms() -> f64 {
    web_sys::window()
        .and_then(|w| w.performance())
        .map_or_else(js_sys::Date::now, |p| p.now())
}

/// How long a video plays: `m:ss`, or `h:mm:ss` from an hour.
pub(super) fn length(ms: u64) -> String {
    let s = ms / 1000;
    match s / 3600 {
        0 => format!("{}:{:02}", s / 60, s % 60),
        h => format!("{h}:{:02}:{:02}", s / 60 % 60, s % 60),
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Stage {
    /// The frame with ▶.
    Poster,
    /// ▶ pressed: the address is on its way.
    Opening,
    Playing,
    /// It did not play, or stopped short: the connection, the file gone, or a format the system
    /// cannot show.
    Failed,
}

thread_local! {
    /// Counts the presses of ▶ in the window: an address that comes for an earlier one, another
    /// video having been pressed since, does not play (it would pause the one chosen last).
    static PRESSED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// A player that is to go: it stops loading at once, not when the card goes (WebKit keeps
/// loading a `<video>` taken out of the page while anything holds it). Also as the card goes.
fn release(player: NodeRef<html::Video>) {
    if let Some(el) = player.try_get_untracked().flatten() {
        let _ = el.remove_attribute("src");
        el.load();
    }
    player.try_set(None);
}

/// Whether a video that ended at `at` seconds was cut short: well before its end, by the length
/// the player found (`duration`) or, when it found none, the one the sender's app said
/// (`hinted`, in seconds). WebKit takes an answer that breaks off for the end of the video.
fn cut_short(at: f64, duration: f64, hinted: Option<f64>) -> bool {
    let end = if duration.is_finite() { Some(duration) } else { hinted };
    end.is_some_and(|end| at + 1.0 < end)
}

/// A video attachment: its frame and ▶, its player once pressed.
#[component]
pub(super) fn VideoCard(file: Attachment) -> impl IntoView {
    let c = ctx();
    let (hint_w, h) = box_size(file.video);
    // Without a hint, the frame takes the proportions of the picture once the player knows them.
    let frame = RwSignal::new((hint_w, h));
    let has_hint = file.video.is_some_and(|v| ratio(v.width, v.height).is_some());
    let stage = RwSignal::new(Stage::Poster);
    let address = RwSignal::new(String::new());
    let poster_failed = RwSignal::new(false);
    // Where a video cut short goes on from when played again.
    let resume = StoredValue::new(Resume::default());
    let watch = StoredValue::new(Watch::default());
    let player = NodeRef::<html::Video>::new();
    // The frame shown last, under the player (see `hold_frame`).
    let held = NodeRef::<html::Canvas>::new();
    // What goes full screen: the frame around it keeps its place in the feed.
    let screen = NodeRef::<html::Div>::new();
    let own_bar = crate::settings::on_linux();
    on_cleanup(move || release(player));
    // Telemost's preview of the video: a frame of it, when it has made one.
    let poster = if c.live {
        bridge::file_url(&file.file_id, Some("middle-800"))
    } else {
        String::new()
    };
    let hinted_ms = file.video.map(|v| v.duration_ms).filter(|&ms| ms > 0);
    let duration = hinted_ms.map(length);
    // The length the sender's app said, in seconds.
    let hinted = hinted_ms.map(|ms| ms as f64 / 1000.0);
    let play = {
        let (id, name) = (file.file_id.clone(), file.name.clone());
        move || {
            if !c.live || stage.get_untracked() == Stage::Opening {
                return;
            }
            stage.set(Stage::Opening);
            let pressed = PRESSED.with(|p| {
                p.set(p.get() + 1);
                p.get()
            });
            let (id, name) = (id.clone(), name.clone());
            spawn_local(async move {
                let got = bridge::video_address(&id, &name).await;
                // The card went meanwhile (another chat, the thread closed, a sign-out).
                if stage.try_get_untracked() != Some(Stage::Opening) {
                    return;
                }
                // Another video pressed since: this one stays as it was.
                if PRESSED.with(std::cell::Cell::get) != pressed {
                    stage.set(Stage::Poster);
                    return;
                }
                match got {
                    Ok(a) => {
                        address.set(a);
                        stage.set(Stage::Playing);
                    }
                    Err(e) => {
                        leptos::logging::warn!("video {name}: {e}");
                        stage.set(Stage::Failed);
                    }
                }
            });
        }
    };
    // The video stopped short: the card says so and offers to go on from where it was.
    let fail = move |el: &web_sys::HtmlVideoElement| {
        // The frame kept goes with the player: its memory too.
        if let Some(canvas) = held.try_get_untracked().flatten() {
            canvas.set_width(0);
            canvas.set_height(0);
        }
        let at = el.current_time();
        resume.update_value(|r| r.stopped(at));
        watch.update_value(Watch::released);
        release(player);
        stage.set(Stage::Failed);
    };
    // The player of the card, when it is `el` still: not after it went, or played another time.
    let same = move |el: &web_sys::HtmlVideoElement| {
        player
            .try_get_untracked()
            .flatten()
            .is_some_and(|now| now.is_same_node(Some(el)))
    };
    // Playing, or waiting to: when it has not moved on in [`STALL_MS`], its bytes are not coming.
    let watch_play = move |el: web_sys::HtmlVideoElement| {
        let seen = Seen::of(&el);
        if !seen.playing() {
            return;
        }
        if let Some(round) = watch.try_update_value(|w| w.start(seen.at, monotonic_ms())) {
            keep_going(el.clone(), watch, round, NUDGE_MS, same);
            keep_watch(el, watch, round, STALL_MS, same, fail);
        }
    };
    let playing = move |_| {
        if let Some(el) = player.get_untracked() {
            watch_play(el);
        }
    };
    // The frame shown now, kept under the player. At a seek WebKit drops the frame it shows, and one
    // of the hardware decoder it cannot copy: till the next one the player shows nothing, and dragging
    // along the seek bar the picture blinks black. Kept as the user takes hold of the player (its
    // seek bar too), after each seek and at a pause; at most so wide, for the memory.
    // Whether a frame was kept.
    let hold_frame = move || {
        const MOST: f64 = 1280.0;
        // The card may be gone by a frame later (another chat, the thread closed).
        let (Some(el), Some(canvas)) = (player.try_get_untracked().flatten(), held.try_get_untracked().flatten())
        else {
            return false;
        };
        // HAVE_CURRENT_DATA: a frame to keep.
        if el.ready_state() < 2 || el.video_width() == 0 || el.video_height() == 0 {
            return false;
        }
        let (w, h) = (f64::from(el.video_width()), f64::from(el.video_height()));
        let k = (MOST / w).min(MOST / h).min(1.0);
        let (cw, ch) = ((w * k).round() as u32, (h * k).round() as u32);
        if (canvas.width(), canvas.height()) != (cw, ch) {
            canvas.set_width(cw);
            canvas.set_height(ch);
        }
        use wasm_bindgen::JsCast;
        if let Ok(Some(ctx)) = canvas.get_context("2d")
            && let Ok(ctx) = ctx.dyn_into::<web_sys::CanvasRenderingContext2d>()
        {
            return ctx
                .draw_image_with_html_video_element_and_dw_and_dh(&el, 0.0, 0.0, f64::from(cw), f64::from(ch))
                .is_ok();
        }
        false
    };
    // One copy for the seeks of a frame: dragging along the seek bar seeks again and again. The
    // frame of the new place may come a few frames after the seek ends: looked for until then.
    let hold_due = StoredValue::new(false);
    fn hold_on(hold_due: StoredValue<bool>, hold_frame: impl Fn() -> bool + Copy + 'static, tries: u32) {
        request_animation_frame(move || {
            if hold_frame() || tries == 0 {
                hold_due.try_set_value(false);
            } else {
                hold_on(hold_due, hold_frame, tries - 1);
            }
        });
    }
    let hold_next_frame = move || {
        if hold_due.try_get_value() == Some(false) {
            hold_due.try_set_value(true);
            hold_on(hold_due, hold_frame, 10);
        }
    };
    let settle = move |_| {
        watch.update_value(Watch::settle);
        hold_frame();
    };
    // The first frame, kept at once: a seek of its own (going on from where it stopped) or by the
    // keys comes before any press.
    let first_frame = move |_| {
        hold_frame();
    };
    let moved = move |_| {
        if let Some(el) = player.get_untracked() {
            let at = el.current_time();
            watch.update_value(|w| w.moved(at, monotonic_ms()));
        }
    };
    // Hidden, the window does not count; shown again, it counts anew.
    super::timers::on_visibility(move |shown| {
        watch.try_update_value(Watch::settle);
        if shown && let Some(el) = player.try_get_untracked().flatten() {
            watch_play(el);
        }
    });
    let stopped = move |_| {
        if let Some(el) = player.get_untracked() {
            fail(&el);
        }
    };
    // An answer that broke off and could not be got again ends the video for WebKit.
    let ended = move |_| {
        let Some(el) = player.get_untracked() else { return };
        watch.update_value(Watch::settle);
        if cut_short(el.current_time(), el.duration(), hinted) {
            fail(&el);
        }
    };
    // Played again: on from where it stopped, once the player can seek there.
    let go_on = move || {
        let Some(el) = player.get_untracked() else { return };
        let ranges = el.seekable();
        let seekable: Vec<(f64, f64)> = (0..ranges.length())
            .filter_map(|i| Some((ranges.start(i).ok()?, ranges.end(i).ok()?)))
            .collect();
        if let Some(at) = resume.try_update_value(|r| r.go(&seekable, monotonic_ms())).flatten() {
            hold_frame();
            el.set_current_time(at);
        }
    };
    let seeking = move |_| {
        watch.update_value(Watch::settle);
        resume.update_value(Resume::seeking);
        // Counted from the place it seeks to: one that never ends ends the video.
        if let Some(el) = player.get_untracked() {
            watch_play(el);
        }
    };
    let seeked = move |_| {
        // The frame of the new place, once it shows.
        hold_next_frame();
        let Some(el) = player.get_untracked() else { return };
        resume.update_value(|r| r.seeked(el.current_time()));
        // Playing on from there.
        watch_play(el);
    };
    // Its size is known: the frame takes it, and it goes on from where it stopped.
    let sized = move |el: web_sys::HtmlVideoElement| {
        if !has_hint && let Some(size) = box_by_picture(el.video_width(), el.video_height(), h) {
            frame.set(size);
        }
        resume.update_value(|r| r.loaded(monotonic_ms()));
        go_on();
        // Playing it is already: the player is not made anew.
    };
    // Loaded with no size yet: with another video playing, WebKit may tell it later.
    let size_awaited = StoredValue::new(false);
    let loaded = move |_| {
        let Some(el) = player.get_untracked() else { return };
        size_awaited.set_value(el.video_width() == 0);
        if el.video_width() > 0 {
            return sized(el);
        }
        // Sound alone, which GStreamer plays without the picture, or a picture it cannot show.
        set_timeout(
            move || {
                if same(&el) && el.video_width() == 0 {
                    fail(&el);
                }
            },
            SIZE_WAIT,
        );
    };
    let resized = move |_| {
        if let Some(el) = player.get_untracked()
            && el.video_width() > 0
            && size_awaited.get_value()
        {
            size_awaited.set_value(false);
            sized(el);
        }
    };
    // One video plays at a time, as in Slack: the others in the window pause.
    let only_this = move |_| {
        use wasm_bindgen::JsCast;
        let Some(me) = player.get_untracked() else { return };
        let Ok(all) = document().query_selector_all(".video-box video") else {
            return;
        };
        for i in 0..all.length() {
            if let Some(other) = all.item(i).and_then(|n| n.dyn_into::<web_sys::HtmlMediaElement>().ok())
                && !other.is_same_node(Some(&me))
            {
                let _ = other.pause();
            }
        }
    };
    let save = {
        let file = file.clone();
        move |_| super::downloads::save(c, &file)
    };
    // A note grows the frame when it needs more room: a wide video in a narrow thread.
    let card_w = move || frame.get().0.max(BOX_WIDTH_MIN);
    let noted = move || stage.get() == Stage::Failed;
    let box_w = move || if noted() { card_w() } else { frame.get().0 };
    let box_h = move || format!("{:.0}px", frame.get().1);
    let play_again = play.clone();
    view! {
        <div class="video-card" style:width=move || format!("{:.0}px", card_w())>
            <div class="video-meta">
                <Icon icon=I::Film size=14/>
                <span class="file-name" title=file.name.clone()>{file.name.clone()}</span>
                <span class="file-size">{super::message::human_size(file.size)}</span>
                <button class="icon-btn" title=tr().download on:click=save.clone()>
                    <Icon icon=I::Download size=14/>
                </button>
            </div>
            <div class="video-box" class:noted=noted style:width=move || format!("{:.0}px", box_w())
                style:height=move || (!noted()).then(box_h) style:min-height=move || noted().then(box_h)>
                {move || match stage.get() {
                    Stage::Poster | Stage::Opening => {
                        let (play, poster) = (play.clone(), poster.clone());
                        let has_poster = !poster.is_empty();
                        view! {
                            // The press keeps the focus and caret where they are, as on a picture.
                            <button class="video-poster" title=tr().play_video
                                on:mousedown=|e: ev::MouseEvent| e.prevent_default()
                                on:click=move |_| play()>
                                <Show when=move || has_poster && !poster_failed.get()>
                                    <img src=poster.clone() alt="" loading="lazy"
                                        on:error=move |_| poster_failed.set(true)/>
                                </Show>
                                <span class="video-play" class:busy=move || stage.get() == Stage::Opening>
                                    <Icon icon=I::Play size=22/>
                                </span>
                                {duration.clone().map(|d| view! { <span class="video-length">{d}</span> })}
                            </button>
                        }
                        .into_any()
                    }
                    Stage::Playing => view! {
                        <div class="video-screen" node_ref=screen>
                        <canvas node_ref=held class="video-held" aria-hidden="true"></canvas>
                        <video node_ref=player src=address.get_untracked() controls=!own_bar autoplay playsinline
                            on:pointerdown=move |_| { hold_frame(); } on:keydown=move |_| { hold_frame(); }
                            on:loadeddata=first_frame
                            preload="auto" on:loadedmetadata=loaded on:resize=resized on:error=stopped on:ended=ended
                            on:playing=playing on:waiting=playing on:timeupdate=moved on:pause=settle
                            on:seeking=seeking
                            on:seeked=seeked on:progress=move |_| go_on() on:durationchange=move |_| go_on()
                            on:canplay=move |_| go_on()
                            on:play=only_this></video>
                        {own_bar.then(|| view! {
                            <VideoBar player frame=screen hinted touched=Callback::new(move |()| { hold_frame(); })/>
                        })}
                        </div>
                    }
                    .into_any(),
                    Stage::Failed => {
                        let play = play_again.clone();
                        view! {
                            <div class="video-note">
                                <Icon icon=I::Film size=28/>
                                <span>{tr().video_not_played}</span>
                                <span class="video-note-actions">
                                    <button class="btn" on:click=move |_| play()>{tr().retry}</button>
                                    <button class="btn primary" on:click=save.clone()>{tr().download}</button>
                                </span>
                            </div>
                        }
                        .into_any()
                    }
                }}
            </div>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(name: &str, video: Option<VideoHint>) -> Attachment {
        Attachment {
            kind: AttachmentKind::File,
            file_id: "f".into(),
            name: name.into(),
            size: 1,
            width: 0,
            height: 0,
            video,
        }
    }

    fn hint(width: u32, height: u32) -> Option<VideoHint> {
        Some(VideoHint {
            width,
            height,
            duration_ms: 1000,
        })
    }

    #[test]
    fn a_video_is_known_by_its_name_or_its_hint() {
        assert!(is_video(&file("clip.MP4", None)));
        assert!(is_video(&file("screen.webm", None)));
        assert!(is_video(&file("noname", hint(4, 3))));
        // A hint without the size of a picture does not make a document a video.
        assert!(!is_video(&file("manual.pdf", hint(0, 0))));
        assert!(!is_video(&file("manual.pdf", hint(640, 0))));
        // A video by its name does not need one.
        assert!(is_video(&file("clip.mp4", hint(0, 0))));
        assert!(!is_video(&file("report.pdf", None)));
        let picture = Attachment {
            kind: AttachmentKind::Image,
            ..file("clip.mp4", None)
        };
        assert!(!is_video(&picture));
    }

    #[test]
    fn the_frame_keeps_the_proportions_within_bounds() {
        assert_eq!(box_size(None), (480.0, 270.0));
        assert_eq!(box_size(hint(1920, 1080)), (480.0, 270.0));
        assert_eq!(box_size(hint(640, 480)), (360.0, 270.0));
        // Upright: as high as the rest, and wide enough for the seek bar, with black bars.
        assert_eq!(box_size(hint(1080, 1920)), (BOX_WIDTH_MIN, 270.0));
        assert_eq!(box_size(hint(300, 700)), (BOX_WIDTH_MIN, 270.0));
        assert_eq!(box_size(hint(10, 1000)), (BOX_WIDTH_MIN, 270.0));
        // Very wide ones are kept within 4:1.
        assert_eq!(box_size(hint(1000, 10)), (480.0, 120.0));
        assert_eq!(box_size(hint(0, 10)), (480.0, 270.0));
    }

    #[test]
    fn a_frame_without_a_hint_takes_the_picture_and_keeps_its_height() {
        // Upright: as narrow as the seek bar allows; square; wide: as wide as allowed.
        assert_eq!(box_by_picture(540, 960, 270.0), Some((BOX_WIDTH_MIN, 270.0)));
        assert_eq!(box_by_picture(500, 500, 270.0), Some((270.0, 270.0)));
        assert_eq!(box_by_picture(1920, 1080, 270.0), Some((BOX_WIDTH_MAX, 270.0)));
        assert_eq!(box_by_picture(0, 960, 270.0), None);
    }

    #[test]
    fn a_video_that_stopped_goes_on_from_where_it_was() {
        assert_eq!(resume_point(125.5), Some(125.5));
        assert_eq!(resume_point(0.2), None);
        assert_eq!(resume_point(f64::NAN), None);
    }

    fn seen(at: f64) -> Seen {
        Seen {
            paused: false,
            ended: false,
            at,
            visible: true,
            held_up: false,
        }
    }

    #[test]
    fn bytes_to_go_on_with_are_a_second_of_them_or_the_rest() {
        assert!(ahead(&[(0.0, 4.0)], 0.0, 4.0));
        assert!(ahead(&[(0.0, 4.0)], 3.5, 4.0));
        assert!(ahead(&[(0.0, 1.5)], 0.2, 60.0));
        // Not yet a second of them, and more to come; none, or only before or after it.
        assert!(!ahead(&[(0.0, 0.5)], 0.0, 60.0));
        assert!(!ahead(&[], 0.0, 4.0));
        assert!(!ahead(&[(0.0, 2.0), (10.0, 20.0)], 5.0, 60.0));
        // The length not known yet: only a second of them counts.
        assert!(!ahead(&[(0.0, 0.5)], 0.0, f64::NAN));
        assert!(ahead(&[(0.0, 2.0)], 0.0, f64::INFINITY));
    }

    #[test]
    fn a_video_held_up_with_its_bytes_there_is_set_going_once_at_a_place() {
        let held = |at| Seen {
            held_up: true,
            ..seen(at)
        };
        let mut watch = Watch::default();
        let round = watch.start(0.0, 0.0);
        assert_eq!(watch.nudge(round, held(0.0), 500.0), Nudge::Later(1_000.0));
        assert_eq!(watch.nudge(round, held(0.0), NUDGE_MS), Nudge::Now);
        // The pause and play begin a new count: not set going again there.
        watch.settle();
        let again = watch.start(0.0, 2_000.0);
        assert_eq!(watch.nudge(again, held(0.0), 4_000.0), Nudge::Over);
        // Another player of the card is set going there too.
        let mut next = watch;
        next.released();
        let anew = next.start(0.0, 4_000.0);
        assert_eq!(next.nudge(anew, held(0.0), 4_000.0 + NUDGE_MS), Nudge::Now);
        // Going on, held up at another place: once there.
        let later = watch.start(7.0, 10_000.0);
        assert_eq!(watch.nudge(later, held(7.0), 12_000.0), Nudge::Now);
        // Waiting for its bytes, as on a slow network: looked at again, not set going.
        let mut watch = Watch::default();
        let round = watch.start(3.0, 0.0);
        assert_eq!(watch.nudge(round, seen(3.0), 2_000.0), Nudge::Later(NUDGE_MS));
        // Playing on, or paused: nothing to do.
        assert_eq!(watch.nudge(round, held(3.5), 2_100.0), Nudge::Later(NUDGE_MS));
        let paused = Seen {
            paused: true,
            ..held(3.5)
        };
        assert_eq!(watch.nudge(round, paused, 9_000.0), Nudge::Over);
        watch.settle();
        assert_eq!(watch.nudge(round, held(3.5), 9_000.0), Nudge::Over);
    }

    #[test]
    fn a_video_that_does_not_move_on_has_stalled() {
        let mut watch = Watch::default();
        let round = watch.start(12.7, 0.0);
        assert_eq!(watch.check(round, seen(12.7), 10_000.0), Check::Later(20_000.0));
        assert_eq!(watch.check(round, seen(12.7), STALL_MS), Check::Stalled);
        // Moving on, the count goes from there.
        let mut watch = Watch::default();
        let round = watch.start(0.0, 0.0);
        watch.moved(5.0, 5_000.0);
        assert_eq!(watch.check(round, seen(5.0), STALL_MS), Check::Later(5_000.0));
        assert_eq!(watch.check(round, seen(9.0), 40_000.0), Check::Later(STALL_MS));
        // Not playing, or not in sight, as the timer comes: nothing.
        for still in [
            Seen {
                paused: true,
                ..seen(12.7)
            },
            Seen {
                ended: true,
                ..seen(12.7)
            },
            Seen {
                visible: false,
                ..seen(12.7)
            },
        ] {
            let mut watch = Watch::default();
            let round = watch.start(12.7, 0.0);
            assert_eq!(watch.check(round, still, STALL_MS), Check::Over, "{still:?}");
        }
    }

    #[test]
    fn only_the_count_going_on_counts() {
        // Stuck at 12.7 s, paused for 29 s, played on: the first count is over, the second goes
        // from the play.
        let mut watch = Watch::default();
        let first = watch.start(12.7, 0.0);
        watch.settle();
        let second = watch.start(12.7, 29_000.0);
        assert_eq!(watch.check(first, seen(12.7), STALL_MS), Check::Over);
        assert_eq!(watch.check(second, seen(12.7), STALL_MS), Check::Later(29_000.0));
        assert_eq!(watch.check(second, seen(12.7), 59_000.0), Check::Stalled);
        // A seek the storage is slow to answer, or the window hidden, ends the count; played on
        // after it, the time before does not count.
        let mut watch = Watch::default();
        let round = watch.start(3.0, 0.0);
        watch.settle();
        assert_eq!(watch.check(round, seen(3.0), 45_000.0), Check::Over);
        let again = watch.start(3.0, 45_000.0);
        assert_eq!(watch.check(again, seen(3.0), 60_000.0), Check::Later(15_000.0));
        // Ended: nothing more.
        watch.settle();
        assert_eq!(watch.check(again, seen(3.0), 90_000.0), Check::Over);
    }

    #[test]
    fn a_video_played_again_goes_on_from_where_it_stopped_once_it_can() {
        let mut resume = Resume::default();
        resume.stopped(12.7);
        resume.loaded(0.0);
        // Nothing known of the file yet, then not as far: it waits.
        assert_eq!(resume.go(&[], 0.0), None);
        assert_eq!(resume.go(&[(0.0, 5.0)], 1000.0), None);
        assert_eq!(resume.go(&[(0.0, 30.0)], 2000.0), Some(12.7));
        // Asked once: not again while its seek goes on.
        assert_eq!(resume.go(&[(0.0, 30.0)], 2050.0), None);
        resume.seeking();
        assert_eq!(resume.go(&[(0.0, 30.0)], 2100.0), None);
        // The player held it short: asked again once it can.
        resume.seeked(5.0);
        assert_eq!(resume.target, Some(12.7));
        assert_eq!(resume.go(&[(0.0, 30.0)], 3000.0), Some(12.7));
        resume.seeking();
        resume.seeked(12.7);
        assert_eq!((resume.target, resume.go(&[(0.0, 30.0)], 3100.0)), (None, None));
        // It stopped again before it got there: from the furthest of the two.
        let mut resume = Resume::default();
        resume.stopped(12.7);
        resume.stopped(0.0);
        assert_eq!(resume.target, Some(12.7));
        resume.stopped(20.0);
        assert_eq!(resume.target, Some(20.0));
        // Never able to seek there: given up after a while, it plays from where it can.
        let mut resume = Resume::default();
        resume.stopped(12.7);
        resume.loaded(0.0);
        assert_eq!(resume.go(&[(0.0, 5.0)], RESUME_WAIT_MS + 1.0), None);
        assert_eq!(resume.target, None);
        assert_eq!(resume.go(&[(0.0, 30.0)], RESUME_WAIT_MS + 2.0), None);
    }

    #[test]
    fn the_time_to_go_on_counts_from_the_length_known() {
        // Bytes come for 25 s before the player knows the length (`moov` at the end): no seek,
        // and none of that time counts.
        let mut resume = Resume::default();
        resume.stopped(12.7);
        assert_eq!(resume.go(&[], 0.0), None);
        assert_eq!(resume.go(&[(0.0, 30.0)], 25_000.0), None);
        assert_eq!(resume.target, Some(12.7));
        resume.loaded(25_000.0);
        assert_eq!(resume.go(&[(0.0, 30.0)], 25_100.0), Some(12.7));
    }

    #[test]
    fn a_seek_of_the_user_takes_the_video_where_the_user_wants() {
        // Before the player is asked to seek.
        let mut resume = Resume::default();
        resume.stopped(30.0);
        resume.loaded(0.0);
        resume.seeking();
        resume.seeked(3.0);
        assert_eq!(resume.go(&[(0.0, 40.0)], 100.0), None);
        // While its own seek goes on: the user's one takes over, and the video stays there.
        let mut resume = Resume::default();
        resume.stopped(30.0);
        resume.loaded(0.0);
        assert_eq!(resume.go(&[(0.0, 40.0)], 100.0), Some(30.0));
        resume.seeking();
        resume.seeking();
        resume.seeked(5.0);
        assert_eq!(resume.target, None);
        assert_eq!(resume.go(&[(0.0, 40.0)], 200.0), None);
        // Got there, then the user's own seek: the video stays where the user took it.
        let mut resume = Resume::default();
        resume.stopped(30.0);
        resume.loaded(0.0);
        assert_eq!(resume.go(&[(0.0, 40.0)], 100.0), Some(30.0));
        resume.seeking();
        resume.seeked(30.0);
        resume.seeking();
        resume.seeked(5.0);
        assert_eq!(resume.go(&[(0.0, 40.0)], 200.0), None);
    }

    #[test]
    fn the_length_reads_as_a_clock() {
        assert_eq!(length(0), "0:00");
        assert_eq!(length(61_500), "1:01");
        assert_eq!(length(3_599_999), "59:59");
        assert_eq!(length(3_600_000), "1:00:00");
        assert_eq!(length(37_230_000), "10:20:30");
    }

    #[test]
    fn a_video_cut_short_is_told_from_one_played_to_its_end() {
        // It stopped in the middle, by the length the player found or, failing that, the hint.
        assert!(cut_short(12.0, 30.0, None));
        assert!(cut_short(12.0, f64::INFINITY, Some(30.0)));
        assert!(cut_short(12.0, 30.0, Some(12.0)));
        // Played to its end, or of a length not known.
        assert!(!cut_short(29.6, 30.0, None));
        assert!(!cut_short(29.6, f64::NAN, Some(30.0)));
        assert!(!cut_short(12.0, f64::NAN, None));
    }
}
