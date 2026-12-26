//! Who replied in the threads the feed shows. Telemost does not say (its `ThreadState` has no
//! authors), so a thread whose replies came before the connection and were never loaded had no
//! faces under its message. The line of such a thread, once in view, has the latest replies asked
//! for, a short spare page (see `HistoryArgs::spare`), and who wrote them is kept apart
//! ([`Ctx::found_faces`]), for the thread as it was then and the connection it came over; the
//! people of the page come with it. Nothing else of the page is kept: the feed, the thread pane, its
//! unread count, its read marks and the threads the user follows do not hear of it. A thread is
//! asked for once for its last reply on a connection, two at a time, within a budget of requests a
//! minute, and not while Telemost wants fewer requests.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};

use leptos::prelude::*;
use leptos::task::spawn_local;
use mostik_core::*;

use crate::app::Ctx;
use crate::bridge::{self, HistoryPage, Page};

use super::threads::Thread;

/// The replies asked for: enough for the faces a line shows.
const LIMIT: u32 = 10;

/// Pages on their way at once.
const RUNNING_MAX: usize = 2;

/// Requests to Telemost a minute at most, and how many a page may cost: the page and the directory
/// records of its new authors (see `HistoryArgs::spare`).
const PER_MINUTE: usize = 30;
const PAGE_COST: usize = 2;
const MINUTE_MS: f64 = 60_000.0;

thread_local! {
    /// Lines of threads in view, by thread: one thread may show twice (a pinned message).
    static SHOWN: RefCell<HashMap<Thread, u32>> = RefCell::default();
    /// The threads waiting, the one come into view last at the end.
    static QUEUE: RefCell<Vec<Thread>> = const { RefCell::new(Vec::new()) };
    /// The threads waiting or asked for.
    static GOING: RefCell<HashSet<Thread>> = RefCell::default();
    static RUNNING: Cell<usize> = const { Cell::new(0) };
    static BUDGET: RefCell<Budget> = RefCell::default();
    /// The number of the last page asked for: its share of the budget goes by it.
    static PAGES: Cell<u64> = const { Cell::new(0) };
    /// A turn is waited for: the budget of the minute is spent, or Telemost wants fewer requests.
    static WAITING: Cell<bool> = const { Cell::new(false) };
    /// Until when Telemost wants fewer requests, in ms.
    static HELD_UNTIL: Cell<f64> = const { Cell::new(0.0) };
    /// Replies deleted in each thread this session: a page asked for before one is no longer true.
    static DELETIONS: RefCell<HashMap<Thread, u64>> = RefCell::default();
    /// The connection whose snapshot is taken ([`accepted`]): none is asked for before, a connection
    /// may be of another account until then.
    static ACCEPTED: Cell<Option<u64>> = const { Cell::new(None) };
    /// The replies of each thread that came as they were written over a connection, and its number.
    static LIVE: RefCell<HashMap<Thread, (u64, u32)>> = RefCell::default();
    /// The last reply of each thread as a history page of a connection, its number, said it: the
    /// summary of the parent is that connection's.
    static TOLD: RefCell<HashMap<Thread, (u64, Timestamp)>> = RefCell::default();
}

/// A reply: who wrote it and when.
pub type Reply = (UserId, Timestamp);

/// What a page of a thread's latest replies told: its replies, but those deleted meanwhile; the time
/// of its oldest record, `from` (0 when it held the whole thread), and the thread's last reply then,
/// `last`: between the two it has every reply there is. For the thread with `count` replies by its
/// summary; over connection `connection`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoundFaces {
    pub last: Timestamp,
    pub from: Timestamp,
    pub replies: Vec<Reply>,
    pub count: u32,
    pub connection: u64,
}

impl FoundFaces {
    /// Whether the page covered the reply of time `ts`: if it is not among its replies, it is gone.
    fn covers(&self, ts: Timestamp) -> bool {
        (self.from..=self.last).contains(&ts)
    }
}

/// The loaded replies of the threads of chat `chat`, by the parent: one pass over the snapshot for
/// all the lines of the feed.
pub fn reply_index(s: &Snapshot, chat: &ChatId) -> HashMap<Timestamp, Vec<Reply>> {
    let mut index: HashMap<Timestamp, Vec<Reply>> = HashMap::new();
    for m in s.messages.iter().filter(|m| &m.chat_id == chat) {
        if let Some(parent) = m.thread_parent {
            index.entry(parent).or_default().push((m.author.clone(), m.ts));
        }
    }
    index
}

