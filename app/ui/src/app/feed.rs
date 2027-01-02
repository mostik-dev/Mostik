//! The chat pane: its header, the message list and pinned messages, and the feed with its call,
//! note and day lines.

use std::collections::HashMap;

use leptos::context::Provider;
use leptos::html;
use leptos::prelude::*;
use leptos::task::spawn_local;
use mostik_core::*;
use mostik_ipc::plugins::limits::MAX_GROUP_MINUTES;

use crate::i18n::{NotePart, tr};
use crate::icons::{I, Icon};
use crate::ops::call_activity::in_call;
use crate::{ops, time};

use super::avatar::{Avatar, Mark, chat_face, display_title, kind_icon, last_seen, status_badge};
use super::dates::JumpBar;
use super::fit_name::FitName;
use super::look::{Drawing, Drawn, Heights};
use super::menus::{open_menu_below_center, open_menu_below_end};
use super::message::{MessageRow, Outbox};
use super::state::{ChatTab, Ctx, CtxMenu, CtxTarget, DetailsTab, ListPlace, close_menus, ctx};
use super::unread::{NewBar, NewLine, NewMessages};
use super::views::{anchor, below, short};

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
                            let seen = last_seen(c, id.clone());
                            view! {
                                <button class="ch-person" on:click=move |_| ops::open_profile(c, id.clone())>
                                    <span class="ch-face"><Avatar user=u size=24 presence=true/></span>
                                    <span class="ch-person-info">
                                        <span class="ch-person-name"><FitName name=title/>{status}</span>
                                        {move || seen.get().map(|text| view! {
                                            <span class="ch-last-seen truncate" title=text>{text.clone()}</span>
                                        })}
                                    </span>
                                </button>
                            }
                            .into_any()
                        }
                        None if matches!(ch.kind, ChatKind::Group { .. }) => {
                            let tooltip = title.clone();
                            view! {
                                <button class="ch-person" title=tooltip on:click=move |_| ops::open_details(c, DetailsTab::About)>
                                    <span class="ch-kind">{kind_icon(&Mark::of(&ch), 18)}</span>
                                    <FitName name=title/><Icon icon=I::ChevronDown size=14/>
                                </button>
                            }.into_any()
                        }
                        None => view! {
                            <span class="ch-kind">{kind_icon(&Mark::of(&ch), 18)}</span>
                            <FitName name=title/>
                        }.into_any(),
                    })}
                </div>
                <div class="ch-actions">
                    {move || info.get().filter(|(ch, _, _)| !matches!(ch.kind, ChatKind::Direct { .. } | ChatKind::Notes)).map(|(ch, _, _)| view! {
                        <button class="ch-members" title=tr().members on:click=move |_| ops::open_details(c, DetailsTab::Members)>
                            <Icon icon=I::Users size=15/>
                            <span>{ch.member_count}</span>
                        </button>
                    })}
                    {move || {
                        // A call going on in the chat turns the button into "Join", as in Slack,
                        // unless the user is already in it.
                        let current = c.current.get();
                        let joined = c.call.with(|k| k.as_ref().is_some_and(|k| k.chat_id.as_ref() == Some(&current)));
                        let live = !joined && c.active_calls.with(|a| a.contains_key(&current));
                        // No button where Telemost would refuse a new call, nor in a chat not known
                        // yet. One going on can be joined without the right to start it.
                        if !joined && !live && info.with(|i| i.as_ref().is_none_or(|(ch, _, _)| !ch.can_start_call())) {
                            return None;
                        }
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
    tr().typing(&super::typing::typers(c.typing.shown, c.snap, chat))
}

/// The messages `list` finds in the snapshot. That changes with all that happens, in other chats too: they are copied
/// only when they have changed.
pub(super) fn messages_of(
    c: Ctx,
    list: impl for<'a> Fn(&'a Snapshot) -> Vec<&'a Message> + Send + Sync + 'static,
) -> Memo<Vec<Message>> {
    Memo::new_owning(move |was: Option<Vec<Message>>| {
        c.snap.with(|s| {
            let now = list(s);
            match was {
                Some(was) if was.iter().eq(now.iter().copied()) => (was, false),
                _ => (now.into_iter().cloned().collect(), true),
            }
        })
    })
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
    let messages = messages_of(c, move |s| {
        let id = c.current.get();
        let to = stretch_to.get();
        c.history_moved.track();
        let mut list = s.channel_messages(&id);
        // The parent of a thread open may be from long before what is loaded: it is in its thread only.
        list.retain(|m| ops::in_feed(&id, m.ts, to));
        list
    });
    let feed = Memo::new(move |_| Some((c.current.get(), None)));
    let new = NewMessages::new(feed, messages, move |(id, _)| ops::chat_part(c, id));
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
    // The chat the message kept is of.
    let opened = StoredValue::new(ChatId(String::new()));
    // The last scroll position, to tell the user scrolling up from the list moving by itself.
    let last_top = StoredValue::new(None::<i32>);
    // Whether the list followed its bottom when a jump to a message began; forgotten once it moves.
    let before_jump = StoredValue::new(None::<bool>);
    // The place the user left the chat at, to go back to till they scroll ([`resume_at`]), and
    // whether the list waits for its message (the bottom shows meanwhile) and has asked for a page
    // from it on.
    let resuming = StoredValue::new(None::<(Timestamp, f64)>);
    let waiting = StoredValue::new(false);
    // The latest page has taken the place of the history after a reconnection, the place in it kept:
    // till `restore` the browser cuts the list that got shorter, and that is no scroll of the user's.
    let renewing = StoredValue::new(false);
    let asked = StoredValue::new(false);
    // The stretch of history open is the one opened for the place left, not a date the user picked:
    // where they scroll in it is kept, for coming back to it the same way.
    let resumed = StoredValue::new(false);
    // The places of a day asked for (see `place_day`), by number: a message the user sends meanwhile takes the
    // list to the bottom, and the day is not gone to after it.
    let placing = StoredValue::new(0u64);
    // The list has been cut short for a jump (see `lost_place`): it is not where the user is till the jump
    // scrolls it, or turns out not to (see `settle`).
    let adrift = StoredValue::new(false);
    // The size of the list the resize observer has put it in place for. In another width the lines wrap anew
    // and every row has another height: where the browser puts the list then (it cuts one that got shorter) is
    // no scroll of the user's.
    let height = StoredValue::new(None::<i32>);
    let width = StoredValue::new(None::<i32>);
    let rewrapped = move |el: &web_sys::Element| {
        width
            .try_get_value()
            .flatten()
            .is_some_and(|was| was != el.client_width())
    };
    // The list goes to the place left as it has it: its message, or the next one if it was deleted.
    // One older than the history loaded again is opened with a page from it on, as for a date.
    let place_of = move |id: &ChatId, spot: (Timestamp, f64)| {
        let whole = !c.live || c.exhausted.with_untracked(|e| e.contains(id));
        let start = ops::history_start(id);
        messages.with_untracked(|list| resume_at(spot, list, start, whole))
    };
    let resume = move |id: &ChatId| {
        let Some(spot) = resuming.get_value() else { return };
        match place_of(id, spot) {
            Resume::At(ts, offset) => {
                waiting.set_value(false);
                if keep.get_value().is_none_or(|(kept, _)| kept != ts) {
                    keep.set_value(Some((ts, offset)));
                }
                if stick.get_untracked() {
                    stick.set(false);
                }
            }
            Resume::Wait => {
                waiting.set_value(true);
                // Not over a jump on its way: it takes the place of the place left.
                if !asked.get_value() && ops::history_loaded(id) && !ops::jump_pending(id) {
                    asked.set_value(true);
                    ops::resume_feed(c, id.clone(), spot.0, spot.1);
                }
            }
            Resume::Bottom => {
                resuming.set_value(None);
                waiting.set_value(false);
                ops::keep_feed_spot(id, None);
                stick.set(true);
            }
        }
    };
    // Another chat opens where the user left it in this session, as in Slack ("resume where you
    // left off"), with what came since below; if they were at the bottom, at the bottom.
    Effect::new(move |prev: Option<ChatId>| {
        let id = c.current.get();
        if prev.as_ref() != Some(&id) {
            // Not over a jump to a message or a date in it: that place goes.
            let jumping = c
                .highlight
                .with_untracked(|h| h.as_ref().is_some_and(|(ch, _)| *ch == id))
                || c.place.with_untracked(|p| p.as_ref().is_some_and(|(ch, _)| *ch == id))
                || ops::jump_pending(&id);
            let saved = ops::feed_spot(&id);
            // Not over a date: its list ends elsewhere, and the place comes back once it closes.
            if jumping && saved.is_some() && !stretch.get_untracked() {
                ops::keep_feed_spot(&id, None);
            }
            resuming.set_value(saved.filter(|_| !jumping));
            waiting.set_value(false);
            asked.set_value(false);
            resumed.set_value(false);
            adrift.set_value(false);
            stick.set(true);
            keep.set_value(None);
            opened.set_value(id.clone());
            resume(&id);
            last_top.set_value(None);
        }
        id
    });
    // The line "New" in view where the list has settled (not mid-way through a change, nor waiting for its
    // place).
    let note_line = move |el: &web_sys::Element| {
        let settled = restoring.try_get_value() == Some(false) && waiting.try_get_value() == Some(false);
        let id = c.current.get_untracked();
        if settled && line_in_view(el) && ops::in_view(c, &id, None) {
            ops::saw_first_new(&id);
        }
    };
    // The window is back in front, or what covered the list (the details) has closed: the line "New" that came
    // into view meanwhile is seen now, and the chat is read at its bottom. A list that fits has no scroll to
    // tell it later.
    let look_at_line = move || {
        request_animation_frame(move || {
            // Mid-way through a change, `restore` looks once the list is in place.
            if restoring.try_get_value() == Some(false)
                && let Some(el) = list_ref.try_get_untracked().flatten()
            {
                note_line(&el);
                ops::read_end(c);
                new.moved.notify();
            }
        });
    };
    super::scoped_window_listener(leptos::ev::focus, move |_| look_at_line());
    super::on_uncovered(c, false, look_at_line);
    // Or it shows with nothing to scroll the list: a message that came before the latest page had the chat held
    // unread for it. After a jump the chat is read with no line too, if the list is still at its bottom.
    Effect::new(move |seen: Option<()>| {
        c.line_awaited.track();
        if new.line.get().is_some() || seen.is_some() {
            look_at_line();
        }
    });
    // Whether a message highlighted in this chat holds the list where it is (see below).
    // Only a message the list shows holds it: not one the jump shows in the thread pane (a reply,
    // or the parent of the thread opened for it).
    let holds_here = Memo::new(move |_| {
        let id = c.current.get();
        c.highlight.with(|h| match h {
            Some((chat, ts)) if *chat == id && !ops::last_jump().1 => {
                messages.with(|list| list.iter().any(|m| m.ts == *ts))
            }
            _ => false,
        })
    });
    // The message that stays in place as the list changes. Not the one the open thread is under, kept though
    // those after it are not loaded: they come between the two.
    let top_here = move |el: &web_sys::Element| {
        let top = top_row(el)?;
        let start = ops::history_start(&c.current.get_untracked()).unwrap_or(0);
        let first = (top.0 < start).then(|| top_loaded(el, start)).flatten();
        Some(anchor(top, first, f64::from(el.client_height())))
    };
    // Whether the list has lost the message it keeps in place, with all before its first one: a date, or the
    // history around a place left, has closed for a jump. Cut short, the list is where the browser has put
    // it, maybe at its end.
    let lost_place = move |el: &web_sys::Element| {
        let kept = keep.try_get_value().flatten();
        stick.try_get_untracked() == Some(false) && kept.is_some_and(|(ts, _)| row_from(el, ts).is_none())
    };
    // Where the user is in this chat, for coming back to it: after their scroll and after the list
    // has moved by itself. Not in a stretch of history, which closes when they leave, nor while the
    // place left waits for its message.
    let remember = move |el: &web_sys::Element| {
        let kept_here = stretch.try_get_untracked() == Some(false) || resumed.try_get_value() == Some(true);
        if kept_here && waiting.try_get_value() == Some(false) && adrift.try_get_value() == Some(false) {
            // A list that has come to its end without a scroll of the user's follows it from there on.
            let end = stretch.try_get_untracked() == Some(false) && below(el) < 2;
            if end && stick.try_get_untracked() == Some(false) {
                stick.set(true);
                // Or the next change would take it back to the place left.
                resuming.try_set_value(None);
            }
            let spot = (stick.try_get_untracked() == Some(false))
                .then(|| keep.try_get_value().flatten())
                .flatten();
            let id = c.current.get_untracked();
            note_line(el);
            ops::keep_feed_spot(&id, spot);
            // Near its bottom the list follows it, yet the last messages may still be out of view.
            ops::keep_short_of_end(&id, stick.try_get_untracked() == Some(true) && below(el) >= 2);
            // What came while the user was further up is read once they are at the bottom.
            if end {
                ops::read_end(c);
            }
        }
    };
    // Adrift with no jump to scroll it, the list is where the user is after all.
    let settle = move || {
        if let Some(el) = list_ref.try_get_untracked().flatten()
            && holds_here.try_get_untracked() == Some(false)
            && adrift.try_update_value(std::mem::take) == Some(true)
        {
            remember(&el);
        }
    };
    // The list may be gone by the time it runs (another view opened).
    let restore = move || {
        restoring.try_set_value(false);
        let Some(el) = list_ref.try_get_untracked().flatten() else {
            return;
        };
        // Where the browser has put a list cut after a reconnection, or in another width, is not where the
        // user scrolled.
        let rewrapped = rewrapped(&el);
        if renewing.try_update_value(std::mem::take) == Some(true) || rewrapped {
            last_top.try_set_value(Some(el.scroll_top()));
        }
        // A hidden list (the thread pane over the whole window) has no place: it gets one as it
        // shows again (see the resize observer).
        if el.client_height() == 0 {
            return;
        }
        let top = el.scroll_top();
        // A scroll whose event has not come yet (a wheel step just now) is the user's: the kept
        // message has moved by it in the view, and that is not to be undone. A step up lets go of
        // the bottom, as in `on_scroll`.
        let mut unseen = last_top.try_get_value().flatten().map_or(0, |last| top - last);
        if unseen != 0 {
            before_jump.try_set_value(None);
        }
        // One of a list cut short is the jump's: the list is where that has put it.
        if unseen != 0 && adrift.try_get_value() == Some(true) {
            adrift.try_set_value(false);
            keep.try_set_value(top_here(&el));
            unseen = 0;
        }
        // Near its end, the last messages below the view, the list follows what comes; in another width nothing
        // has come, and those are not to be taken for seen.
        let short_of_end = rewrapped && !ops::feed_at_end(&c.current.get_untracked());
        let target = if stick.try_get_untracked() == Some(true) && unseen >= 0 && !short_of_end {
            el.scroll_height() - el.client_height()
        } else if let Some(kept) = keep.try_get_value().flatten()
            && let Some(now) = row_from(&el, kept.0)
        {
            top + (now - (kept_in_view(&el, kept) - f64::from(unseen))).round() as i32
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
            keep.try_set_value(top_here(&el));
        }
        if lost_place(&el) {
            // It stays where it is now as older pages come, the message kept before among them.
            let spot = top_here(&el);
            keep.try_set_value(spot);
            adrift.try_set_value(true);
            // Nor is it at the bottom, where the user may have been before the date: what comes till the
            // jump is over is not read for that.
            if stretch.try_get_untracked() == Some(false) {
                ops::keep_feed_spot(&c.current.get_untracked(), spot);
            }
            // After a place asked for, if any, has been gone to.
            request_animation_frame(move || request_animation_frame(settle));
        } else if stick.try_get_untracked() == Some(true) {
            adrift.try_set_value(false);
        }
        remember(&el);
        new.moved.notify();
    };
    // Where the list is as the user leaves it (see `ops::on_leaving`): its last scroll event may not
    // have come. At the bottom; else the message at the top of the view, or, mid-way through a change
    // of the list, the message kept in place.
    let measure = ops::on_leaving(move || {
        let Some(el) = list_ref.try_get_untracked().flatten() else {
            return;
        };
        let kept_here = stretch.try_get_untracked() == Some(false) || resumed.try_get_value() == Some(true);
        let away = !kept_here || waiting.try_get_value() != Some(false);
        if away || el.client_height() == 0 {
            return;
        }
        let spot = match stick.try_get_untracked() {
            Some(false) if restoring.try_get_value() == Some(true) => keep.try_get_value().flatten(),
            Some(false) => top_here(&el),
            _ => None,
        };
        ops::keep_feed_spot(&c.current.get_untracked(), spot);
    });
    on_cleanup(move || ops::unmeasured(measure));
    // A message the user sends from this window, with files or not, shows at the end at once. It takes
    // the list to the bottom, wherever it was scrolled, as in Slack, and the list keeps its place while
    // it changes. So does one sent again after it failed, and one forwarded to the chat open or sent
    // from an agent's dialog, which shows once it has gone. Not a message of the user's from another
    // device, nor a scheduled one that Telemost sends: the list stays where it is read, as for those of
    // others. Nor an invitation to a call, which "Invite" of the call window sends in the background.
    let outgoing = Memo::new(move |_| {
        let id = c.current.get();
        let sending = c
            .outbox
            .with(|o| c.sent_aside.with(|a| ops::on_their_way(o, a.as_ref(), &id, None)));
        (id, sending)
    });
    Effect::new(move |seen: Option<Sending>| {
        let now = outgoing.get();
        if seen.is_some_and(|seen| just_sent(&seen, &now)) {
            // The place left is not gone back to any more, nor asked for.
            if resuming.get_value().is_some() {
                ops::drop_resume(c);
            }
            resuming.set_value(None);
            waiting.set_value(false);
            placing.update_value(|n| *n += 1);
            stick.set(true);
            // Till then it may move by itself: with the field empty for a moment, before a message refused at once
            // comes back into it, the list is taller, and the browser moves it up. That is no step up of the user's.
            last_top.set_value(None);
        }
        now
    });
    // The mark of the pinned message makes its row taller, and the list does not change with it.
    let pinned = Memo::new(move |_| {
        let id = c.current.get();
        c.snap.with(|s| s.chat(&id).and_then(|ch| ch.pinned))
    });
    Effect::new(move |_| {
        messages.track();
        outgoing.track();
        pinned.track();
        // When the loading stops, an older page has come or the start of the chat shows above.
        c.loading_older.track();
        let id = c.current.get_untracked();
        // After a reconnection the latest page has taken the place of a history that went further back,
        // up to where the user is: that is gone back to as when they come back to the chat. Not over a
        // jump, to whose message the list goes.
        // The browser cuts the list that got shorter, wherever it is kept: also at the place left the
        // list has gone back to already, which `resume` below keeps.
        let renewed = ops::take_renewed(&id) && opened.with_value(|chat| *chat == id) && !stick.get_untracked();
        if renewed && (keep.get_value().is_some() || resuming.get_value().is_some()) {
            renewing.set_value(true);
        }
        let here = renewed
            && resuming.get_value().is_none()
            && !stretch.get_untracked()
            && !ops::jump_pending(&id)
            && c.jumping.with_untracked(Option::is_none)
            && c.place.with_untracked(Option::is_none);
        if let Some(spot) = keep.get_value().filter(|_| here)
            && place_of(&id, spot) == Resume::Wait
        {
            resuming.set_value(Some(spot));
            asked.set_value(false);
            stick.set(true);
            // Kept as the place left: the bottom showing meanwhile is not where the user is, and is
            // not read (a date open till now kept no place).
            ops::keep_feed_spot(&id, Some(spot));
        }
        resume(&id);
        restoring.set_value(true);
        request_animation_frame(restore);
    });
    let heights = Heights::new(c);
    heights.on_change(move || {
        renewing.set_value(true);
        restoring.set_value(true);
        request_animation_frame(restore);
    });
    // Below a stretch of history are not the latest messages: the list never follows its bottom. As it
    // closes, the user is where it was, not where they were in the chat before it (at the bottom, to have
    // what comes read), till `restore` tells where the list is.
    Effect::new(move |was: Option<(ChatId, bool)>| {
        let now = (c.current.get(), stretch.get());
        if now.1 {
            stick.set(false);
        } else if stretch_closed(was.as_ref(), &now)
            && !stick.get_untracked()
            && let Some(spot) = keep.get_value()
        {
            ops::keep_feed_spot(&now.0, Some(spot));
            restoring.set_value(true);
            request_animation_frame(restore);
        }
        now
    });
    // A place asked for (a date jumped to, the latest messages): once the list has it, it goes
    // there, and keeps the message there as the list changes.
    let place_day = move |ts: Timestamp| {
        fn go(
            list_ref: NodeRef<html::Div>,
            ts: Timestamp,
            tries: u32,
            still: impl Fn() -> bool + Copy + 'static,
            done: impl Fn(&web_sys::Element, Timestamp) + Copy + 'static,
        ) {
            let Some(el) = list_ref.try_get_untracked().flatten().filter(|_| still()) else {
                return;
            };
            // The message itself, once the list shows it; a list that does not (a line the feed
            // leaves out) goes to the first one after it.
            if row_offset(&el, ts).is_some() {
                done(&el, ts);
            } else if tries < 30 {
                request_animation_frame(move || go(list_ref, ts, tries + 1, still, done));
            } else if let Some(row_ts) = first_row_from(&el, ts) {
                done(&el, row_ts);
            }
        }
        let number = placing.get_value();
        // Still the place asked for: no message sent since.
        let still = move || placing.try_get_value() == Some(number);
        let done = move |el: &web_sys::Element, row_ts: Timestamp| {
            if !still() {
                return;
            }
            let Ok(Some(row)) = el.query_selector(&format!(".msg[data-ts=\"{row_ts}\"]")) else {
                return;
            };
            // Its day starts at the top of the view, with the day pill over it.
            let group = row.closest(".day-group").ok().flatten().unwrap_or_else(|| row.clone());
            let shift = group.get_bounding_client_rect().top() - el.get_bounding_client_rect().top();
            el.set_scroll_top(el.scroll_top() + shift.round() as i32);
            last_top.try_set_value(Some(el.scroll_top()));
            keep.try_set_value(row_offset(el, row_ts).map(|offset| (row_ts, offset)));
            adrift.try_set_value(false);
            // Still at its bottom as the page came, the list may have begun to follow it again.
            stick.try_set(false);
            note_line(el);
            // There already, the list sends no scroll event to tell where it is.
            remember(el);
        };
        request_animation_frame(move || go(list_ref, ts, 0, still, done));
    };
    Effect::new(move |_| {
        let Some((chat, place)) = c.place.get() else { return };
        if chat != c.current.get_untracked() {
            return;
        }
        c.place.set(None);
        // Nor is a day asked for before gone to after this one.
        placing.update_value(|n| *n += 1);
        // A place asked for takes that of the place left.
        resuming.set_value(None);
        waiting.set_value(false);
        before_jump.set_value(None);
        resumed.set_value(matches!(place, ListPlace::At(..)));
        adrift.set_value(false);
        match place {
            ListPlace::At(ts, offset) => {
                stick.set(false);
                keep.set_value(Some((ts, offset)));
                restoring.set_value(true);
                request_animation_frame(move || {
                    if let Some(el) = list_ref.try_get_untracked().flatten() {
                        last_top.try_set_value(Some(el.scroll_top()));
                    }
                    restore();
                });
            }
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
                    keep.try_set_value(top_here(&el));
                    adrift.try_set_value(false);
                    // As at a day above.
                    stick.try_set(false);
                    note_line(&el);
                    remember(&el);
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
    Effect::new(move |held: Option<(ChatId, bool)>| {
        let id = c.current.get();
        c.highlight.track();
        let holds = holds_here.get();
        let was = held.as_ref().is_some_and(|(chat, held)| *chat == id && *held);
        if holds && !was {
            // A message jumped to: not the place left that the stretch was opened for.
            resumed.set_value(false);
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
                // The jump had nowhere to scroll the list cut short for it.
                let unmoved = adrift.try_get_value() == Some(true);
                if before == Some(true) || (before.is_none() || unmoved) && below < 2 {
                    stick.try_set(true);
                    restore();
                } else {
                    settle();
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
    // at its bottom. A place gone to among the messages loaded may be near an end of them too, and
    // the scroll there is not the user's.
    Effect::new(move |_| {
        c.place.track();
        let id = c.current.get();
        messages.track();
        // One of lower rows may no longer fill the list.
        heights.track();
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
            let short = short(&el);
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
                (Some((ts, _)), Some(media)) => row_from(&list, ts).is_none_or(|row| {
                    media.get_bounding_client_rect().top() - list.get_bounding_client_rect().top() < row
                }),
                _ => true,
            };
            let class = e
                .target()
                .and_then(|t| wasm_bindgen::JsCast::dyn_into::<web_sys::Element>(t).ok())
                .map(|el| el.class_name());
            if restores_on_load(class.as_deref(), stick.try_get_untracked() == Some(true), above) {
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
    // banner and the last ones go under the composer. In another width (a thread opened or closed, its
    // edge dragged) the message kept in place stays, or the bottom.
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
            // Shown again, or for the first time, or its lines wrapped anew: it goes where it would have
            // gone meanwhile, and loads what it did not while hidden, as the effect that fills it would:
            // older messages when short or at its top, newer ones of a stretch of history when short or at
            // its bottom.
            if hidden.try_update_value(std::mem::take) == Some(true) || before.is_none() || rewrapped(&list) {
                // Nobody scrolled the hidden list: where the browser puts it now (cut to a shorter
                // list) is not a scroll of the user's. But for a jump that has brought it here just now, as
                // the thread over it closed: it stays there.
                let top = list.scroll_top();
                let moved = last_top.try_get_value().flatten() != Some(top);
                let jumps =
                    holds_here.try_get_untracked() == Some(true) && ops::jump_pending(&c.current.get_untracked());
                if moved && jumps {
                    before_jump.try_set_value(None);
                    resuming.try_set_value(None);
                    waiting.try_set_value(false);
                    adrift.try_set_value(false);
                    // `restore` may have taken the list to its bottom just before the jump.
                    stick.try_set(false);
                    keep.try_set_value(top_here(&list));
                }
                last_top.try_set_value(Some(top));
                restore();
                width.try_set_value(Some(list.client_width()));
                placed.try_set_value(Some(list.scroll_top()));
                if ops::history_loaded(&c.current.get_untracked()) {
                    let short = short(&list);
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
            // A scroll whose event has not come yet may be the jump's or the user's.
            if last_top.try_get_value().flatten().is_some_and(|last| last != top) {
                before_jump.try_set_value(None);
            }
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
                let kept = top_here(&list);
                keep.try_set_value(kept);
                // The place left moves with the list: the next change would take it back there.
                if waiting.try_get_value() == Some(false) && resuming.try_get_value().flatten().is_some() {
                    resuming.try_set_value(kept);
                }
                remember(&list);
            }
            // Taken up to the top, or no longer filled, the list loads older messages, as when the
            // user scrolls there: its scroll event does not count as the user's.
            let id = c.current.get_untracked();
            let short = short(&list);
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
        new.moved.notify();
        // The browser has moved a list that changed its size, or shows again, before the resize observer ran:
        // the observer puts it in place from where it was.
        if hidden.get_value() || height.get_value().is_some_and(|h| h != el.client_height()) || rewrapped(&el) {
            return;
        }
        let top = el.scroll_top();
        let last = last_top.get_value();
        // Another chat has just come into the list, and `restore` has not put it in place yet: the browser
        // has cut the scroll of a longer one to the end of this one. The user is not there.
        if last.is_none() && restoring.get_value() {
            return;
        }
        last_top.set_value(Some(top));
        let up = last.is_some_and(|last| top < last);
        let down = last.is_some_and(|last| top > last);
        // The browser has cut a list that got shorter (the latest page in place of the history): not
        // the user's scroll.
        if (waiting.get_value() || renewing.get_value()) && restoring.get_value() {
            return;
        }
        // Nor is one cut as a date closes for a jump; the jump's own scroll, or the user's, ends that.
        if restoring.get_value() && lost_place(&el) {
            return;
        }
        if up || down {
            adrift.set_value(false);
        } else if adrift.get_value() {
            return;
        }
        // The user scrolls: the place left is not gone back to any more, nor asked for.
        if up || down {
            if resuming.get_value().is_some() {
                ops::drop_resume(c);
            }
            resuming.set_value(None);
            waiting.set_value(false);
        }
        // Near the bottom the list follows new messages. A step up lets go of it at once: in a
        // short chat the top is near the bottom too, and the list must not snap back down as an
        // older page comes. Right at the bottom it holds on, as when the last message goes away.
        // The bottom of a stretch of history is not where new messages come. Following it, the list lets
        // go only as the user scrolls up: messages coming fast land below it faster than it gets there.
        let below = el.scroll_height() - top - el.client_height();
        // Moved by the user or the jump, not by itself (`restore`) for what comes meanwhile.
        if up || down {
            before_jump.set_value(None);
        }
        let was = stick.get_untracked();
        if placed.get_value() != Some(top) {
            stick.set(!stretch.get_untracked() && follows(below, up, was));
        }
        placed.set_value(None);
        if restoring.get_value() {
            // Before `restore` the kept message moves in the view only as far as the user scrolls.
            if let (Some(last), Some((ts, offset))) = (last, keep.get_value()) {
                keep.set_value(Some((ts, offset - f64::from(top - last))));
            }
            // Let go of the bottom, the list keeps this place from now on: what comes till `restore` is
            // not in view.
            if was && !stick.get_untracked() {
                if keep.get_value().is_none() {
                    keep.set_value(top_here(&el));
                }
                remember(&el);
            }
            return;
        }
        keep.set_value(top_here(&el));
        // In a date open too, whose place is not kept: the user may read on from there to the latest ones.
        if up || down {
            note_line(&el);
        }
        remember(&el);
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
                <Feed messages=messages new_from=new.line/>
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
            // A date jumped to has its own way back to the latest messages.
            <NewBar
                new=new
                list=list_ref
                off=Signal::derive(move || stretch.get() || c.jumping.with(Option::is_some))
                placing=Signal::derive(move || restoring.try_get_value() == Some(true))
            />
        </div>
    }
}

/// A chat and the messages on their way to it: their numbers and whether they have failed.
type Sending = (ChatId, Vec<(String, bool)>);

/// Whether the user has sent one more message from this window to the chat or thread `K` open, going
/// from `was` to `now`, or sent a failed one again: not as they go to another one with messages of its
/// own on their way.
pub(crate) fn just_sent<K: PartialEq>(was: &(K, Vec<(String, bool)>), now: &(K, Vec<(String, bool)>)) -> bool {
    was.0 == now.0
        && now
            .1
            .iter()
            .any(|(id, failed)| match was.1.iter().find(|(old, _)| old == id) {
                Some((_, failed_before)) => *failed_before && !failed,
                None => true,
            })
}

/// Whether a picture of class `class` loaded puts the view back in place: as the list follows its
/// bottom (`stick`), or as it is `above` the message kept in place. Not a photo of a face: it takes
/// the place kept for it (an avatar has the size of its initials), nothing moves, and the view stays
/// where the user left it, short of the end too.
fn restores_on_load(class: Option<&str>, stick: bool, above: bool) -> bool {
    let face = class.is_some_and(|c| c.split_whitespace().any(|c| c == "avatar-img"));
    !face && (stick || above)
}

/// Whether the line "New" of `list` is in its view.
pub(super) fn line_in_view(list: &web_sys::Element) -> bool {
    let Ok(Some(line)) = list.query_selector(".new-line") else {
        return false;
    };
    let (at, view) = (line.get_bounding_client_rect(), list.get_bounding_client_rect());
    at.bottom() > view.top() && at.top() < view.bottom()
}

/// Whether the stretch of history open in a chat has closed, going from `was` to `now` (the chat and
/// whether one is open in it): not as the user goes to another chat.
fn stretch_closed(was: Option<&(ChatId, bool)>, now: &(ChatId, bool)) -> bool {
    was.is_some_and(|(chat, open)| *open && *chat == now.0) && !now.1
}

/// Whether a list `below` pixels above its bottom, scrolled `up` or not, follows its bottom, having
/// followed it (`was`) or not: near it, or at it after a step up.
fn follows(below: i32, up: bool, was: bool) -> bool {
    below < 2 || (!up && (was || below < 120))
}

/// Where a feed goes back to for the place it was left at.
#[derive(Debug, PartialEq)]
enum Resume {
    /// This message this far below the top of the view.
    At(Timestamp, f64),
    /// Its message is older than the history loaded: it is to be asked for.
    Wait,
    /// The bottom: the message is gone, and nothing came after it.
    Bottom,
}

/// Where a feed showing `shown` (by time; its loaded history starts at `start`, and is `whole` back
/// to the start of the chat) goes back to for `spot`, the message the user left at the top of the
/// view and how far below the top it was: that message, whatever came since below it; one deleted
/// meanwhile, the next one; one older than the history loaded, to be asked for.
fn resume_at(spot: (Timestamp, f64), shown: &[Message], start: Option<Timestamp>, whole: bool) -> Resume {
    let (ts, offset) = spot;
    if shown.iter().any(|m| m.ts == ts) {
        return Resume::At(ts, offset);
    }
    let first = shown.first().map(|m| m.ts);
    if !whole && start.or(first).is_none_or(|start| ts < start) {
        return Resume::Wait;
    }
    match shown.iter().find(|m| m.ts > ts) {
        Some(m) => Resume::At(m.ts, offset),
        None => Resume::Bottom,
    }
}

/// How close to the top of the list, in pixels, older messages start loading.
pub(super) const NEAR_TOP: i32 = 200;

/// The message at the top edge of the list's view and how far below the edge it starts (less than
/// zero: partly hidden above it). Not a line about a call, if there is a message after it: the end
/// of a call goes into the line of its start once an older page brings that.
pub(super) fn top_row(list: &web_sys::Element) -> Option<(Timestamp, f64)> {
    row_at_top(list, ".msg[data-ts]:not(.call-note)").or_else(|| row_at_top(list, ".msg[data-ts]"))
}

/// The same among the messages from time `start` on, if the list has any: the first of them is below the top
/// edge while one kept from before them is at it.
pub(super) fn top_loaded(list: &web_sys::Element, start: Timestamp) -> Option<(Timestamp, f64)> {
    let top = top_row(list)?;
    let first = (top.0 < start)
        .then(|| first_row_from(list, start))
        .flatten()
        .and_then(|ts| Some((ts, row_offset(list, ts)?)));
    Some(first.unwrap_or(top))
}

fn row_at_top(list: &web_sys::Element, rows: &str) -> Option<(Timestamp, f64)> {
    let rows = list.query_selector_all(rows).ok()?;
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
pub(super) fn first_row_from(list: &web_sys::Element, ts: Timestamp) -> Option<Timestamp> {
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
pub(super) fn row_offset(list: &web_sys::Element, ts: Timestamp) -> Option<f64> {
    let row = list.query_selector(&format!(".msg[data-ts=\"{ts}\"]")).ok()??;
    Some(row.get_bounding_client_rect().top() - list.get_bounding_client_rect().top())
}

/// The same of message `ts` or, when the list does not show it (deleted, or the end of a call shown
/// with its start), of the first one after it; with none after the end of a call, of the line of the
/// call. None for one older than all the list has: it may come with the next page.
pub(super) fn row_from(list: &web_sys::Element, ts: Timestamp) -> Option<f64> {
    row_offset(list, ts)
        .or_else(|| {
            first_row_from(list, 0).filter(|first| *first < ts)?;
            row_offset(list, first_row_from(list, ts)?)
        })
        .or_else(|| {
            let row = list.query_selector(&format!(".msg[data-end=\"{ts}\"]")).ok()??;
            Some(row.get_bounding_client_rect().top() - list.get_bounding_client_rect().top())
        })
}

/// How far below the top of the view message `ts`, kept `offset` below it, is to be. Its row may have got another
/// height since (the window wider, pictures hidden, another look): one now too short to reach the view from there has
/// its end in it. The one shown for a message that is gone ([`row_from`]) has its start in it.
pub(super) fn kept_in_view(list: &web_sys::Element, (ts, offset): (Timestamp, f64)) -> f64 {
    let row = list.query_selector(&format!(".msg[data-ts=\"{ts}\"], .msg[data-end=\"{ts}\"]"));
    match row.ok().flatten() {
        Some(row) => reaching(offset, row.get_bounding_client_rect().height()),
        None => offset.max(0.0),
    }
}

fn reaching(offset: f64, height: f64) -> f64 {
    // A hidden list has no heights.
    if offset + height > 0.0 || height == 0.0 {
        return offset;
    }
    (40.0 - height).min(0.0)
}

/// The message at the bottom edge of the list's view: the last one that starts above it.
pub(super) fn bottom_row(list: &web_sys::Element) -> Option<Timestamp> {
    let rows = list.query_selector_all(".msg[data-ts]").ok()?;
    let edge = list.get_bounding_client_rect().bottom();
    let row = |i| {
        rows.item(i)
            .and_then(|n| wasm_bindgen::JsCast::dyn_into::<web_sys::Element>(n).ok())
    };
    // The rows go down the list in order: the first one that starts below the edge, and the one before.
    let (mut lo, mut hi) = (0, rows.length());
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if row(mid)?.get_bounding_client_rect().top() < edge {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    row(lo.checked_sub(1)?)?.get_attribute("data-ts")?.parse().ok()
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
                        <button class="intro-title person-link" title=tr().about_channel on:click=move |_| ops::open_details(c, DetailsTab::About)>{head}</button>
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

/// What the lines of a feed share.
///
/// A signal costs each of its subscribers that runs again a pass over all the others: with one for every line,
/// a change costs the square of the messages loaded, and a chat with a long history hangs. So a line follows by
/// itself nothing that changes for all of them at once (the snapshot, the layout, the menu open): the feed does,
/// and tells each line what has changed in it ([`FeedLines`]).
#[derive(Clone, Copy)]
struct FeedCtx {
    names: Memo<mostik_core::markup::MentionNames>,
    /// What the lines show of each author, asked for by the first line of theirs.
    people: StoredValue<HashMap<UserId, ArcMemo<Option<User>>>>,
    /// What the user may do in the chat, as far as known.
    roles: StoredValue<HashMap<ChatId, ArcMemo<Option<MyRole>>>>,
}

/// Mention names for a message line: those of its feed; a line outside a feed (a pinned message,
/// the parent of a thread) follows the snapshot itself.
pub(super) fn feed_names(c: Ctx) -> Memo<mostik_core::markup::MentionNames> {
    use_context::<FeedCtx>()
        .map(|f| f.names)
        .unwrap_or_else(|| Memo::new(move |_| c.snap.with(Snapshot::mention_names)))
}

/// The memo of `key` in `shared`, made by `new` for the first line that asks.
fn shared_memo<K, T>(
    shared: Option<StoredValue<HashMap<K, ArcMemo<T>>>>,
    key: &K,
    new: impl FnOnce() -> ArcMemo<T>,
) -> Memo<T>
where
    K: Clone + Eq + std::hash::Hash + Send + Sync + 'static,
    T: Send + Sync + 'static,
{
    let known = shared.and_then(|all| all.with_value(|all| all.get(key).cloned()));
    let memo = known.unwrap_or_else(|| {
        let memo = new();
        if let Some(all) = shared {
            all.update_value(|all| {
                all.insert(key.clone(), memo.clone());
            });
        }
        memo
    });
    memo.into()
}

/// What a line shows of person `id` ([`super::avatar::face`]), one for all the lines of a feed.
pub(super) fn feed_person(c: Ctx, id: &UserId) -> Memo<Option<User>> {
    shared_memo(use_context::<FeedCtx>().map(|f| f.people), id, || {
        let id = id.clone();
        ArcMemo::new(move |_| c.snap.with(|s| s.user(&id).map(super::avatar::face)))
    })
}

/// What the user may do in chat `id`, as far as known, one for all the lines of a feed.
pub(super) fn feed_role(c: Ctx, id: &ChatId) -> Memo<Option<MyRole>> {
    shared_memo(use_context::<FeedCtx>().map(|f| f.roles), id, || {
        let id = id.clone();
        ArcMemo::new(move |_| c.snap.with(|s| s.chat(&id).and_then(|ch| ch.role)))
    })
}

/// A message: its chat and time.
type MessageKey = (ChatId, Timestamp);

/// What the user is at, and what is pinned, by message.
#[derive(Clone, PartialEq, Default)]
struct Touched {
    editing: Option<MessageKey>,
    picker: Option<MessageKey>,
    menu: Option<MessageKey>,
    highlight: Option<MessageKey>,
    pinned: Option<MessageKey>,
}

/// Which of [`Touched`] a message is.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub(super) struct Touch {
    pub(super) editing: bool,
    /// Its reaction picker is open.
    pub(super) picker: bool,
    pub(super) menu: bool,
    pub(super) highlight: bool,
    pub(super) pinned: bool,
}

impl Touched {
    /// As a list of messages of `chat` follows it: the thread pane or not.
    fn now(c: Ctx, chat: &ChatId, in_thread: bool) -> Self {
        Touched {
            // A thread's parent opens the editor where its edit was opened: in the chat or the pane.
            editing: c.editing.with(|m| {
                let m = m.as_ref()?;
                let here = m.thread_parent.is_some() || c.editing_in_thread.get() == in_thread;
                here.then(|| (m.chat_id.clone(), m.ts))
            }),
            picker: c.picker.with(|p| {
                let (chat, ts, pane) = p.as_ref()?;
                (*pane == in_thread).then(|| (chat.clone(), *ts))
            }),
            menu: c.ctx_menu.with(|m| m.as_ref()?.message()),
            highlight: c.highlight.get(),
            pinned: c
                .snap
                .with(|s| s.chat(chat).and_then(|ch| ch.pinned))
                .map(|ts| (chat.clone(), ts)),
        }
    }

    fn of(&self, chat: &ChatId, ts: Timestamp) -> Touch {
        let is = |key: &Option<MessageKey>| key.as_ref().is_some_and(|(c, t)| *t == ts && c == chat);
        Touch {
            editing: is(&self.editing),
            picker: is(&self.picker),
            menu: is(&self.menu),
            highlight: is(&self.highlight),
            pinned: is(&self.pinned),
        }
    }
}

/// What the user is at in message `ts` of `chat`, for a line outside a feed.
pub(super) fn touch_of(c: Ctx, chat: ChatId, ts: Timestamp, in_thread: bool) -> Memo<Touch> {
    Memo::new(move |_| Touched::now(c, &chat, in_thread).of(&chat, ts))
}

/// A line of a feed, as its row follows it.
#[derive(Clone, Copy, PartialEq)]
struct RowState {
    line: RwSignal<feed::FeedLine>,
    /// The line "New" goes before it.
    new: RwSignal<bool>,
    touch: RwSignal<Touch>,
    drawn: RwSignal<Drawn>,
}

type Days = Vec<feed::FeedDay<(u32, u32, u32)>>;

/// The rows of a feed and what they are told of: see [`FeedCtx`].
#[derive(Clone, Copy)]
struct FeedLines {
    days: Memo<Days>,
    new_from: Memo<Option<Timestamp>>,
    touched: Memo<Touched>,
    drawing: Memo<Drawing>,
    rows: StoredValue<HashMap<MessageKey, RowState>>,
}

impl FeedLines {
    fn new(
        days: Memo<Days>,
        new_from: Memo<Option<Timestamp>>,
        touched: Memo<Touched>,
        drawing: Memo<Drawing>,
    ) -> Self {
        let lines = FeedLines {
            days,
            new_from,
            touched,
            drawing,
            rows: StoredValue::default(),
        };
        Effect::new(move |_| lines.tell());
        Effect::new(move |_| lines.tell_touch());
        lines
    }

    /// The row of message `key`, for as long as the owner lives; `None` if the feed has no such line.
    fn row(self, key: MessageKey) -> Option<RowState> {
        let line = self.days.with_untracked(|d| feed::find_line(d, key.1).cloned())?;
        let row = RowState {
            drawn: RwSignal::new(self.drawing.with_untracked(|d| d.of(&line.msg))),
            line: RwSignal::new(line),
            new: RwSignal::new(self.new_from.get_untracked() == Some(key.1)),
            touch: RwSignal::new(self.touched.with_untracked(|t| t.of(&key.0, key.1))),
        };
        self.rows.update_value(|rows| {
            rows.insert(key.clone(), row);
        });
        on_cleanup(move || {
            // The same message may have a newer row already.
            self.rows.try_update_value(|rows| {
                if rows.get(&key) == Some(&row) {
                    rows.remove(&key);
                }
            });
        });
        Some(row)
    }

    /// Tells the rows what has changed in them. A line on its way out keeps its last message.
    fn tell(self) {
        // The layout is read first: an effect checks what it follows in the order of reading, and with the line
        // "New", which follows the layout itself, checked before it, a change of the layout alone is missed.
        self.days.with(|days| {
            let (new_from, drawing) = (self.new_from.get(), self.drawing.get());
            self.rows.with_value(|rows| {
                for ((chat, ts), row) in rows {
                    if let Some(line) = feed::find_line(days, *ts).filter(|l| l.msg.chat_id == *chat) {
                        if row.line.try_with_untracked(|was| was != line) == Some(true) {
                            row.line.try_set(line.clone());
                        }
                        put(row.drawn, drawing.of(&line.msg));
                    }
                    put(row.new, new_from == Some(*ts));
                }
            });
        });
    }

    /// Tells them which is touched. By itself: a menu opened or closed changes nothing else in them.
    fn tell_touch(self) {
        self.touched.with(|touched| {
            self.rows.with_value(|rows| {
                for ((chat, ts), row) in rows {
                    put(row.touch, touched.of(chat, *ts));
                }
            });
        });
    }
}

/// Sets `signal` of a row that may be gone to `now`, if that is new.
fn put<T: PartialEq + Send + Sync + 'static>(signal: RwSignal<T>, now: T) {
    if signal.try_with_untracked(|was| *was != now) == Some(true) {
        signal.try_set(now);
    }
}

/// Calendar day of a feed: the chat, the day and the time of its first line.
type FeedDayKey = (ChatId, (u32, u32, u32), Timestamp);

/// A feed keyed by message. In a chat messages are grouped by day, and the day badge sticks only
/// within its group, the next day pushes it out, as in Slack; threads have no days. A line is
/// built once and follows its message: a new message, a reaction or an edit elsewhere keeps the
/// text selected, the open reaction picker with its search and the editor of a message.
#[component]
pub(super) fn Feed(
    messages: Memo<Vec<Message>>,
    /// The first new message, with the line "New" before it.
    new_from: Memo<Option<Timestamp>>,
    #[prop(optional)] in_thread: bool,
) -> impl IntoView {
    let c = ctx();
    // For the lines only, through an owner of their own: what replaces the feed (a pinned message
    // shown in its place, the parent of the next thread) must not find it once it is disposed.
    let shared = FeedCtx {
        names: Memo::new(move |_| c.snap.with(Snapshot::mention_names)),
        people: StoredValue::default(),
        roles: StoredValue::default(),
    };
    let window = Memo::new(move |_| {
        // All of a day is however long the day is: 25 hours when the clocks go back.
        let of_look = |minutes: u16| match minutes {
            MAX_GROUP_MINUTES => Timestamp::MAX,
            _ => Timestamp::from(minutes) * 60_000_000,
        };
        let group = c.look.with(|l| l.now.as_ref().map(|l| of_look(l.group)));
        group.unwrap_or(GROUPING_WINDOW_MCS)
    });
    let days = Memo::new(move |_| messages.with(|list| feed::layout(list, time::day_key, window.get())));
    // A message shown as part of another line (the end of a call) has the next one marked.
    let new_from = Memo::new(move |_| {
        let from = new_from.get()?;
        days.with(|d| {
            let mut lines = d.iter().flat_map(|d| &d.lines).map(|l| l.msg.ts);
            lines.find(|ts| *ts >= from)
        })
    });
    // The line goes away fading once what it marks is read and it has been in view.
    let fading = Memo::new(move |_| {
        let key = messages.with(|list| {
            let m = list.first()?;
            Some((m.chat_id.clone(), m.thread_parent.filter(|_| in_thread)))
        });
        key.is_some_and(|key| ops::new_fading(c, &key))
    });
    let lines = FeedLines::new(
        days,
        new_from,
        Memo::new(move |_| Touched::now(c, &c.current.get(), in_thread)),
        Memo::new(move |_| {
            let of = messages.with(|list| list.first().map(|m| m.chat_id.clone()));
            Drawing::now(c, of.unwrap_or_else(|| c.current.get()))
        }),
    );
    let line = move |key: MessageKey| {
        lines.row(key).map(|row| {
            view! {
                {move || row.new.get().then(|| view! { <NewLine fading=fading/> })}
                <FeedRow row=row in_thread=in_thread/>
            }
        })
    };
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
    let today = Memo::new(move |_| time::day_key((c.now.get() * 1000.0) as Timestamp));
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
                        <DayDivider ts=first today=today/>
                        <For each=keys key=|k| k.clone() children=line/>
                    </div>
                }
            }/>
        </Provider>
    }
    .into_any()
}

/// A line of a [`Feed`]: only the parts of it that changed are built again.
#[component]
fn FeedRow(row: RowState, in_thread: bool) -> impl IntoView {
    let first = row.line.get_untracked().msg;
    if first.system.is_some() {
        return view! { <SystemRow msg=first/> }.into_any();
    }
    // A call line is small and changes when the call ends: it is simply built again.
    if first.call.is_some() {
        return (move || {
            let l = row.line.get();
            view! { <CallRow msg=l.msg end=l.call_end live=l.live_call/> }
        })
        .into_any();
    }
    let msg = Memo::new(move |_| row.line.with(|l| l.msg.clone()));
    let grouped = Memo::new(move |_| row.line.with(|l| l.grouped));
    let last = Memo::new(move |_| row.line.with(|l| l.last));
    view! { <MessageRow msg=msg grouped=grouped last=last in_thread=in_thread touch=row.touch drawn=row.drawn/> }
        .into_any()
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
    let active = {
        let chat = chat.clone();
        let url = anchor.url().to_owned();
        move || {
            c.active_calls
                .with(|a| a.get(&chat).is_some_and(|active| url.is_empty() || active == &url))
        }
    };
    // How many are in the call while it goes on, as Telemost last reported.
    let people = live.then(|| {
        let chat = chat.clone();
        let active = active.clone();
        view! {
            {move || active().then(|| in_call(c, &chat)).flatten().map(|n| view! {
                <span class="call-note-sep">"·"</span><span class="call-note-meta">{tr().in_call(n)}</span>
            })}
        }
    });
    // The button stays while the call goes on: a later end note removes it.
    let join = live.then(|| {
        view! {
            {move || active().then(|| {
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
    // The end of the call is found by its time too (see `row_from`).
    let end_ts = end.as_ref().map(|e| e.ts.to_string());
    view! {
        <div class="msg call-note" class:ended=!going class:missed=missed data-ts=msg.ts.to_string() data-end=end_ts>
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

/// A feed divider or DM row can stay mounted across midnight. Only its label follows the calendar.
pub(super) fn calendar_label(today: Memo<(u32, u32, u32)>, format: impl Fn() -> String) -> impl Fn() -> String {
    move || {
        let _ = today.get();
        format()
    }
}

/// The line of a day in the feed. Its pill opens "Jump to…", as in Slack (see `dates.rs`).
#[component]
fn DayDivider(ts: Timestamp, today: Memo<(u32, u32, u32)>) -> impl IntoView {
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
                <span>{calendar_label(today, move || time::day_label(ts))}</span>
                <Icon icon=I::ChevronDown size=14/>
            </button>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::look::tests::{bubbled, theme};

    #[test]
    fn a_message_kept_that_got_shorter_stays_in_view() {
        // As it was while any of it is seen.
        assert_eq!(reaching(-37.0, 60.0), -37.0);
        assert_eq!(reaching(12.0, 30.0), 12.0);
        // Its end, or the whole of a low one.
        assert_eq!(reaching(-800.0, 400.0), -360.0);
        assert_eq!(reaching(-800.0, 30.0), 0.0);
        assert_eq!(reaching(-800.0, 0.0), -800.0);
    }

    /// The photo of a face loading moves nothing in the feed: it does not take the view to the end
    /// (which would read the chat); a picture of a message does.
    #[test]
    fn a_face_photo_keeps_the_view_where_it_is() {
        for (class, stick, above, restores) in [
            (Some("avatar-img"), true, true, false),
            (Some("x avatar-img"), true, false, false),
            (Some("media-img"), true, false, true),
            (Some("avatar-image"), false, true, true),
            (Some("custom-emoji"), true, false, true),
            (None, false, false, false),
        ] {
            assert_eq!(
                restores_on_load(class, stick, above),
                restores,
                "{class:?} {stick} {above}"
            );
        }
    }

    /// A change of one message, the line "New" and an open menu tell the rows they are about and no other:
    /// a feed whose every row runs again hangs with a long history.
    #[test]
    fn only_the_rows_a_change_is_about_are_told_of_it() {
        Owner::new().with(|| {
            let chat = ChatId("general".into());
            let sample = mostik_core::mock::demo(0).messages.remove(0);
            let list: Vec<_> = (1..=50)
                .map(|n| Message {
                    chat_id: chat.clone(),
                    ts: n * 1_000_000,
                    reads: None,
                    ..sample.clone()
                })
                .collect();
            let messages = RwSignal::new(list);
            let (new_from, touched) = (RwSignal::new(None), RwSignal::new(Touched::default()));
            // The messages are the user's own, in a chat with somebody who has read none.
            let own = messages.with_untracked(|list| list[0].clone());
            let look = bubbled(&theme(true));
            let seen_to = |ts| Drawing::sample(&own, Some(&look), ts);
            let drawing = RwSignal::new(seen_to(0));
            let lines = FeedLines {
                days: Memo::new(move |_| {
                    messages.with(|list| feed::layout(list, |_| (2026, 12, 26), GROUPING_WINDOW_MCS))
                }),
                new_from: Memo::new(move |_| new_from.get()),
                touched: Memo::new(move |_| touched.get()),
                drawing: Memo::new(move |_| drawing.get()),
                rows: StoredValue::default(),
            };
            let runs = StoredValue::new(0);
            let rows: Vec<_> = (1..=50)
                .map(|n| lines.row((chat.clone(), n * 1_000_000)).expect("a line"))
                .collect();
            let seen: Vec<_> = rows
                .iter()
                .map(|row| {
                    let row = *row;
                    Memo::new(move |_| {
                        runs.update_value(|n| *n += 1);
                        row.drawn.track();
                        (row.line.with(|l| l.msg.text.clone()), row.new.get(), row.touch.get())
                    })
                })
                .collect();
            let told = || {
                runs.set_value(0);
                lines.tell();
                lines.tell_touch();
                seen.iter().for_each(|row| row.with(|_| ()));
                runs.get_value()
            };
            assert_eq!(told(), 50);
            assert_eq!(told(), 0);
            messages.update(|list| list[6].text = "edited".into());
            assert_eq!(told(), 1);
            assert_eq!(seen[6].with(|(text, ..)| text.clone()), "edited");
            new_from.set(Some(8_000_000));
            assert_eq!(told(), 1);
            new_from.set(Some(9_000_000));
            assert_eq!(told(), 2);
            assert!(seen[8].with(|(_, new, _)| *new) && !seen[7].with(|(_, new, _)| *new));
            touched.update(|t| t.menu = Some((chat.clone(), 3_000_000)));
            assert_eq!(told(), 1);
            assert!(seen[2].with(|(.., touch)| touch.menu && !touch.picker));
            // Another chat has a message of the same time: not this one.
            touched.update(|t| t.menu = Some((ChatId("dev".into()), 3_000_000)));
            assert_eq!(told(), 1);
            // Read up to the third, then to the fifth: two more have the other check.
            drawing.set(seen_to(3_000_000));
            assert_eq!(told(), 3);
            drawing.set(seen_to(5_000_000));
            assert_eq!(told(), 2);
            assert_eq!(rows[4].drawn.with_untracked(|d| d.read), Some(true));
            assert_eq!(rows[5].drawn.with_untracked(|d| d.read), Some(false));
            // A line on its way out keeps its last message; the one before them now ends its group.
            messages.update(|list| list.truncate(10));
            assert_eq!(told(), 1);
            assert!(rows[9].line.with_untracked(|l| l.last) && !rows[8].line.with_untracked(|l| l.last));
            assert_eq!(rows[20].line.with_untracked(|l| l.msg.ts), 21_000_000);
        });
    }

    /// With the line "New" shown, a change of a message still reaches its row: an effect that asks for the
    /// line first finds the layout, which the line follows, already up to date, and does not run.
    #[test]
    fn a_change_reaches_its_row_with_the_line_new_shown() {
        Owner::new().with(|| {
            let sample = mostik_core::mock::demo(0).messages.remove(0);
            let messages = RwSignal::new(vec![sample.clone()]);
            let days =
                Memo::new(move |_| messages.with(|list| feed::layout(list, |_| (2026, 12, 26), GROUPING_WINDOW_MCS)));
            let lines = FeedLines {
                days,
                new_from: Memo::new(move |_| days.with(|d| Some(d.first()?.lines.first()?.msg.ts))),
                touched: Memo::new(|_| Touched::default()),
                drawing: Memo::new(move |_| messages.with(|list| Drawing::sample(&list[0], None, 0))),
                rows: StoredValue::default(),
            };
            let row = lines.row((sample.chat_id.clone(), sample.ts)).expect("a line");
            assert!(row.new.get_untracked());
            let _told = ImmediateEffect::new_isomorphic(move || lines.tell());
            messages.update(|list| list[0].text = "edited".into());
            assert_eq!(row.line.with_untracked(|l| l.msg.text.clone()), "edited");
        });
    }

    #[test]
    fn a_mounted_divider_updates_when_the_day_changes() {
        Owner::new().with(|| {
            let day = RwSignal::new(1);
            let today = Memo::new(move |_| (2026, 11, day.get()));
            // The browser formatter reads the date outside Leptos.
            let label = calendar_label(today, move || {
                if day.get_untracked() == 1 {
                    tr().today
                } else {
                    tr().yesterday
                }
                .to_owned()
            });
            let shown = Memo::new(move |_| label());
            assert_eq!(shown.get(), tr().today);
            day.set(2);
            assert_eq!(shown.get(), tr().yesterday);
        });
    }

    /// A message on its way to the chat open is the user's to see at the bottom, and so is one sent again;
    /// those of another chat they go to were sent before, and one that fails or goes leaves the list where it is.
    #[test]
    fn a_message_sent_to_the_open_chat_takes_the_list_to_the_bottom() {
        let sending = |chat: &str, ids: &[(&str, bool)]| {
            let ids = ids.iter().map(|(id, failed)| ((*id).to_owned(), *failed)).collect();
            (ChatId(chat.into()), ids)
        };
        let one = sending("a", &[("1", false)]);
        assert!(just_sent(&sending("a", &[]), &one));
        assert!(just_sent(&one, &sending("a", &[("1", false), ("2", false)])));
        assert!(!just_sent(&one, &sending("a", &[("1", true)])));
        assert!(!just_sent(&one, &sending("a", &[])));
        assert!(!just_sent(&one, &sending("b", &[("3", false)])));
        // Sent again after it failed.
        assert!(just_sent(&sending("a", &[("1", true)]), &one));
        // So for a thread: not as the user goes to another one.
        let going = |thread: Timestamp| (Some(thread), vec![("4".to_owned(), false)]);
        assert!(just_sent(&(Some(1), vec![]), &going(1)));
        assert!(!just_sent(&(Some(1), vec![]), &going(2)));
    }

    /// A date closed leaves the user where it was; one left with its chat does not.
    #[test]
    fn a_stretch_closes_only_in_its_own_chat() {
        let of = |chat: &str, open| (ChatId(chat.into()), open);
        assert!(stretch_closed(Some(&of("a", true)), &of("a", false)));
        // Another one in its place, none before, another chat, the first look.
        assert!(!stretch_closed(Some(&of("a", true)), &of("a", true)));
        assert!(!stretch_closed(Some(&of("a", false)), &of("a", false)));
        assert!(!stretch_closed(Some(&of("a", true)), &of("b", false)));
        assert!(!stretch_closed(None, &of("a", false)));
    }

    fn m(ts: Timestamp) -> Message {
        Message {
            chat_id: ChatId("c".into()),
            ts,
            author: UserId("u".into()),
            text: String::new(),
            thread_parent: None,
            edited: false,
            important: false,
            reactions: vec![],
            thread: None,
            seq_no: 0,
            attachments: vec![],
            forwarded: vec![],
            call: None,
            system: None,
            media: None,
            personal_mention: false,
            reads: None,
        }
    }

    /// Messages coming faster than the list gets to its bottom do not make it let go: only a step up does.
    #[test]
    fn a_list_following_its_bottom_lets_go_only_as_the_user_scrolls_up() {
        // Moved to the bottom by itself, with three more messages come below meanwhile.
        assert!(follows(130, false, true));
        assert!(!follows(130, false, false));
        assert!(follows(80, false, false));
        assert!(!follows(80, true, true));
        // Right at the bottom it holds on.
        assert!(follows(0, true, false));
    }

    /// Back in a chat, its feed is where it was left, with what came meanwhile below, as Slack's
    /// "resume where you left off"; the message deleted, at the next one; older than the history
    /// loaded again, waiting for it to be asked for.
    #[test]
    fn a_feed_opens_again_where_it_was_left() {
        let spot = (20, -8.0);
        // Messages 40 and 50 came while the user was away.
        let shown = [m(10), m(20), m(30), m(40), m(50)];
        assert_eq!(resume_at(spot, &shown, Some(10), false), Resume::At(20, -8.0));
        // Deleted: the next one, else the bottom.
        assert_eq!(resume_at(spot, &[m(10), m(30)], Some(10), false), Resume::At(30, -8.0));
        assert_eq!(resume_at(spot, &[m(10)], Some(10), false), Resume::Bottom);
        // The latest page came again without it: it is asked for; not when the history is whole.
        assert_eq!(resume_at(spot, &[m(30), m(40)], Some(25), false), Resume::Wait);
        assert_eq!(resume_at(spot, &[], None, false), Resume::Wait);
        assert_eq!(resume_at(spot, &[m(30), m(40)], Some(25), true), Resume::At(30, -8.0));
        // A thread's parent kept alone, older than the history loaded, does not make it reach back.
        assert_eq!(resume_at(spot, &[m(5), m(30)], Some(25), false), Resume::Wait);
    }
}
