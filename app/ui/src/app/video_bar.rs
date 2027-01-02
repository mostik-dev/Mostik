//! The bar of the video player on Linux. WebKitGTK's own one, of its 2.50 to 2.54 at least, puts the
//! seek bar right against the time, its knob over the last digit, and the spinner of a video that
//! loads over the knob; the page cannot reach into it. macOS and Windows keep the player's own.

use leptos::ev;
use leptos::html;
use leptos::prelude::*;
use wasm_bindgen::JsCast;
use wasm_bindgen::closure::Closure;

use super::video::{length, monotonic_ms, start};
use crate::i18n::tr;
use crate::icons::{I, Icon};

/// How far the buttons beside ▶ and the arrow keys go, in seconds.
const SKIP: f64 = 15.0;
const KEY_SKIP: f64 = 5.0;
const KEY_VOLUME: f64 = 0.1;

/// The speeds offered, those of WebKit's own bar.
const SPEEDS: [f64; 5] = [0.5, 1.0, 1.25, 1.5, 2.0];

/// How long the bar stays over a playing video once the pointer stands still.
const AWAKE: std::time::Duration = std::time::Duration::from_millis(2500);

/// How long a video that says it has nothing to go on with stands still before it is said to load, in
/// milliseconds. WebKitGTK 2.50 and 2.52, those of the AppImage, go on saying so after a seek while
/// the video plays.
const STILL_MS: f64 = 500.0;

/// The events of the player after which the bar may show something else.
const EVENTS: [&str; 16] = [
    "play",
    "playing",
    "pause",
    "ended",
    "waiting",
    "timeupdate",
    "seeking",
    "seeked",
    "progress",
    "durationchange",
    "loadedmetadata",
    "loadeddata",
    "canplay",
    "canplaythrough",
    "volumechange",
    "ratechange",
];

/// What the bar shows of the player.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Shown {
    paused: bool,
    /// Its bytes are on their way: it is to play and cannot yet.
    loading: bool,
    /// Where it is, in seconds.
    at: f64,
    /// Its length in seconds, when known.
    total: Option<f64>,
    /// Up to where it is loaded, in seconds.
    loaded: f64,
    /// Its loudness, 0 to 1; 0 when muted.
    volume: f64,
    speed: f64,
}

impl Shown {
    /// What `el` shows; `still_ms` is how long it has been where it is.
    fn of(el: &web_sys::HtmlVideoElement, hinted: Option<f64>, still_ms: f64) -> Self {
        let at = el.current_time();
        Self {
            paused: el.paused(),
            loading: short_of_bytes(el) && loads(el.played().length() > 0, still_ms),
            at,
            total: total(el.duration(), hinted),
            loaded: loaded_to(el).unwrap_or(at),
            volume: if el.muted() { 0.0 } else { el.volume() },
            speed: el.playback_rate(),
        }
    }
}

/// Up to where the video is loaded from its place on; `None` when that place is not loaded.
fn loaded_to(el: &web_sys::HtmlVideoElement) -> Option<f64> {
    let (at, ranges) = (el.current_time(), el.buffered());
    (0..ranges.length())
        .filter_map(|i| Some((ranges.start(i).ok()?, ranges.end(i).ok()?)))
        .find(|&(from, to)| from <= at + 0.1 && at <= to)
        .map(|(_, to)| to)
}

/// Whether the player has nothing to go on with, or to show.
fn short_of_bytes(el: &web_sys::HtmlVideoElement) -> bool {
    waits(el.ready_state(), el.seeking(), plays(el), loaded_to(el).is_some()) && !el.ended()
}

/// Whether a player that is `ready` this far, with its place `loaded` or not, waits for bytes: one that is to play,
/// and one that seeks, paused too. What it says is not all: WebKitGTK 2.54 says it has enough till the storage
/// answers, and one that plays, that it has sought already.
fn waits(ready: u16, seeking: bool, plays: bool, loaded: bool) -> bool {
    seeking || plays && (ready < 3 || !loaded)
}