/// Who replied in thread `t`, the one who replied last first. By its `loaded` replies alone when the
/// pane has them all over this connection (`whole`); else with those a page `found`, which tells
/// for the replies it covered: one loaded there but not on the page is gone (deleted while offline,
/// say). Then the participants known without a time, unless the page held the whole thread as it
/// is; not one whose loaded replies the page all refuted. Once the page has the last reply there is by
/// the summary, one loaded after it is gone too: with the last reply deleted the summary goes back. It says
/// nothing of the replies before the page, which its author may have.
pub fn faces(t: &ThreadSummary, loaded: &[Reply], found: Option<&FoundFaces>, whole: bool) -> Vec<UserId> {
    let found = found.filter(|_| !whole);
    let on_page: HashSet<Timestamp> = found.map_or_else(HashSet::new, |f| f.replies.iter().map(|r| r.1).collect());
    let refuted = |ts: Timestamp| found.is_some_and(|f| f.covers(ts) && !on_page.contains(&ts));
    let past_last = |ts: Timestamp| found.is_some_and(|f| f.last >= t.last_reply_ts && ts > f.last);
    let mut latest: HashMap<&UserId, Timestamp> = HashMap::new();
    let mut gone: HashSet<&UserId> = HashSet::new();
    for (a, ts) in loaded {
        if refuted(*ts) {
            gone.insert(a);
            continue;
        }
        if past_last(*ts) {
            continue;
        }
        let at = latest.entry(a).or_insert(*ts);
        *at = (*at).max(*ts);
    }
    for (a, ts) in found.map_or(&[][..], |f| &f.replies) {
        let at = latest.entry(a).or_insert(*ts);
        *at = (*at).max(*ts);
    }
    let mut authors: Vec<(&UserId, Timestamp)> = latest.into_iter().collect();
    authors.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
    let mut out: Vec<UserId> = authors.into_iter().map(|(a, _)| a.clone()).collect();
    let all_found = found.is_some_and(|f| f.from == 0 && f.last >= t.last_reply_ts);
    if !whole && !all_found {
        let mut seen: HashSet<UserId> = out.iter().cloned().collect();
        seen.extend(gone.into_iter().cloned());
        for a in &t.participants {
            if seen.insert(a.clone()) {
                out.push(a.clone());
            }
        }
    }
    out
}

/// The requests of the pages of the last minute: each page's share, held from when it is asked for
/// until a minute after its answer, the directory request it may make included.
#[derive(Default)]
struct Budget {
    /// The page each request is of, and when the page ended; `None` while it goes on.
    slots: Vec<(u64, Option<f64>)>,
}

impl Budget {
    /// Takes `n` requests for page `page` at `now`: `None` when they may be made, else how long to
    /// wait, in ms.
    fn take(&mut self, now: f64, page: u64, n: usize) -> Option<f64> {
        self.slots
            .retain(|(_, end)| end.is_none_or(|end| now - end < MINUTE_MS));
        if self.slots.len() + n > PER_MINUTE {
            let mut ended: Vec<f64> = self.slots.iter().filter_map(|(_, end)| *end).collect();
            ended.sort_by(f64::total_cmp);
            let free = self.slots.len() + n - PER_MINUTE;
            // Held by pages still going: a minute at most after they end.
            return Some(ended.get(free - 1).map_or(MINUTE_MS, |end| MINUTE_MS - (now - end)));
        }
        self.slots.extend(std::iter::repeat_n((page, None), n));
        None
    }

    /// Page `page` ended at `now`: its requests count for a minute from then.
    fn end(&mut self, page: u64, now: f64) {
        for (_, end) in self.slots.iter_mut().filter(|(p, _)| *p == page) {
            *end = Some(now);
        }
    }

    /// Page `page` was not asked for: its requests are free again.
    fn give_back(&mut self, page: u64) {
        self.slots.retain(|(p, _)| *p != page);
    }
}

/// The line of thread `thread` came into view (`shown`) or went out of it.
pub fn line_shown(thread: &Thread, shown: bool) {
    SHOWN.with_borrow_mut(|lines| {
        if shown {
            *lines.entry(thread.clone()).or_default() += 1;
        } else if let Some(n) = lines.get_mut(thread) {
            *n -= 1;
            if *n == 0 {
                lines.remove(thread);
            }
        }
    });
}

/// Whether the line of thread `thread` is in view, in the chat open.
pub(super) fn in_view(c: Ctx, thread: &Thread) -> bool {
    SHOWN.with_borrow(|lines| lines.contains_key(thread)) && c.current.with_untracked(|cur| cur == &thread.0)
}

/// The line of thread `thread`, with summary `t`, is in view: who replied is asked for, unless known.
pub fn want_faces(c: Ctx, thread: Thread, t: &ThreadSummary) {
    if GOING.with_borrow(|g| g.contains(&thread)) || !wanted(c, &thread, t) {
        return;
    }
    GOING.with_borrow_mut(|g| g.insert(thread.clone()));
    QUEUE.with_borrow_mut(|q| q.push(thread));
    pump(c);
}

/// Whether the authors of thread `thread`, with summary `t`, are to be asked for. Not without the
/// connection and its snapshot, nor for a thread whose replies the pane has up to date or has on
/// their way, nor for one whose replies are all known over this connection (pages of the pane, or
/// as they came), nor again for its last reply over this connection, nor after a reconnection for a
/// thread whose summary is what it was when found (a reply deleted while offline leaves a face
/// then, as Telemost's count and last reply do not change). A small thread is asked for anyway
/// (see `thread_check`): its page brings the authors.
fn wanted(c: Ctx, thread: &Thread, t: &ThreadSummary) -> bool {
    let connection = super::chats::connection_mark();
    if !c.live || !c.online.get_untracked() || t.reply_count == 0 || ACCEPTED.get() != Some(connection) {
        return false;
    }
    let pane = c
        .thread_pages
        .with_untracked(|all| all.get(thread).is_some_and(|p| p.up_to_date() || p.latest_loading()));
    let found = c.found_faces.with_untracked(|f| {
        f.get(thread).is_some_and(|f| match f.connection == connection {
            true => f.last >= t.last_reply_ts,
            false => (f.count, f.last) == (t.reply_count, t.last_reply_ts),
        })
    });
    let checking = t.reply_count <= super::thread_check::SMALL && super::thread_check::going(thread);
    !(pane || found || checking || confirmed(c, thread) >= t.reply_count)
}

