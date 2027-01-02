//! The thread pane and the pages in place of a chat: direct messages, mentions, threads, drafts and
//! sent.

use std::collections::{HashMap, HashSet};

use leptos::ev;
use leptos::prelude::*;
use leptos::task::spawn_local;
use mostik_core::markup::Me;
use mostik_core::*;

use crate::i18n::tr;
use crate::icons::{I, Icon};
use crate::{bridge, ops, time};

use super::avatar::{Avatar, Mark, chat_face, display_title, kind_icon, place_title, status_badge};
use super::composer::Composer;
use super::drafts::{self, DraftKey};
use super::feed::{
    Feed, NEAR_TOP, calendar_label, call_title, chat_note_text, first_row_from, kept_in_view, messages_of, row_from,
    row_offset, top_row,
};
use super::fit_name::FitName;
use super::message::{MessageRow, Outbox, message_preview};
use super::state::{CtxMenu, CtxTarget, DraftsTab, ViewMode, ctx};
use super::text::render_text;
use super::unread::{NewBar, NewMessages};

/// What of the user's own is in the open thread: the thread and the sendings on their way from this
/// window, and whether they have failed.
type Mine = (Option<ops::Thread>, Vec<(String, bool)>);

#[component]
pub(super) fn ThreadPane() -> impl IntoView {
    let c = ctx();
    let open = Memo::new(move |_| Some((c.current.get(), c.thread.get()?)));
    let parent = Memo::new(move |_| {
        let (id, ts) = open.get()?;
        c.snap
            .with(|s| s.messages.iter().find(|m| m.chat_id == id && m.ts == ts).cloned())
    });
    let shown = Memo::new(move |_| parent.with(Option::is_some));
    let title = Memo::new(move |_| {
        let id = c.current.get();
        c.snap
            .with(|s| s.chat(&id).map(|ch| place_title(s, ch)).unwrap_or_default())
    });
    // Of the replies loaded, those with none missing in between (see `ops::ThreadPages`).
    let pages = Memo::new(move |_| {
        open.get()
            .and_then(|thread| c.thread_pages.with(|all| all.get(&thread).cloned()))
            .unwrap_or_default()
    });
    let replies = messages_of(c, move |s| {
        let mut list = open
            .get()
            .map(|(id, parent)| s.thread_replies(&id, parent))
            .unwrap_or_default();
        pages.with(|p| list.retain(|m| p.shows(m.ts)));
        list
    });
    let (pane, body) = (NodeRef::<leptos::html::Div>::new(), NodeRef::<leptos::html::Div>::new());
    let feed = Memo::new(move |_| open.get().map(|(id, parent)| (id, Some(parent))));
    let new = NewMessages::new(feed, replies, move |_| pages.with(|p| p.part(c.live)));
    // Scrolling, as in the chat feed: at the bottom while the user is there, so that new replies
    // show; otherwise the reply at the top of the view stays in place as the pane changes (older
    // replies come above it, pictures load). Where the user left the thread is gone back to the
    // same way, once its reply is there.
    let stick = StoredValue::new(false);
    // The reply kept in place, and how far below the top of the view.
    let hold = StoredValue::new(None::<(Timestamp, f64)>);
    // Where the pane was when last looked at: what it has moved by since is the user's scroll.
    let last_top = StoredValue::new(None::<i32>);
    // The replies have changed and `restore` has not run yet: the scroll events till then are over
    // a pane that moved under the user.
    let restoring = StoredValue::new(false);
    // The thread has just changed and is not placed yet: the scroll events till then are of the
    // pane changing, not the user's.
    let settling = StoredValue::new(true);
    // The width of the pane it was last put in place for: in another one the lines wrap anew, and where the
    // browser puts a pane that got shorter is not where the user has scrolled it.
    let width = StoredValue::new(None::<i32>);
    let rewrapped = move |el: &web_sys::Element| {
        width
            .try_get_value()
            .flatten()
            .is_some_and(|was| was != el.client_width())
    };
    // The end of the thread is in view though no scroll of the user's has said to follow it.
    let end_shown = StoredValue::new(false);
    let follows = move || pages.try_with_untracked(ops::ThreadPages::at_latest) == Some(true);
    let keep_spot = move || {
        let spot = match hold.try_get_value().flatten() {
            // Opened at its first new reply, with its end in view: read to the end.
            _ if end_shown.try_get_value() == Some(true) => ops::Spot::Bottom,
            Some((ts, offset)) => ops::Spot::At(ts, offset),
            None if stick.try_get_value() == Some(true) => ops::Spot::Bottom,
            None => return,
        };
        if let Some((chat, parent)) = open.try_get_untracked().flatten() {
            ops::keep_thread_spot(&chat, parent, spot);
        }
    };
    // The line "New" in view where the pane has settled: what comes after it is the user's to read.
    let note_line = move |el: &web_sys::Element| {
        let settled = restoring.try_get_value() == Some(false) && settling.try_get_value() == Some(false);
        if settled
            && super::feed::line_in_view(el)
            && let Some((chat, parent)) = open.try_get_untracked().flatten()
            && ops::in_view(c, &chat, Some(parent))
        {
            ops::saw_first_new_reply(&chat, parent);
        }
    };
    // What came while the user was further up is read once they are at the bottom.
    let read_end = move || {
        if end_shown.try_get_value() == Some(true) {
            ops::read_end(c);
        }
    };
    // Takes where the pane is as where the user wants it. The bottom of a stretch of older replies
    // is not where new ones come.
    let note = move |el: &web_sys::Element| {
        let bottom = below(el) < 2 && follows();
        stick.try_set_value(bottom);
        end_shown.try_set_value(bottom);
        let parent = open.try_get_untracked().flatten().map(|(_, parent)| parent);
        hold.try_set_value(parent.filter(|_| !bottom).and_then(|parent| top_reply(el, parent)));
        last_top.try_set_value(Some(el.scroll_top()));
        keep_spot();
        note_line(el);
        read_end();
        new.moved.notify();
    };
    // Puts the pane where it is to be once what is in it has changed.
    let restore = move || {
        restoring.try_set_value(false);
        let Some(el) = pane.try_get_untracked().flatten() else {
            return;
        };
        if settling.try_get_value() != Some(false) || el.client_height() == 0 {
            return;
        }
        let top = el.scroll_top();
        if rewrapped(&el) {
            last_top.try_set_value(Some(top));
        }
        width.try_set_value(Some(el.client_width()));
        // A scroll whose event has not come yet is the user's, and is not to be undone.
        let unseen = last_top.try_get_value().flatten().map_or(0, |last| top - last);
        let parent = open.try_get_untracked().flatten().map(|(_, parent)| parent);
        // The stretch with the reply kept has given way to the latest replies.
        if let Some((ts, _)) = hold.try_get_value().flatten()
            && Some(ts) != parent
            && pages.try_with_untracked(|p| p.shows(ts)) == Some(false)
        {
            hold.try_set_value(None);
            stick.try_set_value(follows());
        }
        if let Some(kept) = hold.try_get_value().flatten() {
            put(&el, kept.0, kept_in_view(&el, kept) - f64::from(unseen));
            // Scrolled by the user, it keeps what is at the top now: the one before may be out of the view.
            let scrolled = parent.filter(|_| unseen != 0).and_then(|parent| top_reply(&el, parent));
            hold.try_set_value(scrolled.or(Some((kept.0, kept.1 - f64::from(unseen)))));
        } else if stick.try_get_value() == Some(true) && unseen >= 0 {
            el.set_scroll_top(el.scroll_height());
        } else {
            // Moved up from the bottom, or not placed by any reply yet; a thread that fits is at its
            // bottom and follows from its first reply on.
            return note(&el);
        }
        last_top.try_set_value(Some(el.scroll_top()));
        end_shown.try_set_value(below(&el) < 2 && follows());
        keep_spot();
        note_line(&el);
        read_end();
        new.moved.notify();
    };
    // The line may show with no scroll to tell it: as the list of threads counts what a reconnection
    // skipped, with the window back in front, or as what covered the pane (the details) closes.
    let look_at_line = move || {
        request_animation_frame(move || {
            if let Some(el) = pane.try_get_untracked().flatten() {
                note_line(&el);
                read_end();
                new.moved.notify();
            }
        });
    };
    Effect::new(move |_| {
        c.line_awaited.track();
        if new.line.get().is_some() {
            look_at_line();
        }
    });
    super::scoped_window_listener(leptos::ev::focus, move |_| look_at_line());
    super::on_uncovered(c, true, look_at_line);
    // The message of this thread a jump has just led to, still highlighted.
    let jumped_to = move || {
        let here = ops::jump_thread().is_some_and(|to| open.try_get_untracked().flatten() == Some(to));
        c.highlight.get_untracked().filter(|_| here).map(|(_, ts)| ts)
    };
    // Has `restore` put message `ts` in the middle of the view, wherever the pane is.
    let aim = move |el: &web_sys::Element, ts: Timestamp| {
        hold.try_set_value(Some((ts, f64::from(el.client_height() / 2))));
        last_top.try_set_value(None);
        stick.try_set_value(false);
    };
    // Loads the replies missing at an end of those shown that is near, or that the pane has room for.
    let fill = move || {
        let Some(el) = pane.try_get_untracked().flatten() else {
            return;
        };
        if settling.try_get_value() != Some(false) || el.client_height() == 0 {
            return;
        }
        let short = short(&el);
        if short || (el.scroll_top() < NEAR_TOP && stick.try_get_value() == Some(false)) {
            ops::load_replies(c, ops::End::Older);
        }
        if short || below(&el) < NEAR_TOP {
            ops::load_replies(c, ops::End::Newer);
        }
    };
    // A thread opens where it did, or where the user left it; it follows new replies once the
    // user is at its bottom (a short thread is there already).
    Effect::new(move |_| {
        let spot = open.get().and_then(|(chat, parent)| ops::thread_spot(&chat, parent));
        hold.set_value(match spot {
            Some(ops::Spot::At(ts, offset)) => Some((ts, offset)),
            _ => None,
        });
        stick.set_value(spot == Some(ops::Spot::Bottom));
        end_shown.set_value(false);
        settling.set_value(true);
        request_animation_frame(move || {
            settling.try_set_value(false);
            let Some(el) = pane.try_get_untracked().flatten() else {
                return;
            };
            last_top.try_set_value(Some(el.scroll_top()));
            // A jump to a message of this thread puts it where the message is.
            if let Some(ts) = jumped_to() {
                aim(&el, ts);
                return restore();
            }
            // Its first page may have come already, and the place to show it at with it.
            let placed = hold.try_get_value().flatten().is_some() || stick.try_get_value() == Some(true);
            if !placed {
                // Opened anew: at its top, though the pane showed another thread scrolled down. One
                // with replies missing under its parent opens at its bottom, as it does when its
                // first page comes.
                let older = pages.try_with_untracked(|p| p.more(ops::End::Older)) == Some(true);
                if !older {
                    el.set_scroll_top(0);
                    last_top.try_set_value(Some(el.scroll_top()));
                }
                stick.try_set_value(older || below(&el) < 2);
                if stick.try_get_value() == Some(false) {
                    return note(&el);
                }
            }
            restore();
        });
    });
    // A jump to a reply of this thread that brings another stretch of it: the pane goes by the reply
    // jumped to, not by the one kept of the stretch before. Within the stretch it just scrolls.
    Effect::new(move |_| {
        c.highlight.track();
        let (Some(ts), Some(el)) = (jumped_to(), pane.get_untracked()) else {
            return;
        };
        let held = hold
            .get_value()
            .is_some_and(|(ts, _)| pages.with_untracked(|p| p.shows(ts)));
        if !held {
            let follow = stick.get_value() && follows();
            if !follow {
                aim(&el, ts);
            }
        }
    });
    // The replies to show at are there now (the first new one, or those where the thread was left).
    Effect::new(move |_| {
        let Some(thread) = c.thread_place.get() else { return };
        c.thread_place.set(None);
        if open.get_untracked().as_ref() != Some(&thread) {
            return;
        }
        let spot = ops::thread_spot(&thread.0, thread.1);
        hold.set_value(match spot {
            Some(ops::Spot::At(ts, offset)) => Some((ts, offset)),
            _ => None,
        });
        stick.set_value(spot == Some(ops::Spot::Bottom));
        last_top.set_value(None);
        restoring.set_value(true);
        request_animation_frame(restore);
    });
    Effect::new(move |before: Option<(Option<Timestamp>, Option<Timestamp>)>| {
        let thread = open.get_untracked().map(|(_, parent)| parent);
        let newest = replies.with(|r| r.last().map(|m| m.ts));
        pages.track();
        // The thread opened at its first new reply with its end in view: what comes next shows too.
        if before.is_some_and(|(of, last)| of == thread && newest > last) && end_shown.get_value() {
            hold.set_value(None);
            stick.set_value(true);
        }
        restoring.set_value(true);
        request_animation_frame(restore);
        (thread, newest)
    });
    super::look::Heights::new(c).on_change(move || {
        last_top.set_value(None);
        restoring.set_value(true);
        request_animation_frame(restore);
    });
    // After every change of the replies, of the loading and of the connection, once laid out (after
    // `restore`): a page may leave the pane short or near its end still. So may a place gone to among
    // the replies loaded, and the scroll there is not the user's: no event of it loads them.
    Effect::new(move |_| {
        c.thread_place.track();
        replies.track();
        pages.track();
        c.online.track();
        request_animation_frame(fill);
    });
    on_resize(pane, body, move || {
        restore();
        fill();
    });
    // Where the thread is as the user leaves it or covers it (see `ops::on_leaving`): one following
    // its bottom sends no scroll event as replies come, and the last scroll event may not have come.
    // Not before it is placed: what was kept stays.
    let measure = ops::on_leaving(move || {
        let Some(el) = pane.try_get_untracked().flatten() else {
            return;
        };
        if settling.try_get_value() != Some(false) {
            return;
        }
        let moved = last_top.try_get_value().flatten() != Some(el.scroll_top());
        let placed = hold.try_get_value().flatten().is_some() || stick.try_get_value() == Some(true);
        if restoring.try_get_value() == Some(false) && (moved || !placed) {
            note(&el);
        } else {
            keep_spot();
        }
    });
    on_cleanup(move || ops::unmeasured(measure));
    // The user's reply sent from this window takes the pane to the bottom, as in the chat feed: one from the
    // field, with files or not, whose row shows at once and the reply that takes its place follows, and one sent
    // from an agent's dialog, which shows once it has gone. Not a reply of the user's from another device: the
    // pane stays where it is read, as for those of others.
    let mine = Memo::new(move |_| {
        let thread = open.get();
        let sending = thread
            .as_ref()
            .map(|(chat, ts)| {
                c.outbox
                    .with(|o| c.sent_aside.with(|a| ops::on_their_way(o, a.as_ref(), chat, Some(*ts))))
            })
            .unwrap_or_default();
        (thread, sending)
    });
    Effect::new(move |seen: Option<Mine>| {
        let now = mine.get();
        if seen.is_some_and(|seen| super::feed::just_sent(&seen, &now)) {
            stick.set_value(true);
            hold.set_value(None);
            let thread = now.0.clone();
            to_bottom(pane, move || {
                mine.try_with_untracked(|m| m.0 == thread).unwrap_or(false)
            });
        }
        now
    });
    view! {
        <aside class="thread-pane">
            <header class="tp-header">
                <div class="tp-heading">
                    <div class="tp-title">{tr().thread}</div>
                    {move || shown.get().then(|| view! { <FitName class="tp-sub" name=title.get()/> })}
                </div>
                <button class="icon-btn" title=tr().close on:click=move |_| ops::close_thread(c)>
                    <Icon icon=I::X/>
                </button>
            </header>
            <div class="chat-body">
            <super::backdrop::Behind/>
            <div class="feed-wrap">
            <div class="tp-scroll thread-feed" node_ref=pane on:scroll=move |_| {
                let Some(el) = pane.get_untracked() else { return };
                new.moved.notify();
                // Where the pane has put itself, or before it is placed or put in place: not where
                // the user has scrolled it (`restore` takes what they have by then into account).
                if settling.get_value() || restoring.get_value() || last_top.get_value() == Some(el.scroll_top()) {
                    return;
                }
                // Nor where the browser has put it in another width: the observer puts it in place.
                if rewrapped(&el) {
                    return;
                }
                note(&el);
                fill();
            }>
                <div node_ref=body>
                // Built once per thread; the parent and the replies follow their changes.
                {move || {
                    open.track();
                    let first = shown.get().then(|| parent.get_untracked()).flatten()?;
                    let msg = Memo::new(move |prev: Option<&Message>| {
                        parent.get().or_else(|| prev.cloned()).unwrap_or_else(|| first.clone())
                    });
                    // As many as the feed says under the parent, not just those loaded.
                    let n = Memo::new(move |_| {
                        let known = parent.with(|p| p.as_ref()?.thread.as_ref().map(|t| t.reply_count));
                        let whole = !c.live || pages.with(ops::ThreadPages::whole);
                        // Those from before a reconnection may be gone.
                        let loaded = replies.with(|r| pages.with(|p| r.iter().filter(|m| whole || p.checked(m.ts)).count()));
                        ops::reply_total(known, loaded as u32, whole)
                    });
                    let older = Memo::new(move |_| pages.with(|p| p.more(ops::End::Older).then(|| p.loading(ops::End::Older))));
                    let newer = Memo::new(move |_| pages.with(|p| p.loading(ops::End::Newer)));
                    let at_latest = Memo::new(move |_| pages.with(ops::ThreadPages::at_latest));
                    Some(view! {
                        <MessageRow msg=msg grouped=false in_thread=true/>
                        // No "0 replies" once the last reply is deleted, as in Slack.
                        {move || (n.get() > 0).then(|| view! { <div class="tp-divider"><span>{tr().replies(n.get())}</span></div> })}
                        {move || older.get().map(|loading| view! {
                            <div class="loading-older">{loading.then(|| view! { <div class="spinner small"></div> })}</div>
                        })}
                        <Feed messages=replies new_from=new.line in_thread=true/>
                        {move || newer.get().then(|| view! { <div class="loading-older"><div class="spinner small"></div></div> })}
                        // A reply being sent goes with the latest ones, not below a stretch of older ones.
                        {move || at_latest.get().then(|| view! { <Outbox in_thread=true/> })}
                    })
                }}
                </div>
            </div>
            <NewBar
                new=new
                list=pane
                off=false
                placing=Signal::derive(move || restoring.try_get_value() == Some(true) || settling.try_get_value() == Some(true))
            />
            </div>
            // No field for a thread whose parent is not there: it would send to a thread out of sight.
            <Show when=move || shown.get()>
                <Composer thread=true/>
            </Show>
            </div>
        </aside>
    }
}

