//! Call activity from Telemost meeting updates, call notes, and history checks for missed ends.

use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

use leptos::prelude::*;
use leptos::task::spawn_local;
use mostik_core::{CallNote, ChatId, Meeting, Message, Timestamp};

use crate::app::{Ctx, Phase};
use crate::bridge::{self, Page};

/// Allow an unanswered ringing push to age out if history cannot be checked.
const RINGING_MCS: Timestamp = 2 * 60 * 1_000_000;
/// Bound the lifetime of a call whose activity can no longer be checked.
const QUIET_CALL_MCS: Timestamp = 2 * 60 * 60 * 1_000_000;
pub(crate) const CHECK_INTERVAL: Duration = Duration::from_secs(60);
const MAX_HISTORY_PAGES: usize = 10;

#[derive(Default)]
pub(crate) struct CallActivity {
    call: Option<Call>,
    /// Latest socket versions by link, even when a note or update replaces the current call.
    meeting_versions: HashMap<String, u64>,
    /// Keep scanning a partial check even if it ended the call we knew about.
    pending_after: Option<Timestamp>,
}

struct Call {
    url: String,
    started: Timestamp,
    state: CallState,
    has_start_note: bool,
    meeting: Option<Meeting>,
    /// A meeting update alone gives the room's creation time. Check the latest page first.
    checked_through: Option<Timestamp>,
    /// The newest server record known when participants were last reported.
    participants_record: Option<Timestamp>,
    last_confirmed: Option<Timestamp>,
    visible: bool,
}

#[derive(Clone, Copy)]
enum CallState {
    Ringing,
    Ongoing,
    Ended { at: Timestamp, from_note: bool },
}

impl Call {
    fn new(url: &str, started: Timestamp, state: CallState) -> Self {
        Self {
            url: url.to_owned(),
            started,
            state,
            has_start_note: false,
            meeting: None,
            checked_through: None,
            participants_record: None,
            last_confirmed: None,
            visible: false,
        }
    }

    fn ended(&self) -> bool {
        matches!(self.state, CallState::Ended { .. })
    }

    fn last_event(&self) -> Timestamp {
        match self.state {
            CallState::Ended { at, .. } => at,
            _ => self.started,
        }
    }

    /// The first start note of a group-call chat has no link.
    fn matches(&self, url: &str) -> bool {
        self.url.is_empty() || url.is_empty() || self.url == url
    }

    fn confirm(&mut self, at: Timestamp) {
        self.last_confirmed = Some(self.last_confirmed.map_or(at, |last| last.max(at)));
        self.visible = true;
    }

    fn expire_if_unconfirmed(&mut self, at: Timestamp) {
        let lifetime = match self.state {
            CallState::Ringing => RINGING_MCS,
            _ => QUIET_CALL_MCS,
        };
        if self
            .last_confirmed
            .is_some_and(|last| at.saturating_sub(last) >= lifetime)
        {
            self.visible = false;
        }
    }

    fn end(&mut self, at: Timestamp, from_note: bool) {
        self.state = CallState::Ended { at, from_note };
        self.visible = false;
    }
}

impl CallActivity {
    fn note(&mut self, ts: Timestamp, note: &CallNote) -> Option<&mut Call> {
        let predates_participants = self
            .call
            .as_ref()
            .and_then(|call| call.participants_record)
            .is_some_and(|record| ts < record);
        let url = note.url();
        let state = match note {
            CallNote::Ended { .. } => {
                if !predates_participants {
                    self.end_note(ts, url);
                }
                return None;
            }
            CallNote::Started { .. } => CallState::Ongoing,
            CallNote::Ringing { .. } => CallState::Ringing,
        };
        if self
            .call
            .as_ref()
            .is_some_and(|call| !call.ended() && call.matches(url) && ts >= call.started)
        {
            let call = self.call.as_mut()?;
            if call.url.is_empty() {
                call.url = url.to_owned();
            }
            call.started = ts;
            if let Some(meeting) = &mut call.meeting {
                meeting.started = ts;
            }
            call.has_start_note = true;
            call.checked_through.get_or_insert(ts.saturating_sub(1));
            if matches!(state, CallState::Ongoing) {
                call.state = state;
            }
            Some(call)
        } else if !predates_participants && self.call.as_ref().is_none_or(|call| ts > call.last_event()) {
            let call = self.call.insert(Call::new(url, ts, state));
            call.has_start_note = true;
            call.checked_through = Some(ts.saturating_sub(1));
            Some(call)
        } else {
            None
        }
    }

