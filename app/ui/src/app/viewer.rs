//! The image viewer, as in Slack: the picture over the dimmed and blurred window, who sent it and
//! when at the top left, round arrows to the neighbouring pictures at the sides, rotation and zoom
//! at the bottom left, "Download" at the bottom right. ← and → page through the pictures, + and −
//! zoom, 0 fits the picture back, Esc closes (with the other popups, in `app.rs`).

use std::sync::Arc;

use leptos::ev;
use leptos::html;
use leptos::prelude::*;
use mostik_core::*;

use crate::i18n::tr;
use crate::icons::{I, Icon};
use crate::{bridge, time};

use super::avatar::{Avatar, face};
use super::drafts::DraftKey;
use super::scoped_window_listener;
use super::state::{Ctx, ctx};

/// A picture the viewer pages through, with who sent it and when, for its header.
#[derive(Clone, Debug, PartialEq)]
pub struct Shown {
    pub file: Attachment,
    pub from: Option<(UserId, Timestamp)>,
}

/// What the viewer shows: the pictures it pages through and the open one.
#[derive(Clone, Debug, PartialEq)]
pub struct Gallery {
    pub items: Arc<[Shown]>,
    pub index: usize,
}

impl Gallery {
    pub(crate) fn new(items: Vec<Shown>, index: usize) -> Self {
        let index = index.min(items.len().saturating_sub(1));
        Self {
            items: items.into(),
            index,
        }
    }

    /// One picture without neighbours.
    pub(crate) fn single(file: Attachment, from: Option<(UserId, Timestamp)>) -> Self {
        Self::new(vec![Shown { file, from }], 0)
    }

    fn current(&self) -> Option<&Shown> {
        self.items.get(self.index)
    }

    fn has_prev(&self) -> bool {
        self.index > 0
    }

    fn has_next(&self) -> bool {
        self.index + 1 < self.items.len()
    }

    /// One picture forward or back. At either end it stays, as in Slack: the arrow there is hidden.
    fn step(&mut self, forward: bool) {
        if forward && self.has_next() {
            self.index += 1;
        } else if !forward && self.has_prev() {
            self.index -= 1;
        }
    }
}

/// Zoom over the fitted picture: from fitted (1) to four times that.
const ZOOM_MAX: f64 = 4.0;
/// What one press of + or − adds or takes.
const ZOOM_STEP: f64 = 0.5;
/// A pointer that moved less than this between press and release clicked rather than dragged.
const DRAG_SLOP: f64 = 4.0;

/// The scale at which a picture of `size` turned by `turns` quarters fits `area`: never above its
/// own size, so a small picture is not blown up.
fn fit_scale(size: (f64, f64), turns: u8, area: (f64, f64)) -> f64 {
    let (w, h) = if turns % 2 == 1 { (size.1, size.0) } else { size };
    if w <= 0.0 || h <= 0.0 || area.0 <= 0.0 || area.1 <= 0.0 {
        return 1.0;
    }
    (area.0 / w).min(area.1 / h).min(1.0)
}

/// `pan` held so the picture, `shown` big on screen, does not leave a gap at an edge of `area` it
/// covers, and stays centred along a side it does not fill.
fn clamp_pan(pan: (f64, f64), shown: (f64, f64), area: (f64, f64)) -> (f64, f64) {
    let max_x = ((shown.0 - area.0) / 2.0).max(0.0);
    let max_y = ((shown.1 - area.1) / 2.0).max(0.0);
    (pan.0.clamp(-max_x, max_x), pan.1.clamp(-max_y, max_y))
}

/// What lies over the viewer and may take the focus from it: a ringing call and the questions of
/// agents, the download cards, the hint cards.
const OVER_VIEWER: &str = ".ring-backdrop, .downloads, .hint-cards";

/// What had the focus as the viewer opened, and where its caret or selection was.
struct Before {
    el: web_sys::HtmlElement,
    /// The draft of the message field it was: the same field shows another chat's or thread's
    /// draft once the user went there under the viewer, and Enter would send that one.
    draft: Option<DraftKey>,
    at: Caret,
    /// The selection was made backwards: Shift and the arrows go on from its start.
    backward: bool,
}

/// Where the caret or the selection was in what had the focus.
enum Caret {
    None,
    /// A message field, by its text: its content is built anew when emoji come, and a range in it
    /// would then point elsewhere.
    Editor(String, (Option<u32>, Option<u32>)),
    /// A text input or text area.
    Text(Option<u32>, Option<u32>),
}

