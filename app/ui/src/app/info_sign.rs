//! The sign (i) beside a name in Preferences: pointed at, it shows a box with the details; a click
//! keeps the box open. One box is open at a time.

use leptos::ev;
use leptos::prelude::*;
use std::time::Duration;
use wasm_bindgen::JsCast;
use wasm_bindgen::closure::Closure;

use crate::icons::{I, Icon};

/// How long the pointer is on the sign before the box opens, and off both before it closes: on the
/// way to the box it may leave them for a moment.
const OPENS_AFTER: Duration = Duration::from_millis(120);
const CLOSES_AFTER: Duration = Duration::from_millis(300);
/// The box is no lower than this, with the room there is, and no higher.
const LOWEST: f64 = 120.0;
const HIGHEST: f64 = 360.0;

/// Which sign's box is open, and whether a click keeps it.
#[derive(Clone, Copy)]
pub(super) struct OpenSign(RwSignal<Option<(u32, bool)>>);

impl OpenSign {
    pub(super) fn new() -> Self {
        Self(RwSignal::new(None))
    }
}

/// The sign and its box with `children`; `label` says what it shows. The box is as wide as the
/// nearest ancestor with a place of its own (`position`), under it or, with more room there, over it.
#[component]
pub(super) fn InfoSign(label: &'static str, children: ChildrenFn) -> impl IntoView {
    thread_local! {
        static NEXT: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    }
    let id = NEXT.replace(NEXT.get().wrapping_add(1));
    let OpenSign(current) = use_context::<OpenSign>().unwrap_or_else(OpenSign::new);
    let open = Memo::new(move |_| current.get().is_some_and(|(n, _)| n == id));
    let kept = move || current.get_untracked() == Some((id, true));
    let whole = NodeRef::<leptos::html::Span>::new();
    let button = NodeRef::<leptos::html::Button>::new();
    let shown = NodeRef::<leptos::html::Div>::new();
    // Over the line, and how high the box may be.
    let place = RwSignal::new((false, HIGHEST));
    let timer = StoredValue::new_local(None::<TimeoutHandle>);
    let stop = move || {
        if let Some(t) = timer.try_update_value(Option::take).flatten() {
            t.clear();
        }
    };
    on_cleanup(move || {
        stop();
        current.try_update(|c| {
            if c.is_some_and(|(n, _)| n == id) {
                *c = None;
            }
        });
    });
    let close = move || {
        stop();
        if open.get_untracked() {
            current.set(None);
        }
    };
    let show = move |keep: bool| {
        stop();
        if let Some(b) = button.get_untracked() {
            place.set(room(&b));
        }
        current.set(Some((id, keep)));
    };
    let later = move |after: Duration, then: fn(Sign)| {
        stop();
        let sign = Sign {
            id,
            current,
            place,
            button,
        };
        timer.set_value(set_timeout_with_handle(move || then(sign), after).ok());
    };
    // A finger has no pointing: its tap is the click.
    let points = |e: &ev::PointerEvent| e.pointer_type() == "mouse";
    let on_enter = move |e: ev::PointerEvent| {
        if points(&e) {
            if open.get_untracked() {
                stop();
            } else {
                later(OPENS_AFTER, Sign::open);
            }
        }
    };
    let on_leave = move |e: ev::PointerEvent| {
        if points(&e) {
            if kept() {
                stop();
            } else {
                later(CLOSES_AFTER, Sign::close);
            }
        }
    };
    let on_click = move |_| {
        if kept() {
            close();
        } else {
            show(true);
            // Into the box, to scroll it with the keys: a click on the sign does not give it the
            // focus everywhere.
            request_animation_frame(move || {
                if let Some(b) = shown.try_get_untracked().flatten() {
                    let _ = b.focus();
                }
            });
        }
    };
    let inside = move |target: Option<web_sys::EventTarget>| {
        let node = target.and_then(|t| t.dyn_into::<web_sys::Node>().ok());
        whole.get_untracked().is_some_and(|w| w.contains(node.as_ref()))
    };
    super::scoped_window_listener(ev::mousedown, move |e| {
        if open.get_untracked() && !inside(e.target()) {
            close();
        }
    });
    // The box closes as the focus goes elsewhere.
    let on_focus_out = move |e: ev::FocusEvent| {
        if e.related_target().is_some() && !inside(e.related_target()) {
            close();
        }
    };
    // Esc closes the box and not Preferences, wherever the focus is, and before Preferences hears.
    escape_first(move || {
        let was = open.get_untracked();
        if was {
            let focused = document().active_element().map(JsCast::unchecked_into);
            let ours = inside(focused);
            close();
            if ours && let Some(b) = button.get_untracked() {
                let _ = b.focus();
            }
        }
        was
    });
    let children = StoredValue::new(children);
    view! {
        <span class="info-sign" node_ref=whole on:pointerenter=on_enter on:pointerleave=on_leave on:focusout=on_focus_out>
            <button class="info-btn" node_ref=button aria-label=label aria-expanded=move || open.get().to_string() on:click=on_click>
                <Icon icon=I::Info size=16/>
            </button>
            <Show when=move || open.get()>
                <div class="info-box" class:up=move || place.get().0 node_ref=shown role="group" aria-label=label tabindex="-1"
                    style=move || format!("max-height:{:.0}px", place.get().1)>
                    {children.with_value(|c| c())}
                </div>
            </Show>
        </span>
    }
}

