//! Unread messages deleted before the connection. Telemost counts unread messages by their numbers, deleted
//! ones included. The chat list tells it of the last message of each chat, and a chat that ends with a deleted
//! one may have nothing left to read; of the ones before the last it tells nothing. The list of threads tells only
//! that a thread has deleted replies. The few records past the read position tell which are gone: they are asked for
//! once a connection, of a few chats and threads with a small unread count, one at a time, as spare pages (see
//! `HistoryArgs::spare`).

use leptos::prelude::*;
use mostik_core::*;

use crate::app::Ctx;
use crate::bridge::{self, Page};

use super::chats::{connection_mark, count_deleted};
use super::unread::Feed;

/// How many records past the read position are looked at: one page has them all.
const RECORDS_MAX: u64 = 10;

/// How many chats and threads are asked about over a connection.
const ASKED_MAX: usize = 5;

/// The chats and threads with unread messages that may be deleted, and how many records of each to ask for:
/// first those known to have a deleted one, then the chats with more unread than the last message, which is
/// there; those with the latest messages first. Not chat `open`, whose latest page comes anyway.
fn suspects(s: &Snapshot, threads: &[FollowedThread], open: &ChatId) -> Vec<(Feed, u32)> {
    let span = |last: u64, seen: Option<u64>| last.saturating_sub(seen.unwrap_or(last));
    let few = |unread: u32, span: u64| unread > 0 && span <= RECORDS_MAX;
    let mut out = Vec::new();
    for ch in s.chats.iter().filter(|ch| ch.id != *open) {
        let records = span(ch.last_seq, ch.seen_seq);
        let is_last = |m: &Message| m.chat_id == ch.id && m.thread_parent.is_none() && m.seq_no == ch.last_seq;
        // A copy of a deleted one may be loaded still.
        let ends = || s.messages.iter().any(is_last) && !super::snapshot::is_noted(&ch.id, ch.last_seq);
        if few(ch.unread, records) {
            let deleted = !ends();
            if deleted || ch.unread > 1 {
                out.push(((deleted, ch.last_ts), (ch.id.clone(), None), records as u32));
            }
        }
    }
    for t in threads {
        let records = span(t.last_seq, t.seen_seq);
        let replies = t.parent.thread.as_ref().map_or(t.last_seq, |s| s.reply_count.into());
        if few(t.unread, records) && replies < t.last_seq {
            let feed = (t.parent.chat_id.clone(), Some(t.parent.ts));
            out.push(((true, t.last_ts), feed, records as u32));
        }
    }
    out.sort_by_key(|(order, ..)| std::cmp::Reverse(*order));
    out.truncate(ASKED_MAX);
    out.into_iter().map(|(_, feed, records)| (feed, records)).collect()
}

/// The list of threads of this connection is in: the unread messages deleted before it leave the counts.
/// What fails, or Telemost wants no request for now, is left as it is till the next connection.
pub(super) async fn leave_out(c: Ctx) {
    let connection = connection_mark();
    let open = c.current.get_untracked();
    let suspects = c
        .snap
        .with_untracked(|s| c.threads.with_untracked(|threads| suspects(s, threads, &open)));
    for (feed, records) in suspects {
        let page = bridge::history(&feed.0.0, Page::Latest, feed.1, Some(records), true).await;
        let Ok(page) = page.inspect_err(|e| leptos::logging::warn!("deleted unread: {e}")) else {
            return;
        };
        if connection != connection_mark() {
            return;
        }
        take(c, &feed, &page.deleted);
    }
}

