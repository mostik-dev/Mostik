//! Navigation, as in Slack: a chat comes back as the user left it. What lies over it on the right
//! (its thread, a profile, its details: [`Pane`]), where its feed and its thread were scrolled and
//! the search made in it are kept while the user is elsewhere, for the chats visited last.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use leptos::prelude::*;
use mostik_core::*;

use crate::app::{Ctx, DetailsTab, Pane, ViewMode};
use crate::bridge;

/// How many chats [`Memory`] keeps: the one visited longest ago goes first.
const KEPT: usize = 50;

/// How many threads of a chat keep where they were left: the one left longest ago goes first.
const THREADS_KEPT: usize = 30;

/// Where a thread was left: at its bottom, following new replies, or with message `ts` this far
/// below the top of the view.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Spot {
    Bottom,
    At(Timestamp, f64),
}

/// What the server found for a search: the words, the filter and the organization it was asked
/// with, the messages and the people.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Found {
    pub query: String,
    pub filter: bridge::SearchFilter,
    pub org: Option<u64>,
    pub messages: Vec<Message>,
    pub people: Vec<User>,
    /// The messages are of other forms of the words, and more of them may be there than came: the
    /// words are asked for again, not answered by these.
    pub partial: bool,
}

impl Found {
    /// Whether these are the results for the words `query` (as typed, in any case) with `filter`
    /// in organization `org`: those of another organization are not.
    pub fn answers(&self, query: &str, filter: &bridge::SearchFilter, org: Option<u64>) -> bool {
        self.query.to_lowercase() == query.to_lowercase() && self.filter == *filter && self.org == org
    }
}

/// The search of the top bar as the user left it in a chat.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Search {
    pub query: String,
    pub filter: bridge::SearchFilter,
    pub found: Found,
    /// The result picked with the arrows, by what it is: results that came meanwhile move it.
    pub selected: Option<String>,
    /// How far the results were scrolled, and the result at the top of the view with how far below
    /// the top it was: they go back to it, wherever results that came meanwhile put it.
    pub top: i32,
    pub at: Option<(String, f64)>,
    /// The results were open as the user left: they open again on the way back.
    pub open: bool,
}

impl Search {
    /// Nothing to come back to: no words, no filter.
    fn is_empty(&self) -> bool {
        self.query.trim().is_empty() && self.filter.is_empty()
    }
}

/// What a chat keeps while the user is elsewhere.
#[derive(Clone, Debug, Default, PartialEq)]
struct ChatView {
    /// Where its feed was left: the message at the top of the view and how far below the top it
    /// started; none at the bottom.
    feed: Option<(Timestamp, f64)>,
    /// Where its threads were left, by their parents, the latest last.
    threads: Vec<(Timestamp, Spot)>,
    /// What lay over it as it was left; none while it is open (that is `Ctx::panes`).
    panes: Vec<Pane>,
    search: Option<Search>,
    /// Its details' member list as left: the words it was filtered by and how far it was scrolled.
    members: Option<(String, i32)>,
}

/// The chats visited last with what each keeps, the latest last.
#[derive(Default)]
struct Memory(Vec<(ChatId, ChatView)>);

impl Memory {
    fn get(&self, id: &ChatId) -> Option<&ChatView> {
        self.0.iter().find(|(chat, _)| chat == id).map(|(_, view)| view)
    }

    /// Has every place kept within a message at the start of it.
    fn reset_offsets(&mut self) {
        for (_, view) in &mut self.0 {
            let threads = view.threads.iter_mut().filter_map(|(_, spot)| match spot {
                Spot::At(_, offset) => Some(offset),
                Spot::Bottom => None,
            });
            for offset in threads.chain(view.feed.as_mut().map(|(_, offset)| offset)) {
                *offset = offset.max(0.0);
            }
        }
    }

    /// What chat `id` keeps, the latest visited now: past [`KEPT`] chats, the one visited longest
    /// ago is forgotten.
    fn entry(&mut self, id: &ChatId) -> &mut ChatView {
        if let Some(at) = self.0.iter().position(|(chat, _)| chat == id) {
            let kept = self.0.remove(at);
            self.0.push(kept);
        } else {
            if self.0.len() >= KEPT {
                self.0.remove(0);
            }
            self.0.push((id.clone(), ChatView::default()));
        }
        let last = self.0.len() - 1;
        &mut self.0[last].1
    }

