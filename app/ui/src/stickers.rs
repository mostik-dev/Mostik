//! Sticker picker for message composers, suggestions and the received pack dialog.
use leptos::prelude::*;
use mostik_core::{Sticker, stickers::StickerPack};
use wasm_bindgen::JsCast;

use crate::{
    app::{
        Ctx,
        drafts::{self, Draft, DraftKey},
    },
    i18n::tr,
    icons::{I, Icon},
    modal::Modal,
    ops::{self, stickers::*},
    storage,
};

pub fn demo_glyph(item: &Sticker) -> String {
    demo_pack(&item.set_id)
        .and_then(|pack| pack.stickers.into_iter().find(|s| s.id == item.id))
        .map_or_else(|| "🐱".into(), |s| s.text)
}

fn picture(c: Ctx, item: &Sticker, alt: &str) -> AnyView {
    if !c.live {
        return view! { <span aria-hidden="true">{demo_glyph(item)}</span> }.into_any();
    }
    let src = item.url("small");
    view! {<img src=src loading="lazy" decoding="async" alt=alt.to_owned()/>}.into_any()
}

fn cell(c: Ctx, item: Sticker, hint: &str, pick: Callback<Sticker>) -> AnyView {
    let label = if hint.is_empty() {
        tr().sticker_send.to_owned()
    } else {
        format!("{} {hint}", tr().sticker_send)
    };
    let image = picture(c, &item, hint);
    let (down, key, left) = (item.clone(), item.clone(), item.clone());
    view! {
        <button class="stk-cell" aria-label=label.clone() title=label
            on:pointerdown=move |_| PRESSED.set(Some(down.clone()))
            // Space clicks when released, maybe on a button given another sticker meanwhile.
            on:keydown=move |e| if matches!(e.key().as_str(), "Enter" | " ") { PRESSED.set(Some(key.clone())) }
            // Released elsewhere: that press clicks nothing and must not hold back the next one.
            on:pointerleave=move |_| PRESSED.set(PRESSED.take().filter(|p| *p != left))
            on:click=move |_| {
                if PRESSED.take().is_none_or(|pressed| pressed == item) {
                    pick.run(item.clone());
                }
            }>
            {image}
        </button>
    }
    .into_any()
}

thread_local! {
    /// The sticker under the pointer when pressed. A grid built anew keeps its buttons and gives them other
    /// stickers: released over the same button, the click would send what was not pressed. Enter and Space press
    /// too; an activation with neither (assistive technology) sends what it names.
    static PRESSED: std::cell::Cell<Option<Sticker>> = const { std::cell::Cell::new(None) };
}

/// Move among the four columns without tabbing through every preceding row.
fn grid_key(e: leptos::ev::KeyboardEvent) {
    use wasm_bindgen::JsCast;
    let step: i32 = match e.key().as_str() {
        "ArrowUp" => -4,
        "ArrowDown" => 4,
        "ArrowLeft" => -1,
        "ArrowRight" => 1,
        _ => return,
    };
    let Some(mut el) = e.target().and_then(|t| t.dyn_into::<web_sys::Element>().ok()) else {
        return;
    };
    e.prevent_default();
    for _ in 0..step.unsigned_abs() {
        let next = if step > 0 {
            el.next_element_sibling()
        } else {
            el.previous_element_sibling()
        };
        let Some(next) = next else {
            return;
        };
        el = next;
    }
    if let Some(button) = el.dyn_ref::<web_sys::HtmlElement>() {
        let _ = button.focus();
    }
}

fn buttons(c: Ctx, pack: &StickerPack, pick: Callback<Sticker>) -> AnyView {
    pack.stickers
        .iter()
        .map(|s| cell(c, pack.sticker(&s.id), &s.text, pick))
        .collect_view()
        .into_any()
}

fn ids(c: Ctx) -> Memo<Option<Vec<String>>> {
    Memo::new(move |_| c.snap.with(|s| s.stickers.ids().map(<[_]>::to_vec)))
}

