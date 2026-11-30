//! Jumping to a date in a chat, as in Slack: the day pill's menu and its calendar. A date in the
//! loaded history scrolls there. An older one opens the history from that date on with one page
//! ([`Detached`]), which then grows both ways as the user scrolls, instead of every page back to
//! it being loaded: a year back in a busy channel would be hundreds of them.

use std::cell::{Cell, RefCell};

use leptos::prelude::*;
use leptos::task::spawn_local;
use mostik_core::*;

use crate::app::{Ctx, Detached, ListPlace};
use crate::bridge::{self, Page};
use crate::i18n::tr;

use super::chats::{
    add_page, cursor, history_loaded, load_latest, older_retry_pause, read_in_sight, set_cursor, stop_older,
};
use super::failed;

thread_local! {
    /// The latest part of the detached chat's feed as it was before the jump: where its loaded
    /// history started and whether that was the start of the chat. "Jump to recent" puts it back.
    static LATEST: RefCell<Option<(ChatId, Option<Timestamp>, bool)>> = const { RefCell::new(None) };
    /// The jump or newer page being asked for: the answer to an earlier one changes nothing.
    static TOKEN: Cell<u64> = const { Cell::new(0) };
    /// Newer pages that failed in a row: the next is asked for after a pause.
    static NEWER_FAILS: Cell<u32> = const { Cell::new(0) };
}

/// Drops the jump or newer page being asked for, with its spinner.
fn cancel(c: Ctx) {
    TOKEN.set(TOKEN.get() + 1);
    if c.jumping.with_untracked(Option::is_some) {
        c.jumping.set(None);
    }
    stop_newer(c);
}

/// Newer pages of the stretch stop: their spinner goes, and failures count from none again.
fn stop_newer(c: Ctx) {
    NEWER_FAILS.set(0);
    if c.loading_newer.get_untracked() {
        c.loading_newer.set(false);
    }
}

/// Starts asking for a jump or a newer page; returns its token. A later jump, to a date or a
/// message, and leaving the chat drop it.
pub(super) fn begin(c: Ctx) -> u64 {
    cancel(c);
    TOKEN.get()
}

/// Drops the jump on its way, if any, even one still waiting for the latest page before its
/// spinner shows: one to a message already shown has taken its place.
pub(super) fn drop_jump(c: Ctx) {
    cancel(c);
}

/// Whether the jump or newer page `token` is still being asked for.
pub(super) fn going(token: u64) -> bool {
    TOKEN.get() == token
}

/// Where the loaded latest part of chat `id` starts and whether it is the whole history.
fn latest_part(c: Ctx, id: &ChatId) -> (Option<Timestamp>, bool) {
    LATEST
        .with_borrow(|l| {
            l.as_ref()
                .filter(|(chat, ..)| chat == id)
                .map(|(_, start, whole)| (*start, *whole))
        })
        .unwrap_or_else(|| (cursor(id), c.exhausted.with_untracked(|e| e.contains(id))))
}

/// The newest record of the stretch open in chat `id`, if there is one.
fn stretch_of(c: Ctx, id: &ChatId) -> Option<Timestamp> {
    c.detached
        .with_untracked(|d| d.as_ref().filter(|d| &d.chat == id).map(|d| d.to))
}

/// Whether chat `id` shows a stretch of its history instead of its latest messages.
pub(super) fn detached(c: Ctx, id: &ChatId) -> bool {
    stretch_of(c, id).is_some()
}

/// Whether the stretch open in chat `id` hides its message `ts`: one of the latest messages,
/// loaded below it.
pub(super) fn hides(c: Ctx, id: &ChatId, ts: Timestamp) -> bool {
    stretch_of(c, id).is_some_and(|to| ts > to)
}