    fn forget(&mut self, id: &ChatId) {
        self.0.retain(|(chat, _)| chat != id);
    }

    /// The user goes from chat `from` (none at start), with `leaving` over it, to chat `to`:
    /// returns what lay over `to` as it was left.
    fn switch(&mut self, from: Option<&ChatId>, leaving: Vec<Pane>, to: &ChatId) -> Vec<Pane> {
        if let Some(from) = from {
            self.entry(from).panes = left(leaving);
        }
        std::mem::take(&mut self.entry(to).panes)
    }

    /// Keeps `search` as chat `id`'s, or forgets the one it had when there is nothing to come back to.
    fn keep_search(&mut self, id: &ChatId, search: Search) {
        if !search.is_empty() {
            self.entry(id).search = Some(search);
        } else if let Some(view) = self.0.iter_mut().find(|(chat, _)| chat == id) {
            view.1.search = None;
        }
    }

    /// Message `ts` of chat `chat` is gone: a thread of it left open there closes.
    fn thread_gone(&mut self, chat: &ChatId, ts: Timestamp) {
        if let Some((_, view)) = self.0.iter_mut().find(|(id, _)| id == chat)
            && Pane::thread(&view.panes) == Some(ts)
        {
            view.panes.retain(|p| !matches!(p, Pane::Thread(_)));
        }
        self.forget_spot(chat, ts);
    }

    /// Where the thread of message `parent` of chat `chat` was left is forgotten.
    fn forget_spot(&mut self, chat: &ChatId, parent: Timestamp) {
        if let Some((_, view)) = self.0.iter_mut().find(|(id, _)| id == chat) {
            view.threads.retain(|(of, _)| *of != parent);
        }
    }

    /// Messages of chat `chat` are gone (message `ts` with the replies of its thread, or all of them
    /// with the chat): no search kept shows them any more.
    fn forget_found(&mut self, chat: &ChatId, ts: Option<Timestamp>) {
        for (_, view) in &mut self.0 {
            if let Some(search) = &mut view.search {
                search
                    .found
                    .messages
                    .retain(|m| &m.chat_id != chat || ts.is_some_and(|ts| m.ts != ts && m.thread_parent != Some(ts)));
            }
        }
    }

    fn take_search(&mut self, id: &ChatId) -> Option<Search> {
        self.0
            .iter_mut()
            .find(|(chat, _)| chat == id)
            .and_then(|(_, view)| view.search.take())
    }
}

/// What takes where a list on screen is, by its number (see [`on_leaving`]).
type Measure = (u64, Rc<dyn Fn()>);

thread_local! {
    static MEMORY: RefCell<Memory> = RefCell::default();
    /// What takes where each list on screen is (the feed, the thread pane): run as the user leaves
    /// it, while it is still on screen, since its last scroll event may not have come.
    static MEASURES: RefCell<Vec<Measure>> = RefCell::default();
    static MEASURE: Cell<u64> = const { Cell::new(0) };
    /// What is open has just changed and is not drawn yet: the lists on screen are still those of
    /// what was left, and taking them again would put them down as what is open now.
    static MOVING: Cell<bool> = const { Cell::new(false) };
}

/// Has `measure` take where a list on screen is as the user leaves it; returns the number for
/// [`unmeasured`] once the list is gone.
pub fn on_leaving(measure: impl Fn() + 'static) -> u64 {
    let n = MEASURE.get() + 1;
    MEASURE.set(n);
    MEASURES.with_borrow_mut(|m| m.push((n, Rc::new(measure))));
    n
}

/// The list of [`on_leaving`] number `n` is gone.
pub fn unmeasured(n: u64) {
    MEASURES.with_borrow_mut(|m| m.retain(|(of, _)| *of != n));
}

/// Takes where the lists on screen are: the user is leaving them, for another chat or a pane over
/// the thread. Once for what is open: not again till the next one is drawn.
pub(super) fn measure() {
    if MOVING.replace(true) {
        return;
    }
    let all: Vec<Rc<dyn Fn()>> = MEASURES.with_borrow(|m| m.iter().map(|(_, f)| f.clone()).collect());
    for f in all {
        f();
    }
    set_timeout(|| MOVING.set(false), std::time::Duration::ZERO);
}

