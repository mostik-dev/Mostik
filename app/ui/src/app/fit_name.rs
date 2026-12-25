//! Chat names fitted to the space left by the surrounding controls.

use leptos::html;
use leptos::prelude::*;
use unicode_segmentation::UnicodeSegmentation;
use wasm_bindgen::{JsCast, JsValue, closure::Closure};
use web_sys::{CanvasRenderingContext2d, Element, HtmlCanvasElement, HtmlElement, ResizeObserver, ResizeObserverEntry};

type NameObserver = (ResizeObserver, Closure<dyn Fn(js_sys::Array)>);

thread_local! {
    static OBSERVER: Option<NameObserver> = name_observer();
}

#[component]
pub(super) fn FitName(
    name: String,
    #[prop(optional)] class: &'static str,
    #[prop(optional)] tooltip_hint: Option<String>,
) -> impl IntoView {
    let node = NodeRef::<html::Span>::new();
    node.on_load(|el| {
        // The clipped box tracks the available width. The full label tracks changes in text metrics.
        OBSERVER.with(|observer| {
            if let Some((o, _)) = observer
                && let Some(full) = el.last_element_child()
            {
                o.observe(&el);
                o.observe(&full);
            }
        });
    });
    on_cleanup(move || {
        if let Some(el) = node.get_untracked() {
            OBSERVER.with(|observer| {
                if let Some((o, _)) = observer
                    && let Some(full) = el.last_element_child()
                {
                    o.unobserve(&el);
                    o.unobserve(&full);
                }
            });
        }
    });
    let title = name_title(&name, tooltip_hint.as_deref());
    view! {
        <span class=format!("fit-name {class}") node_ref=node title=title>
            <span class="fit-name-short" aria-hidden="true"></span>
            <span class="fit-name-full">{name}</span>
        </span>
    }
}

fn name_title(name: &str, hint: Option<&str>) -> String {
    match hint.filter(|hint| !hint.trim().is_empty()) {
        Some(hint) => format!("{name}\n{hint}"),
        None => name.to_owned(),
    }
}

fn name_observer() -> Option<NameObserver> {
    let canvas = document()
        .create_element("canvas")
        .ok()?
        .dyn_into::<HtmlCanvasElement>()
        .ok()?;
    let ctx = canvas
        .get_context("2d")
        .ok()??
        .dyn_into::<CanvasRenderingContext2d>()
        .ok()?;
    let callback = Closure::<dyn Fn(js_sys::Array)>::new(move |entries: js_sys::Array| {
        let names = js_sys::Set::new(&JsValue::UNDEFINED);
        for entry in entries.iter() {
            let target = entry.unchecked_into::<ResizeObserverEntry>().target();
            if target.class_list().contains("fit-name-full") {
                if let Some(name) = target.parent_element() {
                    names.add(&name);
                }
            } else {
                names.add(&target);
            }
        }
        // Read layout for the whole batch before changing any of the displayed names.
        let updates: Vec<_> = names
            .values()
            .into_iter()
            .filter_map(|name| fit(&ctx, name.ok()?.unchecked_into()))
            .collect();
        for (short, text) in updates {
            if let Some(text) = text {
                let _ = short.set_attribute("data-short", &text);
            } else {
                let _ = short.remove_attribute("data-short");
            }
        }
    });
    let observer = ResizeObserver::new(callback.as_ref().unchecked_ref()).ok()?;
    Some((observer, callback))
}

fn fit(ctx: &CanvasRenderingContext2d, name: Element) -> Option<(Element, Option<String>)> {
    let full = name.last_element_child()?;
    let short = name.first_element_child()?;
    let width = name.get_bounding_client_rect().width();
    if width == 0.0 || full.get_bounding_client_rect().width() <= width {
        return short.has_attribute("data-short").then_some((short, None));
    }

    let style = window().get_computed_style(&full).ok()??;
    let font = style.get_property_value("font").ok()?;
    let spacing = style.get_property_value("letter-spacing").ok()?;
    let text = full.text_content()?;
    let text = if matches!(spacing.as_str(), "normal" | "0px") {
        ctx.set_font(&font);
        ellipsize(&text, width, |part| {
            ctx.measure_text(part).map_or(f64::INFINITY, |metrics| metrics.width())
        })
    } else {
        fit_spaced(&text, width, &font, &spacing)?
    };
    (short.get_attribute("data-short").as_deref() != Some(&text)).then_some((short, Some(text)))
}

/// Section headings use letter spacing. Let the browser shape them with that spacing, including
/// on webviews whose canvas has no letter-spacing support.
fn fit_spaced(text: &str, width: f64, font: &str, spacing: &str) -> Option<String> {
    let probe = document().create_element("span").ok()?.dyn_into::<HtmlElement>().ok()?;
    for (name, value) in [
        ("position", "fixed"),
        ("inset", "0 auto auto 0"),
        ("visibility", "hidden"),
        ("white-space", "nowrap"),
        ("font", font),
        ("letter-spacing", spacing),
    ] {
        probe.style().set_property(name, value).ok()?;
    }
    document().body()?.append_child(&probe).ok()?;
    let result = ellipsize(text, width, |part| {
        probe.set_text_content(Some(part));
        probe.get_bounding_client_rect().width()
    });
    probe.remove();
    Some(result)
}

/// Shorten a label that is already known to overflow. Find the longest fitting prefix ending
/// at a visible grapheme, so a word boundary never leaves whitespace before the ellipsis.
fn ellipsize(text: &str, width: f64, mut measure: impl FnMut(&str) -> f64) -> String {
    // Collapse spaces the same way as the single-line label does. Keep spaces that CSS preserves.
    let text = text
        .split([' ', '\t', '\r', '\n'])
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let ends: Vec<_> = text
        .grapheme_indices(true)
        .filter_map(|(start, grapheme)| (!grapheme.ends_with(char::is_whitespace)).then_some(start + grapheme.len()))
        .collect();
    let fits = ends.partition_point(|&end| measure(&format!("{}…", &text[..end])) <= width);
    let end = fits.checked_sub(1).map_or(0, |i| ends[i]);
    format!("{}…", &text[..end])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cut(text: &str, width: f64) -> String {
        ellipsize(text, width, |part| part.graphemes(true).count() as f64)
    }

    #[test]
    fn the_tooltip_keeps_the_full_name_and_any_row_hint() {
        assert_eq!(
            name_title("Release planning", Some("12 members")),
            "Release planning\n12 members"
        );
        assert_eq!(name_title("Release planning", Some(" ")), "Release planning");
        assert_eq!(name_title("Release planning", None), "Release planning");
    }

    #[test]
    fn ellipsis_follows_the_last_visible_grapheme() {
        assert_eq!(cut("Интерпретируемый отчёт", 18.0), "Интерпретируемый…");
        assert_eq!(cut("Alpha \t\n beta", 7.0), "Alpha…");
        assert_eq!(cut("Alpha\u{a0}\u{2003}beta", 8.0), "Alpha…");
    }

    #[test]
    fn the_cut_uses_new_room_and_preserves_whole_graphemes() {
        assert_eq!(cut("Alpha   beta", 8.0), "Alpha b…");
        assert_eq!(cut("👩‍💻e\u{301}chat", 3.0), "👩‍💻e\u{301}…");
        assert_eq!(cut("Alpha beta", 1.0), "…");
    }
}