fn status(c: Ctx, wanted: Memo<Option<Vec<String>>>, has_any: bool) -> AnyView {
    let ids = wanted.get();
    let (loading, retry) = c.sticker_catalog.with(|cat| {
        (
            cat.loading(ids.as_deref()),
            ids.as_ref().is_none_or(|ids| cat.needs_retry(ids)),
        )
    });
    let text = if loading {
        tr().loading
    } else if retry && has_any {
        tr().stickers_partial
    } else if retry {
        tr().stickers_error
    } else if has_any {
        return ().into_any();
    } else if ids.as_ref().is_some_and(|ids| !ids.is_empty())
        || c.snap
            .with(|s| s.stickers.list_absent || s.stickers.override_ids.is_some())
    {
        tr().stickers_unavailable
    } else {
        tr().stickers_empty
    };
    view! {
        <div class="stk-status" role="status">{text}
            {(!loading && retry).then(|| view! {
                <button class="btn small" on:click=move |_| load(c, wanted.get_untracked())>{tr().retry}</button>
            })}
        </div>
    }
    .into_any()
}

/// The width of a faded edge of the pack strip, in pixels.
const EDGE: i32 = 28;

#[component]
pub fn Picker(pick: Callback<Sticker>, blocked: bool) -> impl IntoView {
    if blocked {
        return view! { <div class="stk-status" role="status">{tr().stickers_options}</div> }.into_any();
    }
    let c = expect_context::<Ctx>();
    let wanted = ids(c);
    Effect::new(move |_| load(c, wanted.get()));
    let recent = recent(c);
    // An empty tab id means Recent. A pack id is always nonempty.
    let tab = RwSignal::new(storage::load::<String>(ACTIVE).unwrap_or_default());
    let choose = move |id: String| {
        storage::save(ACTIVE, &id);
        tab.set(id);
    };
    let has_recent = !recent.is_empty();
    let available = Memo::new(move |_| {
        let ids = wanted.get().unwrap_or_default();
        c.sticker_catalog
            .with(|cat| ids.iter().filter_map(|id| cat.get(id).cloned()).collect::<Vec<_>>())
    });
    // A saved pack still loading is waited for, with no other grid meanwhile: one shown first and
    // replaced under the pointer would send another sticker from the button being pressed.
    let selected = Memo::new(move |_| {
        let id = tab.get();
        let waiting = !id.is_empty() && c.sticker_catalog.with(|cat| cat.pending_pack(&id));
        available.with(|packs| {
            if waiting || packs.iter().any(|p| p.id == id) {
                id
            } else if has_recent {
                String::new()
            } else {
                packs.first().map_or_else(String::new, |p| p.id.clone())
            }
        })
    });
    let content = move || {
        let id = selected.get();
        let pack = available.with(|packs| packs.iter().find(|p| p.id == id).cloned());
        let (title, grid) = if let Some(pack) = pack {
            (pack.title.clone(), buttons(c, &pack, pick))
        } else if has_recent && id.is_empty() {
            (
                tr().status_recent.to_owned(),
                recent
                    .iter()
                    .cloned()
                    .map(|s| cell(c, s, "", pick))
                    .collect_view()
                    .into_any(),
            )
        } else {
            return ().into_any();
        };
        view! {
            <div class="stk-body">
                <div class="stk-title">{title}</div>
                <div class="stk-grid" on:keydown=grid_key>{grid}</div>
            </div>
        }
        .into_any()
    };
    // More packs than fit: the wheel scrolls the strip sideways and a faded edge says there are more.
    let strip = NodeRef::<leptos::html::Div>::new();
    let edges = RwSignal::new((false, false));
    // Also from an animation frame, which may come after the picker is gone.
    let measure = move || {
        if let Some(el) = strip.try_get_untracked().flatten() {
            let (left, width, full) = (el.scroll_left(), el.client_width(), el.scroll_width());
            edges.try_set((left > 1, left + width < full - 1));
        }
    };
    // The chosen pack in sight, clear of the faded edge; not again when more packs only load.
    Effect::new(move |prev: Option<(String, Option<usize>)>| {
        let id = selected.get();
        // Packs of an earlier batch may load later and push it along.
        let at = available.with(|packs| packs.iter().position(|p| p.id == id));
        let now = (id, at);
        let moved = prev.as_ref() != Some(&now);
        request_animation_frame(move || {
            let Some(el) = strip.try_get_untracked().flatten() else {
                return;
            };
            if !moved {
                return measure();
            }
            let active = el
                .query_selector("button[aria-pressed=\"true\"]")
                .ok()
                .flatten()
                .and_then(|b| b.dyn_into::<web_sys::HtmlElement>().ok());
            if let Some(b) = active {
                let (left, width) = (el.scroll_left(), el.client_width());
                let (start, end) = (b.offset_left() - EDGE, b.offset_left() + b.offset_width() + EDGE);
                if start < left {
                    el.set_scroll_left(start.max(0));
                } else if end > left + width {
                    el.set_scroll_left(end - width);
                }
            }
            measure();
        });
        now
    });
    let wheel = move |e: leptos::ev::WheelEvent| {
        let Some(el) = strip.get_untracked() else { return };
        let dy = e.delta_y();
        if el.scroll_width() <= el.client_width() || dy.abs() <= e.delta_x().abs() {
            return;
        }
        e.prevent_default();
        // Lines or pages of a wheel, pixels of a touchpad.
        let step = match e.delta_mode() {
            0 => dy,
            1 => dy * 16.0,
            _ => dy * f64::from(el.client_width()),
        };
        el.set_scroll_left(el.scroll_left() + step.round() as i32);
    };
    view! {
        <div class="stk-picker">
            <div class="stk-strip" class:none=move || !has_recent && available.with(Vec::is_empty)
                class:more-left=move || edges.get().0 class:more-right=move || edges.get().1>
                <div class="stk-tabs" node_ref=strip on:wheel=wheel on:scroll=move |_| measure()>
                    {has_recent.then(|| view! {
                        <button title=tr().status_recent aria-label=tr().status_recent
                            aria-pressed=move || selected.with(String::is_empty).to_string()
                            on:click=move |_| choose(String::new())>"🕘"</button>
                    })}
                    {move || available.get().into_iter().map(|pack| {
                        let id = pack.id.clone();
                        let active = id.clone();
                        let title = pack.title.clone();
                        let cover = pack.thumbnail().map(|s| picture(c, &s, &title));
                        view! { <button title=title.clone() aria-label=title
                            aria-pressed=move || selected.with(|s| s == &active).to_string()
                            on:click=move |_| choose(id.clone())>{cover}</button>}
                    }).collect_view()}
                </div>
            </div>
            {content}
            {move || status(c, wanted, has_recent || available.with(|packs| !packs.is_empty()))}
        </div>
    }
    .into_any()
}