/// How far the content of `pane` goes on below its view.
pub(super) fn below(pane: &web_sys::Element) -> i32 {
    pane.scroll_height() - pane.scroll_top() - pane.client_height()
}

/// Whether the content of `pane` does not fill its view, so that nothing scrolls.
pub(super) fn short(pane: &web_sys::Element) -> bool {
    fits(pane.scroll_height(), pane.client_height())
}

/// The same by the heights of the content and of the view. With the page scaled (a desktop at 120%, a zoom)
/// each is rounded by itself, and an empty pane may say it is a pixel higher than its view.
fn fits(content: i32, view: i32) -> bool {
    content <= view + 1
}

/// The message of `pane` that stays in place as the pane changes, and how far below the top of the
/// view it starts ([`anchor`]).
fn top_reply(pane: &web_sys::Element, parent: Timestamp) -> Option<(Timestamp, f64)> {
    let top = top_row(pane)?;
    let first = (top.0 == parent)
        .then(|| first_row_from(pane, parent.saturating_add(1)))
        .flatten()
        .and_then(|ts| Some((ts, row_offset(pane, ts)?)));
    Some(anchor(top, first, f64::from(pane.client_height())))
}

/// Of a thread with `top` at the top of the view, `height` high: the message that stays in place.
/// With the message the thread is under at the top, it is the first reply, `first`, if in view: older
/// replies come between the two. So it is in a chat whose feed keeps that message.
pub(super) fn anchor(top: (Timestamp, f64), first: Option<(Timestamp, f64)>, height: f64) -> (Timestamp, f64) {
    first.filter(|(_, offset)| *offset < height).unwrap_or(top)
}