/// `panes` with `pane` opened over them. A thread takes the place of everything, as the right pane
/// shows one thread. A profile takes the place of one on top: one person's profile leads to
/// another's. The details take the place of those open and of what was opened from them.
fn open_over(panes: &mut Vec<Pane>, pane: Pane) {
    match pane {
        Pane::Thread(_) => panes.clear(),
        Pane::Profile(_) => {
            if matches!(panes.last(), Some(Pane::Profile(_))) {
                panes.pop();
            }
        }
        Pane::Details(_) => {
            if let Some(at) = panes.iter().position(|p| matches!(p, Pane::Details(_))) {
                panes.truncate(at);
            }
        }
    }
    panes.push(pane);
}

/// `panes` as a chat keeps them when the user leaves it: without the details dialog on top, which
/// leaving closes.
fn left(mut panes: Vec<Pane>) -> Vec<Pane> {
    if matches!(panes.last(), Some(Pane::Details(_))) {
        panes.pop();
    }
    panes
}

/// Closes the last of `panes` that is `which`: what is under it shows again. Where it was.
fn close_last(panes: &mut Vec<Pane>, which: impl Fn(&Pane) -> bool) -> Option<usize> {
    let at = panes.iter().rposition(which)?;
    panes.remove(at);
    Some(at)
}

/// Opens `pane` over what lies over the current chat, and over a page of the Home view shown: where the
/// thread under it is is kept first.
fn open(c: Ctx, pane: Pane) {
    measure();
    c.panes.update(|p| open_over(p, pane));
    let below = c.panes.with_untracked(Vec::len).saturating_sub(1);
    c.panes_under.update(|n| *n = below.min(*n));
}

/// Closes the last pane that is `which`: what is under it shows again, a page of the Home view too.
fn close(c: Ctx, which: impl Fn(&Pane) -> bool) {
    let at = c.panes.try_update(|p| close_last(p, which)).flatten();
    if at.is_some_and(|at| at < c.panes_under.get_untracked()) {
        c.panes_under.update(|n| *n -= 1);
    }
}

/// Shows `page` of the Home view, as the user chose it: over a thread or profile left open, where there is
/// no room beside it. That stays with its chat and shows again there, as when the user goes to another chat.
pub fn show_page(c: Ctx, page: ViewMode) {
    page_over_panes(c);
    c.view.set(page);
}

/// The page of the Home view shown goes over what lies over the chat (see [`show_page`]).
pub fn page_over_panes(c: Ctx) {
    measure();
    c.panes_under.set(c.panes.with_untracked(Vec::len));
}

/// Opens a person's profile over the thread or the details, which come back when it closes.
pub(super) fn open_profile(c: Ctx, user: UserId) {
    open(c, Pane::Profile(user));
}

/// The details of the current chat, on tab `tab` (with adding people open for
/// [`DetailsTab::AddPeople`]). Opened anew, their member list starts unfiltered at its top.
pub fn open_details(c: Ctx, tab: DetailsTab) {
    if c.details.with_untracked(Option::is_none) {
        keep_members(&c.current.get_untracked(), None);
    }
    open(c, Pane::Details(tab));
}

/// "×" of the profile, or Esc: back to what is under it, read once it shows (see `chats::Front`).
pub fn close_profile(c: Ctx) {
    close(c, |p| matches!(p, Pane::Profile(_)));
}

/// Closes the details dialog: back to what is under it.
pub fn close_details(c: Ctx) {
    close(c, |p| matches!(p, Pane::Details(_)));
}

/// The thread of message `parent` of the current chat, opened by the user: in place of what the
/// right pane shows, which keeps where it was.
pub(super) fn show_thread(c: Ctx, parent: Timestamp) {
    open(c, Pane::Thread(parent));
}

/// "×" of the thread pane: the thread closes, and stays closed when the user comes back to the chat.
/// Opened again, it goes on where it was.
pub fn close_thread(c: Ctx) {
    measure();
    drop_thread(c);
}

/// The current chat's thread closes, with anything over it staying open.
pub(super) fn drop_thread(c: Ctx) {
    if c.thread.with_untracked(Option::is_none) {
        return;
    }
    close(c, |p| matches!(p, Pane::Thread(_)));
}

/// Nothing over the current chat: the chat itself is wanted, which in a narrow window a pane covers.
pub(super) fn close_all(c: Ctx) {
    measure();
    c.panes.set(vec![]);
}

