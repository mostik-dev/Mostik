//! Threads: the thread pane, its replies, and the followed threads of the "Threads" view.

use std::borrow::Borrow;

use leptos::prelude::*;
use leptos::task::spawn_local;
use mostik_core::*;

use crate::app::Ctx;
use crate::app::drafts::DraftKey;
#[cfg(doc)]
use crate::bridge::LiveEvent;
use crate::bridge::{self, HistoryPage, Page};
use crate::i18n::tr;

use super::chats::{Done, connection_mark, is_deleted, load_latest, older_retry_pause, reacted_since, reactions_mark};
use super::failed;
use super::nav::Spot;
use super::snapshot::in_sight;
use super::thread_pages::{End, ThreadPages, covered, merge_replies, to_evict, total};
use super::unread::{self, First, Mark};

/// A thread: its chat and the message it is under.
pub type Thread = (ChatId, Timestamp);

/// How many deleted replies [`DELETED_REPLIES`] keeps.
const DELETED_REPLIES_KEPT: usize = 500;

thread_local! {
    /// Replies seen as they came in a thread open with "Mark as read on open" off, by number, past its read
    /// position: not counted unread, as [`Chat::uncounted`] in a chat. Forgotten as the thread is read or
    /// the followed-thread list comes again with Telemost's counts.
    static UNCOUNTED: std::cell::RefCell<std::collections::HashMap<Thread, Vec<u64>>> = Default::default();
    /// The replies deleted this session, the latest [`DELETED_REPLIES_KEPT`]: Telemost's unread counts take
    /// them in ([`apply::leave_out`]).
    static DELETED_REPLIES: std::cell::RefCell<std::collections::VecDeque<apply::DeletedReply>> = Default::default();
    /// Threads Telemost said the user stopped following ([`LiveEvent::ThreadLeft`]), each with
    /// the number of list loads ([`LOADS`]) started by then. A reply there does not bring one
    /// back, though the parent is the user's; Telemost's word does: the user's own reply or a
    /// mention there, [`LiveEvent::ThreadJoined`], or a list that has it and was asked for after
    /// the user left (the backend keeps out of its lists the threads left on its connection).
    static LEFT: std::cell::RefCell<std::collections::HashMap<(ChatId, Timestamp), u64>> = Default::default();
    /// Loads of the followed-thread list started ([`load_threads`]).
    static LOADS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    /// The mark of the changes of messages ([`reactions_mark`]) at the last of those: the changes since came over
    /// this connection.
    static LOADED_AT: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    /// The thread opening again at start, not by the user: read only as its chat would be.
    static RESTORED: std::cell::RefCell<Option<(ChatId, Timestamp)>> = const { std::cell::RefCell::new(None) };
    /// The number of the last load of a thread's replies ([`ThreadPages`]).
    static LOAD: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    /// The number of the last thread opened: a jump to a reply on its way ends with the next one.
    static OPENED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    /// The reply a jump on its way is to show, and its thread: what the pane shows meanwhile is not
    /// what the user has come to read.
    static AWAITED: std::cell::RefCell<Option<(Thread, Timestamp)>> = const { std::cell::RefCell::new(None) };
    /// Where the thread opened is on its way to, when not to a reply jumped to.
    static GOING: std::cell::Cell<Option<Goal>> = const { std::cell::Cell::new(None) };
    /// The thread the user has opened at its first new reply, with the time and the number of its last
    /// reply known then: read once they come to the latest ones, whatever the setting, as one that
    /// opens at those is. Not for a reply come since: that is read only once they get to it.
    static TO_READ: std::cell::RefCell<Option<(Thread, (Timestamp, u64))>> = const { std::cell::RefCell::new(None) };
    /// The end of the last load of the followed-thread list ([`load_threads`]).
    static LISTED: std::cell::RefCell<std::rc::Rc<Done>> = std::cell::RefCell::default();
    /// Whether the followed-thread list has come: whether the user follows a thread goes by it.
    static LIST: std::cell::Cell<Listed> = const { std::cell::Cell::new(Listed::Coming) };
    /// The connection the followed-thread list known came over ([`counts_current`]).
    static LISTED_OVER: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
    /// Chats the user has left this session, and how many times: a list of threads asked for before
    /// may have theirs still ([`drop_departed`]).
    static GONE: std::cell::RefCell<std::collections::HashMap<ChatId, u64>> = Default::default();
    /// The thread not to be read at its bottom for now ([`held`]).
    static HELD: std::cell::RefCell<Option<Held>> = const { std::cell::RefCell::new(None) };
    /// The load of each thread's latest page on its way ([`load_latest_replies`]).
    static LATEST: std::cell::RefCell<std::collections::HashMap<Thread, LatestLoad>> = Default::default();
}

/// A load of a thread's latest page on its way: the connection it was asked over, the time and the
/// number of the last reply known as the user opened the thread meanwhile, if they did, and the end
/// that everyone waiting for the page waits for.
struct LatestLoad {
    connection: u64,
    opened: Option<(Timestamp, u64)>,
    done: std::rc::Rc<Done>,
}

/// The open thread whose latest page, after a reconnection, brought unread replies the user has not had in
/// view, or did not reach back to the first of them, as a chat's may (see `chats::held`).
struct Held {
    thread: Thread,
    /// The user has had the line "New" in view.
    line_seen: bool,
}

/// What is known of the followed-thread list ([`load_threads`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Listed {
    /// None has come yet: one is on its way.
    Coming,
    /// None came: the load failed.
    Failed,
    /// One came, if empty: the user follows no thread.
    Known,
}

/// How many pages before the latest replies are asked for to find the first new reply of a read
/// marker with no time ([`toward`]).
const BACK_PAGES_MAX: u32 = 20;

/// How many threads [`Ctx::thread_pages`] has; then one goes for each that comes ([`to_evict`]).
const PAGES_MAX: usize = 200;

fn next_load() -> u64 {
    LOAD.set(LOAD.get() + 1);
    LOAD.get()
}

/// The connection is new: pushes may have been missed, every thread's latest replies are asked for
/// again, and those loaded so far are not taken to go on with what comes now.
pub(super) fn forget_loaded(c: Ctx) {
    c.thread_pages.update(|all| {
        c.snap.with_untracked(|s| {
            for ((chat, parent), pages) in all.iter_mut() {
                pages.cut(|| {
                    s.messages
                        .iter()
                        .filter(|m| m.chat_id == *chat && m.thread_parent == Some(*parent))
                        .map(|m| m.ts)
                        .max()
                });
            }
        })
    });
}

/// Chat `id` is gone with its messages: nothing of its threads is loaded, and none is followed.
pub(super) fn forget_chat(c: Ctx, id: &ChatId) {
    forget_threads(c, |(chat, _)| chat == id);
    super::thread_faces::forget_chat(c, id);
    GONE.with_borrow_mut(|gone| *gone.entry(id.clone()).or_default() += 1);
    c.threads.try_maybe_update(|list| {
        let before = list.len();
        list.retain(|t| &t.parent.chat_id != id);
        (list.len() != before, ())
    });
}

/// Whether the user has left chat `id` this session and is not back in it.
pub(super) fn departed(s: &Snapshot, id: &ChatId) -> bool {
    s.chat(id).is_none() && departures(id) > 0
}

/// How many times the user has left chat `id` this session: what was asked for before the last one is
/// not for a chat joined again.
pub(super) fn departures(id: &ChatId) -> u64 {
    GONE.with_borrow(|gone| gone.get(id).copied().unwrap_or(0))
}

/// Takes the threads of chats the user has left out of a list from the backend.
fn drop_departed(s: &Snapshot, threads: &mut Vec<FollowedThread>) {
    threads.retain(|t| !departed(s, &t.parent.chat_id));
}

/// Message `parent` of chat `chat` is gone with the replies of its thread, if it had one.
pub(super) fn forget_thread(c: Ctx, chat: &ChatId, parent: Timestamp) {
    forget_threads(c, |(of, ts)| of == chat && *ts == parent);
}

/// A reply of the thread of message `parent` of chat `chat` was deleted: a count of its replies asked
/// for before that does not hold ([`total`]).
pub(super) fn reply_deleted(c: Ctx, chat: &ChatId, parent: Timestamp) {
    c.thread_pages.try_maybe_update(|all| {
        if let Some(pages) = all.get_mut(&(chat.clone(), parent)) {
            pages.reply_deleted();
        }
        // Nothing shown depends on it.
        (false, ())
    });
}

/// The number of the last deletion of a reply of thread `thread`.
fn deletions(c: Ctx, thread: &Thread) -> u64 {
    c.thread_pages
        .with_untracked(|all| all.get(thread).map_or(0, ThreadPages::deletions))
}

/// Nothing of the threads `gone` is loaded: the pages of them on their way are not taken, and no one
/// waits for them.
fn forget_threads(c: Ctx, gone: impl Fn(&Thread) -> bool) {
    c.thread_pages.try_maybe_update(|all| {
        let before = all.len();
        all.retain(|thread, _| !gone(thread));
        (all.len() != before, ())
    });
    let loads: Vec<_> = LATEST.with_borrow_mut(|l| l.extract_if(|thread, _| gone(thread)).collect());
    for (_, load) in loads {
        load.done.finish();
    }
}

/// The thread of message `parent` in chat `chat` opens again at start, or none any more.
pub(super) fn set_restored(thread: Option<(ChatId, Timestamp)>) {
    RESTORED.set(thread);
}

/// How many threads [`LEFT`] remembers; then it starts afresh.
const LEFT_MAX: usize = 200;

/// The user no longer follows the thread of message `parent`: it leaves the list.
pub(super) fn leave_thread(c: Ctx, chat_id: ChatId, parent: Timestamp) {
    c.threads
        .update(|list| list.retain(|t| t.parent.chat_id != chat_id || t.parent.ts != parent));
    LEFT.with_borrow_mut(|left| {
        if left.len() >= LEFT_MAX {
            left.clear();
        }
        left.insert((chat_id, parent), LOADS.get());
    });
}

/// Telemost made the user follow the thread of message `parent` again.
pub(super) fn rejoin_thread(chat_id: ChatId, parent: Timestamp) {
    LEFT.with_borrow_mut(|left| left.remove(&(chat_id, parent)));
}

/// Takes a list from the backend into account: the threads in it that the user left before
/// load number `load` went out are followed again; the others left stay out of it.
fn settle_left(threads: &mut Vec<FollowedThread>, load: u64) {
    LEFT.with_borrow_mut(|left| {
        threads.retain(|t| {
            let key = (t.parent.chat_id.clone(), t.parent.ts);
            match left.get(&key) {
                Some(by) if *by >= load => false,
                Some(_) => {
                    left.remove(&key);
                    true
                }
                None => true,
            }
        })
    });
}

/// Opens the thread of message `parent` of the current chat, as the user asked: in place of what
/// the right pane shows.
pub fn open_thread(c: Ctx, parent: Timestamp) {
    let on_date = super::dates::on_date(c, &c.current.get_untracked(), parent);
    show_thread(c, parent, on_date);
}

/// Opens the thread of message `parent` of the current chat at its reply `ts` and calls `then` once
/// the reply is there to be shown: one no page has brought yet comes with a page from it on. Not if
/// the page fails, nor if the user has gone elsewhere or jumped again meanwhile; `missing` if the
/// thread has no such reply.
pub(super) fn open_thread_at(
    c: Ctx,
    parent: Timestamp,
    ts: Timestamp,
    then: impl FnOnce() + 'static,
    missing: impl FnOnce() + 'static,
) {
    // Not of a date, though the jump may have opened a stretch of history to reach the parent: the
    // user asked for the reply, and the thread stays as that stretch goes.
    let thread = open_pane(c, parent, false);
    let opened = OPENED.get();
    if !c.live || show_reply(c, &thread, ts) {
        load_opened(c, thread);
        return then();
    }
    AWAITED.set(Some((thread.clone(), ts)));
    let here = {
        let thread = thread.clone();
        move || jump_going(opened) && is_open(c, &thread)
    };
    let known = c
        .thread_pages
        .with_untracked(|all| all.get(&thread).is_some_and(ThreadPages::up_to_date));
    spawn_local(async move {
        // Once the jump is over, shown or not, the thread is read as any other: once at its bottom.
        let over = || {
            if jump_going(opened) {
                AWAITED.set(None);
                read_shown_end(c);
            }
        };
        // It is mostly among the latest ones; with those there, it is not.
        if known {
            load_opened(c, thread.clone());
        } else {
            load_latest_replies(c, thread.clone(), true).await;
        }
        while here() && !show_reply(c, &thread, ts) {
            // The replies before it come as the pane, at the top of the page, asks for them.
            let asked = Asked::new(c, &thread, Page::After(ts.saturating_sub(1)));
            let page = asked.answer(&thread).await;
            match (page, jump_answer(here(), asked.up_to_date())) {
                (_, Answer::Dropped) => return over(),
                (Err(e), _) => {
                    over();
                    return failed(c, tr().err_jump_message, e);
                }
                (Ok(_), Answer::AskAgain) => {}
                (Ok(page), Answer::Counts) => {
                    take_page(c, &thread, &asked, page);
                    break;
                }
            }
        }
        let here = here();
        let shown = here && show_reply(c, &thread, ts);
        over();
        if shown {
            then();
        } else if here {
            missing();
        }
    });
}

/// A jump to a reply on its way is dropped: another one, to any message, takes its place, or the
/// user leaves the chat, even to come back to the same thread.
pub(super) fn drop_jump() {
    OPENED.set(OPENED.get() + 1);
    AWAITED.set(None);
    GOING.set(None);
    TO_READ.set(None);
}

/// Whether the jump that opened thread number `opened` ([`OPENED`]) is still on its way.
fn jump_going(opened: u64) -> bool {
    OPENED.get() == opened
}

/// What becomes of the page a jump to a reply asked for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Answer {
    Counts,
    AskAgain,
    Dropped,
}

/// The page a jump asked for has come: it counts while the jump is still `going` in the thread open,
/// else it is not put in, since the page of a later jump may be newer and have fewer replies (one was
/// deleted). Asked for over a connection lost since (not `up_to_date`), it is asked for again.
fn jump_answer(going: bool, up_to_date: bool) -> Answer {
    match (going, up_to_date) {
        (false, _) => Answer::Dropped,
        (true, false) => Answer::AskAgain,
        (true, true) => Answer::Counts,
    }
}