/// Where the list of chat `id` goes for a jump to `from` (the very beginning with `None`), among
/// the feed messages up to `to`: to the day of the first one from that time on; past the last
/// one, to the bottom.
fn place_for(c: Ctx, id: &ChatId, from: Option<Timestamp>, to: Option<Timestamp>) -> ListPlace {
    let Some(from) = from else { return ListPlace::Top };
    c.snap
        .with_untracked(|s| {
            s.messages
                .iter()
                .filter(|m| &m.chat_id == id && m.thread_parent.is_none())
                .map(|m| m.ts)
                .filter(|&ts| ts >= from && to.is_none_or(|to| ts <= to))
                .min()
        })
        .map_or(ListPlace::Bottom, ListPlace::Day)
}

/// Jumps the feed of chat `id` to the day starting at `from` (a local midnight), or to the very
/// beginning of the chat with `None`.
pub fn jump_to_date(c: Ctx, id: ChatId, from: Option<Timestamp>) {
    if c.detached.with_untracked(|d| d.as_ref().is_some_and(|d| d.chat != id))
        && let Some(chat) = leave_stretch(c)
    {
        close_gone(c, &chat);
    }
    let token = begin(c);
    let place = |c: Ctx, to| c.place.set(Some((id.clone(), place_for(c, &id, from, to))));
    // The latest part has that day: back to it, if the jump is made from a stretch.
    let (start, whole) = latest_part(c, &id);
    let in_latest = whole || from.zip(start).is_some_and(|(from, start)| from >= start);
    if !c.live || (in_latest && history_loaded(&id)) {
        let left = leave_stretch(c);
        place(c, None);
        if let Some(chat) = left {
            close_gone(c, &chat);
            read_in_sight(c);
        }
        return;
    }
    // So does the stretch open.
    if let Some(to) = stretch_of(c, &id) {
        let (start, whole) = (cursor(&id), c.exhausted.with_untracked(|e| e.contains(&id)));
        let inside = match from {
            None => whole,
            Some(from) => from <= to && (whole || start.is_some_and(|start| from >= start)),
        };
        if inside {
            return place(c, Some(to));
        }
    }
    // The page from that day on, behind the last record before it.
    let after = from.map_or(0, |from| from.saturating_sub(1));
    spawn_local(async move {
        if let Some(page) = page_after(c, &id, after, token, tr().err_jump).await {
            let to = open_at(c, &id, after, page);
            c.place.set(Some((id.clone(), place_for(c, &id, from, to))));
        }
    });
}

/// Opens the history of chat `id` at its feed message `ts`, which the feed does not have, for the
/// jump `token` ([`begin`]): with one page from the message on, as for a date, instead of every
/// page back to it. Returns whether the message is there to be shown: not if it is gone, the
/// page failed or the jump has been dropped.
pub(super) async fn open_message(c: Ctx, id: &ChatId, ts: Timestamp, token: u64) -> bool {
    let after = ts.saturating_sub(1);
    let Some(page) = page_after(c, id, after, token, tr().err_jump_message).await else {
        return false;
    };
    // A deleted message opens nothing.
    if !page.messages.iter().any(|m| m.ts == ts && m.thread_parent.is_none()) {
        return false;
    }
    open_at(c, id, after, page);
    true
}

/// Asks for the page of chat `id` after `after` for the jump `token`, with a spinner over the
/// feed. `None` when the jump has been dropped meanwhile, the user has gone to another chat or the
/// page has failed (`err` in a toast then).
async fn page_after(
    c: Ctx,
    id: &ChatId,
    after: Timestamp,
    token: u64,
    err: &'static str,
) -> Option<bridge::HistoryPage> {
    c.jumping.set(Some(id.clone()));
    // The page joins the latest part only when that is loaded.
    if !history_loaded(id) {
        load_latest(c, id).await;
        if !going(token) {
            return None;
        }
        if !history_loaded(id) {
            c.jumping.set(None);
            return None;
        }
    }
    let page = bridge::history(&id.0, Page::After(after), None, None).await;
    if !going(token) {
        return None;
    }
    c.jumping.set(None);
    // The user has gone to another chat meanwhile.
    if c.current.get_untracked() != *id {
        return None;
    }
    page.map_err(|e| failed(c, err, e)).ok()
}

