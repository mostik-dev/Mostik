//! Which replies of a thread are loaded. Telemost gives a thread in pages, the latest one first, so
//! what is loaded of a long thread is one or more stretches, each with no reply missing in it and
//! replies missing around it: the latest ones, those around a reply jumped to, those loaded before
//! the connection was lost. The pane shows one stretch, which grows at either end page by page till
//! it meets the next one: two stretches are never shown as if nothing were missing between them.

use std::collections::{HashMap, VecDeque};

use mostik_core::*;

use crate::bridge::{HistoryPage, Page};

use super::chats::Reactions;
use super::nav::Spot;
use super::threads::Thread;
use super::unread::Part;

/// An end of the replies shown, where the next page comes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum End {
    Older,
    Newer,
}

/// Replies loaded with none missing in between: those from time `from` to time `to`, both included.
/// From 0 when the thread starts with them, to [`Timestamp::MAX`] when they go on to the present:
/// the pushes of this connection add to them.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct Stretch {
    pub from: Timestamp,
    pub to: Timestamp,
}

impl Stretch {
    fn holds(self, ts: Timestamp) -> bool {
        self.from <= ts && ts <= self.to
    }

    /// Whether nothing can be missing between the two: they overlap or one goes on from the other.
    fn meets(self, other: Stretch) -> bool {
        self.from <= other.to.saturating_add(1) && other.from <= self.to.saturating_add(1)
    }
}

/// What `page`, asked for as `asked` over this connection, says is loaded: every reply of the thread
/// in that time is in the page or gone. Its ends are its records, deleted ones included. A page that
/// ends with the latest reply goes on with the pushes.
pub(super) fn covered(asked: Page, page: &HistoryPage) -> Stretch {
    let times = || page.messages.iter().map(|m| m.ts);
    let oldest = page.oldest.or_else(|| times().min());
    let newest = page.newest.or_else(|| times().max());
    match asked {
        Page::Latest => Stretch {
            from: oldest.filter(|_| page.more).unwrap_or(0),
            to: Timestamp::MAX,
        },
        // Nothing older than asked for: the thread starts here.
        Page::Before(ts) => Stretch {
            from: oldest.filter(|o| page.more && *o < ts).unwrap_or(0),
            to: ts.saturating_sub(1),
        },
        Page::After(ts) => Stretch {
            // The page has the last record before the time asked for, if there is one.
            from: match oldest {
                Some(oldest) if oldest <= ts => oldest,
                Some(_) => 0,
                None => ts.saturating_add(1),
            },
            to: newest.filter(|n| page.more && *n > ts).unwrap_or(Timestamp::MAX),
        },
    }
}

/// The replies of a thread with a page of them in, given those there `now`: the page replaces those
/// in the time it covers, `new`, as [`apply::merge_page`] does for a feed (one it no longer has was
/// deleted), and the others stay.
pub(super) fn merge_replies(
    page: Vec<Message>,
    newest: Option<Timestamp>,
    new: Stretch,
    now: Vec<Message>,
    had: &HashMap<Timestamp, Message>,
    deleted: &VecDeque<(ChatId, Timestamp)>,
    reacted: &[Reactions],
) -> Vec<Message> {
    let (inside, mut out): (Vec<Message>, Vec<Message>) = now.into_iter().partition(|m| new.holds(m.ts));
    out.extend(apply::merge_page(page, newest, inside, had, deleted, reacted));
    out
}

/// How many replies a thread has: all of `replies`, those loaded now, when it is loaded `whole`; else
/// as many as Telemost counted, `told`, as it answered with a page up to the present, its newest
/// record of time `newest`, with those that came after it. None when the page does not say, and the
/// count known stays: so too when a reply of the thread was deleted meanwhile (`raced`), in the page
/// or not, since Telemost's count may have it still.
pub(super) fn total(
    whole: bool,
    told: Option<u32>,
    raced: bool,
    newest: Option<Timestamp>,
    replies: &[Message],
) -> Option<u32> {
    if whole {
        return Some(replies.len() as u32);
    }
    let told = told.filter(|_| !raced)?;
    let came = replies.iter().filter(|m| newest.is_some_and(|n| m.ts > n)).count();
    Some(told.saturating_add(came as u32))
}

