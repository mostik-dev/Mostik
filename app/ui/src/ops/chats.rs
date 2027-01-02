//! Chats and their history: opening a chat, loading the latest and older pages, read counters,
//! back and forward, jumping to a message, marking read, leaving.

use leptos::prelude::*;
use leptos::task::spawn_local;
use mostik_core::*;

use crate::app::drafts::DraftKey;
use crate::app::{ChatTab, Ctx, ListPlace};
use crate::bridge::{self, Page};
use crate::i18n::tr;

use super::failed;
use super::snapshot::{document_visible, in_sight, reading};
use super::threads::{Thread, departed, departures, open_thread_at};

/// Selects a chat, loads its fresh history and marks it as read.
pub fn open_chat(c: Ctx, id: ChatId) {
    // The chat already in front, its history loaded, stays as it is, as in Slack. Selecting it
    // again would set the signals of the chat view, and every `set` notifies: the list would be built again and jump
    // to the bottom, and the field would lose its caret.
    let in_front = c.current.get_untracked() == id
        && (!c.live || history_loaded(&id))
        && !c.view.get_untracked().is_home_page()
        && c.chat_tab.get_untracked() == ChatTab::Messages
        && !c.hidden.with_untracked(|h| h.contains_key(&id));
    if in_front {
        return;
    }
    if !select_chat(c, id.clone(), true) {
        return;
    }
    spawn_local(async move {
        load_latest(c, &id).await;
    });
}

thread_local! {
    /// Chats whose latest page was loaded over the current connection: everything new in them
    /// has come as pushes since, so opening them again asks Telemost for nothing.
    static FRESH: std::cell::RefCell<std::collections::HashSet<ChatId>> = Default::default();
    /// The chats whose history a latest page has taken the place of since their feed last looked
    /// ([`take_renewed`]).
    static RENEWED: std::cell::RefCell<std::collections::HashSet<ChatId>> = Default::default();
    /// Group chats where an own message may have been read since its counters came: the
    /// latest page is asked again for them when the chat is open and in sight.
    static RECOUNT: std::cell::RefCell<std::collections::HashSet<ChatId>> = Default::default();
    /// Revisions of incoming read markers, by chat.
    static READ_REVISIONS: std::cell::RefCell<std::collections::HashMap<ChatId, u64>> = Default::default();
    /// A recount is due shortly.
    static RECOUNT_SOON: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Someone else read a chat: the read receipts follow, and a group whose earlier own messages
/// may have been read as well gets its counters again.
pub(super) fn peer_seen(c: Ctx, chat: ChatId, user: UserId, ts: Timestamp, reads: Option<Reads>) {
    READ_REVISIONS.with_borrow_mut(|r| *r.entry(chat.clone()).or_default() += 1);
    // Reads of chats with nothing of the user's to show change nothing: no update then.
    let change = c
        .snap
        .try_maybe_update(|s| {
            let change = s.peer_seen(&chat, &user, ts, reads);
            (change.changed, change)
        })
        .unwrap_or_default();
    if change.recount {
        RECOUNT.with_borrow_mut(|r| r.insert(chat));
        recount_soon(c);
    }
}

/// Asks for the counters of the open chat in a moment, once for all the reads meanwhile.
pub fn recount_soon(c: Ctx) {
    if !c.live || RECOUNT_SOON.replace(true) {
        return;
    }
    set_timeout(
        move || {
            RECOUNT_SOON.set(false);
            recount(c);
        },
        std::time::Duration::from_secs(2),
    );
}

fn read_revision(chat: &ChatId) -> (u64, u64) {
    (
        CONNECTION.get(),
        READ_REVISIONS.with_borrow(|r| r.get(chat).copied().unwrap_or_default()),
    )
}

/// History can carry older counters than a push that arrived during the request.
pub(super) async fn history_with_reads(c: Ctx, id: &ChatId, request: Page) -> Result<bridge::HistoryPage, String> {
    let revision = read_revision(id);
    let mark = reactions_mark();
    let mut page = bridge::history(&id.0, request, None, None, false).await?;
    protect_reads(c, id, revision, &mut page);
    keep_changes(&mut page.messages, mark);
    Ok(page)
}

fn protect_reads(c: Ctx, id: &ChatId, before: (u64, u64), page: &mut bridge::HistoryPage) -> bool {
    let current = c
        .snap
        .with_untracked(|s| keep_current_reads(before, read_revision(id), &mut page.messages, &s.messages));
    if !current {
        RECOUNT.with_borrow_mut(|r| r.insert(id.clone()));
        recount_soon(c);
    }
    current
}

fn keep_current_reads(before: (u64, u64), now: (u64, u64), messages: &mut [Message], loaded: &[Message]) -> bool {
    if before == now {
        return true;
    }
    for message in messages {
        if loaded
            .iter()
            .any(|m| m.chat_id == message.chat_id && m.ts == message.ts && m.thread_parent == message.thread_parent)
        {
            message.reads = None;
        }
    }
    false
}

/// The latest page of the open chat again, if its counters may be stale, for the counters only.
fn recount(c: Ctx) {
    let id = c.current.get_untracked();
    if !document_visible() || !RECOUNT.with_borrow_mut(|r| r.remove(&id)) {
        return;
    }
    spawn_local(async move {
        match history_with_reads(c, &id, Page::Latest).await {
            Ok(page) => {
                c.snap
                    .try_maybe_update(|s| (s.take_reads(&id, &page.messages, page.peer_seen), ()));
            }
            Err(e) => leptos::logging::warn!("read counters: {e}"),
        }
    });
}

/// Forgets which chats are up to date: pushes may have been missed while offline. Latest pages
/// asked for before are asked again ([`load_latest`]).
pub(super) fn forget_fresh(c: Ctx) {
    FRESH.with_borrow_mut(|f| f.clear());
    READ_REVISIONS.with_borrow_mut(|r| r.clear());
    super::thread_check::forget_all();
    super::threads::forget_loaded(c);
    CONNECTION.set(CONNECTION.get() + 1);
}

/// The number of the current connection: a reconnection changes it.
pub(super) fn connection_mark() -> u64 {
    CONNECTION.get()
}

thread_local! {
    /// Where the loaded history of each chat starts: the time of its oldest record, deleted
    /// messages and service records included. The next older page is asked for before it: after a
    /// run of deleted messages the oldest message shown would ask for the same page again.
    static CURSOR: std::cell::RefCell<std::collections::HashMap<ChatId, Timestamp>> = Default::default();
}

/// Whether the latest history page of chat `id` has been loaded over the current connection: only
/// then do older pages follow on from what is shown.
pub fn history_loaded(id: &ChatId) -> bool {
    FRESH.with_borrow(|f| f.contains(id))
}

/// Where the loaded history of chat `id` starts, if a page of it has been loaded.
pub(super) fn cursor(id: &ChatId) -> Option<Timestamp> {
    CURSOR.with_borrow(|c| c.get(id).copied())
}

/// Where the loaded history of chat `id` starts, if a page of it has been loaded: a message older
/// than that is not loaded, rather than gone.
pub fn history_start(id: &ChatId) -> Option<Timestamp> {
    cursor(id)
}

/// Whether a message of time `ts` belongs to the loaded history of chat `id`: one from before it, there
/// for the thread open under it (`dates::kept_parent`) or for a change that came to it, has a gap after
/// it that the feed would not tell of. A change of it notifies `Ctx::history_moved`.
pub fn in_history(id: &ChatId, ts: Timestamp) -> bool {
    cursor(id).is_none_or(|start| ts >= start)
}

/// Whether the feed of chat `id` shows a message of time `ts`: one of the loaded history ([`in_history`]) and, with a
/// stretch of it open, not one after its end `to` ([`super::stretch_of`]).
pub fn in_feed(id: &ChatId, ts: Timestamp, to: Option<Timestamp>) -> bool {
    to.is_none_or(|to| ts <= to) && in_history(id, ts)
}

pub(super) fn set_cursor(c: Ctx, id: &ChatId, ts: Option<Timestamp>) {
    let was = CURSOR.with_borrow_mut(|c| match ts {
        Some(ts) => c.insert(id.clone(), ts),
        None => c.remove(id),
    });
    // The page may bring nothing new, and yet the feed shows what it did not (`in_history`).
    if was != ts {
        c.history_moved.notify();
    }
}

/// Where the loaded part of message `m`'s chat starts: known for a feed message once a history
/// page has been loaded; thread replies come in pages of their own.
pub(super) fn loaded_from(m: &Message) -> Option<Timestamp> {
    m.thread_parent.is_none().then(|| cursor(&m.chat_id)).flatten()
}

/// The `before` of the next older history page of chat `id`: where its loaded history starts,
/// or the oldest message shown when no page has been loaded.
pub(super) fn older_page_before(s: &Snapshot, id: &ChatId, loaded: Option<Timestamp>) -> Option<Timestamp> {
    loaded.or_else(|| {
        s.messages
            .iter()
            .filter(|m| &m.chat_id == id && m.thread_parent.is_none())
            .map(|m| m.ts)
            .min()
    })
}

/// Where the history of a chat starts once `page`, asked for before `before` (`None` for the
/// latest page), has come: its oldest record, else its oldest message. `None` when the page has
/// nothing older than `before`, so there is nothing further back to ask for.
pub(super) fn page_start(before: Option<Timestamp>, page: &bridge::HistoryPage) -> Option<Timestamp> {
    let oldest = page.oldest.or_else(|| page.messages.iter().map(|m| m.ts).min())?;
    before.is_none_or(|b| oldest < b).then_some(oldest)
}

/// Adds a page of chat `id` asked for before `before`: its messages join the feed, the chat's
/// history now starts at the page's oldest record, and ends there when the page is the last one.
fn add_older_page(c: Ctx, id: &ChatId, before: Timestamp, page: bridge::HistoryPage) {
    let start = page_start(Some(before), &page);
    if start.is_some() {
        set_cursor(c, id, start);
    }
    if !page.more || start.is_none() {
        c.exhausted.update(|e| {
            e.insert(id.clone());
        });
    }
    super::messages::confirm_found(c, &DraftKey::Chat(id.clone()), &page.sent);
    // By what is there before the page too: it may reach back past messages never shown.
    settle_held(c, id);
    add_page(c, page.users, page.messages);
    count_deleted(c, id, &page.deleted);
    settle_held(c, id);
    drop_phantom_unread(c, id);
}

/// The unread messages of chat `id` deleted while Mostik was offline, `records` of a page, leave its count.
pub(super) fn count_deleted(c: Ctx, id: &ChatId, records: &[(u64, Timestamp)]) {
    c.snap
        .try_maybe_update(|s| (super::snapshot::note_deleted_records(s, id, records), ()));
    leave_out_deleted(c, id);
}

/// The unread messages of chat `id` known to be deleted leave its count. Not with a stretch of older messages
/// open or the chat kept unread by the user: as the stretch joins the latest messages, or an older page comes.
pub(super) fn leave_out_deleted(c: Ctx, id: &ChatId) {
    if super::dates::detached(c, id) || kept_unread(c, id) {
        return;
    }
    let deleted = super::snapshot::deleted_of(id);
    c.snap.try_maybe_update(|s| {
        let count = |s: &Snapshot| s.chat(id).map(|ch| (ch.unread, ch.mentions()));
        let seen = s.chat(id).and_then(|ch| ch.seen_seq);
        let before = count(s);
        if deleted.iter().any(|n| seen.is_some_and(|seen| *n > seen)) {
            super::snapshot::recount_chat(s, id, &deleted);
        }
        (count(s) != before, ())
    });
}

/// The latest messages deleted this session ([`Ctx::deleted`]).
type Deleted = std::collections::VecDeque<(ChatId, Timestamp)>;

/// Whether message `m` of a page was deleted while the page was on its way.
pub(super) fn is_deleted(deleted: &Deleted, m: &Message) -> bool {
    deleted.iter().any(|(chat, ts)| *chat == m.chat_id && *ts == m.ts)
}

/// Adds the messages of a history page that are not there yet, and the people it names. Not those of
/// a chat the user has left meanwhile.
pub(super) fn add_page(c: Ctx, users: Vec<User>, mut messages: Vec<Message>) {
    super::thread_faces::pages_came(&messages);
    c.snap.with_untracked(|s| messages.retain(|m| !departed(s, &m.chat_id)));
    c.deleted.with_untracked(|deleted| {
        c.snap
            .try_maybe_update(|s| (merge_older(s, users, messages, deleted), ()))
    });
}

fn merge_older(s: &mut Snapshot, users: Vec<User>, messages: Vec<Message>, deleted: &Deleted) -> bool {
    let mut changed = s.learn_users(users);
    let Some(chat) = messages.first().map(|m| m.chat_id.clone()) else {
        return changed;
    };
    // One pass over all that is loaded, which may be a lot, not one for each message of the page.
    let mut there: std::collections::HashSet<Timestamp> =
        s.messages.iter().filter(|m| m.chat_id == chat).map(|m| m.ts).collect();
    for m in messages {
        let known = match m.chat_id == chat {
            true => !there.insert(m.ts),
            false => s.messages.iter().any(|x| x.chat_id == m.chat_id && x.ts == m.ts),
        };
        if !known && !is_deleted(deleted, &m) {
            s.messages.push(m);
            changed = true;
        }
    }
    changed
}

/// Makes the chat current (recording it in the navigation history if `record`), in place of a page
/// of the Home view. Returns `true` if the chat history needs to be loaded from the server.
fn select_chat(c: Ctx, id: ChatId, record: bool) -> bool {
    if c.view.get_untracked().is_home_page() {
        c.view.set(crate::app::ViewMode::Home);
    }
    switch_to(c, id.clone(), record);
    // Another chat opened: back in this one, it is read at its bottom, as any chat opened.
    HELD.with_borrow_mut(|h| _ = h.take_if(|held| held.chat != id));
    // Read once its messages are on screen ([`front_changed`]), not here: a profile over the whole
    // column may hide them still. Telemost hears of it then, even with nothing counted unread.
    READ_LATER.with_borrow_mut(|r| *r = Some(id.clone()));
    let load = c.live && !history_loaded(&id);
    OPENING.set(load.then(|| id.clone()));
    if c.live && !load {
        // What `load_latest` would do after loading.
        recount_soon(c);
    }
    load
}

/// Makes chat `id` current, recording it in the navigation history if `record`. What the chat
/// left shows (its thread, a profile, the search) is kept for coming back to it, and chat `id`
/// shows what it was left with, as in Slack.
pub(super) fn switch_to(c: Ctx, id: ChatId, record: bool) {
    // Where the lists of the chat left are, taken while they are on screen.
    if c.current.with_untracked(|cur| *cur != id) {
        super::nav::measure();
        // A reply jumped to in a thread of it and not there yet is not waited for.
        super::threads::drop_jump();
    }
    // A jump on its way to another chat is dropped by going here (`end_jump` below).
    if JUMP_TO.with_borrow(|j| j.as_ref().is_some_and(|(j, _)| *j != id)) {
        JUMP_TO.with_borrow_mut(|j| *j = None);
    }
    // The chat opens at its latest messages, as in Slack, whatever date it was jumped to: the date
    // closes, and a thread opened from it.
    super::dates::end_jump(c);
    // Coming back to a chat the user marked unread.
    release_unread(c, &id);
    // A highlight left in the chat the user goes from would keep the next chat's list off its
    // bottom.
    if c.highlight.with_untracked(Option::is_some) {
        c.highlight.set(None);
    }
    c.chat_tab.set(ChatTab::Messages);
    let prev = c.current.get_untracked();
    if record && !prev.0.is_empty() && prev != id {
        c.nav_back.update(|b| {
            b.push(prev.clone());
            if b.len() > 50 {
                b.remove(0);
            }
        });
        c.nav_forward.set(vec![]);
    }
    c.recent.update(|r| {
        r.retain(|x| x != &id);
        r.insert(0, id.clone());
        r.truncate(20);
    });
    // An opened chat is back in the sidebar.
    if c.hidden.with_untracked(|h| h.contains_key(&id)) {
        c.hidden.update(|h| {
            h.remove(&id);
        });
    }
    let back = (prev != id).then(|| super::nav::switch(c, &prev, &id));
    c.current.set(id.clone());
    if prev != id {
        keep_latest(c, &prev);
    }
    c.editing.set(None);
    if let Some(panes) = back {
        let thread = crate::app::Pane::thread(&panes);
        c.panes_under.set(panes.len());
        c.panes.set(panes);
        if let Some(parent) = thread {
            super::threads::restore_thread(c, id, parent);
        }
    }
}

/// How many of its latest messages a chat left keeps loaded, and how many before what the user comes back to
/// in it.
const LEFT_LOADED: usize = 300;
const LEFT_BEFORE: usize = 50;

/// Chat `id`, just left, keeps its latest messages, from the place it opens at again: where the user left it,
/// or its first unread message. Opening a chat builds every message loaded, so one scrolled far up once would
/// open slowly from then on. The older pages load again as the user scrolls up.
fn keep_latest(c: Ctx, id: &ChatId) {
    if !history_loaded(id) || super::dates::detached(c, id) {
        return;
    }
    let Some(loaded_from) = cursor(id) else { return };
    let start = c.snap.with_untracked(|s| {
        let ch = s.chat(id)?;
        let feed = || {
            let feed = s
                .messages
                .iter()
                .filter(|m| &m.chat_id == id && m.thread_parent.is_none());
            feed.filter(|m| m.ts >= loaded_from)
        };
        let mut times: Vec<_> = feed().map(|m| m.ts).collect();
        times.sort_unstable();
        let mut at = times.len().checked_sub(LEFT_LOADED)?;
        let mut back_to = |ts: Timestamp| at = at.min(times.partition_point(|t| *t < ts).saturating_sub(LEFT_BEFORE));
        if let Some((ts, _)) = super::nav::feed_spot(id) {
            back_to(ts);
        }
        if ch.unread > 0 {
            // Not known where the unread ones start: all stay.
            back_to(first_unread(s, ch, ch.unread, feed())?);
        }
        (at > 0).then(|| times[at])
    });
    let Some(start) = start else { return };
    // An older page on its way goes on from what is dropped.
    stop_older(c, id);
    super::dates::drop_left(c, id, start);
    set_cursor(c, id, Some(start));
    c.exhausted.update(|e| {
        e.remove(id);
    });
}

/// A load of a chat's latest page on its way: its number, the connection it was asked over, and
/// the end that everyone waiting for the page waits for.
struct LatestLoad {
    number: u64,
    connection: u64,
    done: std::rc::Rc<Done>,
}

/// The end of a load that several callers wait for.
#[derive(Default)]
pub(super) struct Done {
    over: std::cell::Cell<bool>,
    wakers: std::cell::RefCell<Vec<std::task::Waker>>,
}

impl Done {
    pub(super) fn finish(&self) {
        self.over.set(true);
        for w in self.wakers.take() {
            w.wake();
        }
    }

    pub(super) async fn wait(&self) {
        std::future::poll_fn(|cx| {
            if self.over.get() {
                std::task::Poll::Ready(())
            } else {
                self.wakers.borrow_mut().push(cx.waker().clone());
                std::task::Poll::Pending
            }
        })
        .await
    }
}

thread_local! {
    /// The load of each chat's latest page on its way ([`load_latest`]).
    static LATEST_LOADS: std::cell::RefCell<std::collections::HashMap<ChatId, LatestLoad>> = Default::default();
    static LATEST_LOAD: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    /// The connection: a reconnection makes loads asked before it stale.
    static CONNECTION: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// The latest history page of the chat instead of whatever was loaded. One load per chat at a
/// time: a call while one is on its way waits for it, so two answers never replace the history
/// one after the other (the later would drop a date opened from the earlier). After a
/// reconnection the page is asked for again, and those waiting wait for that one. Returns once the
/// page is in, or has failed.
pub(super) async fn load_latest(c: Ctx, id: &ChatId) {
    let connection = CONNECTION.get();
    let joined = LATEST_LOADS.with_borrow_mut(|l| {
        let load = l.get_mut(id)?;
        if load.connection == connection {
            return Some((load.done.clone(), None));
        }
        // Asked before the reconnection: asked again, for the same callers.
        let number = LATEST_LOAD.get() + 1;
        LATEST_LOAD.set(number);
        (load.number, load.connection) = (number, connection);
        Some((load.done.clone(), Some(number)))
    });
    let (done, mut number) = match joined {
        Some((done, None)) => return done.wait().await,
        Some((done, Some(number))) => (done, number),
        None => {
            let number = LATEST_LOAD.get() + 1;
            LATEST_LOAD.set(number);
            let done = std::rc::Rc::new(Done::default());
            LATEST_LOADS.with_borrow_mut(|l| {
                l.insert(
                    id.clone(),
                    LatestLoad {
                        number,
                        connection,
                        done: done.clone(),
                    },
                )
            });
            (done, number)
        }
    };
    loop {
        let read_on_open = c.settings.with_untracked(|s| s.mark_read_on_open);
        let had = feed_now(c, id);
        let mark = reactions_mark();
        let revision = read_revision(id);
        let mut page = bridge::history(&id.0, Page::Latest, None, None, false).await;
        if let Ok(page) = &mut page {
            keep_changes(&mut page.messages, mark);
        }
        let answer = LATEST_LOADS.with_borrow_mut(|l| match l.get_mut(id) {
            Some(load) if load.number == number => {
                if load.connection == CONNECTION.get() {
                    l.remove(id);
                    return Answer::Counts;
                }
                // Asked before a reconnection, and not again since: pushes may have been missed
                // meanwhile, so it is asked again, for the same callers.
                let again = LATEST_LOAD.get() + 1;
                LATEST_LOAD.set(again);
                (load.number, load.connection) = (again, CONNECTION.get());
                Answer::AskAgain(again)
            }
            // Asked again after a reconnection meanwhile: that answer counts.
            _ => Answer::Dropped,
        });
        match answer {
            Answer::Counts => {
                apply_latest(c, id, page, &had, mark, read_on_open, revision);
                return done.finish();
            }
            Answer::AskAgain(again) => number = again,
            Answer::Dropped => return done.wait().await,
        }
    }
}

/// What becomes of an answer to [`load_latest`].
enum Answer {
    Counts,
    AskAgain(u64),
    Dropped,
}

/// The feed messages of chat `id` now, by time: what a page asked for now is merged with.
fn feed_now(c: Ctx, id: &ChatId) -> std::collections::HashMap<Timestamp, Message> {
    c.snap.with_untracked(|s| {
        s.messages
            .iter()
            .filter(|m| &m.chat_id == id && m.thread_parent.is_none())
            .map(|m| (m.ts, m.clone()))
            .collect()
    })
}

/// A message's reactions as a push set them.
pub(super) type Reactions = (ChatId, Timestamp, Vec<Reaction>);

/// The number of the last reaction update, and the latest updates with their numbers.
type Reacted = (u64, std::collections::VecDeque<(u64, Reactions)>);

thread_local! {
    /// Reaction updates as they came, numbered, loaded messages or not, for [`apply::merge_page`]: a
    /// message that came by push without reactions has those of the last one, even none, rather
    /// than the page's.
    static REACTED: std::cell::RefCell<Reacted> = Default::default();
}

/// How many reaction updates [`REACTED`] keeps: those during one page request.
const REACTED_KEPT: usize = 200;

/// A push set the reactions of message `ts` of chat `chat` to `reactions`.
pub(super) fn note_reactions(chat: &ChatId, ts: Timestamp, reactions: &[Reaction]) {
    REACTED.with_borrow_mut(|(n, list)| {
        *n += 1;
        if list.len() >= REACTED_KEPT {
            list.pop_front();
        }
        list.push_back((*n, (chat.clone(), ts, reactions.to_vec())));
    });
}

/// The number of the last reaction update: taken when a page is asked for.
pub(super) fn reactions_mark() -> u64 {
    REACTED.with_borrow(|(n, _)| *n)
}

/// The reactions pushes set after `mark`, the latest last.
pub(super) fn reacted_since(mark: u64) -> Vec<Reactions> {
    REACTED.with_borrow(|(_, list)| list.iter().filter(|(n, _)| *n > mark).map(|(_, r)| r.clone()).collect())
}

thread_local! {
    /// Messages pushed as changed (edited, marked important or not), with the number of the last reaction
    /// update before each: one not loaded shows as it is now once its page comes.
    static CHANGED: std::cell::RefCell<std::collections::VecDeque<(u64, Message)>> = Default::default();
}

/// A push changed message `m`, loaded or not.
pub(super) fn note_change(m: &Message) {
    let n = REACTED.with_borrow_mut(|(n, _)| {
        *n += 1;
        *n
    });
    CHANGED.with_borrow_mut(|list| {
        if list.len() >= REACTED_KEPT {
            list.pop_front();
        }
        list.push_back((n, m.clone()));
    });
}

/// `page` may be from before the changes and reactions pushed since `mark`, when it was asked for: its
/// messages get them.
pub(super) fn keep_changes(page: &mut [Message], mark: u64) {
    fn find<'a>(page: &'a mut [Message], chat: &ChatId, ts: Timestamp) -> Option<&'a mut Message> {
        page.iter_mut().find(|m| m.chat_id == *chat && m.ts == ts)
    }
    CHANGED.with_borrow(|list| {
        for (_, new) in list.iter().filter(|(n, _)| *n > mark) {
            if let Some(m) = find(page, &new.chat_id, new.ts) {
                // Its thread and readers may have grown since the push: those of the page then.
                let (thread, reads) = (m.thread.clone(), m.reads.clone());
                apply::merge_pushed(m, new);
                let last = |t: &Option<ThreadSummary>| t.as_ref().map(|t| t.last_reply_ts);
                if last(&thread) > last(&m.thread) {
                    m.thread = thread;
                }
                m.reads = reads;
            }
        }
    });
    for (chat, ts, reactions) in reacted_since(mark) {
        if let Some(m) = find(page, &chat, ts) {
            m.reactions = reactions;
        }
    }
}

