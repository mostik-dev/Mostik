//! The followed threads: a fresh list from Telemost, and a new reply.

use std::collections::HashMap;

use crate::model::*;

/// A reply deleted this session: its thread, its number and its time.
pub type DeletedReply = ((ChatId, Timestamp), u64, Timestamp);

/// Threads `fresh` from Telemost, whose unread counts go by the reply numbers and take in the replies
/// `deleted` since: no more are unread than numbers past the read position without those, and the mentions
/// of those go. A count that is lower already (no thread has more unread replies than replies) stays.
pub fn leave_deleted(fresh: &mut [FollowedThread], deleted: &[DeletedReply]) {
    for t in fresh {
        let seen = t.seen_seq.unwrap_or(0);
        let mut gone = 0;
        for (thread, seq, ts) in deleted {
            if (&thread.0, thread.1) == (&t.parent.chat_id, t.parent.ts) && *seq > seen && *seq <= t.last_seq {
                gone += 1;
                t.personal_mentions.remove(ts);
            }
        }
        if gone > 0 {
            let left = t.last_seq.saturating_sub(seen).saturating_sub(gone);
            t.unread = t.unread.min(u32::try_from(left).unwrap_or(u32::MAX));
            if t.unread == 0 {
                t.personal_mentions.clear();
            }
        }
    }
}

/// Takes a freshly fetched thread list `out` into `list`. A thread that got replies since the fetch
/// went out keeps its newer state here; one only known here (just replied in) stays. `uncounted`
/// are the replies seen here and not counted unread, by thread: Telemost's count takes them in for
/// a thread no newer here. `deleted` are the replies deleted this session ([`leave_deleted`]).
/// Returns whether the list changed.
pub fn merge_thread_list(
    list: &mut Vec<FollowedThread>,
    mut out: Vec<FollowedThread>,
    uncounted: &mut HashMap<(ChatId, Timestamp), Vec<u64>>,
    deleted: &[DeletedReply],
) -> bool {
    leave_deleted(&mut out, deleted);
    let same =
        |a: &FollowedThread, b: &FollowedThread| a.parent.chat_id == b.parent.chat_id && a.parent.ts == b.parent.ts;
    for t in &mut out {
        let newer = list.iter().find(|o| same(o, t) && o.last_ts > t.last_ts);
        if newer.is_none() {
            // Telemost's count takes in what was seen here and not counted.
            uncounted.remove(&(t.parent.chat_id.clone(), t.parent.ts));
        }
        if let Some(old) = newer {
            t.personal_mentions
                .extend(old.personal_mentions.iter().filter(|&&ts| ts > t.last_ts));
            if old.unread == 0 {
                t.personal_mentions.clear();
            }
            (t.unread, t.last_ts, t.last_seq) = (old.unread, old.last_ts, old.last_seq);
            (t.seen_seq, t.seen_ts) = (old.seen_seq, old.seen_ts);
            // Its count too: a thread the list has with all replies deleted got one since.
            t.parent.thread.clone_from(&old.parent.thread);
        }
    }
    for old in list.iter() {
        if !out.iter().any(|t| same(t, old)) {
            out.push(old.clone());
        }
    }
    out.sort_by_key(|t| std::cmp::Reverse(t.last_ts));
    if *list == out {
        return false;
    }
    *list = out;
    true
}

/// How a new reply is seen, as the UI knows it: see [`track_reply`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ReplySight {
    /// Telemost said the user stopped following the thread, and the reply does not bring it back.
    pub left: bool,
    /// The thread is open in front of the user at its bottom.
    pub open: bool,
    /// What a reconnection skipped before the reply is not loaded yet: seen, but not read.
    pub held: bool,
    /// "Mark as read on open" is on.
    pub read_on_open: bool,
}

/// What is left to do after [`track_reply`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TrackedReply {
    /// Telemost is to hear that the thread is read.
    pub read: bool,
    /// The reply was seen and not counted unread: noted apart, as the chat's `uncounted`.
    pub uncounted: bool,
}

