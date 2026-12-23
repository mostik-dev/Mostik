//! Messages in the snapshot: adding, replacing and removing them with the thread and unread
//! counters, the section order, and what a message sent again keeps from the known one.

use leptos::prelude::*;
use mostik_core::*;

use crate::app::Ctx;

use super::chats::{loaded_from, mark_read};
use super::threads::{departed, track_thread};

/// Inserts or replaces a message; keeps the thread and unread counters up to date.
pub fn upsert(c: Ctx, m: Message, author: Option<User>) {
    upsert_pushed(c, m, author, false);
}

/// [`upsert`] of a pushed message, `changed` after it was sent (edited, marked important or not):
/// like an edit, it is no new message, though only an edit shows.
pub fn upsert_pushed(c: Ctx, m: Message, author: Option<User>, changed: bool) {
    let change = changed || m.edited;
    // One on its way as the user left the chat.
    if c.snap.with_untracked(|s| departed(s, &m.chat_id)) {
        return;
    }
    if change {
        super::chats::note_change(&m);
    }
    let open_thread = super::nav::visible_thread(c);
    // Further up the feed the user does not see it come: it is unread till they are at the bottom, if
    // that reads it, or till they mark it read with "Mark as read on open" off.
    let read_on_open = c.settings.with_untracked(|s| s.mark_read_on_open);
    let viewing = reading(c, &m.chat_id) && super::nav::feed_at_end(&m.chat_id);
    let start = loaded_from(&m);
    let mut shown = true;
    let mut added = false;
    // The last reply of the thread before this one, for what was found of its faces.
    let mut before = None;
    c.snap.update(|s| {
        // A push carries the author's current name and photo: they replace a stand-in like
        // "Unknown user" and an old picture.
        if let Some(a) = author {
            s.learn_author(a);
        }
        let known = s.messages.iter().position(|x| x.chat_id == m.chat_id && x.ts == m.ts);
        if change && m.author != s.me {
            if let Some(parent) = m.thread_parent {
                let seq = known.map_or(m.seq_no, |i| s.messages[i].seq_no.max(m.seq_no));
                // One seen as it came is not counted, nor is its mention.
                let counted = !super::threads::uncounted(&(m.chat_id.clone(), parent)).contains(&seq);
                c.threads.update(|list| {
                    if let Some(t) = list
                        .iter_mut()
                        .find(|t| t.parent.chat_id == m.chat_id && t.parent.ts == parent)
                    {
                        t.edit_mention(m.ts, seq, m.personal_mention && counted);
                    }
                });
            } else {
                edit_mention(s, known, &m);
            }
        }
        if let Some(i) = known {
            apply::merge_pushed(&mut s.messages[i], &m);
            return;
        }
        if let Some(parent) = m.thread_parent {
            before = s
                .messages
                .iter()
                .find(|x| x.chat_id == m.chat_id && x.ts == parent && x.thread_parent.is_none())
                .and_then(|x| x.thread.as_ref())
                .map(|t| t.last_reply_ts);
        }
        added = apply::add_message(s, &m, viewing, start, change);
        shown = added;
    });
    // A change to a message outside the feed: the message itself, or the thread of a parent that
    // is not loaded. A copy asked for alone (a pinned one) is asked for again.
    let outside = match m.thread_parent {
        None => (!shown).then_some(m.ts),
        Some(parent) => (!is_loaded(c, &m.chat_id, parent)).then_some(parent),
    };
    if let Some(ts) = outside {
        c.older_changed.set(Some((m.chat_id.clone(), ts)));
    }
    if !shown {
        return;
    }
    if let Some(parent) = m.thread_parent
        && added
        && !change
    {
        track_thread(c, &m, parent);
        super::thread_faces::came(c, &(m.chat_id.clone(), parent), &m.author, m.ts, before);
    }
    let viewing_reply = m.thread_parent.is_some() && open_thread == m.thread_parent;
    let seen = viewing
        || reading(c, &m.chat_id)
            && c.snap
                .with_untracked(|s| s.chat(&m.chat_id).is_none_or(|ch| ch.unread == 0));
    // Not before the latest page of the chat has come over this connection, also for a reply in the
    // thread open: Telemost would hear that what is missing in the feed is read too (see `read_feed`).
    let loaded = super::chats::history_loaded(&m.chat_id);
    let held = super::chats::held(c, &m.chat_id);
    if c.live && read_on_open && seen && loaded && !held && (m.thread_parent.is_none() || viewing_reply) {
        mark_read(c, m.chat_id);
    }
}

