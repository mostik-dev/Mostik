//! A deleted message: what it takes out of the messages, the unread counts and the thread list.

use crate::model::*;

/// What [`remove_message`] took out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Removal {
    /// The message, when it was loaded.
    pub message: Option<Message>,
    /// The thread it was a reply in: the one the deletion named, or that of the message.
    pub parent: Option<Timestamp>,
    /// It was an unread reply of its followed thread, for the thread's count.
    pub unread_reply: bool,
}

/// One unread message `ts` of chat `ch` less, and its mention with it.
pub fn remove_unread(ch: &mut Chat, ts: Timestamp) {
    ch.unread = ch.unread.saturating_sub(1);
    ch.personal_mentions.remove(&ts);
    ch.other_mentions.remove(&ts);
}

/// Removes deleted message `ts` of chat `chat`, a reply in thread `thread_parent` if the deletion
/// says so. A reply lowers its thread's reply count even when the replies are not loaded; a
/// deleted parent takes its replies along. An unread feed message lowers the unread count of its
/// chat and its mention the mentions, even a personal mention older than the loaded page; whether
/// a reply was unread is for the thread list ([`remove_from_threads`]). `thread_unread` tells, for
/// the thread of a reply, its unread count, its read position and the numbers of the replies its
/// count did not take in (see [`Snapshot::among_unread`]).
pub fn remove_message(
    s: &mut Snapshot,
    chat: &ChatId,
    ts: Timestamp,
    thread_parent: Option<Timestamp>,
    thread_unread: impl FnOnce(Timestamp) -> (u32, Option<u64>, Vec<u64>),
) -> Removal {
    let mut unread_reply = false;
    // An unread message deleted after it came leaves the counts: the chat would stay unread,
    // or keep a mention, with nothing to read in it.
    if let Some(m) = s.messages.iter().find(|m| &m.chat_id == chat && m.ts == ts) {
        match m.thread_parent {
            None => {
                let (unread, seen, uncounted) = s
                    .chat(chat)
                    .map_or((0, None, vec![]), |ch| (ch.unread, ch.seen_seq, ch.uncounted.clone()));
                let counted = s.among_unread(chat, None, ts, unread, seen, &uncounted);
                let seq = m.seq_no;
                if let Some(ch) = s.chats.iter_mut().find(|ch| &ch.id == chat) {
                    if counted || ch.mentioned_at(ts) {
                        remove_unread(ch, ts);
                    }
                    ch.uncounted.retain(|n| *n != seq);
                }
            }
            Some(p) => {
                let (unread, seen, uncounted) = thread_unread(p);
                unread_reply = s.among_unread(chat, Some(p), ts, unread, seen, &uncounted);
            }
        }
    }
    // A mention can be known without its message loaded: the server lists the personal ones.
    else if thread_parent.is_none()
        && let Some(ch) = s.chats.iter_mut().find(|ch| &ch.id == chat)
        && ch.mentioned_at(ts)
    {
        remove_unread(ch, ts);
    }
    let removed = s
        .messages
        .iter()
        .position(|m| &m.chat_id == chat && m.ts == ts)
        .map(|pos| s.messages.remove(pos));
    let parent = thread_parent.or_else(|| removed.as_ref().and_then(|m| m.thread_parent));
    match parent {
        Some(parent) => {
            let participants = s.thread_participants(chat, parent);
            if let Some(p) = s.messages.iter_mut().find(|x| &x.chat_id == chat && x.ts == parent)
                && let Some(t) = p.thread.as_mut()
            {
                t.reply_count = t.reply_count.saturating_sub(1);
                if let Some(r) = &removed
                    && !participants.contains(&r.author)
                {
                    t.participants.retain(|a| a != &r.author);
                }
            }
        }
        None => s
            .messages
            .retain(|m| !(&m.chat_id == chat && m.thread_parent == Some(ts))),
    }
    Removal {
        message: removed,
        parent,
        unread_reply,
    }
}