/// The numbered feed messages loaded `before` a page that the feed after it, `feed`, no longer has
/// though they are within the page, from its oldest record (`from`) on: they were deleted. Older
/// ones are only out of the page.
fn vanished<'a>(before: &'a [Message], feed: &[Message], from: Option<Timestamp>) -> Vec<&'a Message> {
    let Some(from) = from else {
        return vec![];
    };
    before
        .iter()
        .filter(|m| m.seq_no > 0 && m.ts >= from && !feed.iter().any(|f| f.ts == m.ts))
        .collect()
}

/// What a latest page says of the parent of a thread open.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ParentFate {
    Stays,
    Deleted,
    /// It was there when the page was asked for and is newer than all the page has: asked for alone.
    Unsure,
}

/// What becomes of `parent`, the parent of a thread open, with the latest page that has the messages
/// from `from` on (0 when it is the whole history), its newest record `newest`, and made `feed`.
/// `had` is what the feed had when the page was asked for.
fn parent_fate(
    parent: &Message,
    feed: &[Message],
    had: &std::collections::HashMap<Timestamp, Message>,
    from: Option<Timestamp>,
    newest: Option<Timestamp>,
) -> ParentFate {
    let covered = parent.seq_no > 0 && had.contains_key(&parent.ts) && from.is_some_and(|from| parent.ts >= from);
    if !covered || feed.iter().any(|m| m.ts == parent.ts) {
        ParentFate::Stays
    } else if newest.is_some_and(|n| parent.ts <= n) {
        ParentFate::Deleted
    } else {
        ParentFate::Unsure
    }
}

/// How many messages [`PLACED`] keeps, but for the last.
const PLACED_KEPT: usize = 20;