/// Messages `deleted` of `feed`, by number and time, leave its unread count.
fn take(c: Ctx, (chat, parent): &Feed, deleted: &[(u64, Timestamp)]) {
    match parent {
        None => count_deleted(c, chat, deleted),
        Some(parent) => super::threads::count_deleted(c, &(chat.clone(), *parent), deleted),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chat(sample: &Chat, id: &str, unread: u32, last_seq: u64, seen_seq: u64) -> Chat {
        Chat {
            id: ChatId(id.into()),
            unread,
            last_seq,
            seen_seq: Some(seen_seq),
            last_ts: last_seq,
            personal_mentions: Default::default(),
            other_mentions: Default::default(),
            ..sample.clone()
        }
    }

    fn followed(parent: &Message, ts: Timestamp, unread: u32, replies: u32, last_seq: u64) -> FollowedThread {
        let mut parent = Message { ts, ..parent.clone() };
        parent.thread = Some(ThreadSummary {
            reply_count: replies,
            last_reply_ts: 90,
            participants: vec![],
        });
        FollowedThread {
            parent,
            level: NotifyLevel::All,
            personal_mentions: Default::default(),
            unread,
            last_ts: 100 + ts,
            last_seq,
            seen_seq: Some(1),
            seen_ts: 0,
        }
    }

    /// Asked about are only chats with a few unread messages that end with a deleted one or have others before the
    /// last, and followed threads with a few unread replies and a deleted one; no more than a few of them.
    #[test]
    fn only_a_few_small_counts_that_may_be_of_deleted_messages_are_asked_about() {
        let mut s = mostik_core::mock::demo(0);
        let (sample, message) = (s.chats[0].clone(), s.messages[0].clone());
        s.chats = vec![
            chat(&sample, "gone", 1, 5, 3),
            chat(&sample, "there", 1, 6, 5),
            chat(&sample, "before", 2, 9, 7),
            chat(&sample, "read", 0, 7, 7),
            chat(&sample, "many", 40, 50, 9),
            chat(&sample, "open", 1, 8, 6),
        ];
        let loaded = |chat: &str, seq_no, thread_parent| Message {
            chat_id: ChatId(chat.into()),
            seq_no,
            thread_parent,
            ..message.clone()
        };
        // A reply is numbered in its thread: it is not the last message of the chat.
        s.messages = vec![
            loaded("there", 6, None),
            loaded("before", 9, None),
            loaded("gone", 5, Some(1)),
        ];
        let threads = [
            followed(&message, 1, 1, 1, 2),
            // Nothing deleted; nothing unread.
            followed(&message, 2, 1, 2, 2),
            followed(&message, 3, 0, 1, 2),
        ];
        let open = ChatId("open".into());
        let got = suspects(&s, &threads, &open);
        assert_eq!(
            got,
            [
                ((message.chat_id.clone(), Some(1)), 1),
                ((ChatId("gone".into()), None), 2),
                // The last message is there: after those surely with a deleted one, though newer.
                ((ChatId("before".into()), None), 2)
            ]
        );
        // A copy of the last message is loaded still, but it is known to be deleted.
        s.messages.push(loaded("gone", 5, None));
        s.chats.retain(|ch| ch.id.0 != "before");
        s.chats.iter_mut().for_each(|ch| ch.unread = ch.unread.min(1));
        assert_eq!(suspects(&s, &[], &open), []);
        super::super::snapshot::note_deleted(&ChatId("gone".into()), 5);
        assert_eq!(suspects(&s, &[], &open).len(), 1);
        let threads: Vec<_> = (1..=9).map(|ts| followed(&message, ts, 1, 1, 2)).collect();
        let got = suspects(&s, &threads, &open);
        assert_eq!((got.len(), got[0].0.1), (ASKED_MAX, Some(9)));
    }

    /// The deleted messages of a page leave the counts of its chat or thread, once each; an unread one that is
    /// there stays counted.
    #[test]
    fn the_deleted_messages_of_a_page_leave_the_counts() {
        let owner = Owner::new();
        owner.set();
        std::mem::forget(owner);
        let c = crate::app::new_ctx(true, 1280.0, 0.0);
        let mut s = mostik_core::mock::demo(0);
        let (sample, message) = (s.chats[0].clone(), s.messages[0].clone());
        s.chats = vec![chat(&sample, "gone", 1, 5, 3), chat(&sample, "left", 2, 6, 3)];
        s.messages = vec![];
        c.snap.set(s);
        c.threads
            .set(vec![followed(&message, 1, 1, 1, 2), followed(&message, 2, 2, 3, 4)]);
        let unread = |id: &str| {
            c.snap
                .with_untracked(|s| s.chat(&ChatId(id.into())).map(|ch| ch.unread))
        };
        take(c, &(ChatId("gone".into()), None), &[(4, 40), (5, 50)]);
        take(c, &(ChatId("left".into()), None), &[(4, 40), (6, 60)]);
        assert_eq!((unread("gone"), unread("left")), (Some(0), Some(1)));
        for _ in 0..2 {
            take(c, &(message.chat_id.clone(), Some(1)), &[(2, 90)]);
            take(c, &(message.chat_id.clone(), Some(2)), &[(3, 80)]);
        }
        let threads: Vec<u32> = c.threads.with_untracked(|l| l.iter().map(|t| t.unread).collect());
        assert_eq!(threads, [0, 2]);
    }

    /// A page told of a deleted reply before its push came, both replies loaded: the push takes nothing more
    /// off the count, whether the list of threads had the deleted one among the replies or not.
    #[test]
    fn the_push_of_a_deletion_a_page_told_of_leaves_the_real_unread_reply() {
        for replies in [2, 1] {
            let owner = Owner::new();
            owner.set();
            std::mem::forget(owner);
            let c = crate::app::new_ctx(true, 1280.0, 0.0);
            let mut s = mostik_core::mock::demo(0);
            let parent = followed(&s.messages[0], u64::from(replies), replies, replies, 3);
            let thread = (parent.parent.chat_id.clone(), parent.parent.ts);
            let reply = |ts, seq_no| Message {
                ts,
                seq_no,
                thread_parent: Some(thread.1),
                thread: None,
                author: UserId("someone".into()),
                ..parent.parent.clone()
            };
            s.messages = vec![parent.parent.clone(), reply(80, 2), reply(90, 3)];
            c.snap.set(s);
            c.threads.set(vec![parent.clone()]);
            let state = || c.threads.with_untracked(|l| (l[0].unread, l[0].has_replies()));
            take(c, &(thread.0.clone(), Some(thread.1)), &[(2, 80)]);
            assert_eq!(state(), (1, true));
            super::super::snapshot::remove(c, &thread.0, 80, Some(thread.1));
            assert_eq!(state(), (1, true));
            // The real one, deleted later, does leave it.
            super::super::snapshot::remove(c, &thread.0, 90, Some(thread.1));
            assert_eq!(state().0, 0);
        }
    }
}