/// Shows `page` of chat `id`, asked for after `after`: as part of the latest messages if it
/// reaches them, otherwise as a stretch of its own. Returns the newest record of the stretch,
/// `None` when the page has joined the latest messages.
fn open_at(c: Ctx, id: &ChatId, after: Timestamp, page: bridge::HistoryPage) -> Option<Timestamp> {
    let (start, _) = latest_part(c, id);
    // The chat has records before the page: older pages go on from its oldest one.
    let earlier = page.oldest.is_some_and(|oldest| oldest <= after);
    let meets = !page.more || page.newest.zip(start).is_some_and(|(newest, start)| newest >= start);
    let (oldest, newest) = (page.oldest, page.newest);
    if meets {
        let left = leave_stretch(c);
        add_page(c, page.users, page.messages);
        // One history from the page on.
        if let Some(oldest) = oldest {
            set_cursor(id, Some(cursor(id).map_or(oldest, |known| known.min(oldest))));
        }
        if !earlier {
            c.exhausted.update(|e| {
                e.insert(id.clone());
            });
        }
        if left.is_some() {
            close_gone(c, id);
            read_in_sight(c);
        }
        return None;
    }
    let replaced = match stretch_of(c, id) {
        // Another stretch in its place.
        Some(_) => {
            drop_before(c, id, start);
            true
        }
        None => {
            let whole = c.exhausted.with_untracked(|e| e.contains(id));
            LATEST.with_borrow_mut(|l| *l = Some((id.clone(), cursor(id), whole)));
            false
        }
    };
    // An older page on its way belongs to the latest part.
    stop_older(c, id);
    add_page(c, page.users, page.messages);
    if replaced {
        close_gone(c, id);
    }
    set_cursor(id, oldest);
    c.exhausted.update(|e| {
        if earlier {
            e.remove(id);
        } else {
            e.insert(id.clone());
        }
    });
    let to = newest.unwrap_or(after);
    c.detached.set(Some(Detached { chat: id.clone(), to }));
    Some(to)
}

/// Removes the feed messages of chat `id` older than `start`, where its latest part begins: those
/// of a stretch, and any that pushes put between the two.
fn drop_before(c: Ctx, id: &ChatId, start: Option<Timestamp>) {
    let Some(start) = start else { return };
    c.snap.update(|s| {
        s.messages
            .retain(|m| &m.chat_id != id || m.thread_parent.is_some() || m.ts >= start)
    });
}

/// Once the feed of chat `id` has lost messages to a stretch closed or replaced: the thread of one
/// no longer there, and its editor, close with it. The pane would stay empty with its reply
/// field, sending to a thread out of sight. What was typed stays in the drafts.
fn close_gone(c: Ctx, id: &ChatId) {
    let there = |ts: Timestamp| {
        c.snap.with_untracked(|s| {
            s.messages
                .iter()
                .any(|m| &m.chat_id == id && m.ts == ts && m.thread_parent.is_none())
        })
    };
    if c.current.with_untracked(|cur| cur == id) && c.thread.get_untracked().is_some_and(|parent| !there(parent)) {
        c.thread.set(None);
    }
    let edit_gone = c.editing.with_untracked(|e| {
        e.as_ref()
            .is_some_and(|m| &m.chat_id == id && m.thread_parent.is_none() && !there(m.ts))
    });
    if edit_gone {
        c.editing.set(None);
    }
}

/// Closes the stretch open, if any: the feed goes back to the latest messages as they were
/// loaded. Returns its chat, which [`close_gone`] is for once the feed is complete.
fn leave_stretch(c: Ctx) -> Option<ChatId> {
    let Detached { chat, .. } = c.detached.get_untracked()?;
    cancel(c);
    let (start, whole) = latest_part(c, &chat);
    LATEST.with_borrow_mut(|l| *l = None);
    stop_older(c, &chat);
    drop_before(c, &chat, start);
    set_cursor(&chat, start);
    c.exhausted.update(|e| {
        if whole {
            e.insert(chat.clone());
        } else {
            e.remove(&chat);
        }
    });
    c.detached.set(None);
    Some(chat)
}

