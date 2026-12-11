//! The frame every dialog shares: the dialog panel on a dimmed backdrop.

use std::cell::RefCell;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use leptos::{ev, html, prelude::*};
use wasm_bindgen::JsCast;
use wasm_bindgen::closure::Closure;
use web_sys::{Element, HtmlElement, KeyboardEvent, Range};

use crate::app::scoped_window_listener;

/// How long a press in a dialog that came by itself is none, and the buttons of a dialog of an agent or an
/// offer that just came do nothing.
pub const STILL: Duration = Duration::from_millis(900);
/// The dialogs that hold the focus, in the order they lie over one another.
const HOLDS: &str = "[data-holds-focus]";

thread_local! {
    /// What had the focus before the first dialog that holds it, with its caret or selection.
    static BEFORE: RefCell<Option<(HtmlElement, Option<Range>)>> = const { RefCell::new(None) };
}

/// The topmost dialog that holds the focus.
fn top_holder() -> Option<HtmlElement> {
    let all = document().query_selector_all(HOLDS).ok()?;
    let last = all.length().checked_sub(1)?;
    all.item(last)?.dyn_into().ok()
}

/// Whether a dialog holds the focus (see [`Modal`]): no key is for what is under it.
pub fn holds_focus() -> bool {
    top_holder().is_some()
}

/// Keeps the focus in `panel` while it is the topmost dialog of its kind, and gives it back after: the dialog
/// comes by itself, and what the user was typing goes neither to it nor to the field under it. `pressed`: there
/// was a click in it.
fn hold_focus(panel: NodeRef<html::Div>, pressed: Arc<AtomicBool>) {
    // Not of one that comes right after another: what was before that is not given back yet.
    if top_holder().is_none() && BEFORE.with_borrow(Option::is_none) {
        let had = document()
            .active_element()
            .and_then(|e| e.dyn_into::<HtmlElement>().ok());
        let selection = window().get_selection().ok().flatten();
        let range = selection.and_then(|s| s.get_range_at(0).ok()).map(|r| r.clone_range());
        BEFORE.set(had.map(|el| (el, range)));
    }
    Effect::new(move |_| {
        if let Some(el) = panel.get() {
            // The caret too: with it left in a field, what is typed goes there whatever has the focus.
            if let Ok(Some(selection)) = window().get_selection() {
                let _ = selection.remove_all_ranges();
            }
            let _ = el.focus();
        }
    });
    scoped_window_listener(ev::focusin, move |e| {
        let Some(el) = panel.try_get_untracked().flatten() else {
            return;
        };
        let mine: &Element = &el;
        if top_holder().is_none_or(|top| !top.is_same_node(Some(mine))) {
            return;
        }
        let target = e.target().and_then(|t| t.dyn_into::<Element>().ok());
        // A call that rings is over any dialog.
        let inside = |t: &Element| mine.contains(Some(t)) || t.closest(".ring-modal").ok().flatten().is_some();
        if !target.is_some_and(|t| inside(&t)) {
            // Apart from this event: it comes of the focus moving.
            queue_microtask(move || {
                if let Ok(Some(selection)) = window().get_selection() {
                    let _ = selection.remove_all_ranges();
                }
                let _ = el.focus();
            });
        }
    });
    // Esc is for nothing under it, whatever listens there.
    let esc = Closure::<dyn Fn(KeyboardEvent)>::new(move |e: KeyboardEvent| {
        let mine = panel.try_get_untracked().flatten();
        let top = mine.zip(top_holder());
        if e.key() == "Escape" && top.is_some_and(|(mine, top)| top.is_same_node(Some(&mine))) {
            e.prevent_default();
            e.stop_immediate_propagation();
        }
    });
    let on = window().add_event_listener_with_callback_and_bool("keydown", esc.as_ref().unchecked_ref(), true);
    debug_assert!(on.is_ok());
    let esc = leptos::__reexports::send_wrapper::SendWrapper::new(esc);
    on_cleanup(move || {
        let esc = esc.take();
        let _ = window().remove_event_listener_with_callback_and_bool("keydown", esc.as_ref().unchecked_ref(), true);
        // The focus goes back to the field only after a press in the dialog: where the agent took it away, the
        // user may be typing to another program yet.
        if !pressed.load(Ordering::Relaxed) {
            BEFORE.take();
        }
        // Once the dialog is out of the page.
        set_timeout(
            || {
                if let Some(under) = top_holder() {
                    let _ = under.focus();
                } else if let Some((el, range)) = BEFORE.take().filter(|(el, _)| el.is_connected()) {
                    let _ = el.focus();
                    let start = range.as_ref().and_then(|r| r.start_container().ok());
                    if let (Some(range), Ok(Some(selection))) = (range, window().get_selection())
                        && start.is_some_and(|node| el.contains(Some(&node)))
                    {
                        let _ = selection.remove_all_ranges();
                        let _ = selection.add_range(&range);
                    }
                }
            },
            Duration::ZERO,
        );
    });
}

/// A dialog panel on a dimmed backdrop. A click on the backdrop closes the dialog with
/// `on_close`, a click in the panel does not. Esc is the App's business: it closes the topmost
/// dialog and leaves a nested one to close itself.
#[component]
pub fn Modal(
    /// Classes of the panel besides `modal`.
    #[prop(optional)]
    class: &'static str,
    /// Classes of the backdrop besides `modal-backdrop`.
    #[prop(optional)]
    backdrop_class: &'static str,
    /// A dialog over another one: a lighter backdrop, whose clicks do not reach the dialog under it.
    #[prop(optional)]
    nested: bool,
    /// What a click on the backdrop does; without it only the dialog's own buttons close it.
    #[prop(optional, into)]
    on_close: Option<Callback<()>>,
    /// An alert dialog with this label, for a dialog that needs an answer.
    #[prop(optional)]
    alert: Option<&'static str>,
    /// A dialog that comes by itself: it takes the focus and keeps it, and gives it back when it goes.
    #[prop(optional)]
    holds: bool,
    children: Children,
) -> impl IntoView {
    let backdrop = ["modal-backdrop", if nested { "nested" } else { "" }, backdrop_class]
        .into_iter()
        .filter(|c| !c.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let panel = if class.is_empty() {
        "modal".to_owned()
    } else {
        format!("modal {class}")
    };
    let root = NodeRef::<html::Div>::new();
    let pressed = Arc::new(AtomicBool::new(false));
    let shown = js_sys::Date::now();
    if holds {
        hold_focus(root, pressed.clone());
    }
    view! {
        <div class=backdrop on:click=move |ev| {
            if nested {
                ev.stop_propagation();
            }
            if let Some(close) = on_close {
                close.run(());
            }
        }>
            <div class=panel node_ref=root role=alert.map(|_| "alertdialog") aria-label=alert
                tabindex=holds.then_some("-1") data-holds-focus=holds.then_some("")
                on:click=move |ev| {
                    // Not one that was on its way to something else as the dialog came.
                    if js_sys::Date::now() - shown > STILL.as_secs_f64() * 1000.0 {
                        pressed.store(true, Ordering::Relaxed);
                    }
                    ev.stop_propagation();
                }>
                {children()}
            </div>
        </div>
    }
}