#[component]
pub fn PackDialog(id: String) -> impl IntoView {
    let c = expect_context::<Ctx>();
    let id = StoredValue::new(id);
    let wanted = Memo::new(move |_| Some(vec![id.get_value()]));
    load(c, wanted.get_untracked());
    let pack = Memo::new(move |_| c.sticker_catalog.with(|cat| cat.get(&id.get_value()).cloned()));
    let close = move |_| c.sticker_preview.set(None);
    let busy = RwSignal::new(false);
    let failed = RwSignal::new(false);
    let membership_state = Memo::new(move |_| {
        c.snap.with(|s| {
            if s.stickers.disabled || s.stickers.override_ids.is_some() {
                return None;
            }
            s.stickers.list.as_ref().map(|list| list.ids.contains(&id.get_value()))
        })
    });
    let mine = ids(c);
    if mine.with_untracked(Option::is_none) {
        load(c, None);
    }
    let change = move |_| {
        if let Some(has) = membership_state.get_untracked() {
            membership(c, id.get_value(), !has, busy, failed);
        }
    };
    view! {
        <Modal class="stk-modal" on_close=Callback::new(close)>
            <header><h2>{move || pack.get().map_or_else(|| tr().sticker_pack.to_owned(), |p| p.title.clone())}</h2></header>
            {move || pack.get().map(|p| {
                let tiles = p.stickers.iter().map(|s| {
                    let image = picture(c, &p.sticker(&s.id), &s.text);
                    view! { <div class="stk-cell" title=s.text.clone()>{image}</div>}
                }).collect_view();
                view! {
                    {(!p.description.is_empty()).then(|| view! {<p>{p.description.clone()}</p>})}
                    <div class="stk-grid">{tiles}</div>
                }
            })}
            {move || status(c, wanted, pack.get().is_some())}
            {move || (pack.get().is_some() && mine.with(Option::is_none)).then(|| status(c, mine, false))}
            {move || failed.get().then(|| view! {<p role="alert">{tr().sticker_save_error}</p>})}
            <div class="modal-actions">
                <button class="btn" on:click=move |_| close(())>{tr().close}</button>
                {move || membership_state.get().filter(|_| pack.get().is_some()).map(|has| view! {
                    <button class=if has {"btn"} else {"btn primary"} disabled=move || busy.get() on:click=change>
                        {if has { tr().sticker_remove } else { tr().sticker_add }}
                    </button>
                })}
            </div>
        </Modal>
    }
}

