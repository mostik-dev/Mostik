//! The chat pane: its header, the message list and pinned messages, and the feed with its call,
//! note and day lines.

use leptos::context::Provider;
use leptos::html;
use leptos::prelude::*;
use leptos::task::spawn_local;
use mostik_core::*;

use crate::i18n::{NotePart, tr};
use crate::icons::{I, Icon};
use crate::{ops, time};

use super::avatar::{Avatar, Mark, chat_face, display_title, kind_icon, status_badge};
use super::dates::JumpBar;
use super::menus::{open_menu_below_center, open_menu_below_end};
use super::message::{MessageRow, Outbox};
use super::state::{ChatTab, Ctx, CtxMenu, CtxTarget, DetailsTab, ListPlace, close_menus, ctx};

#[component]
pub(super) fn ChannelHeader() -> impl IntoView {
    let c = ctx();
    let info = Memo::new(move |_| {
        let id = c.current.get();
        c.snap.with(|s| {
            // Only what is shown: a new message (the chat's last time, its reads) or the peer's
            // presence would build it again, and the peer's avatar would blink.
            s.chat(&id).map(|ch| {
                (
                    super::avatar::steady_chat(ch),
                    display_title(s, ch),
                    chat_face(s, ch).as_ref().map(super::avatar::face),
                )
            })
        })
    });
    view! {
        <header class="ch-header">
            <div class="ch-title-row">
                <div class="ch-title">
                    {move || info.get().map(|(ch, title, face)| match face {
                        // In a direct chat the name opens the peer's profile, as in Slack.
                        Some(u) => {
                            let id = u.id.clone();
                            let status = status_badge(&u);
                            view! {
                                <button class="ch-person" on:click=move |_| ops::open_profile(c, id.clone())>
                                    <span class="ch-face"><Avatar user=u size=24 presence=true/></span>
                                    <span>{title}</span>
                                    {status}
                                </button>
                            }
                            .into_any()
                        }
                        None if matches!(ch.kind, ChatKind::Group { .. }) => view! {
                            <button class="ch-person" title=tr().about_channel on:click=move |_| c.details.set(Some(DetailsTab::About))>
                                <span class="ch-kind">{kind_icon(&Mark::of(&ch), 18)}</span><span>{title}</span><Icon icon=I::ChevronDown size=14/>
                            </button>
                        }
                        .into_any(),
                        None => view! { <span class="ch-kind">{kind_icon(&Mark::of(&ch), 18)}</span><span>{title}</span> }.into_any(),
                    })}
                </div>
                <div class="ch-actions">
                    {move || info.get().filter(|(ch, _, _)| !matches!(ch.kind, ChatKind::Direct { .. } | ChatKind::Notes)).map(|(ch, _, _)| view! {
                        <button class="ch-members" title=tr().members on:click=move |_| c.details.set(Some(DetailsTab::Members))>
                            <Icon icon=I::Users size=15/>
                            <span>{ch.member_count}</span>
                        </button>
                    })}
                    {move || {
                        // There is no one to call in the chat with oneself.
                        if info.with(|i| i.as_ref().is_some_and(|(ch, _, _)| matches!(ch.kind, ChatKind::Notes))) {
                            return None;
                        }
                        // A call going on in the chat turns the button into "Join", as in Slack,
                        // unless the user is already in it.
                        let current = c.current.get();
                        let joined = c.call.with(|k| k.as_ref().is_some_and(|k| k.chat_id.as_ref() == Some(&current)));
                        let live = !joined && c.active_calls.with(|a| a.contains_key(&current));
                        let title = match (live, in_call(c, &current)) {
                            (true, Some(n)) => format!("{} · {}", tr().call_live_hint, tr().in_call(n)),
                            (true, None) => tr().call_live_hint.to_owned(),
                            _ => tr().call_hint.to_owned(),
                        };
                        Some(view! {
                            <button class="huddle-btn" class:live=live class:active=joined
                                title=title
                                on:click=move |_| ops::start_call(c, c.current.get_untracked())>
                                {if live {
                                    view! { <Icon icon=I::Headphones size=20/> }.into_any()
                                } else {
                                    view! { <Icon icon=I::Video size=20/> }.into_any()
                                }}
                                <span>{if live { tr().call_join } else { tr().call }}</span>
                            </button>
                        })
                    }}
                    // "⋮" with the channel's menu, as in Slack. A second click closes it.
                    {move || info.get().filter(|(ch, _, _)| !matches!(ch.kind, ChatKind::Direct { .. } | ChatKind::Notes)).map(|(ch, _, _)| {
                        let open = move || c.ctx_menu.with(|m| matches!(m, Some(CtxMenu { target: CtxTarget::ChatHeader(_), .. })));
                        view! {
                            <button class="icon-btn ch-more" class:open=open title=tr().more
                                on:mousedown=|e| e.stop_propagation()
                                on:click=move |e| {
                                    if open() {
                                        close_menus(c);
                                    } else {
                                        open_menu_below_end(c, &e, CtxTarget::ChatHeader(ch.id.clone()));
                                    }
                                }>
                                <Icon icon=I::Kebab size=20/>
                            </button>
                        }
                    })}
                </div>
            </div>
            <nav class="ch-tabs">
                <button class="tab" class:active=move || c.chat_tab.get() == ChatTab::Messages on:click=move |_| c.chat_tab.set(ChatTab::Messages)>
                    <Icon icon=I::Chat size=14/><span>{tr().tab_messages}</span>
                </button>
                <button class="tab" class:active=move || c.chat_tab.get() == ChatTab::Files on:click=move |_| c.chat_tab.set(ChatTab::Files)>
                    <Icon icon=I::Files size=14/><span>{tr().tab_files}</span>
                </button>
                // Like the "Pins" tab in Slack: only if the chat has a pinned message.
                {move || info.get().and_then(|(ch, _, _)| ch.pinned).map(|_| view! {
                    <button class="tab" class:active=move || c.chat_tab.get() == ChatTab::Pins on:click=move |_| c.chat_tab.set(ChatTab::Pins)>
                        <Icon icon=I::Pin size=14/><span>{tr().tab_pins}</span>
                    </button>
                })}
            </nav>
        </header>
    }
}

/// The "X is typing…" line for a chat.
pub(super) fn typing_line(c: Ctx, chat: &ChatId) -> Option<String> {
    tr().typing(&typers(c, chat))
}

/// Names of the people typing in a chat now.
pub(super) fn typers(c: Ctx, chat: &ChatId) -> Vec<String> {
    let now = c.now.get();
    c.typing.with(|t| {
        if !t.iter().any(|(ch, _, until)| ch == chat && *until > now) {
            return vec![];
        }
        c.snap.with(|s| {
            t.iter()
                .filter(|(ch, _, until)| ch == chat && *until > now)
                .map(|(_, u, _)| {
                    s.user(u)
                        .map_or_else(|| tr().someone.to_owned(), |u| u.display_name.clone())
                })
                .collect()
        })
    })
}