/// A new reply `m` in the thread of message `parent`: the thread list follows it. `parent_message`
/// is the parent when loaded, `me` the user and `level` the thread's own notification setting.
/// Someone else's reply is unread unless the thread is open ([`ReplySight::open`]). A thread not
/// in the list yet joins it when the user replied, started it or is mentioned in the reply, as
/// Telemost subscribes them, and only with its parent loaded: else the backend fetches the list
/// again.
pub fn track_reply(
    list: &mut Vec<FollowedThread>,
    m: &Message,
    parent: Timestamp,
    parent_message: Option<Message>,
    me: &UserId,
    level: NotifyLevel,
    sight: ReplySight,
) -> TrackedReply {
    let ReplySight {
        left,
        open,
        held,
        read_on_open,
    } = sight;
    let mine = &m.author == me;
    let mentioned = m.personal_mention;
    let at = list
        .iter()
        .position(|t| t.parent.chat_id == m.chat_id && t.parent.ts == parent);
    let at = match (at, parent_message) {
        (Some(i), _) => {
            // One more reply, unless the fetched list counts it already. A thread added below
            // takes its parent from the chat, which counts the reply already.
            if m.seq_no == 0 || m.seq_no > list[i].last_seq {
                list[i].add_reply(m.ts);
            }
            i
        }
        (None, Some(p)) if mine || mentioned || (&p.author == me && !left) => {
            list.push(FollowedThread {
                level,
                personal_mentions: Default::default(),
                parent: p,
                unread: 0,
                last_ts: 0,
                last_seq: 0,
                seen_seq: None,
                seen_ts: 0,
            });
            list.len() - 1
        }
        _ => return TrackedReply::default(),
    };
    let t = &mut list[at];
    let read_now = !mine && open && !held && (t.unread > 0 || m.seq_no > 0);
    let mut uncounted = false;
    if open && !mine && (!read_on_open || held) && t.unread > 0 {
        // Seen, so not counted; but the replies before it the user has not seen stay unread.
        (t.last_ts, t.last_seq) = (t.last_ts.max(m.ts), t.last_seq.max(m.seq_no));
        uncounted = true;
    } else {
        t.receive_reply(m, mine || open && !held);
    }
    list.sort_by_key(|t| std::cmp::Reverse(t.last_ts));
    TrackedReply {
        read: read_now && read_on_open,
        uncounted,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::message;

    fn thread(ts: Timestamp) -> FollowedThread {
        FollowedThread {
            level: NotifyLevel::All,
            personal_mentions: Default::default(),
            parent: message("c", ts, 0, "me", ""),
            unread: 0,
            last_ts: ts,
            last_seq: 0,
            seen_seq: None,
            seen_ts: 0,
        }
    }

    fn reply(ts: Timestamp, seq_no: u64, author: &str) -> Message {
        Message {
            thread_parent: Some(10),
            ..message("c", ts, seq_no, author, "")
        }
    }

    fn me() -> UserId {
        UserId("me".into())
    }

    #[test]
    fn a_thread_refresh_only_updates_a_changed_merge() {
        let fresh = thread(10);
        let newer = FollowedThread {
            unread: 2,
            last_ts: 40,
            last_seq: 2,
            ..fresh.clone()
        };
        let local = thread(20);
        let mut list = vec![newer.clone(), local.clone()];
        let key = (ChatId("c".into()), 10);
        let mut uncounted: HashMap<_, _> = [(key.clone(), vec![3])].into();
        assert!(!merge_thread_list(&mut list, vec![fresh.clone()], &mut uncounted, &[]));
        assert_eq!(list, [newer.clone(), local.clone()]);
        // Newer here: what was not counted here stays so.
        assert!(uncounted.contains_key(&key));
        let newest = FollowedThread { last_ts: 50, ..fresh };
        assert!(merge_thread_list(&mut list, vec![newest.clone()], &mut uncounted, &[]));
        assert_eq!(list, [newest, local]);
        assert!(uncounted.is_empty());
    }

    /// Telemost counts an unread reply deleted since: the list loaded again does not bring it back, and
    /// leaves the others unread, one the connection skipped too.
    #[test]
    fn a_deleted_reply_does_not_come_back_with_the_list() {
        let key = (ChatId("c".into()), 10);
        let count = |unread: u32, last: u64, seen: u64, deleted: &[u64]| {
            let mut list = [FollowedThread {
                unread,
                last_seq: last,
                seen_seq: Some(seen),
                personal_mentions: [300].into(),
                ..thread(10)
            }];
            let deleted: Vec<DeletedReply> = deleted.iter().map(|n| (key.clone(), *n, *n * 100)).collect();
            leave_deleted(&mut list, &deleted);
            (list[0].unread, list[0].personal_mentions.len())
        };
        assert_eq!(count(1, 3, 2, &[3]), (0, 0));
        assert_eq!(count(2, 3, 1, &[3]), (1, 0));
        assert_eq!(count(2, 3, 1, &[2]), (1, 1));
        // Read before it was deleted, or not in this list yet.
        assert_eq!(count(1, 3, 2, &[1, 2, 4]), (1, 1));
        // Never read: the count is that of the replies left already.
        assert_eq!(count(2, 3, 0, &[2]), (2, 1));
        assert_eq!(count(1, 3, 0, &[1, 2]), (1, 1));
    }

    /// Someone else's reply is unread in a thread not open, read in one open; a reply the fetched
    /// list counts already adds no reply.
    #[test]
    fn a_reply_is_unread_unless_its_thread_is_open() {
        let mut parent = thread(10);
        parent.parent.thread = Some(ThreadSummary {
            reply_count: 1,
            last_reply_ts: 10,
            participants: vec![],
        });
        parent.last_seq = 1;
        let mut list = vec![parent, thread(5)];
        let away = ReplySight {
            read_on_open: true,
            ..Default::default()
        };
        let t = track_reply(
            &mut list,
            &reply(100, 2, "anna"),
            10,
            None,
            &me(),
            NotifyLevel::All,
            away,
        );
        assert_eq!(t, TrackedReply::default());
        assert_eq!((list[0].unread, list[0].last_seq), (1, 2));
        assert_eq!(list[0].parent.thread.as_ref().unwrap().reply_count, 2);
        // Counted by the list already.
        track_reply(
            &mut list,
            &reply(100, 2, "anna"),
            10,
            None,
            &me(),
            NotifyLevel::All,
            away,
        );
        assert_eq!(list[0].parent.thread.as_ref().unwrap().reply_count, 2);
        let open = ReplySight { open: true, ..away };
        let t = track_reply(
            &mut list,
            &reply(200, 3, "anna"),
            10,
            None,
            &me(),
            NotifyLevel::All,
            open,
        );
        assert_eq!(
            t,
            TrackedReply {
                read: true,
                uncounted: false
            }
        );
        assert_eq!((list[0].unread, list[0].seen_seq), (0, Some(3)));
    }

    /// Open with "Mark as read on open" off, or with what a reconnection skipped still to come, a
    /// reply is seen and not counted, and the unread ones before it stay unread.
    #[test]
    fn a_reply_seen_but_not_read_is_noted_apart() {
        let mut list = vec![FollowedThread {
            unread: 1,
            last_seq: 1,
            ..thread(10)
        }];
        let sight = ReplySight {
            open: true,
            ..Default::default()
        };
        let t = track_reply(
            &mut list,
            &reply(100, 2, "anna"),
            10,
            None,
            &me(),
            NotifyLevel::All,
            sight,
        );
        assert_eq!(
            t,
            TrackedReply {
                read: false,
                uncounted: true
            }
        );
        assert_eq!((list[0].unread, list[0].last_ts, list[0].last_seq), (1, 100, 2));
        let held = ReplySight {
            held: true,
            read_on_open: true,
            ..sight
        };
        let t = track_reply(
            &mut list,
            &reply(200, 3, "anna"),
            10,
            None,
            &me(),
            NotifyLevel::All,
            held,
        );
        assert_eq!(
            t,
            TrackedReply {
                read: false,
                uncounted: true
            }
        );
        assert_eq!(list[0].unread, 1);
    }

    /// A thread not followed yet joins the list with the user's own reply, a mention, or a reply
    /// to the user's message unless they left it; never without its parent loaded.
    #[test]
    fn a_thread_joins_the_list_as_telemost_subscribes() {
        let parent = message("c", 10, 1, "me", "");
        let away = ReplySight::default();
        let mut list = vec![];
        let left = ReplySight { left: true, ..away };
        track_reply(
            &mut list,
            &reply(100, 2, "anna"),
            10,
            Some(parent.clone()),
            &me(),
            NotifyLevel::All,
            left,
        );
        assert!(list.is_empty());
        track_reply(
            &mut list,
            &reply(100, 2, "anna"),
            10,
            None,
            &me(),
            NotifyLevel::All,
            away,
        );
        assert!(list.is_empty());
        track_reply(
            &mut list,
            &reply(100, 2, "anna"),
            10,
            Some(parent.clone()),
            &me(),
            NotifyLevel::Mentions,
            away,
        );
        assert_eq!(
            (list.len(), list[0].unread, list[0].level),
            (1, 1, NotifyLevel::Mentions)
        );
        // Someone else's parent: only the user's own reply or a mention.
        let theirs = message("c", 20, 3, "anna", "");
        let in_theirs = |ts, seq_no, author: &str| Message {
            thread_parent: Some(20),
            ..message("c", ts, seq_no, author, "")
        };
        track_reply(
            &mut list,
            &in_theirs(300, 4, "boris"),
            20,
            Some(theirs.clone()),
            &me(),
            NotifyLevel::All,
            away,
        );
        assert_eq!(list.len(), 1);
        let mention = Message {
            personal_mention: true,
            ..in_theirs(310, 5, "boris")
        };
        track_reply(
            &mut list,
            &mention,
            20,
            Some(theirs.clone()),
            &me(),
            NotifyLevel::All,
            away,
        );
        assert_eq!((list[0].parent.ts, list[0].unread), (20, 1));
        assert_eq!(list[0].personal_mentions, [310].into());
        let mut list = vec![];
        track_reply(
            &mut list,
            &in_theirs(320, 6, "me"),
            20,
            Some(theirs),
            &me(),
            NotifyLevel::All,
            away,
        );
        assert_eq!((list.len(), list[0].unread, list[0].seen_seq), (1, 0, Some(6)));
    }
}
