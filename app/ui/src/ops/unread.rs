//! Where the new messages of a chat or a thread start, as in Slack: the line "New" before the first
//! message the user had not read as they came, and the way to it. A chat in front of the user is read
//! at once, so where its new messages started is kept ([`Ctx::fresh`]) while it is open. What comes below
//! while they are further up is unread till they get to its end.

use std::borrow::Borrow;

use leptos::prelude::*;
use leptos::task::spawn_local;
use mostik_core::*;

use crate::app::{Ctx, ListPlace};
use crate::bridge::Page;
use crate::i18n::tr;

use super::threads::Thread;

/// A list of messages: a chat's, or those of the thread under its message.
pub type Feed = (ChatId, Option<Timestamp>);

/// How far below the top of the view the first new message goes: the end of the one before it stays
/// in view, under the day pill.
pub(super) const BELOW_TOP: f64 = 64.0;

/// What is new in a feed: the messages after the last one read.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Mark {
    /// The number and the time of the last message read; 0 when none was.
    pub seq: u64,
    pub ts: Timestamp,
    pub count: u32,
    /// The messages have been read since: the line stays till the user leaves or scrolls past it.
    pub read: bool,
    /// The number of the latest message as they were read: what the user writes after that is an
    /// answer to them.
    pub upto: u64,
    /// The user has had the line of those read in view.
    pub seen: bool,
}

/// The messages loaded of a feed: with none missing from time `start` on (0: from its first one),
/// and whether they go on to the latest.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Part {
    pub start: Timestamp,
    pub latest: bool,
}

/// The first new message of a feed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum First {
    At(Timestamp),
    /// Not among those loaded.
    Away,
    /// There is none any more: the user has answered, or it was deleted.
    Gone,
}

impl First {
    pub fn ts(self) -> Option<Timestamp> {
        match self {
            First::At(ts) => Some(ts),
            _ => None,
        }
    }
}

/// The first new message of `list`, by time, by `mark`; `part` of the feed is loaded.
pub fn first_new<M: Borrow<Message>>(list: &[M], me: &UserId, mark: Mark, part: Part) -> First {
    let loaded = || list.iter().map(M::borrow).filter(|m| m.ts >= part.start);
    let new = || loaded().filter(|m| m.seq_no > mark.seq);
    if mark.read && new().any(|m| m.author == *me && m.seq_no > mark.upto) {
        return First::Gone;
    }
    let Some(first) = new().find(|m| m.author != *me) else {
        return if part.latest { First::Gone } else { First::Away };
    };
    // Others may be missing before it, unless what is loaded goes back to the last message read.
    let known =
        part.start <= mark.ts || first.seq_no == mark.seq + 1 || loaded().any(|m| m.seq_no > 0 && m.seq_no <= mark.seq);
    if known { First::At(first.ts) } else { First::Away }
}

/// The last message the user has seen of a chat read up to number `seen`: those that came in their sight
/// with "Mark as read on open" off ([`Chat::uncounted`]) are not new either.
fn past_seen(seen: u64, uncounted: &[u64]) -> u64 {
    // The list may be long: sorted once, not searched for every number.
    let mut after: Vec<u64> = uncounted.iter().copied().filter(|n| *n > seen).collect();
    after.sort_unstable();
    after.into_iter().fold(seen, |at, n| if n == at + 1 { n } else { at })
}

/// What is unread in `feed`.
fn unread(c: Ctx, (chat, parent): &Feed) -> Option<Mark> {
    let (seq, ts, count) = match parent {
        None => c.snap.with(|s| {
            let ch = s.chat(chat)?;
            if ch.unread == 0 {
                return Some((None, 0, 0));
            }
            let seq = ch.seen_seq.map(|seen| past_seen(seen, &ch.uncounted));
            // The time goes with the number: that of the last message seen, when loaded.
            let start = chat_part(c, chat).start;
            let ts = seq
                .filter(|seq| Some(*seq) != ch.seen_seq)
                .and_then(|seq| read_time(feed_of(s, chat, start), seq))
                .map_or(ch.seen_ts, |ts| ts.max(ch.seen_ts));
            Some((seq, ts, ch.unread))
        })?,
        Some(parent) => c.threads.with(|list| {
            list.iter()
                .find(|t| t.parent.chat_id == *chat && t.parent.ts == *parent)
                // A thread followed since it got its first reply, or a mention: nothing of it is read.
                .map(|t| (t.seen_seq.or(Some(0)), t.seen_ts, t.unread))
        })?,
    };
    (count > 0).then_some(Mark {
        seq: seq?,
        ts,
        count,
        read: false,
        upto: 0,
        seen: false,
    })
}