/// Has the pane show the stretch of replies with message `ts` of thread `thread` in it, if it is
/// loaded: a reply, or the parent, which always shows. Returns whether it is.
fn show_reply(c: Ctx, thread: &Thread, ts: Timestamp) -> bool {
    let (chat, parent) = thread;
    if ts == *parent {
        return true;
    }
    let there = c.snap.with_untracked(|s| {
        s.messages
            .iter()
            .any(|m| m.chat_id == *chat && m.ts == ts && m.thread_parent == Some(*parent))
    });
    // One that came by push with replies missing before it is in no stretch till its page comes.
    let shown = there
        && c.thread_pages
            .try_maybe_update(|all| match all.get_mut(thread) {
                Some(pages) if pages.has(ts) => {
                    pages.show(Some(ts));
                    (true, true)
                }
                pages => (false, pages.is_none_or(|pages| pages.shows(ts))),
            })
            .unwrap_or(false);
    if shown {
        // The user is at it from now on, not where the pane still is: the latest page may come
        // before the pane has moved.
        super::nav::keep_thread_spot(chat, *parent, Spot::At(ts, 0.0));
    }
    shown
}

/// Shows the thread of message `parent` of the current chat in the right pane, opened from a
/// stretch of history when `on_date`, and loads its replies. Open already, it stays where it is, or
/// goes on to where it was on its way (a double click).
fn show_thread(c: Ctx, parent: Timestamp, on_date: bool) {
    let thread = (c.current.get_untracked(), parent);
    let same = c.thread.get_untracked() == Some(parent);
    let goal = match awaited(&thread) {
        Some(_) if same => Some(GOING.get().unwrap_or_else(|| goal(c, &thread))),
        _ => (!same).then(|| goal(c, &thread)),
    };
    open_pane(c, parent, on_date);
    match goal.filter(|_| c.live) {
        Some(goal) => {
            let by_user = !take_restored(&thread);
            go_to(c, thread, goal, Some(by_user));
        }
        None => load_opened(c, thread),
    }
}

/// Where a thread shows as it opens.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Goal {
    /// Where the user left it: this reply this far below the top of the view.
    Left(Timestamp, f64),
    /// At the first new reply.
    New(Mark),
    /// At its start: the user does not follow it, so how far they have read it is not known.
    Start,
    Bottom,
    /// Not known yet: the followed-thread list, which tells whether the user follows it and how far
    /// they have read it, is on its way.
    Unknown,
}

/// Where thread `thread` is to show: where the user left it this session, if not at its bottom; else at
/// the first new reply.
fn goal(c: Ctx, thread: &Thread) -> Goal {
    goal_at(c, thread, super::nav::thread_spot(&thread.0, thread.1))
}

/// [`goal`], with the user having left the thread at `left`.
fn goal_at(c: Ctx, thread: &Thread, left: Option<Spot>) -> Goal {
    let (chat, parent) = thread;
    if let Some(Spot::At(ts, offset)) = left {
        return Goal::Left(ts, offset);
    }
    if let Some(mark) = untrack(|| unread::new_mark(c, &(chat.clone(), Some(*parent)))) {
        return Goal::New(mark);
    }
    if left.is_some() || !has_replies(c, thread) {
        return Goal::Bottom;
    }
    let followed = match LIST.get() {
        Listed::Coming => return Goal::Unknown,
        // With no list of them it may well be one the user follows.
        Listed::Failed => true,
        Listed::Known => c
            .threads
            .with_untracked(|list| list.iter().any(|t| t.parent.chat_id == *chat && t.parent.ts == *parent)),
    };
    if followed { Goal::Bottom } else { Goal::Start }
}

/// The time the replies of a thread of message `parent` are shown from to be at `goal`.
fn from(goal: Goal, parent: Timestamp) -> Timestamp {
    match goal {
        Goal::Left(ts, _) => ts,
        Goal::New(mark) => mark.ts.max(parent).saturating_add(1),
        Goal::Start | Goal::Bottom | Goal::Unknown => parent.saturating_add(1),
    }
}

/// Whether read marker `mark` has the number of the last reply read and not its time: where the new
/// replies start is found by the numbers of those loaded.
fn untimed(mark: Mark) -> bool {
    mark.ts == 0 && mark.seq > 0
}

/// Read marker `mark` with a time when it has none ([`untimed`]): that of the latest of `replies`
/// it has read, if any. The new ones start after it.
fn with_time<M: Borrow<Message>>(mark: Mark, replies: &[M]) -> Mark {
    if !untimed(mark) {
        return mark;
    }
    let read = replies
        .iter()
        .map(M::borrow)
        .filter(|m| m.seq_no > 0 && m.seq_no <= mark.seq);
    Mark {
        ts: read.map(|m| m.ts).max().unwrap_or(0),
        ..mark
    }
}

/// `goal` in thread `thread`, its first new reply found by the replies loaded when its read marker has
/// no time.
fn timed(c: Ctx, (chat, parent): &Thread, goal: Goal) -> Goal {
    match goal {
        Goal::New(mark) if untimed(mark) => c
            .snap
            .with_untracked(|s| Goal::New(with_time(mark, &s.thread_replies(chat, *parent)))),
        goal => goal,
    }
}

/// Has the pane of thread `thread`, which is open, show its first new reply.
pub(super) fn go_to_new(c: Ctx, thread: Thread, mark: Mark) {
    go_to(c, thread, Goal::New(mark), None);
}

/// Has the pane of thread `thread`, which is open, go to `goal`, with the replies there loaded. With
/// `opened` the thread has just been opened (by the user or not) and its latest replies are loaded
/// first, as [`load_thread`] does. Till the pane is there, what it shows is not what the user has
/// come to read: so too after a failure, which the thread opened again or the bar to the new replies
/// tries again.
fn go_to(c: Ctx, thread: Thread, goal: Goal, opened: Option<bool>) {
    let parent = thread.1;
    // The last reply as the thread opens: one that comes after it is read only once the user gets to it.
    let known = last_reply(c, &thread);
    to_read(&thread, goal, opened, known);
    if goal == Goal::Bottom || settle(c, &thread, goal) {
        if goal == Goal::Bottom {
            super::nav::keep_thread_spot(&thread.0, parent, Spot::Bottom);
        }
        c.thread_place.set(Some(thread.clone()));
        if let Some(by_user) = opened {
            spawn_local(load_latest_replies(c, thread, by_user));
        }
        return;
    }
    // Its own number: another one, a jump or a reply sent takes its place.
    OPENED.set(OPENED.get() + 1);
    let number = OPENED.get();
    await_goal(&thread, goal);
    let up_to_date = c
        .thread_pages
        .with_untracked(|all| all.get(&thread).is_some_and(ThreadPages::up_to_date));
    spawn_local(async move {
        match opened {
            Some(by_user) => load_latest_replies(c, thread.clone(), by_user).await,
            // The latest page failed or is on its way: the first new reply goes by it (the bar to the
            // new replies tries again). Not read for that.
            None if !up_to_date => load_latest_replies(c, thread.clone(), false).await,
            None => {}
        }
        let settled = reach(c, &thread, goal, (opened, known), number).await;
        if settled && jump_going(number) {
            AWAITED.set(None);
            GOING.set(None);
            c.thread_place.set(Some(thread.clone()));
            // Read as the user gets to the last reply: at once if the pane is at the bottom already.
            read_shown_end(c);
        }
    });
}

/// Thread `thread`, opened by the user (`opened`) at its first new reply (`goal`), its last reply
/// `known` then, is read once they come to the latest replies ([`TO_READ`]).
fn to_read(thread: &Thread, goal: Goal, opened: Option<bool>, known: (Timestamp, u64)) {
    if matches!(goal, Goal::New(_)) && opened == Some(true) {
        TO_READ.set(Some((thread.clone(), known)));
    }
}

/// Thread `thread`, `opened` by the user with this last reply known, is read once they get to its last reply,
/// whatever the setting ([`TO_READ`]); not for replies come while it opened, which they may not have got to.
fn note_opened(c: Ctx, thread: &Thread, opened: Option<(Timestamp, u64)>) {
    match opened {
        // One open in its place meanwhile keeps its own.
        _ if !is_open(c, thread) => {}
        Some(known) if !came_since(known, last_reply(c, thread)) => TO_READ.set(Some((thread.clone(), known))),
        Some(_) => not_to_read(thread),
        None => {}
    }
}

/// Whether thread `thread` is to be read once it shows its latest replies ([`TO_READ`]): not when a
/// reply has come since the user opened it, which they may not have got to yet.
fn to_read_now(c: Ctx, thread: &Thread) -> bool {
    let known = TO_READ.with_borrow(|t| t.as_ref().filter(|(of, _)| of == thread).map(|(_, known)| *known));
    let Some(known) = known else {
        return false;
    };
    let now = !came_since(known, last_reply(c, thread));
    if !now {
        not_to_read(thread);
    }
    now
}

/// Thread `thread` is no longer read for having been opened at its first new reply ([`TO_READ`]).
fn not_to_read(thread: &Thread) {
    TO_READ.with_borrow_mut(|t| _ = t.take_if(|(of, _)| of == thread));
}

/// The pane of thread `thread` is on its way to `goal`: the replies it shows meanwhile are not those
/// the user has come to read.
fn await_goal(thread: &Thread, goal: Goal) {
    AWAITED.set(Some((thread.clone(), from(goal, thread.1))));
    GOING.set(Some(goal));
}

/// Takes the pane of thread `thread` on to `goal`, for positioning number `number` ([`OPENED`]),
/// `opened` as [`go_to`] with the last reply `known` then: once the followed-thread list has come, if
/// it is to tell where that is, with the pages up to it. Returns whether it is there; not after a
/// failure, nor if the user has gone elsewhere meanwhile, nor if a page brings nothing further.
async fn reach(
    c: Ctx,
    thread: &Thread,
    mut to: Goal,
    (opened, known): (Option<bool>, (Timestamp, u64)),
    number: u64,
) -> bool {
    let here = || jump_going(number) && is_open(c, thread);
    // Not after a failure of the latest page, which has been told.
    let up_to_date = c
        .thread_pages
        .with_untracked(|all| all.get(thread).is_some_and(ThreadPages::up_to_date));
    let mut back = 0;
    let mut asked_last = None;
    while here() {
        if to == Goal::Unknown {
            listed().await;
            // Not by where the pane was meanwhile: it showed the thread only for the time being, and
            // where the user had left it was nowhere, or the goal would be known. Unless the user has
            // scrolled it meanwhile: the pane stays where they read.
            let scrolled = super::nav::thread_spot(&thread.0, thread.1).filter(|spot| matches!(spot, Spot::At(..)));
            to = goal_at(c, thread, scrolled);
            if here() {
                to_read(thread, to, opened, known);
                await_goal(thread, to);
            }
            continue;
        }
        if to == Goal::Bottom {
            show_latest_replies(c, thread);
            super::nav::keep_thread_spot(&thread.0, thread.1, Spot::Bottom);
            return true;
        }
        if settle(c, thread, to) {
            return true;
        }
        let pages = c
            .thread_pages
            .with_untracked(|all| all.get(thread).cloned())
            .unwrap_or_default();
        let Some(page) = toward(timed(c, thread, to), thread.1, &pages).filter(|_| up_to_date) else {
            return false;
        };
        // The same page again: the last one brought nothing further.
        if asked_last.replace(page) == Some(page) {
            return false;
        }
        if matches!(page, Page::Before(_)) {
            back += 1;
            if back > BACK_PAGES_MAX {
                return false;
            }
        }
        let asked = Asked::new(c, thread, page);
        let answer = asked.answer(thread).await;
        match (answer, jump_answer(here(), asked.up_to_date())) {
            (_, Answer::Dropped) => return false,
            (Err(e), _) => {
                failed(c, tr().err_thread, e);
                return false;
            }
            // Asked again over the new connection: the same page is no page that brought nothing.
            (Ok(_), Answer::AskAgain) => asked_last = None,
            (Ok(page), Answer::Counts) => take_page(c, thread, &asked, page),
        }
    }
    false
}

/// The page that brings the replies where `goal` is in the thread of message `parent`, `pages` of it
/// loaded: those from its time on; for the first new reply of a read marker with no time, those before
/// the latest ones, back to one it has read; for one whose replies loaded after the marker are none
/// of others' (the user's, deleted ones), those after them. None when there is none to ask for.
fn toward(goal: Goal, parent: Timestamp, pages: &ThreadPages) -> Option<Page> {
    let from = from(goal, parent);
    match goal {
        Goal::New(mark) if untimed(mark) => pages.before_latest(),
        Goal::Unknown | Goal::Bottom => None,
        Goal::New(_) if pages.has(from) => pages.after(from),
        // Loaded, and not there all the same.
        _ if pages.has(from) => None,
        _ => Some(Page::After(from.saturating_sub(1))),
    }
}

/// Has the pane show the replies of thread `thread` where `goal` is among them, if they are loaded,
/// and keeps that as its place. Returns whether they are; not when the first new reply is to come
/// with more of them.
fn settle(c: Ctx, thread: &Thread, goal: Goal) -> bool {
    let (chat, parent) = thread;
    let goal = timed(c, thread, goal);
    let from = from(goal, *parent);
    let Some(mut pages) = c
        .thread_pages
        .with_untracked(|all| all.get(thread).filter(|pages| pages.has(from)).cloned())
    else {
        return false;
    };
    pages.show(Some(from));
    let spot = match goal {
        Goal::Left(ts, offset) => Spot::At(ts, offset),
        Goal::New(mark) => match unread::first_in_thread(c, thread, &pages, mark) {
            First::At(ts) => Spot::At(ts, unread::BELOW_TOP),
            // None is left: the user has answered, or they were deleted.
            First::Gone => Spot::Bottom,
            First::Away => return false,
        },
        Goal::Start => Spot::At(*parent, unread::BELOW_TOP),
        Goal::Bottom => Spot::Bottom,
        Goal::Unknown => return false,
    };
    c.thread_pages.try_maybe_update(|all| match all.get_mut(thread) {
        Some(pages) => {
            let moved = !pages.shows(from);
            pages.show(Some(from));
            (moved, ())
        }
        None => (false, ()),
    });
    super::nav::keep_thread_spot(chat, *parent, spot);
    true
}