/// The draft of the message field `el`, if it is one.
fn draft_of(c: Ctx, el: &web_sys::Element) -> Option<DraftKey> {
    let inside = |sel: &str| el.closest(sel).ok().flatten().is_some();
    if inside(".inline-edit") {
        c.editing
            .with_untracked(|m| m.as_ref().map(|m| DraftKey::Edit(m.chat_id.clone(), m.ts)))
    } else if inside(".composer-wrap.in-thread") {
        c.thread
            .get_untracked()
            .map(|parent| DraftKey::Thread(c.current.get_untracked(), parent))
    } else if inside(".composer-wrap") {
        Some(DraftKey::Chat(c.current.get_untracked()))
    } else {
        None
    }
}

/// Whether the selection of the page runs backwards: its anchor is the end of its range.
fn selection_backward() -> bool {
    let Some(sel) = window().get_selection().ok().flatten().filter(|s| s.range_count() > 0) else {
        return false;
    };
    let Ok(range) = sel.get_range_at(0) else { return false };
    !range.collapsed()
        && sel.anchor_node() == range.end_container().ok()
        && sel.anchor_offset() == range.end_offset().unwrap_or(0)
}

impl Before {
    fn now(c: Ctx) -> Option<Self> {
        use wasm_bindgen::JsCast;
        let el = document().active_element()?.dyn_into::<web_sys::HtmlElement>().ok()?;
        let mut backward = false;
        let at = if el.is_content_editable() {
            backward = selection_backward();
            Caret::Editor(crate::editor::value(&el), crate::editor::selection(&el))
        } else if let Some(input) = el.dyn_ref::<web_sys::HtmlInputElement>() {
            backward = input.selection_direction().ok().flatten().as_deref() == Some("backward");
            // Not every input has one: a slider or a box throws.
            Caret::Text(
                input.selection_start().ok().flatten(),
                input.selection_end().ok().flatten(),
            )
        } else if let Some(area) = el.dyn_ref::<web_sys::HtmlTextAreaElement>() {
            backward = area.selection_direction().ok().flatten().as_deref() == Some("backward");
            Caret::Text(
                area.selection_start().ok().flatten(),
                area.selection_end().ok().flatten(),
            )
        } else {
            Caret::None
        };
        let draft = draft_of(c, &el);
        Some(Self {
            el,
            draft,
            at,
            backward,
        })
    }

    /// Back where it was, unless that is gone, is now another draft's field, or a dialog opened
    /// meanwhile lies over it: a field under Preferences would take Enter again. A dialog hidden
    /// under another pane (the details under a profile) lies over nothing.
    fn give_back(self, c: Ctx) {
        use wasm_bindgen::JsCast;
        let Self {
            el,
            draft,
            at,
            backward,
        } = self;
        let covered = document()
            .query_selector_all(".modal-backdrop")
            .ok()
            .is_some_and(|all| {
                (0..all.length())
                    .filter_map(|i| all.item(i))
                    .filter_map(|b| b.dyn_into::<web_sys::Element>().ok())
                    .any(|b| !b.contains(Some(&el)) && b.closest("[hidden]").ok().flatten().is_none())
            });
        if !el.is_connected() || covered || draft_of(c, &el) != draft {
            return;
        }
        let _ = el.focus();
        let direction = if backward { "backward" } else { "forward" };
        match at {
            Caret::Editor(text, (Some(start), end)) if crate::editor::value(&el) == text => {
                crate::editor::set_selection(&el, start, end.unwrap_or(start));
                if backward
                    && let Ok(Some(sel)) = window().get_selection()
                    && let Ok(range) = sel.get_range_at(0)
                    && let (Ok(start), Ok(end)) = (range.start_container(), range.end_container())
                {
                    let (from, to) = (range.end_offset().unwrap_or(0), range.start_offset().unwrap_or(0));
                    let _ = sel.set_base_and_extent(&end, from, &start, to);
                }
            }
            Caret::Text(Some(start), Some(end)) => {
                if let Some(input) = el.dyn_ref::<web_sys::HtmlInputElement>() {
                    let _ = input.set_selection_range_with_direction(start, end, direction);
                } else if let Some(area) = el.dyn_ref::<web_sys::HtmlTextAreaElement>() {
                    let _ = area.set_selection_range_with_direction(start, end, direction);
                }
            }
            _ => {}
        }
    }
}