thread_local! {
    /// Messages put into the feed from the followed-thread list, not by a push: what is known of their
    /// threads is whole, unlike what a push says ([`with_placed`]). As they were put there.
    static PLACED: std::cell::RefCell<Vec<Message>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Message `m` is put into the feed from the followed-thread list.
pub(super) fn placed(m: &Message) {
    PLACED.with_borrow_mut(|p| {
        // Of chats whose page did not come: the last few are enough.
        p.drain(..p.len().saturating_sub(PLACED_KEPT));
        p.push(m.clone());
    });
}

/// `had`, the messages of chat `id` when its page was asked for, with those of `now` put there since from the
/// followed-thread list; `None` when there are none.
fn with_placed(
    id: &ChatId,
    had: &std::collections::HashMap<Timestamp, Message>,
    now: &[Message],
) -> Option<std::collections::HashMap<Timestamp, Message>> {
    let placed: Vec<_> = PLACED.with_borrow_mut(|p| p.extract_if(.., |m| m.chat_id == *id).collect());
    let mut since = placed
        .into_iter()
        .filter(|m| !had.contains_key(&m.ts) && now.iter().any(|n| n.ts == m.ts))
        .peekable();
    since.peek()?;
    let mut had = had.clone();
    had.extend(since.map(|m| (m.ts, m)));
    Some(had)
}

/// Puts the latest page of chat `id` in place of its loaded history; `had` is what the feed had
/// when the page was asked for.
fn apply_latest(
    c: Ctx,
    id: &ChatId,
    page: Result<bridge::HistoryPage, String>,
    had: &std::collections::HashMap<Timestamp, Message>,
    mark: u64,
    read_on_open: bool,
    revision: (u64, u64),
) {
    // The user has left the chat while the page was on its way.
    if c.snap.with_untracked(|s| departed(s, id)) {
        return;
    }
    // Opened by the user, for this page alone: one after a reconnection may miss what they have not seen.
    let opening = OPENING.with_borrow_mut(|o| o.take_if(|of| of == id).is_some());
    match page {
        Ok(mut page) => {
            if protect_reads(c, id, revision, &mut page) {
                RECOUNT.with_borrow_mut(|r| r.remove(id));
            }
            super::call_activity::observe_latest(c, id, &page.messages);
            super::messages::confirm_found(c, &DraftKey::Chat(id.clone()), &page.sent);
            let full = !page.more;
            FRESH.with_borrow_mut(|f| f.insert(id.clone()));
            RENEWED.with_borrow_mut(|r| r.insert(id.clone()));
            let from = page_start(None, &page);
            set_cursor(c, id, from);
            let deleted = c.deleted.get_untracked();
            // The parent of a thread open or left open in the chat stays, even older than the
            // page: the thread would show nothing. One deleted goes with its thread.
            let kept = super::dates::kept_parent(c, id);
            let newest = page.newest.or_else(|| page.messages.iter().map(|m| m.ts).max());
            let mut lost = None;
            let mut unsure = None;
            // Further up in it (after a reconnection), or in a date open in it, the user has what came
            // since still to read; the list goes back to where they are (see `MessageList`).
            let at_end = super::nav::feed_at_end(id) && !super::dates::detached(c, id);
            // After a reconnection the page may have unread messages further up than the bottom the feed goes
            // to, or not reach back to the first of them: they were never in view, and are not read till they
            // are. A chat just opened is read at its bottom, as before.
            let seen = c.snap.with_untracked(|s| s.chat(id).and_then(|ch| ch.seen_seq));
            // Those not counted yet too: the page is newer than the count.
            let there = page.messages.iter().filter(|m| !is_deleted(&deleted, m));
            let first = c
                .snap
                .with_untracked(|s| s.chat(id).and_then(|ch| first_unread(s, ch, ch.unread.max(1), there)))
                .filter(|_| !opening);
            // A page of deleted records alone has no message to read up to: the read waits for one shown. Nor
            // does it say how far back it reaches: the first older page with messages does.
            let numbered = page.messages.iter().any(|m| m.thread_parent.is_none() && m.seq_no > 0);
            let gap = !full && !opening && (!numbered || misses_unread(seen, &page.messages));
            let holds = gap || first.is_some();
            let current = c.current.with_untracked(|cur| cur == id);
            // Further up in the feed, past the first of them, the user reads on from there.
            let spot = super::nav::feed_spot(id);
            let past = matches!((spot, first), (Some((at, _)), Some(first)) if first <= at);
            HELD.with_borrow_mut(|h| {
                if holds && current {
                    let seen_before = h.as_ref().is_none_or(|h| h.chat != *id || h.line_seen);
                    *h = Some(Held {
                        chat: id.clone(),
                        apart: numbered,
                        line_seen: !gap && past && seen_before,
                    });
                } else {
                    h.take_if(|held| held.chat == *id);
                }
            });
            let read = read_on_open && at_end && reading(c, id) && !holds && numbered;
            if read {
                super::unread::keep(c, (id.clone(), None));
            }
            super::thread_faces::pages_came(&page.messages);
            c.snap.update(|s| {
                s.learn_users(page.users);
                if let Some(ch) = s.chats.iter_mut().find(|ch| &ch.id == id) {
                    ch.peer_seen_ts = ch.peer_seen_ts.max(page.peer_seen);
                }
                // History never has a ringing call: it stays, or "Join" would go.
                let old: Vec<Message> = s
                    .messages
                    .extract_if(.., |m| &m.chat_id == id && m.thread_parent.is_none() && !m.is_ringing())
                    .collect();
                let mut parent = kept.and_then(|ts| old.iter().find(|m| m.ts == ts).cloned());
                let before = old
                    .iter()
                    .filter(|m| from.is_some_and(|from| m.ts >= from))
                    .cloned()
                    .collect::<Vec<_>>();
                let had_all = with_placed(id, had, &old);
                let feed = apply::merge_page(
                    page.messages,
                    page.newest,
                    old,
                    had_all.as_ref().unwrap_or(had),
                    &deleted,
                    &reacted_since(mark),
                );
                // Deleted while no push could tell (offline): the page has them no more. Each
                // leaves the counts once, even where they cannot be counted afresh below.
                let gone = vanished(&before, &feed, from);
                for m in &gone {
                    super::snapshot::deleted_unseen(s, m);
                }
                super::snapshot::note_deleted_records(s, id, &page.deleted);
                if let Some(p) = &parent {
                    match parent_fate(p, &feed, had, if full { Some(0) } else { from }, newest) {
                        ParentFate::Stays => {}
                        ParentFate::Deleted => lost = parent.take().map(|p| p.ts),
                        ParentFate::Unsure => unsure = Some(p.ts),
                    }
                }
                s.messages.extend(with_parent(feed, parent));
                // The latest messages are in, without those deleted meanwhile: the chat in front
                // is read up to them, another updates its unread messages and mentions.
                if read {
                    s.read_chat(id);
                } else {
                    super::snapshot::recount_chat(s, id, &super::snapshot::deleted_of(id));
                }
            });
            if let Some(parent) = lost {
                super::snapshot::remove(c, id, parent, None);
            }
            if let Some(parent) = unsure {
                let id = id.clone();
                let asked = standing(&id);
                spawn_local(async move {
                    let answer = ask_message(c, &id, parent).await;
                    if confirms_deletion(&id, asked, &answer) {
                        super::snapshot::remove(c, &id, parent, None);
                    }
                });
            }
            c.exhausted.update(|e| {
                if full {
                    e.insert(id.clone());
                } else {
                    e.remove(id);
                }
            });
            // A date jumped to is gone with the rest of the history: the list goes back to the message
            // the user had at its top, as to a place left, not to the latest ones (see `MessageList`).
            super::dates::forget_stretch(c, id);
            drop_phantom_unread(c, id);
            // Only what is in front of the user is read: not a chat in a hidden or unfocused
            // window after a reconnection, nor one the user marked unread. The window gets it read
            // when it comes back in front ([`read_end`]).
            // A read waiting for this page (the chat just selected) waits on if it was not read now: further
            // up, the chat is read only as the user gets to its bottom (see `read_end`), even with what came
            // meanwhile seen and so not counted unread.
            let later = read_on_open && !read && c.current.with_untracked(|cur| cur == id);
            READ_LATER.with_borrow_mut(|r| {
                if later {
                    *r = Some(id.clone());
                } else if r.as_ref() == Some(id) {
                    *r = None;
                }
            });
            if read {
                mark_read(c, id.clone());
            }
            if holds && current {
                c.line_awaited.notify();
            }
        }
        Err(e) => failed(c, tr().err_history, e),
    }
}

/// A feed of a chat with `parent`, the parent of the thread open in it, which the feed had before:
/// a latest page may not reach back to it.
fn with_parent(mut feed: Vec<Message>, parent: Option<Message>) -> Vec<Message> {
    if let Some(parent) = parent.filter(|p| !feed.iter().any(|m| m.ts == p.ts)) {
        feed.push(parent);
    }
    feed
}

/// "Back" / "Forward" through opened chats, like the arrows in Slack's top bar.
pub fn navigate(c: Ctx, back: bool) {
    let (from, to) = if back {
        (c.nav_back, c.nav_forward)
    } else {
        (c.nav_forward, c.nav_back)
    };
    let Some(id) = from.try_update(Vec::pop).flatten() else {
        return;
    };
    let cur = c.current.get_untracked();
    if !cur.0.is_empty() {
        to.update(|v| v.push(cur));
    }
    if select_chat(c, id.clone(), false) {
        spawn_local(async move { load_latest(c, &id).await });
    }
}

/// Opens the chat and scrolls to message `ts` (a thread reply opens in the thread panel),
/// highlighting it. A message the feed does not have opens with a page of history from it on, as
/// a date jumped to does.
pub fn jump_to_message(c: Ctx, chat: ChatId, ts: Timestamp, thread_parent: Option<Timestamp>) {
    jump_or(c, chat, ts, thread_parent, || {});
}

/// [`jump_to_message`], calling `missing` when the chat has no message `ts`: the feed, or the
/// thread of `thread_parent` (it is gone, or is a reply in a thread not named). The chat is open
/// then, at its latest messages, or the thread.
pub(super) fn jump_or(
    c: Ctx,
    chat: ChatId,
    ts: Timestamp,
    thread_parent: Option<Timestamp>,
    missing: impl Fn() + Clone + 'static,
) {
    // A reply is reached through its thread's parent.
    let target = thread_parent.unwrap_or(ts);
    super::threads::drop_jump();
    // Another message, in this chat too: what was on its way to the user is for nobody any more.
    super::calls::moved_on();
    // On its way, it takes the place of where the user left the chat: that is not gone back to.
    let jump = jump_begins(&chat);
    let same = c.current.get_untracked() == chat;
    // A date left open in another chat closes (a safeguard: a thread from "Threads" closes it
    // too): the jump here would take its place, and its stretch would stay glued to the latest
    // messages of its chat.
    if c.detached
        .with_untracked(|d| d.as_ref().is_some_and(|d| d.chat != chat))
    {
        super::dates::end_jump(c);
    }
    let load = if same {
        if c.view.get_untracked().is_home_page() {
            c.view.set(crate::app::ViewMode::Home);
        }
        // The message is shown in the list: the "Files" and "Pinned" tabs give way to it.
        if c.chat_tab.get_untracked() != ChatTab::Messages {
            c.chat_tab.set(ChatTab::Messages);
        }
        // One of the latest messages, below the date open: the date gives way to them.
        if there(c, &chat, target, thread_parent.is_some()) && super::dates::hides(c, &chat, target) {
            super::dates::end_jump(c);
        }
        false
    } else {
        select_chat(c, chat.clone(), true)
    };
    let shown = chat.clone();
    let not_there = missing.clone();
    let show = move || {
        let Some(parent) = thread_parent else {
            // Over once the list has scrolled there ([`jump_placed`]): till then it may be at the bottom
            // it has opened at, which the user is not to see.
            PLACING.set(jump);
            if c.pane_full.get_untracked() {
                // A pane over the whole chat (a narrow window) would hide the message.
                super::nav::close_all(c);
            }
            return point_at(c, shown, ts, None);
        };
        jump_over(c, jump);
        // The reply jumped to, not where the thread was left.
        super::nav::forget_thread_spot(&shown, parent);
        open_thread_at(
            c,
            parent,
            ts,
            move || {
                let thread = (shown.clone(), parent);
                point_at(c, shown, ts, Some(thread));
            },
            not_there,
        );
    };
    // The bar over the list looks again: nothing was seen while the jump was on its way.
    let given_up = move || jump_over(c, jump);
    // A message already there needs no request: offline it would only fail.
    if !load && (!c.live || there(c, &chat, target, thread_parent.is_some())) {
        super::dates::drop_jump(c);
        return show();
    }
    // A later jump, to a date or a message, or leaving the chat drops this one.
    let token = super::dates::begin(c);
    spawn_local(async move {
        // A chat opened anew shows its latest history, as from the sidebar.
        if load {
            load_latest(c, &chat).await;
            if !super::dates::going(token) || c.current.get_untracked() != chat {
                return given_up();
            }
            if there(c, &chat, target, thread_parent.is_some()) {
                return show();
            }
            // It failed, and would again.
            if !history_loaded(&chat) {
                return given_up();
            }
        }
        match super::dates::open_message(c, &chat, target, token).await {
            Some(true) => show(),
            Some(false) => {
                given_up();
                missing();
            }
            None => given_up(),
        }
    });
}

/// Highlights message `ts` of chat `chat`, jumped to and there to be shown: in `thread`, or in the
/// feed. The list it is in scrolls to it.
fn point_at(c: Ctx, chat: ChatId, ts: Timestamp, thread: Option<Thread>) {
    JUMP.with_borrow_mut(|(n, in_thread)| {
        *n += 1;
        *in_thread = thread;
    });
    c.highlight.set(Some((chat, ts)));
}

thread_local! {
    /// The jumps to a message made, by number, and whether the last one shows its message in the
    /// thread pane (a reply, or the parent of the thread opened for it) rather than in the feed.
    static JUMP: std::cell::RefCell<(u64, Option<Thread>)> = const { std::cell::RefCell::new((0, None)) };
    /// The chat a jump to a message is on its way to, with the number of that jump: where the user left it
    /// waits.
    static JUMP_TO: std::cell::RefCell<Option<(ChatId, u64)>> = const { std::cell::RefCell::new(None) };
    /// The jumps to a message asked for: the end of one dropped meanwhile is not that of the next.
    static JUMPS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    /// The jump whose message the feed is to scroll to.
    static PLACING: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// A jump to a message of chat `chat` is on its way: returns its number, for its end to be told from that of
/// another one ([`jump_over`]).
fn jump_begins(chat: &ChatId) -> u64 {
    let jump = JUMPS.get() + 1;
    JUMPS.set(jump);
    JUMP_TO.with_borrow_mut(|j| *j = Some((chat.clone(), jump)));
    jump
}

/// Jump `jump` to a message is over, shown or given up: if it is still the one on its way, nothing waits for
/// it any more, and the bar over the list looks again (nothing was seen while it was on its way).
fn jump_over(c: Ctx, jump: u64) {
    JUMP_TO.with_borrow_mut(|j| {
        if j.as_ref().is_some_and(|(_, n)| *n == jump) {
            *j = None;
        }
    });
    c.line_awaited.notify();
}

/// The feed has scrolled to the message highlighted last, or is not to any more.
pub fn jump_placed(c: Ctx) {
    jump_over(c, PLACING.get());
}

/// A message is sent to the feed of chat `id`: a jump to a message on its way there is dropped (see
/// `dates::to_recent_for`), and nothing waits for it any more.
pub(super) fn drop_jump_to(c: Ctx, id: &ChatId) {
    if jump_pending(id) {
        JUMP_TO.with_borrow_mut(|j| *j = None);
        c.line_awaited.notify();
    }
}

/// The number of the last jump to a message ([`jump_to_message`]) and whether its message shows in
/// the thread pane: the highlight scrolls there, and goes with that jump only.
pub fn last_jump() -> (u64, bool) {
    JUMP.with_borrow(|(n, thread)| (*n, thread.is_some()))
}

/// The thread the last jump to a message opened for it (its chat and parent), if any: it is placed
/// at that message, not where it was left.
pub fn jump_thread() -> Option<Thread> {
    JUMP.with_borrow(|(_, thread)| thread.clone())
}

/// Whether a jump to a message of chat `id` is on its way: it takes the place of where the user left
/// the chat.
pub fn jump_pending(id: &ChatId) -> bool {
    JUMP_TO.with_borrow(|j| j.as_ref().is_some_and(|(chat, _)| chat == id))
}

/// Whether a latest page has taken the place of the history of chat `id` since this was last asked.
pub fn take_renewed(id: &ChatId) -> bool {
    RENEWED.with_borrow_mut(|r| r.remove(id))
}

/// Back in chat `id` at its message `ts`, `offset` below the top of the feed, which the history
/// loaded again no longer reaches (the latest page came again, without the older pages): the
/// history opens there with a page from it on, as for a date. Gone meanwhile, the feed stays at
/// its bottom.
pub fn resume_feed(c: Ctx, id: ChatId, ts: Timestamp, offset: f64) {
    // A jump on its way goes first: this would drop it.
    if jump_pending(&id) {
        return;
    }
    let token = super::dates::begin(c);
    RESUMING.set(Some(token));
    spawn_local(async move {
        // Deleted meanwhile, the next message the page has.
        let at = super::dates::open_near(c, &id, ts, token).await;
        if RESUMING.get() == Some(token) {
            RESUMING.set(None);
        }
        match at {
            Ok(Some(at)) => c.place.set(Some((id, ListPlace::At(at, offset)))),
            Ok(None) if super::dates::going(token) && c.current.with_untracked(|cur| *cur == id) => {
                c.place.set(Some((id, ListPlace::Bottom)));
            }
            // Failed: the place stays, to be asked for again as the user comes back to the chat. The
            // bottom would be read with all that is unread between.
            _ => {}
        }
    });
}

thread_local! {
    /// The page asked for by [`resume_feed`], by the token of its jump.
    static RESUMING: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

/// The user scrolls the feed before the page of the place left came: that place is not gone to.
pub fn drop_resume(c: Ctx) {
    if let Some(token) = RESUMING.take()
        && super::dates::going(token)
    {
        super::dates::drop_jump(c);
    }
}

/// Whether message `ts` of chat `chat` is there to be jumped to: shown in the feed, or, for a jump to
/// a reply of its thread (`for_thread`), loaded at all.
fn there(c: Ctx, chat: &ChatId, ts: Timestamp, for_thread: bool) -> bool {
    if !for_thread && !in_history(chat, ts) {
        return false;
    }
    c.snap.with_untracked(|s| {
        s.messages
            .iter()
            .any(|m| &m.chat_id == chat && m.ts == ts && m.thread_parent.is_none())
    })
}

thread_local! {
    /// The open chat that Telemost is to hear is read once it is in front ([`read_feed`]), even
    /// with no unread messages counted: one just selected, or whose latest page came while it was
    /// out of sight.
    static READ_LATER: std::cell::RefCell<Option<ChatId>> = const { std::cell::RefCell::new(None) };
    /// The chat the user has just opened, till its latest page comes or fails: read at its bottom with all
    /// that is unread further up. Not a read that only waits ([`READ_LATER`]).
    static OPENING: std::cell::RefCell<Option<ChatId>> = const { std::cell::RefCell::new(None) };
    /// The chat not to be read at its bottom for now.
    static HELD: std::cell::RefCell<Option<Held>> = const { std::cell::RefCell::new(None) };
}

/// The open chat whose latest page, after a reconnection, brought unread messages the user has not had in
/// view, or did not reach back to the first of them: it is not read at its bottom till the feed reaches back
/// there and the user has had the line "New" before it in view (see [`held`]).
struct Held {
    chat: ChatId,
    /// Whether unread messages are known to be there or missing: not yet with a page of deleted records alone.
    apart: bool,
    /// The user has had the line "New" in view.
    line_seen: bool,
}

/// Whether a feed with messages `messages` misses some of what came after the last message read, number
/// `seen`: its oldest numbered message is further on than the next one.
fn misses_unread<'a>(seen: Option<u64>, messages: impl IntoIterator<Item = &'a Message>) -> bool {
    let oldest = messages
        .into_iter()
        .filter(|m| m.thread_parent.is_none() && m.seq_no > 0)
        .map(|m| m.seq_no)
        .min();
    matches!((seen, oldest), (Some(seen), Some(oldest)) if oldest > seen.saturating_add(1))
}

/// Whether chat `id` is not to be read at its bottom: since a reconnection its feed has not reached back to
/// its first unread message, or the user has not had that one in view ([`HELD`]).
pub(super) fn held(c: Ctx, id: &ChatId) -> bool {
    settle_held(c, id);
    let Some(line_seen) = HELD.with_borrow(|h| h.as_ref().filter(|h| h.chat == *id).map(|h| h.apart && h.line_seen))
    else {
        return false;
    };
    // A stretch of history says nothing of what is missing before the latest messages.
    if super::dates::detached(c, id) {
        return true;
    }
    // Read up to the latest meanwhile (the user's own message moves the read position past it).
    let caught_up = c.snap.with_untracked(|s| {
        let seen = s.chat(id).and_then(|ch| ch.seen_seq);
        latest_in_feed(s, id).is_some_and(|(_, latest)| seen.is_some_and(|seen| seen >= latest))
    });
    if caught_up {
        HELD.with_borrow_mut(|h| *h = None);
        return false;
    }
    // Older pages may load by themselves below the user at the bottom: they have not seen them.
    let holds = feed_misses_unread(c, id) || !line_seen && feed_has_unread(c, id);
    if !holds {
        HELD.with_borrow_mut(|h| *h = None);
    }
    holds
}

/// Whether a message Telemost counts unread is in the loaded feed of chat `id`: the line "New" is before it.
fn feed_has_unread(c: Ctx, id: &ChatId) -> bool {
    let start = cursor(id).unwrap_or(0);
    c.snap.with_untracked(|s| {
        s.chat(id)
            .is_some_and(|ch| first_unread(s, ch, ch.unread, s.messages.iter().filter(|m| m.ts >= start)).is_some())
    })
}

/// The time of the first message of `messages` unread in the feed of chat `ch`, with `unread` counted in it.
fn first_unread<'a>(
    s: &Snapshot,
    ch: &Chat,
    unread: u32,
    messages: impl IntoIterator<Item = &'a Message>,
) -> Option<Timestamp> {
    messages
        .into_iter()
        .filter(|m| m.chat_id == ch.id && m.thread_parent.is_none())
        .filter(|m| s.counted_unread(m, unread, ch.seen_seq, &ch.uncounted))
        .map(|m| m.ts)
        .min()
}

/// Whether the loaded feed of chat `id` misses some of its unread messages ([`misses_unread`]). One with no
/// message left (the latest ones deleted) and more before it does not tell: it may.
fn feed_misses_unread(c: Ctx, id: &ChatId) -> bool {
    let start = cursor(id);
    !c.exhausted.with_untracked(|e| e.contains(id))
        && c.snap.with_untracked(|s| {
            let seen = s.chat(id).and_then(|ch| ch.seen_seq);
            let loaded = s
                .messages
                .iter()
                .filter(|m| &m.chat_id == id && start.is_none_or(|from| m.ts >= from));
            latest_in_feed(s, id).is_none() || misses_unread(seen, loaded)
        })
}

/// Chat `id` held by a latest page of deleted records alone ([`Held::apart`]): the first messages of its
/// feed, or its start, tell whether unread ones are there or missing.
fn settle_held(c: Ctx, id: &ChatId) {
    let unsettled = HELD.with_borrow(|h| h.as_ref().is_some_and(|h| h.chat == *id && !h.apart));
    if !unsettled || super::dates::detached(c, id) {
        return;
    }
    let whole = c.exhausted.with_untracked(|e| e.contains(id));
    if !whole && c.snap.with_untracked(|s| latest_in_feed(s, id)).is_none() {
        return;
    }
    let apart = feed_misses_unread(c, id) || feed_has_unread(c, id);
    HELD.with_borrow_mut(|h| match h {
        Some(held) if apart => held.apart = true,
        _ => *h = None,
    });
}

/// A stretch of history opens in chat `id`: the feed it joins may reach back past messages the user has not
/// been to, so if the chat is held, only the line "New" in view lets it be read ([`Held::apart`]).
pub(super) fn stretch_opened(id: &ChatId) {
    HELD.with_borrow_mut(|h| {
        if let Some(held) = h.as_mut().filter(|h| h.chat == *id) {
            held.apart = true;
        }
    });
}

/// With the whole history of chat `id` loaded and no message in it to read, those Telemost counts unread
/// were deleted before they came: the chat is not unread here. Telemost hears nothing of it, and a chat the
/// user keeps unread stays so.
fn drop_phantom_unread(c: Ctx, id: &ChatId) {
    // A page with no records at all says nothing of the chat.
    let whole = c.exhausted.with_untracked(|e| e.contains(id)) && history_loaded(id) && cursor(id).is_some();
    if !whole || super::dates::detached(c, id) || kept_unread(c, id) {
        return;
    }
    c.snap.try_maybe_update(|s| {
        let phantom = s.chat(id).is_some_and(|ch| ch.unread > 0 || ch.mentions() > 0) && !has_unread(s, id);
        if phantom {
            s.read_chat(id);
        }
        (phantom, ())
    });
}

/// Whether the loaded feed of chat `id` has a message of others after the last one read, or one not numbered.
fn has_unread(s: &Snapshot, id: &ChatId) -> bool {
    let seen = s.chat(id).and_then(|ch| ch.seen_seq).unwrap_or(0);
    s.messages.iter().any(|m| {
        &m.chat_id == id && m.thread_parent.is_none() && m.author != s.me && (m.seq_no == 0 || m.seq_no > seen)
    })
}

/// The user has the line "New" of chat `id` in view: what comes after it is theirs to read as they get to
/// the bottom, also after a reconnection that left it apart from the latest messages ([`held`]).
pub fn saw_first_new(id: &ChatId) {
    HELD.with_borrow_mut(|h| {
        if let Some(held) = h.as_mut().filter(|h| h.chat == *id) {
            held.line_seen = true;
        }
    });
}

/// The window, the chat's messages or the thread are back in front of the user, or they have come to the
/// bottom of the chat or the thread: what came there while they did not see it is read now. Further up it stays unread till they get to
/// it, as in Slack.
pub fn read_end(c: Ctx) {
    // A thread the user opened is read at its bottom whatever the setting (see `read_shown`).
    if in_sight() {
        super::threads::read_shown_end(c);
    }
    // Only at the bottom, also for a read waiting ([`READ_LATER`]): further up what came since
    // is not seen.
    if reads_on_sight(c) && super::nav::feed_at_end(&c.current.get_untracked()) {
        read_feed(c);
    }
}

fn reads_on_sight(c: Ctx) -> bool {
    c.settings.with_untracked(|s| s.mark_read_on_open) && in_sight()
}

/// The open chat is read, if its messages are in front of the user.
fn read_feed(c: Ctx) {
    let id = c.current.get_untracked();
    // Till the latest page has come over this connection, the feed may miss what is between the messages
    // shown and the latest one (after a reconnection): the page reads it as it comes ([`apply_latest`]).
    if !reading(c, &id) || c.live && !history_loaded(&id) || held(c, &id) {
        return;
    }
    // No message to read up to yet (the latest page had deleted records alone): the read waits for one.
    if c.live && c.snap.with_untracked(|s| latest_in_feed(s, &id)).is_none() {
        return drop_phantom_unread(c, &id);
    }
    // Taken only now: a chat under a page keeps it for when it is back in front.
    let later = READ_LATER.with_borrow_mut(Option::take);
    super::unread::keep(c, (id.clone(), None));
    let had_unread = c
        .snap
        .try_maybe_update(|s| {
            let had = s.chat(&id).is_some_and(|ch| ch.unread > 0 || ch.mentions() > 0);
            if had {
                s.read_chat(&id);
            }
            (had, had)
        })
        .unwrap_or(false);
    if had_unread || later.as_ref() == Some(&id) {
        mark_read(c, id);
    }
}

/// What of the open chat is in front of the user, as far as the layout goes: which chat it is,
/// whether a page of the Home view ("Threads", "Drafts & sent", a plugin's chat) covers it, whether
/// its messages show (not "Files" or "Pinned", not under a pane taking the whole column, the
/// details dialog or the image viewer), and the thread that shows, if any (nothing over it, see
/// [`super::nav`]).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Front {
    pub chat: ChatId,
    pub covered: bool,
    pub feed: bool,
    pub thread: Option<Timestamp>,
}