/// Shows the thread of message `parent` of the current chat in the right pane, with the replies
/// loaded: the latest ones, or where it was if it is open already.
fn open_pane(c: Ctx, parent: Timestamp, on_date: bool) -> Thread {
    drop_jump();
    let thread = (c.current.get_untracked(), parent);
    let same = c.thread.get_untracked() == Some(parent);
    super::dates::thread_opened(&thread.0, parent, on_date, same);
    super::nav::show_thread(c, parent);
    if !same {
        show_latest_replies(c, &thread);
    }
    thread
}

/// Loads the latest replies of thread `thread`, which the user has just opened, or which opens again
/// at start.
fn load_opened(c: Ctx, thread: Thread) {
    let (id, parent) = thread;
    if !c.live {
        return read_thread(c, id, parent);
    }
    let by_user = !take_restored(&(id.clone(), parent));
    load_thread(c, id, parent, by_user);
}

/// Whether thread `thread` opens again at start ([`RESTORED`]): once.
fn take_restored(thread: &Thread) -> bool {
    RESTORED.with_borrow_mut(|r| r.take_if(|restored| restored == thread).is_some())
}

/// The pane shows the latest replies of thread `thread` loaded, not a stretch of older ones.
fn show_latest_replies(c: Ctx, thread: &Thread) {
    c.thread_pages.try_maybe_update(|all| {
        let away = all.get_mut(thread).filter(|pages| !pages.at_latest());
        let changed = away.is_some();
        if let Some(pages) = away {
            pages.show(None);
        }
        (changed, ())
    });
}

/// A reply is being sent to thread `thread` of chat `chat`: it shows at the bottom, with the latest
/// ones, so a stretch of older replies gives way to them, and so does one on its way (a jump, or the
/// first new reply): it would take the pane back up. Nor is the thread read then whatever the
/// setting, as one come to its first new reply is ([`TO_READ`]), nor for having been opened: the
/// replies the pane was on its way to are read once the user is at the bottom, as others are.
pub(super) fn to_latest_for(c: Ctx, chat: &ChatId, thread: Option<Timestamp>) {
    if let Some(parent) = thread {
        let thread = (chat.clone(), parent);
        let on_its_way = awaited(&thread).is_some();
        if on_its_way {
            give_way(&thread);
        }
        show_latest_replies(c, &thread);
        // Where the pane was is no longer where it is: it says so once it has moved.
        if !on_its_way {
            read_shown_end(c);
        }
    }
}

/// What the pane of thread `thread` was on its way to is not gone to, nor is the thread read for
/// having been opened, whenever its latest page comes.
fn give_way(thread: &Thread) {
    OPENED.set(OPENED.get() + 1);
    AWAITED.set(None);
    GOING.set(None);
    not_to_read(thread);
    LATEST.with_borrow_mut(|l| {
        if let Some(load) = l.get_mut(thread) {
            load.opened = None;
        }
    });
}

/// The thread of message `parent` comes back with its chat `id`, as the user left it. Pushes kept
/// its replies up to date meanwhile, unless they were never loaded over this connection (a
/// reconnection, a load that failed): then they are asked for again. It is read as its chat is
/// once it shows (`chats::front_changed`), not here: another thread may open in its place (a reply
/// jumped to).
pub(super) fn restore_thread(c: Ctx, id: ChatId, parent: Timestamp) {
    let thread = (id, parent);
    if !c.live {
        return;
    }
    let loaded = c
        .thread_pages
        .with_untracked(|all| all.get(&thread).is_some_and(ThreadPages::up_to_date));
    // Left at its bottom, it shows the first of the replies that came meanwhile.
    match goal(c, &thread) {
        goal @ Goal::New(_) => go_to(c, thread, goal, (!loaded).then_some(false)),
        _ if !loaded => load_thread(c, thread.0, parent, false),
        _ => {}
    }
}

/// Whether the pane of thread `thread` has the latest replies in it: the new ones are there to be
/// read. Not while it shows a stretch of older ones or a jump is on its way to a reply not among
/// those shown, nor before the latest page has come over this connection. The demo has them all.
fn at_latest(c: Ctx, thread: &Thread) -> bool {
    if !c.live {
        return true;
    }
    let awaited = awaited(thread);
    c.thread_pages.with_untracked(|all| {
        all.get(thread)
            .is_some_and(|pages| pages.shows_present() && awaited.is_none_or(|ts| pages.shows(ts)))
    })
}

/// The reply of thread `thread` a jump on its way is to show.
fn awaited(thread: &Thread) -> Option<Timestamp> {
    AWAITED.with_borrow(|a| a.as_ref().filter(|(of, _)| of == thread).map(|(_, ts)| *ts))
}

/// The thread in front of the user, shown again (back in its chat or window, a profile, the
/// details or the image viewer over it closed) or come to its latest replies, is read as its chat
/// is, if it has unread ones.
pub(super) fn read_shown(c: Ctx) {
    let Some((id, parent)) = in_front(c) else {
        return;
    };
    let unread = c.threads.with_untracked(|l| {
        l.iter()
            .any(|t| t.parent.chat_id == id && t.parent.ts == parent && t.unread > 0)
    });
    let thread = (id.clone(), parent);
    if !at_latest(c, &thread) || held(c, &thread) {
        return;
    }
    let opened = to_read_now(c, &thread);
    if unread && (opened || c.settings.with_untracked(|s| s.mark_read_on_open)) && in_sight() {
        read_thread(c, id, parent);
    }
}

/// The same once the user is at the bottom of the thread, or while it has not been read since they opened
/// it: what comes while they are further up stays unread till they get to it.
pub(super) fn read_shown_end(c: Ctx) {
    if in_front(c).is_some_and(|thread| super::nav::thread_at_bottom(&thread.0, thread.1)) {
        read_shown(c);
    }
}

/// Whether thread `thread` is not to be read at its bottom: a reconnection skipped replies of it, and the
/// user has not had the line "New" in view yet, or the latest replies loaded do not reach back to it.
fn held(c: Ctx, thread: &Thread) -> bool {
    let Some(line_seen) = HELD.with_borrow(|h| h.as_ref().filter(|h| h.thread == *thread).map(|h| h.line_seen)) else {
        return false;
    };
    // Read up to the latest (on another device), or not followed. Not by the counts from before the
    // reconnection: they know nothing of the replies skipped.
    let nothing_new = counts_current() && caught_up(c, thread).unwrap_or(true);
    // Older pages may load by themselves below the user at the bottom: they have not seen them.
    let holds = !nothing_new && (misses_unread(c, thread) || !line_seen && first_unread(c, thread).is_some());
    if !holds {
        HELD.with_borrow_mut(|h| *h = None);
    }
    holds
}

/// Whether the followed-thread list has come over this connection: till then what is counted in a thread,
/// and which ones the user follows, is from before the reconnection, but for what has come since.
fn counts_current() -> bool {
    LISTED_OVER.get() == Some(connection_mark())
}

/// Whether followed thread `thread` is read up to its last reply known; `None` for one not followed.
fn caught_up(c: Ctx, (chat, parent): &Thread) -> Option<bool> {
    c.threads.with_untracked(|list| {
        list.iter()
            .find(|t| t.parent.chat_id == *chat && t.parent.ts == *parent)
            .map(|t| t.seen_seq.is_some_and(|seen| seen >= t.last_seq))
    })
}

/// How far the user has read followed thread `thread`: the number and the time of the last reply read.
/// `None` when that is not known, with nothing counted unread.
fn read_up_to(c: Ctx, (chat, parent): &Thread) -> Option<(u64, Timestamp)> {
    c.threads.with_untracked(|list| {
        let t = list
            .iter()
            .find(|t| t.parent.chat_id == *chat && t.parent.ts == *parent)?;
        // One followed since it got its first reply, or a mention: nothing of it is read.
        let seen = t.seen_seq.or((t.unread > 0).then_some(0))?;
        Some((seen, t.seen_ts))
    })
}

/// Whether the latest replies loaded of thread `thread`, with none missing between them, start further on
/// than the first one the user has not read. With that not known till the list comes again after a
/// reconnection (the thread may be followed since), they may, unless the thread is loaded from its start.
fn misses_unread(c: Ctx, thread: &Thread) -> bool {
    let read = read_up_to(c, thread);
    if read.is_none() && (LIST.get() != Listed::Known || counts_current()) {
        return false;
    }
    let from = c
        .thread_pages
        .with_untracked(|all| all.get(thread).and_then(ThreadPages::latest_from));
    let Some(from) = from else { return true };
    let Some((seen, seen_ts)) = read else { return from > 0 };
    let oldest = || {
        c.snap.with_untracked(|s| {
            s.messages
                .iter()
                .filter(|m| m.chat_id == thread.0 && m.thread_parent == Some(thread.1))
                .filter(|m| m.seq_no > 0 && m.ts >= from)
                .map(|m| m.seq_no)
                .min()
        })
    };
    // From 0 they start with the thread.
    from > seen_ts && oldest().is_none_or(|oldest| oldest > seen.saturating_add(1))
}

/// The time of the first reply of others after the last one read among those loaded of thread `thread`.
fn first_unread(c: Ctx, thread: &Thread) -> Option<Timestamp> {
    let seen = read_up_to(c, thread).map_or(0, |(seen, _)| seen);
    c.snap.with_untracked(|s| {
        s.messages
            .iter()
            .filter(|m| m.chat_id == thread.0 && m.thread_parent == Some(thread.1))
            .filter(|m| m.author != s.me && m.seq_no > seen)
            .map(|m| m.ts)
            .min()
    })
}

/// The user has the line "New" of the thread of message `parent` of chat `chat` in view: what comes after it
/// is theirs to read as they get to the bottom ([`held`]).
pub fn saw_first_new_reply(chat: &ChatId, parent: Timestamp) {
    HELD.with_borrow_mut(|h| {
        if let Some(held) = h.as_mut().filter(|h| h.thread.0 == *chat && h.thread.1 == parent) {
            held.line_seen = true;
        }
    });
}

/// Whether the user follows the thread of message `parent` of chat `chat`, as far as known: without the list
/// of those followed it may well be one.
pub fn follows_thread(c: Ctx, chat: &ChatId, parent: Timestamp) -> bool {
    LIST.get() != Listed::Known
        || c.threads
            .with_untracked(|list| list.iter().any(|t| t.parent.chat_id == *chat && t.parent.ts == parent))
}

/// The thread in the right pane, if the user sees it: with nothing over it ([`super::chats::front`]).
fn in_front(c: Ctx) -> Option<Thread> {
    let front = super::chats::front(c);
    front.thread.map(|parent| (front.chat, parent))
}

/// Whether the right pane shows the user the thread of message `parent` of chat `id`.
fn shows(c: Ctx, id: &ChatId, parent: Timestamp) -> bool {
    in_front(c).is_some_and(|(chat, ts)| chat == *id && ts == parent)
}

/// Whether thread `thread` is the one open, shown or with a profile or the details over it.
fn is_open(c: Ctx, (chat, parent): &Thread) -> bool {
    c.current.with_untracked(|cur| cur == chat) && c.thread.get_untracked() == Some(*parent)
}

/// A page of a thread's replies being asked for, with what its answer is put together with.
struct Asked {
    page: Page,
    /// The replies there when the page is asked for: what changed or came meanwhile stays.
    had: std::collections::HashMap<Timestamp, Message>,
    reactions: u64,
    connection: u64,
    deletions: u64,
}

impl Asked {
    fn new(c: Ctx, thread: &Thread, page: Page) -> Self {
        let (chat, parent) = thread;
        // A page changes only the replies in the time it covers ([`covered`]).
        let may_cover = |ts: Timestamp| match page {
            Page::Before(before) => ts < before,
            _ => true,
        };
        let had = c.snap.with_untracked(|s| {
            s.messages
                .iter()
                .filter(|m| m.chat_id == *chat && m.thread_parent == Some(*parent) && may_cover(m.ts))
                .map(|m| (m.ts, m.clone()))
                .collect()
        });
        Self {
            page,
            had,
            reactions: reactions_mark(),
            connection: connection_mark(),
            deletions: deletions(c, thread),
        }
    }

    async fn answer(&self, (chat, parent): &Thread) -> Result<HistoryPage, String> {
        let mut page = bridge::history(&chat.0, self.page, Some(*parent), None, false).await?;
        super::chats::keep_changes(&mut page.messages, self.reactions);
        Ok(page)
    }

    /// Whether the connection the page was asked for over is still there. The answer is not taken
    /// otherwise: pushes may have been missed since, and newer pages may have come.
    fn up_to_date(&self) -> bool {
        self.connection == connection_mark()
    }
}