/// Puts message `ts` of the thread, or the first one after it if it is gone, `offset` below the top
/// of `pane`'s view, if the pane shows such a message.
fn put(pane: &web_sys::Element, ts: Timestamp, offset: f64) {
    if let Some(row) = row_from(pane, ts) {
        pane.set_scroll_top(pane.scroll_top() + (row - offset).round() as i32);
    }
}

/// Calls `run` as the scrolled `pane` or its content `body` changes its size (a new reply, a picture
/// that has loaded, the field under the pane growing).
pub(crate) fn on_resize(
    pane: NodeRef<leptos::html::Div>,
    body: NodeRef<leptos::html::Div>,
    run: impl Fn() + Copy + Send + Sync + 'static,
) {
    type Observer = (
        web_sys::ResizeObserver,
        wasm_bindgen::closure::Closure<dyn Fn(js_sys::Array)>,
    );
    let observer = std::rc::Rc::new(std::cell::RefCell::new(None::<Observer>));
    // The pane goes with its thread: the observer and its callback go too.
    on_cleanup({
        let observer = leptos::__reexports::send_wrapper::SendWrapper::new(observer.clone());
        move || {
            if let Some((o, _)) = observer.take().borrow_mut().take() {
                o.disconnect();
            }
        }
    });
    let observer = leptos::__reexports::send_wrapper::SendWrapper::new(observer);
    Effect::new(move |attached: Option<bool>| {
        if attached == Some(true) {
            return true;
        }
        let (Some(pane), Some(body)) = (pane.get(), body.get()) else {
            return false;
        };
        let callback = wasm_bindgen::closure::Closure::<dyn Fn(js_sys::Array)>::new(move |_: js_sys::Array| run());
        if let Ok(o) = web_sys::ResizeObserver::new(wasm_bindgen::JsCast::unchecked_ref(callback.as_ref())) {
            o.observe(&pane);
            o.observe(&body);
            *observer.borrow_mut() = Some((o, callback));
        }
        true
    });
}