/// How many replies of thread `thread` are known over this connection: loaded by pages of the pane
/// that this connection confirmed, or, without the pane, come as they were written over it.
pub(super) fn confirmed(c: Ctx, thread: &Thread) -> u32 {
    let connection = super::chats::connection_mark();
    let by_pages = c.thread_pages.with_untracked(|all| {
        all.get(thread).map(|pages| {
            c.reply_index.with_untracked(|i| {
                i.get(&thread.1)
                    .map_or(0, |r| r.iter().filter(|(_, ts)| pages.checked(*ts)).count() as u32)
            })
        })
    });
    by_pages.unwrap_or_else(|| {
        LIVE.with_borrow(|l| l.get(thread).filter(|(on, _)| *on == connection).map_or(0, |(_, n)| *n))
    })
}

/// A page of a thread's latest replies asked for, with what it is for: the thread as it was (its last
/// reply and count, the replies deleted in it) and where (the session, the connection, the times the
/// user left the chat). An answer for anything else is not taken.
pub(super) struct Asked {
    thread: Thread,
    last: Timestamp,
    count: u32,
    deletions: u64,
    session: u64,
    connection: u64,
    departures: u64,
}

/// What became of a page's answer ([`found`]).
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Taken {
    Yes,
    /// A reply came or went meanwhile: the thread is to be asked for again.
    Raced,
    /// Of another session or connection, or of a chat left: nothing of it holds.
    Stale,
}

impl Asked {
    pub(super) fn new(thread: &Thread, count: u32, last: Timestamp) -> Self {
        Self {
            thread: thread.clone(),
            last,
            count,
            deletions: deletions(thread),
            session: super::session::session(),
            connection: super::chats::connection_mark(),
            departures: super::threads::departures(&thread.0),
        }
    }

    fn holds(&self, c: Ctx) -> Taken {
        let here = self.session == super::session::session()
            && self.connection == super::chats::connection_mark()
            && self.departures == super::threads::departures(&self.thread.0);
        if !here {
            return Taken::Stale;
        }
        let now = summary(c, &self.thread).map(|t| (t.reply_count, t.last_reply_ts));
        if now != Some((self.count, self.last)) || deletions(&self.thread) != self.deletions {
            return Taken::Raced;
        }
        Taken::Yes
    }
}

/// Asks for the threads waiting, as many as may be on their way and the budget allows.
fn pump(c: Ctx) {
    while RUNNING.get() < RUNNING_MAX && !WAITING.get() {
        let now = clock();
        let held = HELD_UNTIL.get() - now;
        if held > 0.0 {
            wait(c, held);
            return;
        }
        let Some(asked) = next(c) else {
            return;
        };
        let page = PAGES.get() + 1;
        if let Some(wait_ms) = BUDGET.with_borrow_mut(|b| b.take(now, page, PAGE_COST)) {
            QUEUE.with_borrow_mut(|q| q.push(asked.thread));
            wait(c, wait_ms);
            return;
        }
        PAGES.set(page);
        RUNNING.set(RUNNING.get() + 1);
        spawn_local(ask(c, asked, page));
    }
}

/// The queue waits `ms`, then the threads in view are asked for again: also those a refusal set
/// aside.
fn wait(c: Ctx, ms: f64) {
    WAITING.set(true);
    set_timeout(
        move || {
            WAITING.set(false);
            requeue_shown(c);
            pump(c);
        },
        std::time::Duration::from_millis(ms.max(0.0).ceil() as u64),
    );
}

/// The next thread to ask for: the one come into view last, of those still in view in the chat open
/// and still to be asked for. The others are asked for when their line comes into view again.
fn next(c: Ctx) -> Option<Asked> {
    loop {
        let thread = QUEUE.with_borrow_mut(Vec::pop)?;
        if in_view(c, &thread)
            && let Some(t) = summary(c, &thread).filter(|t| wanted(c, &thread, t))
        {
            return Some(Asked::new(&thread, t.reply_count, t.last_reply_ts));
        }
        GOING.with_borrow_mut(|g| g.remove(&thread));
    }
}

/// Asks for the latest replies of a thread, page `page` of the budget, and takes their authors.
async fn ask(c: Ctx, asked: Asked, page: u64) {
    let thread = &asked.thread;
    let answer = bridge::history(&thread.0.0, Page::Latest, Some(thread.1), Some(LIMIT), true).await;
    answered(c, &asked, page, answer, clock());
    pump(c);
}

/// The answer to page `page` of `asked` came at `now`. A thread that changed meanwhile is asked for
/// again while its line is in view; one Telemost wants no request for now, once it does (the page
/// was not asked for: its share of the budget is free). Another failure waits for the line to come
/// into view again, or the connection to come back.
fn answered(c: Ctx, asked: &Asked, page: u64, answer: Result<HistoryPage, String>, now: f64) {
    let thread = &asked.thread;
    GOING.with_borrow_mut(|g| g.remove(thread));
    RUNNING.set(RUNNING.get().saturating_sub(1));
    match answer {
        Ok(answer) => {
            BUDGET.with_borrow_mut(|b| b.end(page, now));
            if found(c, asked, &answer) != Taken::Yes {
                reconsider(c, thread);
            }
        }
        Err(e) => match held_for(&e) {
            Some(ms) => {
                BUDGET.with_borrow_mut(|b| b.give_back(page));
                HELD_UNTIL.set(HELD_UNTIL.get().max(now + ms));
            }
            None => {
                BUDGET.with_borrow_mut(|b| b.end(page, now));
                leptos::logging::warn!("thread faces: {e}");
            }
        },
    }
}

/// A clock for the waits, in ms: one that a change of the system time does not move.
fn clock() -> f64 {
    web_sys::window()
        .and_then(|w| w.performance())
        .map_or_else(js_sys::Date::now, |p| p.now())
}