/// Puts a page of the replies of thread `thread` in, asked for over this connection. One that was
/// asked for before the thread was closed, or at another place in it, is as good: it says itself
/// which replies it has.
fn take_page(c: Ctx, thread: &Thread, asked: &Asked, page: HistoryPage) {
    let (id, parent) = thread;
    super::messages::confirm_found(c, &DraftKey::Thread(id.clone(), *parent), &page.sent);
    let new = covered(asked.page, &page);
    // None when the thread is gone meanwhile with its parent or its chat.
    let Some(whole) = c
        .thread_pages
        .try_update(|all| {
            all.get_mut(thread).map(|pages| {
                pages.join(new);
                pages.newest = pages.newest.max(page.newest.unwrap_or(0));
                pages.whole()
            })
        })
        .flatten()
    else {
        return;
    };
    let deleted = c.deleted.get_untracked();
    // Only a page up to the present tells the replies that came since from those counted.
    let told = page.replies.filter(|_| new.to == Timestamp::MAX);
    let newest = page.newest;
    let raced = asked.deletions != deletions(c, thread);
    let mut last = None;
    let mut summary = None;
    c.snap.update(|s| {
        s.learn_users(page.users);
        let now: Vec<Message> = s
            .messages
            .extract_if(.., |m| m.chat_id == *id && m.thread_parent == Some(*parent))
            .collect();
        let replies = merge_replies(
            page.messages,
            page.newest,
            new,
            now,
            &asked.had,
            &deleted,
            &reacted_since(asked.reactions),
        );
        if new.to == Timestamp::MAX {
            last = replies.iter().max_by_key(|m| m.ts).map(|m| (m.ts, m.seq_no));
        }
        // A thread loaded whole gives the exact reply count, without the deleted replies
        // Telemost's count still has; with those that came since. Of a longer one the latest page
        // says it: the parent, older than the feed loaded, may be from before a reconnection.
        let count = total(whole, told, raced, newest, &replies);
        let loaded = replies.len() as u32;
        s.messages.extend(replies);
        let participants = s.thread_participants(id, *parent);
        if let Some(p) = s.messages.iter_mut().find(|m| m.chat_id == *id && m.ts == *parent) {
            // Its first replies may have come while offline.
            if p.thread.is_none()
                && let Some((ts, _)) = last
            {
                p.thread = Some(ThreadSummary {
                    reply_count: loaded,
                    last_reply_ts: ts,
                    participants: vec![],
                });
            }
            if let Some(t) = p.thread.as_mut() {
                if !participants.is_empty() {
                    t.participants = participants;
                }
                if let Some(n) = count {
                    t.reply_count = n;
                }
                if let Some((ts, _)) = last {
                    t.last_reply_ts = t.last_reply_ts.max(ts);
                }
                summary = Some(t.clone());
            }
        }
    });
    c.threads.try_maybe_update(|list| {
        let Some(t) = list
            .iter_mut()
            .find(|t| t.parent.chat_id == *id && t.parent.ts == *parent)
        else {
            return (false, ());
        };
        if let Some((ts, seq)) = last.filter(|(ts, _)| *ts >= t.last_ts) {
            (t.last_ts, t.last_seq) = (ts, seq.max(t.last_seq));
        }
        if summary.is_some() {
            t.parent.thread = summary;
        }
        (true, ())
    });
    count_deleted(c, thread, &page.deleted);
}

/// Loads the latest replies of the open thread of message `parent` in chat `id` and marks it read:
/// at once if the user has opened it, else as the chat would be.
pub(super) fn load_thread(c: Ctx, id: ChatId, parent: Timestamp, by_user: bool) {
    spawn_local(load_latest_replies(c, (id, parent), by_user));
}

/// [`load_thread`]. One load per thread at a time, as of a chat's latest page
/// ([`load_latest`]): a call while one is on its way waits for it, and after a reconnection the
/// page is asked for again, for everyone waiting. Returns once the page is in, has failed or the
/// thread is gone.
async fn load_latest_replies(c: Ctx, thread: Thread, by_user: bool) {
    let opened = by_user.then(|| last_reply(c, &thread));
    let (done, joined) = LATEST.with_borrow_mut(|l| join_load(l, &thread, connection_mark(), opened));
    if joined {
        return done.wait().await;
    }
    make_room(c, &thread);
    let (asked, page) = loop {
        let number = next_load();
        c.thread_pages
            .update(|all| all.entry(thread.clone()).or_default().begin_latest(number));
        let asked = Asked::new(c, &thread, Page::Latest);
        let page = asked.answer(&thread).await;
        let taken = c
            .thread_pages
            .try_update(|all| all.get_mut(&thread).is_some_and(|pages| pages.finish_latest(number)))
            .unwrap_or(false);
        // Asked for again by another call after a reconnection, or the thread is gone.
        if !taken {
            return done.wait().await;
        }
        if asked.up_to_date() {
            break (asked, page);
        }
        // The load goes on as it was: given way meanwhile (a reply sent), it is no longer for one opened.
        LATEST.with_borrow_mut(|l| join_load(l, &thread, connection_mark(), None));
    };
    let opened = LATEST
        .with_borrow_mut(|l| l.remove(&thread))
        .map_or(opened, |load| load.opened);
    let failed_page = page.is_err();
    match page {
        Ok(page) => take_latest(c, thread.clone(), &asked, page, opened),
        // Nothing is missing: a thread is opened to write its first reply too, and what Telemost
        // answers for one that is not there yet may be no page.
        Err(e) if !has_replies(c, &thread) => leptos::logging::warn!("thread: {e}"),
        Err(e) => failed(c, tr().err_thread, e),
    }
    // The faces under its message waited for this page. The user has opened it all the same: it is read once
    // its replies come.
    if failed_page {
        note_opened(c, &thread, opened);
        super::thread_faces::reconsider(c, &thread);
    }
    done.finish();
}

/// Joins the load of thread `thread`'s latest page on its way in `loads`, asked for over connection
/// `connection`, or begins one; `opened` by the user, with this last reply known. Returns its end and
/// whether to wait for it; else the page is to be asked for: there is no load, or it is of a connection
/// lost since.
fn join_load(
    loads: &mut std::collections::HashMap<Thread, LatestLoad>,
    thread: &Thread,
    connection: u64,
    opened: Option<(Timestamp, u64)>,
) -> (std::rc::Rc<Done>, bool) {
    let Some(load) = loads.get_mut(thread) else {
        let done = std::rc::Rc::new(Done::default());
        let load = LatestLoad {
            connection,
            opened,
            done: done.clone(),
        };
        loads.insert(thread.clone(), load);
        return (done, false);
    };
    // Opened first, the user knows the replies of then.
    load.opened = load.opened.or(opened);
    let joined = load.connection == connection;
    load.connection = connection;
    (load.done.clone(), joined)
}

/// Makes room in [`Ctx::thread_pages`] for thread `thread`: the one loaded longest ago goes with its
/// replies, not the one open nor one left open in its chat.
fn make_room(c: Ctx, thread: &Thread) {
    let old = c.thread_pages.with_untracked(|all| {
        if all.len() < PAGES_MAX || all.contains_key(thread) {
            return None;
        }
        to_evict(all, |t| is_open(c, t) || super::nav::left_thread(&t.0) == Some(t.1))
    });
    if let Some((chat, parent)) = old {
        forget_thread(c, &chat, parent);
        c.snap.try_maybe_update(|s| (forget_replies(s, &chat, parent), ()));
    }
}

/// The replies loaded of the thread of message `parent` of chat `chat` go; its parent keeps their
/// count. Returns whether there were any.
fn forget_replies(s: &mut Snapshot, chat: &ChatId, parent: Timestamp) -> bool {
    let before = s.messages.len();
    s.messages
        .retain(|m| m.thread_parent != Some(parent) || &m.chat_id != chat);
    s.messages.len() != before
}

/// Whether thread `thread` has replies, as far as known: loaded ones, or by its parent's count.
fn has_replies(c: Ctx, (chat, parent): &Thread) -> bool {
    c.snap.with_untracked(|s| {
        s.messages.iter().any(|m| {
            m.chat_id == *chat
                && (m.thread_parent == Some(*parent)
                    || (m.ts == *parent && m.thread.as_ref().is_some_and(|t| t.reply_count > 0)))
        })
    })
}

/// The time and the number of the last reply of followed thread `thread` known; 0 for one not in the
/// list.
fn last_reply(c: Ctx, (chat, parent): &Thread) -> (Timestamp, u64) {
    c.threads.with_untracked(|list| {
        list.iter()
            .find(|t| t.parent.chat_id == *chat && t.parent.ts == *parent)
            .map_or((0, 0), |t| (t.last_ts, t.last_seq))
    })
}

/// Whether a thread whose last reply was `known` has had replies since: its last one is `now`. By their
/// numbers, when both have one.
fn came_since((ts, seq): (Timestamp, u64), (now_ts, now_seq): (Timestamp, u64)) -> bool {
    if seq > 0 && now_seq > 0 {
        now_seq > seq
    } else {
        now_ts > ts
    }
}

/// Whether the latest page of a thread in front of the user has it read: only with the thread `seen` at
/// its bottom, its last reply in view. One the user has `opened` is read so whatever the setting, another
/// one (opened again at start, loaded again after a reconnection) with "Mark as read on open" on
/// (`on_open`).
fn reads_latest(opened: bool, on_open: bool, seen: bool) -> bool {
    seen && (opened || on_open)
}

/// The latest page of thread `thread` is in: it is put in, and the thread read if it is to be.
fn take_latest(c: Ctx, thread: Thread, asked: &Asked, page: HistoryPage, opened: Option<(Timestamp, u64)>) {
    take_page(c, &thread, asked, page);
    // A page that does not reach back to the replies the user is at (many came while offline) is a
    // stretch of its own: theirs stays, and the ones in between come as they scroll on.
    let (id, parent) = thread;
    let spot = super::nav::thread_spot(&id, parent);
    c.thread_pages.update(|all| {
        if let Some(pages) = all.get_mut(&(id.clone(), parent)) {
            pages.stay(spot);
        }
    });
    // The open thread is read, as in Slack. One opened again at start or loaded again after a
    // reconnection, as the chat: with the window in sight and the setting on, else when it comes
    // into sight. Not one the user has left meanwhile, or that a profile or the details cover: it
    // is read when it shows again; nor one showing older replies, till it comes to the latest.
    let unread = c.threads.with_untracked(|list| {
        list.iter()
            .any(|t| t.parent.chat_id == id && t.parent.ts == parent && t.unread > 0)
    });
    let thread = (id.clone(), parent);
    let latest = at_latest(c, &thread);
    let seen = in_sight() && super::nav::thread_at_bottom(&id, parent);
    let on_open = c.settings.with_untracked(|s| s.mark_read_on_open);
    let read = reads_latest(opened.is_some(), on_open, seen);
    // Loaded after a reconnection, the page may have unread replies further up than the bottom the pane goes
    // to, or not reach back to the first of them: they were never in view. One the user opens shows its first new reply, unless more came while it opened, or
    // it is read by the counts from before the reconnection alone.
    let known = opened.is_some_and(|known| !came_since(known, last_reply(c, &thread)))
        && (counts_current() || caught_up(c, &thread) == Some(false));
    if is_open(c, &thread) {
        let gap = !known && misses_unread(c, &thread);
        let first = first_unread(c, &thread).filter(|_| !known);
        let holds = gap || first.is_some();
        // Further up in the thread, past the first of them, the user reads on from there.
        let past = matches!((spot, first), (Some(Spot::At(at, _)), Some(first)) if first <= at);
        HELD.with_borrow_mut(|h| {
            let seen_before = h.as_ref().is_none_or(|h| h.thread != thread || h.line_seen);
            *h = holds.then(|| Held {
                thread: thread.clone(),
                line_seen: !gap && past && seen_before,
            })
        });
        if holds {
            c.line_awaited.notify();
        }
    }
    note_opened(c, &thread, opened);
    // Not while the pane is on its way to a place (the first new reply, after a failed page): where it
    // was says nothing of what the user will see; it is read once it is there and at the bottom.
    if !(unread && latest && shows(c, &id, parent)) || awaited(&thread).is_some() || held(c, &thread) {
        return;
    }
    if read {
        read_thread(c, id, parent);
    }
}

/// Loads the next page of replies at end `end` of those the open thread shows, if some are missing
/// there: as the user scrolls near that end, or the replies do not fill the pane. One load at a
/// time at each end.
pub fn load_replies(c: Ctx, end: End) {
    let Some(parent) = c.thread.get_untracked() else {
        return;
    };
    if !c.live || !c.online.get_untracked() {
        return;
    }
    let thread = (c.current.get_untracked(), parent);
    let number = next_load();
    let begun = c
        .thread_pages
        .try_maybe_update(|all| {
            let begun = all.get_mut(&thread).is_some_and(|pages| pages.begin(end, number));
            (begun, begun)
        })
        .unwrap_or(false);
    if begun {
        ask_replies(c, thread, end, number, 0);
    }
}

/// Asks for the next page at end `end` of thread `thread` for load `number`, after `fails` failures
/// in a row: again after a pause if it fails, as older pages of a feed are, while the thread is open.
fn ask_replies(c: Ctx, thread: Thread, end: End, number: u64, fails: u32) {
    let finish = move |thread: &Thread| {
        c.thread_pages.update(|all| {
            if let Some(pages) = all.get_mut(thread) {
                pages.finish(end, number);
            }
        })
    };
    // Where the replies shown end now: a page that came meanwhile may have moved that.
    let next = c.thread_pages.with_untracked(|all| {
        let pages = all.get(&thread).filter(|pages| pages.going(end, number));
        pages.and_then(|pages| pages.next(end))
    });
    let Some(page) = next.filter(|_| is_open(c, &thread)) else {
        return finish(&thread);
    };
    let asked = Asked::new(c, &thread, page);
    spawn_local(async move {
        match asked.answer(&thread).await {
            // Not for a load that has ended meanwhile: the connection was lost, and newer pages may
            // have come since, or the thread is gone with its parent.
            Ok(page) => {
                let going = c
                    .thread_pages
                    .with_untracked(|all| all.get(&thread).is_some_and(|pages| pages.going(end, number)));
                if going {
                    take_page(c, &thread, &asked, page);
                    finish(&thread);
                    // It may have met the latest replies, which the thread was opened for.
                    read_shown_end(c);
                }
            }
            // No toast: the spinner stays while the page is asked for again.
            Err(e) => {
                leptos::logging::warn!("thread page: {e}");
                let fails = fails + 1;
                set_timeout(
                    move || ask_replies(c, thread, end, number, fails),
                    older_retry_pause(fails),
                );
            }
        }
    });
}

/// The thread list carries Muted. A synced setting can also silence personal mentions. The threads of
/// chats left meanwhile go, and those whose parent was deleted meanwhile.
fn apply_thread_settings(c: Ctx, threads: &mut Vec<FollowedThread>) {
    c.snap.with_untracked(|s| {
        drop_departed(s, threads);
        c.deleted.with_untracked(|deleted| {
            threads.retain(|t| !is_deleted(deleted, &t.parent));
            for t in threads {
                if let Some(level) = t.id().and_then(|id| s.thread_mutings.get(&id)) {
                    t.level = *level;
                }
                t.personal_mentions
                    .retain(|ts| !deleted.contains(&(t.parent.chat_id.clone(), *ts)));
            }
        })
    });
}