/// What a timer of a sign works with.
#[derive(Clone, Copy)]
struct Sign {
    id: u32,
    current: RwSignal<Option<(u32, bool)>>,
    place: RwSignal<(bool, f64)>,
    button: NodeRef<leptos::html::Button>,
}

impl Sign {
    /// Unless a click keeps another's box.
    fn open(self) {
        let held = self
            .current
            .try_get_untracked()
            .is_none_or(|c| c.is_some_and(|(_, kept)| kept));
        if let Some(b) = self.button.try_get_untracked().flatten().filter(|_| !held) {
            self.place.set(room(&b));
            self.current.set(Some((self.id, false)));
        }
    }

    fn close(self) {
        self.current.try_update(|c| {
            if *c == Some((self.id, false)) {
                *c = None;
            }
        });
    }
}

/// Where the box of sign `button` has room in what scrolls: over its line or under, and how much.
fn room(button: &web_sys::Element) -> (bool, f64) {
    let line = button
        .closest(".tool-row, .plugin-head")
        .ok()
        .flatten()
        .unwrap_or_else(|| button.clone())
        .get_bounding_client_rect();
    let bounds = button.closest(".prefs-section").ok().flatten();
    let (top, bottom) = bounds.map_or((0.0, 600.0), |b| {
        let r = b.get_bounding_client_rect();
        (r.top(), r.bottom())
    });
    place(line.top() - top, bottom - line.bottom())
}

/// Over the line or under it, with `over` and `under` of it free, and how high.
fn place(over: f64, under: f64) -> (bool, f64) {
    let up = under < HIGHEST && over > under;
    let free = if up { over } else { under };
    (up, (free - 16.0).clamp(LOWEST, HIGHEST))
}

/// Hears Esc before the window's other listeners; `handled` says whether it is done with.
pub(super) fn escape_first(handled: impl Fn() -> bool + 'static) {
    let hear = Closure::<dyn Fn(web_sys::KeyboardEvent)>::new(move |e: web_sys::KeyboardEvent| {
        if e.key() == "Escape" && handled() {
            e.prevent_default();
            e.stop_immediate_propagation();
        }
    });
    let _ = window().add_event_listener_with_callback_and_bool("keydown", hear.as_ref().unchecked_ref(), true);
    let hear = leptos::__reexports::send_wrapper::SendWrapper::new(hear);
    on_cleanup(move || {
        let hear = hear.take();
        let _ = window().remove_event_listener_with_callback_and_bool("keydown", hear.as_ref().unchecked_ref(), true);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_box_goes_where_there_is_room() {
        assert_eq!(place(0.0, 500.0), (false, HIGHEST));
        // Little under the line: over it, as high as there is room.
        assert_eq!(place(300.0, 80.0), (true, 284.0));
        assert_eq!(place(900.0, 80.0), (true, HIGHEST));
        // Little on both sides: the larger, and never too low to read.
        assert_eq!(place(60.0, 90.0), (false, LOWEST));
    }
}