/// How long Telemost wants no spare page, by the error of one not asked for, in ms.
fn held_for(e: &str) -> Option<f64> {
    let seconds: f64 = e.strip_prefix(mostik_ipc::cmd::HELD_BACK)?.trim().parse().ok()?;
    Some(seconds * 1000.0)
}

/// Thread `thread` is looked at again if its line is in view: another way to its authors failed
/// (the pane's page, the check of a small thread), or the page raced with a reply.
pub(super) fn reconsider(c: Ctx, thread: &Thread) {
    if SHOWN.with_borrow(|lines| lines.contains_key(thread))
        && let Some(t) = summary(c, thread)
    {
        want_faces(c, thread.clone(), &t);
    }
}

/// The threads whose lines are in view are asked for, those not known yet.
fn requeue_shown(c: Ctx) {
    let shown: Vec<Thread> = SHOWN.with_borrow(|lines| lines.keys().cloned().collect());
    for thread in shown {
        reconsider(c, &thread);
    }
}

/// The snapshot of the connection is taken: threads may be asked for over it, those in view now.
pub(super) fn accepted(c: Ctx) {
    ACCEPTED.set(Some(super::chats::connection_mark()));
    requeue_shown(c);
}

/// A session begins (a sign-in, the same account or another): nothing found before holds.
pub(super) fn new_session(c: Ctx) {
    c.found_faces.set(HashMap::new());
    DELETIONS.with_borrow_mut(HashMap::clear);
    LIVE.with_borrow_mut(HashMap::clear);
    TOLD.with_borrow_mut(HashMap::clear);
}

/// The user is no longer in chat `id`: what was found of its threads goes.
pub(super) fn forget_chat(c: Ctx, id: &ChatId) {
    c.found_faces.try_maybe_update(|all| {
        let before = all.len();
        all.retain(|(chat, _), _| chat != id);
        (all.len() != before, ())
    });
    LIVE.with_borrow_mut(|l| l.retain(|(chat, _), _| chat != id));
    TOLD.with_borrow_mut(|t| t.retain(|(chat, _), _| chat != id));
}

/// The latest replies of the thread `asked` is for came in `page`: they are kept for it, but those
/// deleted meanwhile, and the people of the page are learned. Not when the thread has changed
/// since, nor for another session, connection or a chat left (see [`Taken`]).
pub(super) fn found(c: Ctx, asked: &Asked, page: &HistoryPage) -> Taken {
    let taken = asked.holds(c);
    if taken != Taken::Yes {
        return taken;
    }
    let (chat, parent) = &asked.thread;
    let deleted: HashSet<Timestamp> = c
        .deleted
        .with_untracked(|d| d.iter().filter(|(ch, _)| ch == chat).map(|(_, ts)| *ts).collect());
    let replies: Vec<Reply> = page
        .messages
        .iter()
        .filter(|m| m.thread_parent == Some(*parent) && !deleted.contains(&m.ts))
        .map(|m| (m.author.clone(), m.ts))
        .collect();
    let from = match page.more {
        false => 0,
        true => page
            .oldest
            .or_else(|| replies.iter().map(|r| r.1).min())
            .unwrap_or(asked.last),
    };
    if !page.users.is_empty() {
        c.snap.try_maybe_update(|s| (s.learn_users(page.users.clone()), ()));
    }
    let found = FoundFaces {
        last: asked.last,
        from,
        replies,
        count: asked.count,
        connection: asked.connection,
    };
    c.found_faces.update(|all| {
        all.insert(asked.thread.clone(), found);
    });
    Taken::Yes
}

/// The page of a small thread's check (see `thread_check`), asked for as `asked`, came: who replied
/// is taken from it. One of a connection gone (the check was asked again over the new one) has the
/// line looked at again: the snapshot of the new one passed it by while the check went on.
pub(super) fn checked(c: Ctx, asked: &Asked, page: &HistoryPage) {
    if found(c, asked, page) == Taken::Stale {
        reconsider(c, &asked.thread);
    }
}

/// Reply `ts` of thread `thread` by `author` came as it was written, the thread's last reply being
/// `before` until then (`None` for a parent not loaded). What was found for the thread holds with
/// it when it was found for the thread as it was then: over this connection, or over one before when
/// a history page of this one told the same last reply (a snapshot of a reconnection has only the
/// last message of each chat: an older parent keeps its summary of before). Otherwise replies may
/// have been missed in between, and it is asked for again when its line is in view.
pub(super) fn came(c: Ctx, thread: &Thread, author: &UserId, ts: Timestamp, before: Option<Timestamp>) {
    let connection = super::chats::connection_mark();
    LIVE.with_borrow_mut(|l| {
        let (on, n) = l.entry(thread.clone()).or_insert((connection, 0));
        if *on != connection {
            (*on, *n) = (connection, 0);
        }
        *n += 1;
    });
    c.found_faces.try_maybe_update(|all| {
        let told = |last| TOLD.with_borrow(|t| t.get(thread) == Some(&(connection, last)));
        let Some(f) = all
            .get_mut(thread)
            .filter(|f| Some(f.last) == before && (f.connection == connection || told(f.last)))
        else {
            return (false, ());
        };
        f.connection = connection;
        f.count += 1;
        f.last = f.last.max(ts);
        f.replies.push((author.clone(), ts));
        (true, ())
    });
}

