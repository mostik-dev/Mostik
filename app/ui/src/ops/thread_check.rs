//! Threads whose replies may all be gone. Telemost's count of a thread's replies is the number of
//! its last reply (`ThreadState.LastSeqNo`), deleted replies included: a thread whose only reply
//! was deleted still says "1 reply" in the feed. A small thread shown in the open chat, its replies
//! not loaded over this connection, has them asked for while its line is in view, one thread at a time, and its
//! count set to the replies there; with none left, "1 reply" goes. What a thread turned out to have is kept until a new reply, a
//! deleted one or a reconnection: the parent coming back with Telemost's count (older pages) gets
//! it at once.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};

use leptos::prelude::*;
use leptos::task::spawn_local;
use mostik_core::*;

use crate::app::Ctx;
use crate::bridge::{self, Page};

use super::threads::Thread;

/// The largest count looked at: a thread with all its replies deleted is mostly one of one or two.
pub(super) const SMALL: u32 = 2;

/// The records asked for: a small thread has fewer, deleted ones included, so the page is all of it.
const LIMIT: u32 = 10;

thread_local! {
    /// The threads asked for or waiting to be.
    static GOING: RefCell<HashSet<Thread>> = RefCell::new(HashSet::new());
    static QUEUE: RefCell<VecDeque<Thread>> = const { RefCell::new(VecDeque::new()) };
    static RUNNING: Cell<bool> = const { Cell::new(false) };
    /// What each thread asked for had: the time of its last reply then, and its replies there.
    static FOUND: RefCell<HashMap<Thread, (Timestamp, u32)>> = RefCell::new(HashMap::new());
}

/// Message `parent` of chat `chat` is in the feed with thread `t`: a count known to be too high is set
/// right. Returns whether it is one to ask about ([`check_thread`]): small and not known yet.
pub fn settle_thread(c: Ctx, chat: &ChatId, parent: Timestamp, t: &ThreadSummary) -> bool {
    if !c.live || t.reply_count == 0 || t.reply_count > SMALL {
        return false;
    }
    let thread = (chat.clone(), parent);
    // Not a parent shown outside the feed (the pinned messages): the count found would go nowhere.
    if feed_thread(c, &thread).is_none() {
        return false;
    }
    if let Some((last, live)) = FOUND.with_borrow(|f| f.get(&thread).copied())
        && last == t.last_reply_ts
    {
        if live < t.reply_count {
            set_count(c, &thread, Some(t.reply_count), None, live);
        }
        return false;
    }
    true
}

/// The line of thread `thread`, with summary `t`, is in view: a small one not known yet is asked for, after
/// those asked for before.
pub fn check_thread(c: Ctx, thread: Thread, t: &ThreadSummary) {
    // Replies known over this connection (the thread has been open) give the count already; one loaded
    // before may have been deleted since.
    if !settle_thread(c, &thread.0, thread.1, t)
        || super::thread_faces::confirmed(c, &thread) >= t.reply_count
        || !c.online.get_untracked()
        || !GOING.with_borrow_mut(|g| g.insert(thread.clone()))
    {
        return;
    }
    QUEUE.with_borrow_mut(|q| q.push_back(thread));
    if !RUNNING.replace(true) {
        spawn_local(run(c));
    }
}

async fn run(c: Ctx) {
    while let Some(thread) = QUEUE.with_borrow_mut(VecDeque::pop_front) {
        // Out of view meanwhile, or the connection lost: asked again when it shows, or as it comes back.
        if !super::thread_faces::in_view(c, &thread) || !c.online.get_untracked() {
            GOING.with_borrow_mut(|g| g.remove(&thread));
            continue;
        }
        // The counts when asked, each list its own: one changed meanwhile (a reply came) is left.
        // A parent gone from the feed meanwhile is not asked for.
        let Some(feed) = feed_thread(c, &thread) else {
            GOING.with_borrow_mut(|g| g.remove(&thread));
            continue;
        };
        let followed = c.threads.with_untracked(|l| {
            l.iter()
                .find(|t| t.parent.chat_id == thread.0 && t.parent.ts == thread.1)
                .and_then(|t| t.parent.thread.as_ref().map(|s| s.reply_count))
        });
        let faces = super::thread_faces::Asked::new(&thread, feed.0, feed.1);
        let connection = super::chats::connection_mark();
        let page = bridge::history(&thread.0.0, Page::Latest, Some(thread.1), Some(LIMIT), false).await;
        GOING.with_borrow_mut(|g| g.remove(&thread));
        // Asked over a connection gone: over the new one again, as its line in view is.
        if connection != super::chats::connection_mark() {
            if c.online.get_untracked() && GOING.with_borrow_mut(|g| g.insert(thread.clone())) {
                QUEUE.with_borrow_mut(|q| q.push_back(thread));
            } else {
                super::thread_faces::reconsider(c, &thread);
            }
            continue;
        }
        // A failure is asked again when the message shows again; the faces under it waited for it.
        let Ok(page) = page else {
            super::thread_faces::reconsider(c, &thread);
            continue;
        };
        // A reply that came or went meanwhile: the page may not have it. Asked again, if still small.
        let now = feed_thread(c, &thread);
        // The page has who replied too: the faces under the message need no page of their own.
        if now == Some(feed) {
            super::thread_faces::checked(c, &faces, &page);
        }
        if page.more {
            continue;
        }
        let live = page.messages.len() as u32;
        if now != Some(feed) {
            if now.is_some_and(|(count, _)| (1..=SMALL).contains(&count))
                && GOING.with_borrow_mut(|g| g.insert(thread.clone()))
            {
                QUEUE.with_borrow_mut(|q| q.push_back(thread));
            }
            continue;
        }
        let (count, last) = feed;
        FOUND.with_borrow_mut(|f| f.insert(thread.clone(), (last, live)));
        if live < count {
            set_count(c, &thread, Some(count), followed, live);
        }
    }
    RUNNING.set(false);
}