    fn end_note(&mut self, ts: Timestamp, url: &str) {
        let call = match &mut self.call {
            Some(call) if call.matches(url) && ts >= call.started => {
                if matches!(call.state, CallState::Ended { at, from_note: true } if at > ts) {
                    return;
                }
                call
            }
            // An end for a different link cannot end the current call.
            Some(call) if !call.ended() || ts <= call.last_event() => return,
            slot => slot.insert(Call::new(url, ts, CallState::Ongoing)),
        };
        if call.url.is_empty() {
            call.url = url.to_owned();
        }
        call.end(ts, true);
    }

    fn update_meeting(&mut self, at: Timestamp, latest_record: Option<Timestamp>, mut meeting: Meeting) {
        let known_version = self.meeting_versions.get(&meeting.url).copied();
        if known_version.is_some() && meeting.version <= known_version {
            return;
        }
        if let Some(version) = meeting.version {
            self.meeting_versions.insert(meeting.url.clone(), version);
        }
        let server_at = latest_record
            .max(self.pending_after)
            .max(self.call.as_ref().and_then(|call| call.checked_through))
            .unwrap_or_default()
            .max(meeting.started);
        let call = match &mut self.call {
            // A room may keep its original creation time when it is used for another call.
            Some(call) if !call.ended() && call.matches(&meeting.url) => call,
            Some(call) if !call.ended() && meeting.ended => return,
            Some(call) if meeting.started <= call.last_event() => {
                // Look for a new start after the known end. The creation time cannot tell a
                // reused room from a delayed update, and another push must not restart the scan.
                if call.ended() && call.matches(&meeting.url) && !meeting.ended && meeting.participants > 0 {
                    self.pending_after.get_or_insert(call.last_event());
                }
                return;
            }
            _ if !meeting.ended && meeting.participants == 0 => return,
            slot => slot.insert(Call::new(&meeting.url, meeting.started, CallState::Ongoing)),
        };
        if call.url.is_empty() {
            call.url = meeting.url.clone();
        }
        if meeting.ended {
            call.end(server_at.max(call.started), false);
        } else if meeting.participants > 0 {
            call.state = CallState::Ongoing;
            call.participants_record = call.participants_record.max(Some(server_at));
            call.confirm(at);
        } else if !call.has_start_note {
            call.last_confirmed = None;
            call.visible = false;
        }
        meeting.started = call.started;
        call.meeting = Some(meeting);
    }

    pub(super) fn meeting(&self) -> Option<&Meeting> {
        self.call.as_ref()?.meeting.as_ref()
    }

    fn active(&self) -> Option<&str> {
        let call = self.call.as_ref()?;
        call.visible.then_some(call.url.as_str())
    }

    fn check_page(&self) -> Option<Page> {
        let call = self.call.as_ref()?;
        if let Some(after) = self.pending_after {
            Some(Page::After(after))
        } else {
            (!call.ended()).then_some(call.checked_through.map_or(Page::Latest, Page::After))
        }
    }