/// Messages of a history page came over this connection: the summaries of their threads are its.
pub(super) fn pages_came(messages: &[Message]) {
    let connection = super::chats::connection_mark();
    TOLD.with_borrow_mut(|told| {
        for m in messages.iter().filter(|m| m.thread_parent.is_none()) {
            if let Some(t) = &m.thread {
                told.insert((m.chat_id.clone(), m.ts), (connection, t.last_reply_ts));
            }
        }
    });
}

/// A reply of the thread of message `parent` was deleted: what was found there no longer holds, the
/// replies come as written are no longer all there, and a page on its way is not taken.
pub(super) fn forget(c: Ctx, chat: &ChatId, parent: Timestamp) {
    let thread = (chat.clone(), parent);
    DELETIONS.with_borrow_mut(|d| *d.entry(thread.clone()).or_default() += 1);
    LIVE.with_borrow_mut(|l| l.remove(&thread));
    c.found_faces
        .try_maybe_update(|all| (all.remove(&thread).is_some(), ()));
}

fn deletions(thread: &Thread) -> u64 {
    DELETIONS.with_borrow(|d| d.get(thread).copied().unwrap_or(0))
}

/// The summary of the thread as the feed shows it.
fn summary(c: Ctx, (chat, parent): &Thread) -> Option<ThreadSummary> {
    c.snap.with_untracked(|s| {
        s.messages
            .iter()
            .find(|m| &m.chat_id == chat && m.ts == *parent && m.thread_parent.is_none())
            .and_then(|m| m.thread.clone())
    })
}

#[cfg(test)]
mod tests {
    use super::super::thread_pages::{Stretch, ThreadPages};
    use super::*;

    fn ids(who: &[&str]) -> Vec<UserId> {
        who.iter().map(|w| UserId((*w).into())).collect()
    }

    fn at(who: &[(&str, Timestamp)]) -> Vec<Reply> {
        who.iter().map(|(w, ts)| (UserId((*w).into()), *ts)).collect()
    }

    fn summary_of(count: u32, last: Timestamp, who: &[&str]) -> ThreadSummary {
        ThreadSummary {
            reply_count: count,
            last_reply_ts: last,
            participants: ids(who),
        }
    }

    fn found_of(last: Timestamp, from: Timestamp, replies: &[(&str, Timestamp)]) -> FoundFaces {
        FoundFaces {
            last,
            from,
            replies: at(replies),
            count: 3,
            connection: super::super::chats::connection_mark(),
        }
    }

    fn message(chat: &ChatId, ts: Timestamp, who: &str, parent: Option<Timestamp>) -> Message {
        Message {
            chat_id: chat.clone(),
            ts,
            author: UserId(who.into()),
            text: String::new(),
            thread_parent: parent,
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
        }
    }

    fn page(messages: Vec<Message>, users: &[&str], more: bool) -> HistoryPage {
        HistoryPage {
            messages,
            users: users.iter().map(|u| User::named(UserId((*u).into()), *u)).collect(),
            more,
            oldest: None,
            newest: None,
            peer_seen: 0,
            replies: None,
            deleted: vec![],
            sent: vec![],
        }
    }

    /// The state of a page with the backend, the connection there and its snapshot taken.
    fn live_ctx() -> Ctx {
        let owner = Owner::new();
        owner.set();
        std::mem::forget(owner);
        let c = crate::app::new_ctx(true, 1280.0, 0.0);
        c.online.set(true);
        ACCEPTED.set(Some(super::super::chats::connection_mark()));
        c
    }

    /// Chat "general" open with message 10 the parent of a thread of `summary`.
    fn with_thread(c: Ctx, t: ThreadSummary) -> Thread {
        let chat = ChatId("general".into());
        c.current.set(chat.clone());
        let mut parent = message(&chat, 10, "me", None);
        parent.thread = Some(t);
        c.snap.update(|s| s.messages = vec![parent]);
        (chat, 10)
    }

    /// No more requests than the minute's go, a page taking two, each held until a minute after its
    /// page ended; a page refused before it went frees its own.
    #[test]
    fn the_budget_holds_each_page_until_a_minute_after_it() {
        let mut b = Budget::default();
        for page in 0..(PER_MINUTE / PAGE_COST) as u64 {
            assert_eq!(b.take(page as f64 * 100.0, page, PAGE_COST), None);
        }
        // All going: a minute at most after they end.
        assert_eq!(b.take(5_000.0, 99, PAGE_COST), Some(MINUTE_MS));
        // The first ended late, at 40 s: its requests are held till 100 s.
        b.end(0, 40_000.0);
        assert_eq!(b.take(41_000.0, 99, PAGE_COST), Some(59_000.0));
        assert_eq!(b.take(100_000.0, 99, PAGE_COST), None);
        // Page 3 (not the last taken) is refused by Telemost: its share is free, the others stay.
        b.give_back(3);
        let of = |b: &Budget, page: u64| b.slots.iter().filter(|(p, _)| *p == page).count();
        assert_eq!(
            (of(&b, 3), of(&b, 2), of(&b, 4), of(&b, 99)),
            (0, PAGE_COST, PAGE_COST, PAGE_COST)
        );
        assert_eq!(b.take(100_000.0, 100, PAGE_COST), None);
        assert_eq!(b.take(100_000.0, 101, PAGE_COST), Some(MINUTE_MS));
    }

    /// A refusal for a while says for how long.
    #[test]
    fn a_refusal_says_how_long_to_wait() {
        assert_eq!(held_for(&format!("{}7", mostik_ipc::cmd::HELD_BACK)), Some(7_000.0));
        assert_eq!(held_for("connection to Telemost closed"), None);
    }