/// Whether the details dialog is on top, over the chat's messages and its thread.
pub(super) fn details_on_top(c: Ctx) -> bool {
    c.panes.with_untracked(|p| matches!(p.last(), Some(Pane::Details(_))))
}

/// The thread in front of the user: not one a profile, the details or a page of the Home view are over.
pub fn visible_thread(c: Ctx) -> Option<Timestamp> {
    if c.pane_under.get_untracked() {
        return None;
    }
    c.panes.with_untracked(|p| in_front(p))
}

/// The thread of `panes` in front of the user: the top one.
fn in_front(panes: &[Pane]) -> Option<Timestamp> {
    match panes.last() {
        Some(Pane::Thread(ts)) => Some(*ts),
        _ => None,
    }
}

/// The user goes from chat `from` to chat `to`: what lies over `from` is kept for coming back to
/// it, and returned is what lay over `to` as it was left, but for a thread whose parent has gone
/// meanwhile.
pub(super) fn switch(c: Ctx, from: &ChatId, to: &ChatId) -> Vec<Pane> {
    let leaving = c.panes.get_untracked();
    let from = c.snap.with_untracked(|s| s.chat(from).is_some()).then_some(from);
    let mut back = MEMORY.with_borrow_mut(|m| m.switch(from, leaving, to));
    if let Some(parent) = Pane::thread(&back) {
        let there = c.snap.with_untracked(|s| {
            s.messages
                .iter()
                .any(|m| &m.chat_id == to && m.ts == parent && m.thread_parent.is_none())
        });
        if !there {
            back.retain(|p| !matches!(p, Pane::Thread(_)));
            forget_thread_spot(to, parent);
        }
    }
    back
}

/// The thread left open in chat `id`, which is not the current one.
pub(super) fn left_thread(id: &ChatId) -> Option<Timestamp> {
    MEMORY.with_borrow(|m| m.get(id).and_then(|view| Pane::thread(&view.panes)))
}

/// Message `ts` of chat `chat` is gone: the thread of it closes, open or left open.
pub(super) fn thread_gone(c: Ctx, chat: &ChatId, ts: Timestamp) {
    if c.current.with_untracked(|cur| cur == chat) {
        if c.thread.get_untracked() == Some(ts) {
            drop_thread(c);
        }
        return forget_thread_spot(chat, ts);
    }
    MEMORY.with_borrow_mut(|m| m.thread_gone(chat, ts));
}

/// Chat `id` is gone: nothing of it is kept, and no search kept elsewhere shows its messages.
pub(super) fn forget(id: &ChatId) {
    MEMORY.with_borrow_mut(|m| {
        m.forget(id);
        m.forget_found(id, None);
    });
}

/// Message `ts` of chat `chat` is gone: no search kept shows it.
pub(super) fn message_gone(chat: &ChatId, ts: Timestamp) {
    MEMORY.with_borrow_mut(|m| m.forget_found(chat, Some(ts)));
}

/// The member list of chat `id`'s details as it was left: the words it was filtered by and how far
/// it was scrolled.
pub fn members_view(id: &ChatId) -> Option<(String, i32)> {
    MEMORY.with_borrow(|m| m.get(id).and_then(|view| view.members.clone()))
}

/// Keeps the member list of chat `id`'s details as it is now, or forgets it with `None`.
pub fn keep_members(id: &ChatId, members: Option<(String, i32)>) {
    if id.0.is_empty() {
        return;
    }
    MEMORY.with_borrow_mut(|m| {
        if members.is_some() || m.get(id).is_some_and(|view| view.members.is_some()) {
            m.entry(id).members = members;
        }
    });
}

/// The rows of every list have got other heights: a place within a message is not the same in it, which begins at the top
/// of the view then.
pub fn rows_changed() {
    MEMORY.with_borrow_mut(Memory::reset_offsets);
}

/// Where the feed of chat `id` was left: none at its bottom.
pub fn feed_spot(id: &ChatId) -> Option<(Timestamp, f64)> {
    MEMORY.with_borrow(|m| m.get(id).and_then(|view| view.feed))
}

/// Keeps where the feed of chat `id` is: `None` at its bottom.
pub fn keep_feed_spot(id: &ChatId, spot: Option<(Timestamp, f64)>) {
    if id.0.is_empty() {
        return;
    }
    MEMORY.with_borrow_mut(|m| {
        if spot.is_some() || m.get(id).is_some_and(|view| view.feed.is_some()) {
            m.entry(id).feed = spot;
        }
    });
}

