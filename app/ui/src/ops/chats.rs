//! Chats and their history: opening a chat, loading the latest and older pages, read counters,
//! back and forward, jumping to a message, marking read, leaving.

use leptos::prelude::*;
use leptos::task::spawn_local;
use mostik_core::*;

use crate::app::{ChatTab, Ctx};
use crate::bridge::{self, Page};
use crate::i18n::tr;

use super::snapshot::{document_visible, in_sight, keep_known, reading};
use super::threads::{open_thread, read_thread};
use super::{failed, learn_users};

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
    /// Group chats where an own message may have been read since its counters came: the
    /// latest page is asked again for them when the chat is open and in sight.
    static RECOUNT: std::cell::RefCell<std::collections::HashSet<ChatId>> = Default::default();
    /// A recount is due shortly.
    static RECOUNT_SOON: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Someone else read a chat: the read receipts follow, and a group whose earlier own messages
/// may have been read as well gets its counters again.
pub(super) fn peer_seen(c: Ctx, chat: ChatId, user: UserId, ts: Timestamp, reads: Option<Reads>) {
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

/// The latest page of the open chat again, if its counters may be stale, for the counters only.
fn recount(c: Ctx) {
    let id = c.current.get_untracked();
    if !document_visible() || !RECOUNT.with_borrow_mut(|r| r.remove(&id)) {
        return;
    }
    spawn_local(async move {
        match bridge::history(&id.0, Page::Latest, None, None).await {
            Ok(page) => c.snap.update(|s| s.take_reads(&id, &page.messages, page.peer_seen)),
            Err(e) => leptos::logging::warn!("read counters: {e}"),
        }
    });
}

/// Forgets which chats are up to date: pushes may have been missed while offline. Latest pages
/// asked for before are asked again ([`load_latest`]).
pub(super) fn forget_fresh() {
    FRESH.with_borrow_mut(|f| f.clear());
    super::thread_check::forget_all();
    CONNECTION.set(CONNECTION.get() + 1);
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

pub(super) fn set_cursor(id: &ChatId, ts: Option<Timestamp>) {
    CURSOR.with_borrow_mut(|c| match ts {
        Some(ts) => c.insert(id.clone(), ts),
        None => c.remove(id),
    });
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
        set_cursor(id, start);
    }
    if !page.more || start.is_none() {
        c.exhausted.update(|e| {
            e.insert(id.clone());
        });
    }
    add_page(c, page.users, page.messages);
}

/// Adds the messages of a history page that are not there yet, and the people it names.
pub(super) fn add_page(c: Ctx, users: Vec<User>, messages: Vec<Message>) {
    c.snap.update(|s| {
        learn_users(s, users);
        for m in messages {
            if !s.messages.iter().any(|x| x.chat_id == m.chat_id && x.ts == m.ts) {
                s.messages.push(m);
            }
        }
    });
}

/// Makes the chat current (recording it in the navigation history if `record`). Returns `true`
/// if the chat history needs to be loaded from the server.
fn select_chat(c: Ctx, id: ChatId, record: bool) -> bool {
    // The chat opens at its latest messages, as in Slack, whatever date it was jumped to.
    super::dates::end_jump(c);
    c.hold_unread.set(None);
    // A highlight left in the chat the user goes from would keep the next chat's list off its
    // bottom.
    if c.highlight.with_untracked(Option::is_some) {
        c.highlight.set(None);
    }
    c.chat_tab.set(ChatTab::Messages);
    let prev = c.current.get_untracked();
    if record && !prev.0.is_empty() && prev != id {
        c.nav_back.update(|b| {
            b.push(prev);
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
    if c.view.get_untracked().is_home_page() {
        c.view.set(crate::app::ViewMode::Home);
    }
    c.current.set(id.clone());
    c.thread.set(None);
    c.editing.set(None);
    let read_on_open = c.settings.with_untracked(|s| s.mark_read_on_open);
    if read_on_open {
        c.snap.update(|s| s.read_chat(&id));
    }
    if c.live && FRESH.with_borrow(|f| f.contains(&id)) {
        // What `load_latest` would do after loading.
        recount_soon(c);
        if read_on_open {
            mark_read(c, id);
        }
        return false;
    }
    c.live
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
struct Done {
    over: std::cell::Cell<bool>,
    wakers: std::cell::RefCell<Vec<std::task::Waker>>,
}

impl Done {
    fn finish(&self) {
        self.over.set(true);
        for w in self.wakers.take() {
            w.wake();
        }
    }

    async fn wait(&self) {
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
        let page = bridge::history(&id.0, Page::Latest, None, None).await;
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
                apply_latest(c, id, page, &had, mark, read_on_open);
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
type Reactions = (ChatId, Timestamp, Vec<Reaction>);

/// The number of the last reaction update, and the latest updates with their numbers.
type Reacted = (u64, std::collections::VecDeque<(u64, Reactions)>);

thread_local! {
    /// Reaction updates as they came, numbered, loaded messages or not, for [`merge_page`]: a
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

/// A history page of messages (of a feed, or of one thread) in place of those there now, `now`,
/// given those there when it was asked for, `had`; `newest` is the time of its newest record,
/// deleted ones included. Each message is the page's copy, but what changed in the one there while
/// the page was on its way (its text, reactions, the important mark, its thread: a push is newer)
/// stays, and so
/// does a message that came by push meanwhile, as it came; one deleted meanwhile stays out; one
/// that came meanwhile and is newer than the page stays, or it would be gone until the next
/// reconnection. `reacted` are the reactions pushes set meanwhile, the latest last.
pub(super) fn merge_page(
    page: Vec<Message>,
    newest: Option<Timestamp>,
    now: Vec<Message>,
    had: &std::collections::HashMap<Timestamp, Message>,
    deleted: &std::collections::VecDeque<(ChatId, Timestamp)>,
    reacted: &[Reactions],
) -> Vec<Message> {
    let gone = |m: &Message| deleted.contains(&(m.chat_id.clone(), m.ts));
    let newest = newest.or_else(|| page.iter().map(|m| m.ts).max());
    let mut out: Vec<Message> = page
        .into_iter()
        .filter(|m| !gone(m))
        .map(|mut m| match (now.iter().find(|o| o.ts == m.ts), had.get(&m.ts)) {
            // Came by push meanwhile: as it came, with what a push may lack (an edit comes without
            // reactions or a sequence number) taken from the page, as `upsert` does; reactions a
            // push set since, even to none, from that push.
            (Some(known), None) => {
                let mut known = known.clone();
                if known.reactions.is_empty() {
                    known.reactions = reacted
                        .iter()
                        .rev()
                        .find(|(chat, ts, _)| *chat == known.chat_id && *ts == known.ts)
                        .map_or_else(|| std::mem::take(&mut m.reactions), |(_, _, r)| r.clone());
                }
                if known.seq_no == 0 {
                    known.seq_no = m.seq_no;
                }
                if known.thread.is_none() {
                    known.thread = m.thread.take();
                }
                known.keep_reads(&m);
                known
            }
            (Some(known), Some(before)) if before != known => {
                let known = known.clone();
                let mut m = keep_known(m, &now);
                if known.text != before.text || known.edited != before.edited {
                    (m.text, m.edited) = (known.text, known.edited);
                }
                if known.reactions != before.reactions {
                    m.reactions = known.reactions;
                }
                if known.important != before.important {
                    m.important = known.important;
                }
                // A thread begun or grown meanwhile: its summary came with the reply.
                if known.thread != before.thread {
                    m.thread = known.thread;
                }
                m
            }
            _ => keep_known(m, &now),
        })
        .collect();
    let came: Vec<Message> = now
        .into_iter()
        .filter(|m| !had.contains_key(&m.ts) && newest.is_none_or(|n| m.ts > n) && !gone(m))
        .filter(|m| !out.iter().any(|p| p.ts == m.ts))
        .collect();
    out.extend(came);
    out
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
) {
    match page {
        Ok(page) => {
            let full = !page.more;
            FRESH.with_borrow_mut(|f| f.insert(id.clone()));
            RECOUNT.with_borrow_mut(|r| r.remove(id));
            set_cursor(id, page_start(None, &page));
            let deleted = c.deleted.get_untracked();
            c.snap.update(|s| {
                learn_users(s, page.users);
                if let Some(ch) = s.chats.iter_mut().find(|ch| &ch.id == id) {
                    ch.peer_seen_ts = ch.peer_seen_ts.max(page.peer_seen);
                }
                // History never has a ringing call: it stays, or "Join" would go.
                let old: Vec<Message> = s
                    .messages
                    .extract_if(.., |m| &m.chat_id == id && m.thread_parent.is_none() && !m.is_ringing())
                    .collect();
                s.messages.extend(merge_page(
                    page.messages,
                    page.newest,
                    old,
                    had,
                    &deleted,
                    &reacted_since(mark),
                ));
            });
            c.exhausted.update(|e| {
                if full {
                    e.insert(id.clone());
                } else {
                    e.remove(id);
                }
            });
            // A date jumped to is gone with the rest of the history: the list shows the latest.
            if super::dates::forget_stretch(c, id) && c.current.with_untracked(|cur| cur == id) {
                c.place.set(Some((id.clone(), crate::app::ListPlace::Bottom)));
            }
            // Only what is in front of the user is read: not a chat in a hidden or unfocused
            // window after a reconnection, nor one the user marked unread. The window gets it read
            // when it comes back in front ([`read_in_sight`]).
            if read_on_open {
                if reading(c, id) {
                    mark_read(c, id.clone());
                } else if c.current.with_untracked(|cur| cur == id) {
                    READ_LATER.with_borrow_mut(|r| *r = Some(id.clone()));
                }
            }
        }
        Err(e) => failed(c, tr().err_history, e),
    }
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
    // A reply is reached through its thread's parent, in the feed.
    let target = thread_parent.unwrap_or(ts);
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
        if in_feed(c, &chat, target) && super::dates::hides(c, &chat, target) {
            super::dates::end_jump(c);
        }
        false
    } else {
        select_chat(c, chat.clone(), true)
    };
    let shown = chat.clone();
    let show = move || {
        if let Some(parent) = thread_parent {
            open_thread(c, parent);
        }
        c.highlight.set(Some((shown.clone(), ts)));
    };
    // A message already there needs no request: offline it would only fail.
    if !load && (!c.live || in_feed(c, &chat, target)) {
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
                return;
            }
            if in_feed(c, &chat, target) {
                return show();
            }
        }
        if super::dates::open_message(c, &chat, target, token).await {
            show();
        }
    });
}

/// Whether the feed of chat `chat` has its message `ts`.
fn in_feed(c: Ctx, chat: &ChatId, ts: Timestamp) -> bool {
    c.snap.with_untracked(|s| {
        s.messages
            .iter()
            .any(|m| &m.chat_id == chat && m.ts == ts && m.thread_parent.is_none())
    })
}

thread_local! {
    /// The open chat whose latest page came while the window was out of sight: it is read when the
    /// window comes back, even with no unread messages counted.
    static READ_LATER: std::cell::RefCell<Option<ChatId>> = const { std::cell::RefCell::new(None) };
}

/// The window is back in front of the user: the open chat and thread, which counted what came
/// meanwhile as unread, are read now, as in Slack.
pub fn read_in_sight(c: Ctx) {
    let later = READ_LATER.with_borrow_mut(Option::take);
    if !c.settings.with_untracked(|s| s.mark_read_on_open) || !in_sight() {
        return;
    }
    let id = c.current.get_untracked();
    // The thread pane stays in sight beside a page of the Home view ("Threads") that covers the
    // chat, so it is read on its own, as a reply coming into it is ([`track_thread`]).
    if let Some(parent) = c.thread.get_untracked()
        && c.threads.with_untracked(|l| {
            l.iter()
                .any(|t| t.parent.chat_id == id && t.parent.ts == parent && t.unread > 0)
        })
    {
        read_thread(c, id.clone(), parent);
    }
    if !reading(c, &id) {
        return;
    }
    let had_unread = c
        .snap
        .try_maybe_update(|s| {
            let had = s.chat(&id).is_some_and(|ch| ch.unread > 0 || ch.mentions > 0);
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

/// The pinned message `ts` of chat `id`, which the loaded history does not have: asked for alone,
/// not added to the feed. `None` when it is gone (deleted: any member of a group can do that).
pub async fn pinned_message(c: Ctx, id: &ChatId, ts: Timestamp) -> Result<Option<Message>, String> {
    // One record, the latest before one past its time: the message itself, if it is still there.
    let page = bridge::history(&id.0, Page::Before(ts.saturating_add(1)), None, Some(1)).await?;
    if !page.users.is_empty() {
        c.snap.update(|s| learn_users(s, page.users));
    }
    Ok(page.messages.into_iter().find(|m| m.ts == ts && m.chat_id == *id))
}

/// "Mark as read" from the chat menu.
pub fn mark_chat_read(c: Ctx, id: ChatId) {
    if c.hold_unread.with_untracked(|h| h.as_ref() == Some(&id)) {
        c.hold_unread.set(None);
    }
    c.snap.update(|s| s.read_chat(&id));
    mark_read(c, id);
}

pub fn mark_read(c: Ctx, id: ChatId) {
    if !c.live {
        return;
    }
    spawn_local(async move {
        if let Err(e) = bridge::mark_read(&id.0).await {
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
    spawn_local(async move {
        match bridge::history(&id.0, Page::Before(before), None, None).await {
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

/// Removes a chat the user is no longer in from the sidebar; if it was open, opens the first
/// remaining chat.
pub(super) fn drop_chat(c: Ctx, id: &ChatId) {
    if c.snap.with_untracked(|s| s.chat(id).is_none()) {
        return;
    }
    super::dates::forget_stretch(c, id);
    FRESH.with_borrow_mut(|f| f.remove(id));
    set_cursor(id, None);
    stop_older(c, id);
    crate::app::drafts::forget_chat(c, id);
    c.snap.update(|s| {
        s.chats.retain(|ch| &ch.id != id);
        s.messages.retain(|m| &m.chat_id != id);
        for sec in &mut s.sections {
            sec.chats.retain(|x| x != id);
        }
    });
    if &c.current.get_untracked() == id {
        let next = c
            .snap
            .with_untracked(|s| s.sections.iter().flat_map(|sec| sec.chats.first()).next().cloned());
        if let Some(n) = next {
            open_chat(c, n);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
            reads: None,
        }
    }

    fn reacted_one() -> Vec<Reaction> {
        vec![Reaction {
            kind: 100102,
            emoji: "👍".into(),
            count: 1,
            mine: true,
            users: vec![],
        }]
    }

    /// The page replaces what was there, but what came or changed while it was on its way stays,
    /// and what was deleted meanwhile does not come back.
    #[test]
    fn a_page_keeps_what_came_or_changed_on_its_way() {
        // Asked for with 10 and 20 there; meanwhile 20 is edited, 30 comes by push, 15 is deleted,
        // and 5, older than the page, was never there.
        let had: std::collections::HashMap<_, _> = [(10, m(10, "a")), (20, m(20, "b"))].into();
        let now = vec![m(10, "a"), m(20, "b edited"), m(30, "new"), m(5, "stray")];
        let page = vec![m(10, "a"), m(15, "gone"), m(20, "b")];
        let deleted: std::collections::VecDeque<_> = [(ChatId("c".into()), 15)].into();
        let out = merge_page(page, Some(25), now, &had, &deleted, &[]);
        let got: Vec<(Timestamp, &str)> = out.iter().map(|m| (m.ts, m.text.as_str())).collect();
        assert_eq!(got, [(10, "a"), (20, "b edited"), (30, "new")]);
        // Pushed while the page was on its way, then edited: the pushed copy stays. A reaction
        // added meanwhile stays, while the page brings the text edited elsewhere before.
        let had: std::collections::HashMap<_, _> = [(20, m(20, "old"))].into();
        let mut reacted = m(20, "old");
        reacted.reactions = reacted_one();
        let now = vec![m(30, "new, edited"), reacted];
        let page = vec![m(20, "fresh"), m(30, "new")];
        let out = merge_page(page, None, now, &had, &Default::default(), &[]);
        let got: Vec<(Timestamp, &str, usize)> =
            out.iter().map(|m| (m.ts, m.text.as_str(), m.reactions.len())).collect();
        assert_eq!(got, [(20, "fresh", 1), (30, "new, edited", 0)]);
        // An edit pushed while the first page was on its way comes without reactions or a sequence
        // number: the edited text stays, they come from the page.
        let mut paged = m(30, "new");
        paged.reactions = reacted_one();
        paged.seq_no = 7;
        let out = merge_page(
            vec![paged.clone()],
            None,
            vec![m(30, "new, edited")],
            &Default::default(),
            &Default::default(),
            &[],
        );
        let got: Vec<(&str, usize, u64)> = out
            .iter()
            .map(|m| (m.text.as_str(), m.reactions.len(), m.seq_no))
            .collect();
        assert_eq!(got, [("new, edited", 1, 7)]);
        // Its last reaction taken off by a push meanwhile: none, not the page's.
        let out = merge_page(
            vec![paged],
            None,
            vec![m(30, "new, edited")],
            &Default::default(),
            &Default::default(),
            &[(ChatId("c".into()), 30, vec![])],
        );
        assert!(out[0].reactions.is_empty());
        // Set by a push before the message itself came: those, not the page's (none here).
        let out = merge_page(
            vec![m(30, "new")],
            None,
            vec![m(30, "new, edited")],
            &Default::default(),
            &Default::default(),
            &[(ChatId("c".into()), 30, reacted_one())],
        );
        assert_eq!(out[0].reactions.len(), 1);
        // A deleted record newer than any message still bounds the page: an older stray stays out.
        let out = merge_page(
            vec![],
            Some(40),
            vec![m(30, "older")],
            &Default::default(),
            &Default::default(),
            &[],
        );
        assert!(out.is_empty());
    }

    #[test]
    fn older_retry_pause_grows_to_half_a_minute() {
        let secs: Vec<u64> = (1..=8).map(|n| older_retry_pause(n).as_secs()).collect();
        assert_eq!(secs, [1, 2, 4, 8, 16, 30, 30, 30]);
        assert_eq!(older_retry_pause(u32::MAX).as_secs(), 30);
    }
}