/// Followed threads, once per connection; the pushes keep the list current after that.
pub fn load_threads(c: Ctx) {
    if !c.live {
        // Demo: the threads the user replied in; others' later replies are unread.
        let list = c.snap.with_untracked(|s| {
            s.messages
                .iter()
                .filter(|p| p.thread.is_some())
                .filter_map(|p| {
                    let replies = s.thread_replies(&p.chat_id, p.ts);
                    let mine = replies.iter().rposition(|r| r.author == s.me)?;
                    Some(FollowedThread {
                        level: NotifyLevel::All,
                        personal_mentions: Default::default(),
                        parent: p.clone(),
                        unread: replies[mine + 1..].iter().filter(|r| r.author != s.me).count() as u32,
                        last_ts: replies.last().map_or(p.ts, |r| r.ts),
                        last_seq: 0,
                        seen_seq: None,
                        seen_ts: 0,
                    })
                })
                .collect()
        });
        c.threads.set(list);
        LIST.set(Listed::Known);
        return;
    }
    let load = LOADS.get() + 1;
    LOADS.set(load);
    let connection = connection_mark();
    let done = std::rc::Rc::new(Done::default());
    LISTED.set(done.clone());
    // One that came before stays good till this one comes.
    if LIST.get() != Listed::Known {
        LIST.set(Listed::Coming);
    }
    let before = c.threads.get_untracked();
    let mark = reactions_mark();
    LOADED_AT.set(mark);
    spawn_local(async move {
        let answer = bridge::followed_threads().await;
        // One asked for later tells the newer state.
        if LOADS.get() != load {
            return done.finish();
        }
        match answer {
            Ok(mut t) => {
                c.snap.try_maybe_update(|s| (s.learn_users(t.users), ()));
                settle_left(&mut t.threads, load);
                apply_thread_settings(c, &mut t.threads);
                refresh_parents(c, &mut t.threads, mark);
                c.threads.update(|list| {
                    UNCOUNTED.with_borrow_mut(|u| {
                        DELETED_REPLIES.with_borrow_mut(|d| {
                            apply::replace_thread_list(list, &before, t.threads, u, d.make_contiguous());
                        });
                    });
                });
                LIST.set(Listed::Known);
                LISTED_OVER.set(Some(connection));
                read_listed(c);
                spawn_local(super::deleted_unread::leave_out(c));
            }
            Err(e) => {
                leptos::logging::warn!("threads: {e}");
                if LIST.get() != Listed::Known {
                    LIST.set(Listed::Failed);
                }
            }
        }
        done.finish();
    });
}

/// The messages the threads are under, as Telemost has them now with the pushes since `mark`, when the list was asked
/// for: a copy loaded before a reconnection may be of before an edit or of fewer replies, and shows in the list of
/// threads instead. A reply that comes next is counted on both.
fn refresh_parents(c: Ctx, threads: &mut [FollowedThread], mark: u64) {
    for t in threads {
        super::chats::keep_changes(std::slice::from_mut(&mut t.parent), mark);
        let p = &t.parent;
        c.snap.try_maybe_update(|s| {
            let Some(m) = s.messages.iter_mut().find(|m| m.chat_id == p.chat_id && m.ts == p.ts) else {
                return (false, ());
            };
            let edited = (&m.text, m.edited) != (&p.text, p.edited);
            if edited {
                (m.text, m.edited) = (p.text.clone(), p.edited);
            }
            let last = |m: &Message| m.thread.as_ref().map(|t| t.last_reply_ts);
            let replied = last(p) > last(m);
            if replied {
                m.thread.clone_from(&p.thread);
            }
            (edited || replied, ())
        });
    }
}

/// Waits for the followed-thread list on its way ([`load_threads`]): where a thread opens goes by it.
pub(super) async fn listed() {
    let done = LISTED.with_borrow(|l| l.clone());
    done.wait().await;
}

/// Takes a freshly fetched thread list. A thread that got replies since the fetch went out
/// keeps its newer local state; one only known locally (just replied in) stays.
pub(super) fn merge_threads(c: Ctx, mut fresh: Vec<FollowedThread>) {
    // The backend checks the list against the threads left on its connection as it sends it:
    // it is newer than any departure the UI has seen.
    settle_left(&mut fresh, u64::MAX);
    apply_thread_settings(c, &mut fresh);
    refresh_parents(c, &mut fresh, LOADED_AT.get());
    c.threads.try_maybe_update(|list| {
        (
            UNCOUNTED.with_borrow_mut(|u| {
                DELETED_REPLIES.with_borrow_mut(|d| apply::merge_thread_list(list, fresh, u, d.make_contiguous()))
            }),
            (),
        )
    });
    LIST.set(Listed::Known);
    LISTED_OVER.set(Some(connection_mark()));
    read_listed(c);
}

/// The followed-thread list is in, maybe after the page of the open thread: with that at its bottom, what the
/// list counts in it is read as if the page came now. Not while the pane is on its way to a place (the first
/// new reply, for which it waits for this list): it is read once it is there.
fn read_listed(c: Ctx) {
    if !in_sight() || AWAITED.with_borrow(Option::is_some) {
        return;
    }
    // The list may be ahead of the replies shown: the one on its way reads the thread as it comes.
    if !in_front(c).is_some_and(|thread| lists_newer(c, &thread)) {
        read_shown_end(c);
    }
}

/// Whether the followed-thread list has a later reply of thread `thread`, its latest page in, than those
/// known here, deleted ones included: its push is yet to come.
fn lists_newer(c: Ctx, thread: &Thread) -> bool {
    let (last, _) = last_reply(c, thread);
    let loaded = || {
        c.snap.with_untracked(|s| {
            s.messages
                .iter()
                .any(|m| m.chat_id == thread.0 && m.thread_parent == Some(thread.1) && m.ts >= last)
        })
    };
    let paged = c
        .thread_pages
        .with_untracked(|all| all.get(thread).is_some_and(|pages| pages.newest >= last));
    let deleted = || DELETED_REPLIES.with_borrow(|d| d.iter().any(|(of, _, ts)| of == thread && *ts >= last));
    c.live && at_latest(c, thread) && !(paged || deleted() || loaded())
}

/// A new reply in the thread of message `parent`: the thread list follows it. Someone else's
/// reply is unread unless that thread is open in front of the user at its bottom, not further up nor at
/// a stretch of older ones, nor while a jump is on its way to a reply not shown yet. A thread not in the list
/// yet joins it when the user replied, started it or is mentioned in the reply, as Telemost
/// subscribes them; when its parent is not loaded, the backend fetches the list again and
/// sends it as [`LiveEvent::Threads`].
pub(super) fn track_thread(c: Ctx, m: &Message, parent: Timestamp) {
    let mentioned = m.personal_mention;
    let (me, parent_msg, level) = c.snap.with_untracked(|s| {
        let parent_msg = s
            .messages
            .iter()
            .find(|x| x.chat_id == m.chat_id && x.ts == parent)
            .cloned();
        let level = m
            .chat_id
            .thread_id(parent)
            .and_then(|id| s.thread_mutings.get(&id).copied())
            .unwrap_or(NotifyLevel::All);
        (s.me.clone(), parent_msg, level)
    });
    let mine = m.author == me;
    let key = (m.chat_id.clone(), parent);
    let left = if mine || mentioned {
        LEFT.with_borrow_mut(|left| left.remove(&key));
        false
    } else {
        LEFT.with_borrow(|left| left.contains_key(&key))
    };
    let in_pane = c
        .thread_pages
        .with_untracked(|all| all.get(&key).is_none_or(|pages| pages.shows(m.ts)));
    let there = in_pane && (awaited(&key).is_none() || at_latest(c, &key));
    let read_on_open = c.settings.with_untracked(|s| s.mark_read_on_open);
    // In sight at the bottom, whatever the setting: that only says whether Telemost hears of it.
    let at_end = super::nav::thread_at_end(&m.chat_id, parent);
    let open = there && at_end && shows(c, &m.chat_id, parent) && in_sight();
    // Seen as well, but what a reconnection skipped before it is not.
    let held = held(c, &key);
    let sight = apply::ReplySight {
        left,
        open,
        held,
        read_on_open,
    };
    let mut read = false;
    c.threads.update(|list| {
        let tracked = apply::track_reply(list, m, parent, parent_msg, &me, level, sight);
        if tracked.uncounted {
            note_uncounted(&key, m.seq_no);
        }
        read = tracked.read;
    });
    if read {
        read_thread(c, m.chat_id.clone(), parent);
    }
}

/// Reply number `seq` of thread `thread` came in sight and was not counted unread ([`UNCOUNTED`]).
pub(super) fn note_uncounted(thread: &Thread, seq: u64) {
    if seq > 0 {
        UNCOUNTED.with_borrow_mut(|u| {
            let list = u.entry(thread.clone()).or_default();
            if !list.contains(&seq) {
                list.push(seq);
            }
        });
    }
}

/// The numbers of the replies of thread `thread` not counted unread ([`UNCOUNTED`]).
pub(super) fn uncounted(thread: &Thread) -> Vec<u64> {
    UNCOUNTED.with_borrow(|u| u.get(thread).cloned().unwrap_or_default())
}

/// Reply number `seq` of thread `thread`, written at `ts`, is deleted: it is no reply not counted any more,
/// and Telemost's counts are to go without it.
pub(super) fn note_deleted_reply(thread: &Thread, seq: u64, ts: Timestamp) {
    if seq > 0 {
        DELETED_REPLIES.with_borrow_mut(|d| {
            if d.iter().any(|(of, n, _)| of == thread && *n == seq) {
                return;
            }
            if d.len() >= DELETED_REPLIES_KEPT {
                d.pop_front();
            }
            d.push_back((thread.clone(), seq, ts));
        });
    }
    UNCOUNTED.with_borrow_mut(|u| {
        if let Some(list) = u.get_mut(thread) {
            list.retain(|n| *n != seq);
        }
    });
}

/// Whether the reply of thread `thread` written at `ts` is known to be deleted ([`note_deleted_reply`]).
pub(super) fn is_noted_reply(thread: &Thread, ts: Timestamp) -> bool {
    DELETED_REPLIES.with_borrow(|d| d.iter().any(|(of, _, at)| of == thread && *at == ts))
}

/// A reply of thread `thread` left the unread count of the thread before its deletion came: now it leaves
/// the replies, of which there are no fewer than the unread ones (the list may have been without it).
pub(super) fn remove_counted_reply(list: &mut [FollowedThread], thread: &Thread) {
    let t = list
        .iter_mut()
        .find(|t| (&t.parent.chat_id, t.parent.ts) == (&thread.0, thread.1));
    if let Some(t) = t
        && let Some(s) = t.parent.thread.as_mut()
    {
        s.reply_count = s.reply_count.saturating_sub(1).max(t.unread);
    }
}

/// Leaves the replies deleted this session, and those seen here and not counted, out of what is unread in `t`;
/// returns whether that changed it.
pub(super) fn leave_out(t: &mut FollowedThread) -> bool {
    let before = (t.unread, t.personal_mentions.len());
    let seen = uncounted(&(t.parent.chat_id.clone(), t.parent.ts));
    DELETED_REPLIES.with_borrow_mut(|d| apply::leave_out(t, d.make_contiguous(), &seen));
    before != (t.unread, t.personal_mentions.len())
}

/// The unread replies of thread `thread` deleted before the connection, `records` of a page by number and time,
/// leave its count.
pub(super) fn count_deleted(c: Ctx, thread: &Thread, records: &[(u64, Timestamp)]) {
    for (seq, ts) in records {
        note_deleted_reply(thread, *seq, *ts);
    }
    c.threads.try_maybe_update(|list| {
        let t = list
            .iter_mut()
            .find(|t| (&t.parent.chat_id, t.parent.ts) == (&thread.0, thread.1));
        (t.is_some_and(leave_out), ())
    });
}

/// Marks a followed thread read up to its last known reply.
pub fn read_thread(c: Ctx, chat: ChatId, parent: Timestamp) {
    let mut last = None;
    UNCOUNTED.with_borrow_mut(|u| u.remove(&(chat.clone(), parent)));
    not_to_read(&(chat.clone(), parent));
    unread::keep(c, (chat.clone(), Some(parent)));
    c.threads.update(|list| {
        if let Some(t) = list
            .iter_mut()
            .find(|t| t.parent.chat_id == chat && t.parent.ts == parent)
        {
            t.read();
            last = Some((t.last_ts, t.last_seq));
        }
    });
    let Some((ts, seq)) = last.filter(|(ts, seq)| *ts > 0 && *seq > 0) else {
        return;
    };
    if !c.live {
        return;
    }
    spawn_local(async move {
        if let Err(e) = bridge::mark_thread_read(&chat.0, parent, ts, seq).await {
            leptos::logging::warn!("mark_thread_read: {e}");
        }
    });
}