/// An edit can change the mention on an unread message without adding another unread.
pub(super) fn edit_mention(s: &mut Snapshot, known: Option<usize>, m: &Message) {
    let old = known.map(|i| &s.messages[i]);
    let Some(ch) = s.chat(&m.chat_id) else { return };
    let seq = old.map_or(m.seq_no, |old| old.seq_no.max(m.seq_no));
    let listed = ch.personal_mentions.contains(&m.ts);
    if !listed && (ch.unread == 0 || seq == 0 || !past_seen(ch.seen_seq, seq) || ch.uncounted.contains(&seq)) {
        return;
    }
    let before = listed || old.is_some_and(|old| old.personal_mention || s.mentions_me(&old.text));
    // Outside the loaded page only a personal mention has a known previous state.
    let after = m.personal_mention || (old.is_some() && s.mentions_me(&m.text));
    if let Some(ch) = s.chats.iter_mut().find(|ch| ch.id == m.chat_id) {
        if m.personal_mention {
            ch.personal_mentions.insert(m.ts);
        } else {
            ch.personal_mentions.remove(&m.ts);
        }
        match (before, after) {
            (false, true) => ch.mentions = ch.mentions.saturating_add(1),
            (true, false) => ch.mentions = ch.mentions.saturating_sub(1),
            _ => {}
        }
    }
}

/// Whether message `ts` of chat `chat` is among the loaded ones.
fn is_loaded(c: Ctx, chat: &ChatId, ts: Timestamp) -> bool {
    c.snap
        .with_untracked(|s| s.messages.iter().any(|m| &m.chat_id == chat && m.ts == ts))
}

/// Whether chat `id` is in front of the user, so what comes in it is read: it is open and its
/// messages are on screen ([`super::chats::Front`]: no page of the Home view over it, not "Files" or
/// "Pinned", no thread or profile over the whole column), the user has not marked it unread while in
/// it, its feed shows the latest messages rather than a date jumped to, no jump to a message takes it
/// elsewhere, and the window is in sight ([`in_sight`]).
pub(super) fn reading(c: Ctx, id: &ChatId) -> bool {
    c.current.with_untracked(|cur| cur == id)
        && super::chats::front(c).shown()
        && !super::chats::kept_unread(c, id)
        && !super::dates::detached(c, id)
        && !super::chats::jump_pending(id)
        && in_sight()
}

pub(crate) fn document_visible() -> bool {
    !document().hidden()
}

/// Whether the window is in front of the user: shown and focused. A window under another one is
/// not hidden, yet what comes into it notifies (see `backend::notify`) and so stays unread, as in
/// Slack, until the window gets the focus back. Nor is it seen under a video in full screen.
pub(crate) fn in_sight() -> bool {
    // The native tests have no window; what they open is seen.
    cfg!(not(target_arch = "wasm32"))
        || document_visible() && document().has_focus().unwrap_or(true) && document().fullscreen_element().is_none()
}

/// A channel the user has just joined or created goes on top of "Channels"
/// ([`apply::add_channel`]), with the role changes held for it.
pub fn add_channel(s: &mut Snapshot, mut chat: Chat) {
    super::events::apply_held_roles(std::slice::from_mut(&mut chat));
    apply::add_channel(s, chat);
}

/// Deletions [`remove`] remembers: the push of the user's own comes back within seconds, and a page or
/// a list asked for before one may have the message still: far more than come during one request.
const DELETED_KEPT: usize = 1000;

/// How many numbers of deleted feed messages [`DELETED_SEQ`] keeps.
const DELETED_SEQ_KEPT: usize = 500;

thread_local! {
    /// The sequence numbers of feed messages deleted this session, by chat: after a reconnection
    /// they keep Telemost's count, which takes them in, from counting them again ([`recount_loaded`]),
    /// and a read marker or a page from counting a copy of one.
    static DELETED_SEQ: std::cell::RefCell<std::collections::VecDeque<(ChatId, u64)>> = Default::default();
}

/// Notes feed message `seq` of chat `chat` as deleted. Returns whether it is news.
pub(super) fn note_deleted(chat: &ChatId, seq: u64) -> bool {
    DELETED_SEQ.with_borrow_mut(|d| {
        let key = (chat.clone(), seq);
        if d.contains(&key) {
            return false;
        }
        if d.len() >= DELETED_SEQ_KEPT {
            d.pop_front();
        }
        d.push_back(key);
        true
    })
}

/// Feed message `m`, gone from the loaded ones, was deleted: noted, and the first time it is, an
/// unread one leaves the counts ([`Snapshot::counted_unread`]), its mention too.
pub(super) fn deleted_unseen(s: &mut Snapshot, m: &Message) {
    if !note_deleted(&m.chat_id, m.seq_no) {
        return;
    }
    let Some(ch) = s.chat(&m.chat_id) else {
        return;
    };
    if !ch.personal_mentions.contains(&m.ts) && !s.counted_unread(m, ch.unread, ch.seen_seq, &ch.uncounted) {
        return;
    }
    let mention = m.personal_mention || s.mentions_me(&m.text);
    if let Some(ch) = s.chats.iter_mut().find(|ch| ch.id == m.chat_id) {
        apply::remove_unread(ch, m.ts, mention);
    }
}