impl Front {
    /// Whether the chat's messages are on screen.
    pub fn shown(&self) -> bool {
        !self.covered && self.feed
    }

    /// Whether the messages of chat `chat`, or of its thread `thread`, are on screen with nothing over them.
    pub(super) fn shows(&self, chat: &ChatId, thread: Option<Timestamp>) -> bool {
        self.chat == *chat && thread.map_or_else(|| self.shown(), |parent| self.thread == Some(parent))
    }

    /// Whether going from `was` to `self` comes back to the chat from a page: a visit anew, as
    /// selecting it again.
    fn back_from_page(&self, was: Option<&Front>) -> bool {
        was.is_some_and(|w| w.covered) && !self.covered
    }

    /// Whether going from `was` to `self` brings messages on screen that were not: the chat's
    /// again, or another chat's.
    fn shown_anew(&self, was: Option<&Front>) -> bool {
        self.shown() && was.is_some_and(|w| !w.shown() || w.chat != self.chat)
    }

    /// Whether going from `was` to `self` brings a thread on screen that was not: back in its chat,
    /// a profile or the details over it closed.
    fn thread_anew(&self, was: Option<&Front>) -> bool {
        self.thread.is_some() && was.is_some_and(|w| w.thread != self.thread || w.chat != self.chat)
    }
}