thread_local! {
    /// The chat whose feed follows its bottom, being near it, without showing its very end: the last
    /// messages may be out of view.
    static SHORT_OF_END: RefCell<Option<ChatId>> = const { RefCell::new(None) };
}

/// Keeps whether the feed of chat `id`, the open one, is `short` of its very end though it follows it.
pub fn keep_short_of_end(id: &ChatId, short: bool) {
    SHORT_OF_END.with_borrow_mut(|s| {
        if short {
            *s = Some(id.clone());
        } else if s.as_ref() == Some(id) {
            *s = None;
        }
    });
}

/// Whether the feed of chat `id` is at its bottom: what comes shows at once, and what is there has been
/// in view.
pub(super) fn feed_at_end(id: &ChatId) -> bool {
    feed_spot(id).is_none() && SHORT_OF_END.with_borrow(|s| s.as_ref() != Some(id))
}

/// Whether the thread of message `parent` of chat `id` is at its bottom, as far as known.
pub(super) fn thread_at_end(id: &ChatId, parent: Timestamp) -> bool {
    !matches!(thread_spot(id, parent), Some(Spot::At(..)))
}

/// Whether the thread of message `parent` of chat `id` is known to be at its bottom: its last reply in view.
pub(super) fn thread_at_bottom(id: &ChatId, parent: Timestamp) -> bool {
    matches!(thread_spot(id, parent), Some(Spot::Bottom))
}

/// Where the thread of message `parent` of chat `id` was left, if it was.
pub fn thread_spot(id: &ChatId, parent: Timestamp) -> Option<Spot> {
    MEMORY.with_borrow(|m| {
        let view = m.get(id)?;
        view.threads.iter().find(|(of, _)| *of == parent).map(|(_, spot)| *spot)
    })
}

/// Keeps where the thread of message `parent` of chat `id` is.
pub fn keep_thread_spot(id: &ChatId, parent: Timestamp, spot: Spot) {
    if !id.0.is_empty() {
        MEMORY.with_borrow_mut(|m| {
            let threads = &mut m.entry(id).threads;
            threads.retain(|(of, _)| *of != parent);
            if threads.len() >= THREADS_KEPT {
                threads.remove(0);
            }
            threads.push((parent, spot));
        });
    }
}

/// Where the thread of message `parent` of chat `id` was left does not count: it is gone, or it goes to
/// a reply jumped to.
pub(super) fn forget_thread_spot(id: &ChatId, parent: Timestamp) {
    MEMORY.with_borrow_mut(|m| m.forget_spot(id, parent));
}

/// Keeps the search the user leaves chat `id` with, if there is one to come back to.
pub fn keep_search(c: Ctx, id: &ChatId, search: Search) {
    if c.snap.with_untracked(|s| s.chat(id).is_some()) {
        MEMORY.with_borrow_mut(|m| m.keep_search(id, search));
    }
}