    /// The faces go from the one who replied last: by the replies alone when the pane has them all
    /// (one deleted, the order changes), else with those found and those known without a time.
    #[test]
    fn the_faces_go_from_the_last_reply() {
        // Anna, Boris, Anna; Anna's last reply deleted.
        let loaded = at(&[("anna", 10), ("boris", 20)]);
        assert_eq!(
            faces(&summary_of(2, 30, &["anna"]), &loaded, None, true),
            ids(&["boris", "anna"])
        );
        // Two pushes came before the parent, then a third.
        let loaded = at(&[("anna", 10), ("boris", 20), ("vera", 30)]);
        assert_eq!(
            faces(&summary_of(3, 30, &["vera"]), &loaded, None, false),
            ids(&["vera", "boris", "anna"])
        );
        // Five replies, one loaded after the page; the page found two, the participants know one more.
        let t = summary_of(5, 40, &["gleb", "vera"]);
        let found = found_of(30, 20, &[("anna", 30), ("boris", 25)]);
        assert_eq!(
            faces(&t, &at(&[("gleb", 40)]), Some(&found), false),
            ids(&["gleb", "anna", "boris", "vera"])
        );
    }

    /// A fresh page of the whole thread outweighs replies loaded over a connection gone: one deleted
    /// while offline is not on it, and its author goes. A partial page tells only for what it covered.
    #[test]
    fn a_fresh_page_outweighs_replies_loaded_before() {
        // The pane had A, B, C; offline B's only reply was deleted and D replied.
        let loaded = at(&[("a", 10), ("b", 20), ("c", 30)]);
        let t = summary_of(4, 40, &["c", "b", "a"]);
        let whole = found_of(40, 0, &[("a", 10), ("c", 30), ("d", 40)]);
        assert_eq!(faces(&t, &loaded, Some(&whole), false), ids(&["d", "c", "a"]));
        // A page from 25 on: it says nothing of the reply of 20.
        let partial = found_of(40, 25, &[("c", 30), ("d", 40)]);
        assert_eq!(faces(&t, &loaded, Some(&partial), false), ids(&["d", "c", "b", "a"]));
    }

    /// The last reply deleted while offline, the only one of its author: the summary goes back to the reply
    /// before, and so does the page, but the deleted one is loaded still. One come since the page stays.
    #[test]
    fn the_last_reply_deleted_while_offline_takes_its_face() {
        let loaded = at(&[("me", 20), ("anna", 30)]);
        let page = found_of(20, 0, &[("me", 20)]);
        assert_eq!(
            faces(&summary_of(1, 20, &["anna", "me"]), &loaded, Some(&page), false),
            ids(&["me"])
        );
        assert_eq!(
            faces(&summary_of(2, 30, &[]), &loaded, Some(&page), false),
            ids(&["anna", "me"])
        );
        // Telemost's summary may stay as it was: the page tells all the same.
        let page = found_of(30, 0, &[("me", 20)]);
        assert_eq!(
            faces(&summary_of(1, 30, &["anna", "me"]), &loaded, Some(&page), false),
            ids(&["me"])
        );
    }

    /// The last reply deleted while offline, on a page of only the latest replies: its author may have replied
    /// before the page, and stays by the participants, after those known to have replied.
    #[test]
    fn the_last_reply_deleted_leaves_an_author_with_replies_before_the_page() {
        let loaded = at(&[("me", 45), ("anna", 50)]);
        let page = found_of(45, 30, &[("boris", 40), ("me", 45)]);
        assert_eq!(
            faces(&summary_of(12, 45, &["anna", "me"]), &loaded, Some(&page), false),
            ids(&["me", "boris", "anna"])
        );
    }

    /// Many replies of many people: each author once, by a map, not by going through the list.
    #[test]
    fn a_long_thread_of_many_people_has_each_face_once() {
        let loaded: Vec<Reply> = (0..5000u64).map(|i| (UserId(format!("u{}", i % 2500)), i)).collect();
        let out = faces(&summary_of(5000, 4999, &[]), &loaded, None, true);
        assert_eq!(out.len(), 2500);
        assert_eq!(out[0], UserId("u2499".into()));
    }

    /// The index has each thread's loaded replies, by chat.
    #[test]
    fn the_index_has_the_loaded_replies_of_the_chat() {
        let (a, b) = (ChatId("a".into()), ChatId("b".into()));
        let mut s = mostik_core::mock::demo(1_794_300_000_000_000);
        s.messages = vec![
            message(&a, 10, "me", None),
            message(&a, 20, "anna", Some(10)),
            message(&a, 30, "boris", Some(10)),
            message(&b, 50, "vera", Some(10)),
        ];
        let index = reply_index(&s, &a);
        assert_eq!(index.get(&10), Some(&at(&[("anna", 20), ("boris", 30)])));
        assert_eq!(index.len(), 1);
    }