/// Whether a video short of bytes loads: before it has begun, or once it stands still.
fn loads(begun: bool, still_ms: f64) -> bool {
    !begun || still_ms >= STILL_MS
}

/// The length of a video: what the player found (`duration`), or else the sender's app said.
fn total(duration: f64, hinted: Option<f64>) -> Option<f64> {
    Some(duration)
        .filter(|d| d.is_finite() && *d > 0.0)
        .or(hinted.filter(|d| *d > 0.0))
}

/// Which part of `total` seconds `at` is, 0 to 1.
fn share(at: f64, total: Option<f64>) -> f64 {
    total.map_or(0.0, |total| (at / total).clamp(0.0, 1.0))
}

/// Where a skip of `by` seconds from `at` leads, within the video.
fn skipped(at: f64, by: f64, total: Option<f64>) -> f64 {
    (at + by).clamp(0.0, total.unwrap_or(f64::INFINITY))
}

/// Whether the video plays, or is to begin by itself: till it has what to play it says it is paused.
fn plays(el: &web_sys::HtmlVideoElement) -> bool {
    !el.paused() || (el.played().length() == 0 && !el.ended())
}

fn clock(seconds: f64) -> String {
    length((seconds.max(0.0) * 1000.0) as u64)
}

fn is_full(frame: NodeRef<html::Div>) -> bool {
    let Some(full) = document().fullscreen_element() else {
        return false;
    };
    frame
        .try_get_untracked()
        .flatten()
        .is_some_and(|el| el.is_same_node(Some(&full)))
}

/// What had the focus before the player, with its caret or selection.
struct Focused {
    el: web_sys::HtmlElement,
    range: Option<web_sys::Range>,
}

impl Focused {
    fn now() -> Option<Self> {
        let el = document().active_element()?.dyn_into().ok()?;
        let selection = window().get_selection().ok().flatten();
        let range = selection.and_then(|s| s.get_range_at(0).ok()).map(|r| r.clone_range());
        Some(Self { el, range })
    }

    /// Gives it back. The feed stays where it is: a message being edited may be out of sight.
    fn give_back(self) {
        // Nothing had it, or what had it is gone, as a menu: no one has it.
        if !self.el.is_connected() || self.el.tag_name() == "BODY" {
            if let Some(el) = document()
                .active_element()
                .and_then(|el| el.dyn_into::<web_sys::HtmlElement>().ok())
            {
                let _ = el.blur();
            }
            return;
        }
        let options = web_sys::FocusOptions::new();
        options.set_prevent_scroll(true);
        let _ = self.el.focus_with_options(&options);
        let start = self.range.as_ref().and_then(|r| r.start_container().ok());
        if let (Some(range), Ok(Some(selection))) = (self.range, window().get_selection())
            && start.is_some_and(|node| self.el.contains(Some(&node)))
        {
            let _ = selection.remove_all_ranges();
            let _ = selection.add_range(&range);
        }
    }
}

/// Whether the event is for what `selector` finds, or something in it.
fn within(e: &web_sys::Event, selector: &str) -> bool {
    e.target()
        .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
        .is_some_and(|t| t.closest(selector).ok().flatten().is_some())
}