/// Picking a suggestion clears the emoji. Never clear a text awaiting confirmation.
fn suggestion_glyph(draft: &Draft) -> Option<String> {
    if draft.blocks_stickers() || draft.retry.is_some() || draft.schedule_retry.is_some() {
        return None;
    }
    emojis::get(&draft.text).map(|_| draft.text.clone())
}

/// The stickers offered above a message field for the one emoji in it. Esc or the close button
/// hides them until the field holds something else.
#[derive(Clone, Copy)]
pub struct SuggestBar {
    query: Memo<Option<Query>>,
    hidden: RwSignal<Option<Query>>,
    shown: Memo<Option<(Query, Vec<Sticker>)>>,
}

/// A message field and the one emoji in it.
type Query = (DraftKey, String);

impl SuggestBar {
    pub fn new(c: Ctx, target: Memo<Option<DraftKey>>) -> Self {
        let bar = Self::build(c, target);
        let wanted = ids(c);
        Effect::new(move |_| {
            let now = bar.query.get();
            if now.is_some() {
                load(c, wanted.get());
            }
            if bar.hidden.with_untracked(|h| h.is_some() && *h != now) {
                bar.hidden.set(None);
            }
        });
        bar
    }

    /// Without the effect that loads the packs and forgets a hidden emoji.
    fn build(c: Ctx, target: Memo<Option<DraftKey>>) -> Self {
        let query = Memo::new(move |_| {
            if !c.settings.with(|s| s.sticker_suggestions) {
                return None;
            }
            let key = target.get()?;
            let glyph = c.drafts.with(|d| suggestion_glyph(d.get(&key)?))?;
            Some((key, glyph))
        });
        let hidden = RwSignal::new(None);
        let wanted = ids(c);
        let shown = Memo::new(move |_| {
            let q = query.get()?;
            if hidden.with(|h| h.as_ref() == Some(&q)) {
                return None;
            }
            let ids = wanted.get()?;
            let hits = c.sticker_catalog.with(|cat| cat.suggestions(&ids, &q.1));
            (!hits.is_empty()).then_some((q, hits))
        });
        Self { query, hidden, shown }
    }

    pub fn is_shown(&self) -> bool {
        self.shown.with_untracked(Option::is_some)
    }

    pub fn hide(&self) {
        self.hidden.set(self.query.get_untracked());
    }
}

