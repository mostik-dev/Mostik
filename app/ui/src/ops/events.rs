//! Backend events: what a push from Telemost changes in the UI state.

use leptos::prelude::*;
use mostik_core::*;
use mostik_ipc::Pushed;

use crate::app::{Ctx, Phase};
use crate::bridge::LiveEvent;

use super::call_activity::{observe_meeting, observe_notes};
use super::chats::{drop_chat, forget_fresh, peer_seen};
use super::messages::set_pinned;
use super::people::{apply_pause, apply_presence, heartbeat};
use super::sidebar::apply_starred;
use super::snapshot::{remove, upsert_pushed};
use super::threads::{leave_thread, merge_threads, rejoin_thread};

thread_local! {
    /// Role changes of chats the UI does not have yet: the snapshot is on its way (after a
    /// reconnection), or the chat is being fetched. They apply when the chat comes, if
    /// still newer than its role there.
    static HELD_ROLES: std::cell::RefCell<std::collections::HashMap<ChatId, MyRole>> = Default::default();
}

thread_local! {
    /// What came while the first snapshot of a connection was being prepared, in order, each with the
    /// connection it came over: the snapshot may be from before it ([`replay_held`]).
    static HELD: std::cell::RefCell<Vec<Pushed>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Keeps `pushed` for the snapshot on its way, not who is typing or online, which is past by then, nor a
/// read marker that does not say how far: it would read what came after it.
fn hold(pushed: Pushed) {
    let past = matches!(
        pushed.event,
        LiveEvent::Typing { .. } | LiveEvent::Online { .. } | LiveEvent::Seen { seq_no: 0, .. }
    );
    if !past {
        HELD.with_borrow_mut(|held| held.push(pushed));
    }
}

/// Forgets what is held: the connection it came over has no snapshot to bring.
pub(super) fn forget_held() {
    HELD.take();
}

/// The first snapshot is in, over connection `connection`: what came while it was on its way applies to it, in order. What it has
/// already changes nothing again: a message is known by its time, the counts by its number. Not the
/// messages of chats not there by then, from the snapshot or added since: it leaves out some on
/// purpose (the service chats). Nor what came over a connection before it, lost meanwhile. What came over a
/// newer one, made while this snapshot was late, applies too, as if the chats had been open: the snapshot of
/// that one comes as after any reconnection.
pub(super) fn replay_held(c: Ctx, connection: u64) {
    let held = HELD.take().into_iter().filter(|p| p.connection >= connection);
    for Pushed { event: ev, .. } in held {
        let hidden = matches!(&ev, LiveEvent::Upsert { message, .. }
            if c.snap.with_untracked(|s| s.chat(&message.chat_id).is_none()));
        if !hidden {
            handle_event(c, ev);
        }
    }
}

/// How many chats [`HELD_ROLES`] holds role changes for; then it starts afresh.
const HELD_ROLES_MAX: usize = 200;

fn hold_role(chat_id: ChatId, role: MyRole) {
    HELD_ROLES.with_borrow_mut(|held| {
        if held.len() >= HELD_ROLES_MAX {
            held.clear();
        }
        let newer = held.get(&chat_id).is_none_or(|old| !old.newer_than(&role));
        if newer {
            held.insert(chat_id, role);
        }
    });
}

/// Applies to `chats` the role changes held for them (see [`HELD_ROLES`]).
pub(super) fn apply_held_roles(chats: &mut [Chat]) {
    HELD_ROLES.with_borrow_mut(|held| {
        if held.is_empty() {
            return;
        }
        for ch in chats.iter_mut() {
            if let Some(role) = held.remove(&ch.id) {
                ch.keep_newer_role(role);
            }
        }
    });
}

/// The user's own read marker of chat `chat` up to number `seq` (0: it did not say): the chat is
/// read up to it, unless the user keeps it unread (`kept`, see `Ctx::kept_unread`). `deleted` are
/// the numbers of the chat's deleted messages. Returns whether the snapshot changed.
pub(super) fn own_seen(
    s: &mut Snapshot,
    kept: &super::KeptUnread,
    chat: &ChatId,
    seq: u64,
    ts: Timestamp,
    deleted: &[u64],
) -> bool {
    !kept.contains_key(chat) && s.read_chat_to(chat, seq, ts, deleted)
}

/// A live event from the backend: it applies to the snapshot there, or waits for the one on its way.
pub(super) fn receive(c: Ctx, pushed: Pushed) {
    match c.phase.get_untracked() {
        Phase::Ready => handle_event(c, pushed.event),
        // The backend may still be connecting again (`session::connected_again`), on the login screen too.
        Phase::Loading(_) | Phase::Login { .. } | Phase::Offline { .. } => hold(pushed),
    }
}

fn handle_event(c: Ctx, ev: LiveEvent) {
    match ev {
        LiveEvent::Upsert {
            message,
            author,
            mentioned,
            payload_id,
            changed,
            ..
        } => {
            if !mentioned.is_empty() {
                c.snap.try_maybe_update(|s| (s.learn_users(mentioned), ()));
            }
            observe_notes(c, std::slice::from_ref(&message), true);
            let message = c.call_activity.with_untracked(|calls| {
                let meeting = calls.get(&message.chat_id).and_then(|call| call.meeting());
                apply::with_call_length(*message, meeting)
            });
            if let Some(payload) = payload_id {
                // A scheduled message of a field's attempt went at its time, or was sent now elsewhere.
                if message.thread_parent.is_none() {
                    super::scheduled::settle(c, &message.chat_id, &payload, &message.text);
                }
                let key = crate::app::drafts::DraftKey::field(message.chat_id.clone(), message.thread_parent);
                super::messages::acknowledge(c, &key, &payload);
            }
            upsert_pushed(c, message, author, changed)
        }
        LiveEvent::Deleted {
            chat_id,
            ts,
            thread_parent,
        } => remove(c, &chat_id, ts, thread_parent),
        LiveEvent::Reactions {
            chat_id,
            ts,
            reactions,
            users,
            ..
        } => {
            // Noted even for a message not loaded: it may come by push before its page.
            super::chats::note_reactions(&chat_id, ts, &reactions);
            let mut loaded = false;
            c.snap.update(|s| {
                s.learn_users(users);
                if let Some(m) = s.messages.iter_mut().find(|m| m.chat_id == chat_id && m.ts == ts) {
                    m.reactions = reactions;
                    loaded = true;
                }
            });
            // A message outside the feed: a copy asked for alone (a pinned one) is asked for again.
            if !loaded {
                c.older_changed.set(Some((chat_id, ts)));
            }
        }
        LiveEvent::ThreadSeen {
            chat_id,
            parent,
            seq_no,
            ts,
        } => {
            let ts = c
                .snap
                .with_untracked(|s| s.read_through(&chat_id, Some(parent), seq_no, ts));
            c.threads.try_maybe_update(|list| {
                let changed = list
                    .iter_mut()
                    .find(|t| t.parent.chat_id == chat_id && t.parent.ts == parent)
                    .is_some_and(|t| t.read_to(seq_no, ts) | super::threads::leave_out(t));
                (changed, ())
            });
        }
        LiveEvent::Seen { chat_id, seq_no, ts } => {
            let deleted = super::snapshot::deleted_of(&chat_id);
            c.kept_unread.with_untracked(|kept| {
                c.snap
                    .try_maybe_update(|s| (own_seen(s, kept, &chat_id, seq_no, ts, &deleted), ()));
            });
        }
        LiveEvent::PeerSeen {
            chat_id,
            user,
            ts,
            reads,
        } => peer_seen(c, chat_id, user, ts, reads),
        LiveEvent::Typing { chat_id, user } => crate::app::note_typer(c, chat_id, user, js_sys::Date::now()),
        LiveEvent::Online {
            user,
            at_ms,
            online_for_secs,
        } => heartbeat(c, user, at_ms, online_for_secs, js_sys::Date::now() as u64),
        LiveEvent::Status(p) => apply_presence(c, vec![p]),
        LiveEvent::Pinned { chat_id, ts } => set_pinned(c, &chat_id, ts),
        LiveEvent::ChatAdded {
            mut chat,
            section,
            users,
        } => c.snap.update(|s| {
            apply_held_roles(std::slice::from_mut(&mut chat));
            s.learn_users(users);
            apply::insert_chat(s, chat, &section);
        }),
        LiveEvent::Connection { online } => {
            if !online {
                forget_fresh(c);
            }
            c.online.set(online)
        }
        LiveEvent::Users { users } => {
            c.snap.try_maybe_update(|s| (s.learn_users(users), ()));
        }
        LiveEvent::Threads { threads, users } => {
            c.snap.try_maybe_update(|s| (s.learn_users(users), ()));
            merge_threads(c, threads);
        }
        // The backend normally swallows it: it sends `ChatAdded` instead.
        LiveEvent::Joined { .. } => {}
        // The list itself comes as `Threads`, fetched again.
        LiveEvent::ThreadJoined { chat_id, parent } => rejoin_thread(chat_id, parent),
        LiveEvent::ThreadLeft { chat_id, parent } => leave_thread(c, chat_id, parent),
        LiveEvent::RoleChanged { chat_id, role } => {
            c.snap.update(|s| match s.chats.iter_mut().find(|ch| ch.id == chat_id) {
                Some(ch) => ch.take_role(role),
                None => hold_role(chat_id, role),
            })
        }
        LiveEvent::ChatRemoved { chat_id } => {
            c.call_activity.update(|calls| {
                calls.remove(&chat_id);
            });
            drop_chat(c, &chat_id);
        }
        LiveEvent::ChatChanged {
            chat_id,
            name,
            description,
            member_count,
        } => c.snap.update(|s| {
            let Some(ch) = s.chats.iter_mut().find(|ch| ch.id == chat_id) else {
                return;
            };
            // A direct chat is named after the person, whatever its chat name says.
            if let Some(name) = name
                && matches!(ch.kind, ChatKind::Group { .. } | ChatKind::Broadcast)
            {
                ch.name = name;
            }
            if let Some(d) = description {
                ch.description = Some(d).filter(|d| !d.is_empty());
            }
            if let Some(n) = member_count {
                ch.member_count = n;
            }
        }),
        LiveEvent::StickerPacks { list } => {
            c.snap.maybe_update(|s| s.stickers.accept(list));
        }
        LiveEvent::Folders { folders } => {
            if c.snap.with_untracked(|s| s.folders != folders) {
                c.snap.update(|s| s.folders = folders);
            }
        }
        LiveEvent::Starred { chats } => {
            let same = c.snap.with_untracked(|s| {
                let known: Vec<&ChatId> = chats.iter().filter(|id| s.chat(id).is_some()).collect();
                let now: Vec<&ChatId> = s
                    .sections
                    .iter()
                    .find(|sec| sec.id == "starred")
                    .map(|sec| sec.chats.iter().collect())
                    .unwrap_or_default();
                known == now
            });
            if !same {
                c.snap.update(|s| apply_starred(s, chats));
            }
        }
        LiveEvent::Meeting(m) => observe_meeting(c, m),
        LiveEvent::Paused { pause } => apply_pause(c, pause),
        LiveEvent::Mutings { chats } => c.snap.update(|s| {
            c.threads.update(|threads| apply_mutings(s, threads, chats));
        }),
        LiveEvent::ScheduledChanged { chat_id } => super::scheduled::changed(c, chat_id),
    }
}

/// A live bucket is a complete replacement. Keep settings even for threads still loading.
pub(super) fn apply_mutings(s: &mut Snapshot, threads: &mut [FollowedThread], chats: Vec<(ChatId, NotifyLevel)>) {
    let mut levels: std::collections::BTreeMap<_, _> = chats.into_iter().collect();
    for ch in &mut s.chats {
        ch.set_notify_level(levels.remove(&ch.id).unwrap_or(NotifyLevel::All));
    }
    levels.retain(|id, _| id.is_thread());
    s.thread_mutings = levels;
    for t in threads {
        t.level = t
            .id()
            .and_then(|id| s.thread_mutings.get(&id).copied())
            .unwrap_or(NotifyLevel::All);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::test_ctx;

    fn upsert(chat: &str, ts: Timestamp, seq_no: u64) -> LiveEvent {
        let mut m = mostik_core::mock::demo(1_794_300_000_000_000).messages.remove(0);
        (m.chat_id, m.ts, m.seq_no) = (ChatId(chat.into()), ts, seq_no);
        (m.author, m.thread_parent, m.text) = (UserId("anna".into()), None, "hi".into());
        LiveEvent::Upsert {
            message: Box::new(m),
            payload_id: None,
            author: None,
            mentioned: vec![],
            alert: Default::default(),
            changed: false,
        }
    }

    /// `event` comes over the second connection.
    fn push(c: Ctx, event: LiveEvent) {
        receive(c, Pushed { connection: 2, event });
    }

    fn times(c: Ctx, chat: &ChatId) -> Vec<Timestamp> {
        c.snap
            .with_untracked(|s| s.messages.iter().filter(|m| m.chat_id == *chat).map(|m| m.ts).collect())
    }

    /// The snapshot `s` comes while the page connects.
    fn snapshot_in(c: Ctx, s: Snapshot) {
        c.snap.set(s);
        c.phase.set(Phase::Ready);
        replay_held(c, 2);
    }

    /// A thread read on another device up to the reply before the last one, by a marker without a time: its
    /// mention before that is read. The last reply stays unread, but not one seen here as it came.
    #[test]
    fn a_thread_marker_without_a_time_reads_the_mentions_up_to_it() {
        let c = test_ctx();
        let general = ChatId("general".into());
        let s = mostik_core::mock::demo(1_794_300_000_000_000);
        let parent = s.messages.iter().find(|m| m.chat_id == general).unwrap().clone();
        let of = parent.ts;
        let reply = |n: u64| Message {
            ts: of + n as Timestamp,
            seq_no: n,
            thread_parent: Some(of),
            ..parent.clone()
        };
        snapshot_in(c, s);
        c.snap.update(|s| s.messages.extend([reply(6), reply(7)]));
        let marked = |unread| {
            c.threads.set(vec![FollowedThread {
                parent: parent.clone(),
                level: NotifyLevel::Mentions,
                unread,
                personal_mentions: [of + 6].into(),
                last_ts: of + 7,
                last_seq: 7,
                seen_seq: Some(5),
                seen_ts: of + 5,
            }]);
            push(
                c,
                LiveEvent::ThreadSeen {
                    chat_id: general.clone(),
                    parent: of,
                    seq_no: 6,
                    ts: 0,
                },
            );
            c.threads
                .with_untracked(|list| (list[0].unread, list[0].seen_seq, list[0].personal_mentions.len()))
        };
        assert_eq!(marked(2), (1, Some(6), 0));
        crate::ops::threads::note_uncounted(&(general.clone(), of), 7);
        assert_eq!(marked(1), (0, Some(6), 0));
    }

    /// A message that came after the history was fetched, before the snapshot was ready, shows and
    /// counts once; one the history has already does not count again. The messages of a chat the
    /// snapshot leaves out stay out.
    #[test]
    fn what_came_before_the_first_snapshot_is_not_lost() {
        let c = test_ctx();
        let (general, service) = (ChatId("general".into()), ChatId("service".into()));
        for ev in [
            upsert("general", 900, 9),
            LiveEvent::Typing {
                chat_id: general.clone(),
                user: UserId("anna".into()),
            },
            LiveEvent::Seen {
                chat_id: general.clone(),
                ts: 0,
                seq_no: 0,
            },
            upsert("service", 950, 1),
            upsert("general", 1000, 10),
        ] {
            push(c, ev);
        }
        let mut s = mostik_core::mock::demo(1_794_300_000_000_000);
        let ch = s.chats.iter_mut().find(|ch| ch.id == general).unwrap();
        (ch.unread, ch.last_seq, ch.seen_seq) = (1, 9, Some(8));
        s.messages.retain(|m| m.chat_id != general);
        let LiveEvent::Upsert { message, .. } = upsert("general", 900, 9) else {
            unreachable!()
        };
        s.messages.push(*message);
        snapshot_in(c, s);
        assert_eq!(times(c, &general), [900, 1000]);
        assert!(times(c, &service).is_empty());
        let counts = || {
            c.snap
                .with_untracked(|s| s.chat(&general).map(|ch| (ch.unread, ch.last_seq)))
        };
        assert_eq!(counts(), Some((2, 10)));
        // Taken once.
        replay_held(c, 2);
        assert_eq!(counts(), Some((2, 10)));
    }

    /// A newer connection is there before the first snapshot: what came over it is not lost, its own snapshot
    /// may be from before that. What came over one lost before is.
    #[test]
    fn what_came_over_a_newer_connection_is_not_lost() {
        let c = test_ctx();
        let general = ChatId("general".into());
        for (connection, ts) in [(1, 800), (2, 900), (3, 1000)] {
            let event = upsert("general", ts, ts / 100);
            receive(c, Pushed { connection, event });
        }
        let mut s = mostik_core::mock::demo(1_794_300_000_000_000);
        s.messages.retain(|m| m.chat_id != general);
        snapshot_in(c, s);
        assert_eq!(times(c, &general), [900, 1000]);
    }

    /// A message marked important (or not) long after it came is no new one, as an edit: not
    /// loaded, it is kept without being counted, as a reply it adds none to its thread; loaded,
    /// it changes in place. Only an edit shows as one.
    #[test]
    fn a_message_marked_important_later_is_no_new_one() {
        let c = test_ctx();
        let general = ChatId("general".into());
        let mut s = mostik_core::mock::demo(1_794_300_000_000_000);
        s.messages.retain(|m| m.chat_id != general);
        let ch = s.chats.iter_mut().find(|ch| ch.id == general).unwrap();
        (ch.unread, ch.last_seq, ch.seen_seq) = (1, 9, Some(8));
        let LiveEvent::Upsert { message: parent, .. } = upsert("general", 900, 9) else {
            unreachable!()
        };
        s.messages.push(*parent);
        snapshot_in(c, s);
        let changed = |ts, seq_no, thread_parent, important, edited| {
            let LiveEvent::Upsert { mut message, .. } = upsert("general", ts, seq_no) else {
                unreachable!()
            };
            (message.thread_parent, message.important, message.edited) = (thread_parent, important, edited);
            LiveEvent::Upsert {
                message,
                payload_id: None,
                author: None,
                mentioned: vec![],
                alert: Default::default(),
                changed: true,
            }
        };
        let state = || {
            c.snap.with_untracked(|s| {
                let ch = s.chat(&general).unwrap();
                let parent = s.messages.iter().find(|m| m.chat_id == general && m.ts == 900).unwrap();
                (
                    ch.unread,
                    ch.mentions(),
                    parent.thread.as_ref().map_or(0, |t| t.reply_count),
                )
            })
        };
        let marks = |ts| {
            c.snap.with_untracked(|s| {
                s.messages
                    .iter()
                    .find(|m| m.chat_id == general && m.ts == ts)
                    .map(|m| (m.important, m.edited))
            })
        };
        let before = state();
        // Not loaded: kept as it came, counted for nothing.
        push(c, changed(1000, 10, None, true, false));
        push(c, changed(950, 3, Some(900), true, false));
        assert_eq!(state(), before);
        assert_eq!(marks(1000), Some((true, false)));
        assert_eq!(marks(950), Some((true, false)));
        // Loaded: marked, unmarked; an edited one stays edited.
        push(c, changed(900, 9, None, true, false));
        assert_eq!(marks(900), Some((true, false)));
        push(c, changed(900, 9, None, false, false));
        assert_eq!(marks(900), Some((false, false)));
        push(c, changed(900, 9, None, true, true));
        assert_eq!(marks(900), Some((true, true)));
        assert_eq!(state(), before);
        // A new one still counts.
        push(c, upsert("general", 1100, 11));
        assert_eq!(state().0, before.0 + 1);
    }

    /// A chat the user was added to meanwhile comes with its messages; one left meanwhile goes, with
    /// what came after.
    #[test]
    fn held_events_follow_the_chats_added_and_removed_among_them() {
        let c = test_ctx();
        let (new, dev) = (ChatId("new".into()), ChatId("dev".into()));
        push(c, upsert("new", 800, 1));
        push(
            c,
            LiveEvent::ChatAdded {
                chat: Chat::new(new.clone(), ChatKind::Group { public: false }),
                section: "channels".into(),
                users: vec![],
            },
        );
        push(c, upsert("new", 900, 2));
        push(c, LiveEvent::ChatRemoved { chat_id: dev.clone() });
        push(c, upsert("dev", 2_000_000_000_000_000, 99));
        let s = mostik_core::mock::demo(1_794_300_000_000_000);
        assert!(s.chat(&dev).is_some());
        snapshot_in(c, s);
        assert_eq!(times(c, &new), [900]);
        assert!(
            c.snap
                .with_untracked(|s| s.chat(&new).is_some() && s.chat(&dev).is_none())
        );
        assert!(times(c, &dev).is_empty());
    }

    /// What came over a connection that failed, or after it, is not for the snapshot of the next one.
    #[test]
    fn a_failed_connection_leaves_nothing_to_the_next_one() {
        let c = test_ctx();
        push(c, upsert("general", 1100, 11));
        c.phase.set(Phase::Login {
            reason: None,
            retry: None,
        });
        push(c, upsert("general", 1200, 12));
        crate::ops::session::connecting(c, "Connecting");
        // The first connection was still closing.
        let late = upsert("general", 1250, 13);
        receive(
            c,
            Pushed {
                connection: 1,
                event: late,
            },
        );
        push(c, upsert("general", 1300, 13));
        let mut s = mostik_core::mock::demo(1_794_300_000_000_000);
        s.messages.clear();
        snapshot_in(c, s);
        assert_eq!(times(c, &ChatId("general".into())), [1300]);
    }
}