/// The time of the last message of `list` read up to number `seq`, if the list has one up to it.
fn read_time<'a>(list: impl IntoIterator<Item = &'a Message>, seq: u64) -> Option<Timestamp> {
    list.into_iter()
        .filter(|m| m.seq_no > 0 && m.seq_no <= seq)
        .map(|m| m.ts)
        .max()
}

/// The loaded messages of the feed of chat `chat` from time `start` on, with none missing between
/// ([`Part::start`]): not the parent of a thread kept further back, whose time says nothing of where
/// the user read up to.
fn feed_of<'a>(s: &'a Snapshot, chat: &'a ChatId, start: Timestamp) -> impl Iterator<Item = &'a Message> {
    s.messages
        .iter()
        .filter(move |m| m.chat_id == *chat && m.thread_parent.is_none() && m.ts >= start)
}

/// The number of the latest message of `feed` known.
fn latest(c: Ctx, (chat, parent): &Feed) -> u64 {
    let known = match parent {
        None => c.snap.with_untracked(|s| s.chat(chat).map_or(0, |ch| ch.last_seq)),
        Some(parent) => c.threads.with_untracked(|list| {
            list.iter()
                .find(|t| t.parent.chat_id == *chat && t.parent.ts == *parent)
                .map_or(0, |t| t.last_seq)
        }),
    };
    c.snap.with_untracked(|s| {
        s.messages
            .iter()
            .filter(|m| m.chat_id == *chat && m.thread_parent == *parent)
            .map(|m| m.seq_no)
            .fold(known, u64::max)
    })
}

/// What is new in `feed`: unread, or read since the user opened it, or both, from the first one on.
pub fn new_mark(c: Ctx, feed: &Feed) -> Option<Mark> {
    joined(unread(c, feed), c.fresh.with(|f| f.get(feed).copied()))
}

/// The mark of what is `unread` and what was `fresh` as the user opened the feed, before it. Unread
/// from among those (marked unread by the user), it is what is unread alone.
fn joined(unread: Option<Mark>, fresh: Option<Mark>) -> Option<Mark> {
    match (unread, fresh) {
        (Some(u), Some(f)) if f.seq < u.seq && f.upto <= u.seq => Some(Mark {
            count: f.count.saturating_add(u.count),
            read: false,
            ..f
        }),
        (u, f) => u.or(f),
    }
}

fn is_open(c: Ctx, (chat, parent): &Feed) -> bool {
    c.current.with_untracked(|cur| cur == chat) && parent.is_none_or(|p| c.thread.get_untracked() == Some(p))
}

/// `feed` is about to be read: where its new messages start is kept while it is open.
pub(super) fn keep(c: Ctx, feed: Feed) {
    if !is_open(c, &feed) || untrack(|| unread(c, &feed)).is_none() {
        return;
    }
    if let Some(mark) = untrack(|| new_mark(c, &feed)) {
        let upto = latest(c, &feed);
        c.fresh.update(|f| {
            f.insert(
                feed,
                Mark {
                    read: true,
                    upto,
                    ..mark
                },
            );
        });
    }
}

/// The user has the first new message of `feed` in view.
pub fn see_new(c: Ctx, feed: &Feed) {
    c.fresh.try_maybe_update(|f| {
        let unseen = f.get_mut(feed).filter(|mark| !mark.seen);
        let seen = unseen.is_some();
        if let Some(mark) = unseen {
            mark.seen = true;
        }
        (seen, ())
    });
}

/// Nothing is new in `feed` any more.
pub fn forget_new(c: Ctx, feed: &Feed) {
    c.fresh.try_maybe_update(|f| (f.remove(feed).is_some(), ()));
}

/// How long the user has the feed in front of them after the line "New" of what is read came into view before
/// it goes, and how long it then takes to fade (as `.new-line.fading` in the styles).
const FADE_AFTER_MS: u64 = 3000;
const FADE_MS: u64 = 400;

