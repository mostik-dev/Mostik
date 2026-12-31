//! Links: message links, and opening a link from a message in Mostik or in the browser.

use std::cell::Cell;
use std::rc::Rc;

use leptos::prelude::*;
use leptos::task::spawn_local;
use mostik_core::links::{self, Link, LinkTo};
use mostik_core::*;

use crate::app::{Ctx, Phase};
use crate::bridge::{self, ChatLinkArgs};
use crate::i18n::tr;
use mostik_ipc::{LinkAnswer, LinkedChat};

use super::chats::{jump_or, open_chat};
use super::{failed, report};

/// Message link, like "Copy link" in Slack ([`links::message_link`]).
pub fn message_link(m: &Message) -> String {
    links::message_link(&m.chat_id, m.ts, m.thread_parent)
}

/// A chat of a link the user is not in and may join, offered to them: as "Join" in "Find a
/// conversation".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JoinOffer {
    /// The number of the link opened ([`open_url`]): only this offer's dialog is closed by its
    /// answer.
    pub id: u64,
    pub linked: LinkedChat,
    /// Where the link leads in the chat, once joined.
    pub ts: Option<Timestamp>,
    pub reply: Option<Timestamp>,
    /// The session it came in ([`super::session::session`]): an answer in another changes nothing.
    pub session: u64,
}

thread_local! {
    /// Links opened so far: a later one takes the place of one still on its way.
    static OPENED: Cell<u64> = const { Cell::new(0) };
    /// The offer whose "Join" is on its way: its dialog stays until the answer.
    static JOINING: Cell<Option<u64>> = const { Cell::new(None) };
}

/// Whether "Join" of the offer in sight is on its way: the dialog does not close meanwhile.
pub fn joining_link() -> bool {
    JOINING.get().is_some()
}

/// Where the user is when a link starts on its way: the link it opens, the moves and that a session
/// is open. An answer that comes when any of it has changed is for nobody any more.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Spot {
    link: u64,
    moves: u64,
}

impl Spot {
    fn now(link: u64) -> Self {
        Spot {
            link,
            moves: super::calls::moves(),
        }
    }

    /// Nothing has happened since: no other link, no other chat, view or session.
    fn still(self, c: Ctx) -> bool {
        self == Spot::now(OPENED.get()) && c.phase.with_untracked(|p| *p == Phase::Ready)
    }
}

/// A link from a message: a link to a chat or a message opens it in Mostik, offering to join a
/// chat the user is not in and saying so of one they cannot see; any other link in the app opens
/// in the default browser, in the demo in a new tab.
pub fn open_url(c: Ctx, url: String) {
    let id = OPENED.get() + 1;
    OPENED.set(id);
    let Some(Link { to, ts, reply }) = links::parse_link(&url) else {
        return open_outside(c, url);
    };
    if let LinkTo::Chat(chat) = &to
        && open_in_app(c, chat.clone(), ts, reply)
    {
        return;
    }
    if !c.live {
        return open_outside(c, url);
    }
    let name = match to {
        LinkTo::Chat(chat) => ChatLinkArgs::Id(chat),
        LinkTo::Invite(hash) => ChatLinkArgs::InviteHash(hash),
        LinkTo::Alias(alias) => ChatLinkArgs::Alias(alias),
    };
    // It takes the place of a direct chat or a channel asked for before it.
    super::calls::moved_on();
    let spot = Spot::now(id);
    let session = super::session::session();
    // Telemost knows whose the hash or the alias is, and what the user may see of the chat.
    spawn_local(async move {
        let found = bridge::chat_by_link(name).await;
        // Meanwhile the user has gone elsewhere, opened another link or signed out.
        if !spot.still(c) || super::session::session() != session {
            return;
        }
        match found {
            Ok(LinkAnswer::Found(linked)) => {
                if open_in_app(c, linked.chat.id.clone(), ts, reply) {
                    return;
                }
                // In it, though Mostik did not know (a direct chat with no message yet, say): as
                // after joining.
                if linked.member {
                    let id = add_linked(c, *linked);
                    if !open_in_app(c, id.clone(), ts, reply) {
                        open_chat(c, id);
                    }
                } else if linked.joinable {
                    c.join_link.set(Some(JoinOffer {
                        id,
                        linked: *linked,
                        ts,
                        reply,
                        session,
                    }));
                } else {
                    open_outside(c, url);
                }
            }
            Ok(LinkAnswer::Unavailable) => c.notice.set(Some(tr().link_unavailable.into())),
            // What the web client shows and Mostik does not, such as an invite behind a join wall,
            // unless the chat it names is one Mostik has.
            Ok(LinkAnswer::Elsewhere { chat_id }) => {
                if !chat_id.is_some_and(|chat| open_in_app(c, chat, ts, reply)) {
                    open_outside(c, url);
                }
            }
            Err(e) => failed(c, tr().err_open_link, e),
        }
    });
}