/// The thread of `all` to forget when there are too many: the one whose latest page was asked for
/// longest ago, but for those `kept`.
pub(super) fn to_evict(all: &HashMap<Thread, ThreadPages>, kept: impl Fn(&Thread) -> bool) -> Option<Thread> {
    all.iter()
        .filter(|(thread, _)| !kept(thread))
        .min_by_key(|(_, pages)| pages.asked)
        .map(|(thread, _)| thread.clone())
}

/// What is loaded of one thread, what of it the pane shows and which pages are on their way.
#[derive(Clone, Default, PartialEq, Debug)]
pub struct ThreadPages {
    /// In time order, none meeting the next.
    stretches: Vec<Stretch>,
    /// What of them pages of this connection covered, likewise. The rest is from before: a reply
    /// there may have been deleted while offline.
    checked: Vec<Stretch>,
    /// The stretch with this time in it is shown; the latest one when it is in none.
    at: Option<Timestamp>,
    /// The loads on their way, by number: of the latest page, and of the next one at each end of
    /// the stretch shown.
    latest: Option<u64>,
    older: Option<u64>,
    newer: Option<u64>,
    /// The number of the last load of the latest page: the lower, the longer ago.
    asked: u64,
    /// How many replies were deleted since the thread was first loaded ([`total`]).
    deletions: u64,
    /// The time of the last record a page had, deleted ones included.
    pub(super) newest: Timestamp,
}

impl ThreadPages {
    fn shown(&self) -> Option<Stretch> {
        self.at
            .and_then(|ts| self.stretches.iter().find(|s| s.holds(ts)))
            .or(self.stretches.last())
            .copied()
    }

    /// Whether the pane shows the reply of time `ts`, if it is loaded. Before the first page comes,
    /// all there is (a reply that came by push).
    pub fn shows(&self, ts: Timestamp) -> bool {
        self.shown().is_none_or(|s| s.holds(ts))
    }

    /// Whether what is shown ends with the latest replies loaded, where new ones come.
    pub fn at_latest(&self) -> bool {
        self.shown() == self.stretches.last().copied()
    }

    /// Which replies are shown; all of the thread's in the demo (not `live`).
    pub fn part(&self, live: bool) -> Part {
        Part {
            start: match self.shown() {
                _ if !live => 0,
                Some(shown) => shown.from,
                None => Timestamp::MAX,
            },
            latest: !live || self.shows_present(),
        }
    }

    /// Whether the replies up to the present are shown, as of this connection.
    pub(super) fn shows_present(&self) -> bool {
        self.up_to_date() && self.at_latest()
    }

    /// The page to ask for at end `end` of the replies shown; none when nothing is missing there.
    pub(super) fn next(&self, end: End) -> Option<Page> {
        let shown = self.shown()?;
        match end {
            End::Older => (shown.from > 0).then_some(Page::Before(shown.from)),
            End::Newer => (shown.to < Timestamp::MAX).then_some(Page::After(shown.to)),
        }
    }

    /// Where the latest replies loaded start, with none missing up to the present: none before the latest
    /// page has come over this connection.
    pub(super) fn latest_from(&self) -> Option<Timestamp> {
        self.stretches.last().filter(|s| s.to == Timestamp::MAX).map(|s| s.from)
    }

    /// The page before the latest replies loaded, going back toward the start of the thread: none
    /// before the latest page has come over this connection, nor once they reach the start.
    pub(super) fn before_latest(&self) -> Option<Page> {
        let from = self.latest_from()?;
        (from > 0).then_some(Page::Before(from))
    }

    /// The page after the stretch with time `ts` in it, toward the present: none when it goes on to
    /// the present, or `ts` is in none.
    pub(super) fn after(&self, ts: Timestamp) -> Option<Page> {
        let stretch = self.stretches.iter().find(|s| s.holds(ts))?;
        (stretch.to < Timestamp::MAX).then_some(Page::After(stretch.to))
    }

    /// Whether replies are missing at end `end` of those shown.
    pub fn more(&self, end: End) -> bool {
        self.next(end).is_some()
    }

    /// Whether the replies missing at end `end` are on their way: the latest page may bring the
    /// newer ones.
    pub fn loading(&self, end: End) -> bool {
        match end {
            End::Older => self.older.is_some(),
            End::Newer => self.newer.is_some() || (self.latest.is_some() && self.more(End::Newer)),
        }
    }

