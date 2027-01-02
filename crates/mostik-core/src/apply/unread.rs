//! A new message and "Mark unread": what they do to the unread counts of a chat.

use std::collections::BTreeSet;

use crate::model::*;

use super::sort_sections;

/// [`add_message`] of a message new or edited, by its `edited`.
pub fn add_new(s: &mut Snapshot, m: &Message, viewing: bool, start: Option<Timestamp>) -> bool {
    add_message(s, m, viewing, start, m.edited)
}

/// Adds message `m`, not loaded so far, and keeps the counters: an unread message from someone
/// else in a chat the user is not `viewing`, past the read position ([`past_seen`]), adds to the
/// chat's unread and mentions, a reply to its thread's replies. Telemost pushes a `change` of a
/// message sent before (an edit, the important mark set or taken off) as an ordinary message, so a
/// change adds no unread message. A message older than the loaded part of its chat or thread
/// (which starts at `start` when known) stays out of the feed. Returns whether the message was
/// added.
pub fn add_message(s: &mut Snapshot, m: &Message, viewing: bool, start: Option<Timestamp>, change: bool) -> bool {
    let oldest = || {
        s.messages
            .iter()
            .filter(|x| x.chat_id == m.chat_id && x.thread_parent == m.thread_parent)
            .map(|x| x.ts)
            .min()
    };
    if start.or_else(oldest).is_some_and(|from| m.ts < from) {
        return false;
    }
    let mine = m.author == s.me;
    // Only an unread feed message from someone else can add a mention. A ringing call is not
    // a message: Telemost counts only the note that the call ended.
    let seen = s.chat(&m.chat_id).and_then(|ch| ch.seen_seq);
    let counts =
        !mine && !viewing && !change && m.thread_parent.is_none() && !m.is_ringing() && past_seen(seen, m.seq_no);
    let mention = counts && s.mentions_me(&m.text);
    let mut latest = false;
    if let Some(parent) = m.thread_parent {
        if !change && let Some(p) = s.messages.iter_mut().find(|x| x.chat_id == m.chat_id && x.ts == parent) {
            // The parent's page may have come first, with this reply, its last one, in the count.
            let counted = p.thread.as_ref().is_some_and(|t| t.last_reply_ts == m.ts);
            let t = p.thread.get_or_insert(ThreadSummary {
                reply_count: 0,
                last_reply_ts: m.ts,
                participants: vec![],
            });
            if !counted {
                t.reply_count = t.reply_count.saturating_add(1);
            }
            t.replied(&m.author, m.ts);
        }
    } else if let Some(ch) = s.chats.iter_mut().find(|ch| ch.id == m.chat_id) {
        latest = m.ts > ch.last_ts;
        ch.last_ts = ch.last_ts.max(m.ts);
        ch.last_seq = ch.last_seq.max(m.seq_no);
        // Not counted, so no unread one to delete later (see `Snapshot::among_unread`): the user's
        // own moves the read position past it, as Telemost does; one seen as it came in the open
        // chat is noted apart, since unread ones from before may still be above the position.
        if !change && m.seq_no > 0 {
            if mine {
                let seen = ch.seen_seq.unwrap_or(0).max(m.seq_no);
                ch.seen_seq = Some(seen);
                ch.seen_ts = ch.seen_ts.max(m.ts);
                ch.uncounted.retain(|n| *n > seen);
            } else if viewing && !ch.uncounted.contains(&m.seq_no) {
                // Not bounded: a number dropped early would make its message an unread one. The
                // list empties when the chat is read and loses a number when its message is
                // deleted.
                ch.uncounted.push(m.seq_no);
            }
        }
        if counts && !ch.personal_mentions.contains(&m.ts) {
            ch.unread = ch.unread.saturating_add(1);
            if m.personal_mention {
                ch.personal_mentions.insert(m.ts);
            } else if mention {
                ch.other_mentions.insert(m.ts);
            }
        }
    }
    s.messages.push(m.clone());
    // Only a newer last message moves a chat in its section.
    if latest {
        sort_sections(s);
    }
    true
}

/// Messages, personal mentions and other ones ([`Chat::other_mentions`]) covered by a change of the read
/// position, as [`Snapshot::count_unread`] counts them: not the user's own, nor a call ringing.
pub fn unread_counts<'a>(
    s: &Snapshot,
    messages: impl Iterator<Item = &'a Message>,
) -> (u32, BTreeSet<Timestamp>, BTreeSet<Timestamp>) {
    let mentions_me = s.mention_check();
    let mut unread = 0;
    let mut others = BTreeSet::new();
    let mut personal = BTreeSet::new();
    for m in messages.filter(|m| m.author != s.me && !m.is_ringing()) {
        unread += 1;
        if m.personal_mention
            || s.chat(&m.chat_id)
                .is_some_and(|ch| ch.personal_mentions.contains(&m.ts))
        {
            personal.insert(m.ts);
        } else if mentions_me(&m.text) {
            others.insert(m.ts);
        }
    }
    (unread, personal, others)
}