/// "Join" of a [`JoinOffer`]: joins the chat, by Telemost's invite hash when there is one, and
/// opens it where the link leads. Its dialog stays until the answer, and is the one closed then.
pub fn join_offered(c: Ctx, offer: JoinOffer) {
    if joining_link() {
        return;
    }
    JOINING.set(Some(offer.id));
    let JoinOffer {
        id,
        linked,
        ts,
        reply,
        session,
    } = offer;
    let chat_id = linked.chat.id.clone();
    let asked = Joining::new(chat_id.clone(), session);
    spawn_local(async move {
        let answer = bridge::join_linked(chat_id, linked.invite_hash, linked.connection).await;
        JOINING.set(None);
        c.join_link.update(|offer| {
            if offer.as_ref().is_some_and(|o| o.id == id) {
                *offer = None;
            }
        });
        if let Some(id) = asked.answered(c, answer)
            && !open_in_app(c, id.clone(), ts, reply)
        {
            open_chat(c, id);
        }
    });
}

/// Joins channel `id`, found by the user. Returns the chat to open: none when it failed, which is said, or when the
/// user has gone elsewhere meanwhile.
pub async fn join(c: Ctx, id: ChatId) -> Option<ChatId> {
    let asked = Joining::new(id.clone(), super::session::session());
    let answer = bridge::join_chat(&id.0).await;
    asked.answered(c, answer.map(Some))
}

/// A request to join chat `id`: how things were when it was sent.
struct Joining {
    id: ChatId,
    session: u64,
    left: u64,
    moves: u64,
}

impl Joining {
    /// The chat takes the place of one asked for before it that has not opened yet.
    fn new(id: ChatId, session: u64) -> Self {
        super::calls::moved_on();
        Joining {
            left: super::threads::departures(&id),
            moves: super::calls::moves(),
            id,
            session,
        }
    }

    /// Takes the answer: the chat joined is among the user's from here on. Returns it if it is to open.
    fn answered(self, c: Ctx, answer: Result<Option<Chat>, String>) -> Option<ChatId> {
        // Signed out meanwhile, even if signed in again: the answer is of the session before.
        if !super::session::goes_on_in(c, self.session) {
            return None;
        }
        match answer {
            // Another connection by now: its snapshot says whether the user is in the chat.
            Ok(None) => None,
            // Left again before the answer came (removed meanwhile): the answer is old.
            Ok(Some(_)) if super::threads::departures(&self.id) != self.left => None,
            Ok(Some(chat)) => {
                let id = super::add_joined_channel(c.snap, c.kept, chat);
                // Where the user is now, if they have gone elsewhere meanwhile, stays.
                (super::calls::moves() == self.moves).then_some(id)
            }
            Err(e) => {
                failed(c, tr().err_join, e);
                None
            }
        }
    }
}

/// Opens chat `chat` of a link, at its message `ts`, or at the `reply` in the thread of `ts`, if
/// the user has the chat. A message not in the feed is looked for among the replies Mostik knows
/// of, again once the history has come; one not found there either is said so, the chat open.
fn open_in_app(c: Ctx, chat: ChatId, ts: Option<Timestamp>, reply: Option<Timestamp>) -> bool {
    if !c.snap.with_untracked(|s| s.chat(&chat).is_some()) {
        return false;
    }
    let not_found = move || c.notice.set(Some(tr().link_message_missing.into()));
    match (ts, reply) {
        (Some(parent), Some(reply)) => jump_or(c, chat, reply, Some(parent), not_found),
        (Some(ts), None) => match parent_of(c, &chat, ts) {
            Some(parent) => jump_or(c, chat, ts, Some(parent), not_found),
            // Not in the feed as far as Mostik knows: the history the jump brings may tell where.
            None => {
                let again = chat.clone();
                let at = Rc::new(Cell::new(0));
                let since = at.clone();
                jump_or(c, chat, ts, None, move || {
                    after_history(c, again.clone(), ts, since.get(), not_found)
                });
                // Where the jump has taken the user: a move from there drops what comes after.
                at.set(super::calls::moves());
            }
        },
        (None, _) => open_chat(c, chat),
    }
    true
}