/// Notes what thread `thread` turned out to have, as [`run`] does.
#[cfg(test)]
pub(super) fn set_found(thread: Thread, last: Timestamp, live: u32) {
    FOUND.with_borrow_mut(|f| f.insert(thread, (last, live)));
}

/// Whether what thread `thread` turned out to have is known.
#[cfg(test)]
pub(super) fn is_found(thread: &Thread) -> bool {
    FOUND.with_borrow(|f| f.contains_key(thread))
}

/// Whether thread `thread` is asked for or waiting to be.
pub(super) fn going(thread: &Thread) -> bool {
    GOING.with_borrow(|g| g.contains(thread))
}

/// A reply of the thread of message `parent` was deleted: what was found there no longer holds.
pub(super) fn forget(chat: &ChatId, parent: Timestamp) {
    FOUND.with_borrow_mut(|f| f.remove(&(chat.clone(), parent)));
}

/// A new connection: replies may have gone while there was none.
pub(super) fn forget_all() {
    FOUND.with_borrow_mut(HashMap::clear);
}

/// The count and the time of the last reply of the thread as the feed shows it.
fn feed_thread(c: Ctx, (chat, parent): &Thread) -> Option<(u32, Timestamp)> {
    c.snap.with_untracked(|s| {
        s.messages
            .iter()
            .find(|m| &m.chat_id == chat && m.ts == *parent && m.thread_parent.is_none())
            .and_then(|m| m.thread.as_ref())
            .map(|t| (t.reply_count, t.last_reply_ts))
    })
}

/// The thread has `live` replies: the feed's count, if still `feed`, and the followed thread's, if
/// still `followed`, are set to it.
fn set_count(c: Ctx, (chat, parent): &Thread, feed: Option<u32>, followed: Option<u32>, live: u32) {
    if let Some(count) = feed {
        c.snap.try_maybe_update(|s| {
            let t = s
                .messages
                .iter_mut()
                .find(|m| &m.chat_id == chat && m.ts == *parent && m.thread_parent.is_none())
                .and_then(|m| m.thread.as_mut())
                .filter(|t| t.reply_count == count);
            let changed = t.is_some();
            if let Some(t) = t {
                t.reply_count = live;
            }
            (changed, ())
        });
    }
    if let Some(count) = followed {
        c.threads.try_maybe_update(|l| {
            let t = l
                .iter_mut()
                .find(|t| &t.parent.chat_id == chat && t.parent.ts == *parent)
                .filter(|t| t.parent.thread.as_ref().is_some_and(|s| s.reply_count == count));
            let changed = t.is_some();
            if let Some(t) = t {
                if let Some(s) = t.parent.thread.as_mut() {
                    s.reply_count = live;
                }
                t.unread = t.unread.min(live);
            }
            (changed, ())
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::{chats, thread_faces};

    /// A small thread in view is asked about once over each connection, also with its reply loaded before the
    /// connection was lost: it may have been deleted since. Not offline, nor with its replies come over this
    /// connection.
    #[test]
    fn a_small_thread_in_view_is_asked_about_over_each_connection() {
        let owner = Owner::new();
        owner.set();
        std::mem::forget(owner);
        let c = crate::app::new_ctx(true, 1280.0, 0.0);
        // Nothing goes out in a test: only what is asked for is looked at.
        RUNNING.set(true);
        let asked = |t: &ThreadSummary, thread: &Thread| {
            check_thread(c, thread.clone(), t);
            GOING.with_borrow_mut(HashSet::clear);
            QUEUE.with_borrow_mut(std::mem::take) == [thread.clone()]
        };
        let mut s = mostik_core::mock::demo(0);
        let mut parent = s.messages[0].clone();
        let summary = ThreadSummary {
            reply_count: 1,
            last_reply_ts: 40,
            participants: vec![],
        };
        (parent.ts, parent.thread_parent, parent.thread) = (10, None, Some(summary.clone()));
        let reply = Message {
            ts: 40,
            thread_parent: Some(10),
            thread: None,
            ..parent.clone()
        };
        let thread = (parent.chat_id.clone(), 10);
        s.messages = vec![parent, reply.clone()];
        c.snap.set(s);
        c.online.set(false);
        assert!(!asked(&summary, &thread));
        c.online.set(true);
        assert!(asked(&summary, &thread));
        set_found(thread.clone(), 40, 1);
        assert!(!asked(&summary, &thread));
        chats::forget_fresh(c);
        assert!(asked(&summary, &thread));
        thread_faces::came(c, &thread, &reply.author, 40, None);
        assert!(!asked(&summary, &thread));
    }
}