/// Scrolls `pane` to its bottom now and once more in the next frame, when what has just been
/// added to it is laid out, if it `still` shows the same thread then.
fn to_bottom(pane: NodeRef<leptos::html::Div>, still: impl Fn() -> bool + 'static) {
    if let Some(el) = pane.get_untracked() {
        el.set_scroll_top(el.scroll_height());
    }
    request_animation_frame(move || {
        if let Some(el) = pane.try_get_untracked().flatten()
            && still()
        {
            el.set_scroll_top(el.scroll_height());
        }
    });
}

#[derive(Clone, PartialEq)]
struct DmRow {
    chat: Chat,
    title: String,
    face: Option<User>,
    last: Option<Timestamp>,
    preview: String,
}

fn dm_rows(s: &Snapshot) -> Vec<DmRow> {
    let mut latest: HashMap<&ChatId, &Message> = HashMap::new();
    for m in s.messages.iter().filter(|m| m.thread_parent.is_none()) {
        let last = latest.entry(&m.chat_id).or_insert(m);
        if m.ts >= last.ts {
            *last = m;
        }
    }
    let mut rows: Vec<_> = s
        .chats
        .iter()
        .filter(|ch| matches!(ch.kind, ChatKind::Direct { .. } | ChatKind::Notes))
        .map(|ch| {
            let last = latest.get(&ch.id).copied();
            DmRow {
                chat: ch.clone(),
                title: display_title(s, ch),
                face: super::avatar::chat_person(s, ch).map(super::avatar::face),
                last: last.map(|m| m.ts),
                preview: last.map(|m| dm_preview(s, ch, m)).unwrap_or_default(),
            }
        })
        .collect();
    rows.sort_by_key(|r| std::cmp::Reverse(r.last.unwrap_or(r.chat.last_ts)));
    rows
}

fn dm_preview(s: &Snapshot, ch: &Chat, m: &Message) -> String {
    if let Some(note) = &m.call {
        let end = matches!(note, CallNote::Ended { .. }).then_some(m);
        return format!("📞 {}", call_title(note, end, &s.me).0);
    }
    if let Some(text) = chat_note_text(s, m) {
        let who = s.user(&m.author).map(|u| u.display_name.as_str()).unwrap_or_default();
        return format!("{who} {text}");
    }
    let text = message_preview(s, m);
    if m.author == s.me && ch.kind != ChatKind::Notes {
        format!("{}: {text}", tr().you_label)
    } else {
        text
    }
}