    fn page_notes(&mut self, messages: &[Message], after: Option<Timestamp>, at: Timestamp, confirm: bool) {
        let mut notes: Vec<_> = messages
            .iter()
            .filter_map(|m| {
                (after.is_none_or(|after| m.ts > after) && m.thread_parent.is_none())
                    .then_some((m.ts, m.call.as_ref()?))
            })
            .collect();
        notes.sort_unstable_by_key(|&(ts, _)| ts);
        // A start paired with an older end on this page belongs to a previous use of the room.
        let previous_end = self.call.as_ref().and_then(|call| {
            let record = call.participants_record?;
            notes.iter().rev().find_map(|&(ts, note)| {
                (ts < record && matches!(note, CallNote::Ended { .. }) && call.matches(note.url())).then_some(ts)
            })
        });
        for (ts, note) in notes {
            if previous_end.is_none_or(|end| ts > end)
                && let Some(call) = self.note(ts, note)
            {
                // A start in history supplies evidence, but an end may be on the next page.
                // A call already on screen keeps that state until its end is found.
                if confirm {
                    call.confirm(at);
                } else {
                    call.last_confirmed = Some(at);
                }
            }
        }
    }

    fn history(&mut self, request: Page, page: Option<&bridge::HistoryPage>, at: Timestamp) -> Option<Page> {
        let Some(page) = page else {
            if let Some(call) = &mut self.call {
                call.expire_if_unconfirmed(at);
            }
            return None;
        };
        let after = match request {
            Page::After(after) => Some(after),
            _ => None,
        };
        self.page_notes(&page.messages, after, at, false);
        let through = page.newest.max(after);
        // On a latest page, "more" means older records. Only a forward scan needs another page.
        if page.more
            && let Some(after) = after
        {
            self.pending_after = through;
            return through.filter(|through| *through > after).map(Page::After);
        }
        self.pending_after = None;
        if let Some(call) = &mut self.call
            && !call.ended()
            && call.checked_through <= through
        {
            call.checked_through = through;
            if call.last_confirmed.is_some() {
                call.confirm(at);
            }
        }
        None
    }
}

pub(crate) fn active_calls(calls: &HashMap<ChatId, CallActivity>) -> BTreeMap<ChatId, String> {
    calls
        .iter()
        .filter_map(|(id, activity)| activity.active().map(|url| (id.clone(), url.to_owned())))
        .collect()
}

/// Take notes from a push or a connection's new snapshot. A chat list only contains the last
/// message of each chat, so its starts need a full page check.
pub(super) fn observe_notes(c: Ctx, messages: &[Message], current: bool) {
    c.call_activity.maybe_update(|calls| {
        let mut changed = false;
        for m in messages.iter().filter(|m| m.thread_parent.is_none()) {
            if let Some(note) = &m.call {
                if let Some(call) = calls.entry(m.chat_id.clone()).or_default().note(m.ts, note)
                    && current
                {
                    call.confirm(super::now_mcs());
                }
                changed = true;
            }
        }
        changed
    });
}

pub(super) fn observe_latest(c: Ctx, chat: &ChatId, messages: &[Message]) {
    if messages.iter().any(|m| m.call.is_some() && m.thread_parent.is_none()) {
        c.call_activity.update(|calls| {
            calls
                .entry(chat.clone())
                .or_default()
                .page_notes(messages, None, super::now_mcs(), true);
        });
    }
}

pub(super) fn observe_meeting(c: Ctx, meeting: Meeting) {
    let latest_record = c.snap.with_untracked(|s| {
        s.messages
            .iter()
            .filter(|m| m.chat_id == meeting.chat_id && m.thread_parent.is_none())
            .map(|m| m.ts)
            .max()
            .max(s.chat(&meeting.chat_id).map(|chat| chat.last_ts))
    });
    c.call_activity.update(|calls| {
        calls
            .entry(meeting.chat_id.clone())
            .or_default()
            .update_meeting(super::now_mcs(), latest_record, meeting);
    });
}