/// What of the open chat is in front now (read without tracking).
pub fn front(c: Ctx) -> Front {
    // The image viewer lies over the whole window.
    let viewer = c.lightbox.with_untracked(Option::is_some);
    Front {
        chat: c.current.get_untracked(),
        covered: c.view.get_untracked().is_home_page(),
        feed: c.chat_tab.get_untracked() == ChatTab::Messages
            && !viewer
            && !c.pane_full.get_untracked()
            && !super::nav::details_on_top(c),
        thread: super::nav::visible_thread(c).filter(|_| !viewer),
    }
}

/// Has what follows [`front`] run again as the layout changes.
pub fn track_front(c: Ctx) {
    c.current.track();
    c.view.track();
    c.chat_tab.track();
    c.pane_full.track();
    c.pane_under.track();
    c.panes.track();
    c.lightbox.track();
}

/// Whether the user sees what is in view in the feed of chat `chat`, or in its thread `thread`: the window is
/// in front of them, with nothing over the messages.
pub fn in_view(c: Ctx, chat: &ChatId, thread: Option<Timestamp>) -> bool {
    in_sight() && front(c).shows(chat, thread)
}

/// Whether nothing is over the messages of the open chat, or over its open thread (`thread`): tracked, for
/// looking at what is in view there again once they are uncovered.
pub fn uncovered(c: Ctx, thread: bool) -> bool {
    track_front(c);
    let front = front(c);
    if thread { front.thread.is_some() } else { front.shown() }
}

/// The layout changed from `was` to `now`. This is where the open chat is read, as in Slack: once
/// its messages are on screen, whatever brought them there (a chat selected, a page or a pane
/// closed, the "Messages" tab). Back from a page the chat is visited anew, so it is no longer kept
/// unread. Clicking the open chat in the sidebar leaves the page before [`open_chat`], which then
/// finds the chat in front and does nothing.
pub fn front_changed(c: Ctx, was: Option<&Front>, now: &Front) {
    if now.back_from_page(was) {
        release_unread(c, &now.chat);
    }
    // Uncovered where the user was in them, the chat and the thread are read as they get to the end: one
    // opened at its bottom at once, one opened again at a place left further up not till they reach it.
    if now.back_from_page(was) || was.is_some_and(|w| w.chat != now.chat) || now.shown_anew(was) || now.thread_anew(was)
    {
        read_end(c);
    }
}

/// Whether the user keeps chat `id` unread ([`Ctx::kept_unread`]).
pub(super) fn kept_unread(c: Ctx, id: &ChatId) -> bool {
    c.kept_unread.with_untracked(|k| k.contains_key(id))
}

/// The user is back in chat `id`, or read it: it is kept unread no more.
pub(super) fn release_unread(c: Ctx, id: &ChatId) {
    if kept_unread(c, id) {
        c.kept_unread.update(|k| {
            k.remove(id);
        });
    }
}

/// The pinned message `ts` of chat `id`, which the loaded history does not have: asked for alone,
/// not added to the feed. `None` when it is gone (deleted: any member of a group can do that).
pub async fn pinned_message(c: Ctx, id: &ChatId, ts: Timestamp) -> Result<Option<Message>, String> {
    let left = departures(id);
    let message = ask_message(c, id, ts).await?;
    Ok(message.filter(|m| departures(id) == left && !c.deleted.with_untracked(|d| is_deleted(d, m))))
}

/// Message `ts` of chat `id` as Telemost has it, if it does.
async fn ask_message(c: Ctx, id: &ChatId, ts: Timestamp) -> Result<Option<Message>, String> {
    // One record, the latest before one past its time: the message itself, if it is still there.
    let page = bridge::history(&id.0, Page::Before(ts.saturating_add(1)), None, Some(1), false).await?;
    if !page.users.is_empty() {
        c.snap.try_maybe_update(|s| (s.learn_users(page.users), ()));
    }
    Ok(page.messages.into_iter().find(|m| m.ts == ts && m.chat_id == *id))
}

/// What an answer about chat `id` asked for now is good for: this connection and this stay in the chat.
fn standing(id: &ChatId) -> (u64, u64) {
    (connection_mark(), departures(id))
}

/// Whether `answer` to [`ask_message`] of chat `id`, asked for at `asked` ([`standing`]), says that the
/// message was deleted: not a failure, nor one from before a reconnection or before the user left the
/// chat.
fn confirms_deletion(id: &ChatId, asked: (u64, u64), answer: &Result<Option<Message>, String>) -> bool {
    matches!(answer, Ok(None)) && standing(id) == asked
}

/// "Mark as read" from the chat menu: up to the latest message Telemost has, shown or not.
pub fn mark_chat_read(c: Ctx, id: ChatId) {
    release_unread(c, &id);
    c.snap.update(|s| s.read_chat(&id));
    send_read(c, id, None);
}

/// Telemost hears that chat `id` is read up to the latest message of its feed, the one the user has
/// in front of them now: not up to one that comes while the marker is on its way.
pub fn mark_read(c: Ctx, id: ChatId) {
    if let Some(up_to) = c.snap.with_untracked(|s| latest_in_feed(s, &id)) {
        send_read(c, id, Some(up_to));
    }
}

/// The time and number of the latest message of the feed of chat `id` that Telemost has numbered; not the
/// parent of a thread kept from before the history loaded.
fn latest_in_feed(s: &Snapshot, id: &ChatId) -> Option<(Timestamp, u64)> {
    let start = cursor(id);
    s.messages
        .iter()
        .filter(|m| &m.chat_id == id && m.thread_parent.is_none() && m.seq_no > 0)
        .filter(|m| start.is_none_or(|from| m.ts >= from))
        .map(|m| (m.ts, m.seq_no))
        .max()
}

fn send_read(c: Ctx, id: ChatId, up_to: Option<(Timestamp, u64)>) {
    if !c.live {
        return;
    }
    spawn_local(async move {
        if let Err(e) = bridge::mark_read(&id.0, up_to).await {
            leptos::logging::warn!("mark_read: {e}");
        }
    });
}