/// The followed threads after message `ts` of chat `chat` went ([`remove_message`]): a reply
/// leaves its thread's count, and a parent takes its thread along. With its last reply gone the
/// thread stays, out of sight: Telemost still has the user follow it, and a new reply brings it
/// back ([`FollowedThread::has_replies`]).
pub fn remove_from_threads(list: &mut Vec<FollowedThread>, chat: &ChatId, ts: Timestamp, removal: &Removal) {
    match removal.parent {
        Some(parent) => {
            if let Some(t) = list
                .iter_mut()
                .find(|t| &t.parent.chat_id == chat && t.parent.ts == parent)
            {
                t.remove_reply(ts, removal.unread_reply);
            }
        }
        None => list.retain(|t| !(&t.parent.chat_id == chat && t.parent.ts == ts)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{chat, message, snapshot};

    fn general() -> ChatId {
        ChatId("general".into())
    }

    fn numbered(ts: Timestamp, seq_no: u64, author: &str) -> Message {
        message("general", ts, seq_no, author, "")
    }

    fn reply(ts: Timestamp, seq_no: u64, author: &str) -> Message {
        Message {
            thread_parent: Some(100),
            ..numbered(ts, seq_no, author)
        }
    }

    /// Chat `general` of `me`, read up to number 5, with three unread messages: numbers 6 (it
    /// mentions the user) and 7, and a personal mention at 50 the server lists, older than the page.
    fn unread_chat() -> Snapshot {
        let ch = Chat {
            unread: 3,
            seen_seq: Some(5),
            personal_mentions: [50, 110].into(),
            uncounted: vec![8],
            ..chat("general", ChatKind::Group { public: true })
        };
        let mut s = snapshot("me", vec![ch]);
        s.messages = vec![
            numbered(100, 5, "anna"),
            Message {
                personal_mention: true,
                ..numbered(110, 6, "anna")
            },
            numbered(120, 7, "anna"),
            numbered(130, 8, "anna"),
        ];
        s
    }

    fn no_thread(_: Timestamp) -> (u32, Option<u64>, Vec<u64>) {
        unreachable!("no reply is deleted")
    }

    fn counts(s: &Snapshot) -> (u32, u32, usize, Vec<u64>) {
        let ch = s.chat(&general()).unwrap();
        (
            ch.unread,
            ch.mentions(),
            ch.personal_mentions.len(),
            ch.uncounted.clone(),
        )
    }

    /// An `@all` in a chat just added, whose read position is not known, leaves the counts with its message.
    #[test]
    fn a_deleted_mention_leaves_a_chat_without_a_read_position() {
        let mut s = snapshot("me", vec![chat("general", ChatKind::Group { public: true })]);
        let all = Message {
            text: "@all".into(),
            ..numbered(100, 1, "anna")
        };
        assert!(crate::apply::add_new(&mut s, &all, false, None));
        assert_eq!(counts(&s), (1, 1, 0, vec![]));
        remove_message(&mut s, &general(), 100, None, no_thread);
        assert_eq!(counts(&s), (0, 0, 0, vec![]));
    }

    /// Deleting an unread message lowers the chat's count, a mention its mentions too; a read one,
    /// or one the count did not take in, changes nothing.
    #[test]
    fn deleting_unread_messages_in_a_chat_lowers_its_counts() {
        let mut s = unread_chat();
        let r = remove_message(&mut s, &general(), 110, None, no_thread);
        assert_eq!(r.message.map(|m| m.ts), Some(110));
        assert_eq!((r.parent, r.unread_reply), (None, false));
        assert_eq!(counts(&s), (2, 1, 1, vec![8]));
        remove_message(&mut s, &general(), 100, None, no_thread);
        assert_eq!(counts(&s), (2, 1, 1, vec![8]));
        // Seen as it came: not counted, and its number is no longer one not counted.
        remove_message(&mut s, &general(), 130, None, no_thread);
        assert_eq!(counts(&s), (2, 1, 1, vec![]));
        remove_message(&mut s, &general(), 120, None, no_thread);
        assert_eq!(counts(&s), (1, 1, 1, vec![]));
        // A personal mention the page does not have: the last unread one.
        let r = remove_message(&mut s, &general(), 50, None, no_thread);
        assert_eq!(r.message, None);
        assert_eq!(counts(&s), (0, 0, 0, vec![]));
        assert!(s.messages.is_empty());
    }

    /// With the read position not known, a deleted message is not taken for an unread one.
    #[test]
    fn a_chat_with_an_unknown_read_position_keeps_its_count() {
        let mut s = unread_chat();
        s.chats[0].seen_seq = None;
        let r = remove_message(&mut s, &general(), 120, None, no_thread);
        assert_eq!(r.message.map(|m| m.ts), Some(120));
        assert!(!s.messages.iter().any(|m| m.ts == 120));
        assert_eq!(counts(&s), (3, 2, 2, vec![8]));
        // A personal mention the server listed counts whatever the position.
        remove_message(&mut s, &general(), 110, None, no_thread);
        assert_eq!(counts(&s), (2, 1, 1, vec![8]));
    }

    /// Deleting an unread reply lowers its thread's replies and unread count, and the people of the
    /// thread lose its author when no other reply of theirs is left.
    #[test]
    fn deleting_unread_replies_in_a_thread_lowers_its_counts() {
        let mut s = unread_chat();
        s.messages = vec![
            Message {
                thread: Some(ThreadSummary {
                    reply_count: 3,
                    last_reply_ts: 230,
                    participants: vec![UserId("anna".into()), UserId("boris".into())],
                }),
                ..numbered(100, 5, "me")
            },
            reply(210, 1, "anna"),
            reply(220, 2, "boris"),
            reply(230, 3, "anna"),
        ];
        let mut threads = vec![FollowedThread {
            parent: s.messages[0].clone(),
            level: NotifyLevel::All,
            personal_mentions: Default::default(),
            unread: 2,
            last_ts: 230,
            last_seq: 3,
            seen_seq: Some(1),
            seen_ts: 210,
        }];
        let asked = |p| {
            assert_eq!(p, 100);
            (threads[0].unread, threads[0].seen_seq, vec![])
        };
        let r = remove_message(&mut s, &general(), 220, None, asked);
        assert_eq!((r.parent, r.unread_reply), (Some(100), true));
        remove_from_threads(&mut threads, &general(), 220, &r);
        assert_eq!(threads[0].unread, 1);
        let t = s.messages[0].thread.clone().unwrap();
        assert_eq!((t.reply_count, t.participants), (2, vec![UserId("anna".into())]));
        // Read already: the thread's unread count stays.
        let r = remove_message(&mut s, &general(), 210, Some(100), |_| (1, Some(1), vec![]));
        assert!(!r.unread_reply);
        remove_from_threads(&mut threads, &general(), 210, &r);
        assert_eq!(threads[0].unread, 1);
        assert_eq!(
            s.messages[0].thread.as_ref().unwrap().participants,
            [UserId("anna".into())]
        );
        // The chat's counts are not the thread's.
        assert_eq!(counts(&s).0, 3);
        // Its parent deleted: the replies and the thread go along.
        let r = remove_message(&mut s, &general(), 100, None, no_thread);
        remove_from_threads(&mut threads, &general(), 100, &r);
        assert!(s.messages.is_empty());
        assert!(threads.is_empty());
    }

    /// A reply not loaded lowers the count of its thread's parent.
    #[test]
    fn a_reply_not_loaded_still_lowers_its_threads_count() {
        let mut s = unread_chat();
        s.messages[0].thread = Some(ThreadSummary {
            reply_count: 4,
            last_reply_ts: 300,
            participants: vec![],
        });
        let r = remove_message(&mut s, &general(), 300, Some(100), no_thread);
        assert_eq!((r.message, r.parent, r.unread_reply), (None, Some(100), false));
        assert_eq!(s.messages[0].thread.as_ref().unwrap().reply_count, 3);
    }
}