    /// Whether the latest page came over this connection: pushes have kept the thread up to date.
    pub(super) fn up_to_date(&self) -> bool {
        self.stretches.last().is_some_and(|s| s.to == Timestamp::MAX)
    }

    /// Whether the latest page is on its way.
    pub(super) fn latest_loading(&self) -> bool {
        self.latest.is_some()
    }

    /// Whether every reply of the thread is loaded, over this connection: their number is exact.
    pub fn whole(&self) -> bool {
        let all = Stretch {
            from: 0,
            to: Timestamp::MAX,
        };
        self.checked == [all]
    }

    /// Whether the reply of time `ts`, if it is loaded, is there still: a page of this connection
    /// had it, or it came by push since.
    pub fn checked(&self, ts: Timestamp) -> bool {
        self.checked.iter().any(|s| s.holds(ts))
    }

    /// Whether the reply of time `ts` is loaded, if it is there at all.
    pub(super) fn has(&self, ts: Timestamp) -> bool {
        self.stretches.iter().any(|s| s.holds(ts))
    }

    /// Load `number` of the next page at end `end` begins, unless none is missing there or one is on
    /// its way already.
    pub(super) fn begin(&mut self, end: End, number: u64) -> bool {
        let begins = self.more(end) && !self.loading(end);
        if begins {
            *self.load(end) = Some(number);
        }
        begins
    }

    /// Whether load `number` of the next page at end `end` is still going on.
    pub(super) fn going(&self, end: End, number: u64) -> bool {
        let load = match end {
            End::Older => self.older,
            End::Newer => self.newer,
        };
        load == Some(number)
    }

    /// Load `number` of the next page at end `end` is over.
    pub(super) fn finish(&mut self, end: End, number: u64) {
        if self.going(end, number) {
            *self.load(end) = None;
        }
    }

    /// A reply of the thread was deleted, loaded or not.
    pub(super) fn reply_deleted(&mut self) {
        self.deletions += 1;
    }

    /// The number of the last deletion: taken when a page is asked for.
    pub(super) fn deletions(&self) -> u64 {
        self.deletions
    }

    fn load(&mut self, end: End) -> &mut Option<u64> {
        match end {
            End::Older => &mut self.older,
            End::Newer => &mut self.newer,
        }
    }

    /// Load `number` of the latest page begins: the answer to an earlier one is not taken.
    pub(super) fn begin_latest(&mut self, number: u64) {
        self.latest = Some(number);
        self.asked = number;
    }

    /// The answer to load `number` of the latest page is in: whether it is taken.
    pub(super) fn finish_latest(&mut self, number: u64) -> bool {
        let taken = self.latest == Some(number);
        if taken {
            self.latest = None;
        }
        taken
    }

    /// A page covering `new` has come: the stretches it meets are one with it.
    pub(super) fn join(&mut self, new: Stretch) {
        join_to(&mut self.stretches, new);
        join_to(&mut self.checked, new);
    }

    /// The connection is lost: the latest stretch goes no further than `newest`, the newest reply
    /// loaded. What comes over the next connection may have replies missing before it, so it is no
    /// part of it till a page says so. The next pages are asked for anew.
    pub(super) fn cut(&mut self, newest: impl FnOnce() -> Option<Timestamp>) {
        (self.older, self.newer) = (None, None);
        self.checked.clear();
        if !self.up_to_date() {
            return;
        }
        if let Some(mut last) = self.stretches.pop()
            && let Some(newest) = newest().filter(|n| *n >= last.from)
        {
            last.to = newest;
            self.stretches.push(last);
        }
    }

    /// Shows the stretch with time `ts` in it, or the latest replies.
    pub(super) fn show(&mut self, ts: Option<Timestamp>) {
        self.at = ts;
    }

    /// The latest page is in, which may be a stretch of its own: the replies the user is at (`spot`)
    /// stay, unless they follow the latest ones.
    pub(super) fn stay(&mut self, spot: Option<Spot>) {
        match spot {
            Some(Spot::At(ts, _)) => self.at = Some(ts),
            Some(Spot::Bottom) => self.at = None,
            None => {}
        }
    }
}

/// Adds `new` to `stretches`, one with those it meets.
fn join_to(stretches: &mut Vec<Stretch>, mut new: Stretch) {
    stretches.retain(|s| {
        let meets = s.meets(new);
        if meets {
            new = Stretch {
                from: new.from.min(s.from),
                to: new.to.max(s.to),
            };
        }
        !meets
    });
    let at = stretches.partition_point(|s| s.from < new.from);
    stretches.insert(at, new);
}