/// Follow history from the call's last checked record. A failed request or a partial page
/// stays eligible for the next check, including calls that have yet to be confirmed at startup.
pub(crate) fn check_calls(c: Ctx) {
    if !c.live || !c.online.get_untracked() || c.phase.get_untracked() != Phase::Ready {
        return;
    }
    let chats: Vec<_> = c.call_activity.with_untracked(|calls| {
        calls
            .iter()
            .filter(|(_, activity)| activity.check_page().is_some())
            .map(|(id, _)| id.clone())
            .collect()
    });
    if chats.is_empty() {
        return;
    }
    let mark = super::chats::connection_mark();
    // Checks already in flight are left to finish. A new connection can start its own checks.
    thread_local! {
        static CHECKING: std::cell::RefCell<HashMap<ChatId, u64>> = Default::default();
    }
    spawn_local(async move {
        for chat in chats {
            if super::chats::connection_mark() != mark {
                break;
            }
            let Some(mut request) = c
                .call_activity
                .with_untracked(|calls| calls.get(&chat).and_then(CallActivity::check_page))
            else {
                continue;
            };
            if CHECKING.with_borrow_mut(|checks| checks.insert(chat.clone(), mark)) == Some(mark) {
                continue;
            }
            for _ in 0..MAX_HISTORY_PAGES {
                let page = bridge::history(&chat.0, request, None, None, false).await;
                if super::chats::connection_mark() != mark {
                    break;
                }
                let Some(next) = c
                    .call_activity
                    .try_update(|calls| {
                        let call = calls.get_mut(&chat)?;
                        // A push may have queued a different check while this request was in flight.
                        match call.check_page() {
                            Some(current) if current != request => Some(current),
                            _ => call.history(request, page.as_ref().ok(), super::now_mcs()),
                        }
                    })
                    .flatten()
                else {
                    break;
                };
                request = next;
            }
            CHECKING.with_borrow_mut(|checks| {
                if checks.get(&chat) == Some(&mark) {
                    checks.remove(&chat);
                }
            });
        }
    });
}