/// The numbers of the feed messages of chat `chat` deleted this session.
pub(super) fn deleted_of(chat: &ChatId) -> Vec<u64> {
    DELETED_SEQ.with_borrow(|d| d.iter().filter(|(id, _)| id == chat).map(|(_, n)| *n).collect())
}

/// A partial page can miss mentions (`@all`) already counted from older messages.
/// Only a complete unread feed can replace both counts outright.
pub(super) fn recount_chat(s: &mut Snapshot, chat: &ChatId, gone: &[u64]) {
    if let Some(n) = s.count_unread(chat, gone)
        && let Some(ch) = s.chats.iter_mut().find(|ch| &ch.id == chat)
    {
        if n.exact {
            ch.unread = n.unread;
            ch.mentions = n.mentions;
        } else {
            ch.unread = ch.unread.min(n.unread);
            let removed = ch.personal_mentions.difference(&n.personal_mentions).count() as u32;
            ch.mentions = ch.mentions.saturating_sub(removed).max(n.mentions);
        }
        ch.personal_mentions = n.personal_mentions;
    }
}

/// At startup and after reconnection the chat list usually contains just one message per chat.
pub(super) fn recount_loaded(s: &mut Snapshot) {
    let ids: Vec<_> = s
        .chats
        .iter()
        .filter(|ch| ch.unread > 0)
        .map(|ch| ch.id.clone())
        .collect();
    for id in ids {
        recount_chat(s, &id, &deleted_of(&id));
    }
}

/// Removes a deleted message. A reply lowers its thread's reply count even when the replies
/// are not loaded; a deleted parent takes its thread along, from the list and the thread pane.
/// An unread one lowers the unread count of its chat or thread, and its mention the mentions.
/// Each deletion counts once: the user's own comes back from Telemost as a push.
pub fn remove(c: Ctx, chat: &ChatId, ts: Timestamp, thread_parent: Option<Timestamp>) {
    let key = (chat.clone(), ts);
    let first = c
        .deleted
        .try_update(|d| {
            if d.contains(&key) {
                return false;
            }
            if d.len() >= DELETED_KEPT {
                d.pop_front();
            }
            d.push_back(key);
            true
        })
        .unwrap_or(true);
    if !first {
        return;
    }
    // Its thread's reply field, its editor and replies to it have nothing to go to now.
    crate::app::drafts::forget_message(c, chat, ts);
    let mut removal = apply::Removal {
        message: None,
        parent: thread_parent,
        unread_reply: false,
    };
    c.snap.update(|s| {
        let r = apply::remove_message(s, chat, ts, thread_parent, |p| {
            let (unread, seen) = c.threads.with_untracked(|list| {
                list.iter()
                    .find(|t| &t.parent.chat_id == chat && t.parent.ts == p)
                    .map_or((0, None), |t| (t.unread, t.seen_seq))
            });
            (unread, seen, super::threads::uncounted(&(chat.clone(), p)))
        });
        // What the session keeps apart: the numbers of deleted feed messages, the replies seen and
        // not counted, the threads checked.
        if let Some(m) = &r.message {
            match m.thread_parent {
                None if m.seq_no > 0 => {
                    note_deleted(chat, m.seq_no);
                }
                None => {}
                Some(p) => super::threads::forget_uncounted(&(chat.clone(), p), m.seq_no),
            }
        }
        if let Some(parent) = r.parent {
            super::thread_check::forget(chat, parent);
        }
        removal = r;
    });
    let parent = removal.parent;
    if let Some(parent) = parent {
        super::thread_faces::forget(c, chat, parent);
    }
    // Outside the feed, as in [`upsert`]: the message, or the parent whose thread lost a reply.
    let outside = match parent {
        None => removal.message.is_none().then_some(ts),
        Some(parent) => (!is_loaded(c, chat, parent)).then_some(parent),
    };
    if let Some(ts) = outside {
        c.older_changed.set(Some((chat.clone(), ts)));
    }
    c.threads
        .update(|list| apply::remove_from_threads(list, chat, ts, &removal));
    match parent {
        Some(parent) => super::threads::reply_deleted(c, chat, parent),
        None => {
            super::threads::forget_thread(c, chat, ts);
            super::nav::thread_gone(c, chat, ts);
        }
    }
    super::nav::message_gone(chat, ts);
}