/// The bar over the video of `player`, and what a press on the picture does. `frame` goes full
/// screen, with the bar in it; `hinted` is the length the sender's app said, in seconds; `touched` is
/// called as the user takes hold of the player, before a seek.
#[component]
pub(super) fn VideoBar(
    player: NodeRef<html::Video>,
    frame: NodeRef<html::Div>,
    hinted: Option<f64>,
    touched: Callback<()>,
) -> impl IntoView {
    let shown = RwSignal::new(Shown {
        paused: true,
        loading: true,
        at: 0.0,
        total: hinted,
        loaded: 0.0,
        volume: 1.0,
        speed: 1.0,
    });
    let part = move |of: fn(&Shown) -> f64| Memo::new(move |_| shown.with(of));
    let (at, loaded, volume, speed) = (
        part(|s| s.at),
        part(|s| s.loaded),
        part(|s| s.volume),
        part(|s| s.speed),
    );
    let paused = Memo::new(move |_| shown.with(|s| s.paused));
    let loading = Memo::new(move |_| shown.with(|s| s.loading));
    let total = Memo::new(move |_| shown.with(|s| s.total));

    // Where the knob is held, and whether the video played when it was taken: it stands meanwhile.
    let dragged = RwSignal::new(None::<(f64, bool)>);
    let place = Memo::new(move |_| dragged.get().map_or_else(|| at.get(), |(to, _)| to));

    // Where the volume's knob is held: what the player says of it comes late, and would pull it back.
    let held_volume = RwSignal::new(None::<f64>);
    let loudness = Memo::new(move |_| held_volume.get().unwrap_or_else(|| volume.get()));

    let el = move || player.try_get_untracked().flatten();

    // The bar goes from a playing video a while after the pointer last moved, unless it is in use.
    let awake = RwSignal::new(true);
    let stirred = StoredValue::new(0u64);
    let over_bar = StoredValue::new(false);
    let speeds_open = RwSignal::new(false);
    let wake = move || {
        awake.try_set(true);
        let Some(turn) = stirred.try_update_value(|n| {
            *n += 1;
            *n
        }) else {
            return;
        };
        set_timeout(
            move || {
                let used = over_bar.try_get_value() != Some(false)
                    || speeds_open.try_get_untracked() != Some(false)
                    || dragged.try_get_untracked().flatten().is_some()
                    || held_volume.try_get_untracked().flatten().is_some();
                if stirred.try_get_value() == Some(turn) && !used {
                    awake.try_set(false);
                }
            },
            AWAKE,
        );
    };
    let bar_shown = move || awake.get() || paused.get();

    let look = RwSignal::new(());
    let look_again = Callback::new(move |()| {
        set_timeout(
            move || {
                look.try_set(());
            },
            std::time::Duration::from_millis(STILL_MS as u64),
        );
    });
    // Where the video is, and since when, in milliseconds.
    let stands = StoredValue::new((0.0, monotonic_ms()));
    // Looked at again later while it says it is short of bytes: one that stands still tells of nothing.
    let look_due = StoredValue::new(false);
    let sync = move || {
        let Some(el) = el() else { return };
        let (at, now) = (el.current_time(), monotonic_ms());
        let Some(since) = stands.try_update_value(|s| {
            if s.0 != at {
                *s = (at, now);
            }
            s.1
        }) else {
            return;
        };
        let now = Shown::of(&el, hinted, now - since);
        if shown.try_get_untracked().is_some_and(|was| was != now) {
            shown.try_set(now);
        }
        if short_of_bytes(&el) && !now.loading && look_due.try_get_value() == Some(false) {
            look_due.set_value(true);
            look_again.run(());
        }
    };
    Effect::new(move |_| {
        look.track();
        look_due.set_value(false);
        sync();
    });
    Effect::new(move |_| {
        let Some(el) = player.get() else { return };
        sync();
        wake();
        let listener = Closure::<dyn Fn()>::new(sync);
        for event in EVENTS {
            let _ = el.add_event_listener_with_callback(event, listener.as_ref().unchecked_ref());
        }
        let kept = leptos::__reexports::send_wrapper::SendWrapper::new((el, listener));
        on_cleanup(move || {
            let (el, listener) = kept.take();
            for event in EVENTS {
                let _ = el.remove_event_listener_with_callback(event, listener.as_ref().unchecked_ref());
            }
        });
    });

    let toggle = move || {
        if let Some(el) = el() {
            if el.paused() {
                start(&el);
            } else {
                let _ = el.pause();
            }
            wake();
        }
    };
    let skip = move |by: f64| {
        if let Some(el) = el() {
            touched.run(());
            el.set_current_time(skipped(el.current_time(), by, total.get_untracked()));
            wake();
        }
    };
    let set_volume = move |to: f64| {
        if let Some(el) = el() {
            let to = to.clamp(0.0, 1.0);
            el.set_volume(to);
            el.set_muted(to == 0.0);
            wake();
        }
    };
    let toggle_sound = move || {
        if let Some(el) = el() {
            let silent = el.muted() || el.volume() == 0.0;
            if silent && el.volume() == 0.0 {
                el.set_volume(1.0);
            }
            el.set_muted(!silent);
            wake();
        }
    };

    // Full screen. The keys go to the player there, and back to where they went before.
    let root = NodeRef::<html::Div>::new();
    let full = RwSignal::new(false);
    let focus_before = StoredValue::new_local(None::<Focused>);
    let toggle_full = move || {
        if is_full(frame) {
            document().exit_fullscreen();
        } else if let Some(frame) = frame.get_untracked() {
            let _ = frame.request_fullscreen();
        }
    };
    super::scoped_window_listener(ev::Custom::<web_sys::Event>::new("fullscreenchange"), move |_| {
        let now = is_full(frame);
        if full.get_untracked() == now {
            return;
        }
        full.set(now);
        wake();
        if now {
            focus_before.set_value(Focused::now());
            if let Some(root) = root.get_untracked() {
                crate::modal::take_focus(&root);
            }
        } else {
            // Esc there goes to WebKitGTK alone: it ends the full screen and does not tell the page of the key.
            speeds_open.set(false);
            if let Some(before) = focus_before.try_update_value(Option::take).flatten() {
                before.give_back();
            }
        }
    });
    on_cleanup(move || {
        if is_full(frame) {
            document().exit_fullscreen();
        }
        // It failed full screen: no one hears the end of that.
        if let Some(before) = focus_before.try_update_value(Option::take).flatten() {
            before.give_back();
        }
    });
    // The list of speeds closes at a press elsewhere, and at Esc before anything under it hears that (in full
    // screen the two close together, see above).
    super::scoped_window_listener(ev::mousedown, move |e| {
        if speeds_open.get_untracked() && !within(&e, ".video-ui") {
            speeds_open.set(false);
            wake();
        }
    });
    super::info_sign::escape_first(move || {
        let open = speeds_open.try_get_untracked() == Some(true);
        if open {
            speeds_open.set(false);
            wake();
        }
        open
    });

    // The knob held: the video stands and shows the place, and plays on from there once let go.
    let drag = move |e: ev::Event| {
        let (Some(el), Some(total)) = (el(), total.get_untracked()) else {
            return;
        };
        let to = event_target_value(&e).parse::<f64>().unwrap_or(0.0) * total;
        let played = dragged.get_untracked().map_or_else(|| plays(&el), |(_, played)| played);
        dragged.set(Some((to, played)));
        if !el.paused() {
            let _ = el.pause();
        }
        el.set_current_time(to);
    };
    // The focus a press on a slider took, for the message field to have it back.
    let focus_taken = StoredValue::new_local(None::<Focused>);
    let give_back = move || {
        if let Some(before) = focus_taken.try_update_value(Option::take).flatten() {
            before.give_back();
        }
    };
    let note_focus = move |_| {
        // Not a slider's own, from a press before.
        focus_taken.set_value(Focused::now().filter(|f| !f.el.class_list().contains("video-range")));
    };
    let dropped = move || {
        if let Some((to, played)) = dragged.get_untracked() {
            dragged.set(None);
            // Let go at the very end it stays there: a play would begin it anew.
            let at_end = total.get_untracked().is_some_and(|total| to >= total - 0.05);
            if played
                && !at_end
                && let Some(el) = el()
            {
                start(&el);
            }
        }
        held_volume.set(None);
        give_back();
        sync();
        wake();
    };
    // WebKit tells of no `change` when the value was set meanwhile: the button let go ends it too.
    super::scoped_window_listener(ev::mouseup, move |_| {
        if dragged.get_untracked().is_some()
            || held_volume.get_untracked().is_some()
            || focus_taken.with_value(Option::is_some)
        {
            dropped();
        }
    });

    let on_key = move |e: ev::KeyboardEvent| {
        if e.ctrl_key() || e.alt_key() || e.meta_key() || e.shift_key() {
            return;
        }
        let target = e.target().and_then(|t| t.dyn_into::<web_sys::Element>().ok());
        let on = |selector: &str| {
            target
                .as_ref()
                .is_some_and(|t| t.closest(selector).ok().flatten().is_some())
        };
        match e.key().as_str() {
            // The button under the focus is pressed.
            " " | "Enter" if on("button") => return e.stop_propagation(),
            " " => toggle(),
            "ArrowLeft" if !on(".video-volume") => skip(-KEY_SKIP),
            "ArrowRight" if !on(".video-volume") => skip(KEY_SKIP),
            "ArrowDown" | "ArrowLeft" => set_volume(volume.get_untracked() - KEY_VOLUME),
            "ArrowUp" | "ArrowRight" => set_volume(volume.get_untracked() + KEY_VOLUME),
            _ => return,
        }
        e.prevent_default();
        e.stop_propagation();
    };

    let play_title = move || {
        if paused.get() {
            tr().play_video
        } else {
            tr().voice_pause
        }
    };
    let sound_title = move || {
        if volume.get() == 0.0 {
            tr().video_unmute
        } else {
            tr().video_mute
        }
    };
    let full_title = move || {
        if full.get() {
            tr().video_full_exit
        } else {
            tr().video_full
        }
    };
    view! {
        // A press on the picture plays and pauses; the focus and caret stay where they are.
        <div class="video-ui" class:asleep=move || !bar_shown() node_ref=root tabindex="0"
            on:pointermove=move |_| wake()
            on:pointerleave=move |e: ev::PointerEvent| {
                if e.buttons() == 0 && !speeds_open.get_untracked() { awake.set(false); }
            }
            on:pointerdown=move |_| touched.run(())
            on:mousedown=|e: ev::MouseEvent| if !within(&e, ".video-range") { e.prevent_default(); }
            on:click=move |_| if speeds_open.get_untracked() { speeds_open.set(false); wake(); } else { toggle() }
            on:dblclick=move |e| { e.stop_propagation(); toggle_full(); }
            on:keydown=on_key>
            <Show when=move || loading.get()>
                <span class="spinner video-loading"></span>
            </Show>
            <div class="video-bar-room">
            <div class="video-bar" on:click=|e| e.stop_propagation() on:dblclick=|e| e.stop_propagation()
                on:pointerenter=move |_| over_bar.set_value(true)
                on:pointerleave=move |_| { over_bar.set_value(false); wake(); }>
                <button class="video-btn wide-only" title=tr().video_back aria-label=tr().video_back
                    on:click=move |_| skip(-SKIP)>
                    <Icon icon=I::Back15 size=19/>
                </button>
                <button class="video-btn" title=play_title aria-label=play_title on:click=move |_| toggle()>
                    {move || if paused.get() { view! { <Icon icon=I::Play size=17/> } } else { view! { <Icon icon=I::Pause size=17/> } }}
                </button>
                <button class="video-btn wide-only" title=tr().video_forward aria-label=tr().video_forward
                    on:click=move |_| skip(SKIP)>
                    <Icon icon=I::Forward15 size=19/>
                </button>
                <span class="video-time">{move || clock(place.get())}</span>
                <input class="video-range video-seek" type="range" min="0" max="1" step="any" aria-label=tr().video_seek
                    aria-valuetext=move || clock(place.get())
                    disabled=move || total.get().is_none()
                    style=("--at", move || format!("{:.4}", share(place.get(), total.get())))
                    style=("--loaded", move || format!("{:.4}", share(loaded.get().max(place.get()), total.get())))
                    prop:value=move || share(place.get(), total.get()).to_string()
                    on:mousedown=note_focus on:input=drag on:change=move |_| dropped()/>
                <span class="video-time wide-only">{move || total.get().map_or_else(|| "–:––".to_owned(), clock)}</span>
                <span class="video-volume">
                    <button class="video-btn" title=sound_title aria-label=sound_title on:click=move |_| toggle_sound()>
                        {move || if volume.get() == 0.0 { view! { <Icon icon=I::VolumeOff size=18/> } } else { view! { <Icon icon=I::Volume size=18/> } }}
                    </button>
                    <span class="video-pop">
                        <input class="video-range" type="range" min="0" max="1" step="any" aria-label=tr().video_volume
                            style=("--at", move || format!("{:.4}", loudness.get())) style=("--loaded", move || format!("{:.4}", loudness.get()))
                            prop:value=move || loudness.get().to_string()
                            on:mousedown=note_focus
                            on:input=move |e| {
                                let to = event_target_value(&e).parse().unwrap_or(1.0);
                                held_volume.set(Some(to));
                                set_volume(to);
                            }
                            on:change=move |_| dropped()/>
                    </span>
                </span>
                <span class="video-speed">
                    <button class="video-btn text" title=tr().video_speed aria-label=tr().video_speed
                        aria-expanded=move || speeds_open.get().to_string()
                        on:click=move |_| { speeds_open.update(|open| *open = !*open); wake(); }>
                        {move || format!("{}×", speed.get())}
                    </button>
                    <Show when=move || speeds_open.get()>
                        <span class="video-pop open">
                            {SPEEDS.map(|s| view! {
                                <button class="video-btn text" class:on=move || speed.get() == s
                                    on:click=move |_| {
                                        if let Some(el) = el() { el.set_playback_rate(s); }
                                        speeds_open.set(false);
                                        wake();
                                    }>
                                    {format!("{s}×")}
                                </button>
                            }).collect_view()}
                        </span>
                    </Show>
                </span>
                <button class="video-btn" title=full_title aria-label=full_title on:click=move |_| toggle_full()>
                    {move || if full.get() { view! { <Icon icon=I::FullScreenExit size=17/> } } else { view! { <Icon icon=I::FullScreen size=17/> } }}
                </button>
            </div>
            </div>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_length_is_the_players_or_the_senders() {
        assert_eq!(total(12.5, Some(10.0)), Some(12.5));
        assert_eq!(total(f64::NAN, Some(10.0)), Some(10.0));
        assert_eq!(total(f64::INFINITY, None), None);
        assert_eq!(total(0.0, Some(0.0)), None);
    }

    #[test]
    fn a_video_that_moves_does_not_load() {
        assert!(loads(false, 0.0));
        assert!(!loads(true, 200.0));
        assert!(loads(true, STILL_MS));
    }

    #[test]
    fn a_seek_waits_for_bytes_whatever_the_player_says() {
        assert!(waits(4, true, true, true));
        assert!(waits(4, true, false, true));
        assert!(waits(2, false, true, true));
        assert!(!waits(2, false, false, true));
        assert!(!waits(3, false, true, true));
        // Taken to a place not loaded, it says it has all it needs, and stands still.
        assert!(waits(4, false, true, false));
        assert!(!waits(4, false, false, false));
        // A seek within what is loaded is over before the wheel comes.
        assert!(!loads(true, 200.0));
    }

    #[test]
    fn the_knob_stays_on_the_bar() {
        assert_eq!(share(5.0, Some(10.0)), 0.5);
        assert_eq!(share(11.0, Some(10.0)), 1.0);
        assert_eq!(share(5.0, None), 0.0);
    }

    #[test]
    fn a_skip_stays_within_the_video() {
        assert_eq!(skipped(7.0, -SKIP, Some(60.0)), 0.0);
        assert_eq!(skipped(50.0, SKIP, Some(60.0)), 60.0);
        assert_eq!(skipped(20.0, KEY_SKIP, None), 25.0);
    }

    #[test]
    fn the_time_is_written_as_on_the_frame() {
        assert_eq!(clock(7.9), "0:07");
        assert_eq!(clock(-1.0), "0:00");
        assert_eq!(clock(3661.0), "1:01:01");
    }
}