/// Opens a followed thread from the "Threads" view: the thread pane shows it next to the list.
/// The parent may come from a chat whose history is not loaded, so it is added if missing.
/// Not one of a chat the user has left, nor one deleted since it was shown.
pub fn open_followed_thread(c: Ctx, parent: Message) {
    if c.snap.with_untracked(|s| departed(s, &parent.chat_id))
        || c.deleted.with_untracked(|deleted| is_deleted(deleted, &parent))
    {
        return;
    }
    c.snap.update(|s| {
        if !s
            .messages
            .iter()
            .any(|m| m.chat_id == parent.chat_id && m.ts == parent.ts)
        {
            s.messages.push(parent.clone());
            super::chats::placed(&parent);
        }
    });
    // Its chat becomes current as any other way to it would make it (the chat left keeps what it
    // showed, a date open there closes, "Back" goes to it), but the "Threads" page stays.
    if c.current.with_untracked(|cur| *cur != parent.chat_id) {
        super::chats::switch_to(c, parent.chat_id.clone(), true);
    } else {
        c.editing.set(None);
    }
    // Not of a date: the thread stays as one opened there goes.
    show_thread(c, parent.ts, false);
    // The chat is current now: Home, DMs or Activity show it, so it needs its history too, unless
    // it has it: the latest page again would drop the older pages loaded, and a date opened.
    // Not marked read while the "Threads" page covers it. The page keeps the parent of the thread
    // open (`dates::kept_parent`), unless it was deleted.
    if !c.live || super::chats::history_loaded(&parent.chat_id) {
        return;
    }
    spawn_local(async move { load_latest(c, &parent.chat_id).await });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::drafts;

    fn thread(ts: Timestamp) -> FollowedThread {
        FollowedThread {
            level: NotifyLevel::All,
            personal_mentions: Default::default(),
            parent: Message {
                chat_id: ChatId("c".into()),
                ts,
                author: UserId("me".into()),
                text: String::new(),
                thread_parent: None,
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
            },
            unread: 0,
            last_ts: ts,
            last_seq: 0,
            seen_seq: None,
            seen_ts: 0,
        }
    }

    #[test]
    fn thread_mutings_apply_to_existing_and_future_threads() {
        let mut s = mostik_core::mock::demo(1_794_300_000_000_000);
        let mut t = thread(42);
        t.parent.chat_id = ChatId("0/0/c".into());
        t.unread = 1;
        let mut list = [t];
        let id = ChatId("100/0/c_42".into());
        let other = ChatId("110/0/anna_me_10".into());
        super::super::events::apply_mutings(
            &mut s,
            &mut list,
            vec![(id, NotifyLevel::Nothing), (other.clone(), NotifyLevel::Mentions)],
        );
        assert_eq!(s.thread_mutings[&other], NotifyLevel::Mentions);
        assert!(!list[0].counts_as_unread());
        list[0].personal_mentions.insert(44);
        assert!(!list[0].counts_as_unread());
        super::super::events::apply_mutings(&mut s, &mut list, vec![]);
        assert!(s.thread_mutings.is_empty());
        assert_eq!(list[0].level, NotifyLevel::All);
        assert!(list[0].counts_as_unread());
    }

    /// A list asked for before the user left a chat does not bring its threads back; one of a chat
    /// the snapshot only does not have stays, and so do those of a chat the user is back in.
    #[test]
    fn threads_of_a_chat_left_stay_out_of_the_list() {
        let mut s = mostik_core::mock::demo(1_794_300_000_000_000);
        let general = s.chats.iter().position(|ch| ch.id.0 == "general").unwrap();
        let general = s.chats.remove(general);
        GONE.with_borrow_mut(|gone| gone.insert(general.id.clone(), 1));
        let of = |chat: &str, ts| {
            let mut t = thread(ts);
            t.parent.chat_id = ChatId(chat.into());
            t
        };
        let fetched = vec![of("general", 1), of("dev", 2), of("unlisted", 3)];
        let times = |list: &[FollowedThread]| list.iter().map(|t| t.parent.ts).collect::<Vec<_>>();
        let mut list = fetched.clone();
        drop_departed(&s, &mut list);
        assert_eq!(times(&list), [2, 3]);
        s.chats.push(general);
        let mut list = fetched;
        drop_departed(&s, &mut list);
        assert_eq!(times(&list), [1, 2, 3]);
    }

    /// A thread followed in a chat the chat list does not have goes when the user leaves the chat, and
    /// a list asked for before does not bring it back, nor does opening one still on screen.
    #[test]
    fn a_thread_of_an_unlisted_chat_goes_with_it() {
        let c = crate::ops::test_ctx();
        c.threads.set(vec![thread(10)]);
        let parent = thread(10).parent;
        assert!(c.snap.with_untracked(|s| s.chat(&parent.chat_id).is_none()));
        super::super::chats::drop_chat(c, &parent.chat_id);
        assert!(c.threads.with_untracked(Vec::is_empty));
        merge_threads(c, vec![thread(10)]);
        assert!(c.threads.with_untracked(Vec::is_empty));
        open_followed_thread(c, parent);
        assert!(c.thread.get_untracked().is_none() && c.snap.with_untracked(|s| s.messages.is_empty()));
    }

    /// A thread whose parent was deleted while a list of threads was on its way stays out, whichever
    /// way the list comes, and does not open from a card still on screen.
    #[test]
    fn a_thread_deleted_while_the_list_was_on_its_way_stays_out() {
        let c = crate::ops::test_ctx();
        let parent = thread(10).parent;
        super::super::snapshot::remove(c, &parent.chat_id, 10, None);
        let mut loaded = vec![thread(10), thread(20)];
        apply_thread_settings(c, &mut loaded);
        assert_eq!(loaded, [thread(20)]);
        merge_threads(c, vec![thread(10), thread(20)]);
        assert_eq!(c.threads.get_untracked(), [thread(20)]);
        open_followed_thread(c, parent);
        assert!(c.thread.get_untracked().is_none() && c.snap.with_untracked(|s| s.messages.is_empty()));
    }

    /// The latest replies count as shown only once they are: not before they have come, not over a
    /// connection lost, not while a jump to an older reply is on its way or shows it.
    #[test]
    fn a_thread_is_at_its_latest_replies_only_with_them_shown() {
        use super::super::thread_pages::Stretch;
        let mut c = crate::ops::test_ctx();
        c.live = true;
        let thread = (ChatId("c".into()), 10);
        let latest = || at_latest(c, &thread);
        let pages = |change: &dyn Fn(&mut ThreadPages)| {
            c.thread_pages
                .update(|all| change(all.entry(thread.clone()).or_default()))
        };
        assert!(!latest());
        pages(&|_| {});
        assert!(!latest());
        // A jump to an old reply: the latest page comes first, then that of the reply.
        AWAITED.set(Some((thread.clone(), 100)));
        pages(&|p| {
            p.join(Stretch {
                from: 500,
                to: Timestamp::MAX,
            })
        });
        assert!(!latest());
        pages(&|p| p.join(Stretch { from: 90, to: 200 }));
        pages(&|p| p.show(Some(100)));
        AWAITED.set(None);
        assert!(!latest());
        // Paged on to the latest.
        pages(&|p| p.join(Stretch { from: 201, to: 499 }));
        assert!(latest());
        // A jump to one among them.
        AWAITED.set(Some((thread.clone(), 600)));
        assert!(latest());
        drop_jump();
        // The connection is lost: what came meanwhile is not there.
        pages(&|p| p.cut(|| Some(700)));
        assert!(!latest());
    }

    /// A reply that comes while a jump to an old one is on its way stays unread, here and for
    /// Telemost; one that comes with the jump over, among the replies shown at the bottom, is seen.
    /// With "Mark as read on open" off, that one is not counted, but the earlier one stays unread, and
    /// one that comes with the user further up is counted.
    #[test]
    fn a_reply_during_a_jump_to_an_old_one_stays_unread() {
        use super::super::thread_pages::Stretch;
        let mut c = crate::ops::test_ctx();
        c.live = true;
        // Telemost would be told of a reply read: the tests have no backend for that, and a reply
        // marked read there would fail them.
        let telemost = |on: bool| c.settings.update(|s| s.mark_read_on_open = on);
        let key: Thread = (ChatId("c".into()), 10);
        c.snap.update(|s| s.me = UserId("me".into()));
        c.threads.set(vec![thread(10)]);
        c.current.set(key.0.clone());
        c.panes.set(vec![crate::app::Pane::Thread(10)]);
        let reply = |ts, seq_no| Message {
            author: UserId("anna".into()),
            thread_parent: Some(10),
            seq_no,
            ..thread(ts).parent
        };
        let unread = || c.threads.with_untracked(|l| (l[0].unread, l[0].seen_seq));
        // The latest page is in, that of the reply is not.
        let latest = Stretch {
            from: 500,
            to: Timestamp::MAX,
        };
        c.thread_pages
            .update(|all| all.entry(key.clone()).or_default().join(latest));
        AWAITED.set(Some((key.clone(), 100)));
        telemost(true);
        track_thread(c, &reply(600, 6), 10);
        assert_eq!(unread(), (1, None));
        drop_jump();
        telemost(false);
        track_thread(c, &reply(700, 7), 10);
        assert_eq!(unread(), (1, None));
        assert_eq!(c.threads.with_untracked(|l| l[0].last_seq), 7);
        super::super::nav::keep_thread_spot(&key.0, 10, Spot::At(600, 0.0));
        track_thread(c, &reply(800, 8), 10);
        assert_eq!(unread(), (2, None));
    }

    /// A reply seen as it came with "Mark as read on open" off is not counted: deleted later, it takes
    /// nothing off the count of another one unread.
    #[test]
    fn deleting_a_reply_seen_as_it_came_leaves_the_unread_ones_counted() {
        let c = crate::ops::test_ctx();
        let key: Thread = (ChatId("c".into()), 10);
        c.settings.update(|s| s.mark_read_on_open = false);
        c.snap.update(|s| {
            s.me = UserId("me".into());
            s.chats
                .push(Chat::new(key.0.clone(), ChatKind::Group { public: false }));
            s.messages.push(thread(10).parent);
        });
        c.threads.set(vec![FollowedThread {
            seen_seq: Some(5),
            ..thread(10)
        }]);
        c.current.set(key.0.clone());
        c.panes.set(vec![crate::app::Pane::Thread(10)]);
        let reply = |ts, seq_no| Message {
            author: UserId("anna".into()),
            thread_parent: Some(10),
            seq_no,
            ..thread(ts).parent
        };
        let unread = || c.threads.with_untracked(|l| l[0].unread);
        // Up the thread: counted; at its bottom: seen, not counted.
        super::super::nav::keep_thread_spot(&key.0, 10, Spot::At(10, 0.0));
        super::super::snapshot::upsert(c, reply(600, 6), None);
        super::super::nav::keep_thread_spot(&key.0, 10, Spot::Bottom);
        super::super::snapshot::upsert(c, reply(700, 7), None);
        assert_eq!(unread(), 1);
        super::super::snapshot::remove(c, &key.0, 600, Some(10));
        assert_eq!(unread(), 0);
        // The pane closed, one more comes unread; the one seen goes.
        c.panes.set(vec![]);
        super::super::snapshot::upsert(c, reply(800, 8), None);
        assert_eq!(unread(), 1);
        assert_eq!(uncounted(&key), [7]);
        super::super::snapshot::remove(c, &key.0, 700, Some(10));
        assert_eq!(unread(), 1);
        assert!(uncounted(&key).is_empty());
    }

    /// The latest page of a thread the user has left for another one leaves the read of that one waiting.
    #[test]
    fn a_late_page_of_a_thread_left_does_not_take_the_read_of_the_one_open() {
        let c = crate::ops::test_ctx();
        let chat = ChatId("c".into());
        let (left, open): (Thread, Thread) = ((chat.clone(), 10), (chat.clone(), 20));
        c.threads.set(vec![thread(10), thread(20)]);
        c.current.set(chat);
        let waiting = || TO_READ.with_borrow(|t| t.as_ref().map(|(of, _)| of.1));
        let late = |of: &Thread| {
            let asked = Asked::new(c, of, Page::Latest);
            let page = HistoryPage {
                messages: vec![],
                users: vec![],
                more: false,
                oldest: None,
                newest: None,
                peer_seen: 0,
                replies: None,
                deleted: vec![],
                sent: vec![],
            };
            take_latest(c, of.clone(), &asked, page, Some(last_reply(c, of)));
        };
        c.panes.set(vec![crate::app::Pane::Thread(20)]);
        to_read(&open, Goal::New(mark(3, 30)), Some(true), last_reply(c, &open));
        late(&left);
        assert_eq!(waiting(), Some(20));
        // Open again, it is the one to read.
        c.panes.set(vec![crate::app::Pane::Thread(10)]);
        late(&left);
        assert_eq!(waiting(), Some(10));
        TO_READ.set(None);
    }

    /// Thread 10 open at its bottom with replies up to 10 read and `unread` after them.
    fn open_unread(unread: u32) -> (Ctx, Thread) {
        let c = crate::ops::test_ctx();
        let key: Thread = (ChatId("c".into()), 10);
        c.snap.update(|s| {
            s.me = UserId("me".into());
            s.messages = vec![thread(10).parent];
        });
        let last = 10 + u64::from(unread);
        c.threads.set(vec![FollowedThread {
            unread,
            last_ts: last as Timestamp * 100,
            last_seq: last,
            seen_seq: Some(10),
            seen_ts: 1000,
            ..thread(10)
        }]);
        c.current.set(key.0.clone());
        c.panes.set(vec![crate::app::Pane::Thread(10)]);
        super::super::nav::keep_thread_spot(&key.0, 10, Spot::Bottom);
        c.thread_pages.update(|all| _ = all.entry(key.clone()).or_default());
        HELD.set(None);
        (c, key)
    }

    fn replies_page(seqs: std::ops::RangeInclusive<u64>, more: bool) -> HistoryPage {
        let messages: Vec<_> = seqs.map(|n| reply_of(n as Timestamp * 100, n, "anna")).collect();
        HistoryPage {
            oldest: messages.first().map(|m| m.ts),
            newest: messages.last().map(|m| m.ts),
            messages,
            users: vec![],
            more,
            peer_seen: 0,
            replies: None,
            deleted: vec![],
            sent: vec![],
        }
    }

    fn latest_in(c: Ctx, key: &Thread, page: HistoryPage, opened: Option<(Timestamp, u64)>) {
        take_latest(c, key.clone(), &Asked::new(c, key, Page::Latest), page, opened);
    }

    fn unread_of(c: Ctx) -> (u32, Option<u64>) {
        c.threads.with_untracked(|l| (l[0].unread, l[0].seen_seq))
    }

    /// After a reconnection that skipped replies, the open thread is read at its bottom only once the user has
    /// had the line "New" in view with no reply missing after it; not for one that comes meanwhile either.
    #[test]
    fn a_thread_a_reconnection_skipped_replies_of_is_held_till_the_user_has_been_to_them() {
        let (c, key) = open_unread(90);
        latest_in(c, &key, replies_page(51..=100, true), None);
        read_shown_end(c);
        assert_eq!(unread_of(c), (90, Some(10)));
        // Seen at the bottom, so not counted; those skipped stay unread.
        track_thread(c, &reply_of(10_100, 101, "anna"), 10);
        assert_eq!(unread_of(c), (90, Some(10)));
        // The line in view in an older stretch: the latest replies do not reach back to it yet.
        saw_first_new_reply(&key.0, 10);
        read_shown_end(c);
        assert_eq!(unread_of(c), (90, Some(10)));

        // Older replies come by themselves below the user at the bottom: not seen yet.
        let (c, key) = open_unread(90);
        latest_in(c, &key, replies_page(51..=100, true), None);
        let before = Page::Before(5100);
        take_page(c, &key, &Asked::new(c, &key, before), replies_page(5..=50, true));
        read_shown_end(c);
        assert_eq!(unread_of(c), (90, Some(10)));
        saw_first_new_reply(&key.0, 10);
        read_shown_end(c);
        assert_eq!(unread_of(c), (0, Some(100)));
        assert!(HELD.with_borrow(Option::is_none));
    }

    /// A text that did not seem to go is in a page of its thread the user has scrolled to.
    #[test]
    fn an_older_page_of_a_thread_confirms_what_waited_in_its_field() {
        let (c, key) = open_unread(0);
        let field = DraftKey::Thread(key.0.clone(), key.1);
        let sent = drafts::put_failed(c, &field);
        older_in(c, &key, 5100, replies_page(5..=50, true));
        assert!(!drafts::get(c, &field).is_empty());
        let page = HistoryPage {
            sent: vec![sent],
            ..replies_page(1..=4, false)
        };
        older_in(c, &key, 500, page);
        assert!(drafts::get(c, &field).is_empty());
    }

    /// The followed-thread list may come after the page: the thread is held by what the page has, and a reply
    /// that comes before the list does not have it read.
    #[test]
    fn a_thread_is_held_before_the_list_counts_what_was_skipped() {
        let (c, key) = open_unread(0);
        latest_in(c, &key, replies_page(51..=100, true), None);
        track_thread(c, &reply_of(10_100, 101, "anna"), 10);
        assert_eq!(unread_of(c).1, Some(10));
        assert!(held(c, &key));
        // The user's own reply reads the thread, as Telemost does.
        track_thread(c, &reply_of(10_200, 102, "me"), 10);
        assert_eq!(unread_of(c), (0, Some(102)));
        assert!(!held(c, &key));
    }

    /// The followed-thread list as it comes after the reconnection: thread 10 with replies up to 10 read and
    /// `unread` after them.
    fn list_comes(c: Ctx, unread: u32) {
        let last = 10 + u64::from(unread);
        let fresh = FollowedThread {
            unread,
            last_ts: last as Timestamp * 100,
            last_seq: last,
            seen_seq: Some(10),
            seen_ts: 1000,
            ..thread(10)
        };
        merge_threads(c, vec![fresh]);
    }

    /// The latest page after a reconnection with deleted records alone, from time 5100 on.
    fn latest_gone() -> HistoryPage {
        HistoryPage {
            oldest: Some(5100),
            newest: Some(10_000),
            ..replies_page(std::ops::RangeInclusive::new(1, 0), true)
        }
    }

    fn older_in(c: Ctx, key: &Thread, before: Timestamp, page: HistoryPage) {
        take_page(c, key, &Asked::new(c, key, Page::Before(before)), page);
    }

    /// A page tells of an unread reply deleted while offline: it leaves the count, once.
    #[test]
    fn a_deleted_reply_of_a_page_leaves_the_count() {
        let (c, key) = open_unread(20);
        let page = || HistoryPage {
            deleted: vec![(26, 2600)],
            ..replies_page(27..=30, true)
        };
        for _ in 0..2 {
            latest_in(c, &key, page(), None);
            assert_eq!(unread_of(c), (19, Some(10)));
        }
    }

    /// Counts from before the reconnection say the thread is read: that does not let it be read once the
    /// replies skipped load by themselves and the list counts them.
    #[test]
    fn a_thread_is_not_let_go_by_counts_from_before_the_reconnection() {
        let (c, key) = open_unread(0);
        latest_in(c, &key, latest_gone(), None);
        assert!(held(c, &key));
        older_in(c, &key, 5100, replies_page(5..=50, true));
        read_shown_end(c);
        assert!(held(c, &key));
        list_comes(c, 40);
        read_shown_end(c);
        assert_eq!(unread_of(c), (40, Some(10)));
        saw_first_new_reply(&key.0, 10);
        read_shown_end(c);
        assert_eq!(unread_of(c), (0, Some(50)));

        // Opened by the user before the list came, likewise.
        let (c, key) = open_unread(0);
        LISTED_OVER.set(None);
        latest_in(c, &key, latest_gone(), Some((1000, 10)));
        older_in(c, &key, 5100, replies_page(5..=50, true));
        list_comes(c, 40);
        read_shown_end(c);
        assert_eq!(unread_of(c), (40, Some(10)));
    }

    /// The list comes after the page of the thread open at its bottom, and counts replies the page has: they are
    /// read. One the user opened while there was no connection is read then whatever the setting.
    #[test]
    fn the_list_come_after_the_page_reads_the_open_thread() {
        let (c, key) = open_unread(0);
        c.threads.set(vec![]);
        LISTED_OVER.set(None);
        // Not known as followed before: what is new in it has to be in view first.
        latest_in(c, &key, replies_page(5..=30, true), Some((0, 0)));
        saw_first_new_reply(&key.0, 10);
        list_comes(c, 20);
        assert_eq!(unread_of(c), (0, Some(30)));

        // The pane is still to go to the first new reply.
        let (c, key) = open_unread(20);
        latest_in(c, &key, replies_page(5..=30, true), None);
        saw_first_new_reply(&key.0, 10);
        AWAITED.set(Some((key.clone(), 11)));
        list_comes(c, 20);
        assert_eq!(unread_of(c), (20, Some(10)));
        AWAITED.set(None);

        for opened in [None, Some((3000, 30))] {
            let (c, key) = open_unread(20);
            c.settings.update(|s| s.mark_read_on_open = false);
            TO_READ.set(None);
            note_opened(c, &key, opened);
            latest_in(c, &key, replies_page(5..=30, true), None);
            saw_first_new_reply(&key.0, 10);
            list_comes(c, 20);
            assert_eq!(unread_of(c).0, if opened.is_some() { 0 } else { 20 });
        }
        TO_READ.set(None);
    }

    /// The list of this connection says that nothing has come: the thread is let go, and what comes next at
    /// its bottom is read.
    #[test]
    fn a_thread_with_nothing_new_by_the_list_is_let_go() {
        let (c, key) = open_unread(0);
        latest_in(c, &key, latest_gone(), None);
        assert!(held(c, &key));
        list_comes(c, 0);
        assert!(!held(c, &key));
        track_thread(c, &reply_of(10_100, 101, "anna"), 10);
        assert_eq!(unread_of(c), (0, Some(101)));

        // The list failed: the replies loaded tell.
        let (c, key) = open_unread(0);
        LISTED_OVER.set(None);
        latest_in(c, &key, latest_gone(), None);
        older_in(c, &key, 5100, replies_page(5..=10, true));
        assert!(!held(c, &key));
    }

    /// A thread followed since the connection was lost is not in the list known yet: it is held till the new
    /// one tells, and let go if the user does not follow it.
    #[test]
    fn a_thread_followed_while_offline_is_held_till_the_list_comes() {
        let offline = || {
            let (c, key) = open_unread(0);
            c.threads.set(vec![]);
            LIST.set(Listed::Known);
            LISTED_OVER.set(None);
            latest_in(c, &key, replies_page(51..=100, true), None);
            assert!(held(c, &key));
            (c, key)
        };
        let (c, _) = offline();
        list_comes(c, 90);
        read_shown_end(c);
        assert_eq!(unread_of(c), (90, Some(10)));

        let (c, key) = offline();
        merge_threads(c, vec![]);
        assert!(!held(c, &key));
    }

    /// A list that counts a reply not loaded yet does not read the thread: that reply does, as it comes.
    #[test]
    fn a_list_ahead_of_the_replies_shown_does_not_read_them() {
        let (mut c, key) = open_unread(1);
        latest_in(c, &key, replies_page(1..=10, false), None);
        c.live = true;
        assert!(lists_newer(c, &key));
        c.snap.update(|s| s.messages.push(reply_of(1100, 11, "anna")));
        assert!(!lists_newer(c, &key));
        // Deleted, none is to come: by the page, or as it was deleted here.
        c.snap.update(|s| s.messages.retain(|m| m.ts != 1100));
        note_deleted_reply(&key, 11, 1100);
        assert!(!lists_newer(c, &key));
        DELETED_REPLIES.with_borrow_mut(|d| d.clear());
        assert!(lists_newer(c, &key));
        let gone_after = HistoryPage {
            newest: Some(1100),
            ..replies_page(1..=10, false)
        };
        c.live = false;
        latest_in(c, &key, gone_after, None);
        c.live = true;
        assert!(!lists_newer(c, &key));
    }

    /// After a reconnection a page that reaches back to the last reply read is read at the bottom once the line
    /// "New" has been in view, as when the new replies fit on the screen; at once if the user was past the line
    /// further up. One of a thread the user has just opened is read at the bottom; so is one whose skipped
    /// replies are all gone.
    #[test]
    fn a_thread_with_no_reply_skipped_is_read_at_its_bottom_once_the_line_is_in_view() {
        let (c, key) = open_unread(20);
        latest_in(c, &key, replies_page(11..=30, true), None);
        read_shown_end(c);
        assert_eq!(unread_of(c), (20, Some(10)));
        saw_first_new_reply(&key.0, 10);
        read_shown_end(c);
        assert_eq!(unread_of(c), (0, Some(30)));

        // Further up: past the line as the connection was lost, or before it.
        let up_at = |at: Timestamp| {
            let (c, key) = open_unread(20);
            super::super::nav::keep_thread_spot(&key.0, 10, Spot::At(at, 0.0));
            latest_in(c, &key, replies_page(5..=30, true), None);
            read_shown_end(c);
            assert_eq!(unread_of(c), (20, Some(10)));
            super::super::nav::keep_thread_spot(&key.0, 10, Spot::Bottom);
            read_shown_end(c);
            unread_of(c)
        };
        assert_eq!(up_at(1500), (0, Some(30)));
        assert_eq!(up_at(900), (20, Some(10)));

        let (c, key) = open_unread(90);
        latest_in(c, &key, replies_page(51..=100, true), Some((10_000, 100)));
        assert_eq!(unread_of(c), (0, Some(100)));

        // Not when more came since it was opened.
        let (c, key) = open_unread(90);
        latest_in(c, &key, replies_page(51..=100, true), Some((1000, 10)));
        assert_eq!(unread_of(c), (90, Some(10)));

        // Deleted records alone, then the replies read: nothing is left to see.
        let (c, key) = open_unread(50);
        let gone = HistoryPage {
            oldest: Some(1100),
            newest: Some(6000),
            ..replies_page(std::ops::RangeInclusive::new(1, 0), true)
        };
        latest_in(c, &key, gone, None);
        assert_eq!(unread_of(c), (50, Some(10)));
        take_page(
            c,
            &key,
            &Asked::new(c, &key, Page::Before(1100)),
            replies_page(1..=10, false),
        );
        read_shown_end(c);
        assert_eq!(unread_of(c).0, 0);
    }

    /// Telemost's count taken with the list takes in a reply seen as it came: deleted later, it leaves the
    /// count. While what is known here is newer than the list, it stays out of it.
    #[test]
    fn a_list_with_new_counts_counts_the_replies_seen_too() {
        let c = crate::ops::test_ctx();
        let key: Thread = (ChatId("c".into()), 10);
        let counted = |unread, last_ts, last_seq| FollowedThread {
            unread,
            last_ts,
            last_seq,
            seen_seq: Some(5),
            ..thread(10)
        };
        c.snap.update(|s| {
            s.me = UserId("me".into());
            s.messages = vec![thread(10).parent, reply_of(600, 6, "anna"), reply_of(700, 7, "anna")];
        });
        c.threads.set(vec![counted(1, 700, 7)]);
        note_uncounted(&key, 7);
        // Asked for before reply 7.
        merge_threads(c, vec![counted(1, 600, 6)]);
        assert_eq!(uncounted(&key), [7]);
        merge_threads(c, vec![counted(2, 700, 7)]);
        assert!(uncounted(&key).is_empty());
        for ts in [600, 700] {
            super::super::snapshot::remove(c, &key.0, ts, Some(10));
        }
        assert_eq!(c.threads.with_untracked(|l| l[0].unread), 0);
        // Telemost's count has the two still, and a reply skipped by the connection, which is unread.
        merge_threads(c, vec![counted(3, 800, 8)]);
        assert_eq!(c.threads.with_untracked(|l| l[0].unread), 1);
    }

    /// The first list after a reconnection may not come: the one the backend sends later has the message a thread is
    /// under as it is now too, but for what changed over the same connection since.
    #[test]
    fn a_list_sent_later_has_the_parents_as_they_are() {
        let c = crate::ops::test_ctx();
        let parent = |ts, text: &str| {
            let mut t = thread(ts);
            t.parent.text = text.into();
            t.parent.edited = true;
            t
        };
        c.snap
            .update(|s| s.messages = vec![parent(10, "before").parent, parent(20, "before").parent]);
        LOADED_AT.set(reactions_mark());
        super::super::chats::note_change(&parent(20, "pushed").parent);
        merge_threads(c, vec![parent(10, "now"), parent(20, "before")]);
        let texts = c
            .snap
            .with_untracked(|s| s.messages.iter().map(|m| m.text.clone()).collect::<Vec<_>>());
        assert_eq!(texts, ["now", "pushed"]);
    }

    /// Replies that came while there was no connection count on the message loaded in its chat too; a count it has as
    /// of the same reply, one deleted since, stays.
    #[test]
    fn a_message_loaded_gets_the_replies_missed() {
        let c = crate::ops::test_ctx();
        let counted = |ts, reply_count, last_reply_ts| {
            let mut t = thread(ts);
            t.parent.thread = Some(ThreadSummary {
                reply_count,
                last_reply_ts,
                participants: vec![],
            });
            (t.last_ts, t.last_seq) = (last_reply_ts, reply_count.into());
            t
        };
        let counts = || {
            c.snap.with_untracked(|s| {
                let of = |m: &Message| m.thread.as_ref().map(|t| t.reply_count);
                s.messages.iter().map(of).collect::<Vec<_>>()
            })
        };
        c.snap.update(|s| {
            s.messages = vec![
                counted(10, 14, 100).parent,
                counted(20, 3, 100).parent,
                thread(30).parent,
            ];
        });
        merge_threads(c, vec![counted(10, 16, 200), counted(20, 4, 100), counted(30, 1, 50)]);
        assert_eq!(counts(), [Some(16), Some(3), Some(1)]);
        // The next one is one more on both.
        let reply = Message {
            thread_parent: Some(10),
            seq_no: 17,
            ..thread(300).parent
        };
        super::super::snapshot::upsert(c, reply, None);
        assert_eq!(counts()[0], Some(17));
        let listed = c
            .threads
            .with_untracked(|l| l.iter().find(|t| t.parent.ts == 10).cloned());
        assert_eq!(listed.unwrap().parent.thread.unwrap().reply_count, 17);
    }

    /// The replies of a thread evicted go, those of others and the parent with its count stay.
    #[test]
    fn an_evicted_thread_takes_its_replies_along() {
        let mut s = mostik_core::mock::demo(0);
        let message = |chat: &str, ts, parent| Message {
            chat_id: ChatId(chat.into()),
            thread_parent: parent,
            ..thread(ts).parent
        };
        let kept = [
            message("c", 1, None),
            message("c", 12, Some(2)),
            message("d", 13, Some(1)),
        ];
        s.messages = kept.to_vec();
        s.messages.insert(1, message("c", 10, Some(1)));
        s.messages.push(message("c", 11, Some(1)));
        assert!(forget_replies(&mut s, &ChatId("c".into()), 1));
        assert_eq!(s.messages, kept);
        assert!(!forget_replies(&mut s, &ChatId("c".into()), 1));
    }

    fn left(ts: Timestamp) -> bool {
        LEFT.with_borrow(|l| l.contains_key(&(ChatId("c".into()), ts)))
    }

    /// The latest page of a thread is asked for once, however many wait for it; after a
    /// reconnection, once more for all of them.
    #[test]
    fn one_load_of_the_latest_replies_at_a_time() {
        let mut loads = std::collections::HashMap::new();
        let (one, two) = ((ChatId("c".into()), 1), (ChatId("c".into()), 2));
        let (first, joined) = join_load(&mut loads, &one, 7, None);
        assert!(!joined);
        // Opened again meanwhile, now by the user: it is to be read, as far as it was then.
        let (same, joined) = join_load(&mut loads, &one, 7, Some((50, 5)));
        assert!(joined && std::rc::Rc::ptr_eq(&first, &same) && loads[&one].opened == Some((50, 5)));
        assert!(!join_load(&mut loads, &two, 7, None).1);
        let (again, joined) = join_load(&mut loads, &one, 8, Some((60, 6)));
        assert!(!joined && std::rc::Rc::ptr_eq(&first, &again) && loads[&one].opened == Some((50, 5)));
        assert!(join_load(&mut loads, &one, 8, None).1);
    }

    /// A jump to a reply ends as the user leaves the chat, though the same thread is open again when
    /// its page comes.
    #[test]
    fn a_jump_does_not_outlive_leaving_the_chat() {
        let opened = OPENED.get();
        assert!(jump_going(opened));
        drop_jump();
        assert!(!jump_going(opened) && jump_going(OPENED.get()));
    }

    /// Two jumps ask for pages with the same replies: that of the first is not put in once the second
    /// is made, or it would bring back a reply the second page no longer has.
    #[test]
    fn the_page_of_a_jump_superseded_is_not_put_in() {
        let first = OPENED.get();
        assert_eq!(jump_answer(jump_going(first), true), Answer::Counts);
        assert_eq!(jump_answer(jump_going(first), false), Answer::AskAgain);
        drop_jump();
        let second = OPENED.get();
        assert_eq!(jump_answer(jump_going(second), true), Answer::Counts);
        assert_eq!(jump_answer(jump_going(first), true), Answer::Dropped);
        assert_eq!(jump_answer(jump_going(first), false), Answer::Dropped);
    }

    /// A list asked for before the user left a thread keeps it out; one asked for after that
    /// has the word, and a thread in it is followed again.
    #[test]
    fn a_list_from_before_the_departure_does_not_bring_the_thread_back() {
        LOADS.set(3);
        LEFT.with_borrow_mut(|l| {
            l.clear();
            // Left while load 3 was out, and before load 2.
            l.insert((ChatId("c".into()), 1), 3);
            l.insert((ChatId("c".into()), 2), 1);
        });
        let mut list = vec![thread(1), thread(2), thread(5)];
        settle_left(&mut list, 3);
        assert_eq!(list.iter().map(|t| t.parent.ts).collect::<Vec<_>>(), [2, 5]);
        assert!(left(1) && !left(2));
        // A later list (or the backend's own, checked as it was sent) settles the first one too.
        let mut list = vec![thread(1)];
        settle_left(&mut list, u64::MAX);
        assert_eq!(list.len(), 1);
        assert!(!left(1));
    }

    fn reply_of(ts: Timestamp, seq_no: u64, author: &str) -> Message {
        Message {
            author: UserId(author.into()),
            thread_parent: Some(10),
            seq_no,
            ..thread(ts).parent
        }
    }

    fn mark(seq: u64, ts: Timestamp) -> Mark {
        Mark {
            seq,
            ts,
            count: 1,
            read: false,
            upto: seq,
            seen: false,
        }
    }

    /// A read marker with no time takes that of the latest reply loaded it has read, by their numbers;
    /// with none of them loaded, where the new replies start is not known.
    #[test]
    fn a_read_marker_with_no_time_takes_that_of_the_last_reply_it_read() {
        let marker = mark(5, 0);
        let replies = [
            reply_of(30, 3, "anna"),
            reply_of(40, 0, "me"),
            reply_of(60, 6, "anna"),
            reply_of(70, 7, "anna"),
        ];
        assert!(untimed(marker));
        assert_eq!(with_time(marker, &replies).ts, 30);
        assert_eq!(with_time(marker, &replies[2..]).ts, 0);
        // One with its time keeps it, and one that has read nothing starts at the parent.
        let timed = mark(5, 50);
        let nothing = mark(0, 0);
        assert!(!untimed(timed) && !untimed(nothing));
        assert_eq!(with_time(timed, &replies), timed);
        assert_eq!(with_time(nothing, &replies), nothing);
    }

    /// The first new reply of a read marker with no time is looked for back from the latest replies,
    /// not from the start of the thread, and the pane does not settle at a stretch without it.
    #[test]
    fn a_thread_settles_only_at_its_first_new_reply() {
        use super::super::thread_pages::Stretch;
        let mut c = crate::ops::test_ctx();
        c.live = true;
        let key: Thread = (ChatId("c".into()), 10);
        c.snap.update(|s| {
            s.me = UserId("me".into());
            // The latest page: replies 6 to 9 of others.
            s.messages.extend((6..=9).map(|n| reply_of(n * 100, n, "anna")));
        });
        let stretch = |from, to| Stretch { from, to };
        let join = |from, to| {
            c.thread_pages
                .update(|all| all.entry(key.clone()).or_default().join(stretch(from, to)))
        };
        join(600, Timestamp::MAX);
        let pages = || c.thread_pages.with_untracked(|all| all[&key].clone());
        // Read up to reply 5, not loaded, its time not known: the pages before the latest bring it.
        assert!(!settle(c, &key, Goal::New(mark(5, 0))));
        assert_eq!(
            toward(timed(c, &key, Goal::New(mark(5, 0))), 10, &pages()),
            Some(Page::Before(600))
        );
        // The user's replies 1 to 4 are loaded too: the page after the last of them.
        c.snap
            .update(|s| s.messages.extend((1..=4).map(|n| reply_of(n * 100, n, "me"))));
        join(100, 400);
        assert_eq!(
            toward(timed(c, &key, Goal::New(mark(5, 0))), 10, &pages()),
            Some(Page::After(400))
        );
        // With its time: the page from it on.
        assert_eq!(toward(Goal::New(mark(5, 500)), 10, &pages()), Some(Page::After(500)));
        // Read up to reply 2: the stretch after it has none of others, and the pane stays; the
        // page after that stretch may have them.
        assert!(!settle(c, &key, Goal::New(mark(2, 200))));
        assert!(pages().shows(900) && super::super::nav::thread_spot(&key.0, 10).is_none());
        assert_eq!(toward(Goal::New(mark(2, 200)), 10, &pages()), Some(Page::After(400)));
        // Once it meets the latest replies, the first new one is among them.
        join(401, 599);
        assert_eq!(toward(Goal::New(mark(2, 200)), 10, &pages()), None);
        assert!(settle(c, &key, Goal::New(mark(2, 200))));
        let spot = super::super::nav::thread_spot(&key.0, 10);
        assert_eq!(spot, Some(Spot::At(600, unread::BELOW_TOP)));
        // Read up to reply 7, its time not known: found by the numbers.
        assert!(settle(c, &key, Goal::New(mark(7, 0))));
        let spot = super::super::nav::thread_spot(&key.0, 10);
        assert_eq!(spot, Some(Spot::At(800, unread::BELOW_TOP)));
        assert_eq!(toward(Goal::Unknown, 10, &pages()), None);
    }

    /// While the list of the threads followed is on its way, where a thread opens waits for it; an
    /// empty one says the user follows none, and a failed one says nothing.
    #[test]
    fn where_a_thread_opens_waits_for_the_list_of_those_followed() {
        let c = crate::ops::test_ctx();
        let key: Thread = (ChatId("c".into()), 10);
        let mut parent = thread(10).parent;
        parent.thread = Some(ThreadSummary {
            reply_count: 3,
            last_reply_ts: 30,
            participants: vec![],
        });
        c.snap.update(|s| s.messages.push(parent));
        assert_eq!(LIST.get(), Listed::Coming);
        assert_eq!(goal(c, &key), Goal::Unknown);
        LIST.set(Listed::Failed);
        assert_eq!(goal(c, &key), Goal::Bottom);
        LIST.set(Listed::Known);
        assert_eq!(goal(c, &key), Goal::Start);
        c.threads.set(vec![thread(10)]);
        assert_eq!(goal(c, &key), Goal::Bottom);
        let unread = FollowedThread {
            unread: 2,
            seen_seq: Some(4),
            seen_ts: 20,
            ..thread(10)
        };
        c.threads.set(vec![unread]);
        assert!(matches!(goal(c, &key), Goal::New(Mark { seq: 4, ts: 20, .. })));
    }

    /// A reply sent to a thread on its way to older replies ends that way: the pane stays at the
    /// latest ones, and those it was going to are not read for that. Not a way in another thread.
    #[test]
    fn a_reply_sent_ends_the_way_to_older_replies() {
        let c = crate::ops::test_ctx();
        let (key, other): (Thread, Thread) = ((ChatId("c".into()), 10), (ChatId("c".into()), 20));
        let number = OPENED.get();
        AWAITED.set(Some((other.clone(), 300)));
        to_latest_for(c, &key.0, Some(10));
        assert!(jump_going(number) && awaited(&other).is_some());
        AWAITED.set(Some((key.clone(), 300)));
        GOING.set(Some(Goal::Start));
        TO_READ.set(Some((key.clone(), (0, 0))));
        // The latest page on its way, asked for as the user opened the thread: it no longer reads it.
        LATEST.with_borrow_mut(|l| join_load(l, &key, connection_mark(), Some((50, 5))));
        to_latest_for(c, &key.0, Some(10));
        assert!(!jump_going(number) && awaited(&key).is_none() && GOING.get().is_none());
        assert!(TO_READ.with_borrow(Option::is_none));
        assert_eq!(LATEST.with_borrow(|l| l[&key].opened), None);
        LATEST.with_borrow_mut(|l| l.clear());
    }

    /// A thread opened at its first new reply is read once it shows the latest replies, as one opened at
    /// them is; not once a reply has come since it was opened, which the user may not have got to.
    #[test]
    fn a_thread_opened_at_its_first_new_reply_is_not_read_for_a_reply_come_since() {
        let c = crate::ops::test_ctx();
        let key: Thread = (ChatId("c".into()), 10);
        let other: Thread = (ChatId("c".into()), 20);
        c.threads.set(vec![FollowedThread {
            last_ts: 50,
            last_seq: 5,
            ..thread(10)
        }]);
        to_read(&key, Goal::New(mark(3, 30)), Some(true), last_reply(c, &key));
        assert!(!to_read_now(c, &other) && to_read_now(c, &key));
        // Not one opened again at start, nor one opened at its bottom.
        to_read(&other, Goal::New(mark(3, 30)), Some(false), (0, 0));
        to_read(&other, Goal::Bottom, Some(true), (0, 0));
        assert!(to_read_now(c, &key));
        c.threads.update(|l| (l[0].last_ts, l[0].last_seq) = (60, 6));
        assert!(!to_read_now(c, &key));
        // Gone for good: the reply read later does not bring it back.
        c.threads.update(|l| (l[0].last_ts, l[0].last_seq) = (50, 5));
        assert!(!to_read_now(c, &key));
    }

    /// Where a thread opens once the list of those followed has come is not where the pane showing it
    /// meanwhile happened to be.
    #[test]
    fn where_the_pane_was_while_the_list_came_does_not_count() {
        let c = crate::ops::test_ctx();
        let key: Thread = (ChatId("c".into()), 10);
        let mut parent = thread(10).parent;
        parent.thread = Some(ThreadSummary {
            reply_count: 3,
            last_reply_ts: 30,
            participants: vec![],
        });
        c.snap.update(|s| s.messages.push(parent));
        LIST.set(Listed::Known);
        super::super::nav::keep_thread_spot(&key.0, 10, Spot::Bottom);
        assert_eq!(goal(c, &key), Goal::Bottom);
        assert_eq!(goal_at(c, &key, None), Goal::Start);
        super::super::nav::keep_thread_spot(&key.0, 10, Spot::At(10, 5.0));
        assert_eq!(goal_at(c, &key, None), Goal::Start);
        LIST.set(Listed::Coming);
    }

    /// A thread the user opens is read with the replies it had then; one that came while it opened,
    /// only with the user at its bottom.
    #[test]
    fn replies_that_came_while_a_thread_opened_are_read_only_at_its_bottom() {
        assert!(!came_since((50, 5), (50, 5)));
        assert!(came_since((50, 5), (60, 6)));
        // By the times, when a number is missing.
        assert!(came_since((50, 0), (60, 6)));
        assert!(!came_since((50, 0), (50, 6)));
        // Opened by the user: only at its bottom, whatever the setting.
        assert!(!reads_latest(true, false, false));
        assert!(!reads_latest(true, true, false));
        assert!(reads_latest(true, false, true));
        // Not opened by the user: with the setting on, at the bottom.
        assert!(!reads_latest(false, false, true));
        assert!(!reads_latest(false, true, false));
        assert!(reads_latest(false, true, true));
    }
}
