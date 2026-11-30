//! Threads whose replies may all be gone. Telemost's count of a thread's replies is the number of
//! its last reply (`ThreadState.LastSeqNo`), deleted replies included: a thread whose only reply
//! was deleted still says "1 reply" in the feed. A small thread shown in the open chat, its replies
//! not loaded, has them asked for, one thread at a time, and its count set to the replies there;
//! with none left, "1 reply" goes. What a thread turned out to have is kept until a new reply, a
//! deleted one or a reconnection: the parent coming back with Telemost's count (older pages) gets
//! it at once.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};

use leptos::prelude::*;
use leptos::task::spawn_local;
use mostik_core::*;

use crate::app::Ctx;
use crate::bridge::{self, Page};

/// The largest count looked at: a thread with all its replies deleted is mostly one of one or two.
const SMALL: u32 = 2;

/// The records asked for: a small thread has fewer, deleted ones included, so the page is all of it.
const LIMIT: u32 = 10;

/// A thread: its chat and parent.
type Thread = (ChatId, Timestamp);

thread_local! {
    /// The threads asked for or waiting to be.
    static GOING: RefCell<HashSet<Thread>> = RefCell::new(HashSet::new());
    static QUEUE: RefCell<VecDeque<Thread>> = const { RefCell::new(VecDeque::new()) };
    static RUNNING: Cell<bool> = const { Cell::new(false) };
    /// What each thread asked for had: the time of its last reply then, and its replies there.
    static FOUND: RefCell<HashMap<Thread, (Timestamp, u32)>> = RefCell::new(HashMap::new());
}

/// Message `parent` of chat `chat` shows thread `t` in the feed: a count known to be too high is
/// set right; a small one not known yet is asked for, after those asked for before.
pub fn check_thread(c: Ctx, chat: ChatId, parent: Timestamp, t: &ThreadSummary) {
    if !c.live || t.reply_count == 0 || t.reply_count > SMALL {
        return;
    }
    let thread = (chat, parent);
    // Not a parent shown outside the feed (the pinned messages): the count found would go nowhere.
    if feed_thread(c, &thread).is_none() {
        return;
    }
    if let Some((last, live)) = FOUND.with_borrow(|f| f.get(&thread).copied())
        && last == t.last_reply_ts
    {
        if live < t.reply_count {
            set_count(c, &thread, Some(t.reply_count), None, live);
        }
        return;
    }
    // Replies loaded (the thread has been open) give the count already.
    let loaded = c.snap.with_untracked(|s| {
        s.messages
            .iter()
            .filter(|m| m.chat_id == thread.0 && m.thread_parent == Some(parent))
            .count() as u32
    });
    if loaded >= t.reply_count || !c.online.get_untracked() || !GOING.with_borrow_mut(|g| g.insert(thread.clone())) {
        return;
    }
    QUEUE.with_borrow_mut(|q| q.push_back(thread));
    if !RUNNING.replace(true) {
        spawn_local(run(c));
    }
}

async fn run(c: Ctx) {
    while let Some(thread) = QUEUE.with_borrow_mut(VecDeque::pop_front) {
        // A chat left meanwhile: asked again when it shows.
        if c.current.with_untracked(|cur| cur != &thread.0) {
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
        let page = bridge::history(&thread.0.0, Page::Latest, Some(thread.1), Some(LIMIT)).await;
        GOING.with_borrow_mut(|g| g.remove(&thread));
        // A failure is asked again when the message shows again.
        let Ok(page) = page else { continue };
        if page.more {
            continue;
        }
        let live = page.messages.len() as u32;
        // A reply that came or went meanwhile: the page may not have it. Asked again, if still small.
        let now = feed_thread(c, &thread);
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