#[component]
pub fn Suggestions(bar: SuggestBar) -> impl IntoView {
    let c = expect_context::<Ctx>();
    move || {
        let ((key, glyph), hits) = bar.shown.get()?;
        let pick = Callback::new(move |item| {
            if bar
                .query
                .with_untracked(|q| q.as_ref().is_some_and(|(k, text)| k == &key && text == &glyph))
                && ops::send_sticker(c, &key, item)
                && drafts::get(c, &key).text == glyph
            {
                drafts::set_text(c, &key, "", None);
            }
        });
        Some(view! {
            // Esc on a focused suggestion too, before the window's Esc cancels the reply.
            <div class="stk-suggest" on:mousedown=|e| e.prevent_default()
                on:keydown=move |e| if e.key() == "Escape" {
                    e.prevent_default();
                    e.stop_propagation();
                    bar.hide();
                }>
                {hits.into_iter().map(|s| cell(c, s, "", pick)).collect_view()}
                <button class="stk-hide" title=tr().stickers_hide aria-label=tr().stickers_hide
                    on:click=move |_| bar.hide()><Icon icon=I::X size=14/></button>
            </div>
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mostik_ipc::cmd::TextSend;

    /// Hidden for the emoji in the field, not for good; the setting turns them all off.
    #[test]
    fn suggestions_hide_for_that_emoji_and_follow_the_setting() {
        let c = crate::ops::test_ctx();
        let chat = mostik_core::ChatId("dev".into());
        c.snap.set(mostik_core::mock::demo(0));
        let ids = c.snap.with_untracked(|s| s.stickers.ids().unwrap().to_vec());
        let pack = StickerPack {
            id: ids[0].clone(),
            title: "Meow".into(),
            description: String::new(),
            cover: None,
            stickers: vec![mostik_core::stickers::StickerItem {
                id: "meow/1".into(),
                text: "🐱".into(),
            }],
        };
        c.sticker_catalog.update(|cat| cat.finish(&ids[..1], Ok(vec![pack]), 0));
        let key = DraftKey::Chat(chat);
        let draft = |text: &str| Draft {
            text: text.into(),
            ..Default::default()
        };
        drafts::put(c, &key, draft("🐱"));
        let target = {
            let key = key.clone();
            Memo::new(move |_| Some(key.clone()))
        };
        let bar = SuggestBar::build(c, target);
        assert!(bar.is_shown());
        bar.hide();
        assert!(!bar.is_shown());
        drafts::put(c, &key, draft("🐶"));
        assert!(!bar.is_shown());
        // What the effect does once the field holds something else.
        bar.hidden.set(None);
        drafts::put(c, &key, draft("🐱"));
        assert!(bar.is_shown());
        c.settings.update(|s| s.sticker_suggestions = false);
        assert!(!bar.is_shown());
    }

    #[test]
    fn suggestions_need_one_emoji_without_send_options_or_unconfirmed_text() {
        let mut draft = Draft::default();
        for text in ["", "hi", "🐱🐱", "🐱 ", "hello 🐱"] {
            draft.text = text.into();
            assert_eq!(suggestion_glyph(&draft), None, "{text:?}");
        }
        for text in ["🐱", "👩🏽‍💻"] {
            draft.text = text.into();
            assert_eq!(suggestion_glyph(&draft).as_deref(), Some(text));
        }
        draft.options.silent = true;
        assert!(suggestion_glyph(&draft).is_none());
        draft.options.silent = false;
        draft.options.important = true;
        assert!(suggestion_glyph(&draft).is_none());
        draft.options.important = false;
        let send = TextSend {
            id: "one".into(),
            part: 0,
        };
        draft.schedule_retry = Some(send.clone());
        assert!(suggestion_glyph(&draft).is_none());
        draft.schedule_retry = None;
        draft.retry = Some(drafts::TextRetry {
            send,
            parts: [draft.text.clone()].into(),
            before: None,
        });
        assert!(suggestion_glyph(&draft).is_none());
    }
}