    /// A page of the latest replies gives the authors, not those of replies deleted meanwhile; one
    /// for a thread that changed meanwhile, or of another connection, is not taken, nor its people;
    /// the next page, taken, has them. Nothing else changes: the chat and its unread count, the
    /// feed, the followed threads, the pages of the pane.
    #[test]
    fn a_page_of_latest_replies_gives_the_authors_only() {
        let c = live_ctx();
        let thread = with_thread(c, summary_of(3, 40, &[]));
        let chat = thread.0.clone();
        c.snap.update(|s| {
            s.chats = mostik_core::mock::demo(1_794_300_000_000_000).chats;
            if let Some(ch) = s.chats.iter_mut().find(|ch| ch.id == chat) {
                ch.unread = 4;
            }
        });
        let mut followed = mostik_core::mock::demo(1_794_300_000_000_000).messages[0].clone();
        followed.thread = Some(summary_of(2, 70, &["vera"]));
        c.threads.set(vec![FollowedThread {
            parent: followed,
            level: NotifyLevel::All,
            personal_mentions: Default::default(),
            unread: 2,
            last_ts: 70,
            last_seq: 2,
            seen_seq: Some(0),
            seen_ts: 0,
        }]);
        c.thread_pages.update(|all| {
            let mut pages = ThreadPages::default();
            pages.join(Stretch { from: 60, to: 70 });
            all.insert((chat.clone(), 60), pages);
        });
        let replies = || {
            vec![
                message(&chat, 20, "anna", Some(10)),
                message(&chat, 30, "boris", Some(10)),
                message(&chat, 40, "anna", Some(10)),
            ]
        };
        let known = |who: &str| c.snap.with_untracked(|s| s.user(&UserId(who.into())).is_some());
        let state = || {
            (
                c.snap.with_untracked(|s| (s.messages.clone(), s.chats.clone())),
                c.threads.get_untracked(),
                c.thread_pages.get_untracked(),
            )
        };
        let before = state();
        // Asked for when the last reply was another one: Gleb, a person not known, is not learned.
        let stale = Asked::new(&thread, 2, 30);
        assert_eq!(found(c, &stale, &page(replies(), &["gleb"], false)), Taken::Raced);
        assert!(!known("gleb") && c.found_faces.with_untracked(HashMap::is_empty));
        // A reply deleted on the way.
        let asked = Asked::new(&thread, 3, 40);
        forget(c, &chat, 10);
        assert_eq!(found(c, &asked, &page(replies(), &["gleb"], false)), Taken::Raced);
        // Over a connection gone.
        let asked = Asked {
            connection: asked.connection + 1,
            ..Asked::new(&thread, 3, 40)
        };
        assert_eq!(found(c, &asked, &page(replies(), &["gleb"], false)), Taken::Stale);
        assert!(!known("gleb"));
        // Taken, with Gleb again; the reply of 30, deleted meanwhile, is left out.
        c.deleted.update(|d| d.push_back((chat.clone(), 30)));
        let asked = Asked::new(&thread, 3, 40);
        assert_eq!(found(c, &asked, &page(replies(), &["gleb"], false)), Taken::Yes);
        let got = c.found_faces.with_untracked(|f| f.get(&thread).cloned()).unwrap();
        assert_eq!(got, found_of(40, 0, &[("anna", 20), ("anna", 40)]));
        assert!(known("gleb"));
        assert_eq!(state(), before);
        // Known for its last reply; a deleted reply has it asked for again.
        let t = summary(c, &thread).unwrap();
        assert!(!wanted(c, &thread, &t));
        forget(c, &chat, 10);
        assert!(wanted(c, &thread, &t));
    }

    /// A reply come as written keeps what was found only when it was found for the thread just
    /// before it, over this connection: after replies missed offline it is asked for again.
    #[test]
    fn a_live_reply_keeps_what_was_found_only_after_it() {
        let c = live_ctx();
        let thread = with_thread(c, summary_of(3, 40, &[]));
        let set = |f: FoundFaces| c.found_faces.update(|all| _ = all.insert(thread.clone(), f));
        set(found_of(40, 0, &[("anna", 40)]));
        came(c, &thread, &UserId("boris".into()), 50, Some(40));
        assert!(!wanted(c, &thread, &summary_of(4, 50, &[])));
        // Dmitry replied while offline (the summary says 60); Elena now.
        came(c, &thread, &UserId("elena".into()), 70, Some(60));
        assert!(wanted(c, &thread, &summary_of(6, 70, &[])));
        // Found over a connection gone, the parent's summary not told again since (a snapshot of a
        // reconnection has the last message of each chat only): a reply now does not keep it, a
        // reply may have been missed meanwhile.
        let old = FoundFaces {
            connection: super::super::chats::connection_mark() + 1,
            ..found_of(40, 0, &[("anna", 40)])
        };
        set(old.clone());
        came(c, &thread, &UserId("boris".into()), 50, Some(40));
        let last = || c.found_faces.with_untracked(|f| f.get(&thread).map(|f| f.last));
        assert_eq!(last(), Some(40));
        // A history page of this connection told the parent as it was: then it does.
        set(old);
        let mut parent = message(&thread.0, 10, "me", None);
        parent.thread = Some(summary_of(3, 40, &[]));
        pages_came(&[parent]);
        came(c, &thread, &UserId("boris".into()), 50, Some(40));
        assert_eq!(last(), Some(50));
        assert!(!wanted(c, &thread, &summary_of(4, 50, &[])));
    }

    /// A reply come as written and deleted is no longer among those known: the thread is asked for.
    #[test]
    fn a_deleted_live_reply_has_the_thread_asked_for() {
        let c = live_ctx();
        let thread = with_thread(c, summary_of(4, 40, &[]));
        for (who, ts) in [("boris", 20), ("vera", 30), ("gleb", 40)] {
            came(c, &thread, &UserId(who.into()), ts, None);
        }
        // Gleb's goes: the count says 3, and 3 came as written.
        assert!(!wanted(c, &thread, &summary_of(3, 40, &[])));
        forget(c, &thread.0, thread.1);
        assert!(wanted(c, &thread, &summary_of(3, 40, &[])));
    }