/// "Mark unread" from message `m`: its chat unread from it on, its read position just before it,
/// as Telemost's goes, and every loaded message of others from it on counted.
pub fn unread_from(s: &mut Snapshot, m: &Message) {
    let unread = s
        .messages
        .iter()
        .filter(|x| x.chat_id == m.chat_id && x.thread_parent.is_none() && x.ts >= m.ts);
    let (unread, personal, others) = unread_counts(s, unread);
    if let Some(ch) = s.chats.iter_mut().find(|ch| ch.id == m.chat_id) {
        ch.unread = unread.max(1);
        ch.personal_mentions.retain(|ts| *ts >= m.ts);
        ch.personal_mentions.extend(personal);
        ch.other_mentions.retain(|ts| *ts >= m.ts);
        ch.other_mentions.extend(others);
        if m.seq_no > 0 {
            (ch.seen_seq, ch.seen_ts) = (Some(m.seq_no - 1), m.ts.saturating_sub(1));
        }
        // Every message from it on is counted now.
        ch.uncounted.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{chat, message, snapshot};

    fn general() -> ChatId {
        ChatId("general".into())
    }

    /// A snapshot of `me` with the group chat `general`, read up to message number `seen`.
    fn read_to(seen: Option<u64>) -> Snapshot {
        let ch = Chat {
            seen_seq: seen,
            ..chat("general", ChatKind::Group { public: true })
        };
        snapshot("me", vec![ch])
    }

    fn numbered(ts: Timestamp, seq_no: u64, author: &str) -> Message {
        message("general", ts, seq_no, author, "")
    }

    fn counts(s: &Snapshot) -> (u32, u32, Option<u64>, Vec<u64>) {
        let ch = s.chat(&general()).unwrap();
        (ch.unread, ch.mentions(), ch.seen_seq, ch.uncounted.clone())
    }

    /// Someone else's message past the read position is unread, its personal mention a mention;
    /// one at or before the position, one seen as it came and an edit are not.
    #[test]
    fn a_new_message_past_the_read_position_is_unread() {
        let mut s = read_to(Some(5));
        let mention = Message {
            personal_mention: true,
            ..numbered(100, 6, "anna")
        };
        assert!(add_new(&mut s, &mention, false, None));
        assert_eq!(counts(&s), (1, 1, Some(5), vec![]));
        assert!(s.chat(&general()).unwrap().personal_mentions.contains(&100));
        assert!(add_new(&mut s, &numbered(105, 5, "anna"), false, None));
        assert!(add_new(&mut s, &numbered(110, 7, "anna"), true, None));
        let edit = Message {
            edited: true,
            ..numbered(120, 8, "anna")
        };
        assert!(add_new(&mut s, &edit, false, None));
        assert_eq!(counts(&s), (1, 1, Some(5), vec![7]));
        let ch = s.chat(&general()).unwrap();
        assert_eq!((ch.last_ts, ch.last_seq), (120, 8));
        // Older than the loaded feed: left out.
        assert!(!add_new(&mut s, &numbered(50, 4, "anna"), false, None));
        assert!(!add_new(&mut s, &numbered(150, 9, "anna"), false, Some(200)));
        assert_eq!(s.messages.len(), 4);
    }

    /// The push of a reply the parent's page counts already, its last one, adds none; another one does.
    #[test]
    fn a_reply_the_page_counts_is_not_counted_again() {
        let mut s = read_to(Some(5));
        let parent = Message {
            thread: Some(ThreadSummary {
                reply_count: 4,
                last_reply_ts: 400,
                participants: vec![],
            }),
            ..numbered(90, 5, "anna")
        };
        s.messages.push(parent);
        let mut comes = |ts| {
            let reply = Message {
                thread_parent: Some(90),
                ..numbered(ts, 0, "anna")
            };
            assert!(add_new(&mut s, &reply, false, Some(0)));
            let t = s.messages[0].thread.as_ref().unwrap();
            (t.reply_count, t.last_reply_ts, t.participants.len())
        };
        assert_eq!(comes(400), (4, 400, 1));
        assert_eq!(comes(500), (5, 500, 1));
        // One missed before.
        assert_eq!(comes(450), (6, 500, 1));
    }

    /// A message changed after it was sent (marked important or not), though not shown as edited,
    /// is no new one, as an edit: not unread, no mention, no reply in its thread, and the user's own
    /// does not move the read position.
    #[test]
    fn a_changed_message_is_no_new_one() {
        let mut s = read_to(Some(5));
        let parent = numbered(90, 5, "anna");
        assert!(add_new(&mut s, &parent, false, None));
        let mention = Message {
            personal_mention: true,
            important: true,
            ..numbered(100, 6, "anna")
        };
        assert!(add_message(&mut s, &mention, false, None, true));
        assert!(add_message(&mut s, &numbered(110, 7, "me"), false, None, true));
        let reply = Message {
            thread_parent: Some(90),
            ..numbered(120, 1, "anna")
        };
        assert!(add_message(&mut s, &reply, false, None, true));
        assert_eq!(counts(&s), (0, 0, Some(5), vec![]));
        assert!(s.messages.iter().find(|m| m.ts == 90).unwrap().thread.is_none());
        // The same message new counts.
        let mut fresh = read_to(Some(5));
        assert!(add_message(&mut fresh, &mention, false, None, false));
        assert_eq!(counts(&fresh), (1, 1, Some(5), vec![]));
    }

    /// The user's own message is read and moves the read position past it, with the numbers seen
    /// below it.
    #[test]
    fn my_own_message_moves_the_read_position() {
        let mut s = read_to(Some(5));
        assert!(add_new(&mut s, &numbered(100, 6, "anna"), true, None));
        assert!(add_new(&mut s, &numbered(110, 7, "me"), false, None));
        assert_eq!(counts(&s), (0, 0, Some(7), vec![]));
        assert_eq!(s.chat(&general()).unwrap().seen_ts, 110);
    }

    /// With the read position not known yet, a message from someone else counts unread.
    #[test]
    fn a_chat_with_an_unknown_read_position_counts_what_comes() {
        let mut s = read_to(None);
        assert!(add_new(&mut s, &numbered(100, 6, "anna"), false, None));
        assert!(add_new(&mut s, &numbered(110, 0, "anna"), false, None));
        assert_eq!(counts(&s), (2, 0, None, vec![]));
    }

    /// A reply counts in its parent's thread, not in the chat.
    #[test]
    fn a_reply_grows_its_thread() {
        let mut s = read_to(Some(5));
        assert!(add_new(&mut s, &numbered(100, 6, "me"), false, None));
        // Numbered past the chat's read position: a feed message like it would count.
        let reply = Message {
            thread_parent: Some(100),
            ..numbered(150, 7, "anna")
        };
        assert!(add_new(&mut s, &reply, false, None));
        let thread = s.messages[0].thread.clone().unwrap();
        assert_eq!((thread.reply_count, thread.last_reply_ts), (1, 150));
        assert_eq!(thread.participants, [UserId("anna".into())]);
        assert_eq!(counts(&s), (0, 0, Some(6), vec![]));
        let ch = s.chat(&general()).unwrap();
        assert_eq!((ch.last_ts, ch.last_seq), (100, 6));
    }

    /// Each mention counts once and by itself: an `@all` next to a personal one known from the list. The
    /// user's own message from another device moves the read position; its marker then takes out what is
    /// before it, not what came after.
    #[test]
    fn a_marker_of_the_users_own_message_reads_the_mentions_before_it() {
        let all = |ts, seq| Message {
            text: "@all".into(),
            ..numbered(ts, seq, "anna")
        };
        let mut s = read_to(Some(5));
        s.chats[0].personal_mentions = [50].into();
        s.chats[0].unread = 1;
        for m in [all(100, 6), numbered(110, 7, "me"), all(120, 8)] {
            assert!(add_new(&mut s, &m, false, None));
        }
        assert_eq!(counts(&s), (3, 3, Some(7), vec![]));
        assert!(s.read_chat_to(&general(), 7, 110, &[]));
        assert_eq!(counts(&s), (1, 1, Some(7), vec![]));
        assert!(!s.read_chat_to(&general(), 7, 110, &[]));
    }

    /// "Mark unread" counts every loaded message of others from it on, and puts the read position just
    /// before it; earlier personal mentions are read.
    #[test]
    fn mark_unread_counts_from_the_message_on() {
        let mut s = read_to(Some(9));
        let ch = &mut s.chats[0];
        ch.personal_mentions = [50, 120].into();
        ch.uncounted = vec![8];
        s.messages = vec![
            numbered(100, 6, "anna"),
            numbered(110, 7, "me"),
            Message {
                personal_mention: true,
                ..numbered(130, 8, "anna")
            },
            Message {
                thread_parent: Some(100),
                ..numbered(140, 0, "anna")
            },
        ];
        let from = s.messages[0].clone();
        unread_from(&mut s, &from);
        let ch = s.chat(&general()).unwrap();
        assert_eq!(counts(&s), (2, 2, Some(5), vec![]));
        assert_eq!(ch.seen_ts, 99);
        assert_eq!(ch.personal_mentions, [120, 130].into());
        // Not loaded, or with no number: one unread, the position as it was.
        let mut s = read_to(Some(9));
        unread_from(&mut s, &numbered(500, 0, "anna"));
        assert_eq!(counts(&s), (1, 0, Some(9), vec![]));
    }
}
