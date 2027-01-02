//! Jumping to a date in a chat, as in Slack: the day pill's menu and its calendar. A date in the
//! loaded history scrolls there. An older one opens the history from that date on with one page
//! ([`Detached`]), which then grows both ways as the user scrolls, instead of every page back to
//! it being loaded: a year back in a busy channel would be hundreds of them.

use std::cell::{Cell, RefCell};

use leptos::prelude::*;
use leptos::task::spawn_local;
use mostik_core::*;

use crate::app::drafts::DraftKey;
use crate::app::{Ctx, Detached, ListPlace};
use crate::bridge::{self, Page};
use crate::i18n::tr;

use super::chats::{
    add_page, count_deleted, cursor, history_loaded, is_deleted, leave_out_deleted, load_latest, older_retry_pause,
    read_end, set_cursor, stop_older,
};
use super::failed;
use super::threads::departures;

thread_local! {
    /// The latest part of the detached chat's feed as it was before the jump: where its loaded
    /// history started and whether that was the start of the chat. "Jump to recent" puts it back.
    static LATEST: RefCell<Option<(ChatId, Option<Timestamp>, bool)>> = const { RefCell::new(None) };
    /// The jump or newer page being asked for: the answer to an earlier one changes nothing.
    static TOKEN: Cell<u64> = const { Cell::new(0) };
    /// Newer pages that failed in a row: the next is asked for after a pause.
    static NEWER_FAILS: Cell<u32> = const { Cell::new(0) };
    /// The thread opened from the stretch open, by its chat and parent: it goes with the stretch
    /// (#84). Any other thread stays as the stretch goes (#104).
    static ON_DATE: RefCell<Option<(ChatId, Timestamp)>> = const { RefCell::new(None) };
}

/// The thread of message `parent` opens in chat `id`, from the stretch open there when `on_date`;
/// `same` when it was open already.
pub(super) fn thread_opened(id: &ChatId, parent: Timestamp, on_date: bool, same: bool) {
    ON_DATE.with_borrow_mut(|d| *d = origin(d.take(), id, parent, on_date, same));
}

/// What [`ON_DATE`] becomes, from `was`, as the thread of message `parent` of chat `id` opens: of
/// the date when opened from it; not when opened another way, even if it was open already, from
/// the date (#104); the same thread opened again from the date stays what it was.
fn origin(
    was: Option<(ChatId, Timestamp)>,
    id: &ChatId,
    parent: Timestamp,
    on_date: bool,
    same: bool,
) -> Option<(ChatId, Timestamp)> {
    match (on_date, same) {
        (false, _) => None,
        (true, true) => was,
        (true, false) => Some((id.clone(), parent)),
    }
}

/// Whether message `parent` of chat `id` is one of the stretch open there: a thread opened from it
/// goes with the stretch.
pub(super) fn on_date(c: Ctx, id: &ChatId, parent: Timestamp) -> bool {
    stretch_of(c, id).is_some_and(|to| parent <= to)
}

/// The parent of the thread open in chat `id` (or left open there) that stays however the feed
/// around it goes: a thread opened from the latest messages, from "Threads" or at start, not one
/// opened from a stretch of history.
pub(super) fn kept_parent(c: Ctx, id: &ChatId) -> Option<Timestamp> {
    let parent = if c.current.with_untracked(|cur| cur == id) {
        c.thread.get_untracked()
    } else {
        super::nav::left_thread(id)
    };
    ON_DATE.with_borrow(|on_date| not_of_date(id, parent, on_date.as_ref()))
}