/// Message `ts` of chat `chat` is not in its feed, now that the history the jump to it brought
/// (`at` moves ago) has come: a reply in a thread it tells of opens there, else `not_found`. Not
/// if the user has moved on meanwhile (another thread, the "Files" tab, another message).
fn after_history(c: Ctx, chat: ChatId, ts: Timestamp, at: u64, not_found: impl Fn() + Clone + 'static) {
    if super::calls::moves() != at {
        return;
    }
    match parent_of(c, &chat, ts) {
        Some(parent) => jump_or(c, chat, ts, Some(parent), not_found),
        None => not_found(),
    }
}

/// Puts chat `linked`, which the user is in, into the list with the people Telemost named.
fn add_linked(c: Ctx, linked: LinkedChat) -> ChatId {
    let LinkedChat { chat, users, .. } = linked;
    if let ChatKind::Direct { peer } = &chat.kind {
        let peer = users
            .iter()
            .find(|u| &u.id == peer)
            .cloned()
            .unwrap_or_else(|| User::named(peer.clone(), ""));
        return super::people::add_direct_chat(c, mostik_ipc::DirectChat { chat, peer });
    }
    c.snap.update(|s| {
        s.learn_users(users);
    });
    super::add_joined_channel(c.snap, c.kept, chat)
}

/// [`thread_of_reply`] in what Mostik has now.
fn parent_of(c: Ctx, chat: &ChatId, ts: Timestamp) -> Option<Timestamp> {
    c.snap.with_untracked(|s| {
        c.threads
            .with_untracked(|threads| thread_of_reply(s, threads, chat, ts))
    })
}

/// The parent of the thread that message `ts` of chat `chat` is a reply in, as far as Mostik knows
/// without asking: the reply loaded, the last reply of a thread in the feed, or the last reply or
/// a mention of a thread the user follows. A message of the feed with that time, or a followed
/// thread's parent, is itself what the link names, whatever the threads say (a thread whose last
/// reply's time Telemost did not give has its parent's). A reply linked to without its thread (the address of the
/// web client, a link Mostik copied before the reply's time went into it) opens there.
fn thread_of_reply(s: &Snapshot, threads: &[FollowedThread], chat: &ChatId, ts: Timestamp) -> Option<Timestamp> {
    let in_chat = || s.messages.iter().filter(move |m| &m.chat_id == chat);
    if let Some(m) = in_chat().find(|m| m.ts == ts) {
        return m.thread_parent;
    }
    in_chat()
        .find(|m| m.thread_parent.is_none() && m.thread.as_ref().is_some_and(|t| t.last_reply_ts == ts))
        .map(|m| m.ts)
        .or_else(|| {
            let in_chat = || threads.iter().filter(|t| &t.parent.chat_id == chat);
            if in_chat().any(|t| t.parent.ts == ts) {
                return None;
            }
            in_chat()
                .find(|t| t.last_ts == ts || t.personal_mentions.contains(&ts))
                .map(|t| t.parent.ts)
        })
}

/// The page of the latest release, with its deb and rpm packages.
const RELEASE_PAGE: &str = "https://github.com/mostik-dev/Mostik/releases/latest";

/// Opens the page to download the new deb or rpm from.
pub fn open_release(c: Ctx) {
    open_outside(c, RELEASE_PAGE.into());
}