#[component]
pub(crate) fn Viewer() -> impl IntoView {
    let c = ctx();
    crate::modal::mark_overlay();
    let root = NodeRef::<html::Div>::new();
    let stage = NodeRef::<html::Div>::new();
    // Where the focus was, with the caret: it goes back there when the viewer closes.
    let before = leptos::__reexports::send_wrapper::SendWrapper::new(Before::now(c));
    on_cleanup(move || {
        if let Some(before) = before.take() {
            before.give_back(c);
        }
    });
    let zoom = RwSignal::new(1.0_f64);
    let turns = RwSignal::new(0_u8);
    let pan = RwSignal::new((0.0_f64, 0.0_f64));
    // The picture's own size: the attachment's until the image has loaded and tells its own.
    let natural = RwSignal::new(None::<(f64, f64)>);
    // The file whose full picture the image shows. Until the next one has loaded, its thumbnail
    // stands in: the same `<img>` would show the previous picture, stretched to the next one's
    // size, under the next one's name (#79).
    let ready = RwSignal::new(None::<String>);
    let area = RwSignal::new((0.0_f64, 0.0_f64));
    let current = Memo::new(move |_| c.lightbox.with(|g| g.as_ref().and_then(|g| g.current().cloned())));
    let has_prev = move || c.lightbox.with(|g| g.as_ref().is_some_and(Gallery::has_prev));
    let has_next = move || c.lightbox.with(|g| g.as_ref().is_some_and(Gallery::has_next));

    // Another picture opens fitted and upright.
    Effect::new(move |_| {
        let size = current.with(|s| {
            s.as_ref()
                .filter(|s| s.file.width > 0 && s.file.height > 0)
                .map(|s| (f64::from(s.file.width), f64::from(s.file.height)))
        });
        zoom.set(1.0);
        turns.set(0);
        pan.set((0.0, 0.0));
        natural.set(size);
    });
    let measure = move || {
        if let Some(el) = stage.get_untracked() {
            area.set((f64::from(el.client_width()), f64::from(el.client_height())));
        }
    };
    Effect::new(move |_| {
        if stage.get().is_some() {
            measure();
        }
        if let Some(el) = root.get() {
            crate::modal::take_focus(&el);
        }
    });
    // The focus stays in the viewer: what is typed goes neither to the message field under it nor to
    // a dialog under it. What lies over it takes the focus as before.
    let open = move || c.lightbox.try_with_untracked(Option::is_some).unwrap_or(false);
    scoped_window_listener(ev::focusin, move |e| {
        // Closing, the viewer gives the focus back before this listener goes.
        let Some(el) = root.try_get_untracked().flatten().filter(|_| open()) else {
            return;
        };
        let elsewhere = e
            .target()
            .and_then(|t| wasm_bindgen::JsCast::dyn_into::<web_sys::Element>(t).ok())
            .is_none_or(|t| !el.contains(Some(&t)) && t.closest(OVER_VIEWER).ok().flatten().is_none());
        if elsewhere {
            // Apart from this event: it comes of the focus moving.
            queue_microtask(move || {
                if open() && el.is_connected() {
                    crate::modal::take_focus(&el);
                }
            });
        }
    });
    scoped_window_listener(ev::resize, move |_| measure());

    let fit = move || {
        natural
            .get()
            .map_or(1.0, |size| fit_scale(size, turns.get(), area.get()))
    };
    // How big the picture is on screen, turned: what panning is held to.
    let shown_size = move || {
        let Some((w, h)) = natural.get() else { return (0.0, 0.0) };
        let k = fit() * zoom.get();
        if turns.get() % 2 == 1 {
            (h * k, w * k)
        } else {
            (w * k, h * k)
        }
    };
    // The picture stays within reach whatever changes its size on screen: the window, its own size
    // once loaded, a turn or the zoom; a drag stays within it too.
    Effect::new(move |_| {
        let (shown, room) = (shown_size(), area.get());
        let now = pan.get_untracked();
        let held = clamp_pan(now, shown, room);
        if held != now {
            pan.set(held);
        }
    });
    let set_zoom = move |z: f64| zoom.set(z.clamp(1.0, ZOOM_MAX));
    let zoom_by = move |d: f64| set_zoom(zoom.get_untracked() + d);
    let rotate = move |_| {
        turns.update(|t| *t = (*t + 1) % 4);
        set_zoom(1.0);
        pan.set((0.0, 0.0));
    };
    let go = move |forward: bool| {
        c.lightbox.update(|g| {
            if let Some(g) = g {
                g.step(forward)
            }
        })
    };
    let close = move || c.lightbox.set(None);
    let download = move |_| {
        if let Some(s) = current.get_untracked() {
            super::downloads::save(c, &s.file);
        }
    };

    // Over the whole window, not on the viewer: a clicked arrow or zoom button that disappears or is
    // switched off at an end takes the focus with it, and the keys must still work. The zoom slider
    // keeps its own arrows; a field of a dialog over the viewer, all its keys.
    scoped_window_listener(ev::keydown, move |e| {
        if e.ctrl_key() || e.meta_key() || e.alt_key() || e.default_prevented() || crate::modal::holds_focus() {
            return;
        }
        let target = e
            .target()
            .and_then(|t| wasm_bindgen::JsCast::dyn_into::<web_sys::Element>(t).ok());
        let slider = target.as_ref().is_some_and(|t| t.class_list().contains("viewer-zoom"));
        let arrow = matches!(e.key().as_str(), "ArrowLeft" | "ArrowRight" | "ArrowUp" | "ArrowDown");
        let in_field = target.is_some_and(|el| {
            matches!(el.tag_name().as_str(), "INPUT" | "TEXTAREA")
                || el.closest("[contenteditable]").ok().flatten().is_some()
        });
        if (in_field && !slider) || (slider && arrow) {
            return;
        }
        match e.key().as_str() {
            "ArrowLeft" => go(false),
            "ArrowRight" => go(true),
            "+" | "=" => zoom_by(ZOOM_STEP),
            "-" | "_" => zoom_by(-ZOOM_STEP),
            "0" => set_zoom(1.0),
            _ => return,
        }
        e.prevent_default();
    });
    // Ctrl and the wheel zoom, as over a page; the wheel alone does nothing here.
    let wheel = move |e: ev::WheelEvent| {
        if e.ctrl_key() || e.meta_key() {
            e.prevent_default();
            zoom_by(if e.delta_y() < 0.0 {
                ZOOM_STEP / 2.0
            } else {
                -ZOOM_STEP / 2.0
            });
        }
    };

    // A zoomed picture moves with the pointer held on it.
    let drag = StoredValue::new(None::<((f64, f64), (f64, f64))>);
    let moved = StoredValue::new(false);
    let pointerdown = move |e: ev::PointerEvent| {
        if e.button() != 0 {
            return;
        }
        moved.set_value(false);
        let (w, h) = shown_size();
        let (aw, ah) = area.get_untracked();
        if w > aw + 0.5 || h > ah + 0.5 {
            drag.set_value(Some((
                (f64::from(e.client_x()), f64::from(e.client_y())),
                pan.get_untracked(),
            )));
            if let Some(el) = e
                .target()
                .and_then(|t| wasm_bindgen::JsCast::dyn_into::<web_sys::Element>(t).ok())
            {
                let _ = el.set_pointer_capture(e.pointer_id());
            }
        }
    };
    let pointermove = move |e: ev::PointerEvent| {
        let Some(((x0, y0), (px, py))) = drag.get_value() else {
            return;
        };
        let (dx, dy) = (f64::from(e.client_x()) - x0, f64::from(e.client_y()) - y0);
        if dx.abs() > DRAG_SLOP || dy.abs() > DRAG_SLOP {
            moved.set_value(true);
        }
        pan.set(clamp_pan((px + dx, py + dy), shown_size(), area.get_untracked()));
    };
    let pointerup = move |_: ev::PointerEvent| drag.set_value(None);
    // A drag also ends on a release outside the picture: the thumbnail standing in may go mid-drag,
    // taking the pointer capture with it, and the picture would then follow the pointer unpressed.
    scoped_window_listener(ev::pointerup, move |_| drag.set_value(None));
    scoped_window_listener(ev::pointercancel, move |_| drag.set_value(None));
    let dragging = move || {
        let (w, h) = shown_size();
        let (aw, ah) = area.get();
        w > aw + 0.5 || h > ah + 0.5
    };

    let image = move || {
        current.get().map(|s| {
            let id = s.file.file_id.clone();
            // Offline (the demo) no file loads, and there is no thumbnail to stand in.
            let shows = {
                let id = id.clone();
                move || !c.live || ready.with(|r| r.as_ref() == Some(&id))
            };
            // Where the picture is; hidden while its size is not known.
            let width = move || natural.get().map(|(w, _)| format!("{:.1}px", w * fit()));
            let height = move || natural.get().map(|(_, h)| format!("{:.1}px", h * fit()));
            let transform = move || {
                let (px, py) = pan.get();
                natural.get().map(|_| {
                    format!(
                        "translate(-50%,-50%) translate({px:.1}px,{py:.1}px) rotate({}deg) scale({:.3})",
                        u32::from(turns.get()) * 90,
                        zoom.get(),
                    )
                })
            };
            let hidden = move |shown: bool| (!shown || natural.get().is_none()).then_some("hidden");
            let img = NodeRef::<html::Img>::new();
            let loaded = {
                let id = id.clone();
                move |_| {
                    // `complete`: a late `load` of the previous picture tells nothing of this one.
                    if let Some(el) = img.get_untracked()
                        && el.complete()
                        && el.natural_width() > 0
                    {
                        natural.set(Some((f64::from(el.natural_width()), f64::from(el.natural_height()))));
                        ready.set(Some(id.clone()));
                    }
                }
            };
            let full_shows = shows.clone();
            let thumb = bridge::file_url(&id, Some("middle"));
            // A thumbnail of a picture whose size the message does not give tells its proportions.
            let thumb_img = NodeRef::<html::Img>::new();
            let thumb_loaded = move |_| {
                if natural.get_untracked().is_none()
                    && let Some(el) = thumb_img.get_untracked()
                    && el.complete()
                    && el.natural_width() > 0
                {
                    natural.set(Some((f64::from(el.natural_width()), f64::from(el.natural_height()))));
                }
            };
            // The thumbnail standing in takes clicks and drags as the picture does.
            let click = move |e: ev::MouseEvent| {
                e.stop_propagation();
                // A click on a fitted picture zooms it in; a zoomed one only moves.
                if !moved.get_value() && zoom.get_untracked() <= 1.0 {
                    set_zoom(2.0);
                }
            };
            view! {
                <Show when=move || !shows()>
                    <img node_ref=thumb_img class="viewer-img viewer-thumb" class:grab=dragging src=thumb.clone() alt=""
                        draggable="false" style:width=width style:height=height style:transform=transform
                        style:visibility=move || hidden(true) on:load=thumb_loaded on:click=click
                        on:pointerdown=pointerdown on:pointermove=pointermove on:pointerup=pointerup on:pointercancel=pointerup/>
                </Show>
                <img node_ref=img class="viewer-img" class:grab=dragging src=bridge::file_url(&id, None)
                    alt=s.file.name.clone() draggable="false" style:width=width style:height=height style:transform=transform
                    style:visibility=move || hidden(full_shows()) on:load=loaded on:click=click
                    on:pointerdown=pointerdown on:pointermove=pointermove on:pointerup=pointerup on:pointercancel=pointerup/>
            }
        })
    };

    let header = move || {
        current.get().map(|s| {
            let who = s.from.as_ref().map(|(id, _)| {
                c.snap.with_untracked(|st| {
                    let user = st.user(id);
                    (
                        user.map(face),
                        user.map(|u| u.display_name.clone())
                            .unwrap_or_else(|| tr().user.to_owned()),
                    )
                })
            });
            let minor = match s.from {
                Some((_, ts)) => format!("{} · {}", time::relative(ts), s.file.name),
                None => s.file.name.clone(),
            };
            let (avatar, name) = match who {
                Some((Some(u), name)) => (Some(view! { <Avatar user=u size=40/> }.into_any()), Some(name)),
                Some((None, name)) => (
                    Some(view! { <span class="avatar unknown viewer-face"></span> }.into_any()),
                    Some(name),
                ),
                None => (None, None),
            };
            view! {
                <div class="viewer-who">
                    {avatar}
                    <div class="viewer-meta">
                        {name.map(|n| view! { <div class="viewer-name">{n}</div> })}
                        <div class="viewer-minor">{minor}</div>
                    </div>
                </div>
            }
        })
    };

    view! {
        <div class="viewer" node_ref=root tabindex="-1" on:click=move |_| close()>
          <div class="viewer-panel">
            <div class="viewer-top" on:click=|e| e.stop_propagation()>
                {header}
                <button class="viewer-btn" title=tr().close aria-label=tr().close on:click=move |_| close()>
                    <Icon icon=I::X size=22/>
                </button>
            </div>
            <div class="viewer-stage" node_ref=stage on:wheel=wheel>
                {image}
            </div>
            <Show when=has_prev>
                <button class="viewer-nav prev" title=tr().prev_image aria-label=tr().prev_image
                    on:click=move |e| { e.stop_propagation(); go(false); }>
                    <Icon icon=I::ArrowLeft size=20/>
                </button>
            </Show>
            <Show when=has_next>
                <button class="viewer-nav next" title=tr().next_image aria-label=tr().next_image
                    on:click=move |e| { e.stop_propagation(); go(true); }>
                    <Icon icon=I::ArrowRight size=20/>
                </button>
            </Show>
            <div class="viewer-bottom" on:click=|e| e.stop_propagation()>
                <div class="viewer-tools">
                    <button class="viewer-btn" title=tr().rotate aria-label=tr().rotate on:click=rotate>
                        <Icon icon=I::RotateCw size=20/>
                    </button>
                    <button class="viewer-btn" title=tr().zoom_out aria-label=tr().zoom_out
                        disabled=move || { zoom.get() <= 1.0 } on:click=move |_| zoom_by(-ZOOM_STEP)>
                        <Icon icon=I::ZoomOut size=20/>
                    </button>
                    <input class="viewer-zoom" type="range" min="1" max=ZOOM_MAX step="0.01" aria-label=tr().zoom_level
                        prop:value=move || zoom.get().to_string()
                        on:input=move |e| set_zoom(event_target_value(&e).parse().unwrap_or(1.0))/>
                    <button class="viewer-btn" title=tr().zoom_in aria-label=tr().zoom_in
                        disabled=move || { zoom.get() >= ZOOM_MAX } on:click=move |_| zoom_by(ZOOM_STEP)>
                        <Icon icon=I::ZoomIn size=20/>
                    </button>
                </div>
                <button class="viewer-btn" title=tr().download aria-label=tr().download on:click=download>
                    <Icon icon=I::Download size=20/>
                </button>
            </div>
          </div>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(name: &str) -> Shown {
        Shown {
            file: Attachment {
                kind: AttachmentKind::Image,
                file_id: name.to_owned(),
                name: name.to_owned(),
                size: 1,
                width: 10,
                height: 10,
                video: None,
            },
            from: None,
        }
    }

    #[test]
    fn paging_stops_at_the_ends() {
        let mut g = Gallery::new(vec![image("a"), image("b"), image("c")], 1);
        assert!(g.has_prev() && g.has_next());
        g.step(true);
        assert_eq!(g.index, 2);
        assert!(!g.has_next());
        g.step(true);
        assert_eq!(g.index, 2);
        g.step(false);
        g.step(false);
        g.step(false);
        assert_eq!(g.index, 0);
        assert!(!g.has_prev());
    }

    #[test]
    fn a_single_picture_has_no_neighbours() {
        let g = Gallery::single(image("a").file, None);
        assert!(!g.has_prev() && !g.has_next());
        assert_eq!(Gallery::new(vec![image("a")], 5).index, 0);
    }

    #[test]
    fn fit_never_enlarges_and_swaps_sides_when_turned() {
        assert_eq!(fit_scale((100.0, 50.0), 0, (1000.0, 1000.0)), 1.0);
        assert_eq!(fit_scale((2000.0, 1000.0), 0, (1000.0, 1000.0)), 0.5);
        // A wide picture turned on its side is held by the height.
        assert_eq!(fit_scale((2000.0, 1000.0), 1, (1000.0, 500.0)), 0.25);
    }

    #[test]
    fn pan_is_held_to_what_the_picture_covers() {
        assert_eq!(clamp_pan((50.0, -50.0), (800.0, 600.0), (1000.0, 1000.0)), (0.0, 0.0));
        assert_eq!(
            clamp_pan((500.0, -500.0), (1400.0, 1200.0), (1000.0, 1000.0)),
            (200.0, -100.0)
        );
    }
}