thread_local! {
    /// Older pages being loaded, per chat: the token of the load and the failures in a row. A load
    /// that fails is asked again after a pause, the chat still loading meanwhile (its spinner
    /// stays), until a page comes or the user leaves the chat ([`stop_older`]). A timer or an
    /// answer of a load that has ended finds another token or none and changes nothing.
    static OLDER: std::cell::RefCell<std::collections::HashMap<ChatId, (u64, u32)>> = Default::default();
    static OLDER_TOKEN: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Loads older messages of the current chat. Returns `false` if there is nothing more to load.
/// While a load is going on, retries included, this does nothing: scrolling up does not cut a
/// pause short; the pauses start from a second again once the user has left the chat and come back.
pub fn load_older(c: Ctx) -> bool {
    let id = c.current.get_untracked();
    if !c.live || c.loading_older.with_untracked(|l| l.contains(&id)) || c.exhausted.with_untracked(|e| e.contains(&id))
    {
        return false;
    }
    if c.snap
        .with_untracked(|s| older_page_before(s, &id, cursor(&id)))
        .is_none()
    {
        return false;
    }
    c.loading_older.update(|l| {
        l.insert(id.clone());
    });
    let token = OLDER_TOKEN.get() + 1;
    OLDER_TOKEN.set(token);
    OLDER.with_borrow_mut(|o| o.insert(id.clone(), (token, 0)));
    ask_older(c, id, token);
    true
}

/// Whether load `token` of chat `id` is still going on.
fn older_going(id: &ChatId, token: u64) -> bool {
    OLDER.with_borrow(|o| o.get(id).is_some_and(|&(t, _)| t == token))
}

/// Asks for the older page of chat `id` for load `token`, again after a pause if it fails.
fn ask_older(c: Ctx, id: ChatId, token: u64) {
    // The history may have ended meanwhile another way (a jump to an old message, the latest page
    // after a reconnection): nothing to ask then.
    let before = c.snap.with_untracked(|s| older_page_before(s, &id, cursor(&id)));
    let Some(before) = before.filter(|_| !c.exhausted.with_untracked(|e| e.contains(&id))) else {
        return end_older(c, &id, token);
    };
    let left = departures(&id);
    spawn_local(async move {
        match history_with_reads(c, &id, Page::Before(before)).await {
            // The user has left the chat meanwhile, and may be back: the load ended with it.
            _ if departures(&id) != left => {}
            // The page goes on from the list only if the list still starts where it was asked
            // from: meanwhile the latest page may have replaced the list, or a jump to a message
            // or another load may have taken it further back. Else it is dropped (it would leave a
            // gap, or move the start back), and asked again from where the list starts now.
            Ok(_) if c.snap.with_untracked(|s| older_page_before(s, &id, cursor(&id))) != Some(before) => {
                if older_going(&id, token) {
                    ask_older(c, id, token);
                }
            }
            // A page is kept even if the user has left the chat meanwhile.
            Ok(page) => {
                add_older_page(c, &id, before, page);
                end_older(c, &id, token);
            }
            // No toast: the spinner stays while the page is asked again, whatever the reason
            // (the server, the connection).
            Err(e) => {
                leptos::logging::warn!("older page: {e}");
                let fails = OLDER.with_borrow_mut(|o| match o.get_mut(&id) {
                    Some((t, n)) if *t == token => {
                        *n += 1;
                        Some(*n)
                    }
                    _ => None,
                });
                let Some(fails) = fails else { return };
                set_timeout(
                    move || {
                        if older_going(&id, token) {
                            ask_older(c, id, token);
                        }
                    },
                    older_retry_pause(fails),
                );
            }
        }
    });
}

/// Ends load `token` of chat `id`, if it is still going on.
fn end_older(c: Ctx, id: &ChatId, token: u64) {
    if older_going(id, token) {
        stop_older(c, id);
    }
}

/// Ends loading older messages of chat `id`, retries included: a page has come, the user has left
/// the chat, or the chat is gone. Its spinner goes; coming back, the list asks again when scrolled
/// up, or by itself if it is short.
pub fn stop_older(c: Ctx, id: &ChatId) {
    if OLDER.with_borrow_mut(|o| o.remove(id).is_some()) {
        c.loading_older.try_update(|l| {
            l.remove(id);
        });
    }
}

/// How long to wait before asking again for an older page after `fails` failures in a row:
/// 1, 2, 4, 8, 16 seconds, then 30. Without a pause a short list would ask every frame.
pub(super) fn older_retry_pause(fails: u32) -> std::time::Duration {
    std::time::Duration::from_secs((1u64 << fails.saturating_sub(1).min(5)).min(30))
}

/// Leaves the channel, removes it from the sidebar and opens the first remaining chat.
pub fn leave_chat(c: Ctx, id: ChatId) {
    spawn_local(async move {
        if c.live
            && let Err(e) = bridge::leave_chat(&id.0).await
        {
            return failed(c, tr().err_leave, e);
        }
        drop_chat(c, &id);
    });
}

/// Whether the user has chat `id` and did not hide it with "×": a hidden one opened by itself would come back
/// to the sidebar.
pub(super) fn in_sidebar(c: Ctx, id: &ChatId) -> bool {
    c.snap.with_untracked(|s| {
        s.chat(id)
            .is_some_and(|ch| !c.hidden.with_untracked(|h| crate::hidden::hides(h, ch)))
    })
}

/// The first chat of the sidebar, to open where the user chose none. With all of them hidden, the first of these: some
/// chat has to be open.
pub(super) fn first_chat(c: Ctx) -> Option<ChatId> {
    c.snap.with_untracked(|s| {
        let all = || s.sections.iter().flat_map(|sec| &sec.chats);
        all().find(|id| in_sidebar(c, id)).or_else(|| all().next()).cloned()
    })
}

/// Removes a chat the user is no longer in from the sidebar; if it was open, opens the first
/// remaining chat. One the chat list does not have may still have threads followed, messages loaded
/// and pages on their way: they go too.
pub(super) fn drop_chat(c: Ctx, id: &ChatId) {
    super::dates::forget_stretch(c, id);
    FRESH.with_borrow_mut(|f| f.remove(id));
    set_cursor(c, id, None);
    stop_older(c, id);
    // Its latest page is not taken, and no one waits for it.
    if let Some(load) = LATEST_LOADS.with_borrow_mut(|l| l.remove(id)) {
        load.done.finish();
    }
    crate::app::drafts::forget_chat(c, id);
    super::scheduled::forget_chat(c, id);
    c.snap.try_maybe_update(|s| {
        let had = (s.chats.len(), s.messages.len());
        s.chats.retain(|ch| &ch.id != id);
        s.messages.retain(|m| &m.chat_id != id);
        for sec in &mut s.sections {
            sec.chats.retain(|x| x != id);
        }
        ((s.chats.len(), s.messages.len()) != had, ())
    });
    if &c.current.get_untracked() == id
        && let Some(next) = first_chat(c)
    {
        open_chat(c, next);
    }
    // Nothing of it is kept to go back to.
    super::nav::forget(id);
    super::threads::forget_chat(c, id);
    for list in [c.nav_back, c.nav_forward, c.recent] {
        if list.with_untracked(|l| l.contains(id)) {
            list.update(|l| l.retain(|x| x != id));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::drafts;

    /// Where the user chose no chat, one hidden with "×" is passed over: opened, it would come back to the sidebar.
    #[test]
    fn a_hidden_chat_does_not_open_by_itself() {
        let c = crate::ops::test_ctx();
        let id = |id: &str| ChatId(id.into());
        c.snap.update(|s| {
            s.chats = ["a", "b"]
                .map(|n| Chat::new(id(n), ChatKind::Group { public: false }))
                .into();
            let section = |chats: &[&str]| Section {
                id: String::new(),
                title: String::new(),
                chats: chats.iter().map(|n| id(n)).collect(),
            };
            s.sections = vec![section(&[]), section(&["a", "b"])];
        });
        assert_eq!(first_chat(c), Some(id("a")));
        c.hidden.update(|h| _ = h.insert(id("a"), 0));
        assert!(!in_sidebar(c, &id("a")) && !in_sidebar(c, &id("unknown")));
        assert_eq!(first_chat(c), Some(id("b")));
        // Something new in it since.
        c.snap.update(|s| s.chats[0].last_ts = 5);
        assert_eq!(first_chat(c), Some(id("a")));
        c.snap.update(|s| s.chats[0].last_ts = 0);
        c.hidden.update(|h| _ = h.insert(id("b"), 0));
        assert_eq!(first_chat(c), Some(id("a")));
        c.snap.update(|s| s.sections.clear());
        assert_eq!(first_chat(c), None);
    }

    /// A chat with a long history loaded keeps, once left, its latest messages and those from the place the
    /// user comes back to, and goes on from them when scrolled up.
    #[test]
    fn a_chat_left_keeps_its_latest_messages() {
        let c = crate::ops::test_ctx();
        let id = ChatId("long".into());
        let sample = mostik_core::mock::demo(0).messages.remove(0);
        let message = |n: u64, thread_parent: Option<Timestamp>| Message {
            chat_id: id.clone(),
            author: UserId("someone".into()),
            ts: n,
            seq_no: n,
            thread_parent,
            ..sample.clone()
        };
        // Leaves the chat with `unread` of its 1000 messages unread: where it starts then, and what is left.
        let left = |unread: u32| {
            c.snap.update(|s| {
                let mut chat = Chat::new(id.clone(), ChatKind::Group { public: false });
                (chat.unread, chat.seen_seq) = (unread, Some(1000 - u64::from(unread)));
                s.chats = vec![chat];
                s.messages = (1..=1000).map(|n| message(n, None)).collect();
                // The replies come in pages of their own: they stay.
                s.messages.push(message(2000, Some(5)));
            });
            FRESH.with_borrow_mut(|f| f.insert(id.clone()));
            set_cursor(c, &id, Some(1));
            c.exhausted.update(|e| {
                e.insert(id.clone());
            });
            keep_latest(c, &id);
            assert_eq!(c.exhausted.with_untracked(|e| e.contains(&id)), cursor(&id) == Some(1));
            (cursor(&id).unwrap(), c.snap.with_untracked(|s| s.messages.len()))
        };
        assert_eq!(left(0), (701, 301));
        assert_eq!(left(3), (701, 301));
        assert_eq!(left(600), (351, 651));
        super::super::nav::keep_feed_spot(&id, Some((500, 0.0)));
        assert_eq!(left(3), (450, 552));
        super::super::nav::keep_feed_spot(&id, Some((40, 0.0)));
        assert_eq!(left(0), (1, 1001));
        super::super::nav::forget(&id);
        // Where the unread ones start is not known.
        c.snap.update(|s| (s.chats[0].unread, s.chats[0].seen_seq) = (3, None));
        keep_latest(c, &id);
        assert_eq!(cursor(&id), Some(1));
        // The user's own messages stay for "Sent", out of the feed.
        c.snap.update(|s| {
            s.chats[0].unread = 0;
            s.messages[10].author = s.me.clone();
        });
        keep_latest(c, &id);
        let own = c.snap.with_untracked(|s| {
            s.messages
                .iter()
                .filter(|m| m.author == s.me)
                .map(|m| m.ts)
                .collect::<Vec<_>>()
        });
        assert_eq!((own, in_history(&id, 11)), (vec![11], false));
        FRESH.with_borrow_mut(|f| f.remove(&id));
        set_cursor(c, &id, None);
    }

    /// The parent of a thread open from "Threads" is from before the history loaded: the feed does not
    /// show it over today's messages as if nothing came between, and a jump to it loads its place, while
    /// one to a reply under it needs only its thread.
    #[test]
    fn a_thread_parent_from_before_the_history_is_not_in_the_feed() {
        let c = crate::ops::test_ctx();
        let general = ChatId("general".into());
        let mut s = mostik_core::mock::demo(1_794_300_000_000_000);
        let mut parent = s.messages.iter().find(|m| m.chat_id == general).cloned().unwrap();
        parent.ts = 10;
        s.messages.push(parent);
        c.snap.set(s);
        // Nothing loaded yet: what is there shows.
        set_cursor(c, &general, None);
        assert!(in_history(&general, 10) && there(c, &general, 10, false));
        set_cursor(c, &general, Some(1000));
        assert!(!in_history(&general, 10) && in_history(&general, 1000));
        assert!(!there(c, &general, 10, false));
        assert!(there(c, &general, 10, true));
        // The page with it has come.
        set_cursor(c, &general, Some(10));
        assert!(there(c, &general, 10, false));
        set_cursor(c, &general, None);
    }

    /// A message sent to the feed gives up the jump to a message on its way there at once: nothing waits for it
    /// any more. The end of a jump given up, coming late, leaves the next one on its way.
    #[test]
    fn a_message_sent_gives_up_the_jump_to_a_message() {
        let c = crate::ops::test_ctx();
        let (a, b) = (ChatId("a".into()), ChatId("b".into()));
        c.current.set(a.clone());
        let first = jump_begins(&a);
        super::super::dates::to_recent_for(c, &b, None);
        super::super::dates::to_recent_for(c, &a, Some(5));
        assert!(jump_pending(&a));
        super::super::dates::to_recent_for(c, &a, None);
        assert!(!jump_pending(&a));
        // The next jump; the first one's end comes late.
        let second = jump_begins(&a);
        assert_ne!(first, second);
        jump_over(c, first);
        assert!(jump_pending(&a));
        jump_over(c, second);
        assert!(!jump_pending(&a));
    }

    /// A chat with unread messages opened at an old one is not read at the bottom it was left at (#142).
    #[test]
    fn a_chat_opened_for_a_jump_is_not_read_on_the_way() {
        let (c, id) = open_unread(3);
        let jump = jump_begins(&id);
        OPENING.with_borrow_mut(|o| *o = Some(id.clone()));
        latest(c, &id, page_of(5..=13, 50, true));
        read_end(c);
        assert_eq!(state(c, &id), (3, Some(10)));
        // The list has scrolled to the message.
        PLACING.set(jump);
        crate::ops::keep_feed_spot(&id, Some((50, 0.0)));
        jump_placed(c);
        assert!(!jump_pending(&id));
        read_end(c);
        assert_eq!(state(c, &id), (3, Some(10)));
        // The user gets to the bottom.
        crate::ops::keep_feed_spot(&id, None);
        read_end(c);
        assert_eq!(state(c, &id), (0, Some(13)));
    }

    /// Given up, a jump leaves the user at the bottom, which is read.
    #[test]
    fn a_jump_given_up_has_the_chat_read() {
        let (c, id) = open_unread(3);
        let jump = jump_begins(&id);
        OPENING.with_borrow_mut(|o| *o = Some(id.clone()));
        latest(c, &id, page_of(5..=13, 50, true));
        jump_over(c, jump);
        read_end(c);
        assert_eq!(state(c, &id), (0, Some(13)));
    }

    #[test]
    fn a_late_history_does_not_replace_a_live_receipt() {
        let mut fresh = m(10, "hello");
        fresh.reads = Some(Reads {
            count: 1,
            ..Reads::default()
        });
        let mut live = fresh.clone();
        live.reads.as_mut().unwrap().count = 2;
        let mut older = fresh.clone();
        older.ts = 5;
        let mut page = vec![fresh, older.clone()];
        let before = (1, 4);
        assert!(keep_current_reads(
            before,
            before,
            &mut page,
            std::slice::from_ref(&live)
        ));
        assert_eq!(page[0].reads.as_ref().unwrap().count, 1);
        assert!(!keep_current_reads(
            before,
            (1, 5),
            &mut page,
            std::slice::from_ref(&live)
        ));
        page[0].keep_reads(&live);
        assert_eq!(page[0].reads, live.reads);
        assert_eq!(page[1].reads, older.reads);
    }

    #[test]
    fn a_read_goes_up_to_the_latest_message_of_the_feed() {
        let mut s = mostik_core::mock::demo(0);
        s.messages.clear();
        let id = ChatId("c".into());
        assert_eq!(latest_in_feed(&s, &id), None);
        let numbered = |ts, seq_no| Message { seq_no, ..m(ts, "") };
        let reply = Message {
            thread_parent: Some(10),
            ..numbered(40, 9)
        };
        let elsewhere = Message {
            chat_id: ChatId("d".into()),
            ..numbered(50, 9)
        };
        // A reply, another chat's message and one on its way (no number yet) are not the feed's latest.
        s.messages = vec![numbered(20, 2), numbered(10, 1), reply, elsewhere, numbered(30, 0)];
        assert_eq!(latest_in_feed(&s, &id), Some((20, 2)));
    }

    fn m(ts: Timestamp, text: &str) -> Message {
        Message {
            chat_id: ChatId("c".into()),
            ts,
            author: UserId("u".into()),
            text: text.into(),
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
        }
    }

    /// After a reconnection a latest page that starts past the next message after the last one read
    /// leaves unread ones never shown between: the chat is not read at its bottom.
    #[test]
    fn a_latest_page_past_the_first_unread_misses_it() {
        let numbered = |seqs: &[u64]| -> Vec<Message> {
            seqs.iter()
                .map(|&seq_no| Message {
                    seq_no,
                    ..m(seq_no * 10, "")
                })
                .collect()
        };
        assert!(misses_unread(Some(10), &numbered(&[30, 31, 32])));
        assert!(!misses_unread(Some(10), &numbered(&[11, 12])));
        assert!(!misses_unread(Some(10), &numbered(&[5, 31])));
        // Nothing known of the read position, or nothing numbered.
        assert!(!misses_unread(None, &numbered(&[30])));
        assert!(!misses_unread(Some(10), &numbered(&[0])));
        // A reply in a thread says nothing of the feed.
        let reply = Message {
            thread_parent: Some(1),
            ..numbered(&[11])[0].clone()
        };
        assert!(misses_unread(Some(10), &[reply, numbered(&[30])[0].clone()]));
    }

    #[test]
    fn a_duplicate_older_page_changes_nothing() {
        let mut s = mostik_core::mock::demo(0);
        let none = Default::default();
        let old = m(10, "old");
        let user = User::named(old.author.clone(), "A user");
        assert!(merge_older(&mut s, vec![user.clone()], vec![old.clone()], &none));
        assert!(!merge_older(&mut s, vec![user.clone()], vec![old.clone()], &none));
        let with_title = User {
            title: Some("Engineer".into()),
            ..user
        };
        assert!(merge_older(&mut s, vec![with_title.clone()], vec![old.clone()], &none));
        assert_eq!(s.user(&with_title.id), Some(&with_title));
        assert!(!merge_older(&mut s, vec![with_title], vec![m(10, "stale")], &none));
        assert!(s.messages.contains(&old));
    }

    /// A message deleted while an older page, or the page of a date, was on its way stays out.
    #[test]
    fn an_older_page_does_not_bring_back_a_deleted_message() {
        let mut s = mostik_core::mock::demo(0);
        s.messages.clear();
        let elsewhere = Message {
            chat_id: ChatId("d".into()),
            ..m(10, "same time, another chat")
        };
        let deleted = [(ChatId("c".into()), 10)].into();
        let page = vec![m(10, "deleted"), m(20, "there"), elsewhere.clone()];
        assert!(merge_older(&mut s, vec![], page, &deleted));
        assert_eq!(s.messages, [m(20, "there"), elsewhere]);
        assert!(!merge_older(&mut s, vec![], vec![m(10, "deleted")], &deleted));
        // One twice in the page is there once.
        assert!(merge_older(
            &mut s,
            vec![],
            vec![m(30, "twice"), m(30, "twice")],
            &deleted
        ));
        assert_eq!(s.messages.iter().filter(|x| x.ts == 30).count(), 1);
    }

    /// An important mark, an edit and a reaction pushed while an older page was on its way stay with the
    /// messages of the page, which is from before them; those from before the request do not.
    #[test]
    fn an_older_page_takes_the_changes_pushed_meanwhile() {
        let before = Message {
            important: true,
            ..m(10, "earlier")
        };
        note_change(&before);
        let mark = reactions_mark();
        let changed = Message {
            important: true,
            seq_no: 0,
            ..m(20, "edited")
        };
        note_change(&changed);
        note_reactions(&changed.chat_id, 20, &[]);
        note_change(&Message {
            chat_id: ChatId("d".into()),
            ..m(10, "same time, another chat")
        });
        let mut page = vec![
            m(10, "now"),
            Message {
                seq_no: 7,
                ..m(20, "old")
            },
        ];
        keep_changes(&mut page, mark);
        assert_eq!(page[0], m(10, "now"));
        assert_eq!(
            (page[1].text.as_str(), page[1].important, page[1].seq_no),
            ("edited", true, 7)
        );
    }

    /// The latest page in place of the feed keeps the parent of the thread open, older than the
    /// page: the thread would show nothing. Once.
    #[test]
    fn the_latest_page_keeps_the_parent_of_the_thread_open() {
        let page = apply::merge_page(
            vec![m(20, "new")],
            None,
            vec![m(5, "parent")],
            &Default::default(),
            &Default::default(),
            &[],
        );
        let feed = with_parent(page, Some(m(5, "parent")));
        assert_eq!(feed.iter().map(|m| m.ts).collect::<Vec<_>>(), [20, 5]);
        let feed = with_parent(feed, Some(m(5, "parent")));
        assert_eq!(feed.len(), 2);
        assert_eq!(with_parent(vec![m(20, "new")], None).len(), 1);
    }

    #[test]
    fn older_retry_pause_grows_to_half_a_minute() {
        let secs: Vec<u64> = (1..=8).map(|n| older_retry_pause(n).as_secs()).collect();
        assert_eq!(secs, [1, 2, 4, 8, 16, 30, 30, 30]);
        assert_eq!(older_retry_pause(u32::MAX).as_secs(), 30);
    }

    /// A message the latest page no longer has, within the page, was deleted while offline; one
    /// older than the page is only out of it.
    #[test]
    fn a_message_missing_from_the_latest_page_was_deleted() {
        let feed = vec![m(100, "a"), m(300, "c")];
        let numbered = |ts, seq_no| Message { seq_no, ..m(ts, "") };
        let before = [
            numbered(50, 4),
            numbered(100, 5),
            numbered(200, 6),
            numbered(300, 7),
            numbered(250, 0),
        ];
        let seqs = |from| {
            vanished(&before, &feed, from)
                .iter()
                .map(|m| m.seq_no)
                .collect::<Vec<_>>()
        };
        assert_eq!(seqs(Some(100)), [6]);
        assert_eq!(seqs(Some(40)), [4, 6]);
        assert!(seqs(None).is_empty());
    }

    /// The parent of the thread open goes when it was deleted while offline; not when the page does
    /// not reach it, when it came after the page was asked for, nor when it has no number to tell by.
    /// Newer than all the page has, it is asked for alone.
    #[test]
    fn a_thread_parent_missing_from_the_latest_page_was_deleted() {
        use ParentFate::*;
        let numbered = |ts, seq_no| Message {
            seq_no,
            ..m(ts, "parent")
        };
        let feed = vec![m(100, "a"), m(300, "c")];
        let had = [50, 100, 200, 400].map(|ts| (ts, m(ts, ""))).into();
        let fate = |ts, seq_no, from, newest| parent_fate(&numbered(ts, seq_no), &feed, &had, from, newest);
        assert_eq!(fate(200, 6, Some(100), Some(300)), Deleted);
        assert_eq!(fate(50, 4, Some(100), Some(300)), Stays);
        assert_eq!(fate(400, 8, Some(100), Some(300)), Unsure);
        assert_eq!(fate(250, 7, Some(100), Some(300)), Stays);
        assert_eq!(fate(200, 0, Some(100), Some(300)), Stays);
        assert_eq!(fate(100, 5, Some(100), Some(300)), Stays);
        // The whole history: one older than its first record is gone too.
        assert_eq!(fate(50, 4, Some(0), Some(300)), Deleted);
        // An empty page: of a chat with nothing left, or one that says nothing.
        let empty = |from| parent_fate(&numbered(200, 6), &[], &had, from, None);
        assert_eq!(empty(Some(0)), Unsure);
        assert_eq!(empty(None), Stays);
    }

    fn page(messages: Vec<Message>) -> bridge::HistoryPage {
        bridge::HistoryPage {
            oldest: messages.iter().map(|m| m.ts).min(),
            newest: messages.iter().map(|m| m.ts).max(),
            messages,
            users: vec![],
            more: false,
            peer_seen: 0,
            replies: None,
            deleted: vec![],
            sent: vec![],
        }
    }

    fn times(c: Ctx) -> Vec<Timestamp> {
        c.snap.with_untracked(|s| s.messages.iter().map(|m| m.ts).collect())
    }

    /// Pages and messages of a chat that come after the user has left it bring nothing back; back in
    /// it, they count again.
    #[test]
    fn what_comes_after_a_chat_is_left_stays_out() {
        let c = crate::ops::test_ctx();
        let id = ChatId("c".into());
        let chat = || Chat::new(id.clone(), ChatKind::Group { public: false });
        c.snap.update(|s| {
            s.chats.push(chat());
            s.messages.push(m(100, "there"));
        });
        let had = feed_now(c, &id);
        let late = || {
            apply_latest(
                c,
                &id,
                Ok(page(vec![m(100, "a"), m(200, "b")])),
                &had,
                0,
                true,
                read_revision(&id),
            );
            add_page(c, vec![], vec![m(50, "older")]);
            super::super::snapshot::upsert(c, m(300, "push"), None);
        };
        drop_chat(c, &id);
        late();
        assert!(times(c).is_empty());
        assert!(!history_loaded(&id) && cursor(&id).is_none());
        c.snap.update(|s| s.chats.push(chat()));
        late();
        assert_eq!(times(c), [100, 200, 50, 300]);
    }

    /// After a reconnection that skipped unread messages, the chat is read at its bottom only once the feed
    /// reaches back to the first of them and the user has had the line "New" in view; or once read up to
    /// the latest meanwhile.
    #[test]
    fn a_chat_a_reconnection_skipped_messages_of_is_held_till_the_user_has_been_to_them() {
        let c = crate::ops::test_ctx();
        let id = ChatId("held".into());
        c.snap.update(|s| {
            let mut chat = Chat::new(id.clone(), ChatKind::Group { public: false });
            (chat.unread, chat.seen_seq) = (22, Some(10));
            s.chats.push(chat);
        });
        let add = |seq_no: u64| {
            c.snap.update(|s| {
                s.messages.push(Message {
                    chat_id: id.clone(),
                    seq_no,
                    ..m(seq_no * 10, "")
                })
            })
        };
        for seq in [30, 31, 32] {
            add(seq);
        }
        let hold = || {
            HELD.with_borrow_mut(|h| {
                *h = Some(Held {
                    chat: id.clone(),
                    apart: true,
                    line_seen: false,
                })
            })
        };
        hold();
        assert!(held(c, &id));
        // Older pages come by themselves down to the first unread one: not seen yet.
        add(11);
        assert!(held(c, &id));
        saw_first_new(&id);
        // In a stretch of history open: what is between it and the latest messages may be missing.
        c.detached.set(Some(crate::app::Detached {
            chat: id.clone(),
            to: 110,
        }));
        assert!(held(c, &id));
        c.detached.set(None);
        assert!(!held(c, &id));
        // Read up to the latest meanwhile.
        hold();
        c.snap
            .update(|s| s.chats.iter_mut().find(|ch| ch.id == id).unwrap().seen_seq = Some(32));
        assert!(!held(c, &id));
        assert!(HELD.with_borrow(Option::is_none));
    }

    /// A read waiting for the latest page waits on when the page cannot settle it: the user further up, or
    /// a page of deleted records alone with no message to read up to.
    #[test]
    fn a_read_waiting_for_the_latest_page_waits_on_till_it_can_be_sent() {
        let c = crate::ops::test_ctx();
        let id = ChatId("c".into());
        c.snap.update(|s| {
            let mut chat = Chat::new(id.clone(), ChatKind::Group { public: false });
            (chat.unread, chat.seen_seq) = (1, Some(4));
            s.chats.push(chat);
        });
        c.current.set(id.clone());
        let waiting = || READ_LATER.with_borrow(|r| r.as_ref() == Some(&id));
        let unread = || c.snap.with_untracked(|s| s.chat(&id).unwrap().unread);
        let latest = |messages| {
            let had = feed_now(c, &id);
            apply_latest(c, &id, Ok(page(messages)), &had, 0, true, read_revision(&id));
        };
        // Deleted records alone.
        READ_LATER.with_borrow_mut(|r| *r = Some(id.clone()));
        latest(vec![]);
        assert!(waiting());
        // Further up.
        crate::ops::keep_feed_spot(&id, Some((50, 0.0)));
        latest(vec![Message {
            seq_no: 5,
            ..m(100, "a")
        }]);
        assert!(waiting());
        assert_eq!(unread(), 1);
        crate::ops::keep_feed_spot(&id, None);
    }

    /// Chat "c" open with messages up to 10 read and `unread` after them, and how its pages come: the latest
    /// one, the next older one (with the time of its oldest record and whether there are more), of messages
    /// with these numbers.
    fn open_unread(unread: u32) -> (Ctx, ChatId) {
        let c = crate::ops::test_ctx();
        let id = ChatId("c".into());
        c.snap.update(|s| {
            let mut chat = Chat::new(id.clone(), ChatKind::Group { public: false });
            (chat.unread, chat.seen_seq, chat.last_seq) = (unread, Some(10), 10 + u64::from(unread));
            s.chats.push(chat);
        });
        c.current.set(id.clone());
        (c, id)
    }

    fn page_of(seqs: std::ops::RangeInclusive<u64>, oldest: Timestamp, more: bool) -> bridge::HistoryPage {
        bridge::HistoryPage {
            oldest: Some(oldest),
            more,
            ..page(
                seqs.map(|seq_no| Message {
                    seq_no,
                    ..m(seq_no as Timestamp * 10, "")
                })
                .collect(),
            )
        }
    }

    /// Deleted records alone.
    const NONE: std::ops::RangeInclusive<u64> = std::ops::RangeInclusive::new(1, 0);

    fn latest(c: Ctx, id: &ChatId, page: bridge::HistoryPage) {
        let had = feed_now(c, id);
        apply_latest(c, id, Ok(page), &had, 0, true, read_revision(id));
    }

    fn older(c: Ctx, id: &ChatId, page: bridge::HistoryPage) {
        add_older_page(c, id, cursor(id).unwrap(), page);
        read_end(c);
    }

    fn state(c: Ctx, id: &ChatId) -> (u32, Option<u64>) {
        c.snap
            .with_untracked(|s| s.chat(id).map(|ch| (ch.unread, ch.seen_seq)).unwrap())
    }

    /// After a reconnection a latest page of deleted records alone does not say whether messages were
    /// skipped: the first older page with messages does. The chat is read once the user has had the line "New"
    /// in view.
    #[test]
    fn a_latest_page_of_deleted_records_alone_holds_the_read_till_older_ones_tell() {
        let (c, id) = open_unread(100);
        // Messages 51 to 90 come next: 11 to 50 were never loaded.
        latest(c, &id, page_of(NONE, 910, true));
        read_end(c);
        older(c, &id, page_of(51..=90, 510, true));
        assert_eq!(state(c, &id), (100, Some(10)));
        // Nor as the rest loads by itself.
        older(c, &id, page_of(5..=50, 50, true));
        assert_eq!(state(c, &id), (100, Some(10)));
        saw_first_new(&id);
        read_end(c);
        assert_eq!(state(c, &id), (0, Some(110)));

        // The first page with messages reaches back to the last one read.
        let (c, id) = open_unread(20);
        latest(c, &id, page_of(NONE, 210, true));
        older(c, &id, page_of(NONE, 200, true));
        assert!(held(c, &id));
        older(c, &id, page_of(5..=19, 50, true));
        assert_eq!(state(c, &id), (20, Some(10)));
        saw_first_new(&id);
        read_end(c);
        assert_eq!(state(c, &id), (0, Some(30)));

        // Nothing unread is left in it: nothing to wait for.
        let (c, id) = open_unread(20);
        latest(c, &id, page_of(NONE, 210, true));
        older(c, &id, page_of(5..=10, 50, true));
        assert!(!held(c, &id));

        // A date opened meanwhile: the feed it makes whole may have been read from its middle on.
        let (c, id) = open_unread(20);
        latest(c, &id, page_of(NONE, 210, true));
        stretch_opened(&id);
        older(c, &id, page_of(5..=19, 50, true));
        assert_eq!(state(c, &id), (20, Some(10)));
        saw_first_new(&id);
        read_end(c);
        assert_eq!(state(c, &id), (0, Some(30)));
    }

    /// Messages deleted while Mostik was offline are in Telemost's count: they leave it as the pages with
    /// their records come.
    #[test]
    fn messages_deleted_while_offline_leave_the_count_with_their_pages() {
        let (c, id) = open_unread(20);
        let with = |page, deleted: Vec<u64>| bridge::HistoryPage {
            deleted: deleted.into_iter().map(|n| (n, n * 10)).collect(),
            ..page
        };
        latest(c, &id, with(page_of(NONE, 210, true), (21..=30).collect()));
        assert_eq!(state(c, &id), (10, Some(10)));
        older(
            c,
            &id,
            with(page_of(15..=17, 110, true), vec![9, 11, 12, 13, 14, 18, 19, 20]),
        );
        assert_eq!(state(c, &id), (3, Some(10)));
    }

    /// Those in a stretch of older messages are noted alone, and leave the count as it joins the latest.
    #[test]
    fn messages_deleted_in_a_stretch_leave_the_count_as_it_joins() {
        let (c, id) = open_unread(20);
        c.detached.set(Some(crate::app::Detached {
            chat: id.clone(),
            to: 120,
        }));
        let records: Vec<_> = (11..=13).map(|n| (n, n * 10)).collect();
        c.snap.update(|s| {
            if let Some(ch) = s.chats.iter_mut().find(|ch| ch.id == id) {
                ch.personal_mentions = [120, 150].into();
            }
        });
        count_deleted(c, &id, &records);
        assert_eq!(state(c, &id).0, 20);
        c.detached.set(None);
        // Joined, or closed and the same records with an older page.
        count_deleted(c, &id, &records);
        assert_eq!(state(c, &id), (17, Some(10)));
        // The mention among them went, the other stays.
        assert_eq!(c.snap.with_untracked(|s| s.chat(&id).map(Chat::mentions)), Some(1));
    }

    /// After a reconnection a page with all the unread messages in it is read at the bottom once the line "New"
    /// has been in view, as when they fit on the screen; at once if the user was past the line further up.
    #[test]
    fn a_page_with_all_that_was_skipped_is_read_once_the_line_is_in_view() {
        for more in [true, false] {
            let (c, id) = open_unread(20);
            latest(c, &id, page_of(5..=30, 50, more));
            read_end(c);
            assert_eq!(state(c, &id), (20, Some(10)));
            assert!(READ_LATER.with_borrow(Option::is_some));
            saw_first_new(&id);
            read_end(c);
            assert_eq!(state(c, &id), (0, Some(30)));
        }
        let up_at = |at: Timestamp| {
            let (c, id) = open_unread(20);
            crate::ops::keep_feed_spot(&id, Some((at, 0.0)));
            latest(c, &id, page_of(5..=30, 50, true));
            assert_eq!(state(c, &id), (20, Some(10)));
            (c, id)
        };
        // Reading the new messages as the connection was lost: to the end from there.
        let (c, id) = up_at(150);
        crate::ops::keep_feed_spot(&id, None);
        read_end(c);
        assert_eq!(state(c, &id), (0, Some(30)));
        // Before them: the line is still to come.
        let (c, id) = up_at(90);
        crate::ops::keep_feed_spot(&id, None);
        read_end(c);
        assert_eq!(state(c, &id), (20, Some(10)));
        // A step up from the bottom is no sign that the line was seen, for the next reconnection either.
        crate::ops::keep_feed_spot(&id, Some((150, 0.0)));
        latest(c, &id, page_of(5..=30, 50, true));
        crate::ops::keep_feed_spot(&id, None);
        read_end(c);
        assert_eq!(state(c, &id), (20, Some(10)));
        HELD.set(None);

        // Nothing new: nothing to wait for.
        let (c, id) = open_unread(0);
        latest(c, &id, page_of(5..=10, 50, true));
        assert!(!held(c, &id));
    }

    /// The line "New" seen in a date, the latest messages deleted meanwhile: back at the recent ones the feed
    /// has no message to tell by, and the chat stays held till an older page does.
    #[test]
    fn a_held_chat_with_its_latest_messages_deleted_stays_held_till_older_ones_tell() {
        let emptied = || {
            let (c, id) = open_unread(100);
            latest(c, &id, page_of(110..=110, 1100, true));
            c.detached.set(Some(crate::app::Detached {
                chat: id.clone(),
                to: 200,
            }));
            saw_first_new(&id);
            super::super::snapshot::remove(c, &id, 1100, None);
            c.detached.set(None);
            read_end(c);
            assert!(held(c, &id));
            (c, id)
        };
        let unread = |c, id| state(c, id).0;
        // Messages 11 to 50 are still missing.
        let (c, id) = emptied();
        let before = unread(c, &id);
        assert!(before > 0);
        older(c, &id, page_of(51..=90, 510, true));
        assert_eq!(state(c, &id), (before, Some(10)));
        older(c, &id, page_of(5..=50, 50, true));
        assert_eq!(unread(c, &id), 0);

        // The whole history is in, with nothing unread in it: not held for good.
        let (c, id) = emptied();
        older(c, &id, page_of(5..=10, 50, false));
        assert!(!held(c, &id));
        assert_eq!(unread(c, &id), 0);
    }

    /// The parent of a thread open, kept from before the page, is no message of the feed to read up to.
    #[test]
    fn a_thread_parent_kept_does_not_release_a_held_chat() {
        let (c, id) = open_unread(100);
        c.snap.update(|s| {
            s.messages.push(Message {
                seq_no: 3,
                ..m(30, "parent")
            })
        });
        c.panes.set(vec![crate::app::Pane::Thread(30)]);
        latest(c, &id, page_of(NONE, 910, true));
        assert_eq!(times(c), [30]);
        assert!(held(c, &id));
    }

    /// A chat the user opens is read at its bottom though its page misses unread messages; a read left
    /// waiting since does not have the page of a later reconnection read so.
    #[test]
    fn only_the_page_a_chat_was_opened_with_is_read_past_a_gap() {
        let (c, id) = open_unread(100);
        OPENING.set(Some(id.clone()));
        latest(c, &id, page_of(91..=110, 910, true));
        assert_eq!(state(c, &id), (0, Some(110)));

        let (c, id) = open_unread(100);
        OPENING.set(None);
        READ_LATER.set(Some(id.clone()));
        latest(c, &id, page_of(91..=110, 910, true));
        read_end(c);
        assert_eq!(state(c, &id), (100, Some(10)));
        assert!(READ_LATER.with_borrow(Option::is_some) && OPENING.with_borrow(Option::is_none));
        HELD.set(None);

        // One whose page failed is opened no more.
        OPENING.set(Some(id.clone()));
        apply_latest(
            c,
            &id,
            Err("offline".into()),
            &feed_now(c, &id),
            0,
            true,
            read_revision(&id),
        );
        assert!(OPENING.with_borrow(Option::is_none));
    }

    /// The page of a chat the user has gone from does not take the hold off the one open.
    #[test]
    fn a_page_of_another_chat_leaves_the_one_open_held() {
        let (c, id) = open_unread(100);
        latest(c, &id, page_of(91..=110, 910, true));
        let other = ChatId("d".into());
        c.snap.update(|s| {
            let mut chat = Chat::new(other.clone(), ChatKind::Group { public: false });
            chat.seen_seq = Some(10);
            s.chats.push(chat);
        });
        let mut page = page_of(91..=110, 910, true);
        page.messages.iter_mut().for_each(|m| m.chat_id = other.clone());
        latest(c, &other, page);
        assert!(held(c, &id) && !held(c, &other));
    }

    /// A text that did not seem to go is in a page the user has scrolled to, or in the latest one.
    #[test]
    fn a_page_of_the_feed_confirms_what_waited_in_its_field() {
        let (c, id) = open_unread(1);
        let field = DraftKey::Chat(id.clone());
        let waits = || !drafts::get(c, &field).is_empty();
        let sent = drafts::put_failed(c, &field);
        latest(c, &id, page_of(11..=11, 110, true));
        assert!(waits());
        let with_it = |page| bridge::HistoryPage {
            sent: vec![sent.clone()],
            ..page
        };
        add_older_page(c, &id, 110, with_it(page_of(1..=10, 10, false)));
        assert!(!waits());
        drafts::put_failed(c, &field);
        latest(c, &id, with_it(page_of(11..=11, 110, true)));
        assert!(!waits());
    }

    /// With the whole history in and nothing unread in it, what Telemost counts was deleted: the chat is
    /// unread no more. Not while there may be more, nor with a message there, nor one kept unread.
    #[test]
    fn a_chat_with_its_unread_messages_deleted_is_not_unread() {
        let (c, id) = open_unread(1);
        latest(c, &id, page_of(NONE, 110, true));
        assert_eq!(state(c, &id).0, 1);
        // Not by a read, which would be for a message shown.
        add_older_page(c, &id, 110, page_of(NONE, 50, false));
        assert_eq!(state(c, &id), (0, Some(11)));
        assert!(!held(c, &id));

        let (c, id) = open_unread(1);
        c.settings.update(|s| s.mark_read_on_open = false);
        // No record at all says nothing.
        latest(c, &id, page(vec![]));
        assert_eq!(state(c, &id).0, 1);
        c.kept_unread.update(|k| _ = k.insert(id.clone(), vec![]));
        latest(c, &id, page_of(NONE, 110, false));
        assert_eq!(state(c, &id).0, 1);
        c.kept_unread.set(Default::default());
        let had = feed_now(c, &id);
        apply_latest(
            c,
            &id,
            Ok(page_of(11..=11, 110, false)),
            &had,
            0,
            false,
            read_revision(&id),
        );
        assert_eq!(state(c, &id).0, 1);
        drop_phantom_unread(c, &id);
        assert_eq!(state(c, &id).0, 1);
    }

    /// A thread's parent asked for alone counts as deleted only when Telemost says it is not there, over
    /// the same connection and in the same stay in the chat.
    #[test]
    fn only_a_current_answer_without_the_message_confirms_its_deletion() {
        let c = crate::ops::test_ctx();
        let id = ChatId("c".into());
        let asked = standing(&id);
        assert!(confirms_deletion(&id, asked, &Ok(None)));
        assert!(!confirms_deletion(&id, asked, &Ok(Some(m(10, "there")))));
        assert!(!confirms_deletion(&id, asked, &Err("no connection".into())));
        drop_chat(c, &id);
        c.snap
            .update(|s| s.chats.push(Chat::new(id.clone(), ChatKind::Group { public: false })));
        assert!(!confirms_deletion(&id, asked, &Ok(None)));
        let asked = standing(&id);
        assert!(confirms_deletion(&id, asked, &Ok(None)));
        forget_fresh(c);
        assert!(!confirms_deletion(&id, asked, &Ok(None)));
    }

    /// A load of the latest page on its way ends with the chat: no one waits for it any more.
    #[test]
    fn leaving_a_chat_ends_the_load_of_its_latest_page() {
        let c = crate::ops::test_ctx();
        let id = ChatId("c".into());
        let done = std::rc::Rc::new(Done::default());
        let load = LatestLoad {
            number: 1,
            connection: 0,
            done: done.clone(),
        };
        LATEST_LOADS.with_borrow_mut(|l| l.insert(id.clone(), load));
        drop_chat(c, &id);
        assert!(done.over.get() && LATEST_LOADS.with_borrow(|l| l.is_empty()));
    }

    /// A page asked for before a message was deleted does not bring it back, however many were
    /// deleted since.
    #[test]
    fn a_stale_page_does_not_bring_back_one_of_many_deleted() {
        let c = crate::ops::test_ctx();
        let id = ChatId("c".into());
        for ts in 1..=500 {
            super::super::snapshot::remove(c, &id, ts, None);
        }
        add_page(c, vec![], vec![m(1, "deleted"), m(501, "there")]);
        assert_eq!(times(c), [501]);
    }

    #[test]
    fn the_open_chat_is_read_once_its_messages_are_on_screen() {
        let front = |chat: &str, covered, feed| Front {
            chat: ChatId(chat.into()),
            covered,
            feed,
            thread: None,
        };
        let (page, chat, files) = (
            front("a", true, true),
            front("a", false, true),
            front("a", false, false),
        );
        let (pane, other) = (front("b", false, false), front("b", false, true));
        // Back from "Threads" or "Drafts": a visit anew, its messages on screen again.
        assert!(chat.back_from_page(Some(&page)) && chat.shown_anew(Some(&page)));
        // To "Files" from a page: a visit anew, but no message is on screen to read.
        assert!(files.back_from_page(Some(&page)) && !files.shown_anew(Some(&page)));
        // Back to the messages from "Files", or from a thread over the whole column: read, though
        // not a visit anew (a chat marked unread stays so).
        assert!(chat.shown_anew(Some(&files)) && !chat.back_from_page(Some(&files)));
        // Another chat selected: read if its messages show, not under a profile over the column.
        assert!(other.shown_anew(Some(&chat)));
        assert!(!pane.shown_anew(Some(&chat)));
        assert!(other.shown_anew(Some(&pane)));
        // From one page to another, or staying in the chat: nothing.
        assert!(!page.back_from_page(Some(&page)) && !page.shown_anew(Some(&page)));
        assert!(!chat.back_from_page(Some(&chat)) && !chat.shown_anew(Some(&chat)));
        // The view has only started.
        assert!(!chat.back_from_page(None) && !chat.shown_anew(None));
    }

    /// A thread is read as its chat is once it shows: back in the chat, or with a profile or the
    /// details over it closed; not while something covers it, nor again while it stays.
    #[test]
    fn a_thread_is_read_once_it_shows() {
        let front = |chat: &str, thread| Front {
            chat: ChatId(chat.into()),
            covered: false,
            feed: true,
            thread,
        };
        let (covered, shown, other) = (front("a", None), front("a", Some(5)), front("b", Some(5)));
        assert!(shown.thread_anew(Some(&covered)));
        assert!(shown.thread_anew(Some(&other)));
        assert!(!shown.thread_anew(Some(&shown)));
        assert!(!covered.thread_anew(Some(&shown)));
        assert!(!shown.thread_anew(None));
    }

    /// The details over the chat and its thread: nothing under them is seen till they close.
    #[test]
    fn what_the_details_cover_is_not_in_view() {
        use crate::app::{DetailsTab, Pane};
        let (c, id) = open_unread(90);
        let in_view = || (in_view(c, &id, None), in_view(c, &id, Some(7)));
        let uncovered = || untrack(|| (uncovered(c, false), uncovered(c, true)));
        c.panes.set(vec![Pane::Thread(7)]);
        assert_eq!((in_view(), uncovered()), ((true, true), (true, true)));
        assert!(!super::in_view(c, &id, Some(8)) && !super::in_view(c, &ChatId("other".into()), None));
        c.panes.set(vec![Pane::Thread(7), Pane::Details(DetailsTab::About)]);
        assert_eq!((in_view(), uncovered()), ((false, false), (false, false)));
        // Closed, both are back; with "Files" in place of the messages, the thread alone is in view.
        crate::ops::close_details(c);
        assert_eq!(in_view(), (true, true));
        c.chat_tab.set(ChatTab::Files);
        assert_eq!((in_view(), uncovered()), ((false, true), (false, true)));
    }
}