/// Opens `url` outside Mostik: in the default browser, or in a new tab of the demo.
fn open_outside(c: Ctx, url: String) {
    if !c.live {
        let _ = window().open_with_url_and_target(&url, "_blank");
        return;
    }
    spawn_local(async move {
        if let Err(e) = bridge::open_url(&url).await {
            report(c, super::in_own_words(&e));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A reply not loaded is found by the thread metadata Mostik has: its parent's summary, or the
    /// followed thread's last reply and mentions.
    #[test]
    fn replies_are_found_by_what_is_known_of_their_threads() {
        let chat = ChatId("0/0/x".into());
        let message = |ts, thread_parent| Message {
            chat_id: chat.clone(),
            ts,
            author: UserId("anna".into()),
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
        };
        let mut s = mostik_core::mock::demo(1_794_300_000_000_000);
        let mut with_thread = message(10, None);
        with_thread.thread = Some(ThreadSummary {
            reply_count: 2,
            last_reply_ts: 15,
            participants: vec![],
        });
        // A thread whose last reply's time Telemost did not give: its parent's stands in.
        let mut unknown_last = message(50, None);
        unknown_last.thread = Some(ThreadSummary {
            reply_count: 1,
            last_reply_ts: 50,
            participants: vec![],
        });
        s.messages = vec![with_thread, message(12, Some(10)), message(20, None), unknown_last];
        let followed = FollowedThread {
            parent: message(30, None),
            level: NotifyLevel::All,
            personal_mentions: [35].into(),
            unread: 0,
            last_ts: 40,
            last_seq: 0,
            seen_seq: None,
            seen_ts: 0,
        };
        // A followed thread whose parent is not in the feed, its last reply's time unknown.
        let parent_only = FollowedThread {
            parent: message(60, None),
            personal_mentions: Default::default(),
            last_ts: 60,
            ..followed.clone()
        };
        let threads = [followed, parent_only];
        let find = |ts| thread_of_reply(&s, &threads, &chat, ts);
        assert_eq!(find(12), Some(10), "loaded");
        assert_eq!(find(15), Some(10), "the last reply of a thread in the feed");
        assert_eq!(find(40), Some(30), "the last reply of a followed thread");
        assert_eq!(find(35), Some(30), "a mention in a followed thread");
        assert_eq!(find(20), None, "a feed message");
        assert_eq!(find(50), None, "a parent is itself, whatever its thread says");
        assert_eq!(find(60), None, "a followed thread's parent is itself too");
        assert_eq!(find(99), None, "unknown");
        assert_eq!(thread_of_reply(&s, &threads, &ChatId("0/0/y".into()), 12), None);
    }

    /// A channel joined opens unless the user has gone elsewhere or asked for another chat since, and one they were
    /// removed from before the answer came does not come back.
    #[test]
    fn a_channel_joined_opens_only_where_it_was_asked_for() {
        let c = crate::ops::test_ctx();
        c.phase.set(Phase::Ready);
        let mut chat = mostik_core::mock::demo(0).chats.remove(0);
        chat.id = ChatId("0/0/new".into());
        let id = &chat.id;
        let ask = || Joining::new(id.clone(), super::super::session::session());
        let known = || c.snap.with_untracked(|s| s.chat(id).is_some());
        let answer = || Ok(Some(chat.clone()));
        c.snap.update(|s| s.chats.retain(|ch| ch.id != *id));
        // Removed meanwhile.
        let asked = ask();
        super::super::threads::forget_chat(c, id);
        assert_eq!(asked.answered(c, answer()), None);
        assert!(!known());
        // Another asked for since: this one is joined, that one opens.
        let (first, second) = (ask(), ask());
        assert_eq!(first.answered(c, answer()), None);
        assert!(known());
        assert_eq!(second.answered(c, answer()).as_ref(), Some(id));
        // Signed out meanwhile.
        let asked = ask();
        c.phase.set(Phase::Loading(""));
        assert_eq!(asked.answered(c, answer()), None);
    }

    /// What the history brought is looked at only while the user is where the jump took them: a
    /// move meanwhile (another thread, the "Files" tab) drops it.
    #[test]
    fn a_move_while_the_history_comes_drops_the_link() {
        let c = crate::ops::test_ctx();
        let chat = ChatId("general".into());
        let said = Rc::new(Cell::new(0));
        let not_found = {
            let said = said.clone();
            move || said.set(said.get() + 1)
        };
        let at = super::super::calls::moves();
        super::super::calls::moved_on();
        after_history(c, chat.clone(), 99, at, not_found.clone());
        assert_eq!(said.get(), 0);
        after_history(c, chat, 99, super::super::calls::moves(), not_found);
        assert_eq!(said.get(), 1);
    }
}