/// What a read mark of `feed` marks, whether its line has been seen or not: a fade is for this mark alone.
pub type Marked = (u64, Timestamp, u64);

/// A fade of a line "New" under way: its number and the mark it is for.
pub type Fade = (u64, Marked);

fn marks(c: Ctx, feed: &Feed) -> Option<(Marked, bool)> {
    c.fresh
        .try_with_untracked(|f| f.get(feed).filter(|m| m.read).map(|m| ((m.seq, m.ts, m.upto), m.seen)))
        .flatten()
}

/// Whether the line "New" of `feed` is fading: its mark is the one the fade is for.
pub fn new_fading(c: Ctx, feed: &Feed) -> bool {
    let fading = c.new_fading.with(|f| f.get(feed).copied());
    let mark = c.fresh.with(|f| f.get(feed).map(|m| (m.seq, m.ts, m.upto)));
    fading.is_some_and(|(_, marked)| mark == Some(marked))
}

/// How often a fade under way looks whether the user sees the feed.
const FADE_STEP_MS: u64 = 250;

thread_local! {
    /// The marks whose fade is under way, not to start it twice.
    static SCHEDULED: std::cell::RefCell<Vec<(Feed, Marked)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// The line "New" of what has been read goes once the user has had it in view and then had the feed before
/// them for a few seconds: read, the feed has been at its bottom (opened there, or got there), so with the
/// line seen all that is new has been. As they opened the feed, scrolled up to the line, or as the window came
/// to the front and read it. The seconds count only while the feed is in front of them: not in another window,
/// under the details, on "Files". A line not seen yet stays to lead there; so does one of what is not read
/// (the setting off), or one marked anew meanwhile.
fn fade_seen_new(c: Ctx, feed: Feed, marked: Marked) {
    let key = (feed.clone(), marked);
    if SCHEDULED.with_borrow(|s| s.contains(&key)) {
        return;
    }
    SCHEDULED.with_borrow_mut(|s| s.push(key));
    fade_step(c, feed, marked, 0);
}

fn fade_done(feed: &Feed, marked: Marked) {
    SCHEDULED.with_borrow_mut(|s| s.retain(|(f, m)| !(f == feed && *m == marked)));
}

/// One look of a fade under way, `shown` milliseconds of the feed in front of the user so far.
fn fade_step(c: Ctx, feed: Feed, marked: Marked, shown: u64) {
    set_timeout(
        move || {
            let same = marks(c, &feed).is_some_and(|(m, seen)| m == marked && seen);
            if !is_open(c, &feed) || !same || untrack(|| unread(c, &feed)).is_some() {
                return fade_done(&feed, marked);
            }
            let shown = match super::chats::in_view(c, &feed.0, feed.1) {
                true => shown + FADE_STEP_MS,
                false => shown,
            };
            if shown < FADE_AFTER_MS {
                return fade_step(c, feed, marked, shown);
            }
            fade_out(c, feed, marked);
        },
        std::time::Duration::from_millis(FADE_STEP_MS),
    );
}

/// The line fades (`.new-line.fading`), then its mark goes.
fn fade_out(c: Ctx, feed: Feed, marked: Marked) {
    static FADES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let fade = FADES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    c.new_fading.try_update(|f| f.insert(feed.clone(), (fade, marked)));
    set_timeout(
        move || {
            let ours = c
                .new_fading
                .try_with_untracked(|f| f.get(&feed).map(|f| f.0) == Some(fade));
            if ours == Some(true) {
                if marks(c, &feed).is_some_and(|(m, seen)| m == marked && seen) {
                    forget_new(c, &feed);
                }
                c.new_fading.try_update(|f| f.remove(&feed));
            }
            fade_done(&feed, marked);
        },
        std::time::Duration::from_millis(FADE_MS),
    );
}

/// "×" of the bar over `feed`: its new messages are read, wherever they are.
pub fn dismiss_new(c: Ctx, feed: &Feed) {
    if untrack(|| unread(c, feed)).is_some() {
        match feed {
            (chat, None) => super::chats::mark_chat_read(c, chat.clone()),
            (chat, Some(parent)) => super::threads::read_thread(c, chat.clone(), *parent),
        }
    }
    forget_new(c, feed);
}

/// Something has come unread in `feed`, with nothing unread there before: it alone is new once the user has
/// seen what was new as they opened the feed, or has answered it.
fn renew(c: Ctx, feed: &Feed) {
    let Some(mark) = c.fresh.with_untracked(|f| f.get(feed).copied()) else {
        return;
    };
    if mark.seen || answered(c, feed, mark.upto) {
        forget_new(c, feed);
    }
}

/// Whether the user has written in `feed` after message number `upto`, as far as it is loaded.
fn answered(c: Ctx, (chat, parent): &Feed, upto: u64) -> bool {
    c.snap.with_untracked(|s| {
        s.messages
            .iter()
            .any(|m| m.chat_id == *chat && m.thread_parent == *parent && m.author == s.me && m.seq_no > upto)
    })
}

/// What was new in a chat or thread is so no more once the user leaves it, or once something comes unread
/// after they have seen or answered it: that is what is new then.
pub fn watch_new(c: Ctx) {
    // The line of what is read goes once the user has had it in view ([`fade_seen_new`]).
    Effect::new(move |_| {
        let seen: Vec<(Feed, Marked)> = c.fresh.with(|f| {
            let seen = f.iter().filter(|(_, m)| m.read && m.seen);
            seen.map(|(feed, m)| (feed.clone(), (m.seq, m.ts, m.upto))).collect()
        });
        for (feed, marked) in seen {
            fade_seen_new(c, feed, marked);
        }
    });
    Effect::new(move |_| {
        let (current, thread) = (c.current.get(), c.thread.get());
        c.fresh.try_maybe_update(|f| {
            let before = f.len();
            f.retain(|(chat, parent), _| *chat == current && parent.is_none_or(|p| thread == Some(p)));
            (f.len() != before, ())
        });
    });
    Effect::new(move |before: Option<Vec<(Feed, bool)>>| {
        let chat = c.current.get();
        let thread = c.thread.get().map(|parent| (chat.clone(), Some(parent)));
        let now: Vec<_> = std::iter::once((chat, None))
            .chain(thread)
            .map(|feed| {
                let any = unread(c, &feed).is_some();
                (feed, any)
            })
            .collect();
        for (feed, _) in now.iter().filter(|(_, any)| *any) {
            if before.iter().flatten().any(|(of, any)| of == feed && !any) {
                renew(c, feed);
            }
        }
        now
    });
}

/// The messages loaded of chat `id`'s feed.
pub fn chat_part(c: Ctx, id: &ChatId) -> Part {
    let whole = !c.live || c.exhausted.with(|e| e.contains(id));
    Part {
        start: if whole {
            0
        } else {
            super::chats::cursor(id).unwrap_or(Timestamp::MAX)
        },
        latest: c.detached.with(|d| d.as_ref().is_none_or(|d| d.chat != *id)) && super::chats::history_loaded(id),
    }
}

/// Goes to the first message of `feed` new by `mark`, loading the messages around it if they are not
/// there.
pub fn jump_to_new(c: Ctx, feed: Feed, mark: Mark) {
    let id = match feed {
        (chat, Some(parent)) => return super::threads::go_to_new(c, (chat, parent), mark),
        (chat, None) => chat,
    };
    if let Some(ts) = first_in_chat(c, &id, mark) {
        return c.place.set(Some((id, ListPlace::At(ts, BELOW_TOP))));
    }
    if !c.live {
        return;
    }
    let token = super::dates::begin(c);
    spawn_local(async move {
        let Some(read) = read_ts(c, &id, mark, token).await else {
            return;
        };
        let mark = Mark { ts: read, ..mark };
        if let Ok(Some(at)) = super::dates::open_near(c, &id, read.saturating_add(1), token).await {
            let ts = first_in_chat(c, &id, mark).unwrap_or(at);
            c.place.set(Some((id, ListPlace::At(ts, BELOW_TOP))));
        }
    });
}

/// How many pages back [`read_ts`] looks for the last message read at most.
const PAGES_BACK: u32 = 25;

/// The time of the last message read of chat `id` by `mark`, for the jump `token`. Telemost may not
/// tell it with its number: then it is that of the message numbered so, or the last before it, from
/// the messages loaded or else from pages further back; past [`PAGES_BACK`] of them, the oldest one
/// found, all of them unread. `None` when the jump is dropped or a page fails.
async fn read_ts(c: Ctx, id: &ChatId, mark: Mark, token: u64) -> Option<Timestamp> {
    if mark.ts > 0 || mark.seq == 0 {
        return Some(mark.ts);
    }
    let start = untrack(|| chat_part(c, id).start);
    if let Some(ts) = c.snap.with_untracked(|s| read_time(feed_of(s, id, start), mark.seq)) {
        return Some(ts);
    }
    let here = || super::dates::going(token) && c.current.with_untracked(|cur| cur == id);
    let mut before = c
        .snap
        .with_untracked(|s| super::chats::older_page_before(s, id, super::chats::cursor(id)));
    c.jumping.set(Some(id.clone()));
    let mut found = None;
    for _ in 0..PAGES_BACK {
        let page = Page::Before(before.unwrap_or(Timestamp::MAX));
        let page = super::chats::history_with_reads(c, id, page).await;
        if !here() {
            if super::dates::going(token) {
                c.jumping.set(None);
            }
            return None;
        }
        let page = match page {
            Ok(page) => page,
            Err(e) => {
                c.jumping.set(None);
                super::failed(c, tr().err_jump_message, e);
                return None;
            }
        };
        let feed: Vec<_> = page
            .messages
            .into_iter()
            .filter(|m| m.thread_parent.is_none())
            .collect();
        // Back at the start of the chat, nothing of it was read.
        found = read_time(&feed, mark.seq).or_else(|| (!page.more).then_some(0));
        if found.is_some() {
            break;
        }
        before = page.oldest.or_else(|| feed.iter().map(|m| m.ts).min());
        if before.is_none() {
            break;
        }
    }
    let read = found.or(before.map(|ts| ts.saturating_sub(1)));
    if read.is_none() {
        c.jumping.set(None);
    }
    read
}

/// The first new message of chat `id` by `mark` that the feed shows: in a date open, not one of the
/// latest messages waiting below it.
fn first_in_chat(c: Ctx, id: &ChatId, mark: Mark) -> Option<Timestamp> {
    let part = untrack(|| chat_part(c, id));
    let to = super::dates::stretch_of(c, id);
    c.snap
        .with_untracked(|s| {
            let mut list = s.channel_messages(id);
            if let Some(to) = to {
                list.retain(|m| m.ts <= to);
            }
            first_new(&list, &s.me, mark, part)
        })
        .ts()
}

/// The first new reply of those `pages` of thread `thread` show.
pub(super) fn first_in_thread(c: Ctx, (chat, parent): &Thread, pages: &super::ThreadPages, mark: Mark) -> First {
    c.snap.with_untracked(|s| {
        let mut list = s.thread_replies(chat, *parent);
        list.retain(|m| pages.shows(m.ts));
        first_new(&list, &s.me, mark, pages.part(c.live))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn messages(list: &[(Timestamp, u64, &str)]) -> Vec<Message> {
        let sample = mostik_core::mock::demo(0).messages.remove(0);
        let message = |&(ts, seq_no, author): &(Timestamp, u64, &str)| Message {
            ts,
            seq_no,
            author: UserId(author.into()),
            ..sample.clone()
        };
        list.iter().map(message).collect()
    }

    fn mark(seq: u64, ts: Timestamp) -> Mark {
        Mark {
            seq,
            ts,
            count: 1,
            read: false,
            upto: 0,
            seen: false,
        }
    }

    const ALL: Part = Part { start: 0, latest: true };

    #[test]
    fn what_came_in_sight_is_not_new() {
        assert_eq!(past_seen(5, &[]), 5);
        assert_eq!(past_seen(5, &[7, 6]), 7);
        // Number 7 came out of sight: new, and so is what is after it.
        assert_eq!(past_seen(5, &[6, 8]), 6);
        // Numbers from before it, twice, or very many.
        assert_eq!(past_seen(5, &[3, 7, 6, 6]), 7);
        let many: Vec<u64> = (6..20_006).rev().collect();
        assert_eq!(past_seen(5, &many), 20_005);
    }

    #[test]
    fn the_last_message_read_is_found_by_its_number() {
        let list = messages(&[(10, 1, "anna"), (15, 0, "anna"), (20, 2, "me"), (40, 4, "anna")]);
        assert_eq!(read_time(&list, 3), Some(20));
        assert_eq!(read_time(&list, 4), Some(40));
        assert_eq!(read_time(&list, 0), None);
    }

    /// The parent of a thread kept far back is no sign of where the user read up to: only the part
    /// loaded with none missing is looked at.
    #[test]
    fn a_parent_kept_far_back_does_not_tell_the_time_read() {
        let mut s = mostik_core::mock::demo(0);
        let id = s.messages[0].chat_id.clone();
        s.messages = messages(&[(10, 10, "anna"), (981, 981, "anna"), (990, 990, "anna")]);
        assert_eq!(read_time(feed_of(&s, &id, 0), 900), Some(10));
        assert_eq!(read_time(feed_of(&s, &id, 981), 900), None);
        assert_eq!(read_time(feed_of(&s, &id, 981), 985), Some(981));
    }

    /// With "Mark as read on open" off, what came in sight is read: the time goes with the number.
    #[test]
    fn the_time_of_the_last_message_seen_goes_with_its_number() {
        let c = crate::ops::test_ctx();
        let id = ChatId("general".into());
        let mut s = mostik_core::mock::demo(0);
        s.messages.retain(|m| m.chat_id != id);
        let mut list = messages(&[(50, 5, "anna"), (60, 6, "anna"), (70, 7, "boris")]);
        for m in &mut list {
            (m.chat_id, m.thread_parent) = (id.clone(), None);
        }
        s.messages.extend(list);
        let ch = s.chats.iter_mut().find(|ch| ch.id == id).expect("a chat");
        (ch.unread, ch.last_seq, ch.seen_seq, ch.seen_ts, ch.uncounted) = (1, 7, Some(5), 50, vec![6]);
        c.snap.set(s);
        let mark = untrack(|| new_mark(c, &(id, None))).expect("one unread");
        assert_eq!((mark.seq, mark.ts, mark.count), (6, 60, 1));
    }

    #[test]
    fn the_first_new_message_is_the_first_of_others_after_the_last_read() {
        let me = UserId("me".into());
        let list = messages(&[
            (10, 1, "anna"),
            (20, 2, "me"),
            (30, 3, "me"),
            (40, 4, "anna"),
            (50, 5, "boris"),
        ]);
        assert_eq!(first_new(&list, &me, mark(1, 10), ALL), First::At(40));
        assert_eq!(first_new(&list, &me, mark(4, 40), ALL), First::At(50));
        // Nothing read yet: from the first one on.
        assert_eq!(first_new(&list, &me, mark(0, 0), ALL), First::At(10));
        // All read, or the new ones deleted.
        assert_eq!(first_new(&list, &me, mark(5, 50), ALL), First::Gone);
        // The user has answered since they read it: nothing is new. Kept unread by the user, it is.
        let read = Mark {
            read: true,
            ..mark(1, 10)
        };
        assert_eq!(first_new(&list, &me, read, ALL), First::Gone);
        // Marked unread by the user from before their own answers: once read, those answers are no
        // new answer.
        let marked = Mark {
            read: true,
            upto: 5,
            ..mark(1, 10)
        };
        assert_eq!(first_new(&list, &me, marked, ALL), First::At(40));
        assert_eq!(first_new(&list, &me, Mark { upto: 2, ..marked }, ALL), First::Gone);
        assert_eq!(
            first_new(
                &list,
                &me,
                Mark {
                    read: true,
                    ..mark(4, 40)
                },
                ALL
            ),
            First::At(50)
        );
    }

    /// Of a long run of new messages only the latest are loaded: the first of those is not the first
    /// new one.
    #[test]
    fn a_first_new_message_not_loaded_is_away() {
        let me = UserId("me".into());
        let list = messages(&[(40, 4, "anna"), (50, 5, "boris")]);
        let from_40 = Part {
            start: 40,
            latest: true,
        };
        assert_eq!(first_new(&list, &me, mark(1, 10), from_40), First::Away);
        assert_eq!(first_new(&list, &me, mark(3, 30), from_40), First::At(40));
        assert_eq!(first_new(&list, &me, mark(4, 40), from_40), First::At(50));
        // Number 3 was deleted: the page asked for from the last read one on tells there is none.
        assert_eq!(
            first_new(
                &list,
                &me,
                mark(2, 20),
                Part {
                    start: 20,
                    latest: true
                }
            ),
            First::At(40)
        );
        // The parent of an open thread is kept though messages after it are not loaded.
        let list = messages(&[(5, 1, "anna"), (40, 4, "anna")]);
        assert_eq!(first_new(&list, &me, mark(2, 20), from_40), First::Away);
        // A stretch of older messages: the new ones are after it.
        assert_eq!(
            first_new(
                &list,
                &me,
                mark(9, 90),
                Part {
                    start: 0,
                    latest: false
                }
            ),
            First::Away
        );
    }

    /// Messages that come below what the user has not got to yet add to it; `None` of either is the other.
    #[test]
    fn what_comes_unread_joins_what_was_new() {
        let fresh = Mark {
            read: true,
            count: 3,
            ..mark(7, 70)
        };
        let both = joined(Some(mark(10, 100)), Some(fresh)).unwrap();
        assert_eq!((both.seq, both.ts, both.count, both.read), (7, 70, 4, false));
        assert_eq!(joined(None, Some(fresh)), Some(fresh));
        assert_eq!(joined(Some(mark(10, 100)), None), Some(mark(10, 100)));
        // Marked unread from further up: that counts them all.
        assert_eq!(joined(Some(mark(5, 50)), Some(fresh)), Some(mark(5, 50)));
        // Marked unread from among those new as the feed opened (11 to 20): those alone.
        let fresh = Mark {
            read: true,
            count: 10,
            upto: 20,
            ..mark(10, 100)
        };
        assert_eq!(joined(Some(mark(18, 180)), Some(fresh)), Some(mark(18, 180)));
        // What comes after them joins them.
        let both = joined(Some(mark(20, 200)), Some(fresh)).unwrap();
        assert_eq!((both.seq, both.count), (10, 11));
    }

    /// What comes after the user's answer to the new messages is new alone, though they have not seen the line
    /// of those; with no answer it joins them.
    #[test]
    fn what_comes_after_the_answer_is_new_alone() {
        let c = crate::ops::test_ctx();
        let id = ChatId("general".into());
        let feed = (id.clone(), None);
        let set = |list: &[(Timestamp, u64, &str)], unread, seen| {
            let mut s = mostik_core::mock::demo(0);
            s.me = UserId("me".into());
            s.messages = messages(list);
            for m in &mut s.messages {
                (m.chat_id, m.thread_parent) = (id.clone(), None);
            }
            let last = s.messages.last().expect("a message").seq_no;
            let ch = s.chats.iter_mut().find(|ch| ch.id == id).expect("a chat");
            (ch.unread, ch.last_seq, ch.seen_seq, ch.seen_ts) = (unread, last, Some(seen), seen * 10);
            ch.uncounted.clear();
            c.snap.set(s);
        };
        let new = || untrack(|| new_mark(c, &feed)).map(|mark| (mark.seq, mark.count));
        c.current.set(id.clone());
        let opened = [(70, 7, "anna"), (80, 8, "boris")];
        set(&opened, 2, 6);
        keep(c, feed.clone());

        let more = [opened[0], opened[1], (100, 10, "anna")];
        set(&more, 1, 8);
        renew(c, &feed);
        assert_eq!(new(), Some((6, 3)));

        let answered = [opened[0], opened[1], (90, 9, "me"), (100, 10, "anna")];
        set(&answered, 1, 9);
        renew(c, &feed);
        assert_eq!(new(), Some((9, 1)));
    }

    #[test]
    fn what_was_new_stays_marked_in_the_open_chat_only() {
        let c = crate::ops::test_ctx();
        let (id, other) = (ChatId("general".into()), ChatId("dev".into()));
        let mut s = mostik_core::mock::demo(0);
        for ch in &mut s.chats {
            (ch.unread, ch.last_seq, ch.seen_seq, ch.seen_ts) = (3, 9, Some(6), 60);
        }
        c.snap.set(s);
        c.current.set(id.clone());
        for id in [&id, &other] {
            keep(c, (id.clone(), None));
            c.snap.update(|s| s.read_chat(id));
        }
        let of = |id: &ChatId| untrack(|| new_mark(c, &(id.clone(), None)));
        let kept = of(&id).expect("the open chat keeps its mark");
        assert_eq!(
            (kept.seq, kept.ts, kept.count, kept.read, kept.upto),
            (6, 60, 3, true, 9)
        );
        assert_eq!(of(&other), None);
        dismiss_new(c, &(id.clone(), None));
        assert_eq!(of(&id), None);
    }
}