    /// A fresh partial page that refutes an author's only loaded reply keeps them out of the
    /// participants too; one with another reply outside the page stays.
    #[test]
    fn a_refuted_author_is_not_back_from_the_participants() {
        let loaded = at(&[("a", 10), ("b", 30), ("c", 35)]);
        let t = summary_of(13, 50, &["d", "c", "b", "a"]);
        let partial = found_of(50, 25, &[("c", 35), ("d", 50)]);
        assert_eq!(faces(&t, &loaded, Some(&partial), false), ids(&["d", "c", "a"]));
        // B has another reply before the page: B stays, by it.
        let loaded = at(&[("b", 5), ("a", 10), ("b", 30), ("c", 35)]);
        assert_eq!(faces(&t, &loaded, Some(&partial), false), ids(&["d", "c", "a", "b"]));
    }

    /// The page of a small thread's check that came over a connection gone has the line looked at
    /// again, as the snapshot of the new one passed it by.
    #[test]
    fn a_check_of_a_connection_gone_has_the_line_looked_at_again() {
        let c = live_ctx();
        let thread = with_thread(c, summary_of(4, 40, &[]));
        WAITING.set(true);
        line_shown(&thread, true);
        let asked = Asked {
            connection: super::super::chats::connection_mark() + 1,
            ..Asked::new(&thread, 4, 40)
        };
        checked(c, &asked, &page(vec![], &[], false));
        assert_eq!(QUEUE.with_borrow(Vec::clone), vec![thread.clone()]);
        // One that is taken asks for nothing more.
        QUEUE.with_borrow_mut(Vec::clear);
        GOING.with_borrow_mut(HashSet::clear);
        checked(c, &Asked::new(&thread, 4, 40), &page(vec![], &[], false));
        assert!(QUEUE.with_borrow(Vec::is_empty));
    }

    /// After a reconnection a thread whose summary is what it was when found is not asked for again;
    /// one with a reply come meanwhile is.
    #[test]
    fn a_reconnection_asks_only_for_threads_that_changed() {
        let c = live_ctx();
        let thread = with_thread(c, summary_of(3, 40, &[]));
        c.found_faces
            .update(|all| _ = all.insert(thread.clone(), found_of(40, 0, &[("anna", 40)])));
        // A new connection and its snapshot.
        super::super::chats::forget_fresh(c);
        ACCEPTED.set(Some(super::super::chats::connection_mark()));
        assert!(!wanted(c, &thread, &summary_of(3, 40, &[])));
        assert!(wanted(c, &thread, &summary_of(4, 50, &[])));
    }

    /// Nothing is asked for before the snapshot of the connection is taken, nor what the pane has
    /// up to date, nor a thread whose replies all came as written over this connection.
    #[test]
    fn what_is_known_is_not_asked_for() {
        let c = live_ctx();
        let thread = with_thread(c, summary_of(2, 40, &[]));
        let t = summary(c, &thread).unwrap();
        ACCEPTED.set(None);
        assert!(!wanted(c, &thread, &t));
        ACCEPTED.set(Some(super::super::chats::connection_mark()));
        assert!(wanted(c, &thread, &t));
        came(c, &thread, &UserId("anna".into()), 30, None);
        came(c, &thread, &UserId("boris".into()), 40, None);
        assert!(!wanted(c, &thread, &t));
        // The pane loaded it, but over a connection gone: its replies are not confirmed.
        c.thread_pages
            .update(|all| _ = all.insert(thread.clone(), ThreadPages::default()));
        assert!(wanted(c, &thread, &t));
    }

    /// A new session forgets all that was found; leaving a chat, what was found of its threads.
    #[test]
    fn a_new_session_or_a_chat_left_forgets_what_was_found() {
        let c = live_ctx();
        let (a, b) = (ChatId("a".into()), ChatId("b".into()));
        c.found_faces.update(|all| {
            all.insert((a.clone(), 1), found_of(1, 0, &[]));
            all.insert((b.clone(), 2), found_of(2, 0, &[]));
        });
        forget_chat(c, &a);
        assert_eq!(
            c.found_faces.with_untracked(|f| f.keys().cloned().collect::<Vec<_>>()),
            vec![(b, 2)]
        );
        new_session(c);
        assert!(c.found_faces.with_untracked(HashMap::is_empty));
    }

    /// A page that raced with a reply has its thread asked for again while its line is in view; one
    /// for a line out of view is not; a failed check of a small thread has it looked at again.
    #[test]
    fn a_raced_page_has_its_thread_asked_for_again_in_view() {
        let c = live_ctx();
        let thread = with_thread(c, summary_of(3, 40, &[]));
        // The queue is held: what goes into it stays there to be seen.
        WAITING.set(true);
        line_shown(&thread, true);
        let stale = Asked::new(&thread, 2, 30);
        GOING.with_borrow_mut(|g| g.insert(thread.clone()));
        RUNNING.set(1);
        answered(c, &stale, 1, Ok(page(vec![], &[], false)), 0.0);
        assert_eq!(RUNNING.get(), 0);
        assert_eq!(QUEUE.with_borrow(Vec::clone), vec![thread.clone()]);
        assert!(GOING.with_borrow(|g| g.contains(&thread)));
        // Out of view: dropped as its turn comes.
        line_shown(&thread, false);
        WAITING.set(false);
        assert!(next(c).is_none());
        assert!(!GOING.with_borrow(|g| g.contains(&thread)));
        answered(c, &stale, 2, Ok(page(vec![], &[], false)), 0.0);
        assert!(QUEUE.with_borrow(Vec::is_empty));
        // In view again after another way failed.
        WAITING.set(true);
        line_shown(&thread, true);
        reconsider(c, &thread);
        assert_eq!(QUEUE.with_borrow(Vec::clone), vec![thread]);
    }
}
