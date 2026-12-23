//! While a video is full screen, and a moment after it closes, the views keep the size the window
//! had before. The window goes through sizes of its own meanwhile, some of them only steps of KWin's
//! on the way back: the feed would follow them to its end and read the chat there, and a narrow one
//! would give a pane the whole column. The class `screen-held` on the root, and `:has(:fullscreen)`
//! before it is set, keep `.window` at `--held-w`×`--held-h` (see `base.css`); `Ctx::win_w` stays.

use leptos::ev;
use leptos::prelude::*;
use wasm_bindgen::JsCast;

use super::state::Ctx;

/// How long after the last change of size the views stay held once full screen is over: KWin takes
/// the window back to its size in steps.
const HOLD_AFTER_MS: f64 = 500.0;

const CLASS: &str = "screen-held";

/// Follows the window's size into `c.win_w` and the views, except while held.
pub(super) fn follow_window_size(c: Ctx) {
    let held = c.screen_held;
    // When the hold ends, once full screen is over: a while after the last change of size.
    let till = StoredValue::new(None::<f64>);
    note_size();
    let release = move || {
        // Full screen again meanwhile: the hold goes on.
        if full_screen() {
            till.try_set_value(None);
            return;
        }
        if held.try_get_untracked() != Some(true) {
            return;
        }
        till.try_set_value(None);
        // The views go to the window's size while still held, panes and all, and only then let go:
        // a layout with the new size and the old panes in between would cut where the feed is.
        note_size();
        c.win_w.try_set(super::window_width());
        held.try_set(false);
        request_animation_frame(move || {
            if held.try_get_untracked() == Some(false) {
                set_class(false);
                // What came under the video is in view now.
                crate::ops::read_end(c);
                c.line_awaited.notify();
            }
        });
    };
    // Whether the size is held now: from full screen on (WebKit tells so before the window changes
    // size), and once it is over till a while after the last change of size (`resized`).
    let hold = move |resized: bool| {
        if full_screen() {
            if held.try_get_untracked() == Some(false) {
                held.try_set(true);
                set_class(true);
            }
            till.try_set_value(None);
            return true;
        }
        if held.try_get_untracked() != Some(true) {
            return false;
        }
        let armed = till.try_get_value().flatten().is_some();
        if resized || !armed {
            till.try_set_value(Some(super::video::monotonic_ms() + HOLD_AFTER_MS));
        }
        if !armed {
            ease(till, release);
        }
        true
    };
    super::scoped_window_listener(ev::resize, move |_| {
        if !hold(true) {
            note_size();
            c.win_w.set(super::window_width());
        }
    });
    // Full screen ends with no change of size after it, too.
    super::scoped_window_listener(ev::Custom::<web_sys::Event>::new("fullscreenchange"), move |_| {
        hold(true);
    });
}

fn full_screen() -> bool {
    document().fullscreen_element().is_some()
}

/// The size the views keep while held: the window's now, as the root's box has it, to a fraction of a
/// pixel under a zoom (`innerWidth` is whole).
fn note_size() {
    let Some(root) = document().document_element() else {
        return;
    };
    let size = root.get_bounding_client_rect();
    if size.width() <= 0.0 || size.height() <= 0.0 {
        return;
    }
    let style = root.unchecked_ref::<web_sys::HtmlElement>().style();
    let _ = style.set_property("--held-w", &format!("{}px", size.width()));
    let _ = style.set_property("--held-h", &format!("{}px", size.height()));
}

fn set_class(on: bool) {
    if let Some(root) = document().document_element() {
        let _ = root.class_list().toggle_with_force(CLASS, on);
    }
}

/// Ends the hold at `till`, checking again till then: each change of size puts it off. Not while
/// full screen is on again, which has taken the time away.
fn ease(till: StoredValue<Option<f64>>, end: impl Fn() + Copy + 'static) {
    match till.try_get_value().flatten().map(|t| t - super::video::monotonic_ms()) {
        Some(wait) if wait > 0.0 => set_timeout(
            move || ease(till, end),
            std::time::Duration::from_millis(wait.ceil() as u64),
        ),
        Some(_) => end(),
        None => {}
    }
}