/// The "DMs" view in the rail: all direct conversations with their last message, like DMs in Slack.
#[component]
pub(super) fn DmList() -> impl IntoView {
    let c = ctx();
    let rows = Memo::new(move |_| c.snap.with(dm_rows));
    let today = Memo::new(move |_| time::day_key((c.now.get() * 1000.0) as Timestamp));
    view! {
        <div class="dm-list">
            <div class="dm-list-title">{tr().sec_dms}</div>
            {move || rows.get().into_iter().map(|row| {
                let DmRow { chat: ch, title, face, preview, last } = row;
                let status = face.as_ref().and_then(status_badge);
                let id = ch.id.clone();
                let ctx_id = ch.id.clone();
                let selected = c.current.with(|cur| cur == &id);
                let when = calendar_label(today, move || last.map(time::short_date).unwrap_or_default());
                let unread = ch.shows_unread();
                view! {
                    <button class=format!("dm-row{}{}", if selected { " selected" } else { "" }, if unread { " unread" } else { "" })
                        on:click=move |_| ops::open_chat(c, id.clone())
                        on:contextmenu=move |e: ev::MouseEvent| {
                            e.prevent_default();
                            c.ctx_menu.set(Some(CtxMenu { x: e.client_x() as f64, y: e.client_y() as f64, target: CtxTarget::Chat(ctx_id.clone()) }));
                        }>
                        {face.map(|u| view! { <Avatar user=u size=36 presence=true/> })}
                        <span class="dm-body">
                            <span class="dm-top">
                                <span class="dm-name dm-label">
                                    <FitName name=title/>
                                    {(ch.kind == ChatKind::Notes).then(|| view! { <span class="sb-you">{tr().you_short}</span> })}
                                    {status}
                                </span>
                                <span class="dm-time">{when}</span>
                            </span>
                            <span class="dm-preview">{preview}</span>
                        </span>
                        {super::sidebar::unread_mark(&ch)}
                    </button>
                }
            }).collect_view()}
        </div>
    }
}

#[derive(Clone, Copy, PartialEq)]
enum ActivityTab {
    All,
    Mentions,
    Threads,
    Reactions,
}

/// What tab `tab` says of a search for mentions that failed with `error`: also over what is there from
/// the messages loaded, or the list would pass for the whole one.
fn activity_error(tab: ActivityTab, error: Option<&str>) -> Option<String> {
    let e = error.filter(|_| matches!(tab, ActivityTab::All | ActivityTab::Mentions))?;
    Some(format!("{}: {}", tr().err_search_mentions, ops::in_own_words(e)))
}

/// An event of the "Mentions" feed: a mention, a thread reply or reactions to your message.
#[derive(Clone, PartialEq)]
enum ActivityKind {
    Mention,
    Reply,
    Reactions(Vec<String>),
}

/// How many events a tab of the feed shows.
const ACTIVITY_MAX: usize = 100;

/// Leaves of the events, the latest first, those a tab may show: so many of each kind, as each has a tab of its own.
fn latest_of_each(events: &mut Vec<(Message, ActivityKind)>) {
    let mut left = [ACTIVITY_MAX; 3];
    events.retain(|(_, kind)| {
        let left = &mut left[match kind {
            ActivityKind::Mention => 0,
            ActivityKind::Reply => 1,
            ActivityKind::Reactions(_) => 2,
        }];
        let fits = *left > 0;
        *left -= usize::from(fits);
        fits
    });
}

/// The threads of the loaded messages the user started or replied in.
fn my_threads(s: &Snapshot) -> HashSet<(&ChatId, Timestamp)> {
    let mine = s.messages.iter().filter(|m| m.author == s.me);
    mine.flat_map(|m| {
        [Some(m.ts), m.thread_parent]
            .into_iter()
            .flatten()
            .map(|ts| (&m.chat_id, ts))
    })
    .collect()
}