/// The search left in chat `id`, taken to show it again.
pub fn take_search(id: &ChatId) -> Option<Search> {
    MEMORY.with_borrow_mut(|m| m.take_search(id))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chat(id: &str) -> ChatId {
        ChatId(id.into())
    }

    fn user(id: &str) -> Pane {
        Pane::Profile(UserId(id.into()))
    }

    /// With rows of other heights a chat left within a message is gone back to at its start.
    #[test]
    fn a_place_within_a_message_goes_to_its_start() {
        let a = chat("rows");
        keep_feed_spot(&a, Some((5, -200.0)));
        keep_thread_spot(&a, 7, Spot::At(8, -30.0));
        keep_thread_spot(&a, 9, Spot::At(10, 12.0));
        rows_changed();
        assert_eq!(feed_spot(&a), Some((5, 0.0)));
        assert_eq!(
            (thread_spot(&a, 7), thread_spot(&a, 9)),
            (Some(Spot::At(8, 0.0)), Some(Spot::At(10, 12.0)))
        );
    }

    /// Near the bottom the feed follows it, but what is below the view is not at its end yet.
    #[test]
    fn a_feed_short_of_its_end_is_not_at_it() {
        let (a, b) = (chat("short-a"), chat("short-b"));
        assert!(feed_at_end(&a));
        keep_short_of_end(&a, true);
        assert!(!feed_at_end(&a) && feed_at_end(&b));
        // Another chat's feed says nothing of this one.
        keep_short_of_end(&b, false);
        assert!(!feed_at_end(&a));
        keep_short_of_end(&a, false);
        assert!(feed_at_end(&a));
    }

    /// In a narrow window a page of the Home view goes over the thread left open in the chat, which is not
    /// read meanwhile; what is opened from the page goes over it, and the thread comes back with the chat.
    #[test]
    fn a_page_chosen_goes_over_the_thread_where_there_is_no_room() {
        let c = crate::ops::test_ctx();
        let layout = || {
            (
                c.pane_full.get_untracked(),
                c.pane_under.get_untracked(),
                visible_thread(c),
            )
        };
        // No lists to measure, nor a browser's timer to wait for.
        MOVING.set(true);
        c.win_w.set(1040.0);
        show_thread(c, 5);
        assert_eq!(layout(), (true, false, Some(5)));
        for page in [ViewMode::Drafts, ViewMode::Threads, ViewMode::PluginChat] {
            show_page(c, page);
            assert_eq!(layout(), (false, true, None));
        }
        // Beside it where there is room.
        c.win_w.set(1600.0);
        assert_eq!(layout(), (false, false, Some(5)));
        c.win_w.set(1040.0);
        // A profile opened from the page, and closed: the page again.
        open_profile(c, UserId("a".into()));
        assert_eq!(layout(), (true, false, None));
        close_profile(c);
        assert_eq!(layout(), (false, true, None));
        // Back in the chat, its thread shows as it was left.
        c.view.set(ViewMode::Home);
        assert_eq!(layout(), (true, false, Some(5)));
        // One opened from "Threads" goes over that page, till it is chosen again or the thread closes.
        show_page(c, ViewMode::Threads);
        show_thread(c, 5);
        assert_eq!(layout(), (true, false, Some(5)));
        show_page(c, ViewMode::Threads);
        assert_eq!(layout(), (false, true, None));
        show_thread(c, 7);
        close_thread(c);
        assert_eq!(layout(), (false, false, None));
        // The thread under a profile goes (its message is deleted): the profile stays over the page.
        show_thread(c, 7);
        show_page(c, ViewMode::Drafts);
        open_profile(c, UserId("a".into()));
        drop_thread(c);
        assert_eq!(layout(), (true, false, None));
    }

    /// Each pane opened goes over the one before, and closing it shows that one again.
    #[test]
    fn closing_a_pane_goes_back_to_the_one_under_it() {
        let mut panes = vec![];
        open_over(&mut panes, Pane::Thread(10));
        open_over(&mut panes, user("alice"));
        assert_eq!(Pane::profile(&panes), Some(UserId("alice".into())));
        assert_eq!(Pane::thread(&panes), Some(10));
        close_last(&mut panes, |p| matches!(p, Pane::Profile(_)));
        assert_eq!(panes, [Pane::Thread(10)]);
        // The thread, its details, a member's profile: closed one by one, back to the thread.
        open_over(&mut panes, Pane::Details(DetailsTab::Members));
        open_over(&mut panes, user("bob"));
        assert_eq!(Pane::details(&panes), Some(DetailsTab::Members));
        assert_eq!(Pane::profile(&panes), Some(UserId("bob".into())));
        close_last(&mut panes, |p| matches!(p, Pane::Profile(_)));
        assert_eq!(panes, [Pane::Thread(10), Pane::Details(DetailsTab::Members)]);
        close_last(&mut panes, |p| matches!(p, Pane::Details(_)));
        assert_eq!(panes, [Pane::Thread(10)]);
    }

    #[test]
    fn panes_replace_their_like_and_stay_few() {
        // A profile opened from a profile takes its place.
        let mut panes = vec![Pane::Thread(1), user("a")];
        open_over(&mut panes, user("b"));
        assert_eq!(panes, [Pane::Thread(1), user("b")]);
        // The details opened again take the place of those open and of what was opened from them.
        open_over(&mut panes, Pane::Details(DetailsTab::About));
        open_over(&mut panes, user("c"));
        open_over(&mut panes, Pane::Details(DetailsTab::Members));
        assert_eq!(panes, [Pane::Thread(1), user("b"), Pane::Details(DetailsTab::Members)]);
        // A thread takes the place of everything.
        open_over(&mut panes, Pane::Thread(2));
        assert_eq!(panes, [Pane::Thread(2)]);
        // However they are opened, there are never more than four.
        let mut panes = vec![Pane::Thread(1)];
        for i in 0..20 {
            open_over(&mut panes, user(&i.to_string()));
            open_over(&mut panes, Pane::Details(DetailsTab::About));
        }
        assert!(panes.len() <= 4);
    }

    /// A chat comes back with its thread, profile and details as left; the details dialog on top
    /// closes as the user leaves.
    #[test]
    fn each_chat_comes_back_with_its_own_panes() {
        let mut m = Memory::default();
        let (a, b) = (chat("a"), chat("b"));
        assert!(m.switch(None, vec![], &a).is_empty());
        // A with thread 1 → B, where thread 2 opens → A again: thread 1, and B keeps thread 2.
        assert!(m.switch(Some(&a), vec![Pane::Thread(1)], &b).is_empty());
        assert_eq!(m.switch(Some(&b), vec![Pane::Thread(2)], &a), [Pane::Thread(1)]);
        assert_eq!(
            m.switch(Some(&a), vec![Pane::Thread(1), user("x")], &b),
            [Pane::Thread(2)]
        );
        // A profile over the thread comes back over it.
        assert_eq!(m.switch(Some(&b), vec![], &a), [Pane::Thread(1), user("x")]);
        // A thread closed on purpose stays closed.
        assert!(m.switch(Some(&a), vec![], &b).is_empty());
        assert!(m.switch(Some(&b), vec![], &a).is_empty());
        // The details on top close; under a profile opened from them, they stay.
        let details = Pane::Details(DetailsTab::Members);
        m.switch(Some(&a), vec![Pane::Thread(1), details.clone()], &b);
        assert_eq!(m.switch(Some(&b), vec![], &a), [Pane::Thread(1)]);
        m.switch(Some(&a), vec![details.clone(), user("y")], &b);
        assert_eq!(m.switch(Some(&b), vec![], &a), [details, user("y")]);
    }

    #[test]
    fn the_chats_visited_longest_ago_are_forgotten() {
        let mut m = Memory::default();
        for i in 0..KEPT + 5 {
            m.entry(&chat(&i.to_string())).feed = Some((i as Timestamp, 0.0));
        }
        assert_eq!(m.0.len(), KEPT);
        assert!(m.get(&chat("4")).is_none());
        assert!(m.get(&chat("5")).is_some());
        // A chat visited again is the latest: the next one to go is another.
        m.entry(&chat("5"));
        m.entry(&chat("new"));
        assert!(m.get(&chat("5")).is_some() && m.get(&chat("6")).is_none());
        m.forget(&chat("5"));
        assert!(m.get(&chat("5")).is_none());
    }

    /// A chat's feed keeps where it was left, and so does each of its threads.
    #[test]
    fn where_lists_were_left_is_kept_per_chat_and_thread() {
        let (a, b) = (chat("a"), chat("b"));
        keep_feed_spot(&a, Some((100, -12.0)));
        keep_thread_spot(&a, 7, Spot::At(9, 30.0));
        keep_thread_spot(&b, 8, Spot::Bottom);
        assert_eq!(feed_spot(&a), Some((100, -12.0)));
        assert_eq!(feed_spot(&b), None);
        assert_eq!(thread_spot(&a, 7), Some(Spot::At(9, 30.0)));
        assert_eq!(thread_spot(&a, 8), None);
        assert_eq!(thread_spot(&b, 8), Some(Spot::Bottom));
        // Another thread opened in its place does not take the first one's.
        keep_thread_spot(&a, 8, Spot::Bottom);
        keep_thread_spot(&a, 7, Spot::At(11, 5.0));
        assert_eq!(thread_spot(&a, 7), Some(Spot::At(11, 5.0)));
        assert_eq!(thread_spot(&a, 8), Some(Spot::Bottom));
        // At the bottom again: nothing kept.
        keep_feed_spot(&a, None);
        assert_eq!(feed_spot(&a), None);
        forget_thread_spot(&a, 7);
        assert_eq!(thread_spot(&a, 7), None);
        assert_eq!(thread_spot(&a, 8), Some(Spot::Bottom));
        for parent in 100..100 + THREADS_KEPT as Timestamp {
            keep_thread_spot(&a, parent, Spot::Bottom);
        }
        assert_eq!(thread_spot(&a, 8), None);
        assert_eq!(thread_spot(&a, 100), Some(Spot::Bottom));
        // A chat gone takes everything with it.
        forget(&b);
        assert_eq!(thread_spot(&b, 8), None);
    }

    /// A thread left open in a chat closes with its parent deleted meanwhile, not with another message.
    #[test]
    fn a_thread_left_open_closes_with_its_parent() {
        let mut m = Memory::default();
        let a = chat("a");
        m.switch(Some(&a), vec![Pane::Thread(5), user("x")], &chat("b"));
        m.entry(&a).threads = vec![(5, Spot::Bottom)];
        m.thread_gone(&a, 6);
        assert_eq!(m.get(&a).map(|v| v.panes.len()), Some(2));
        m.thread_gone(&a, 5);
        assert_eq!(m.get(&a).map(|v| v.panes.clone()), Some(vec![user("x")]));
        assert_eq!(m.get(&a).map(|v| v.threads.len()), Some(0));
    }

    /// Only a thread nothing is over is in front of the user: its replies are read as they come.
    #[test]
    fn a_thread_under_a_profile_or_the_details_is_not_in_front() {
        assert_eq!(in_front(&[Pane::Thread(1)]), Some(1));
        assert_eq!(in_front(&[Pane::Thread(1), user("x")]), None);
        assert_eq!(in_front(&[Pane::Thread(1), Pane::Details(DetailsTab::About)]), None);
        assert_eq!(in_front(&[]), None);
    }

    /// A search kept in a chat no longer shows a message deleted since, nor those of a chat the user
    /// has left.
    #[test]
    fn a_search_kept_loses_what_is_gone() {
        let mut m = Memory::default();
        let found = |chat_id: &str, ts| Message {
            chat_id: chat(chat_id),
            ts,
            author: UserId("u".into()),
            text: "deploy".into(),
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
        };
        let reply = |chat_id: &str, ts, parent| Message {
            thread_parent: Some(parent),
            ..found(chat_id, ts)
        };
        let search = Search {
            query: "deploy".into(),
            found: Found {
                query: "deploy".into(),
                messages: vec![found("a", 1), found("b", 2), found("b", 3), reply("b", 4, 2)],
                ..Default::default()
            },
            ..Default::default()
        };
        m.keep_search(&chat("a"), search);
        m.forget_found(&chat("b"), Some(2));
        let left = |m: &mut Memory| -> Vec<Timestamp> {
            let kept = m.take_search(&chat("a")).unwrap();
            let ts = kept.found.messages.iter().map(|x| x.ts).collect();
            m.keep_search(&chat("a"), kept);
            ts
        };
        assert_eq!(left(&mut m), [1, 3]);
        m.forget_found(&chat("b"), None);
        assert_eq!(left(&mut m), [1]);
    }

    /// Results found in one organization do not answer the same words in another.
    #[test]
    fn found_results_are_of_their_words_filter_and_organization() {
        let found = Found {
            query: "Deploy".into(),
            org: Some(1),
            ..Default::default()
        };
        assert!(found.answers("deploy", &Default::default(), Some(1)));
        assert!(!found.answers("deploy", &Default::default(), Some(2)));
        assert!(!found.answers("deploy", &Default::default(), None));
        let important = bridge::SearchFilter {
            important: true,
            ..Default::default()
        };
        assert!(!found.answers("deploy", &important, Some(1)));
    }

    /// The search comes back once, as left; one emptied on purpose does not.
    #[test]
    fn a_search_comes_back_to_the_chat_it_was_made_in() {
        let mut m = Memory::default();
        let a = chat("a");
        let search = Search {
            query: "deploy".into(),
            selected: Some("m:b:3".into()),
            top: 120,
            at: Some(("m:b:3".into(), -4.0)),
            open: true,
            ..Default::default()
        };
        m.keep_search(&a, search.clone());
        assert_eq!(m.take_search(&chat("b")), None);
        assert_eq!(m.take_search(&a), Some(search.clone()));
        assert_eq!(m.take_search(&a), None);
        m.keep_search(&a, search);
        m.keep_search(&a, Search::default());
        assert_eq!(m.take_search(&a), None);
        // A filter alone is a search too.
        let important = Search {
            filter: bridge::SearchFilter {
                important: true,
                ..Default::default()
            },
            ..Default::default()
        };
        m.keep_search(&a, important.clone());
        assert_eq!(m.take_search(&a), Some(important));
    }
}
