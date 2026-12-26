//! Whether an element is in view, for what is done only for what the user sees: one observer for
//! all of them.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;

use leptos::prelude::*;
use leptos::tachys::html::element::ElementType;
use wasm_bindgen::{JsCast, closure::Closure};
use web_sys::{Element, IntersectionObserver, IntersectionObserverEntry};

/// The attribute with the number an element is watched by.
const ATTR: &str = "data-sight";

type Observer = (IntersectionObserver, Closure<dyn Fn(js_sys::Array)>);

thread_local! {
    static OBSERVER: Option<Observer> = observer();
    /// Where each element watched says whether it is in view, by its number.
    static WATCHED: RefCell<HashMap<u32, RwSignal<bool>>> = RefCell::default();
    static NEXT: Cell<u32> = const { Cell::new(0) };
}

/// `el` says in `shown` whether it is in view, from now until [`unwatch`]. Returns its number.
fn watch(el: &Element, shown: RwSignal<bool>) -> Option<u32> {
    OBSERVER.with(|o| {
        let (o, _) = o.as_ref()?;
        let n = NEXT.get().wrapping_add(1);
        NEXT.set(n);
        el.set_attribute(ATTR, &n.to_string()).ok()?;
        WATCHED.with_borrow_mut(|w| w.insert(n, shown));
        o.observe(el);
        Some(n)
    })
}

/// `el`, watched with number `n`, is no longer.
fn unwatch(el: &Element, n: u32) {
    WATCHED.with_borrow_mut(|w| w.remove(&n));
    OBSERVER.with(|o| {
        if let Some((o, _)) = o {
            o.unobserve(el);
        }
    });
}

/// Whether the element of `node` is in view, for as long as the owner lives.
pub(super) fn follow<E>(node: NodeRef<E>) -> RwSignal<bool>
where
    E: ElementType + 'static,
    E::Output: JsCast + Clone + Into<Element> + 'static,
{
    let shown = RwSignal::new(false);
    let watched = StoredValue::new_local(None::<(Element, u32)>);
    node.on_load(move |el| {
        let el: Element = el.into();
        if let Some(n) = watch(&el, shown) {
            watched.set_value(Some((el, n)));
        }
    });
    on_cleanup(move || {
        if let Some((el, n)) = watched.try_update_value(Option::take).flatten() {
            unwatch(&el, n);
        }
    });
    shown
}

fn observer() -> Option<Observer> {
    let callback = Closure::<dyn Fn(js_sys::Array)>::new(|entries: js_sys::Array| {
        for entry in entries.iter() {
            let entry = entry.unchecked_into::<IntersectionObserverEntry>();
            let n = entry.target().get_attribute(ATTR).and_then(|n| n.parse::<u32>().ok());
            if let Some(shown) = n.and_then(|n| WATCHED.with_borrow(|w| w.get(&n).copied()))
                && shown.try_get_untracked() != Some(entry.is_intersecting())
            {
                shown.try_set(entry.is_intersecting());
            }
        }
    });
    let observer = IntersectionObserver::new(callback.as_ref().unchecked_ref()).ok()?;
    Some((observer, callback))
}