/// The number of replies over the thread: Telemost's count, `known`, which the feed shows under the
/// thread's parent too, while only some of them, `loaded` ([`ThreadPages::checked`] ones), are there;
/// all of them once the thread is `whole`.
pub fn reply_total(known: Option<u32>, loaded: u32, whole: bool) -> u32 {
    if whole { loaded } else { known.unwrap_or(0).max(loaded) }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: Timestamp = Timestamp::MAX;

    fn reply(ts: Timestamp) -> Message {
        Message {
            chat_id: ChatId("c".into()),
            ts,
            author: UserId("u".into()),
            text: String::new(),
            thread_parent: Some(1),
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
            personal_mention: false,
        }
    }

    fn stretch(from: Timestamp, to: Timestamp) -> Stretch {
        Stretch { from, to }
    }

    /// The page Telemost answers with for a thread of `thread`, as the backend passes it on: at most
    /// `limit` records, one more before the time asked for with [`Page::After`].
    fn answer(thread: &[Timestamp], asked: Page, limit: usize) -> HistoryPage {
        let (got, more): (Vec<Timestamp>, bool) = match asked {
            Page::Latest | Page::Before(_) => {
                let before = if let Page::Before(ts) = asked { ts } else { NOW };
                let older: Vec<_> = thread.iter().copied().filter(|ts| *ts < before).collect();
                let got = older[older.len().saturating_sub(limit)..].to_vec();
                (got.clone(), got.len() >= limit)
            }
            Page::After(after) => {
                let at = thread.partition_point(|ts| *ts <= after);
                let end = (at + limit).min(thread.len());
                let start = if at == 0 { 0 } else { end.saturating_sub(limit + 1) };
                let got = thread[start..end].to_vec();
                let more = got.iter().filter(|ts| **ts > after).count() >= limit;
                (got, more)
            }
        };
        HistoryPage {
            oldest: got.first().copied(),
            newest: got.last().copied(),
            messages: got.into_iter().map(reply).collect(),
            users: vec![],
            more,
            peer_seen: 0,
            replies: None,
            deleted: vec![],
            sent: vec![],
        }
    }

    /// A thread in the UI: its replies loaded and its pages, against what the server has.
    #[derive(Default)]
    struct Pane {
        pages: ThreadPages,
        replies: Vec<Message>,
    }

    impl Pane {
        fn take(&mut self, server: &[Timestamp], asked: Page) {
            self.put(asked, answer(server, asked, 50));
        }

        fn put(&mut self, asked: Page, page: HistoryPage) {
            let had = self.replies.iter().map(|m| (m.ts, m.clone())).collect();
            let new = covered(asked, &page);
            let now = std::mem::take(&mut self.replies);
            self.replies = merge_replies(page.messages, page.newest, new, now, &had, &Default::default(), &[]);
            self.pages.join(new);
        }

        /// The next page at end `end`, as the pane asks for it; `false` when there is none.
        fn page(&mut self, server: &[Timestamp], end: End) -> bool {
            let Some(asked) = self.pages.next(end) else {
                return false;
            };
            self.take(server, asked);
            true
        }

        fn push(&mut self, ts: Timestamp) {
            self.replies.push(reply(ts));
        }

        fn lose_connection(&mut self) {
            let newest = self.replies.iter().map(|m| m.ts).max();
            self.pages.cut(|| newest);
        }

        /// The answer to load `number` of the next page at end `end` comes.
        fn deliver(&mut self, end: End, number: u64, asked: Page, page: HistoryPage) {
            if self.pages.going(end, number) {
                self.put(asked, page);
                self.pages.finish(end, number);
            }
        }

        /// What the pane shows.
        fn shown(&self) -> Vec<Timestamp> {
            let mut shown: Vec<_> = self
                .replies
                .iter()
                .map(|m| m.ts)
                .filter(|ts| self.pages.shows(*ts))
                .collect();
            shown.sort_unstable();
            shown
        }
    }

    /// The replies `from` to `to` of a thread: their times are 10 apart.
    fn replies(from: u64, to: u64) -> Vec<Timestamp> {
        (from..=to).map(|n| n * 10).collect()
    }

    /// The thread of the report: 60 replies, the first 10 of which no page had brought.
    #[test]
    fn older_replies_come_page_after_page_till_the_thread_starts() {
        let server = replies(1, 60);
        let mut pane = Pane::default();
        assert!(pane.shown().is_empty() && !pane.pages.more(End::Older));
        pane.take(&server, Page::Latest);
        assert_eq!(pane.shown(), replies(11, 60));
        assert!(pane.pages.more(End::Older) && !pane.pages.more(End::Newer) && !pane.pages.whole());
        assert_eq!(pane.pages.next(End::Older), Some(Page::Before(110)));
        assert!(pane.page(&server, End::Older));
        assert_eq!(pane.shown(), server);
        assert!(pane.pages.whole() && !pane.page(&server, End::Older));
        // A full page that starts the thread says there may be more: the next one is empty.
        let server = replies(1, 100);
        let mut pane = Pane::default();
        pane.take(&server, Page::Latest);
        assert!(pane.page(&server, End::Older) && pane.pages.more(End::Older));
        assert!(pane.page(&server, End::Older) && pane.pages.whole());
        assert_eq!(pane.shown(), server);
    }

    /// 75 replies missed while offline and one that came live after it: the latest page is not taken
    /// to join the replies from before, and those missing come page by page.
    #[test]
    fn a_live_reply_does_not_hide_the_replies_missed() {
        let mut server = replies(1, 30);
        let mut pane = Pane::default();
        pane.take(&server, Page::Latest);
        assert!(pane.pages.whole());
        // At reply 5 when the connection is lost; the live reply comes before the thread is loaded.
        let spot = Some(Spot::At(50, 12.0));
        pane.lose_connection();
        assert!(!pane.pages.up_to_date() && pane.pages.more(End::Newer));
        server.extend(replies(31, 106));
        pane.push(1060);
        assert_eq!(pane.shown(), replies(1, 30));
        pane.take(&server, Page::Latest);
        pane.pages.stay(spot);
        assert_eq!(pane.shown(), replies(1, 30));
        assert!(pane.pages.up_to_date() && !pane.pages.at_latest() && !pane.pages.whole());
        assert!(pane.page(&server, End::Newer));
        assert_eq!(pane.shown(), server);
        // All are there, the first ones as they were before the connection was lost.
        assert!(pane.pages.at_latest() && pane.pages.stretches == [stretch(0, NOW)] && !pane.pages.whole());
    }

    /// However many replies were missed, the place left stays and the rest is paged to.
    #[test]
    fn a_gap_of_many_pages_keeps_the_place_left() {
        let mut server = replies(1, 30);
        let mut pane = Pane::default();
        pane.take(&server, Page::Latest);
        pane.lose_connection();
        server.extend(replies(31, 630));
        pane.take(&server, Page::Latest);
        pane.pages.stay(Some(Spot::At(50, 0.0)));
        assert!(pane.shown().contains(&50) && !pane.shown().contains(&310));
        let mut asked = 0;
        while pane.page(&server, End::Newer) {
            asked += 1;
            // Never a reply missing in what is shown.
            let shown = pane.shown();
            assert_eq!(shown, replies(1, shown.len() as u64));
        }
        // 550 replies, and the page that shows nothing is missing before the latest ones.
        assert_eq!((asked, pane.shown().len()), (12, 630));
        // One at the bottom follows the latest replies instead, the rest above it.
        pane.lose_connection();
        server.extend(replies(631, 730));
        pane.take(&server, Page::Latest);
        pane.pages.stay(Some(Spot::Bottom));
        assert_eq!(pane.shown(), replies(681, 730));
        assert!(pane.page(&server, End::Older));
        assert_eq!(pane.shown(), replies(631, 730));
        assert!(pane.page(&server, End::Older));
        assert_eq!(pane.shown(), server);
    }

    /// A reply jumped to far from the latest ones opens with a page from it on and the older ones
    /// before it, till both meet what else is loaded.
    #[test]
    fn a_reply_jumped_to_opens_a_stretch_of_its_own() {
        let server = replies(1, 300);
        let mut pane = Pane::default();
        pane.take(&server, Page::Latest);
        assert!(!pane.pages.has(1000));
        pane.take(&server, Page::After(999));
        pane.pages.show(Some(1000));
        assert_eq!(pane.shown(), replies(99, 149));
        assert!(pane.page(&server, End::Older));
        assert_eq!(pane.shown(), replies(49, 149));
        while pane.page(&server, End::Newer) {}
        assert_eq!(pane.shown(), replies(49, 300));
        // Back to the latest replies: the same stretch now.
        pane.pages.show(None);
        assert_eq!(pane.shown(), replies(49, 300));
    }

    /// A reply that comes live while a stretch of older ones shows is not in the pane, so it is not
    /// read there, till the newer pages meet the latest replies.
    #[test]
    fn a_live_reply_is_in_the_pane_once_it_comes_to_the_latest() {
        let mut server = replies(1, 300);
        let mut pane = Pane::default();
        pane.take(&server, Page::Latest);
        assert!(pane.pages.at_latest() && pane.pages.shows(3010));
        pane.take(&server, Page::After(999));
        pane.pages.show(Some(1000));
        server.push(3010);
        pane.push(3010);
        assert!(!pane.pages.at_latest() && !pane.pages.shows(3010));
        while pane.page(&server, End::Newer) {}
        assert!(pane.pages.at_latest() && pane.pages.shows(3010));
    }

    /// The first replies: nothing before them, so the thread starts there.
    #[test]
    fn a_page_after_a_time_before_the_thread_starts_it() {
        let server = replies(1, 300);
        let page = answer(&server, Page::After(9), 50);
        assert_eq!(covered(Page::After(9), &page), stretch(0, 500));
        // The last record before the time asked for is there: older ones may be too.
        let page = answer(&server, Page::After(99), 50);
        assert_eq!(covered(Page::After(99), &page), stretch(90, 590));
        // An answer with nothing in it says only that nothing follows.
        let page = answer(&[], Page::After(99), 50);
        assert_eq!(covered(Page::After(99), &page), stretch(100, NOW));
    }

    /// Pages of deleted records have no message, but the next one goes on past them.
    #[test]
    fn deleted_records_move_the_ends_of_a_page() {
        let page = HistoryPage {
            messages: vec![],
            oldest: Some(400),
            newest: Some(900),
            ..answer(&[], Page::Latest, 50)
        };
        let full = HistoryPage { more: true, ..page };
        assert_eq!(covered(Page::Before(1000), &full), stretch(400, 999));
        assert_eq!(covered(Page::After(500), &full), stretch(400, 900));
        // A page that brings nothing further ends the thread there, or it would be asked for again
        // and again.
        assert_eq!(covered(Page::Before(400), &full), stretch(0, 399));
        assert_eq!(covered(Page::After(900), &full), stretch(400, NOW));
    }

    /// The answer to a page asked for over a connection lost since comes after that of the page asked
    /// for anew: it is not taken, and a reply deleted in between does not come back.
    #[test]
    fn a_page_of_a_lost_connection_is_not_taken() {
        let mut server = replies(1, 60);
        let mut pane = Pane::default();
        pane.take(&server, Page::Latest);
        let asked = pane.pages.next(End::Older).unwrap();
        assert!(pane.pages.begin(End::Older, 1));
        let late = answer(&server, asked, 50);
        pane.lose_connection();
        server.retain(|ts| *ts != 50);
        pane.take(&server, Page::Latest);
        assert_eq!(pane.pages.next(End::Older), Some(asked));
        assert!(pane.pages.begin(End::Older, 2));
        pane.deliver(End::Older, 2, asked, answer(&server, asked, 50));
        assert_eq!(pane.shown(), server);
        pane.deliver(End::Older, 1, asked, late);
        assert_eq!(pane.shown(), server);
        // Nor is the answer to a load that a later one took the place of, if it comes first.
        let mut pane = Pane::default();
        pane.take(&replies(1, 60), Page::Latest);
        assert!(pane.pages.begin(End::Older, 3));
        pane.pages.cut(|| Some(600));
        assert!(pane.pages.begin(End::Older, 4));
        pane.deliver(End::Older, 3, asked, answer(&replies(1, 60), asked, 50));
        assert_eq!(pane.shown(), replies(11, 60));
        assert!(pane.pages.going(End::Older, 4));
    }

    /// The ends of a page with nothing in it.
    #[test]
    fn an_empty_page_is_a_whole_thread() {
        let none = answer(&[], Page::Latest, 50);
        assert_eq!(covered(Page::Latest, &none), stretch(0, NOW));
    }

    #[test]
    fn stretches_that_meet_are_one() {
        let mut pages = ThreadPages::default();
        for new in [stretch(500, 600), stretch(100, 200), stretch(300, 350)] {
            pages.join(new);
        }
        assert_eq!(
            pages.stretches,
            [stretch(100, 200), stretch(300, 350), stretch(500, 600)]
        );
        // Going on from one right away, and over another.
        pages.join(stretch(201, 320));
        assert_eq!(pages.stretches, [stretch(100, 350), stretch(500, 600)]);
        pages.join(stretch(352, 400));
        assert_eq!(pages.stretches.len(), 3);
        pages.join(stretch(0, NOW));
        assert_eq!(pages.stretches, [stretch(0, NOW)]);
    }

    /// Replies deleted while offline go with the page that no longer has them; those outside the
    /// page stay, and so does one that came by push while it was on its way.
    #[test]
    fn a_page_replaces_the_replies_it_covers() {
        let had: HashMap<_, _> = [100, 200, 300].map(|ts| (ts, reply(ts))).into();
        let now = vec![reply(100), reply(200), reply(300), reply(400)];
        let page = vec![reply(250), reply(300)];
        let merged = |new| {
            let mut all: Vec<_> = merge_replies(page.clone(), None, new, now.clone(), &had, &Default::default(), &[])
                .iter()
                .map(|m| m.ts)
                .collect();
            all.sort_unstable();
            all
        };
        assert_eq!(merged(stretch(150, NOW)), [100, 250, 300, 400]);
        assert_eq!(merged(stretch(0, NOW)), [250, 300, 400]);
    }

    /// One load at a time at each end; the answer to an earlier load of the latest page is not
    /// taken, and none is asked for where nothing is missing.
    #[test]
    fn loads_go_one_at_a_time() {
        let mut pages = ThreadPages::default();
        assert!(!pages.begin(End::Older, 1));
        pages.join(stretch(100, 200));
        assert!(pages.begin(End::Older, 1) && !pages.begin(End::Older, 2));
        assert!(pages.begin(End::Newer, 3));
        pages.finish(End::Older, 2);
        assert!(pages.going(End::Older, 1) && pages.loading(End::Older));
        pages.finish(End::Older, 1);
        assert!(!pages.loading(End::Older) && pages.loading(End::Newer));
        // A lost connection ends them: they begin anew over the next one.
        pages.cut(|| None);
        assert!(!pages.going(End::Newer, 3));
        // The latest page brings the newer replies: no page of them meanwhile.
        pages.begin_latest(4);
        assert!(pages.loading(End::Newer) && !pages.begin(End::Newer, 5));
        pages.begin_latest(6);
        assert!(!pages.finish_latest(4) && pages.finish_latest(6));
        assert!(pages.begin(End::Newer, 7));
        pages.join(stretch(0, NOW));
        pages.finish(End::Newer, 7);
        assert!(!pages.begin(End::Older, 8) && !pages.begin(End::Newer, 9));
    }

    /// A thread with all its replies deleted has no stretch to go on from once the connection goes.
    #[test]
    fn an_empty_thread_is_asked_for_again_after_a_reconnection() {
        let mut pages = ThreadPages::default();
        pages.join(stretch(0, NOW));
        pages.cut(|| None);
        assert!(!pages.up_to_date() && pages.stretches.is_empty() && pages.shows(5));
    }

    /// The header says what the feed says until every reply is there.
    #[test]
    fn the_header_counts_the_whole_thread() {
        assert_eq!(reply_total(Some(60), 50, false), 60);
        // Telemost's count has the deleted replies; the loaded ones are exact.
        assert_eq!(reply_total(Some(60), 58, true), 58);
        assert_eq!(reply_total(None, 3, false), 3);
        assert_eq!(reply_total(Some(1), 2, false), 2);
    }

    /// A parent older than the feed keeps the count from before a reconnection, 50: the latest page
    /// has Telemost's, with the replies that came since.
    #[test]
    fn the_latest_page_says_how_many_replies_there_are() {
        let loaded: Vec<_> = replies(76, 127).into_iter().map(reply).collect();
        assert_eq!(total(false, Some(125), false, Some(1250), &loaded), Some(127));
        // Telemost does not say: the count known stays, until the whole thread is loaded.
        assert_eq!(total(false, None, false, Some(1250), &loaded), None);
        assert_eq!(total(true, None, false, Some(1270), &loaded), Some(52));
    }

    /// A reply of a thread loaded whole is deleted while offline, outside the latest page: that page
    /// joins the replies from before, but they do not count; Telemost's count does, till a page over
    /// this connection covers them too.
    #[test]
    fn replies_from_before_a_reconnection_do_not_count() {
        let mut server = replies(1, 60);
        let mut pane = Pane::default();
        pane.take(&server, Page::Latest);
        assert!(pane.page(&server, End::Older) && pane.pages.whole());
        let header = |pane: &Pane, told: u32| {
            let count = total(pane.pages.whole(), Some(told), false, Some(600), &pane.replies);
            let loaded = pane.replies.iter().filter(|m| pane.pages.checked(m.ts)).count();
            (count, reply_total(count, loaded as u32, pane.pages.whole()))
        };
        assert_eq!(header(&pane, 60), (Some(60), 60));
        pane.lose_connection();
        server.retain(|ts| *ts != 50);
        pane.take(&server, Page::Latest);
        assert_eq!((pane.replies.len(), pane.pages.more(End::Older)), (60, false));
        assert_eq!(header(&pane, 59), (Some(59), 59));
        // Covered again, the reply is gone and those loaded are all.
        pane.take(&server, Page::Before(110));
        assert!(pane.pages.whole() && pane.shown() == server);
        assert_eq!(header(&pane, 60), (Some(59), 59));
    }

    /// Reply 1, outside the latest page, is deleted while the page is on its way: Telemost's count
    /// from before it does not undo that: the count known stays.
    #[test]
    fn a_deletion_meanwhile_keeps_the_count_known() {
        let loaded: Vec<_> = replies(76, 125).into_iter().map(reply).collect();
        let mut pages = ThreadPages::default();
        let says = |pages: &ThreadPages, asked: u64, told: u32, whole: bool| {
            total(whole, Some(told), pages.deletions() != asked, Some(1250), &loaded)
        };
        let asked = pages.deletions();
        pages.reply_deleted();
        assert_eq!(says(&pages, asked, 125, false), None);
        // Asked for after it, the count is right; so is that of the thread loaded whole.
        assert_eq!(says(&pages, pages.deletions(), 124, false), Some(124));
        assert_eq!(says(&pages, asked, 125, true), Some(50));
    }

    /// One thread too many: the one loaded longest ago goes, not one the user is to go back to.
    #[test]
    fn the_thread_loaded_longest_ago_goes_first() {
        let thread = |n: u64| (ChatId("c".into()), n);
        let mut all: HashMap<Thread, ThreadPages> = HashMap::new();
        for (parent, number) in [(1, 10), (2, 11), (3, 12)] {
            all.entry(thread(parent)).or_default().begin_latest(number);
        }
        assert_eq!(to_evict(&all, |_| false), Some(thread(1)));
        assert_eq!(to_evict(&all, |t| t.1 == 1), Some(thread(2)));
        // Loaded again, it is the latest.
        all.entry(thread(1)).or_default().begin_latest(13);
        assert_eq!(to_evict(&all, |_| false), Some(thread(2)));
        assert_eq!(to_evict(&all, |_| true), None);
    }

    /// Going back from the latest replies toward a reply known only by its number: page after page,
    /// whatever the pane shows, till the thread starts; nothing before the latest page has come.
    #[test]
    fn pages_go_back_from_the_latest_replies_to_the_start() {
        let server = replies(1, 120);
        let mut pane = Pane::default();
        assert_eq!(pane.pages.before_latest(), None);
        pane.take(&server, Page::Latest);
        pane.pages.show(Some(1200));
        assert_eq!(pane.pages.before_latest(), Some(Page::Before(710)));
        pane.take(&server, Page::Before(710));
        assert_eq!(pane.pages.before_latest(), Some(Page::Before(210)));
        pane.take(&server, Page::Before(210));
        assert_eq!(pane.pages.before_latest(), None);
        assert!(pane.pages.whole());
        // A stretch of older replies on its own is not the latest one.
        let mut pane = Pane::default();
        pane.take(&server, Page::After(300));
        assert_eq!(pane.pages.before_latest(), None);
    }
}