pub(crate) fn in_call(c: Ctx, chat: &ChatId) -> Option<u32> {
    c.active_calls.with(|active| {
        let url = active.get(chat)?;
        c.call_activity.with(|calls| {
            let meeting = calls.get(chat)?.meeting()?;
            (!meeting.ended && meeting.url == *url && meeting.participants > 0).then_some(meeting.participants)
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn start(url: &str) -> CallNote {
        CallNote::Started { url: url.into() }
    }

    fn end(url: &str) -> CallNote {
        CallNote::Ended {
            url: url.into(),
            reason: None,
            seconds: None,
        }
    }

    fn meeting(url: &str, started: Timestamp, ended: bool, version: u64) -> Meeting {
        Meeting {
            chat_id: ChatId("chat".into()),
            url: url.into(),
            started,
            participants: u32::from(!ended),
            ended,
            version: Some(version),
        }
    }

    fn live_note(call: &mut CallActivity, ts: Timestamp, note: CallNote) {
        if let Some(call) = call.note(ts, &note) {
            call.confirm(ts);
        }
    }

    fn page(notes: Vec<(Timestamp, CallNote)>, newest: Timestamp, more: bool) -> bridge::HistoryPage {
        let example = mostik_core::mock::demo(1_794_300_000_000_000).messages.remove(0);
        bridge::HistoryPage {
            messages: notes
                .into_iter()
                .map(|(ts, note)| Message {
                    ts,
                    call: Some(note),
                    thread_parent: None,
                    ..example.clone()
                })
                .collect(),
            users: vec![],
            more,
            oldest: None,
            newest: Some(newest),
            peer_seen: 0,
            replies: None,
            deleted: vec![],
            sent: vec![],
        }
    }

    #[test]
    fn meeting_end_clears_a_start_without_an_end_note() {
        let mut call = CallActivity::default();
        live_note(&mut call, 11, start("first"));
        call.update_meeting(12, Some(12), meeting("first", 10, false, 1));
        assert_eq!(call.active(), Some("first"));
        call.update_meeting(13, Some(13), meeting("first", 10, true, 2));
        call.update_meeting(14, Some(14), meeting("first", 10, false, 3));
        live_note(&mut call, 11, start("first"));
        assert_eq!(call.active(), None);
        live_note(&mut call, 15, start("second"));
        assert_eq!(call.active(), Some("second"));
    }

    #[test]
    fn stale_meeting_updates_leave_participants_and_visibility_alone() {
        let mut call = CallActivity::default();
        let going = Meeting {
            participants: 2,
            ..meeting("room", 10, false, 10)
        };
        call.update_meeting(11, Some(11), going.clone());
        for version in [Some(9), Some(10), None] {
            call.update_meeting(
                12,
                Some(12),
                Meeting {
                    version,
                    ..meeting("room", 10, false, 10)
                },
            );
            call.update_meeting(
                13,
                Some(13),
                Meeting {
                    version,
                    ..meeting("room", 10, true, 10)
                },
            );
            assert_eq!(call.meeting(), Some(&going));
            assert_eq!(call.active(), Some("room"));
        }
        call.update_meeting(14, Some(14), meeting("room", 10, true, 11));
        assert_eq!(call.active(), None);
        call.update_meeting(15, Some(15), going);
        assert_eq!(call.check_page(), None, "a stale update cannot trigger a history check");
    }

    #[test]
    fn meeting_versions_are_kept_when_the_active_call_changes() {
        let mut call = CallActivity::default();
        call.update_meeting(11, Some(11), meeting("first", 10, false, 10));
        call.update_meeting(12, Some(12), meeting("second", 12, false, 1));
        assert_eq!(call.active(), Some("second"));

        live_note(&mut call, 13, start("first"));
        call.update_meeting(14, Some(14), meeting("first", 10, true, 10));
        assert_eq!(call.active(), Some("first"));
        call.update_meeting(15, Some(15), meeting("first", 10, true, 11));
        assert_eq!(call.active(), None);
    }

    #[test]
    fn a_reused_link_accepts_a_later_start_and_the_original_creation_time() {
        let mut call = CallActivity::default();
        live_note(&mut call, 11, start("room"));
        call.update_meeting(12, Some(12), meeting("room", 10, false, 1));
        call.update_meeting(50, Some(50), meeting("room", 10, true, 2));
        // The end note carries the server's event time, even if the update arrived later.
        live_note(&mut call, 25, end("room"));
        live_note(&mut call, 30, start("room"));
        live_note(&mut call, 25, end("room"));
        assert_eq!(call.active(), Some("room"));
        call.update_meeting(51, Some(51), meeting("room", 10, false, 3));
        assert_eq!(call.meeting().unwrap().started, 30);
        call.update_meeting(52, Some(52), meeting("room", 10, true, 4));
        assert_eq!(call.active(), None);
        live_note(&mut call, 53, start("room"));
        assert_eq!(call.active(), Some("room"));
    }

    #[test]
    fn a_reused_room_seen_in_a_meeting_update_checks_latest_without_losing_its_participants() {
        let mut call = CallActivity::default();
        call.update_meeting(
            120,
            Some(115),
            Meeting {
                participants: 3,
                ..meeting("room", 10, false, 1)
            },
        );
        assert_eq!(call.check_page(), Some(Page::Latest));
        let latest = page(vec![(11, start("room")), (25, end("room"))], 115, true);
        assert_eq!(call.history(Page::Latest, Some(&latest), 121), None);
        assert_eq!(call.active(), Some("room"));
        assert!(!call.call.as_ref().unwrap().has_start_note);
        assert_eq!(call.meeting().unwrap().participants, 3);
        assert_eq!(call.check_page(), Some(Page::After(115)));

        call.update_meeting(
            125,
            Some(125),
            Meeting {
                participants: 2,
                ..meeting("room", 10, false, 2)
            },
        );
        call.history(Page::After(115), Some(&page(vec![(124, end("room"))], 124, false)), 128);
        assert_eq!(call.active(), Some("room"));
        assert_eq!(call.meeting().unwrap().participants, 2);
        call.history(Page::After(124), Some(&page(vec![(130, end("room"))], 130, false)), 131);
        assert_eq!(call.active(), None);
    }

    #[test]
    fn a_clock_ahead_cannot_hide_a_real_end_note_from_history() {
        let mut call = CallActivity::default();
        let second = 1_000_000;
        let seen = 100 * second;
        call.update_meeting(105 * second, Some(seen), meeting("room", 90 * second, false, 1));
        call.history(Page::Latest, Some(&page(vec![], seen, false)), 106 * second);
        assert_eq!(call.active(), Some("room"));
        let ended = 103 * second;
        let history = page(vec![(ended, end("room"))], ended, false);
        call.history(Page::After(seen), Some(&history), 109 * second);
        assert_eq!(call.active(), None);
        assert_eq!(call.check_page(), None);
    }

    #[test]
    fn a_late_start_note_corrects_the_reused_rooms_call_length() {
        let second = 1_000_000;
        let started = 100 * second;
        let ended = 130 * second;
        for from_history in [false, true] {
            let mut call = CallActivity::default();
            call.update_meeting(120 * second, Some(115 * second), meeting("room", second, false, 1));
            if from_history {
                let latest = page(
                    vec![
                        (2 * second, start("room")),
                        (8 * second, end("room")),
                        (started, start("room")),
                    ],
                    115 * second,
                    false,
                );
                call.history(Page::Latest, Some(&latest), 121 * second);
            } else {
                live_note(&mut call, started, start("room"));
            }
            assert_eq!(call.active(), Some("room"));
            assert_eq!(call.meeting().unwrap().started, started);
            assert!(call.call.as_ref().unwrap().has_start_note);

            call.update_meeting(135 * second, Some(128 * second), meeting("room", second, true, 2));
            let end_page = page(vec![(ended, end("room"))], ended, false);
            let message = end_page.messages.into_iter().next().unwrap();
            let message = mostik_core::apply::with_call_length(message, call.meeting());
            assert!(matches!(message.call, Some(CallNote::Ended { seconds: Some(30), .. })));
        }
    }

    #[test]
    fn an_occupied_update_for_an_ended_room_checks_for_a_missed_start() {
        let mut call = CallActivity::default();
        live_note(&mut call, 11, start("room"));
        live_note(&mut call, 25, end("room"));
        assert_eq!(call.check_page(), None);
        call.update_meeting(100, Some(100), meeting("room", 10, false, 1));
        assert_eq!(call.active(), None);
        assert_eq!(call.check_page(), Some(Page::After(25)));

        let partial = page(vec![], 65, true);
        assert_eq!(
            call.history(Page::After(25), Some(&partial), 101),
            Some(Page::After(65))
        );
        call.update_meeting(102, Some(102), meeting("room", 10, false, 2));
        assert_eq!(call.check_page(), Some(Page::After(65)));
        let latest = page(vec![(70, start("room"))], 95, false);
        assert_eq!(call.history(Page::After(65), Some(&latest), 103), None);
        assert_eq!(call.active(), Some("room"));
    }

    #[test]
    fn end_note_clears_a_meeting_and_wins_over_a_delayed_start() {
        let mut call = CallActivity::default();
        call.update_meeting(11, Some(11), meeting("first", 10, false, 1));
        assert_eq!(call.active(), Some("first"));
        live_note(&mut call, 20, end("first"));
        live_note(&mut call, 20, start("first"));
        assert_eq!(call.active(), None);
        call.update_meeting(22, Some(22), meeting("second", 22, false, 1));
        assert_eq!(call.active(), Some("second"));
    }

    #[test]
    fn a_direct_call_survives_reconnect_until_history_ends_its_link() {
        let mut call = CallActivity::default();
        live_note(&mut call, 10, CallNote::Ringing { url: "direct".into() });
        // The first check after reconnect fails. History never replays the ringing note.
        assert_eq!(call.active(), Some("direct"));
        call.history(Page::After(9), None, 11);
        assert_eq!(call.active(), Some("direct"));
        call.history(Page::After(9), Some(&page(vec![(12, end("different"))], 12, false)), 13);
        assert_eq!(call.active(), Some("direct"));
        call.history(Page::After(12), Some(&page(vec![(14, end("direct"))], 14, false)), 15);
        assert_eq!(call.active(), None);
    }

    #[test]
    fn old_starts_wait_for_history_and_expire_from_the_last_confirmation() {
        let mut call = CallActivity::default();
        call.note(10, &start("room"));
        let now = QUIET_CALL_MCS + 10;
        assert_eq!(call.active(), None);
        call.history(Page::After(9), Some(&page(vec![(10, start("room"))], 11, false)), now);
        assert_eq!(call.active(), Some("room"));
        call.history(
            Page::After(11),
            Some(&page(vec![], 12, false)),
            now + QUIET_CALL_MCS - 1,
        );
        call.history(Page::After(12), None, now + QUIET_CALL_MCS);
        assert_eq!(call.active(), Some("room"));
        call.history(Page::After(12), None, now + 2 * QUIET_CALL_MCS);
        assert_eq!(call.active(), None);
        assert_eq!(call.check_page(), Some(Page::After(12)));
        call.history(
            Page::After(12),
            Some(&page(vec![], 12, false)),
            now + 2 * QUIET_CALL_MCS + 1,
        );
        assert_eq!(call.active(), Some("room"));
    }

    #[test]
    fn a_failed_check_and_partial_history_leave_a_candidate_eligible() {
        let mut call = CallActivity::default();
        call.note(10, &start("room"));
        assert_eq!(call.check_page(), Some(Page::After(9)));
        call.history(Page::After(9), None, 11);
        assert_eq!(call.check_page(), Some(Page::After(9)));
        assert_eq!(call.active(), None);
        call.history(Page::After(9), Some(&page(vec![], 50, true)), 51);
        assert_eq!(call.check_page(), Some(Page::After(50)));
        assert_eq!(call.active(), None);
        call.history(
            Page::After(50),
            Some(&page(vec![(72, start("second")), (60, end("room"))], 90, false)),
            91,
        );
        assert_eq!(call.active(), Some("second"));
        assert_eq!(call.check_page(), Some(Page::After(90)));
    }

    #[test]
    fn finding_an_end_on_a_partial_page_does_not_stop_the_check() {
        let mut call = CallActivity::default();
        live_note(&mut call, 10, start("room"));
        let next = call.history(Page::After(9), Some(&page(vec![(20, end("room"))], 50, true)), 51);
        assert_eq!(next, Some(Page::After(50)));
        assert_eq!(call.active(), None);
        assert_eq!(call.check_page(), Some(Page::After(50)));
        let next = call.history(Page::After(50), Some(&page(vec![(60, start("room"))], 70, true)), 71);
        assert_eq!(next, Some(Page::After(70)));
        assert_eq!(call.active(), None);
        assert_eq!(call.history(Page::After(70), Some(&page(vec![], 80, false)), 81), None);
        assert_eq!(call.active(), Some("room"));
    }

    #[test]
    fn an_empty_room_needs_a_start_note_to_show_as_live() {
        let mut call = CallActivity::default();
        let empty = |version| Meeting {
            participants: 0,
            ..meeting("room", 10, false, version)
        };
        call.update_meeting(11, Some(11), empty(1));
        assert_eq!(call.active(), None);
        call.update_meeting(12, Some(12), meeting("room", 10, false, 2));
        assert_eq!(call.active(), Some("room"));
        call.update_meeting(13, Some(13), empty(3));
        call.history(Page::Latest, Some(&page(vec![], 13, false)), 14);
        assert_eq!(call.active(), None);
        live_note(&mut call, 15, start(""));
        call.update_meeting(16, Some(16), empty(4));
        assert_eq!(call.active(), Some("room"));
    }

    #[test]
    fn unchecked_ringing_expires_sooner_than_a_meeting() {
        let mut call = CallActivity::default();
        live_note(&mut call, 10, CallNote::Ringing { url: "ring".into() });
        call.history(Page::After(9), None, 10 + RINGING_MCS);
        assert_eq!(call.active(), None);
        assert_eq!(call.check_page(), Some(Page::After(9)));
    }
}