/// Where the user left a chat: the message at the top of the view, how far below the list's top
/// it was, and the newest message then.
type Place = (Timestamp, f64, Option<Timestamp>);

thread_local! {
    /// Where the user left each chat in this session ([`Place`]); a chat left at its bottom has
    /// none.
    static PLACES: std::cell::RefCell<std::collections::HashMap<ChatId, Place>> = Default::default();
}

#[component]
pub(super) fn MessageList() -> impl IntoView {
    let c = ctx();
    let list_ref = NodeRef::<html::Div>::new();
    // A date jumped to shows its stretch of history alone (see `ops::jump_to_date`): the latest
    // messages, loaded or pushed meanwhile, wait below it.
    let stretch_to = Memo::new(move |_| {
        let id = c.current.get();
        c.detached.with(|d| d.as_ref().filter(|d| d.chat == id).map(|d| d.to))
    });
    let stretch = Memo::new(move |_| stretch_to.with(Option::is_some));
    let messages = Memo::new(move |_| {
        let id = c.current.get();
        let to = stretch_to.get();
        c.snap.with(|s| {
            let mut list = s.channel_messages(&id);
            if let Some(to) = to {
                list.retain(|m| m.ts <= to);
            }
            list
        })
    });
    // Scrolling: at the bottom while the user is there, so that new messages show; otherwise the
    // message at the top of the view stays in place as the list changes. WebKitGTK has no scroll
    // anchoring, and a scroll position alone does not survive a change: older pages come above the
    // view, new messages and the rest of a fresh page below, and the user goes on scrolling while a
    // page loads.
    let stick = RwSignal::new(true);
    // The message at the top of the view and how far below the list's top edge it starts.
    let keep = StoredValue::new(None::<(Timestamp, f64)>);
    // The list has changed and `restore` has not run yet: the scroll events till then are the
    // user's, over a list that moved under them.
    let restoring = StoredValue::new(false);
    // The last scroll position, to tell the user scrolling up from the list moving by itself.
    let last_top = StoredValue::new(None::<i32>);
    // Whether the list followed its bottom when a jump to a message began; forgotten once it moves.
    let before_jump = StoredValue::new(None::<bool>);
    // Another chat opens where the user left it in this session, as in Slack: at the message that
    // was at the top of the view, if the list still has it; else, or if they were at the bottom,
    // at the bottom.
    Effect::new(move |prev: Option<ChatId>| {
        let id = c.current.get();
        if prev.as_ref() != Some(&id) {
            // Not over a jump to a message or a date in it, nor with its history to load again
            // (the place would go with the old pages), nor with messages that came since (they
            // would be read below the view): then at the bottom.
            let jumping = c
                .highlight
                .with_untracked(|h| h.as_ref().is_some_and(|(ch, _)| *ch == id))
                || c.place.with_untracked(|p| p.as_ref().is_some_and(|(ch, _)| *ch == id));
            let newest = messages.with_untracked(|list| list.last().map(|m| m.ts));
            let saved = PLACES.with_borrow(|p| p.get(&id).copied());
            let place = saved
                .filter(|_| !jumping && (!c.live || ops::history_loaded(&id)))
                .filter(|&(ts, _, last)| {
                    newest == last && messages.with_untracked(|list| list.iter().any(|m| m.ts == ts))
                })
                .map(|(ts, offset, _)| (ts, offset));
            // A place given up is not taken up again later.
            // Not over a date: its list ends elsewhere, and the place comes back once it closes.
            if saved.is_some() && place.is_none() && !stretch.get_untracked() {
                PLACES.with_borrow_mut(|p| p.remove(&id));
            }
            stick.set(place.is_none());
            keep.set_value(place);
            last_top.set_value(None);
        }
        id
    });
    // Messages that come while the chat is open have not come since the user left it: its place
    // keeps the newest one seen here.
    Effect::new(move |prev: Option<ChatId>| {
        let id = c.current.get();
        let newest = messages.with(|list| list.last().map(|m| m.ts));
        if prev.as_ref() == Some(&id) && !stretch.get_untracked() {
            PLACES.with_borrow_mut(|p| {
                if let Some(place) = p.get_mut(&id) {
                    place.2 = newest;
                }
            });
        }
        id
    });
    // The list may be gone by the time it runs (another view opened).
    let restore = move || {
        restoring.try_set_value(false);
        let Some(el) = list_ref.try_get_untracked().flatten() else {
            return;
        };
        // A hidden list (the thread pane over the whole window) has no place: it gets one as it
        // shows again (see the resize observer).
        if el.client_height() == 0 {
            return;
        }
        let top = el.scroll_top();
        // A scroll whose event has not come yet (a wheel step just now) is the user's: the kept
        // message has moved by it in the view, and that is not to be undone. A step up lets go of
        // the bottom, as in `on_scroll`.
        let unseen = last_top.try_get_value().flatten().map_or(0, |last| top - last);
        let target = if stick.try_get_untracked() == Some(true) && unseen >= 0 {
            el.scroll_height() - el.client_height()
        } else if let Some((ts, offset)) = keep.try_get_value().flatten()
            && let Some(now) = row_offset(&el, ts)
        {
            top + (now - (offset - f64::from(unseen))).round() as i32
        } else {
            top
        };
        if target != top {
            el.set_scroll_top(target);
        }
        // This scroll is not the user's: its event, or the next change before it, must not take
        // it for theirs.
        last_top.try_set_value(Some(el.scroll_top()));
        // A list going by where it is, with no message kept yet (just opened, or after a jump that
        // did not scroll it), keeps the one at the top now: an older page coming above would leave
        // it at the top, to ask for the next one, down to the start of the chat.
        if stick.try_get_untracked() == Some(false) && keep.try_get_value() == Some(None) {
            keep.try_set_value(top_row(&el));
        }
    };
    // A message the user has just sent takes the list to the bottom, wherever it was scrolled,
    // as in Slack: otherwise it would land below the view. Not a newer page of a stretch of
    // history, nor the latest messages it joins, that end with one of the user's own: the list
    // would jump from where it is read to their end.
    Effect::new(move |seen: Option<(Option<Timestamp>, bool)>| {
        let me = c.snap.with_untracked(|s| s.me.clone());
        let detached = stretch.get();
        let last = messages.with(|list| list.last().map(|m| (m.ts, m.author == me)));
        let newest = last.map(|(ts, _)| ts);
        if let (Some((Some(before), false)), false, Some((ts, true))) = (seen, detached, last)
            && ts > before
        {
            stick.set(true);
        }
        (newest, detached)
    });
    // A message with files the user has just sent shows at the end at once: it takes the list to
    // the bottom too, and the list keeps its place while it changes.
    let outgoing = Memo::new(move |_| {
        let id = c.current.get();
        c.outbox.with(|o| {
            o.iter()
                .filter(|m| m.chat == id && m.thread.is_none())
                .map(|m| (m.id.clone(), m.failed.is_some()))
                .collect::<Vec<_>>()
        })
    });
    Effect::new(move |seen: Option<Vec<(String, bool)>>| {
        let now = outgoing.get();
        if let Some(seen) = seen
            && now.iter().any(|(id, _)| !seen.iter().any(|(s, _)| s == id))
        {
            stick.set(true);
        }
        now
    });
    Effect::new(move |_| {
        messages.track();
        outgoing.track();
        // When the loading stops, an older page has come or the start of the chat shows above.
        c.loading_older.track();
        restoring.set_value(true);
        request_animation_frame(restore);
    });
    // Below a stretch of history are not the latest messages: the list never follows its bottom.
    Effect::new(move |_| {
        if stretch.get() {
            stick.set(false);
        }
    });
    // A place asked for (a date jumped to, the latest messages): once the list has it, it goes
    // there, and keeps the message there as the list changes.
    let place_day = move |ts: Timestamp| {
        fn go(
            list_ref: NodeRef<html::Div>,
            ts: Timestamp,
            tries: u32,
            done: impl Fn(&web_sys::Element, Timestamp) + Copy + 'static,
        ) {
            let Some(el) = list_ref.try_get_untracked().flatten() else {
                return;
            };
            // The message itself, once the list shows it; a list that does not (a line the feed
            // leaves out) goes to the first one after it.
            if row_offset(&el, ts).is_some() {
                done(&el, ts);
            } else if tries < 30 {
                request_animation_frame(move || go(list_ref, ts, tries + 1, done));
            } else if let Some(row_ts) = first_row_from(&el, ts) {
                done(&el, row_ts);
            }
        }
        let done = move |el: &web_sys::Element, row_ts: Timestamp| {
            let Ok(Some(row)) = el.query_selector(&format!(".msg[data-ts=\"{row_ts}\"]")) else {
                return;
            };
            // Its day starts at the top of the view, with the day pill over it.
            let group = row.closest(".day-group").ok().flatten().unwrap_or_else(|| row.clone());
            let shift = group.get_bounding_client_rect().top() - el.get_bounding_client_rect().top();
            el.set_scroll_top(el.scroll_top() + shift.round() as i32);
            last_top.try_set_value(Some(el.scroll_top()));
            keep.try_set_value(row_offset(el, row_ts).map(|offset| (row_ts, offset)));
        };
        request_animation_frame(move || go(list_ref, ts, 0, done));
    };
    Effect::new(move |_| {
        let Some((chat, place)) = c.place.get() else { return };
        if chat != c.current.get_untracked() {
            return;
        }
        c.place.set(None);
        match place {
            ListPlace::Bottom => {
                stick.set(true);
                restoring.set_value(true);
                // The list has just changed whole: no scroll since is the user's.
                request_animation_frame(move || {
                    if let Some(el) = list_ref.try_get_untracked().flatten() {
                        last_top.try_set_value(Some(el.scroll_top()));
                    }
                    restore();
                });
            }
            ListPlace::Top => {
                stick.set(false);
                request_animation_frame(move || {
                    let Some(el) = list_ref.try_get_untracked().flatten() else {
                        return;
                    };
                    el.set_scroll_top(0);
                    last_top.try_set_value(Some(el.scroll_top()));
                    keep.try_set_value(top_row(&el));
                });
            }
            ListPlace::Day(ts) => {
                stick.set(false);
                place_day(ts);
            }
        }
    });
    // A message highlighted in this chat holds the list where it is; one in another chat does not.
    // Once the highlight goes, a list that followed its bottom before and has not moved since
    // follows it again, down to what came meanwhile: the jump may not have scrolled it at all (the
    // message already in view, as the latest one from a notification), and with no scroll event
    // nothing set it back, so new messages came in below the view. A list moved meanwhile goes by
    // where it is; a hidden one (the thread pane over the whole window) is left as it was.
    // Only a message the list shows holds it: not a reply in a thread, nor the parent of the thread
    // open (a draft of its reply), which the thread pane shows.
    let holds_here = Memo::new(move |_| {
        let id = c.current.get();
        let open = c.thread.get();
        c.highlight.with(|h| match h {
            Some((chat, ts)) if *chat == id && open != Some(*ts) => {
                messages.with(|list| list.iter().any(|m| m.ts == *ts))
            }
            _ => false,
        })
    });
    Effect::new(move |held: Option<(ChatId, bool)>| {
        let id = c.current.get();
        c.highlight.track();
        let holds = holds_here.get();
        let was = held.as_ref().is_some_and(|(chat, held)| *chat == id && *held);
        if holds && !was {
            // A list not placed yet (built anew for the jump), or hidden, has not followed anything:
            // it goes by where it is once the highlight goes.
            let placed =
                last_top.get_value().is_some() && list_ref.get_untracked().is_some_and(|el| el.client_height() > 0);
            before_jump.set_value(placed.then(|| stick.get_untracked()));
            stick.set(false);
        } else if holds {
            stick.set(false);
        } else if was {
            let before = before_jump.try_update_value(Option::take).flatten();
            request_animation_frame(move || {
                let Some(el) = list_ref.try_get_untracked().flatten() else {
                    return;
                };
                if stretch.try_get_untracked() != Some(false) {
                    return;
                }
                // Hidden, it goes to the bottom as it shows again.
                if el.client_height() == 0 {
                    if before == Some(true) {
                        stick.try_set(true);
                    }
                    return;
                }
                let below = el.scroll_height() - el.scroll_top() - el.client_height();
                if before.unwrap_or(below < 2) {
                    stick.try_set(true);
                    restore();
                }
            });
        }
        (id, holds)
    });
    // Older pages are asked again after a failure only while the user is in the chat: leaving it
    // (for another chat, or for a view without the list) stops that. Opening a chat builds the list
    // anew, so the chat it shows is kept here: by its cleanup `current` is already the next one.
    let shown = std::sync::Arc::new(std::sync::Mutex::new(None::<ChatId>));
    Effect::new({
        let shown = shown.clone();
        move |_| {
            let id = c.current.get();
            let prev = shown.lock().ok().and_then(|mut s| s.replace(id.clone()));
            if let Some(prev) = prev.filter(|p| *p != id) {
                ops::stop_older(c, &prev);
            }
        }
    });
    on_cleanup(move || {
        if let Some(id) = shown.lock().ok().and_then(|mut s| s.take()) {
            ops::stop_older(c, &id);
        }
    });
    // A short page may not fill the list, and then there is no scrolling to load older messages:
    // load them until the list scrolls or the history ends. Likewise when a page has added next to
    // nothing above (its records deleted, as often in a long channel) and the list still sits at
    // its top: a wheel turned up there moves nothing and sends no scroll event, and the loading
    // stopped for good. Checked after every change of the list and of the loading, once laid out
    // (after `restore`, which runs in an earlier frame callback), however the chat was opened.
    // A stretch of history goes on below the same way: newer pages load while it is short or sits
    // at its bottom.
    Effect::new(move |_| {
        let id = c.current.get();
        messages.track();
        let older = !(c.loading_older.with(|l| l.contains(&id)) || c.exhausted.with(|e| e.contains(&id)));
        let newer = stretch.get() && !c.loading_newer.get() && c.jumping.with(Option::is_none);
        // Before the latest page comes, the list has nothing to go on from.
        if !(older || newer) || !c.live || !ops::history_loaded(&id) {
            return;
        }
        request_animation_frame(move || {
            let Some(el) = list_ref.try_get_untracked().flatten() else {
                return;
            };
            // A hidden list (the thread pane over the whole window) has no height to fill.
            if c.current.get_untracked() != id || el.client_height() == 0 {
                return;
            }
            let short = el.scroll_height() <= el.client_height();
            let at_top = el.scroll_top() < NEAR_TOP && stick.try_get_untracked() == Some(false);
            if older && (short || at_top) {
                ops::load_older(c);
            }
            let at_bottom = el.scroll_height() - el.scroll_top() - el.client_height() < NEAR_TOP;
            if newer && (short || at_bottom) {
                ops::load_newer(c);
            }
        });
    });
    // Pictures and videos get their height only once loaded: keep the view in place then too, if
    // the loaded one is above the message kept in place (one below it moves nothing in the view).
    // `load` does not bubble, so it is caught on the way down.
    Effect::new(move |attached: Option<bool>| {
        if attached == Some(true) {
            return true;
        }
        let Some(el) = list_ref.get() else { return false };
        let on_load = wasm_bindgen::closure::Closure::<dyn Fn(web_sys::Event)>::new(move |e: web_sys::Event| {
            let Some(list) = list_ref.try_get_untracked().flatten() else {
                return;
            };
            let kept = keep.try_get_value().flatten();
            let above = match (
                kept,
                e.target()
                    .and_then(|t| wasm_bindgen::JsCast::dyn_into::<web_sys::Element>(t).ok()),
            ) {
                (Some((ts, _)), Some(media)) => row_offset(&list, ts).is_none_or(|row| {
                    media.get_bounding_client_rect().top() - list.get_bounding_client_rect().top() < row
                }),
                _ => true,
            };
            if stick.try_get_untracked() == Some(true) || above {
                restore();
            }
        });
        for event in ["load", "loadedmetadata"] {
            let _ = el.add_event_listener_with_callback_and_bool(
                event,
                wasm_bindgen::JsCast::unchecked_ref(on_load.as_ref()),
                true,
            );
        }
        // Lives as long as the element; the signals are checked with `try_` after unmount.
        on_load.forget();
        true
    });
    // The list gets shorter or taller without changing (the "No connection" banner above it, the
    // composer below it growing, the window resized): its bottom edge stays where it was, the
    // space comes off or goes to the top, as in Slack. Otherwise the messages move down by the
    // banner and the last ones go under the composer.
    let height = StoredValue::new(None::<i32>);
    // The list has been hidden since its last height (see `restore`).
    let hidden = StoredValue::new(false);
    // Where the resize observer has put the list: the scroll event of that is not the user's
    // either and must not make the list follow the bottom.
    let placed = StoredValue::new(None::<i32>);
    let observer = std::rc::Rc::new(std::cell::RefCell::new(None::<web_sys::ResizeObserver>));
    on_cleanup({
        let observer = leptos::__reexports::send_wrapper::SendWrapper::new(observer.clone());
        move || {
            if let Some(o) = observer.take().borrow_mut().take() {
                o.disconnect();
            }
        }
    });
    let observer = leptos::__reexports::send_wrapper::SendWrapper::new(observer);
    Effect::new(move |attached: Option<bool>| {
        if attached == Some(true) {
            return true;
        }
        let Some(el) = list_ref.get() else { return false };
        let on_resize = wasm_bindgen::closure::Closure::<dyn Fn(js_sys::Array)>::new(move |_: js_sys::Array| {
            let Some(list) = list_ref.try_get_untracked().flatten() else {
                return;
            };
            let now = list.client_height();
            // A hidden list (a thread pane over the whole window) neither moves nor loads.
            if now == 0 {
                hidden.try_set_value(true);
                return;
            }
            let Some(before) = height.try_get_value() else { return };
            height.try_set_value(Some(now));
            // Shown again, or for the first time: it goes where it would have gone meanwhile, and
            // loads what it did not while hidden, as the effect that fills it would: older messages
            // when short or at its top, newer ones of a stretch of history when short or at its
            // bottom.
            if hidden.try_update_value(std::mem::take) == Some(true) || before.is_none() {
                // Nobody scrolled the hidden list: where the browser puts it now (cut to a shorter
                // list) is not a scroll of the user's.
                last_top.try_set_value(Some(list.scroll_top()));
                restore();
                if ops::history_loaded(&c.current.get_untracked()) {
                    let short = list.scroll_height() <= list.client_height();
                    let at_top = list.scroll_top() < NEAR_TOP && stick.try_get_untracked() == Some(false);
                    if short || at_top {
                        ops::load_older(c);
                    }
                    let at_bottom = list.scroll_height() - list.scroll_top() - list.client_height() < NEAR_TOP;
                    if stretch.try_get_untracked() == Some(true) && (short || at_bottom) {
                        ops::load_newer(c);
                    }
                }
                return;
            }
            let delta = before.unwrap_or(now) - now;
            if delta == 0 {
                return;
            }
            let top = list.scroll_top();
            // A taller list at the bottom has already been pulled up by the browser: it stays at
            // the bottom. Elsewhere the shift goes from where the list was before, which the
            // browser may have changed already too.
            let target = if stick.try_get_untracked() == Some(true) {
                list.scroll_height() - list.client_height()
            } else {
                last_top.try_get_value().flatten().unwrap_or(top) + delta
            };
            if target != top {
                list.set_scroll_top(target);
                placed.try_set_value(Some(list.scroll_top()));
            }
            let moved = list.scroll_top() - top;
            // This scroll is not the user's, as in `restore`, and its event may come after the
            // list changes (an older page asked for below): the kept message is taken now. Before
            // `restore` it has moved in the view by this scroll.
            last_top.try_set_value(Some(list.scroll_top()));
            if restoring.try_get_value() == Some(true) {
                if let Some(Some((ts, offset))) = keep.try_get_value() {
                    keep.try_set_value(Some((ts, offset - f64::from(moved))));
                }
            } else {
                keep.try_set_value(top_row(&list));
            }
            // Taken up to the top, or no longer filled, the list loads older messages, as when the
            // user scrolls there: its scroll event does not count as the user's.
            let id = c.current.get_untracked();
            let short = list.scroll_height() <= list.client_height();
            if ops::history_loaded(&id) && (short || (moved < 0 && list.scroll_top() < NEAR_TOP)) {
                ops::load_older(c);
            }
        });
        if let Ok(o) = web_sys::ResizeObserver::new(wasm_bindgen::JsCast::unchecked_ref(on_resize.as_ref())) {
            o.observe(&el);
            *observer.borrow_mut() = Some(o);
        }
        // Lives as long as the element; the signals are checked with `try_` after unmount.
        on_resize.forget();
        true
    });
    let on_scroll = move |_| {
        let Some(el) = list_ref.get_untracked() else { return };
        // The browser has moved a list that changed its height, before the resize observer ran:
        // the observer puts it in place from where it was.
        if height.get_value().is_some_and(|h| h != el.client_height()) {
            return;
        }
        let top = el.scroll_top();
        let last = last_top.get_value();
        last_top.set_value(Some(top));
        let up = last.is_some_and(|last| top < last);
        let down = last.is_some_and(|last| top > last);
        // Near the bottom the list follows new messages. A step up lets go of it at once: in a
        // short chat the top is near the bottom too, and the list must not snap back down as an
        // older page comes. Right at the bottom it holds on, as when the last message goes away.
        // The bottom of a stretch of history is not where new messages come.
        let below = el.scroll_height() - top - el.client_height();
        before_jump.set_value(None);
        if placed.get_value() != Some(top) {
            stick.set(!stretch.get_untracked() && (below < 2 || (!up && below < 120)));
        }
        placed.set_value(None);
        if restoring.get_value() {
            // Before `restore` the kept message moves in the view only as far as the user scrolls.
            if let (Some(last), Some((ts, offset))) = (last, keep.get_value()) {
                keep.set_value(Some((ts, offset - f64::from(top - last))));
            }
            return;
        }
        keep.set_value(top_row(&el));
        // Where the user is in this chat, for coming back to it; not in a stretch of history,
        // which closes when they leave.
        if !stretch.get_untracked() {
            let id = c.current.get_untracked();
            let newest = messages.with_untracked(|list| list.last().map(|m| m.ts));
            let place = (!stick.get_untracked())
                .then(|| keep.get_value())
                .flatten()
                .map(|(ts, offset)| (ts, offset, newest));
            PLACES.with_borrow_mut(|p| match place {
                Some(place) => p.insert(id, place),
                None => p.remove(&id),
            });
        }
        // Older messages load as the user scrolls up near the top. Not when the list moves by itself:
        // another chat is shorter or it goes to the bottom. Newer ones of a stretch of history, as
        // the user scrolls down near its bottom.
        if up && top < NEAR_TOP {
            ops::load_older(c);
        }
        if down && below < NEAR_TOP && stretch.get_untracked() {
            ops::load_newer(c);
        }
    };
    view! {
        <div class="feed-wrap">
            <div class="messages chat-feed" class:detached=stretch node_ref=list_ref on:scroll=on_scroll>
                {move || {
                    let id = c.current.get();
                    let done = !c.live || c.exhausted.with(|e| e.contains(&id));
                    if done {
                        view! { <ChannelIntro/> }.into_any()
                    } else if c.loading_older.with(|l| l.contains(&id)) {
                        view! { <div class="loading-older"><div class="spinner small"></div></div> }.into_any()
                    } else {
                        view! { <div class="loading-older"></div> }.into_any()
                    }
                }}
                <Feed messages=messages/>
                // A message being sent goes with the latest ones, not below a stretch of history.
                {move || if stretch.get() {
                    view! {
                        <div class="loading-older">
                            <Show when=move || c.loading_newer.get()><div class="spinner small"></div></Show>
                        </div>
                    }
                    .into_any()
                } else {
                    view! { <Outbox/> }.into_any()
                }}
            </div>
            <JumpBar stretch=stretch/>
        </div>
    }
}