/// Leaving the chat or jumping to a message: a jump on its way is dropped and the stretch, if
/// any, closed.
pub(super) fn end_jump(c: Ctx) {
    cancel(c);
    if let Some(chat) = leave_stretch(c) {
        close_gone(c, &chat);
    }
}

/// The history of chat `id` has been replaced with its latest page: a stretch open in it is gone
/// with nothing to put back, and so are a thread and an edit of its messages. Returns whether
/// there was one. Its newer pages stop, but a jump on its
/// way goes on from the new latest page: it may be the jump that asked for that page, after a
/// reconnection.
pub(super) fn forget_stretch(c: Ctx, id: &ChatId) -> bool {
    if !detached(c, id) {
        return false;
    }
    stop_newer(c);
    LATEST.with_borrow_mut(|l| *l = None);
    c.detached.set(None);
    close_gone(c, id);
    true
}

/// "Jump to recent messages": from a stretch back to the bottom of the feed, as in Slack.
pub fn jump_to_recent(c: Ctx) {
    let Some(chat) = c.detached.with_untracked(|d| d.as_ref().map(|d| d.chat.clone())) else {
        return;
    };
    leave_stretch(c);
    close_gone(c, &chat);
    c.place.set(Some((chat, ListPlace::Bottom)));
    read_in_sight(c);
}

/// A message is being sent to the feed of chat `chat`: it shows at the bottom, with the latest
/// messages, so a stretch open there gives way to them.
pub(super) fn to_recent_for(c: Ctx, chat: &ChatId, thread: Option<Timestamp>) {
    if thread.is_none() && detached(c, chat) {
        jump_to_recent(c);
    }
}

/// Loads the next newer page of the stretch open in the current chat, as the user scrolls down to
/// its end. Once it meets the latest messages the stretch joins them: the feed is one again.
pub fn load_newer(c: Ctx) {
    let id = c.current.get_untracked();
    let Some(to) = stretch_of(c, &id) else { return };
    if !c.live || c.loading_newer.get_untracked() || c.jumping.with_untracked(Option::is_some) {
        return;
    }
    let fails = NEWER_FAILS.get();
    let token = begin(c);
    NEWER_FAILS.set(fails);
    c.loading_newer.set(true);
    spawn_local(async move {
        let page = bridge::history(&id.0, Page::After(to), None, None).await;
        if !going(token) {
            return;
        }
        if stretch_of(c, &id) != Some(to) {
            return c.loading_newer.set(false);
        }
        let page = match page {
            Ok(page) => page,
            // No toast: asked again after a pause while the stretch is open, as older pages are.
            // The spinner stays till then: without it the list would ask again in the next frame,
            // and a chat that keeps failing (the user removed from it) would be asked in a loop.
            Err(e) => {
                leptos::logging::warn!("newer page: {e}");
                let fails = NEWER_FAILS.get() + 1;
                NEWER_FAILS.set(fails);
                set_timeout(
                    move || {
                        if going(token) {
                            c.loading_newer.set(false);
                            load_newer(c);
                        }
                    },
                    older_retry_pause(fails),
                );
                return;
            }
        };
        c.loading_newer.set(false);
        NEWER_FAILS.set(0);
        let (start, _) = latest_part(c, &id);
        let meets = !page.more || page.newest.zip(start).is_some_and(|(newest, start)| newest >= start);
        let newest = page.newest;
        add_page(c, page.users, page.messages);
        if meets {
            // The latest part goes on from the stretch: one history from the stretch's start.
            LATEST.with_borrow_mut(|l| *l = None);
            c.detached.set(None);
            read_in_sight(c);
        } else if let Some(newest) = newest.filter(|n| *n > to) {
            c.detached.set(Some(Detached { chat: id, to: newest }));
        }
    });
}