/// "Mentions" in the rail, like Activity in Slack: mentions of you, replies in your threads and reactions
/// to your messages, from loaded data and (in the app) from a search over recent chats.
#[component]
pub(super) fn ActivityList() -> impl IntoView {
    let c = ctx();
    let tab = RwSignal::new(ActivityTab::All);
    let found: RwSignal<Vec<Message>> = RwSignal::new(vec![]);
    let loading = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);
    let retry = Trigger::new();
    // In the app also search for mentions by name: across the current organization, again when
    // another one is picked, or in recent chats without one.
    if c.live {
        let name = c
            .snap
            .with_untracked(|s| s.user(&s.me).map(|u| u.display_name.clone()))
            .unwrap_or_default();
        let seq = RwSignal::new(0u32);
        // Only another organization makes it search again, not a change of the current one.
        let org = Memo::new(move |_| {
            c.org_now.track();
            super::org::search_org(c)
        });
        Effect::new(move |_| {
            retry.track();
            let org = org.get();
            let n = seq.get_untracked() + 1;
            seq.set(n);
            found.set(vec![]);
            error.set(None);
            if name.is_empty() {
                return;
            }
            loading.set(true);
            let chats: Vec<String> = c.snap.with_untracked(|s| {
                let mut list: Vec<&Chat> = s
                    .chats
                    .iter()
                    .filter(|ch| !matches!(ch.kind, ChatKind::Notes))
                    .collect();
                list.sort_by_key(|ch| std::cmp::Reverse(ch.last_ts));
                list.into_iter().take(20).map(|ch| ch.id.0.clone()).collect()
            });
            let name = name.clone();
            spawn_local(async move {
                let f = bridge::search_messages(&name, chats, org, Default::default()).await;
                // Another organization picked meanwhile: its own search answers.
                if seq.try_get_untracked() != Some(n) {
                    return;
                }
                error.set(f.error);
                if !f.users.is_empty() {
                    c.snap.try_maybe_update(|s| (s.learn_users(f.users), ()));
                }
                found.set(f.messages);
                loading.set(false);
            });
        });
    }
    let items = Memo::new(move |_| {
        let extra = found.get();
        c.snap.with(|s| {
            let me = s.me.clone();
            let mentions_me = s.mention_check();
            let mine = my_threads(s);
            let mut seen = HashSet::new();
            let mut out: Vec<(Message, ActivityKind)> = vec![];
            for m in s.messages.iter().chain(extra.iter()) {
                if !seen.insert((m.chat_id.clone(), m.ts)) {
                    continue;
                }
                if m.author != me && mentions_me(&m.text) {
                    out.push((m.clone(), ActivityKind::Mention));
                } else if let Some(parent) = m.thread_parent
                    && m.author != me
                    && mine.contains(&(&m.chat_id, parent))
                {
                    out.push((m.clone(), ActivityKind::Reply));
                }
                if m.author == me {
                    let others: Vec<String> = m
                        .reactions
                        .iter()
                        .filter(|r| r.count > u32::from(r.mine))
                        .map(|r| r.emoji.clone())
                        .collect();
                    if !others.is_empty() {
                        out.push((m.clone(), ActivityKind::Reactions(others)));
                    }
                }
            }
            out.sort_by_key(|(m, _)| std::cmp::Reverse(m.ts));
            latest_of_each(&mut out);
            out
        })
    });
    let tab_btn = move |t: ActivityTab, label: &'static str| {
        view! {
            <button class="act-tab" class:active=move || tab.get() == t on:click=move |_| tab.set(t)>{label}</button>
        }
    };
    view! {
        <div class="dm-list">
            <div class="dm-list-title">{tr().rail_activity}</div>
            <div class="act-tabs">
                {tab_btn(ActivityTab::All, tr().act_all)}
                {tab_btn(ActivityTab::Mentions, tr().act_mentions)}
                {tab_btn(ActivityTab::Threads, tr().act_threads)}
                {tab_btn(ActivityTab::Reactions, tr().act_reactions)}
            </div>
            {move || error.with(|e| activity_error(tab.get(), e.as_deref())).map(|e| view! {
                <div class="act-error">
                    <span>{e}</span>
                    <button class="btn small" on:click=move |_| retry.notify()>{tr().retry}</button>
                </div>
            })}
            {move || {
                let t = tab.get();
                let list: Vec<(Message, ActivityKind)> = items.get().into_iter().filter(|(_, k)| match t {
                    ActivityTab::All => true,
                    ActivityTab::Mentions => *k == ActivityKind::Mention,
                    ActivityTab::Threads => *k == ActivityKind::Reply,
                    ActivityTab::Reactions => matches!(k, ActivityKind::Reactions(_)),
                }).take(ACTIVITY_MAX).collect();
                if list.is_empty() {
                    let failed = move || error.with(|e| activity_error(t, e.as_deref()).is_some());
                    return view! {
                        {move || (!failed()).then(|| view! {
                            <div class="empty-state small">
                                {if loading.get() { tr().searching } else { tr().act_empty }}
                            </div>
                        })}
                    }.into_any();
                }
                list.into_iter().map(|(m, kind)| {
                    let (author, chat) = c.snap.with(|s| (
                        s.user(&m.author).cloned(),
                        s.chat(&m.chat_id).map(|ch| display_title(s, ch)).unwrap_or_default(),
                    ));
                    let me_face = c.snap.with(|s| s.user(&s.me).cloned());
                    let face = if matches!(kind, ActivityKind::Reactions(_)) { me_face } else { author.clone() };
                    let what = match &kind {
                        ActivityKind::Mention => tr().act_mention_in(&chat),
                        ActivityKind::Reply => tr().act_reply_in(&chat),
                        ActivityKind::Reactions(e) => format!("{} {}", e.join(" "), tr().act_reacted_in(&chat)),
                    };
                    let who = author.map(|u| u.display_name).unwrap_or_default();
                    let text: String = c.snap.with(|s| s.plain(&m.text)).chars().take(140).collect();
                    let (id, ts, parent) = (m.chat_id.clone(), m.ts, m.thread_parent);
                    let selected = move || c.highlight.with(|h| h.as_ref().is_some_and(|(hc, hts)| *hc == id && *hts == ts));
                    let id2 = m.chat_id.clone();
                    view! {
                        <button class=move || if selected() { "dm-row act-row selected" } else { "dm-row act-row" }
                            on:click=move |_| ops::jump_to_message(c, id2.clone(), ts, parent)>
                            {face.map(|u| view! { <Avatar user=u size=36/> })}
                            <span class="dm-body">
                                <span class="dm-top"><span class="act-what">{what}</span><span class="dm-time">{time::short_date(ts)}</span></span>
                                <span class="dm-name">{who}</span>
                                <span class="dm-preview">{text}</span>
                            </span>
                        </button>
                    }
                }).collect_view().into_any()
            }}
        </div>
    }
}

/// The message a followed thread is under, as its chat has it once loaded; the thread's own count when that has none.
fn fresher(s: &Snapshot, parent: &Message) -> Message {
    let loaded = s
        .messages
        .iter()
        .find(|m| m.chat_id == parent.chat_id && m.ts == parent.ts);
    let mut m = loaded.unwrap_or(parent).clone();
    m.thread = m.thread.or_else(|| parent.thread.clone());
    m
}

/// Followed threads, like Slack's "Threads": the ones with new replies first, then by the last
/// reply. A click opens the thread in the side pane.
#[component]
pub(super) fn ThreadsView() -> impl IntoView {
    let c = ctx();
    let list = Memo::new(move |_| {
        let mut list = c.threads.get();
        list.retain(FollowedThread::has_replies);
        list.sort_by_key(|t| (t.unread == 0, std::cmp::Reverse(t.last_ts)));
        list
    });
    view! {
        <header class="ch-header">
            <div class="ch-title-row"><div class="ch-title"><span class="ch-kind"><Icon icon=I::Threads size=18/></span><span>{tr().threads}</span></div></div>
        </header>
        <div class="messages drafts-list">
            {move || {
                let list = list.get();
                if list.is_empty() {
                    return view! {
                        <div class="empty-state"><h3>{tr().no_threads}</h3><p>{tr().no_threads_hint}</p></div>
                    }.into_any();
                }
                let open = c.thread.get().map(|p| (c.current.get(), p));
                let (names, me_name, me_id) = c.snap.with(|s| (
                    s.mention_names(),
                    s.user(&s.me).map(|u| u.display_name.clone()).unwrap_or_default(),
                    s.me.clone(),
                ));
                list.into_iter().map(|t| {
                    // The parent loaded in its chat is the fresher copy: edited since, and deletions lower its count.
                    let (author, title, parent) = c.snap.with(|s| (
                        s.user(&t.parent.author).cloned(),
                        s.chat(&t.parent.chat_id).map(|ch| place_title(s, ch)).unwrap_or_default(),
                        fresher(s, &t.parent),
                    ));
                    let name = author.as_ref().map_or_else(|| tr().user.to_owned(), |u| u.display_name.clone());
                    let text = names.with(|who| render_text(&parent.text, who, Me { id: &me_id.0, name: &me_name }, false));
                    let replies = parent.thread.as_ref().map_or(0, |th| th.reply_count);
                    let selected = open.as_ref() == Some(&(t.parent.chat_id.clone(), t.parent.ts));
                    let unread = t.unread;
                    let has_unread = unread > 0;
                    view! {
                        <div class="draft-row thread-row" class:unread=has_unread class:selected=selected
                            on:click=move |_| ops::open_followed_thread(c, parent.clone())>
                            <span>{match author {
                                Some(u) => view! { <Avatar user=u size=36/> }.into_any(),
                                None => view! { <span class="avatar unknown"></span> }.into_any(),
                            }}</span>
                            <span class="dm-body">
                                <span class="dm-top">
                                    <span class="dm-name">{name}</span>
                                    <span class="thread-where">{title}</span>
                                    <span class="dm-time">{time::relative(t.last_ts)}</span>
                                </span>
                                <span class="thread-text">{text}</span>
                                <span class="thread-meta">
                                    {(replies > 0).then(|| tr().replies(replies))}
                                    {(unread > 0).then(|| view! { <span class="thread-new">{tr().new_replies(unread)}</span> })}
                                </span>
                            </span>
                        </div>
                    }
                }).collect_view().into_any()
            }}
        </div>
    }
}