/// The parent of thread `parent` open in chat `id`, unless it is the thread opened from the
/// stretch, `on_date`.
fn not_of_date(id: &ChatId, parent: Option<Timestamp>, on_date: Option<&(ChatId, Timestamp)>) -> Option<Timestamp> {
    parent.filter(|p| on_date.is_none_or(|(chat, of)| chat != id || of != p))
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
pub fn stretch_of(c: Ctx, id: &ChatId) -> Option<Timestamp> {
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
/// page back to it. Returns whether the message is there to be shown: `Some(false)` if the feed
/// has no such message (it is gone, or is a reply in a thread), `None` if the page failed or the
/// jump has been dropped.
pub(super) async fn open_message(c: Ctx, id: &ChatId, ts: Timestamp, token: u64) -> Option<bool> {
    open_from(c, id, ts, token, true).await.ok().map(|at| at.is_some())
}

/// [`open_message`] for a place the user left the chat at: a message deleted meanwhile opens at
/// the next one the page has. Returns the message opened at; none when there is none from it on,
/// an error when the page failed or the jump was dropped.
pub(super) async fn open_near(c: Ctx, id: &ChatId, ts: Timestamp, token: u64) -> Result<Option<Timestamp>, ()> {
    open_from(c, id, ts, token, false).await
}

/// Opens the history of chat `id` at its feed message `ts`, or, unless `exact`, at the next one if
/// it is gone; returns the message opened at, as [`open_near`].
async fn open_from(c: Ctx, id: &ChatId, ts: Timestamp, token: u64, exact: bool) -> Result<Option<Timestamp>, ()> {
    let mut after = ts.saturating_sub(1);
    for _ in 0..NEAR_PAGES {
        let page = page_after(c, id, after, token, tr().err_jump_message).await.ok_or(())?;
        if let Some(at) = landing(&page.messages, ts, exact) {
            open_at(c, id, after, page);
            return Ok(Some(at));
        }
        // A deleted message opens nothing, but for a place left.
        match further(&page, after, exact) {
            Some(newest) => after = newest,
            None => return Ok(None),
        }
    }
    // Still none: the place stays, rather than the bottom with all that is unread between.
    Err(())
}

/// Pages [`open_near`] goes through for the next message there is.
const NEAR_PAGES: usize = 10;

/// For a place left (not `exact`), where to look on for its next message after `page`, asked for
/// after `after`, has none: a page of deleted messages and records not shown is not the end of the
/// history while the server has more. `None` when there is nothing further.
pub(super) fn further(page: &bridge::HistoryPage, after: Timestamp, exact: bool) -> Option<Timestamp> {
    page.newest.filter(|&newest| !exact && page.more && newest > after)
}

/// Of the feed messages of a page from message `ts` on, the one to open at: `ts` itself, or, unless
/// `exact`, the first after it.
fn landing(page: &[Message], ts: Timestamp, exact: bool) -> Option<Timestamp> {
    let feed = page.iter().filter(|m| m.thread_parent.is_none()).map(|m| m.ts);
    if exact {
        return feed.into_iter().find(|&at| at == ts);
    }
    feed.filter(|&at| at >= ts).min()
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
    let left = departures(id);
    let page = super::chats::history_with_reads(c, id, Page::After(after)).await;
    if !going(token) {
        return None;
    }
    c.jumping.set(None);
    // The user has gone to another chat meanwhile, or has left this one.
    if c.current.get_untracked() != *id || departures(id) != left {
        return None;
    }
    let mut page = page.map_err(|e| failed(c, err, e)).ok()?;
    // Those deleted while it was on its way are nothing to open at.
    c.deleted
        .with_untracked(|deleted| page.messages.retain(|m| !is_deleted(deleted, m)));
    Some(page)
}

/// Shows `page` of chat `id`, asked for after `after`: as part of the latest messages if it
/// reaches them, otherwise as a stretch of its own. Returns the newest record of the stretch,
/// `None` when the page has joined the latest messages.
fn open_at(c: Ctx, id: &ChatId, after: Timestamp, page: bridge::HistoryPage) -> Option<Timestamp> {
    super::messages::confirm_found(c, &DraftKey::Chat(id.clone()), &page.sent);
    let (start, _) = latest_part(c, id);
    // The chat has records before the page: older pages go on from its oldest one.
    let earlier = page.oldest.is_some_and(|oldest| oldest <= after);
    let meets = !page.more || page.newest.zip(start).is_some_and(|(newest, start)| newest >= start);
    let (oldest, newest) = (page.oldest, page.newest);
    if meets {
        let left = leave_stretch(c);
        // One history from the page on; before the page is in, for the feed to show it (`in_history`).
        if let Some(oldest) = oldest {
            set_cursor(c, id, Some(cursor(id).map_or(oldest, |known| known.min(oldest))));
        }
        add_page(c, page.users, page.messages);
        count_deleted(c, id, &page.deleted);
        if !earlier {
            c.exhausted.update(|e| {
                e.insert(id.clone());
            });
        }
        if left.is_some() {
            close_gone(c, id);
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
    set_cursor(c, id, oldest);
    add_page(c, page.users, page.messages);
    if replaced {
        close_gone(c, id);
    }
    c.exhausted.update(|e| {
        if earlier {
            e.remove(id);
        } else {
            e.insert(id.clone());
        }
    });
    let to = newest.unwrap_or(after);
    super::chats::stretch_opened(id);
    c.detached.set(Some(Detached { chat: id.clone(), to }));
    count_deleted(c, id, &page.deleted);
    Some(to)
}

/// Removes the feed messages of chat `id` older than `start`, where its latest part begins: those
/// of a stretch, and any that pushes put between the two; not the parent of a thread that stays.
fn drop_before(c: Ctx, id: &ChatId, start: Option<Timestamp>) {
    let Some(start) = start else { return };
    let kept = kept_parent(c, id);
    c.snap.update(|s| s.messages.retain(|m| stays(m, id, start, kept)));
}

/// The same for a chat left with more loaded than it keeps, but for the user's own messages: "Sent" shows them
/// from what is loaded, and the feed only what its history holds.
pub(super) fn drop_left(c: Ctx, id: &ChatId, start: Timestamp) {
    let kept = kept_parent(c, id);
    c.snap.update(|s| {
        let me = s.me.clone();
        s.messages.retain(|m| m.author == me || stays(m, id, start, kept));
    });
}

/// Whether message `m` stays when the feed of chat `id` loses what is older than `start`: a
/// message of another chat, a reply, a newer message, or `kept`, the parent of a thread that stays.
fn stays(m: &Message, id: &ChatId, start: Timestamp, kept: Option<Timestamp>) -> bool {
    &m.chat_id != id || m.thread_parent.is_some() || m.ts >= start || kept == Some(m.ts)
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
        super::nav::drop_thread(c);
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
    ON_DATE.set(None);
    set_cursor(c, &chat, start);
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
    ON_DATE.set(None);
    true
}

/// "Jump to recent messages": from a stretch back to the bottom of the feed, as in Slack.
pub fn jump_to_recent(c: Ctx) {
    let Some(chat) = c.detached.with_untracked(|d| d.as_ref().map(|d| d.chat.clone())) else {
        return;
    };
    leave_stretch(c);
    close_gone(c, &chat);
    super::nav::keep_feed_spot(&chat, None);
    c.place.set(Some((chat, ListPlace::Bottom)));
    read_end(c);
}

/// A message is being sent to the feed of chat `chat`: it shows at the bottom, with the latest
/// messages, so a stretch open there gives way to them, and so does a jump on its way in the chat
/// open (to a date, a message or the place left): it would take the feed back up.
pub(super) fn to_recent_for(c: Ctx, chat: &ChatId, thread: Option<Timestamp>) {
    if thread.is_some() || c.current.with_untracked(|open| open != chat) {
        return;
    }
    if detached(c, chat) {
        jump_to_recent(c);
    } else {
        cancel(c);
    }
    super::chats::drop_jump_to(c, chat);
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
        let page = super::chats::history_with_reads(c, &id, Page::After(to)).await;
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
        super::messages::confirm_found(c, &DraftKey::Chat(id.clone()), &page.sent);
        add_page(c, page.users, page.messages);
        count_deleted(c, &id, &page.deleted);
        if meets {
            // The latest part goes on from the stretch: one history from the stretch's start.
            LATEST.with_borrow_mut(|l| *l = None);
            c.detached.set(None);
            leave_out_deleted(c, &id);
        } else if let Some(newest) = newest.filter(|n| *n > to) {
            c.detached.set(Some(Detached { chat: id, to: newest }));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(ts: Timestamp, thread_parent: Option<Timestamp>) -> Message {
        Message {
            chat_id: ChatId("c".into()),
            ts,
            author: UserId("u".into()),
            text: String::new(),
            thread_parent,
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

    /// The stretch of a date goes, and a thread opened from it with it (#84); a thread opened
    /// another way, from "Threads" with a parent older than the latest messages, stays (#104).
    #[test]
    fn leaving_a_date_keeps_the_parent_of_a_thread_not_opened_from_it() {
        let id = ChatId("c".into());
        let feed = [m(5, None), m(8, None), m(9, Some(5)), m(20, None)];
        let left = |kept| -> Vec<Timestamp> {
            feed.iter()
                .filter(|msg| stays(msg, &id, 10, kept))
                .map(|msg| msg.ts)
                .collect()
        };
        // From "Threads": its parent 5 stays with its reply and the latest messages.
        assert_eq!(left(Some(5)), [5, 9, 20]);
        // From the date, or none open: the date goes whole.
        assert_eq!(left(None), [9, 20]);
        // Another chat's messages stay.
        let mut other = m(1, None);
        other.chat_id = ChatId("d".into());
        assert!(stays(&other, &id, 10, None));
        // Which parent stays: not that of the thread opened from the date.
        let from_date = (id.clone(), 5);
        assert_eq!(not_of_date(&id, Some(5), Some(&from_date)), None);
        assert_eq!(not_of_date(&id, Some(5), None), Some(5));
        assert_eq!(not_of_date(&id, Some(7), Some(&from_date)), Some(7));
        assert_eq!(not_of_date(&ChatId("d".into()), Some(5), Some(&from_date)), Some(5));
        assert_eq!(not_of_date(&id, None, None), None);
    }

    /// A jump opens at its message only; a place left, deleted meanwhile, at the next one.
    #[test]
    fn a_place_left_opens_at_the_next_message_if_it_is_gone() {
        let page = [m(12, None), m(13, Some(12)), m(15, None)];
        assert_eq!(landing(&page, 12, true), Some(12));
        assert_eq!(landing(&page, 11, true), None);
        assert_eq!(landing(&page, 11, false), Some(12));
        assert_eq!(landing(&page, 14, false), Some(15));
        assert_eq!(landing(&page, 16, false), None);
    }

    /// A page of deleted messages after a place left is not the end of the history while there is
    /// more: the next page is looked at, from its newest record.
    #[test]
    fn a_place_left_looks_past_a_page_of_deleted_messages() {
        let page = |more, newest| bridge::HistoryPage {
            messages: vec![],
            users: vec![],
            more,
            oldest: Some(5),
            newest,
            peer_seen: 0,
            replies: None,
            deleted: vec![],
            sent: vec![],
        };
        assert_eq!(further(&page(true, Some(50)), 10, false), Some(50));
        // The end of the history, a jump to that very message, or no progress.
        assert_eq!(further(&page(false, Some(50)), 10, false), None);
        assert_eq!(further(&page(true, Some(50)), 10, true), None);
        assert_eq!(further(&page(true, Some(10)), 10, false), None);
        assert_eq!(further(&page(true, None), 10, false), None);
    }

    /// Whether a thread goes with the date as it closes, however it was opened: what stays of the
    /// feed given where the thread was opened from, in turn.
    #[test]
    fn a_thread_goes_with_the_date_only_if_last_opened_from_it() {
        let id = ChatId("c".into());
        let feed = [m(5, None), m(20, None)];
        // The thread of message 5 opened in turn from: the date (true) or "Threads" (false).
        let after = |opens: &[bool]| -> Vec<Timestamp> {
            let mut on_date = None;
            let mut open = None;
            for &from_date in opens {
                on_date = origin(on_date, &id, 5, from_date, open == Some(5));
                open = Some(5);
            }
            let kept = not_of_date(&id, open, on_date.as_ref());
            feed.iter()
                .filter(|msg| stays(msg, &id, 10, kept))
                .map(|msg| msg.ts)
                .collect()
        };
        // #84: opened from the date, it goes with it.
        assert_eq!(after(&[true]), [20]);
        // #104: opened from "Threads", it stays; also when it was opened from the date before.
        assert_eq!(after(&[false]), [5, 20]);
        assert_eq!(after(&[true, false]), [5, 20]);
        // Opened from "Threads", then again from the date: it stays.
        assert_eq!(after(&[false, true]), [5, 20]);
        // Another thread opened from the date is of the date.
        assert_eq!(origin(None, &id, 7, true, false), Some((id.clone(), 7)));
    }
}