/// How close to the top of the list, in pixels, older messages start loading.
const NEAR_TOP: i32 = 200;

/// The message at the top edge of the list's view and how far below the edge it starts (less than
/// zero: partly hidden above it).
fn top_row(list: &web_sys::Element) -> Option<(Timestamp, f64)> {
    let rows = list.query_selector_all(".msg[data-ts]").ok()?;
    let edge = list.get_bounding_client_rect().top();
    let row = |i| {
        rows.item(i)
            .and_then(|n| wasm_bindgen::JsCast::dyn_into::<web_sys::Element>(n).ok())
    };
    // The rows go down the list in order: the first one whose bottom is below the edge.
    let (mut lo, mut hi) = (0, rows.length());
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if row(mid)?.get_bounding_client_rect().bottom() <= edge {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    let el = row(lo)?;
    let ts = el.get_attribute("data-ts")?.parse().ok()?;
    Some((ts, el.get_bounding_client_rect().top() - edge))
}

/// The time of the first message of the list from time `ts` on.
fn first_row_from(list: &web_sys::Element, ts: Timestamp) -> Option<Timestamp> {
    let rows = list.query_selector_all(".msg[data-ts]").ok()?;
    let row_ts = |i| -> Option<Timestamp> {
        rows.item(i)
            .and_then(|n| wasm_bindgen::JsCast::dyn_into::<web_sys::Element>(n).ok())?
            .get_attribute("data-ts")?
            .parse()
            .ok()
    };
    // The rows go down the list in time order.
    let (mut lo, mut hi) = (0, rows.length());
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if row_ts(mid)? < ts {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    row_ts(lo)
}

/// How far below the top edge of the list's view the message `ts` starts.
fn row_offset(list: &web_sys::Element, ts: Timestamp) -> Option<f64> {
    let row = list.query_selector(&format!(".msg[data-ts=\"{ts}\"]")).ok()??;
    Some(row.get_bounding_client_rect().top() - list.get_bounding_client_rect().top())
}

#[component]
pub(super) fn PinsView() -> impl IntoView {
    let c = ctx();
    let data = Memo::new(move |_| {
        let id = c.current.get();
        c.snap.with(|s| {
            let ts = s.chat(&id)?.pinned?;
            Some((
                id.clone(),
                ts,
                s.messages.iter().find(|m| m.chat_id == id && m.ts == ts).cloned(),
            ))
        })
    });
    // A message the loaded history does not have is asked for alone: one record, the latest before
    // one past its time. It shows here and does not go into the feed, so an old pinned message
    // loads no history. One that is not there (deleted: any member of a group can do that) shows
    // as no pinned message. The tab is not set again: every `set` notifies, this view would be
    // built anew and ask again, for ever. A failed request leaves the asking to "Retry" or to the
    // connection coming back.
    let fetched = RwSignal::new(None::<(ChatId, Timestamp, Option<Message>)>);
    let failed = RwSignal::new(None::<(ChatId, Timestamp)>);
    let looking = StoredValue::new(None::<(ChatId, Timestamp)>);
    let retry = Trigger::new();
    // Asked for again after a reconnection, and when a push changes it (an edit, its reactions or
    // its thread, its deletion: see `older_changed`): one request each time.
    // A change that comes while the message is being asked for may not be in the answer: then it
    // is asked for once more when the answer comes.
    let changed_meanwhile = StoredValue::new(false);
    let ask_again = move || {
        fetched.try_set(None);
        retry.notify();
    };
    Effect::new(move |was_online: Option<bool>| {
        let online = c.online.get();
        if was_online == Some(false) && online {
            ask_again();
        }
        online
    });
    Effect::new(move |_| {
        let Some(pushed) = c.older_changed.get() else { return };
        if looking.get_value().is_some_and(|k| k == pushed) {
            changed_meanwhile.set_value(true);
        } else if fetched.with_untracked(|f| f.as_ref().is_some_and(|(i, t, _)| (i, *t) == (&pushed.0, pushed.1))) {
            ask_again();
        }
    });
    let fetched_for = move |id: &ChatId, ts: Timestamp| {
        fetched.with(|f| {
            f.as_ref()
                .filter(|(i, t, _)| i == id && *t == ts)
                .map(|(_, _, m)| m.clone())
        })
    };
    Effect::new(move |_| {
        retry.track();
        let Some((id, ts, None)) = data.get() else {
            // Loaded with the history now (or no pin): the copy asked for alone is not used, and
            // must not come back once the loaded one goes.
            if fetched.with_untracked(Option::is_some) {
                fetched.set(None);
            }
            return;
        };
        if !c.online.get() || fetched.with_untracked(|f| f.as_ref().is_some_and(|(i, t, _)| *i == id && *t == ts)) {
            return;
        }
        let key = Some((id.clone(), ts));
        if looking.get_value() == key {
            return;
        }
        looking.set_value(key.clone());
        changed_meanwhile.set_value(false);
        failed.set(None);
        spawn_local(async move {
            let result = ops::pinned_message(c, &id, ts).await;
            // The view is gone, or it asks for another message now.
            if looking.try_get_value().flatten() != key {
                return;
            }
            looking.try_set_value(None);
            match result {
                Ok(found) => {
                    fetched.try_set(Some((id, ts, found)));
                    if changed_meanwhile.try_get_value() == Some(true) {
                        ask_again();
                    }
                }
                Err(_) => {
                    failed.try_set(Some((id, ts)));
                }
            }
        });
    });
    // `detached`: a message asked for alone is only shown; "View in chat" loads it with its history.
    let card = move |id: ChatId, ts: Timestamp, m: Message, detached: bool| {
        view! {
            <div class="pin-card">
                <MessageRow msg=m grouped=false detached=detached/>
                <button class="link" on:click=move |_| { c.chat_tab.set(ChatTab::Messages); ops::jump_to_message(c, id.clone(), ts, None); }>{tr().view_in_chat}</button>
            </div>
        }
        .into_any()
    };
    let none = || view! { <div class="empty-state"><h3>{tr().no_pins}</h3></div> }.into_any();
    view! {
        <div class="messages pins-list">
            {move || match data.get() {
                None => none(),
                Some((id, ts, Some(m))) => card(id, ts, m, false),
                Some((id, ts, None)) => match fetched_for(&id, ts) {
                    Some(Some(m)) => card(id, ts, m, true),
                    Some(None) => none(),
                    None if failed.with(|f| f.as_ref().is_some_and(|f| *f == (id.clone(), ts))) => view! {
                        <div class="empty-state">
                            <h3>{tr().err_older}</h3>
                            <button class="btn small" on:click=move |_| retry.notify()>{tr().retry}</button>
                        </div>
                    }.into_any(),
                    None => view! { <div class="loading-older"><div class="spinner small"></div></div> }.into_any(),
                },
            }}
        </div>
    }
}

#[component]
fn ChannelIntro() -> impl IntoView {
    let c = ctx();
    let info = Memo::new(move |_| {
        let id = c.current.get();
        c.snap.with(|s| {
            // Only what is shown: a new message (the chat's last time, its reads) or the peer's
            // presence would build it again, and the peer's avatar would blink.
            s.chat(&id).map(|ch| {
                (
                    super::avatar::steady_chat(ch),
                    display_title(s, ch),
                    chat_face(s, ch).as_ref().map(super::avatar::face),
                )
            })
        })
    });
    move || {
        info.get().map(|(ch, title, face)| match (&ch.kind, face) {
            // Like "This is your space" in Slack.
            (ChatKind::Notes, Some(me)) => view! {
                <div class="intro notes">
                    {intro_face(c, me.clone(), tr().me_suffix(&me.display_name))}
                    <p>
                        <b>{tr().intro_notes_bold}</b>
                        {tr().intro_notes_text}
                    </p>
                </div>
            }
            .into_any(),
            (ChatKind::Direct { .. }, Some(peer)) => view! {
                <div class="intro notes">
                    {intro_face(c, peer.clone(), peer.display_name.clone())}
                    <p>{tr().intro_dm(&peer.display_name)}</p>
                </div>
            }
            .into_any(),
            _ => {
                let text = ch
                    .description
                    .clone()
                    .map(|d| tr().intro_channel_with(&d))
                    .unwrap_or_else(|| tr().intro_channel.to_owned());
                let head = view! { <span class="ch-kind">{kind_icon(&Mark::of(&ch), 26)}</span><span>{title}</span> };
                // The name of a group opens its details, as it does in the header.
                let title = if matches!(ch.kind, ChatKind::Group { .. }) {
                    view! {
                        <button class="intro-title person-link" title=tr().about_channel on:click=move |_| c.details.set(Some(DetailsTab::About))>{head}</button>
                    }
                    .into_any()
                } else {
                    view! { <div class="intro-title">{head}</div> }.into_any()
                };
                view! {
                    <div class="intro">
                        {title}
                        <p>{text}</p>
                    </div>
                }
                .into_any()
            }
        })
    }
}

/// The big avatar and name at the start of a direct chat or the notes: both open the profile.
fn intro_face(c: Ctx, user: User, name: String) -> impl IntoView {
    let (face_id, name_id) = (user.id.clone(), user.id.clone());
    view! {
        <div class="intro-face">
            <button class="face-btn" on:click=move |_| ops::open_profile(c, face_id.clone())>
                <Avatar user=user size=120/>
            </button>
            <button class="intro-name person-link" on:click=move |_| ops::open_profile(c, name_id.clone())>{name}</button>
        </div>
    }
}

/// What the lines of a feed share: the names that mentions show.
#[derive(Clone, Copy)]
struct FeedCtx {
    names: Memo<mostik_core::markup::MentionNames>,
}

/// Mention names for a message line: those of its feed; a line outside a feed (a pinned message,
/// the parent of a thread) follows the snapshot itself.
pub(super) fn feed_names(c: Ctx) -> Memo<mostik_core::markup::MentionNames> {
    use_context::<FeedCtx>()
        .map(|f| f.names)
        .unwrap_or_else(|| Memo::new(move |_| c.snap.with(Snapshot::mention_names)))
}

/// Calendar day of a feed: the chat, the day and the time of its first line.
type FeedDayKey = (ChatId, (u32, u32, u32), Timestamp);

/// A feed keyed by message. In a chat messages are grouped by day, and the day badge sticks only
/// within its group, the next day pushes it out, as in Slack; threads have no days. A line is
/// built once and follows its message: a new message, a reaction or an edit elsewhere keeps the
/// text selected, the open reaction picker with its search and the editor of a message.
#[component]
pub(super) fn Feed(messages: Memo<Vec<Message>>, #[prop(optional)] in_thread: bool) -> impl IntoView {
    let c = ctx();
    // For the lines only, through an owner of their own: what replaces the feed (a pinned message
    // shown in its place, the parent of the next thread) must not find it once it is disposed.
    let shared = FeedCtx {
        names: Memo::new(move |_| c.snap.with(Snapshot::mention_names)),
    };
    let days = Memo::new(move |_| messages.with(|list| feed::layout(list, time::day_key)));
    let line = move |key: (ChatId, Timestamp)| view! { <FeedRow days=days ts=key.1 in_thread=in_thread/> };
    let key_of = |l: &feed::FeedLine| (l.msg.chat_id.clone(), l.msg.ts);
    if in_thread {
        let keys = Memo::new(move |_| days.with(|d| d.iter().flat_map(|d| &d.lines).map(key_of).collect::<Vec<_>>()));
        return view! {
            <Provider value=shared>
                <For each=move || keys.get() key=|k| k.clone() children=line/>
            </Provider>
        }
        .into_any();
    }
    let day_keys = Memo::new(move |_| {
        days.with(|d| {
            d.iter()
                .map(|d| (d.lines[0].msg.chat_id.clone(), d.day, d.lines[0].msg.ts))
                .collect::<Vec<FeedDayKey>>()
        })
    });
    view! {
        <Provider value=shared>
            <For each=move || day_keys.get() key=|(chat, day, _)| (chat.clone(), *day) children=move |(chat, day, first)| {
                // The lines of this day of this chat: an outgoing chat's day must not take the new chat's lines.
                let keys = move || {
                    days.with(|d| {
                        d.iter()
                            .find(|x| x.day == day)
                            .map(|x| x.lines.iter().filter(|l| l.msg.chat_id == chat).map(key_of).collect::<Vec<_>>())
                            .unwrap_or_default()
                    })
                };
                view! {
                    <div class="day-group">
                        <DayDivider ts=first/>
                        <For each=keys key=|k| k.clone() children=line/>
                    </div>
                }
            }/>
        </Provider>
    }
    .into_any()
}

/// A line of a [`Feed`]: it finds its message in the layout after every change, and only the
/// parts of it that changed are built again.
#[component]
fn FeedRow(days: Memo<Vec<feed::FeedDay<(u32, u32, u32)>>>, ts: Timestamp, in_thread: bool) -> impl IntoView {
    let Some(first) = days.with_untracked(|d| feed::find_line(d, ts).cloned()) else {
        return ().into_any();
    };
    if first.msg.system.is_some() {
        return view! { <SystemRow msg=first.msg/> }.into_any();
    }
    // A call line is small and changes when the call ends: it is simply built again.
    if first.msg.call.is_some() {
        let line = Memo::new(move |_| days.with(|d| feed::find_line(d, ts).cloned()));
        return (move || {
            line.get()
                .map(|l| view! { <CallRow msg=l.msg end=l.call_end live=l.live_call/> })
        })
        .into_any();
    }
    // A line on its way out keeps its last message.
    let msg = Memo::new(move |prev: Option<&Message>| {
        days.with(|d| feed::find_line(d, ts).map(|l| l.msg.clone()))
            .or_else(|| prev.cloned())
            .unwrap_or_else(|| first.msg.clone())
    });
    let grouped = Memo::new(move |_| days.with(|d| feed::find_line(d, ts).is_some_and(|l| l.grouped)));
    view! { <MessageRow msg=msg grouped=grouped in_thread=in_thread/> }.into_any()
}

/// How many people are in the call going on in the chat, as Telemost last reported.
fn in_call(c: Ctx, chat: &ChatId) -> Option<u32> {
    c.meetings.with(|m| {
        m.get(chat)
            .filter(|m| !m.ended && m.participants > 0)
            .map(|m| m.participants)
    })
}

/// What a call line says, and whether it is a missed call. `anchor` is the note the line stands
/// for (the start, or a lone end), `end` the note of its end, if it ended.
pub(super) fn call_title(anchor: &CallNote, end: Option<&Message>, me: &UserId) -> (&'static str, bool) {
    let ended = end.and_then(|e| match &e.call {
        Some(CallNote::Ended { reason, .. }) => Some((*reason, &e.author)),
        _ => None,
    });
    match ended {
        None if matches!(anchor, CallNote::Ringing { .. }) => (tr().call_incoming, false),
        None => (tr().call_started, false),
        Some((Some(CallEndReason::Declined), _)) => (tr().call_declined, false),
        // The end note comes from the caller: their own call nobody answered, or one the user missed.
        Some((Some(r), author)) if r.unanswered() && author == me => (tr().call_no_answer, false),
        Some((Some(r), _)) if r.unanswered() => (tr().call_missed, true),
        Some((reason, _)) if reason.is_some() || matches!(anchor, CallNote::Ringing { .. }) => {
            (tr().call_direct, false)
        }
        Some(_) => (tr().call_done, false),
    }
}

/// A call in the feed, like Slack's huddle message: who started it and "Join" while it goes on;
/// once it ended, how it went (a missed or declined direct call) or how long it lasted.
#[component]
fn CallRow(msg: Message, end: Option<Message>, live: bool) -> impl IntoView {
    let c = ctx();
    let Some(anchor) = msg.call.clone() else {
        return ().into_any();
    };
    let me = c.snap.with_untracked(|s| s.me.clone());
    let (title, missed) = call_title(&anchor, end.as_ref(), &me);
    let direct = match (&anchor, end.as_ref().and_then(|e| e.call.as_ref())) {
        (CallNote::Ringing { .. }, _) => true,
        (_, Some(CallNote::Ended { reason, .. })) => reason.is_some(),
        _ => false,
    };
    let going = end.is_none();
    // A direct chat needs no name: it is the other person's call or the user's own.
    let who = (!direct && !matches!(anchor, CallNote::Ended { .. })).then(|| {
        let name = c
            .snap
            .with_untracked(|s| s.user(&msg.author).map(|u| u.display_name.clone()))
            .unwrap_or_else(|| tr().user.to_owned());
        let id = msg.author.clone();
        view! { <button class="msg-author" on:click=move |_| ops::open_profile(c, id.clone())>{name}</button> }
    });
    let unanswered = end
        .as_ref()
        .is_some_and(|e| matches!(&e.call, Some(CallNote::Ended { reason: Some(r), .. }) if r.unanswered()));
    let start = (!matches!(anchor, CallNote::Ended { .. })).then_some(msg.ts);
    let lasted = end
        .as_ref()
        .filter(|_| !unanswered)
        .and_then(|e| call_seconds(e, start))
        .map(|s| tr().call_lasted(s / 60));
    let chat = msg.chat_id.clone();
    // How many are in the call while it goes on, as Telemost last reported.
    let people = live.then(|| {
        let chat = chat.clone();
        view! {
            {move || in_call(c, &chat).map(|n| view! {
                <span class="call-note-sep">"·"</span><span class="call-note-meta">{tr().in_call(n)}</span>
            })}
        }
    });
    // The button stays while the call goes on: a later end note removes it.
    let join = live.then(|| {
        view! {
            {move || c.active_calls.with(|a| a.contains_key(&chat)).then(|| {
                let chat = chat.clone();
                view! {
                    <button class="btn small call-join" on:click=move |_| ops::start_call(c, chat.clone())>
                        <Icon icon=if direct { I::Phone } else { I::Headphones } size=14/><span>{tr().call_join}</span>
                    </button>
                }
            })}
        }
    });
    let icon = match (direct, missed || unanswered) {
        (true, true) => I::PhoneOff,
        (true, false) => I::Phone,
        _ => I::Headphones,
    };
    view! {
        <div class="msg call-note" class:ended=!going class:missed=missed data-ts=msg.ts.to_string()>
            <span class="call-note-icon"><span class="call-note-badge"><Icon icon=icon size=20/></span></span>
            <div class="call-note-body">
                <span class="call-note-title">{title}</span>
                {who.map(|w| view! { <span class="call-note-sep">"·"</span>{w} })}
                <span class="msg-time">{time::hm(msg.ts)}</span>
                {lasted.map(|l| view! { <span class="call-note-sep">"·"</span><span class="call-note-meta">{l}</span> })}
                {people}
            </div>
            {join}
        </div>
    }
    .into_any()
}

/// What a note about the chat says after the name of its author.
pub(super) fn chat_note_text(s: &Snapshot, m: &Message) -> Option<String> {
    let note = m.system.as_ref()?;
    Some(tr().chat_note(note, &m.author, |id| note_name(s, id)))
}

/// The name of a person a note about the chat adds or removes.
fn note_name(s: &Snapshot, id: &UserId) -> String {
    s.user(id)
        .filter(|u| u.has_name())
        .map_or_else(|| tr().someone.to_owned(), |u| u.display_name.clone())
}

/// A note about the chat, like Slack's "joined #channel": who did what, and when.
#[component]
fn SystemRow(msg: Message) -> impl IntoView {
    let c = ctx();
    let Some(note) = msg.system.clone() else {
        return ().into_any();
    };
    // The people it adds or removes are names to click, as its author is: each opens a profile.
    let (name, parts) = c.snap.with_untracked(|s| {
        let parts = tr()
            .chat_note_parts(&note, &msg.author)
            .into_iter()
            .map(|part| match part {
                NotePart::Text(text) => text.into_any(),
                NotePart::Person(id) => {
                    let name = note_name(s, &id);
                    view! { <button class="msg-author" on:click=move |_| ops::open_profile(c, id.clone())>{name}</button> }
                        .into_any()
                }
            })
            .collect::<Vec<_>>();
        (
            s.user(&msg.author)
                .map_or_else(|| tr().someone.to_owned(), |u| u.display_name.clone()),
            parts,
        )
    });
    let icon = match note {
        SystemNote::Created { .. } => I::Hash,
        SystemNote::Members { added, .. } if added.is_empty() => I::UserMinus,
        SystemNote::Left => I::UserMinus,
        SystemNote::Members { .. } | SystemNote::Joined => I::UserPlus,
    };
    let id = msg.author.clone();
    view! {
        <div class="msg call-note ended" data-ts=msg.ts.to_string()>
            <span class="call-note-icon"><span class="call-note-badge"><Icon icon=icon size=20/></span></span>
            <div class="call-note-body">
                <span class="chat-note-text">
                    <button class="msg-author" on:click=move |_| ops::open_profile(c, id.clone())>{name}</button>
                    " "{parts}
                </span>
                <span class="msg-time">{time::hm(msg.ts)}</span>
            </div>
        </div>
    }
    .into_any()
}

/// The line of a day in the feed. Its pill opens "Jump to…", as in Slack (see `dates.rs`).
#[component]
fn DayDivider(ts: Timestamp) -> impl IntoView {
    let c = ctx();
    let open = move || {
        c.ctx_menu
            .with(|m| matches!(m, Some(CtxMenu { target: CtxTarget::DayJump(t), .. }) if *t == ts))
    };
    view! {
        <div class="day-divider">
            <button class="day-pill" class:open=open title=tr().jump_date_title
                on:mousedown=|e| e.stop_propagation()
                on:click=move |e| {
                    if open() {
                        close_menus(c);
                    } else {
                        open_menu_below_center(c, &e, CtxTarget::DayJump(ts));
                    }
                }>
                <span>{time::day_label(ts)}</span>
                <Icon icon=I::ChevronDown size=14/>
            </button>
        </div>
    }
}