/// "Drafts & sent", as in Slack.
#[component]
pub(super) fn DraftsView() -> impl IntoView {
    let c = ctx();
    let chosen = c.drafts_tab;
    // Scheduling turned off with its tab open: the tab goes, and Drafts shows.
    let tab = Memo::new(move |_| chosen.get().shown(ops::scheduled::offered(c)));
    let go = move |id: ChatId| {
        c.view.set(ViewMode::Home);
        ops::open_chat(c, id);
    };
    // A thread's draft opens its chat with the thread, as in Slack: the history is loaded back
    // to the thread's message if need be.
    let go_to = move |key: &DraftKey| match key {
        DraftKey::Thread(chat, parent) => {
            c.view.set(ViewMode::Home);
            ops::jump_to_message(c, chat.clone(), *parent, Some(*parent));
        }
        _ => go(key.chat().clone()),
    };
    let drafts = Memo::new(move |_| {
        c.snap.with(|s| {
            let row = |key: DraftKey, text: String, failed: Option<String>| {
                let ch = s.chat(key.chat())?;
                let title = match key {
                    DraftKey::Thread(..) => format!("{} · {}", tr().thread, display_title(s, ch)),
                    _ => display_title(s, ch),
                };
                Some((key, title, chat_face(s, ch), Mark::of(ch), text, failed))
            };
            let mut list = Vec::new();
            c.outbox.with(|o| {
                list.extend(o.iter().filter_map(|m| {
                    let preview = m.draft_preview()?;
                    row(DraftKey::field(m.chat.clone(), m.thread), preview, Some(m.id.clone()))
                }));
            });
            c.drafts.with(|d| {
                list.extend(
                    d.iter()
                        .filter(|(k, v)| !matches!(k, DraftKey::Edit(..)) && v.has_text())
                        .filter_map(|(k, v)| row(k.clone(), v.text.clone(), None)),
                );
            });
            list.sort_by(|a, b| a.1.cmp(&b.1));
            list
        })
    });
    let sent = Memo::new(move |_| {
        c.snap.with(|s| {
            let mut list: Vec<(Message, String)> = s
                .messages
                .iter()
                .filter(|m| m.author == s.me && !m.is_note())
                .map(|m| {
                    (
                        m.clone(),
                        s.chat(&m.chat_id).map(|ch| display_title(s, ch)).unwrap_or_default(),
                    )
                })
                .collect();
            list.sort_by_key(|(m, _)| std::cmp::Reverse(m.ts));
            list.truncate(200);
            list
        })
    });
    view! {
        <header class="ch-header">
            <div class="ch-title-row"><div class="ch-title"><span class="ch-kind"><Icon icon=I::Send size=18/></span><span>{tr().drafts_and_sent}</span></div></div>
            <nav class="ch-tabs">
                <button class="tab" class:active=move || tab.get() == DraftsTab::Drafts on:click=move |_| chosen.set(DraftsTab::Drafts)>
                    <Icon icon=I::Compose size=14/><span>{tr().drafts}</span>
                    {move || { let n = drafts.with(Vec::len); (n > 0).then(|| view! { <span class="tab-count">{n}</span> }) }}
                </button>
                <Show when=move || ops::scheduled::offered(c)>
                    <button class="tab" class:active=move || tab.get() == DraftsTab::Scheduled on:click=move |_| chosen.set(DraftsTab::Scheduled)>
                        <Icon icon=I::Clock size=14/><span>{tr().scheduled_tab}</span>
                        {move || { let n = c.scheduled.with(|s| s.lists.values().map(Vec::len).sum::<usize>()); (n > 0).then(|| view! { <span class="tab-count">{n}</span> }) }}
                    </button>
                </Show>
                <button class="tab" class:active=move || tab.get() == DraftsTab::Sent on:click=move |_| chosen.set(DraftsTab::Sent)>
                    <Icon icon=I::Send size=14/><span>{tr().sent}</span>
                </button>
            </nav>
        </header>
        <div class="messages drafts-list">
            {move || match tab.get() {
                DraftsTab::Drafts => {
                    let list = drafts.get();
                    if list.is_empty() {
                        return view! { <div class="empty-state"><h3>{tr().no_drafts}</h3><p>{tr().no_drafts_hint}</p></div> }.into_any();
                    }
                    list.into_iter().map(|(key, title, face, kind, text, failed)| {
                        let open = key.clone();
                        let retry = failed.clone().map(|id| view! {
                            <button class="btn small" on:click=move |e| {
                                e.stop_propagation();
                                ops::retry_upload(c, &id);
                            }>{tr().retry}</button>
                        });
                        let status = failed.is_some().then(|| view! { <span class="out-status failed">{tr().not_sent}</span> });
                        view! {
                            <div class="draft-row" on:click=move |_| go_to(&open)>
                                <span>{match face {
                                    Some(u) => view! { <Avatar user=u size=36/> }.into_any(),
                                    None => view! { <span class="draft-kind">{kind_icon(&kind, 18)}</span> }.into_any(),
                                }}</span>
                                <span class="dm-body">
                                    <span class="dm-name">{title}</span>
                                    <span class="dm-preview">{c.snap.with(|s| s.plain(&text))}</span>
                                </span>
                                {status}
                                {retry}
                                <button class="icon-btn" title=tr().delete_draft on:click=move |e| {
                                    e.stop_propagation();
                                    match &failed {
                                        Some(id) => ops::drop_upload(c, id),
                                        None => drafts::drop_draft(c, &key),
                                    }
                                }><Icon icon=I::X size=16/></button>
                            </div>
                        }
                    }).collect_view().into_any()
                }
                DraftsTab::Scheduled => view! { <super::scheduled::ScheduledList/> }.into_any(),
                DraftsTab::Sent => {
                    let list = sent.get();
                    if list.is_empty() {
                        return view! { <div class="empty-state"><h3>{tr().no_sent}</h3></div> }.into_any();
                    }
                    list.into_iter().map(|(m, title)| {
                        let id = m.chat_id.clone();
                        let text = c.snap.with(|s| message_preview(s, &m));
                        view! {
                            <div class="draft-row" on:click=move |_| go(id.clone())>
                                <span class="dm-body">
                                    <span class="dm-top"><span class="dm-name">{title}</span><span class="dm-time">{time::relative(m.ts)}</span></span>
                                    <span class="dm-preview">{text}</span>
                                </span>
                            </div>
                        }
                    }).collect_view().into_any()
                }
            }}
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A desktop at 120%: an empty chat is 450 px high in a view of 449 px, and its older messages load.
    #[test]
    fn a_pixel_of_rounding_does_not_fill_a_pane() {
        assert!(fits(300, 449) && fits(449, 449) && fits(450, 449));
        assert!(!fits(451, 449));
    }

    /// A reaction from before a hundred newer replies is in the tab of reactions.
    #[test]
    fn a_tab_of_the_activity_has_the_latest_of_its_kind() {
        let m = mostik_core::mock::demo(0).messages.remove(0);
        let mut events = vec![(m.clone(), ActivityKind::Reply); ACTIVITY_MAX + 5];
        events.push((m, ActivityKind::Reactions(vec!["👍".into()])));
        latest_of_each(&mut events);
        assert_eq!(events.len(), ACTIVITY_MAX + 1);
        assert!(matches!(events.last(), Some((_, ActivityKind::Reactions(_)))));
    }

    /// The list of threads tells of the message a thread is under as it is now, with the count of replies the thread
    /// came with when the message has none.
    #[test]
    fn a_followed_thread_shows_its_message_as_it_is_now() {
        let mut s = mostik_core::mock::demo(0);
        let mut m = s.messages.iter().find(|m| m.thread.is_some()).unwrap().clone();
        let followed = m.clone();
        m.text = "edited".into();
        m.thread = None;
        s.messages = vec![m];
        let now = fresher(&s, &followed);
        assert_eq!((now.text.as_str(), &now.thread), ("edited", &followed.thread));
        s.messages.clear();
        assert_eq!(fresher(&s, &followed), followed);
    }

    #[test]
    fn dm_rows_use_the_latest_top_level_message_and_fall_back_to_chat_time() {
        let mut s = mostik_core::mock::demo(0);
        let msg = |id: &str, ts, text: &str, thread_parent| Message {
            chat_id: ChatId(id.into()),
            ts,
            author: s.me.clone(),
            text: text.into(),
            thread_parent,
            call: None,
            system: None,
            ..s.messages[0].clone()
        };
        s.messages = vec![
            msg("dm-anna", 30, "latest", None),
            msg("notes", 10, "note", None),
            msg("dm-anna", 20, "older", None),
            msg("notes", 40, "reply", Some(10)),
        ];
        s.chats.iter_mut().find(|c| c.id.0 == "dm-boris").unwrap().last_ts = 25;
        let rows = dm_rows(&s);
        assert_eq!(
            rows.iter().map(|r| r.chat.id.0.as_str()).collect::<Vec<_>>(),
            ["dm-anna", "dm-boris", "notes"]
        );
        assert_eq!(rows[0].preview, format!("{}: latest", tr().you_label));
        assert_eq!(rows[1].last, None);
        assert!(rows[1].preview.is_empty());
        assert_eq!(rows[2].preview, "note");
        // Avatar tracks presence itself, so the list need not redraw for a heartbeat.
        s.users.iter_mut().find(|u| u.id.0 == "anna").unwrap().presence = Presence::Offline;
        assert!(rows == dm_rows(&s));
    }

    /// The threads whose replies the "Mentions" feed shows: started by the user or with their reply.
    #[test]
    fn threads_of_the_user_are_those_started_or_replied_in() {
        let mut s = mostik_core::mock::demo(0);
        let me = s.me.clone();
        let msg = |author: &UserId, ts, thread_parent| Message {
            chat_id: ChatId("general".into()),
            ts,
            author: author.clone(),
            thread_parent,
            ..s.messages[0].clone()
        };
        let anna = UserId("anna".into());
        s.messages = vec![
            msg(&me, 10, None),
            msg(&anna, 20, None),
            msg(&me, 21, Some(20)),
            msg(&anna, 30, None),
        ];
        let mine = my_threads(&s);
        let general = ChatId("general".into());
        assert!(mine.contains(&(&general, 10)) && mine.contains(&(&general, 20)));
        assert!(!mine.contains(&(&general, 30)));
        assert!(!mine.contains(&(&ChatId("other".into()), 10)));
    }

    #[test]
    fn dm_time_updates_at_midnight_without_a_new_message() {
        Owner::new().with(|| {
            let day = RwSignal::new(1);
            let today = Memo::new(move |_| (2026, 11, day.get()));
            let when = calendar_label(today, move || {
                if day.get_untracked() == 1 {
                    "14:32"
                } else {
                    tr().yesterday
                }
                .to_owned()
            });
            let shown = Memo::new(move |_| when());
            assert_eq!(shown.get(), "14:32");
            day.set(2);
            assert_eq!(shown.get(), tr().yesterday);
        });
    }

    #[test]
    fn a_failed_mention_search_is_not_an_empty_activity_feed() {
        for tab in [ActivityTab::All, ActivityTab::Mentions] {
            assert!(activity_error(tab, Some("offline")).is_some_and(|e| e.contains("offline")));
            assert_eq!(activity_error(tab, None), None);
        }
        assert_eq!(activity_error(ActivityTab::Threads, Some("offline")), None);
    }

    /// Older replies come under the message the thread is under: the first reply in view stays where
    /// it is, not that message, unless it fills the view.
    #[test]
    fn the_first_reply_in_view_stays_in_place() {
        assert_eq!(anchor((10, 8.0), Some((110, 137.0)), 600.0), (110, 137.0));
        assert_eq!(anchor((10, -300.0), Some((110, 900.0)), 600.0), (10, -300.0));
        // No replies, or scrolled past the parent.
        assert_eq!(anchor((10, 8.0), None, 600.0), (10, 8.0));
        assert_eq!(anchor((120, -5.0), None, 600.0), (120, -5.0));
    }
}
