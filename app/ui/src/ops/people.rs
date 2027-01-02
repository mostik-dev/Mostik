//! People: profiles, direct messages, presence and the user's own status.

mod heartbeats;

pub use heartbeats::Heartbeats;
use leptos::prelude::*;
use leptos::task::spawn_local;
use mostik_core::*;

use crate::app::{Ctx, Phase};
use crate::i18n::tr;
use crate::{bridge, time};

use super::chats::open_chat;
use super::{failed, now_mcs};

/// Opens the "Profile" panel (over the thread or the details, which come back when it closes) and
/// loads data from the directory.
pub fn open_profile(c: Ctx, user: UserId) {
    super::nav::open_profile(c, user.clone());
    if !c.live || c.profiles.with_untracked(|p| p.contains_key(&user)) {
        return;
    }
    let session = super::session::session();
    spawn_local(async move {
        let profile = bridge::user_profile(&user.0).await;
        if !super::session::goes_on_in(c, session) {
            return;
        }
        match profile {
            Ok(p) => {
                // A forwarded author may not be in the snapshot yet. Once the directory
                // confirms the person, the open profile can subscribe to their presence.
                if p.id == user && c.snap.with_untracked(|s| s.user(&user).is_none()) {
                    show_members(c, vec![User::named(user.clone(), p.display_name.clone())]);
                }
                c.profiles.update(|m| {
                    m.insert(user, p);
                });
            }
            Err(e) => failed(c, tr().err_profile, e),
        }
    });
}

/// "Message" in a profile: opens the direct chat, creating it if needed.
pub fn message_user(c: Ctx, user: UserId) {
    let existing = c.snap.with_untracked(|s| direct_chat(s, &user));
    if let Some(id) = existing {
        // In the direct chat itself the profile closes: the field is under it. Opened elsewhere,
        // it stays with the chat it was opened in, to go back to.
        if c.current.with_untracked(|cur| *cur == id) && c.profile.with_untracked(|p| p.as_ref() == Some(&user)) {
            super::nav::close_profile(c);
        }
        return open_chat(c, id);
    }
    if !c.live {
        return;
    }
    let session = super::session::session();
    // Of two people asked for one after the other the last one opens.
    super::calls::moved_on();
    let moves = super::calls::moves();
    spawn_local(async move {
        let opened = bridge::open_dm(&user.0).await;
        if !super::session::goes_on_in(c, session) {
            return;
        }
        match opened {
            Ok(dm) => {
                let id = add_direct_chat(c, dm);
                // Where the user is now, if they have gone elsewhere meanwhile, stays.
                if super::calls::moves() == moves {
                    open_chat(c, id);
                }
            }
            Err(e) => failed(c, tr().err_open_dm, e),
        }
    });
}

/// The direct chat with `user` in the list: "Notes" for the user themselves.
pub(super) fn direct_chat(s: &Snapshot, user: &UserId) -> Option<ChatId> {
    s.chats
        .iter()
        .find(|ch| match &ch.kind {
            ChatKind::Direct { peer } => peer == user,
            ChatKind::Notes => *user == s.me,
            _ => false,
        })
        .map(|ch| ch.id.clone())
}

/// Puts a direct chat `open_dm` opened into the list, with its peer: a new chat is in neither
/// until the next start. A name or photo the directory did not give comes from the profile the
/// user opened the chat from. Returns the chat's id.
pub(super) fn add_direct_chat(c: Ctx, dm: mostik_ipc::DirectChat) -> ChatId {
    let mostik_ipc::DirectChat { mut chat, mut peer } = dm;
    super::events::apply_held_roles(std::slice::from_mut(&mut chat));
    if let Some(p) = c.profiles.with_untracked(|m| m.get(&peer.id).cloned()) {
        if !peer.has_name() && !p.display_name.is_empty() {
            peer.display_name = p.display_name;
        }
        peer.avatar = peer.avatar.or(p.avatar);
    }
    let id = chat.id.clone();
    c.snap.update(|s| {
        s.learn_users(vec![peer]);
        let section = chat.home_section();
        apply::insert_chat(s, chat, section);
    });
    id
}

/// Renew the ten-minute subscriptions of people in view before they expire, even
/// if one renewal fails. Heartbeats arrive as pushes between polls.
pub const PRESENCE_EVERY: std::time::Duration = std::time::Duration::from_secs(4 * 60);
/// Confirm the open profile once a minute, as in Telemost, without increasing the
/// request rate for the whole sidebar or a list of members.
pub const PROFILE_EVERY: std::time::Duration = std::time::Duration::from_secs(60);

thread_local! {
    /// Who the polls of presence have asked about, and who they are still to ask.
    static POLLS: std::cell::RefCell<Polls> = Default::default();
    /// The people whose dot or status is in view ([`watch_person`]), with in how many places.
    static IN_VIEW: std::cell::RefCell<std::collections::HashMap<UserId, usize>> = Default::default();
    /// Whether those who came into view are to be asked about in a moment ([`ask_soon`]).
    static ASK_SOON: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// The wait after Telemost has refused requests as too many.
    static BACKOFF: std::cell::Cell<Backoff> = const { std::cell::Cell::new(Backoff { until: 0.0, wait: 0.0 }) };
    /// The last revision of what is told of statuses: a push or a status set takes the next one when it
    /// comes, a poll when it is asked for, a status that ends here when it ends. One told later is
    /// newer, whatever the wall clock does meanwhile.
    static STATUS_REV: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    /// The revision the status shown of each person was told at.
    static STATUS_AT: std::cell::RefCell<std::collections::HashMap<UserId, u64>> = Default::default();
}

/// The next revision of what is told of statuses ([`STATUS_REV`]).
fn next_status_rev() -> u64 {
    STATUS_REV.with(|r| {
        r.set(r.get() + 1);
        r.get()
    })
}

/// Records that the status shown of `user` changed here now, as when a pause ends: a poll asked
/// before does not bring the old one back.
fn status_ended(user: UserId) {
    let rev = next_status_rev();
    STATUS_AT.with_borrow_mut(|told| told.insert(user, rev));
}

/// Leaves out the statuses of `list`, told at revision `rev`, that are older than those shown: a poll
/// that answers late, after a push, a poll asked later or a status that ended here.
fn drop_stale_statuses(told: &mut std::collections::HashMap<UserId, u64>, list: &mut [PresenceInfo], rev: u64) {
    for p in list.iter_mut().filter(|p| !p.status_unknown) {
        match told.get(&p.user) {
            Some(&shown) if shown > rev => p.status_unknown = true,
            _ => _ = told.insert(p.user.clone(), rev),
        }
    }
}

/// What `list` tells of the status of `me`: `None` if they are not in it, or their status is not known.
fn own_told<'a>(list: &'a [PresenceInfo], me: &UserId) -> Option<&'a PresenceInfo> {
    list.iter().find(|p| p.user == *me && !p.status_unknown)
}

/// Shows online those of `ids` whose last heartbeat, as `last` remembers it, is fresh `now`: a poll
/// that heard them before they came into the snapshot (with a new direct chat) had no one to show.
fn recall_heartbeats(s: &mut Snapshot, last: &Heartbeats, ids: &[UserId], now: u64) -> bool {
    let mut changed = false;
    for id in ids {
        if *id != s.me && last.online(id, now) {
            changed |= set_online(s, id);
        }
    }
    changed
}

/// The people the polls of presence ask about. A poll asks one request after another; a person shown
/// meanwhile is asked about at once if no request has gone for them yet.
#[derive(Default)]
struct Polls {
    /// Whether a poll has begun in this session.
    begun: bool,
    /// The number of the last poll: a poll begun anew stops the one before.
    number: u64,
    /// Those the poll is still to ask about, in turn.
    queued: std::collections::VecDeque<UserId>,
    /// Those asked about since the poll began: the request is on its way or has answered.
    asked: std::collections::HashSet<UserId>,
    /// Of `asked`, those Telemost has told about, with the time of the request (local ms).
    answered: std::collections::HashMap<UserId, f64>,
    /// Of `asked`, those asked about at once ([`Self::now`]) whose request has not gone yet, with the
    /// number of the asking that is to send it: one asking anew for them (an open profile, others come
    /// into view) takes them over, and a poll begun anew takes them all.
    pending: std::collections::HashMap<UserId, u64>,
    /// The number of the last asking at once.
    asking: u64,
}

impl Polls {
    /// Begins a poll of `ids`; returns its number. Those the poll before was still to ask about keep
    /// their turn, before the rest: a poll longer than [`PRESENCE_EVERY`] would never reach the last ones.
    fn begin(&mut self, ids: Vec<UserId>) -> u64 {
        self.begun = true;
        self.number += 1;
        self.asked.clear();
        self.answered.clear();
        self.pending.clear();
        // Only those this poll asks about too: not those out of view meanwhile.
        let wanted: std::collections::HashSet<&UserId> = ids.iter().collect();
        self.queued.retain(|id| wanted.contains(id));
        let waiting: std::collections::HashSet<UserId> = self.queued.iter().cloned().collect();
        self.queued.extend(ids.into_iter().filter(|id| !waiting.contains(id)));
        self.number
    }

    /// The next request of poll `number`, of those still to ask about and `still` wanted (not those out
    /// of view meanwhile); empty when it is done or begun anew.
    fn next(&mut self, number: u64, still: &impl Fn(&UserId) -> bool) -> Vec<UserId> {
        if number != self.number {
            return vec![];
        }
        let mut batch = vec![];
        while batch.len() < mostik_ipc::cmd::PRESENCE_MAX
            && let Some(id) = self.queued.pop_front()
        {
            if still(&id) && self.asked.insert(id.clone()) {
                batch.push(id);
            }
        }
        batch
    }

    /// Those of `shown` the poll is not to ask about and no request has gone for, and the open
    /// `profile` if none has gone for it: asked about now, the profile before its turn. The profile keeps
    /// its turn too, should the request now be refused: the poll passes it once that one answers.
    /// Returns the number of this asking, for [`Self::take_pending`]. One whose request has not gone
    /// yet, behind others asked about at once, is taken over; the profile goes first.
    fn now(&mut self, shown: Vec<UserId>, profile: Option<UserId>) -> (u64, Vec<UserId>) {
        self.asking += 1;
        let not_gone = |p: &Self, id: &UserId| !p.asked.contains(id) || p.pending.contains_key(id);
        let mut new: Vec<UserId> = vec![];
        if let Some(id) = profile
            && not_gone(self, &id)
        {
            new.push(id);
        }
        for id in shown {
            if !new.contains(&id) && !self.queued.contains(&id) && not_gone(self, &id) {
                new.push(id);
            }
        }
        for id in &new {
            self.asked.insert(id.clone());
            self.pending.insert(id.clone(), self.asking);
        }
        (self.asking, new)
    }

    /// The next request of those asked about at once, from `rest` in turn: as many as one takes, of
    /// those whose request has not gone meanwhile and who are `still` to ask about. One no longer to
    /// ask about is asked about when shown again, or by the next poll.
    fn take_pending(
        &mut self,
        asking: u64,
        rest: &mut impl Iterator<Item = UserId>,
        still: &impl Fn(&UserId) -> bool,
    ) -> Vec<UserId> {
        let mut batch = vec![];
        while batch.len() < mostik_ipc::cmd::PRESENCE_MAX
            && let Some(id) = rest.next()
        {
            // Taken over by another asking, or by a poll begun anew.
            if self.pending.get(&id).copied() != Some(asking) {
                continue;
            }
            self.pending.remove(&id);
            if still(&id) {
                batch.push(id);
            } else {
                self.asked.remove(&id);
            }
        }
        batch
    }

    /// Those of `rest` whose request is not to go (the one before failed): asked about when shown, or
    /// by the next poll.
    fn drop_pending(&mut self, asking: u64, rest: impl Iterator<Item = UserId>) {
        for id in rest {
            if self.pending.get(&id).copied() == Some(asking) {
                self.pending.remove(&id);
                self.asked.remove(&id);
            }
        }
    }

    /// The request for `ids` made at `asked_at` has answered.
    fn told(&mut self, ids: &[UserId], asked_at: f64) {
        for id in ids.iter().filter(|id| self.asked.contains(id)) {
            self.answered.insert(id.clone(), asked_at);
        }
    }

    /// Ask again after the refresh interval or a clock change, leaving in-flight requests alone.
    fn forget_old(&mut self, now: f64, profile: Option<&UserId>) {
        let asked = &mut self.asked;
        self.answered.retain(|id, told| {
            let every = if Some(id) == profile {
                PROFILE_EVERY
            } else {
                PRESENCE_EVERY
            };
            let recent = (0.0..every.as_millis() as f64).contains(&(now - *told));
            if !recent {
                asked.remove(id);
            }
            recent
        });
    }

    /// The requests for `ids` failed, were refused or were not sent: they are asked about again in their
    /// turn if the poll has not passed it, when shown, or by the next poll.
    fn failed(&mut self, ids: &[UserId]) {
        for id in ids {
            self.asked.remove(id);
            self.answered.remove(id);
            self.pending.remove(id);
        }
    }

    /// Poll `number` stopped on a request that failed: those it was still to ask about are asked about
    /// when shown, or by the next poll.
    fn stopped(&mut self, number: u64) {
        if number == self.number {
            self.queued.clear();
        }
    }
}

/// How long no presence is asked for after Telemost has refused requests as too many (ms): twice as long
/// each time in a row, up to [`BACKOFF_MOST`].
const BACKOFF_FIRST: f64 = 30_000.0;
const BACKOFF_MOST: f64 = 16.0 * BACKOFF_FIRST;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Backoff {
    until: f64,
    wait: f64,
}

impl Backoff {
    /// Not once the clock has been set back to before the wait.
    fn active(&self, now: f64) -> bool {
        (self.until - self.wait..self.until).contains(&now)
    }

    /// Telemost refused at `now`. Returns how long to wait, `None` when a wait is on already: requests
    /// sent before it are refused together.
    fn refused(&mut self, now: f64) -> Option<f64> {
        if self.active(now) {
            return None;
        }
        self.wait = (self.wait * 2.0).clamp(BACKOFF_FIRST, BACKOFF_MOST);
        self.until = now + self.wait;
        Some(self.wait)
    }

    /// Telemost answered at `now`: the next wait is short again, unless one is on.
    fn answered(&mut self, now: f64) {
        if !self.active(now) {
            self.wait = 0.0;
        }
    }
}

/// Records freshness even when a heartbeat changes nothing the UI displays.
pub(super) fn heartbeat(c: Ctx, user: UserId, at_ms: u64, online_for_secs: Option<u32>, now: u64) {
    if at_ms == 0 || at_ms > now {
        return;
    }
    c.heartbeats
        .update(|m| m.record(&user, at_ms, online_for_secs, next_status_rev(), now));
    if c.heartbeats.with_untracked(|m| m.online(&user, now)) {
        c.snap.try_maybe_update(|s| (set_online(s, &user), ()));
    }
}

fn set_online(s: &mut Snapshot, user: &UserId) -> bool {
    if let Some(u) = s.users.iter_mut().find(|u| &u.id == user)
        && u.presence != Presence::Online
    {
        u.presence = Presence::Online;
        return true;
    }
    false
}

/// Applies presence and statuses pushed or set now to the people of the snapshot.
pub fn apply_presence(c: Ctx, list: Vec<PresenceInfo>) {
    apply_told(c, list, next_status_rev(), false);
}

/// Applies presence and statuses to the people of the snapshot, as told at revision `rev`. We always
/// count ourselves as online: while Mostik runs, it sends `Heartbeat`. Others are online by their last
/// heartbeat, pushed or polled: the poll may lag behind the push. `here`: the own status this Mostik
/// has just set, see [`update_presence_as`].
fn apply_told(c: Ctx, mut list: Vec<PresenceInfo>, rev: u64, here: bool) {
    STATUS_AT.with_borrow_mut(|told| drop_stale_statuses(told, &mut list, rev));
    // Telemost's clock may end the pause a little before ours: the status goes from it, not from here. Not by
    // an answer older than what is shown, left out above.
    let me = c.snap.with_untracked(|s| s.me.clone());
    if !here && own_told(&list, &me).is_some_and(|p| p.availability != Availability::DoNotDisturb) {
        pause_over(c, now_mcs() + ECHO_SLACK);
    }
    let now = js_sys::Date::now() as u64;
    if list.iter().any(|p| !p.heartbeat_unknown) {
        c.heartbeats.update(|m| m.note_polled(&list, rev, now));
    }
    c.heartbeats.with_untracked(|m| {
        let fresh = |user: &UserId| m.online(user, now);
        c.snap
            .try_maybe_update(|s| (update_presence_as(s, list, fresh, here), ()));
    });
}

/// [`update_presence_as`] for statuses told by Telemost, for tests.
#[cfg(test)]
fn update_presence(s: &mut Snapshot, list: Vec<PresenceInfo>, fresh: impl Fn(&UserId) -> bool) -> bool {
    update_presence_as(s, list, fresh, false)
}

/// Applies `list` to the people of `s`; returns whether anything changed. `here`: the own status in
/// `list` is the one this Mostik has just set, its own deadline worked out, so a pause does not make
/// it keep the deadline it had.
fn update_presence_as(s: &mut Snapshot, list: Vec<PresenceInfo>, fresh: impl Fn(&UserId) -> bool, here: bool) -> bool {
    let mut changed = set_online(s, &s.me.clone());
    for mut p in list {
        let Some(u) = s.users.iter_mut().find(|u| u.id == p.user) else {
            continue;
        };
        if p.status_unknown {
            (p.availability, p.status) = (u.availability, u.status.clone());
        }
        // A pause echo carries no separate status timer. Keep the one we know only
        // while the same status is still set, including across presence polls.
        if u.id == s.me
            && !here
            && p.availability == Availability::DoNotDisturb
            && let (Some(current), Some(incoming)) = (&u.status, &mut p.status)
            && incoming.until.is_none()
            && current.emoji == incoming.emoji
            && current.text == incoming.text
            && current.in_meeting == incoming.in_meeting
        {
            incoming.until = current.until;
        }
        if u.id == s.me && !p.status_unknown {
            forget_outdated_sent(
                p.status.as_ref(),
                p.availability == Availability::DoNotDisturb,
                p.status_at,
            );
            if !here {
                forget_superseded(p.status.as_ref(), p.status_at);
            }
        }
        let presence = if p.heartbeat_unknown || u.id == s.me {
            u.presence
        } else if fresh(&u.id) {
            Presence::Online
        } else {
            Presence::Offline
        };
        if (u.presence, u.availability, &u.status) != (presence, p.availability, &p.status) {
            (u.presence, u.availability, u.status) = (presence, p.availability, p.status);
            changed = true;
        }
    }
    changed
}

/// Going offline is not pushed. Expire every dot, including those out of view, so
/// returning to a chat or restoring the window never shows yesterday's online state.
pub fn expire_presence(c: Ctx, now: u64) {
    let went_back = now < c.now.get_untracked() as u64;
    let due = c.heartbeats.try_maybe_update(|m| (went_back, m.due(now, went_back)));
    if due != Some(true) {
        return;
    }
    c.heartbeats.with_untracked(|m| {
        c.snap.try_maybe_update(|s| {
            let mut changed = false;
            for u in &mut s.users {
                if u.id != s.me && u.presence == Presence::Online && !m.online(&u.id, now) {
                    u.presence = Presence::Offline;
                    changed = true;
                }
            }
            (changed, ())
        });
    });
}

/// The people in view.
fn in_view() -> Vec<UserId> {
    IN_VIEW.with_borrow(|m| m.keys().cloned().collect())
}

/// Counts `user` in or out of view in one more place; returns whether they have just come into view.
fn count_in_view(user: &UserId, shown: bool) -> bool {
    IN_VIEW.with_borrow_mut(|m| {
        let n = m.entry(user.clone()).or_default();
        *n = if shown { *n + 1 } else { n.saturating_sub(1) };
        let count = *n;
        if count == 0 {
            m.remove(user);
        }
        shown && count == 1
    })
}

/// Whether the polls ask about `user`: ourselves always, others while the window shows them.
fn wanted(c: Ctx, user: &UserId) -> bool {
    c.snap.with_untracked(|s| s.me == *user)
        || super::document_visible()
            && (IN_VIEW.with_borrow(|m| m.contains_key(user)) || c.profile.with_untracked(|p| p.as_ref() == Some(user)))
}

/// The people a poll asks about: the open profile, ourselves and those in view; with the window hidden
/// (`visible`) only ourselves.
fn to_poll(s: &Snapshot, profile: Option<UserId>, in_view: Vec<UserId>, visible: bool) -> Vec<UserId> {
    if !visible {
        return vec![s.me.clone()];
    }
    let mut seen = std::collections::HashSet::new();
    // One not known would be asked about in vain, and seem asked about once they are.
    profile
        .into_iter()
        .chain([s.me.clone()])
        .chain(in_view)
        .filter(|id| s.user(id).is_some() && seen.insert(id.clone()))
        .collect()
}

/// Requests the presence of the people in view, the open profile first. The others are asked about as
/// they come into view ([`ask_shown`]).
pub fn refresh_presence(c: Ctx) {
    if !c.live {
        return;
    }
    let profile = c.profile.get_untracked();
    let ids = c
        .snap
        .with_untracked(|s| to_poll(s, profile, in_view(), super::document_visible()));
    let number = POLLS.with_borrow_mut(|p| p.begin(ids));
    spawn_local(async move {
        loop {
            let batch = POLLS.with_borrow_mut(|p| p.next(number, &|id| wanted(c, id)));
            if batch.is_empty() {
                return;
            }
            if !ask_in_turn(c, &batch).await {
                return POLLS.with_borrow_mut(|p| p.stopped(number));
            }
        }
    });
}

/// Those of `ids` whose heartbeat `list` does not tell: Telemost refused to say (`Status` 8 when asked
/// too much at once).
fn refused(ids: &[UserId], list: &[PresenceInfo]) -> Vec<UserId> {
    let heard = |id: &UserId| list.iter().any(|p| p.user == *id && !p.heartbeat_unknown);
    ids.iter().filter(|id| !heard(id)).cloned().collect()
}

/// [`ask_presence`] for the polls: nothing goes while they wait after a refusal ([`Backoff`]), and those
/// of `ids` are left to be asked about after it.
async fn ask_in_turn(c: Ctx, ids: &[UserId]) -> bool {
    if BACKOFF.get().active(js_sys::Date::now()) {
        POLLS.with_borrow_mut(|p| p.failed(ids));
        return false;
    }
    ask_presence(c, ids).await.more
}

/// What came of a request for presence.
#[derive(Default)]
struct Asked {
    /// It answered, and more may go.
    more: bool,
    /// It told the own status.
    own: bool,
}

/// Asks about `ids`, as many as one request takes; returns whether it answered and more may go. Those of
/// a request that failed, and those Telemost refused to tell about, are left to be asked about again.
async fn ask_presence(c: Ctx, ids: &[UserId]) -> Asked {
    let rev = next_status_rev();
    let asked_at = js_sys::Date::now();
    // Of the poll asked about then: a poll begun meanwhile has its own count of who was asked.
    let number = POLLS.with_borrow(|p| p.number);
    let of_poll = move |change: &dyn Fn(&mut Polls)| {
        POLLS.with_borrow_mut(|p| {
            if p.number == number {
                change(p);
            }
        })
    };
    let session = super::session::session();
    let answer = bridge::presence(ids.iter().map(|id| id.0.clone()).collect()).await;
    if !super::session::goes_on_in(c, session) {
        return Asked::default();
    }
    match answer {
        Ok(mostik_ipc::cmd::PresenceAnswer { people, too_many }) => {
            let refused = refused(ids, &people);
            of_poll(&|p| {
                p.told(ids, asked_at);
                p.failed(&refused);
            });
            let own = c.snap.with_untracked(|s| own_told(&people, &s.me).is_some());
            apply_told(c, people, rev, false);
            let (now, mut backoff) = (js_sys::Date::now(), BACKOFF.get());
            if !too_many {
                backoff.answered(now);
            } else if let Some(wait) = backoff.refused(now) {
                leptos::logging::warn!("presence: too many requests, waiting {} s", wait / 1000.0);
                // A moment past its end.
                let wait = std::time::Duration::from_millis(wait as u64 + 100);
                set_timeout(move || ask_shown(c), wait);
            }
            BACKOFF.set(backoff);
            Asked { more: !too_many, own }
        }
        Err(e) => {
            leptos::logging::warn!("presence: {e}");
            of_poll(&|p| p.failed(ids));
            Asked::default()
        }
    }
}

/// While `shown`, `user` is in view: the polls ask about them, at once if no request has gone for them in
/// the last poll. Until the owner is gone.
pub fn watch_person(c: Ctx, user: UserId, shown: RwSignal<bool>) {
    let counted = StoredValue::new(false);
    let person = user.clone();
    Effect::new(move |_| {
        let now = shown.get();
        if counted.get_value() != now {
            counted.set_value(now);
            if count_in_view(&person, now) {
                ask_soon(c);
            }
        }
    });
    on_cleanup(move || {
        if counted.try_get_value() == Some(true) {
            count_in_view(&user, false);
        }
    });
}

/// How long those who come into view wait to be asked about together: rows scrolled past do not count.
const ASK_SOON_AFTER: std::time::Duration = std::time::Duration::from_millis(300);

fn ask_soon(c: Ctx) {
    if !c.live || ASK_SOON.replace(true) {
        return;
    }
    set_timeout(
        move || {
            ASK_SOON.set(false);
            ask_shown(c);
        },
        ASK_SOON_AFTER,
    );
}

/// Asks at once about the open profile and those in view no request of the last poll has gone for, or
/// whose answer is old: they have just come into view, the window was hidden, or Telemost refused to tell.
pub fn ask_shown(c: Ctx) {
    // The first poll of a session comes first.
    if !c.live || c.phase.get_untracked() != Phase::Ready || !POLLS.with_borrow(|p| p.begun) {
        return;
    }
    if !super::document_visible() {
        return;
    }
    // One not in the snapshot is asked about once they come into it.
    let (shown, profile): (Vec<UserId>, _) = c.snap.with_untracked(|s| {
        let known = |id: &UserId| s.user(id).is_some();
        (
            in_view().into_iter().filter(known).collect(),
            c.profile.get_untracked().filter(known),
        )
    });
    // A poll may have heard them before they were in the snapshot: it had no one to show online.
    let now = js_sys::Date::now();
    let all: Vec<UserId> = shown.iter().chain(&profile).cloned().collect();
    c.heartbeats.with_untracked(|last| {
        c.snap
            .try_maybe_update(|s| (recall_heartbeats(s, last, &all, now as u64), ()))
    });
    let new = POLLS.with_borrow_mut(|p| {
        p.forget_old(now, profile.as_ref());
        p.now(shown, profile)
    });
    ask_now(c, new);
}

/// Asks about `new` at once, request after request, those still in view when their request goes
/// ([`Polls::take_pending`]); those a failed request leaves are asked about when shown, or by the
/// next poll.
fn ask_now(c: Ctx, (asking, new): (u64, Vec<UserId>)) {
    if new.is_empty() {
        return;
    }
    spawn_local(async move {
        let mut rest = new.into_iter();
        loop {
            let batch = POLLS.with_borrow_mut(|p| p.take_pending(asking, &mut rest, &|id| wanted(c, id)));
            if batch.is_empty() {
                return;
            }
            if !ask_in_turn(c, &batch).await {
                return POLLS.with_borrow_mut(|p| p.drop_pending(asking, rest));
            }
        }
    });
}

/// The members of a channel or group its details show: those not in the snapshot come into it, as the
/// dot follows the snapshot. The ones in view are asked about as anyone in view is.
pub fn show_members(c: Ctx, people: Vec<User>) {
    if !people.is_empty() {
        c.snap.try_maybe_update(|s| (s.learn_users(people), ()));
        ask_soon(c);
    }
}

/// Own name and photo from the directory, so a new profile picture shows up without a restart.
/// Runs when the window gets focus (the picture is changed in the browser or on another device),
/// at most once in 10 minutes.
pub fn refresh_me(c: Ctx) {
    thread_local! {
        static LAST: std::cell::Cell<f64> = const { std::cell::Cell::new(0.0) };
    }
    let now = js_sys::Date::now();
    if !c.live || c.phase.get_untracked() != Phase::Ready || now - LAST.get() < 10.0 * 60_000.0 {
        return;
    }
    LAST.set(now);
    let me = c.snap.with_untracked(|s| s.me.clone());
    spawn_local(async move {
        let Ok(p) = bridge::user_profile(&me.0).await else {
            return;
        };
        c.snap.update(|s| {
            if let Some(u) = s.users.iter_mut().find(|u| u.id == p.id) {
                if p.avatar.is_some() && u.avatar != p.avatar {
                    u.avatar = p.avatar.clone();
                }
                if !p.display_name.is_empty() && u.display_name != p.display_name {
                    u.display_name = p.display_name.clone();
                }
            }
        });
        c.profiles.update(|m| {
            m.insert(p.id.clone(), p);
        });
    });
}

/// Telemost has one duration for availability, the custom status and a notification pause.
pub enum StatusChange {
    Availability(Availability, Option<u64>),
    /// A status of the dialog, clearing at a deadline: the moment itself, not seconds, so that a
    /// deadline saved again as it is stays the same, and its end in the text too. During a pause the
    /// same status keeps its own deadline: the user could not choose another.
    Custom(Option<CustomStatus>, Option<Timestamp>),
    /// [`Self::Custom`] with a deadline the user chose, with a suggestion, "Recent" or the list: it
    /// has that one, also during a pause.
    Chosen(Option<CustomStatus>, Option<Timestamp>),
    /// The status a pause that has ended took off with it, with its own deadline ([`Again`]).
    Again(Box<SentStatus>),
}

impl StatusChange {
    /// `sent` is what the dialog set last ([`sent_status`]).
    fn resolve(
        self,
        s: &Snapshot,
        now: Timestamp,
        sent: Option<&SentStatus>,
    ) -> (Availability, Option<CustomStatus>, Option<Timestamp>) {
        let me = s.user(&s.me);
        let deadline = |seconds: u64| now + seconds * 1_000_000;
        let pause = s.paused.filter(|p| p.active_at(now));
        // The status was told during a pause, with no deadline, until the clock clears the pause:
        // also in the second after its end.
        let told_paused = s.paused.is_some();
        let chosen = matches!(self, Self::Chosen(..));
        match self {
            Self::Availability(availability, seconds) => {
                // The own deadline first, then a status past it goes whole: the same with the
                // snapshot's deadline or, after a restart during a pause, the recorded one.
                let status = reconcile(me.and_then(|u| u.status.as_ref()), sent, told_paused, now);
                // A new pause sets the wire duration but leaves the status timer intact.
                let until = seconds.map(deadline).or_else(|| status.as_ref()?.until);
                (availability, status, until)
            }
            Self::Custom(mut status, until) | Self::Chosen(mut status, until) => {
                // A status past its own deadline is gone: one set again has the dialog's deadline.
                let old = me
                    .and_then(|u| u.status.as_ref())
                    .filter(|old| own_until(old, sent, told_paused).is_none_or(|t| t > now));
                if let Some(st) = &mut status {
                    // The pause takes the wire duration. Keep the status timer for an early resume.
                    st.until = match old {
                        Some(old)
                            if pause.is_some()
                                && !chosen
                                && old.emoji == st.emoji
                                && (old.text == st.text
                                    || sent.is_some_and(|r| r.agrees(old, true) && r.text == st.text)) =>
                        {
                            own_until(old, sent, true)
                        }
                        _ => until,
                    };
                }
                if let Some(p) = pause {
                    return (Availability::DoNotDisturb, status, p.until);
                }
                // A stale availability must not restart a pause the clock already cleared.
                let availability = me
                    .map(|u| u.availability)
                    .filter(|&a| a != Availability::DoNotDisturb)
                    .unwrap_or_default();
                (availability, status, until)
            }
            Self::Again(r) => {
                let status = Some(r.status());
                match pause {
                    Some(p) => (Availability::DoNotDisturb, status, p.until),
                    None => {
                        let availability = me
                            .map(|u| u.availability)
                            .filter(|&a| a != Availability::DoNotDisturb)
                            .unwrap_or_default();
                        (availability, status, r.until)
                    }
                }
            }
        }
    }
}

/// The own deadline of the status `st`: the recorded one when the dialog set this very status
/// ([`SentStatus::agrees`]), else the snapshot's. During a pause Telemost tells only the pause's
/// duration, so after a restart the snapshot has none.
fn own_until(st: &CustomStatus, sent: Option<&SentStatus>, paused: bool) -> Option<Timestamp> {
    match sent.filter(|r| r.agrees(st, paused)) {
        Some(r) => r.until,
        None => st.until,
    }
}

/// The status `st` Telemost tells at `now` with its own deadline ([`own_until`]), `None` once that
/// has come.
fn reconcile(
    st: Option<&CustomStatus>,
    sent: Option<&SentStatus>,
    paused: bool,
    now: Timestamp,
) -> Option<CustomStatus> {
    st.map(|st| CustomStatus {
        until: own_until(st, sent, paused),
        ..st.clone()
    })
    .filter(|st| st.until.is_none_or(|t| t > now))
}

/// Whether the record `r` is no longer of the own status Telemost tells, `st` (none if `None`): another
/// text or emoji; told outside a pause (`paused`), another deadline; or told clearly after Mostik sent
/// it (`told_at`, Telemost's clock), as when it is set again elsewhere, the same text included. Reading
/// the record never forgets it: one past its deadline still tells that the status Telemost keeps
/// during a pause is gone. "In a meeting", which Telemost puts on for a call, leaves it as it is.
fn outdated(r: &SentStatus, st: Option<&CustomStatus>, paused: bool, told_at: Option<Timestamp>) -> bool {
    let later = told_at.zip(r.set_at).is_some_and(|(told, set)| told > set + SET_SLACK);
    st.is_none_or(|st| !st.in_meeting && (later || !r.agrees(st, paused)))
}

/// How much later than Mostik sent a status Telemost may say it was told: the time of the request and
/// two clocks a little apart.
const SET_SLACK: Timestamp = 60_000_000;

/// Telemost told the own status `st` at `told_at`: a record of another one goes, and never comes back.
fn forget_outdated_sent(st: Option<&CustomStatus>, paused: bool, told_at: Option<Timestamp>) {
    if sent_status().is_some_and(|r| outdated(&r, st, paused, told_at)) {
        keep_sent(None);
    }
}

/// The pause has ended by itself at `now`. The own status gets its own deadline, the recorded one
/// after a restart during the pause, and goes if that has come, as resuming would have it.
fn end_pause(s: &mut Snapshot, now: Timestamp) {
    let sent = sent_status();
    s.paused = None;
    let me = s.me.clone();
    if let Some(u) = s.users.iter_mut().find(|u| u.id == me) {
        if u.availability == Availability::DoNotDisturb {
            u.availability = Availability::Default;
        }
        // Told during the pause: Telemost had no deadline of the status to tell.
        u.status = reconcile(u.status.as_ref(), sent.as_ref(), true, now);
    }
}

/// A status that outlives the pause that has ended, until Telemost has it again. Telemost has one timer
/// for the availability, the status and the pause: the pause's end takes the status off for everyone.
#[derive(Clone, Debug, PartialEq)]
struct Again {
    status: SentStatus,
    /// When the pause ended: Telemost may tell of no status since then.
    over: Timestamp,
}

impl Again {
    /// Whether Telemost has been told another status since: `st` (none if `None`), told at `told_at`. None
    /// told at the pause's end, or with no time, is what the end itself leaves.
    fn superseded(&self, st: Option<&CustomStatus>, told_at: Option<Timestamp>) -> bool {
        let later = told_at
            .zip(self.status.set_at)
            .is_some_and(|(told, set)| told > set + SET_SLACK);
        match st {
            Some(st) => later || st.in_meeting || (&st.emoji, &st.text) != (&self.status.emoji, &self.status.sent),
            None => later && told_at.is_some_and(|t| t.abs_diff(self.over) > SET_SLACK),
        }
    }
}

/// Telemost told the own status `st` at `told_at`: one waiting to be sent again gives way to another.
fn forget_superseded(st: Option<&CustomStatus>, told_at: Option<Timestamp>) {
    AGAIN.with_borrow_mut(|again| _ = again.take_if(|a| a.superseded(st, told_at)));
}

/// Ends the pause of `s` if it is over at `now` ([`end_pause`]). Returns the status to be sent again: one
/// whose own deadline is known and has not come. One of an unknown deadline, set elsewhere, could stay for
/// good.
fn take_over_pause(s: &mut Snapshot, now: Timestamp) -> Option<Again> {
    let over = s.paused.filter(|p| !p.active_at(now))?.until?;
    let sent = sent_status();
    let told = s.user(&s.me).and_then(|u| u.status.clone());
    end_pause(s, now);
    let told = told.filter(|st| !st.in_meeting)?;
    let kept = s.user(&s.me)?.status.as_ref()?;
    let status = match sent.filter(|r| r.agrees(&told, true)) {
        Some(r) => r,
        None => SentStatus {
            emoji: kept.emoji.clone(),
            text: kept.text.clone(),
            sent: kept.text.clone(),
            until: Some(told.until?),
            set_at: Some(over),
            told: true,
        },
    };
    Some(Again { status, over })
}

/// Ends the pause here if it is over at `now`, and returns whether it is; a status that outlives it waits
/// to be sent again.
pub(super) fn pause_over(c: Ctx, now: Timestamp) -> bool {
    let over = |s: &Snapshot| s.paused.is_some_and(|p| !p.active_at(now));
    if !c.snap.with_untracked(over) {
        return false;
    }
    let again = c.snap.try_update(|s| {
        // A poll asked before does not bring the pause back.
        status_ended(s.me.clone());
        take_over_pause(s, now)
    });
    if c.live
        && let Some(again) = again.flatten()
    {
        AGAIN.set(Some(again));
    }
    true
}

/// Telemost told the pause of notifications, `None` once they are on again.
pub(super) fn apply_pause(c: Ctx, pause: Option<Pause>) {
    if pause.is_none() {
        // Over by itself, if it is about its time: the status goes on.
        pause_over(c, now_mcs() + ECHO_SLACK);
    }
    if c.snap.with_untracked(|s| s.paused != pause) {
        c.snap.update(|s| s.paused = pause);
    }
}

/// What Telemost, with its one timer, is still to be told at `now`: during a pause, that the own status
/// is over, as its own deadline has come; after one, the status `again`.
fn owed(s: &Snapshot, again: Option<&Again>, sent: Option<&SentStatus>, now: Timestamp) -> Option<StatusChange> {
    if s.paused.is_some_and(|p| p.active_at(now)) {
        let st = s.user(&s.me)?.status.as_ref().filter(|st| !st.in_meeting)?;
        let over = own_until(st, sent, true).is_some_and(|t| t <= now);
        return over.then_some(StatusChange::Custom(None, None));
    }
    let r = &again?.status;
    r.until
        .is_none_or(|t| t > now)
        .then(|| StatusChange::Again(Box::new(r.clone())))
}

/// How soon what is owed ([`owed`]) is tried again; twice as long each time, up to [`OWED_AT_MOST`].
const OWED_RETRY: Timestamp = 60_000_000;
const OWED_AT_MOST: Timestamp = 32 * OWED_RETRY;

/// How often [`check_own_status`] looks while the window is hidden and its clock stands.
pub const OWN_STATUS_EVERY: std::time::Duration = std::time::Duration::from_secs(30);

/// Whether the own status may be asked for by itself at `now`, no sooner than `next`: not while the polls
/// wait after a refusal. What the user does goes at once.
fn may_verify(now: Timestamp, next: Timestamp, backoff: &Backoff) -> bool {
    now >= next && !backoff.active(now as f64 / 1000.0)
}

/// Ends the pause once it is over, and tells Telemost what its one timer leaves wrong ([`owed`]): a
/// status that outlives the pause is sent again with the time left, one that ends inside the pause is
/// taken off.
pub fn check_own_status(c: Ctx) {
    let now = now_mcs();
    pause_over(c, now);
    let owes = move || {
        AGAIN.with_borrow(|again| {
            c.snap
                .with_untracked(|s| owed(s, again.as_ref(), sent_status().as_ref(), now_mcs()))
        })
    };
    if owes().is_none() {
        AGAIN.set(None);
        return OWED_TRY.set((0, 0));
    }
    // Connected, and no change of the user's is on its way.
    let ready = move || {
        c.live
            && c.online.get_untracked()
            && c.phase.get_untracked() == Phase::Ready
            && !STATUS_QUEUE.with_borrow(|q| q.busy)
    };
    let (next, wait) = OWED_TRY.get();
    if !ready() || !may_verify(now, next, &BACKOFF.get()) {
        return;
    }
    let wait = (wait * 2).clamp(OWED_RETRY, OWED_AT_MOST);
    OWED_TRY.set((now + wait, wait));
    let me = c.snap.with_untracked(|s| s.me.clone());
    spawn_local(async move {
        // Another device may have changed it while Mostik was offline or the computer slept: only this very
        // request tells. Without its answer, or with all else changed meanwhile, next time, if still owed.
        let asked = ask_presence(c, std::slice::from_ref(&me)).await;
        if asked.more
            && asked.own
            && ready()
            && c.snap.with_untracked(|s| s.me == me)
            && let Some(change) = owes()
        {
            set_status_then(c, change, now_mcs(), |result| {
                if let Err(e) = result {
                    leptos::logging::warn!("own status: {e}");
                }
            });
        }
    });
}

/// The status the dialog set last, as Telemost has it: the text the user wrote, the text sent with
/// the end saying when it clears, and its own deadline. The dialog opens such a status with the
/// user's text, and a pause keeps its deadline across a restart. Kept with the account, and in
/// memory for the session, also if `localStorage` refuses it.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SentStatus {
    pub emoji: String,
    pub text: String,
    pub sent: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<Timestamp>,
    /// When Mostik sent it (µs): a status Telemost was told clearly later is another one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub set_at: Option<Timestamp>,
    /// The text is as Telemost had it, not as the user wrote it: a status set elsewhere, sent on with
    /// a change of availability or a pause. An end saying when it clears may have come with it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub told: bool,
}

const SENT_KEY: &str = "mostik.status.sent";

/// How far Telemost's echo may put the deadline off the one sent: it counts from its own clock.
const ECHO_SLACK: Timestamp = 5_000_000;

/// How much later still: the seconds sent are whole, counted up from the deadline recorded.
const COUNTED_UP: Timestamp = 1_000_000;

impl SentStatus {
    /// The status as it is sent, with its own deadline.
    fn status(&self) -> CustomStatus {
        CustomStatus {
            until: self.until,
            emoji: self.emoji.clone(),
            text: self.sent.clone(),
            in_meeting: false,
        }
    }

    /// Whether `st` is this status: the same emoji and text sent, and a deadline that agrees. During
    /// a pause (`paused`) Telemost tells none; otherwise one set elsewhere with the same text and
    /// another deadline is another status.
    pub fn agrees(&self, st: &CustomStatus, paused: bool) -> bool {
        let deadline = match (st.until, self.until) {
            (None, None) => true,
            (Some(a), Some(b)) => b.saturating_sub(ECHO_SLACK) <= a && a <= b + ECHO_SLACK + COUNTED_UP,
            (None, Some(_)) => paused,
            (Some(_), None) => false,
        };
        !st.in_meeting && (&self.emoji, &self.sent) == (&st.emoji, &st.text) && deadline
    }
}

thread_local! {
    /// The last record of the session: `None` before any, `Some(None)` after a status taken off.
    static SENT: std::cell::RefCell<Option<Option<SentStatus>>> = const { std::cell::RefCell::new(None) };
    /// The status to be sent again after a pause.
    static AGAIN: std::cell::RefCell<Option<Again>> = const { std::cell::RefCell::new(None) };
    /// When what is owed ([`owed`]) may be tried next (µs), and how long that wait is.
    static OWED_TRY: std::cell::Cell<(Timestamp, Timestamp)> = const { std::cell::Cell::new((0, 0)) };
}

/// What the dialog set last ([`SentStatus`]).
pub fn sent_status() -> Option<SentStatus> {
    SENT.with_borrow(Clone::clone)
        .unwrap_or_else(|| crate::storage::load(SENT_KEY))
}

/// The record goes with the account: at a sign-out or when the page leaves it.
pub fn forget_sent() {
    SENT.set(Some(None));
    AGAIN.set(None);
}

/// What the dialog opens the own status with ([`opened`]).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Opened {
    pub text: String,
    pub until: Option<Timestamp>,
    /// The text is as Telemost has it, not as the user wrote it: with no record of it, here, an end
    /// saying when it clears may have come from Mostik elsewhere.
    pub as_told: bool,
}

/// The text and the own deadline the dialog opens `current` with: for the status it set last, the
/// text the user wrote and the deadline recorded; for any other, its text as it is and its deadline.
/// `None` when that deadline has come: the status is gone, even if the snapshot has not heard so.
pub fn opened(current: &CustomStatus, sent: Option<&SentStatus>, paused: bool, now: Timestamp) -> Option<Opened> {
    let opened = match sent.filter(|r| r.agrees(current, paused)) {
        Some(r) => Opened {
            text: r.text.clone(),
            until: r.until,
            as_told: r.told,
        },
        None => Opened {
            text: current.text.clone(),
            until: current.until,
            as_told: true,
        },
    };
    if opened.until.is_some_and(|t| t <= now) {
        return None;
    }
    Some(Opened {
        until: opened.until.filter(|_| !current.in_meeting),
        ..opened
    })
}

/// Records `status` the dialog set, whose text the user wrote as `text`, for tests; a status taken off
/// leaves no record.
#[cfg(test)]
fn remember_sent(status: Option<&CustomStatus>, text: &str) {
    keep_sent(status.map(|st| SentStatus {
        emoji: st.emoji.clone(),
        text: text.to_owned(),
        sent: st.text.clone(),
        until: st.until,
        set_at: None,
        told: false,
    }));
}

/// Keeps `record` ([`SentStatus`]); `None` forgets the one there is.
fn keep_sent(record: Option<SentStatus>) {
    match &record {
        Some(r) => crate::storage::save(SENT_KEY, r),
        None => crate::storage::remove(SENT_KEY),
    }
    SENT.set(Some(record));
}

/// Even a fraction of a second left must not turn a timed status into an indefinite one, nor a
/// deadline that came while the change waited.
fn remaining(until: Timestamp, now: Timestamp) -> u64 {
    until.saturating_sub(now).div_ceil(1_000_000).max(1)
}

/// How long a status text may be, with the end saying when it clears, as the status field allows.
pub const STATUS_MAX_CHARS: usize = 100;

/// The text of a status set in the dialog ends with `until`, when its own deadline is: Telemost
/// shows others only the text. "In a meeting" that Telemost itself puts on stays as it is.
fn tell_until(st: &mut CustomStatus, until: Option<&str>) {
    if !st.in_meeting {
        st.text = time::with_until(&st.text, until, STATUS_MAX_CHARS);
    }
}

pub fn set_status(c: Ctx, change: StatusChange) {
    set_status_then(c, change, now_mcs(), move |result| {
        if let Err(e) = result {
            super::report(c, e);
        }
    });
}

/// What a change sends at `now`, and the record to keep once Telemost has it: `None` leaves the one
/// there is.
struct Outgoing {
    availability: Availability,
    status: Option<CustomStatus>,
    until: Option<Timestamp>,
    record: Option<Option<SentStatus>>,
}

/// [`StatusChange::resolve`] with `sent` ([`sent_status`]); `words` tells when a status ends.
fn outgoing(
    change: StatusChange,
    s: &Snapshot,
    now: Timestamp,
    sent: Option<&SentStatus>,
    words: impl Fn(Timestamp) -> String,
) -> Outgoing {
    // Only the dialog's status gets the end. A pause, away or active send the text as it is: the
    // status's own deadline has not changed, and the pause's end is not the status's.
    let custom = matches!(change, StatusChange::Custom(..) | StatusChange::Chosen(..));
    // One sent again has its own record: Telemost's word of the pause's end may have dropped the one kept.
    let again = match &change {
        StatusChange::Again(r) => Some(SentStatus::clone(r)),
        _ => None,
    };
    let (availability, mut status, until) = change.resolve(s, now, sent);
    let sent = again.as_ref().or(sent);
    let written = status.as_ref().map(|st| st.text.clone()).unwrap_or_default();
    if custom && let Some(st) = &mut status {
        let words = st.until.map(&words);
        tell_until(st, words.as_deref());
    }
    // Any change records the status it sends with its own deadline and when: a pause turned on keeps
    // it across a restart, also for a status set elsewhere, and a record of another status goes. A
    // status sent on keeps the text the user wrote, and one set elsewhere is recorded as Telemost has
    // it. Not "In a meeting", which Telemost takes off after the call.
    let record = match &status {
        Some(st) if st.in_meeting => None,
        None => Some(None),
        Some(st) => Some(Some(match sent.filter(|r| !custom && r.agrees(st, false)) {
            Some(r) => SentStatus {
                until: st.until,
                set_at: Some(now),
                ..r.clone()
            },
            None => SentStatus {
                emoji: st.emoji.clone(),
                text: if custom { written } else { st.text.clone() },
                sent: st.text.clone(),
                until: st.until,
                set_at: Some(now),
                told: !custom,
            },
        })),
    };
    Outgoing {
        availability,
        status,
        until,
        record,
    }
}

/// Status changes go one at a time, in the order asked for: the next one is reckoned and goes once
/// Telemost has answered the one before, from what that left. A change waiting last gives its place
/// only to one of the same kind ([`same_kind`]).
pub(crate) struct StatusQueue<T> {
    busy: bool,
    waiting: std::collections::VecDeque<T>,
}

impl<T> StatusQueue<T> {
    pub(crate) const fn new() -> Self {
        Self {
            busy: false,
            waiting: std::collections::VecDeque::new(),
        }
    }

    /// `item` is asked for: `Ok` to go now, or, while one is on its way, `Err` with the one waiting
    /// last that it takes the place of, if `same` as it.
    pub(crate) fn ask(&mut self, item: T, same: impl Fn(&T, &T) -> bool) -> Result<T, Option<T>> {
        if !self.busy {
            self.busy = true;
            return Ok(item);
        }
        if let Some(last) = self.waiting.back_mut()
            && same(last, &item)
        {
            return Err(Some(std::mem::replace(last, item)));
        }
        self.waiting.push_back(item);
        Err(None)
    }

    /// The one on its way is answered: the next to go, if one waits.
    pub(crate) fn answered(&mut self) -> Option<T> {
        let next = self.waiting.pop_front();
        self.busy = next.is_some();
        next
    }
}

/// Whether `later` may take the place of `earlier` waiting: availability of availability, a pause
/// of a pause. A status of the dialog never gives its place, nor takes another's.
pub(crate) fn same_kind(earlier: &StatusChange, later: &StatusChange) -> bool {
    let kind = |change: &StatusChange| match change {
        StatusChange::Availability(Availability::DoNotDisturb, _) => Some(true),
        StatusChange::Availability(..) => Some(false),
        StatusChange::Custom(..) | StatusChange::Chosen(..) | StatusChange::Again(..) => None,
    };
    kind(earlier).is_some() && kind(earlier) == kind(later)
}

/// What is told of a status change: applied, not sent (another took its place), or the error.
type Done = Box<dyn FnOnce(Result<bool, String>)>;

thread_local! {
    static STATUS_QUEUE: std::cell::RefCell<StatusQueue<(StatusChange, Timestamp, Done)>> =
        const { std::cell::RefCell::new(StatusQueue::new()) };
}

/// [`set_status`] as counted at `now`, then `done` with Telemost's answer: `true` once applied,
/// `false` when a change of the same kind asked for later took its place before it went, or the error
/// in the words of the interface. One asked for while another is on its way goes after it, its
/// deadline still counted from `now`.
pub fn set_status_then(
    c: Ctx,
    change: StatusChange,
    now: Timestamp,
    done: impl FnOnce(Result<bool, String>) + 'static,
) {
    let done: Done = Box::new(done);
    if !c.live {
        return send_change(c, change, now, done);
    }
    match STATUS_QUEUE.with_borrow_mut(|q| q.ask((change, now, done), |a, b| same_kind(&a.0, &b.0))) {
        Ok((change, now, done)) => send_change(c, change, now, done),
        Err(replaced) => {
            if let Some((_, _, done)) = replaced {
                done(Ok(false));
            }
        }
    }
}

/// `change` as it goes at `now`: a status whose deadline came while it waited is over, and none goes, rather
/// than that one for a second or for the length of a pause.
fn lapsed(change: StatusChange, now: Timestamp) -> StatusChange {
    match change {
        StatusChange::Custom(Some(_), Some(until)) | StatusChange::Chosen(Some(_), Some(until)) if until <= now => {
            StatusChange::Custom(None, None)
        }
        change => change,
    }
}

/// A session begins, its snapshot with no statuses: the own one is not known till Telemost tells it.
pub(super) fn new_session(c: Ctx) {
    c.heartbeats.set(Heartbeats::default());
    let me = c.snap.with_untracked(|s| s.me.clone());
    STATUS_AT.with_borrow_mut(|told| told.remove(&me));
}

/// How long after the own status was not told it is asked for once more ([`send_change`]).
const STATUS_ASKED_AGAIN: std::time::Duration = std::time::Duration::from_millis(1500);

async fn wait(time: std::time::Duration) {
    let promise = js_sys::Promise::new(&mut |done, _| {
        set_timeout(move || _ = done.call0(&wasm_bindgen::JsValue::NULL), time);
    });
    let _ = wasm_bindgen_futures::JsFuture::from(promise).await;
}

/// Whether the status `user` has is known, or that they have none: not right after the start, before the
/// first answer about presence.
fn status_known(user: &UserId) -> bool {
    STATUS_AT.with_borrow(|told| told.contains_key(user))
}

/// Sends `change` ([`send_reckoned`]), after asking for the own status if it is not known: a change of
/// availability sends the status on, one of the status sends the availability on, and what is not known
/// would be taken off.
fn send_change(c: Ctx, change: StatusChange, now: Timestamp, done: Done) {
    let me = c.snap.with_untracked(|s| s.me.clone());
    if !c.live || status_known(&me) {
        return send_reckoned(c, change, now, done);
    }
    spawn_local(async move {
        ask_presence(c, std::slice::from_ref(&me)).await;
        // Once more a little later if Telemost did not tell (`Status` 8 when asked too much at once); then the
        // change goes all the same: a pause is to end when asked.
        if !status_known(&me) {
            wait(STATUS_ASKED_AGAIN).await;
        }
        if !status_known(&me) {
            ask_presence(c, std::slice::from_ref(&me)).await;
        }
        send_reckoned(c, change, now, done);
    });
}

/// Sends `change`, reckoned at `now`, when it was asked for, from what the snapshot has; then the one
/// waiting. The time left is counted when it goes.
fn send_reckoned(c: Ctx, change: StatusChange, now: Timestamp, done: Done) {
    let change = lapsed(change, now_mcs());
    let (me, out) = c.snap.with_untracked(|s| {
        let sent = sent_status();
        (
            s.me.clone(),
            outgoing(change, s, now, sent.as_ref(), time::status_until),
        )
    });
    let Outgoing {
        availability,
        status,
        until,
        record,
    } = out;
    let duration = until.map(|t| remaining(t, now_mcs()));
    let (emoji, text) = status
        .clone()
        .map_or((String::new(), String::new()), |s| (s.emoji, s.text));
    let apply = move |c: Ctx| {
        // Recorded once Telemost has it.
        if let Some(record) = record {
            keep_sent(record);
        }
        AGAIN.set(None);
        apply_told(
            c,
            vec![PresenceInfo {
                user: me.clone(),
                heartbeat_ago_ms: None,
                heartbeat_at_ms: None,
                online_for_secs: None,
                heartbeat_hidden: false,
                availability,
                status: status.clone(),
                status_unknown: false,
                heartbeat_unknown: true,
                status_at: None,
            }],
            next_status_rev(),
            true,
        );
        // What Telemost will say in the `status` bucket a moment later.
        let pause = (availability == Availability::DoNotDisturb).then_some(Pause { until });
        if c.snap.with_untracked(|s| s.paused != pause) {
            c.snap.update(|s| s.paused = pause);
        }
    };
    if !c.live {
        apply(c);
        return done(Ok(true));
    }
    spawn_local(async move {
        let result = match bridge::set_status(availability.code(), &emoji, &text, duration).await {
            Ok(()) => {
                apply(c);
                Ok(true)
            }
            Err(e) => Err(format!("{}: {}", tr().err_status, super::in_own_words(&e.to_string()))),
        };
        done(result);
        if let Some((change, now, done)) = STATUS_QUEUE.with_borrow_mut(StatusQueue::answered) {
            send_change(c, change, now, done);
        }
    });
}

/// A change [`prepare`]d for tests, to be [`confirm`]ed.
#[cfg(test)]
pub(crate) struct Pending(Outgoing);

/// [`set_status_then`] up to the request, on `s` at `now`, for tests.
#[cfg(test)]
pub(crate) fn prepare(s: &Snapshot, change: StatusChange, now: Timestamp) -> Pending {
    prepare_with(s, change, now, |t| format!("до {}", t / 60_000_000))
}

/// [`prepare`] with `words` telling a deadline as the status's end, for tests.
#[cfg(test)]
pub(crate) fn prepare_with(
    s: &Snapshot,
    change: StatusChange,
    now: Timestamp,
    words: impl Fn(Timestamp) -> String,
) -> Pending {
    let sent = sent_status();
    Pending(outgoing(change, s, now, sent.as_ref(), words))
}

/// Telemost's yes to `p`, for tests: the record kept and the status applied as [`set_status_then`]
/// does.
#[cfg(test)]
pub(crate) fn confirm(s: &mut Snapshot, Pending(out): Pending) {
    if let Some(record) = out.record {
        keep_sent(record);
    }
    let info = PresenceInfo {
        user: s.me.clone(),
        heartbeat_ago_ms: None,
        heartbeat_at_ms: None,
        online_for_secs: None,
        heartbeat_hidden: false,
        availability: out.availability,
        status: out.status,
        status_unknown: false,
        heartbeat_unknown: true,
        status_at: None,
    };
    update_presence_as(s, vec![info], |_| false, true);
    s.paused = (out.availability == Availability::DoNotDisturb).then_some(Pause { until: out.until });
}

/// [`set_status_then`] that Telemost says yes to, on `s` at `now`, for tests. Returns what goes to
/// Telemost.
#[cfg(test)]
pub(crate) fn send_now(
    s: &mut Snapshot,
    change: StatusChange,
    now: Timestamp,
) -> (Availability, Option<CustomStatus>, Option<Timestamp>) {
    send_now_with(s, change, now, |t| format!("до {}", t / 60_000_000))
}

/// [`send_now`] with `words` telling a deadline as the status's end, for tests.
#[cfg(test)]
pub(crate) fn send_now_with(
    s: &mut Snapshot,
    change: StatusChange,
    now: Timestamp,
    words: impl Fn(Timestamp) -> String,
) -> (Availability, Option<CustomStatus>, Option<Timestamp>) {
    let p = prepare_with(s, change, now, words);
    let wire = (p.0.availability, p.0.status.clone(), p.0.until);
    confirm(s, p);
    wire
}

/// Mostik restarted, for tests: the record is only in `localStorage`, and during a pause Telemost
/// tells the own status with no deadline.
#[cfg(test)]
pub(crate) fn restart(s: &mut Snapshot) {
    SENT.set(None);
    let paused = s.paused.is_some();
    let me = s.me.clone();
    if let Some(st) = s.users.iter_mut().find(|u| u.id == me).and_then(|u| u.status.as_mut())
        && paused
    {
        st.until = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn saving_or_clearing_a_status_keeps_the_current_pause() {
        let mut s = mostik_core::mock::demo(0);
        let status = s.user(&s.me).unwrap().status.clone();
        let now = 100_000_000;
        let end = now + 3_600_000_000;
        s.paused = Some(Pause { until: Some(end) });
        for (st, deadline) in [
            (status.clone(), None),
            (status.clone(), Some(now + 1_800_000_000)),
            (None, None),
        ] {
            let (a, saved, until) = StatusChange::Custom(st.clone(), deadline).resolve(&s, now, None);
            assert_eq!(a, Availability::DoNotDisturb);
            assert_eq!(remaining(until.unwrap(), now), 3600);
            assert_eq!(saved, st);
        }
        s.users.iter_mut().find(|u| u.id == s.me).unwrap().availability = Availability::DoNotDisturb;
        let (a, _, until) = StatusChange::Custom(status.clone(), Some(end + 1_800_000_000)).resolve(&s, end, None);
        assert_eq!(a, Availability::Default);
        assert_eq!(until, Some(end + 1_800_000_000));
        s.paused = Some(Pause { until: None });
        assert_eq!(
            StatusChange::Custom(status, Some(now + 1_800_000_000))
                .resolve(&s, now, None)
                .2,
            None
        );
    }

    #[test]
    fn saving_during_a_pause_then_resuming_uses_only_the_status_timer() {
        let four_hours = Some(14_400_000_000);
        for (original, edit_text, edit_emoji, deadline, expected) in [
            (None, false, false, None, None),
            (four_hours, false, false, None, four_hours),
            (None, true, false, None, None),
            (four_hours, true, false, None, None),
            (four_hours, false, true, Some(3_700_000_000), Some(3_700_000_000)),
        ] {
            let mut s = mostik_core::mock::demo(0);
            s.paused = Some(Pause {
                until: Some(1_800_000_000),
            });
            let me = s.users.iter_mut().find(|u| u.id == s.me).unwrap();
            me.availability = Availability::DoNotDisturb;
            let old = me.status.as_mut().unwrap();
            old.until = original;
            let mut edited = old.clone();
            edited.until = None;
            if edit_text {
                edited.text = "Vacation".into();
            }
            if edit_emoji {
                edited.emoji = "🏖".into();
            }
            let (availability, status, until) =
                StatusChange::Custom(Some(edited), deadline).resolve(&s, 100_000_000, None);
            assert_eq!(availability, Availability::DoNotDisturb);
            assert_eq!(until, Some(1_800_000_000));
            let mut echo = PresenceInfo {
                user: s.me.clone(),
                heartbeat_ago_ms: None,
                heartbeat_at_ms: None,
                online_for_secs: None,
                heartbeat_hidden: false,
                availability,
                status,
                status_unknown: false,
                heartbeat_unknown: false,
                status_at: None,
            };
            update_presence(&mut s, vec![echo.clone()], |_| false);
            echo.status.as_mut().unwrap().until = None;
            update_presence(&mut s, vec![echo], |_| false);
            let (_, saved, until) =
                StatusChange::Availability(Availability::Default, None).resolve(&s, 300_000_000, None);
            assert_eq!(saved.unwrap().until, expected);
            assert_eq!(until, expected);
        }
    }

    #[test]
    fn a_status_whose_deadline_came_while_it_waited_does_not_go() {
        let s = mostik_core::mock::demo(0);
        let status = || s.user(&s.me).unwrap().status.clone();
        assert!(status().is_some());
        let gone = |change| matches!(lapsed(change, 100), StatusChange::Custom(None, None));
        assert!(gone(StatusChange::Custom(status(), Some(100))));
        assert!(gone(StatusChange::Chosen(status(), Some(99))));
        assert!(!gone(StatusChange::Custom(status(), Some(101))));
        assert!(!gone(StatusChange::Custom(status(), None)));
    }

    #[test]
    fn changing_availability_sends_only_the_time_left_on_the_status() {
        let mut s = mostik_core::mock::demo(0);
        let status = s.user(&s.me).unwrap().status.clone();
        let (_, timed, end) = StatusChange::Custom(status, Some(3_600_000_000)).resolve(&s, 0, None);
        s.users.iter_mut().find(|u| u.id == s.me).unwrap().status = timed;
        for a in [Availability::Away, Availability::Default] {
            let now = 600_000_000;
            let (_, status, until) = StatusChange::Availability(a, None).resolve(&s, now, None);
            assert_eq!(status.unwrap().until, end);
            assert_eq!(remaining(until.unwrap(), now), 3000);
            assert_eq!(remaining(until.unwrap(), end.unwrap() - 1), 1);
            assert_eq!(
                StatusChange::Availability(a, None).resolve(&s, end.unwrap(), None),
                (a, None, None)
            );
        }
        let (_, status, until) = StatusChange::Availability(Availability::DoNotDisturb, Some(60)).resolve(&s, 0, None);
        assert_eq!(until, Some(60_000_000));
        assert_eq!(status.unwrap().until, end);
    }

    #[test]
    fn resuming_early_keeps_the_status_deadline_across_pause_echoes() {
        for seconds in [None, Some(4 * 3600), Some(60)] {
            let mut s = mostik_core::mock::demo(0);
            let original = s.user(&s.me).unwrap().status.clone();
            let (_, status, end) = StatusChange::Custom(original, seconds.map(|d| d * 1_000_000)).resolve(&s, 0, None);
            s.users.iter_mut().find(|u| u.id == s.me).unwrap().status = status;
            let (availability, status, until) =
                StatusChange::Availability(Availability::DoNotDisturb, Some(1800)).resolve(&s, 0, None);
            assert_eq!(until, Some(1_800_000_000));
            assert_eq!(status.as_ref().unwrap().until, end);
            s.paused = Some(Pause { until });
            let mut echo = PresenceInfo {
                user: s.me.clone(),
                heartbeat_ago_ms: None,
                heartbeat_at_ms: None,
                online_for_secs: None,
                heartbeat_hidden: false,
                availability,
                status,
                status_unknown: false,
                heartbeat_unknown: false,
                status_at: None,
            };
            update_presence(&mut s, vec![echo.clone()], |_| false);
            echo.status.as_mut().unwrap().until = None;
            update_presence(&mut s, vec![echo.clone()], |_| false);
            let now = 300_000_000;
            for a in [Availability::Default, Availability::Away] {
                let (_, saved, until) = StatusChange::Availability(a, None).resolve(&s, now, None);
                if seconds == Some(60) {
                    assert_eq!((saved, until), (None, None));
                } else {
                    assert_eq!(saved.unwrap().until, end);
                    assert_eq!(until.map(|t| remaining(t, now)), seconds.map(|d| d - 300));
                }
            }
            // Another device changed the status during the pause. Its own timer is unknown.
            echo.status.as_mut().unwrap().text = "Other".into();
            update_presence(&mut s, vec![echo], |_| false);
            let (_, saved, until) = StatusChange::Availability(Availability::Default, None).resolve(&s, now, None);
            assert_eq!(saved.unwrap().text, "Other");
            assert_eq!(until, None);
        }
    }

    fn me(s: &mut Snapshot) -> &mut User {
        let id = s.me.clone();
        s.users.iter_mut().find(|u| u.id == id).unwrap()
    }

    fn lunch(text: &str) -> CustomStatus {
        CustomStatus {
            until: None,
            emoji: "🍔".into(),
            text: text.into(),
            in_meeting: false,
        }
    }

    /// Set in the dialog, echoed by Telemost a little off, opened the next day with another clock:
    /// the dialog has the user's text back, brackets of the user's included, and saving it again
    /// gives one end. Away sends the text as it is.
    #[test]
    fn the_dialog_gets_back_the_text_the_user_wrote() {
        let mut s = mostik_core::mock::demo(0);
        s.paused = None;
        me(&mut s).availability = Availability::Default;
        let hour = 3_600_000_000;
        let (_, status, _) = StatusChange::Custom(Some(lunch("Обед (до 15:30)")), Some(16 * hour)).resolve(&s, 0, None);
        let mut st = status.unwrap();
        tell_until(&mut st, Some("до 20 дек. 09:00"));
        assert_eq!(st.text, "Обед (до 15:30) (до 20 дек. 09:00)");
        remember_sent(Some(&st), "Обед (до 15:30)");
        let sent = sent_status().unwrap();
        me(&mut s).status = Some(CustomStatus {
            until: Some(16 * hour + 700_000),
            ..st.clone()
        });
        let (_, resent, _) = StatusChange::Availability(Availability::Away, None).resolve(&s, hour, Some(&sent));
        assert_eq!(resent.unwrap().text, st.text);
        let current = me(&mut s).status.clone().unwrap();
        let Opened { text, until, .. } = opened(&current, Some(&sent), false, 10 * hour).unwrap();
        assert_eq!((text.as_str(), until), ("Обед (до 15:30)", Some(16 * hour)));
        let (_, status, _) =
            StatusChange::Custom(Some(lunch(&text)), Some(16 * hour)).resolve(&s, 10 * hour, Some(&sent));
        let mut again = status.unwrap();
        tell_until(&mut again, Some("until 4:00 PM"));
        assert_eq!(again.text, "Обед (до 15:30) (until 4:00 PM)");
        // Another status, set elsewhere, opens as it is.
        let other = CustomStatus {
            text: "Обед (до 20 дек. 09:00)".into(),
            ..current.clone()
        };
        assert_eq!(
            opened(&other, Some(&sent), false, 10 * hour).unwrap().text,
            "Обед (до 20 дек. 09:00)"
        );
        // Taking the status off forgets it.
        remember_sent(None, "");
        assert_eq!(sent_status(), None);
    }

    /// After a restart during a pause the snapshot has no deadline of the status, the record has:
    /// resuming sends it, and the dialog opens with it.
    #[test]
    fn a_pause_after_a_restart_keeps_the_recorded_deadline() {
        let mut s = mostik_core::mock::demo(0);
        let (now, own, pause_end) = (100_000_000, 3_000_000_000, 5_000_000_000);
        s.paused = Some(Pause { until: Some(pause_end) });
        me(&mut s).availability = Availability::DoNotDisturb;
        me(&mut s).status = Some(lunch("Обед (до 00:50)"));
        let sent = SentStatus {
            emoji: "🍔".into(),
            text: "Обед".into(),
            sent: "Обед (до 00:50)".into(),
            until: Some(own),
            set_at: None,
            told: false,
        };
        let (a, status, until) = StatusChange::Availability(Availability::Default, None).resolve(&s, now, Some(&sent));
        assert_eq!(
            (a, status.unwrap().until, until),
            (Availability::Default, Some(own), Some(own))
        );
        let (_, status, until) = StatusChange::Custom(Some(lunch("Обед")), None).resolve(&s, now, Some(&sent));
        assert_eq!((status.unwrap().until, until), (Some(own), Some(pause_end)));
        assert_eq!(
            opened(me(&mut s).status.as_ref().unwrap(), Some(&sent), true, now).map(|o| (o.text, o.until)),
            Some(("Обед".into(), Some(own)))
        );
        // The same status chosen anew has no record of its own deadline.
        let (_, status, _) = StatusChange::Custom(Some(lunch("Обед (до 00:50)")), None).resolve(&s, now, None);
        assert_eq!(status.unwrap().until, None);
    }

    /// An own deadline that has come during a pause takes the status off: resuming sends none, the
    /// dialog opens empty, and the status saved again has the dialog's deadline, not the past one.
    #[test]
    fn an_own_deadline_gone_during_a_pause_is_none() {
        let mut s = mostik_core::mock::demo(0);
        let (own, now, pause_end) = (1_000_000_000, 2_000_000_000, 5_000_000_000);
        s.paused = Some(Pause { until: Some(pause_end) });
        me(&mut s).availability = Availability::DoNotDisturb;
        me(&mut s).status = Some(lunch("Обед (до 00:16)"));
        let sent = SentStatus {
            emoji: "🍔".into(),
            text: "Обед".into(),
            sent: "Обед (до 00:16)".into(),
            until: Some(own),
            set_at: None,
            told: false,
        };
        let (_, status, until) = StatusChange::Custom(Some(lunch("Обед")), None).resolve(&s, now, Some(&sent));
        assert_eq!((status.unwrap().until, until), (None, Some(pause_end)));
        let (_, status, until) = StatusChange::Availability(Availability::Default, None).resolve(&s, now, Some(&sent));
        assert_eq!((status, until), (None, None));
        assert_eq!(
            opened(me(&mut s).status.as_ref().unwrap(), Some(&sent), true, now),
            None
        );
        // So is the snapshot's own one that has come.
        me(&mut s).status.as_mut().unwrap().until = Some(own);
        let (_, status, _) = StatusChange::Custom(Some(lunch("Обед (до 00:16)")), None).resolve(&s, now, None);
        assert_eq!(status.unwrap().until, None);
    }

    /// Resuming from a pause gives the same with and without a restart: before the own deadline
    /// the status keeps it, after it the status is gone. After a restart Telemost tells the status
    /// with no deadline during the pause, without one Mostik has kept its timer.
    #[test]
    fn resuming_from_a_pause_does_not_depend_on_a_restart() {
        let (own, pause_end) = (3_000_000_000, 5_000_000_000);
        let sent = SentStatus {
            emoji: "🍔".into(),
            text: "Обед".into(),
            sent: "Обед (до 00:50)".into(),
            until: Some(own),
            set_at: None,
            told: false,
        };
        for restarted in [false, true] {
            for (now, expected) in [
                (own - 1_000_000, (Some(Some(own)), Some(own))),
                (own, (None, None)),
                (own + 1_000_000, (None, None)),
            ] {
                let mut s = mostik_core::mock::demo(0);
                s.paused = Some(Pause { until: Some(pause_end) });
                me(&mut s).availability = Availability::DoNotDisturb;
                me(&mut s).status = Some(CustomStatus {
                    until: (!restarted).then_some(own),
                    ..lunch("Обед (до 00:50)")
                });
                let (a, status, until) =
                    StatusChange::Availability(Availability::Default, None).resolve(&s, now, Some(&sent));
                assert_eq!(a, Availability::Default);
                assert_eq!(
                    (status.map(|st| st.until), until),
                    expected,
                    "restarted {restarted}, at {now}"
                );
                let opened = opened(me(&mut s).status.as_ref().unwrap(), Some(&sent), true, now);
                assert_eq!(
                    opened.map(|o| o.until),
                    expected.0,
                    "opened, restarted {restarted}, at {now}"
                );
            }
        }
    }

    /// Outside a pause the record is of the status only with its deadline, give or take Telemost's
    /// clock: one set elsewhere with the same text and another deadline, or none, opens as it is.
    #[test]
    fn a_record_with_another_deadline_is_of_another_status() {
        let own = 3_600_000_000;
        let sent = SentStatus {
            emoji: "🍔".into(),
            text: "Обед".into(),
            sent: "Обед (до 01:00)".into(),
            until: Some(own),
            set_at: None,
            told: false,
        };
        let at = |until: Option<Timestamp>| CustomStatus {
            until,
            ..lunch("Обед (до 01:00)")
        };
        let text = |until, paused| opened(&at(until), Some(&sent), paused, 0).unwrap().text;
        assert_eq!(text(Some(own + ECHO_SLACK), false), "Обед");
        assert_eq!(text(Some(own - ECHO_SLACK), false), "Обед");
        assert_eq!(text(Some(own + ECHO_SLACK + COUNTED_UP), false), "Обед");
        assert_eq!(text(Some(own + ECHO_SLACK + COUNTED_UP + 1), false), "Обед (до 01:00)");
        assert_eq!(text(Some(own - ECHO_SLACK - 1), false), "Обед (до 01:00)");
        assert_eq!(text(None, false), "Обед (до 01:00)");
        assert_eq!(text(None, true), "Обед");
        // A record with no deadline is of a status with none.
        let never = SentStatus {
            until: None,
            ..sent.clone()
        };
        assert!(never.agrees(&at(None), false));
        assert!(!never.agrees(&at(Some(own)), false));
        assert!(!never.agrees(&at(Some(own)), true));
        // Nor is "In a meeting" or another emoji.
        assert!(!sent.agrees(
            &CustomStatus {
                in_meeting: true,
                ..at(Some(own))
            },
            false
        ));
        assert!(!sent.agrees(
            &CustomStatus {
                emoji: "☕".into(),
                ..at(Some(own))
            },
            false
        ));
        // Outside a pause the snapshot's deadline that disagrees is the one resuming keeps.
        let mut s = mostik_core::mock::demo(0);
        s.paused = None;
        me(&mut s).status = Some(at(Some(2 * own)));
        let (_, status, _) = StatusChange::Availability(Availability::Away, None).resolve(&s, 0, Some(&sent));
        assert_eq!(status.unwrap().until, Some(2 * own));
    }

    /// The record of the session stays in memory, also if `localStorage` refuses it, and goes with
    /// the account.
    #[test]
    fn the_record_is_forgotten_with_the_account() {
        let st = CustomStatus {
            until: Some(1),
            ..lunch("Обед (до 01:00)")
        };
        remember_sent(Some(&st), "Обед");
        crate::storage::remove(SENT_KEY);
        assert_eq!(sent_status().map(|r| r.text), Some("Обед".into()));
        remember_sent(Some(&st), "Обед");
        forget_sent();
        assert_eq!(sent_status(), None);
        remember_sent(None, "");
        assert_eq!(
            (sent_status(), crate::storage::load::<SentStatus>(SENT_KEY)),
            (None, None)
        );
    }

    const MINUTE: Timestamp = 60_000_000;

    fn at(h: u64, m: u64) -> Timestamp {
        (h * 60 + m) * MINUTE
    }

    fn fresh() -> Snapshot {
        remember_sent(None, "");
        let mut s = mostik_core::mock::demo(0);
        s.paused = None;
        me(&mut s).availability = Availability::Default;
        s
    }

    /// The pause ends by itself: a status whose own deadline came during it goes, one with a later
    /// deadline keeps it, and "Away" then sends the same; with and without a restart during the pause.
    #[test]
    fn a_pause_ending_by_itself_keeps_the_own_deadline() {
        for restarted in [false, true] {
            for (minutes, expected) in [(30, None), (120, Some(at(17, 0)))] {
                let mut s = fresh();
                send_now(
                    &mut s,
                    StatusChange::Custom(Some(lunch("Обед")), Some(at(15, 0) + minutes * 60_000_000)),
                    at(15, 0),
                );
                send_now(
                    &mut s,
                    StatusChange::Availability(Availability::DoNotDisturb, Some(3600)),
                    at(15, 0),
                );
                if restarted {
                    restart(&mut s);
                }
                end_pause(&mut s, at(16, 1));
                let what = format!("restarted {restarted}, {minutes} minutes");
                assert_eq!(s.paused, None);
                assert_eq!(me(&mut s).availability, Availability::Default);
                assert_eq!(
                    me(&mut s).status.as_ref().map(|st| st.until),
                    expected.map(Some),
                    "{what}"
                );
                let (_, status, until) =
                    send_now(&mut s, StatusChange::Availability(Availability::Away, None), at(16, 1));
                assert_eq!(
                    (status.map(|st| st.until), until),
                    (expected.map(Some), expected),
                    "{what}"
                );
            }
        }
    }

    /// What is owed at `now`, as [`check_own_status`] reckons it.
    fn owed_now(s: &Snapshot, again: Option<&Again>, now: Timestamp) -> Option<StatusChange> {
        owed(s, again, sent_status().as_ref(), now)
    }

    /// "Отпуск" for days, a pause for an hour: Telemost takes both off at the pause's end, so the status goes
    /// again then with the rest of its time and the user's text, also when Telemost has told of no status
    /// first. With and without a restart during the pause.
    #[test]
    fn a_status_that_outlives_the_pause_is_sent_again() {
        for restarted in [false, true] {
            for until in [Some(at(100, 0)), None] {
                let mut s = fresh();
                let (_, set, _) = send_now(&mut s, StatusChange::Custom(Some(lunch("Отпуск")), until), at(15, 0));
                let pause = StatusChange::Availability(Availability::DoNotDisturb, Some(3600));
                send_now(&mut s, pause, at(15, 0));
                if restarted {
                    restart(&mut s);
                }
                assert!(take_over_pause(&mut s, at(15, 59)).is_none());
                assert!(owed_now(&s, None, at(15, 59)).is_none());
                let again = take_over_pause(&mut s, at(16, 0)).unwrap();
                assert_eq!(s.paused, None);
                // Telemost's word that there is no status now.
                assert!(!again.superseded(None, None));
                assert!(!again.superseded(None, Some(at(16, 0) + 1_000_000)));
                told(&mut s, Availability::Default, None);
                assert_eq!(sent_status(), None);
                let change = owed_now(&s, Some(&again), at(16, 1)).unwrap();
                let wire = send_now(&mut s, change, at(16, 1));
                assert_eq!(wire, (Availability::Default, set, until), "restarted {restarted}");
                let record = sent_status().unwrap();
                assert_eq!((record.text.as_str(), record.until), ("Отпуск", until));
                assert_eq!((record.told, record.set_at), (false, Some(at(16, 1))));
                // Its own deadline has come before it went: nothing to send.
                assert_eq!(owed_now(&s, Some(&again), at(100, 0)).is_none(), until.is_some());
            }
        }
    }

    /// A status until 15:30, a pause until 16:00: at 15:30 the pause goes on without the status, its end
    /// the same. Nothing is owed before, nor once Telemost has it, nor at the pause's end.
    #[test]
    fn a_status_that_ends_inside_a_pause_is_taken_off() {
        for restarted in [false, true] {
            let mut s = fresh();
            let status = StatusChange::Custom(Some(lunch("Обед")), Some(at(15, 30)));
            send_now(&mut s, status, at(15, 0));
            let pause = StatusChange::Availability(Availability::DoNotDisturb, Some(3600));
            send_now(&mut s, pause, at(15, 0));
            if restarted {
                restart(&mut s);
            }
            assert!(owed_now(&s, None, at(15, 29)).is_none());
            let change = owed_now(&s, None, at(15, 30)).unwrap();
            let wire = send_now(&mut s, change, at(15, 30));
            assert_eq!(wire, (Availability::DoNotDisturb, None, Some(at(16, 0))));
            assert!(owed_now(&s, None, at(15, 31)).is_none());
            assert!(take_over_pause(&mut s, at(16, 0)).is_none());
        }
    }

    /// A pause and a status set elsewhere, first heard of during the pause: the status's own deadline is
    /// not known, and it is not sent again to stay for good. One whose deadline was known before is.
    #[test]
    fn a_status_of_an_unknown_deadline_is_not_sent_again() {
        for known in [false, true] {
            let mut s = fresh();
            if known {
                me(&mut s).status = Some(CustomStatus {
                    until: Some(at(18, 0)),
                    ..lunch("Кофе")
                });
            }
            told(&mut s, Availability::DoNotDisturb, Some(lunch("Кофе")));
            s.paused = Some(Pause { until: Some(at(16, 0)) });
            assert!(owed_now(&s, None, at(15, 59)).is_none());
            let again = take_over_pause(&mut s, at(16, 0));
            let sent = again.map(|a| (a.status.sent.clone(), a.status.until, a.status.told));
            assert_eq!(sent, known.then(|| ("Кофе".into(), Some(at(18, 0)), true)));
        }
    }

    /// While the status waits to be sent again (offline, the computer asleep), one set or taken off elsewhere
    /// takes its place, as does "In a meeting"; the same status told as it was does not.
    #[test]
    fn a_status_set_elsewhere_after_the_pause_is_not_overwritten() {
        let mut s = fresh();
        send_now(
            &mut s,
            StatusChange::Custom(Some(lunch("Отпуск")), Some(at(100, 0))),
            at(15, 0),
        );
        let pause = StatusChange::Availability(Availability::DoNotDisturb, Some(3600));
        let (_, status, _) = send_now(&mut s, pause, at(15, 0));
        let status = status.unwrap();
        let again = take_over_pause(&mut s, at(16, 0)).unwrap();
        let waits = |st: Option<&CustomStatus>, told_at| {
            AGAIN.set(Some(again.clone()));
            forget_superseded(st, told_at);
            AGAIN.take().is_some()
        };
        assert!(waits(Some(&status), Some(at(15, 0))));
        assert!(waits(None, None));
        assert!(!waits(None, Some(at(17, 0))));
        assert!(!waits(Some(&status), Some(at(17, 0))));
        assert!(!waits(Some(&lunch("Кофе")), None));
        let meeting = CustomStatus {
            in_meeting: true,
            ..status
        };
        assert!(!waits(Some(&meeting), None));
        // A pause turned on anew meanwhile: the status waits for nothing.
        s.paused = Some(Pause { until: None });
        assert!(owed_now(&s, Some(&again), at(16, 1)).is_none());
    }

    /// Turning a pause on records the status it keeps with its own deadline. A record of a status
    /// gone does not come back for the same text set elsewhere with no deadline, and resuming early
    /// keeps that status; a status set elsewhere with a deadline keeps it across a restart.
    #[test]
    fn a_pause_turned_on_records_the_status_it_keeps() {
        for restarted in [false, true] {
            let mut s = fresh();
            // The end does not fit: the text sent is the text written.
            let long = "я".repeat(95);
            send_now(
                &mut s,
                StatusChange::Custom(Some(lunch(&long)), Some(at(15, 30))),
                at(15, 0),
            );
            assert_eq!(
                sent_status().map(|r| (r.sent, r.until)),
                Some((long.clone(), Some(at(15, 30))))
            );
            me(&mut s).status = Some(lunch(&long));
            send_now(
                &mut s,
                StatusChange::Availability(Availability::DoNotDisturb, Some(3600)),
                at(16, 0),
            );
            assert_eq!(sent_status().map(|r| r.until), Some(None));
            if restarted {
                restart(&mut s);
            }
            let (_, status, until) = send_now(
                &mut s,
                StatusChange::Availability(Availability::Default, None),
                at(16, 10),
            );
            assert_eq!(
                (status.map(|st| st.text), until),
                (Some(long), None),
                "restarted {restarted}"
            );

            let mut s = fresh();
            me(&mut s).status = Some(CustomStatus {
                until: Some(at(17, 0)),
                ..lunch("Кофе")
            });
            send_now(
                &mut s,
                StatusChange::Availability(Availability::DoNotDisturb, Some(3600)),
                at(15, 0),
            );
            if restarted {
                restart(&mut s);
            }
            let (_, status, until) = send_now(
                &mut s,
                StatusChange::Availability(Availability::Default, None),
                at(15, 10),
            );
            assert_eq!(
                (status.map(|st| (st.text, st.until)), until),
                (Some(("Кофе".into(), Some(at(17, 0)))), Some(at(17, 0))),
                "restarted {restarted}"
            );
        }
    }

    /// Telemost tells the own status, as a push or a poll would.
    fn told(s: &mut Snapshot, availability: Availability, status: Option<CustomStatus>) {
        told_at(s, availability, status, None);
    }

    /// [`told`], with when Telemost was told it.
    fn told_at(s: &mut Snapshot, availability: Availability, status: Option<CustomStatus>, at: Option<Timestamp>) {
        let info = PresenceInfo {
            user: s.me.clone(),
            heartbeat_ago_ms: None,
            heartbeat_at_ms: None,
            online_for_secs: None,
            heartbeat_hidden: false,
            availability,
            status,
            status_unknown: false,
            heartbeat_unknown: false,
            status_at: at,
        };
        update_presence(s, vec![info], |_| false);
    }

    /// Monday: "Дом" until the end of the day, set here. Tuesday: the same set elsewhere and a pause
    /// turned on there. Mostik here starts and first hears of the status already paused: told a day
    /// after the record, it is another, and resuming keeps it. Its own echo, a little off, is not.
    #[test]
    fn a_status_told_long_after_the_record_is_another() {
        let day = 24 * 60 * MINUTE;
        let mut s = fresh();
        let (_, sent, _) = send_now(
            &mut s,
            StatusChange::Custom(Some(lunch("Дом")), Some(at(24, 0))),
            at(15, 0),
        );
        let sent = sent.unwrap();
        told_at(
            &mut s,
            Availability::Default,
            Some(sent.clone()),
            Some(at(15, 0) + 2_000_000),
        );
        assert!(sent_status().is_some());
        restart(&mut s);
        me(&mut s).status = None;
        let paused = CustomStatus {
            until: None,
            ..sent.clone()
        };
        told_at(&mut s, Availability::DoNotDisturb, Some(paused), Some(at(10, 0) + day));
        s.paused = Some(Pause {
            until: Some(at(11, 0) + day),
        });
        assert_eq!(sent_status(), None);
        let (_, status, until) = send_now(
            &mut s,
            StatusChange::Availability(Availability::Default, None),
            at(10, 30) + day,
        );
        assert_eq!(
            (status.map(|st| (st.text, st.until)), until),
            (Some((sent.text, None)), None)
        );
    }

    /// A status set elsewhere with its end in the text, sent on with "Away", is recorded as Telemost
    /// has it: the dialog may still take that end off. One of the dialog's keeps the text the user
    /// wrote, with the time sent anew.
    #[test]
    fn a_status_sent_on_keeps_whose_text_it_is() {
        let mut s = fresh();
        me(&mut s).status = Some(CustomStatus {
            until: Some(at(15, 30)),
            ..lunch("Обед (до 15:30)")
        });
        send_now(&mut s, StatusChange::Availability(Availability::Away, None), at(15, 0));
        let r = sent_status().unwrap();
        assert!(r.told);
        assert_eq!((r.text.as_str(), r.until), ("Обед (до 15:30)", Some(at(15, 30))));
        let current = me(&mut s).status.clone().unwrap();
        let o = opened(&current, Some(&r), false, at(15, 1)).unwrap();
        assert_eq!(
            (o.text.as_str(), o.until, o.as_told),
            ("Обед (до 15:30)", Some(at(15, 30)), true)
        );

        let mut s = fresh();
        send_now(
            &mut s,
            StatusChange::Custom(Some(lunch("Обед")), Some(at(15, 30))),
            at(15, 0),
        );
        let before = sent_status().unwrap();
        send_now(&mut s, StatusChange::Availability(Availability::Away, None), at(15, 5));
        let after = sent_status().unwrap();
        assert_eq!(
            (after.text.as_str(), after.told, after.until, after.set_at),
            ("Обед", false, before.until, Some(at(15, 5)))
        );
    }

    /// One change at a time, in the order asked for: a waiting one gives its place only to one of
    /// the same kind asked for right after it; the queue is idle once the last is answered.
    #[test]
    fn status_changes_go_one_at_a_time_in_order() {
        let mut q = StatusQueue::new();
        let same = |a: &(char, u8), b: &(char, u8)| a.0 == b.0;
        assert_eq!(q.ask(('a', 1), same), Ok(('a', 1)));
        assert_eq!(q.ask(('c', 2), same), Err(None));
        assert_eq!(q.ask(('a', 3), same), Err(None));
        assert_eq!(q.ask(('a', 4), same), Err(Some(('a', 3))));
        assert_eq!(q.answered(), Some(('c', 2)));
        assert_eq!(q.answered(), Some(('a', 4)));
        assert_eq!(q.answered(), None);
        assert_eq!(q.ask(('c', 5), same), Ok(('c', 5)));
        let away = || StatusChange::Availability(Availability::Away, None);
        let pause = || StatusChange::Availability(Availability::DoNotDisturb, Some(60));
        let custom = || StatusChange::Custom(None, None);
        assert!(same_kind(
            &away(),
            &StatusChange::Availability(Availability::Default, None)
        ));
        assert!(same_kind(&pause(), &pause()));
        assert!(!same_kind(&away(), &pause()));
        assert!(!same_kind(&custom(), &custom()));
        assert!(!same_kind(&custom(), &away()));
        assert!(!same_kind(&away(), &StatusChange::Chosen(None, None)));
        assert_eq!(remaining(1_000_000, 2_000_000), 1);
    }

    /// Reading the record never forgets it, also past its deadline. It goes once Telemost tells
    /// another status or none, or, outside a pause, another deadline; "In a meeting", a status told
    /// during a pause with no deadline and one not told at all leave it.
    #[test]
    fn a_record_goes_only_with_its_status() {
        let mut s = fresh();
        let (_, status, _) = send_now(
            &mut s,
            StatusChange::Custom(Some(lunch("Обед")), Some(at(15, 30))),
            at(15, 0),
        );
        let status = status.unwrap();
        let record = sent_status();
        assert!(record.is_some());
        let mut info = PresenceInfo {
            user: s.me.clone(),
            heartbeat_ago_ms: None,
            heartbeat_at_ms: None,
            online_for_secs: None,
            heartbeat_hidden: false,
            availability: Availability::Default,
            status: None,
            status_unknown: true,
            heartbeat_unknown: false,
            status_at: None,
        };
        update_presence(&mut s, vec![info.clone()], |_| false);
        let meeting = CustomStatus {
            in_meeting: true,
            ..lunch("Встреча")
        };
        told(&mut s, Availability::Default, Some(meeting));
        told(
            &mut s,
            Availability::DoNotDisturb,
            Some(CustomStatus {
                until: None,
                ..status.clone()
            }),
        );
        let echo = CustomStatus {
            until: status.until.map(|t| t + 2_000_000),
            ..status.clone()
        };
        told(&mut s, Availability::Default, Some(echo));
        assert_eq!(sent_status(), record);
        assert_eq!((sent_status(), sent_status()), (record.clone(), record.clone()));
        told(
            &mut s,
            Availability::Default,
            Some(CustomStatus {
                until: None,
                ..status.clone()
            }),
        );
        assert_eq!(sent_status(), None);

        for other in [None, Some(lunch("Кофе"))] {
            let mut s = fresh();
            send_now(
                &mut s,
                StatusChange::Custom(Some(lunch("Обед")), Some(at(15, 30))),
                at(15, 0),
            );
            info.status_unknown = false;
            info.status = other;
            update_presence(&mut s, vec![info.clone()], |_| false);
            assert_eq!(sent_status(), None);
        }
    }

    /// The deadline comes during a pause and the dialog is opened and closed before resuming: the
    /// record still tells the status is past, so resuming and the pause's own end take it off; with
    /// and without a restart.
    #[test]
    fn opening_the_dialog_after_the_deadline_keeps_it_for_resuming() {
        for restarted in [false, true] {
            for ends_by_itself in [false, true] {
                let mut s = fresh();
                send_now(
                    &mut s,
                    StatusChange::Custom(Some(lunch("Обед")), Some(at(15, 30))),
                    at(15, 0),
                );
                send_now(
                    &mut s,
                    StatusChange::Availability(Availability::DoNotDisturb, Some(3600)),
                    at(15, 0),
                );
                if restarted {
                    restart(&mut s);
                }
                for minute in [31, 32] {
                    let current = me(&mut s).status.clone().unwrap();
                    assert_eq!(opened(&current, sent_status().as_ref(), true, at(15, minute)), None);
                }
                let what = format!("restarted {restarted}, by itself {ends_by_itself}");
                if ends_by_itself {
                    end_pause(&mut s, at(16, 1));
                    assert_eq!(me(&mut s).status, None, "{what}");
                } else {
                    let resumed = send_now(
                        &mut s,
                        StatusChange::Availability(Availability::Default, None),
                        at(15, 35),
                    );
                    assert_eq!(resumed, (Availability::Default, None, None), "{what}");
                }
            }
        }
    }

    /// A status of the dialog until 15:30; at 15:10 the same text with no deadline is set elsewhere,
    /// then a pause is turned on elsewhere: resuming here keeps that status, with and without a
    /// restart during the pause.
    #[test]
    fn a_status_set_elsewhere_with_another_deadline_drops_the_record() {
        for restarted in [false, true] {
            let mut s = fresh();
            let long = "я".repeat(95);
            send_now(
                &mut s,
                StatusChange::Custom(Some(lunch(&long)), Some(at(15, 30))),
                at(15, 0),
            );
            assert!(sent_status().is_some());
            told(&mut s, Availability::Default, Some(lunch(&long)));
            assert_eq!(sent_status(), None);
            told(&mut s, Availability::DoNotDisturb, Some(lunch(&long)));
            s.paused = Some(Pause { until: Some(at(16, 0)) });
            if restarted {
                restart(&mut s);
            }
            let (_, status, until) = send_now(
                &mut s,
                StatusChange::Availability(Availability::Default, None),
                at(15, 35),
            );
            assert_eq!(
                (status.map(|st| (st.text, st.until)), until),
                (Some((long, None)), None),
                "restarted {restarted}"
            );
        }
    }

    /// A text of 100 with brackets of the user's goes whole without the end, and opens and saves
    /// again whole: nothing is taken off by its look.
    #[test]
    fn a_full_text_with_brackets_of_the_users_stays_whole() {
        let text = format!("{} (до 15:30)", "я".repeat(89));
        assert_eq!(text.encode_utf16().count(), STATUS_MAX_CHARS);
        let mut st = CustomStatus {
            until: Some(3_600_000_000),
            ..lunch(&text)
        };
        tell_until(&mut st, Some("до 15:30"));
        assert_eq!(st.text, text);
        remember_sent(Some(&st), &text);
        let opened_text = opened(&st, sent_status().as_ref(), false, 0).unwrap().text;
        assert_eq!(opened_text, text);
        let mut s = mostik_core::mock::demo(0);
        s.paused = None;
        me(&mut s).status = Some(st);
        let (_, status, until) =
            StatusChange::Custom(Some(lunch(&opened_text)), None).resolve(&s, 0, sent_status().as_ref());
        assert_eq!((status.unwrap().text, until), (text, None));
        remember_sent(None, "");
    }

    #[test]
    fn stale_availability_cannot_restart_a_cleared_pause() {
        let mut s = mostik_core::mock::demo(0);
        s.paused = None;
        let me = s.users.iter_mut().find(|u| u.id == s.me).unwrap();
        me.availability = Availability::DoNotDisturb;
        let status = me.status.clone();
        let (availability, _, until) = StatusChange::Custom(status, None).resolve(&s, 100, None);
        assert_eq!(availability, Availability::Default);
        assert_eq!(until, None);
    }

    #[test]
    fn duplicate_and_unknown_heartbeats_refresh_without_recomputing_snapshot_subscribers() {
        Owner::new().with(|| {
            let c = crate::app::new_ctx(true, 1280.0, 0.0);
            let snap = c.snap;
            snap.set(mostik_core::mock::demo(0));
            let user = UserId("gleb".into());
            let unknown = UserId("unknown".into());
            let reads = std::sync::Arc::new(AtomicUsize::new(0));
            let observed = {
                let reads = reads.clone();
                let user = user.clone();
                Memo::new(move |_| {
                    reads.fetch_add(1, Ordering::Relaxed);
                    snap.with(|s| s.user(&user).unwrap().presence)
                })
            };
            assert_eq!(observed.get(), Presence::Offline);
            heartbeat(c, user.clone(), 1, None, 1);
            assert_eq!(observed.get(), Presence::Online);
            for now in 2..=1001 {
                heartbeat(c, user.clone(), now, None, now);
                assert_eq!(observed.get(), Presence::Online);
            }
            heartbeat(c, unknown.clone(), 1002, None, 1002);
            assert_eq!(observed.get(), Presence::Online);
            assert_eq!(reads.load(Ordering::Relaxed), 2);
            c.heartbeats.with_untracked(|m| {
                assert_eq!(m.last_seen_ms(&user), Some(1001));
                assert_eq!(m.last_seen_ms(&unknown), Some(1002));
            });
        });
    }

    /// Someone whose heartbeats only a poll finds stays online though the last push is long past.
    #[test]
    fn a_polled_heartbeat_keeps_a_person_online_as_a_pushed_one_does() {
        let user = UserId("anna".into());
        let poll = |ago| PresenceInfo {
            user: user.clone(),
            heartbeat_ago_ms: ago,
            heartbeat_at_ms: None,
            online_for_secs: None,
            heartbeat_hidden: false,
            availability: Availability::Default,
            status: None,
            status_unknown: false,
            heartbeat_unknown: false,
            status_at: None,
        };
        let mut last = Heartbeats::default();
        let now = 1_000_000;
        last.record(&user, now - 480_000, None, 1, now);
        assert!(!last.online(&user, now));
        last.note_polled(&[poll(Some(20_000))], 3, now);
        assert_eq!(last.last_seen_ms(&user), Some(now - 20_000));
        assert!(last.online(&user, now));
        // A poll answered late does not take a newer heartbeat back.
        last.note_polled(&[poll(Some(90_000)), poll(None)], 2, now);
        assert_eq!(last.last_seen_ms(&user), Some(now - 20_000));
        assert!(last.online(&user, now + 39_999));
        assert!(!last.online(&user, now + 40_000));
        // A refusal or status push leaves the time alone. An authoritative empty
        // answer clears it, even if a stale poll follows.
        last.note_polled(
            &[PresenceInfo {
                heartbeat_unknown: true,
                ..poll(None)
            }],
            4,
            now,
        );
        assert_eq!(last.last_seen_ms(&user), Some(now - 20_000));
        last.note_polled(&[poll(None)], 5, now);
        last.note_polled(&[poll(Some(5_000))], 4, now);
        assert_eq!(last.last_seen_ms(&user), None);
        assert!(!last.online(&user, now));
        // Sleep after the backend received the answer does not extend a deadline.
        let slept = PresenceInfo {
            heartbeat_at_ms: Some(1_000),
            ..poll(Some(20_000))
        };
        last.note_polled(&[slept], 6, now);
        assert_eq!(last.last_seen_ms(&user), Some(1_000));
        assert!(!last.online(&user, now));
        // The clock moved back an hour between receiving and applying the answer.
        let minute = 60_000;
        let set_back = PresenceInfo {
            heartbeat_at_ms: Some(705 * minute),
            ..poll(Some(15 * minute))
        };
        last.note_polled(&[set_back], 7, 660 * minute);
        assert_eq!(last.last_seen_ms(&user), Some(645 * minute));
    }

    #[test]
    fn denied_activity_stays_hidden_until_confirmed_again() {
        let user = UserId("peer".into());
        let mut last = Heartbeats::default();
        let answer = |hidden: bool| PresenceInfo {
            user: user.clone(),
            heartbeat_ago_ms: (!hidden).then_some(10_000),
            heartbeat_at_ms: None,
            online_for_secs: None,
            heartbeat_hidden: hidden,
            availability: Availability::Default,
            status: None,
            status_unknown: true,
            heartbeat_unknown: false,
            status_at: None,
        };
        let now = 1_000_000;
        last.record(&user, now, None, 3, now);
        last.note_polled(&[answer(true)], 2, now);
        last.record(&user, now, None, 4, now);
        last.note_polled(&[answer(false)], 1, now);
        assert_eq!(last.last_seen_ms(&user), None);
        assert!(!last.online(&user, now));
        last.note_polled(&[answer(false)], 5, now);
        assert_eq!(last.last_seen_ms(&user), Some(now - 10_000));
        assert!(last.online(&user, now));
    }

    #[test]
    fn a_delayed_push_does_not_restart_the_online_interval_and_expiry_keeps_last_seen() {
        let c = super::super::test_ctx();
        c.snap.set(mostik_core::mock::demo(0));
        let user = UserId("gleb".into());
        let dot = || c.snap.with_untracked(|s| s.user(&user).unwrap().presence);
        let last = || c.heartbeats.with_untracked(|h| h.last_seen_ms(&user));
        let now = 1_000_000;
        heartbeat(c, user.clone(), now - 480_000, None, now);
        assert_eq!(dot(), Presence::Offline);
        assert_eq!(last(), Some(now - 480_000));
        heartbeat(c, user.clone(), now, None, now);
        expire_presence(c, now + 59_999);
        assert_eq!(dot(), Presence::Online);
        expire_presence(c, now + 60_000);
        assert_eq!(dot(), Presence::Offline);
        assert_eq!(last(), Some(now));
        heartbeat(c, user.clone(), now + 70_000, Some(90), now + 70_000);
        heartbeat(c, user.clone(), now + 80_000, Some(15), now + 80_000);
        expire_presence(c, now + 159_999);
        assert_eq!(dot(), Presence::Online);
        expire_presence(c, now + 160_000);
        assert_eq!(dot(), Presence::Offline);
        assert_eq!(last(), Some(now + 80_000));
        new_session(c);
        assert_eq!(last(), None);
    }

    /// A poll asks one request after another. The open profile is asked about at once, before its turn,
    /// and a new direct chat peer the poll does not cover too, but not a peer waiting for their turn. A
    /// request that fails leaves its people, and those the poll did not get to, to be asked again.
    /// Everyone is still wanted.
    fn all(_: &UserId) -> bool {
        true
    }

    #[test]
    fn a_poll_asks_in_turn_and_an_open_profile_at_once() {
        let max = mostik_ipc::cmd::PRESENCE_MAX;
        let id = |i: usize| UserId(format!("u{i}"));
        let mut polls = Polls::default();
        let number = polls.begin((0..max + 50).map(id).collect());
        let first = polls.next(number, &all);
        assert_eq!(first, (0..max).map(id).collect::<Vec<_>>());
        // While the first request is on its way: peer max + 10 waits, the profile of max + 20 and a new
        // peer do not, a peer asked already is not asked again.
        let (asking, new) = polls.now(vec![id(max + 10), id(5), id(999)], Some(id(max + 20)));
        assert_eq!(new, vec![id(max + 20), id(999)]);
        assert_eq!(polls.take_pending(asking, &mut new.into_iter(), &all).len(), 2);
        assert!(polls.now(vec![id(999)], Some(id(max + 20))).1.is_empty());
        let second = polls.next(number, &all);
        assert_eq!(second.len(), 49);
        assert!(second.contains(&id(max + 10)) && !second.contains(&id(max + 20)));
        assert!(polls.next(number, &all).is_empty());
        // The profile's request failed: it is asked about again when shown.
        polls.failed(&[id(max + 20)]);
        assert_eq!(polls.now(vec![], Some(id(max + 20))).1, vec![id(max + 20)]);
        // A poll that stops on a failed request leaves the rest to be asked when shown.
        let number = polls.begin((0..max + 50).map(id).collect());
        let first = polls.next(number, &all);
        polls.failed(&first);
        polls.stopped(number);
        assert!(polls.next(number, &all).is_empty());
        assert_eq!(polls.now(vec![id(3), id(max + 3)], None).1, vec![id(3), id(max + 3)]);
        // One begun anew stops the one before.
        let old = number;
        polls.begin(vec![id(1)]);
        assert!(polls.next(old, &all).is_empty());
    }

    /// A poll longer than [`PRESENCE_EVERY`] is not begun anew from the start: those it was still to ask
    /// about keep their turn, before the rest, so the last of many direct peers are asked too.
    #[test]
    fn a_poll_begun_anew_keeps_the_turn_of_those_still_waiting() {
        let max = mostik_ipc::cmd::PRESENCE_MAX;
        let id = |i: usize| UserId(format!("u{i}"));
        let everyone: Vec<UserId> = (0..2 * max + 1).map(id).collect();
        let mut polls = Polls::default();
        let number = polls.begin(everyone.clone());
        assert_eq!(polls.next(number, &all), (0..max).map(id).collect::<Vec<_>>());
        let number = polls.begin(everyone.clone());
        assert_eq!(polls.next(number, &all), (max..2 * max).map(id).collect::<Vec<_>>());
        let number = polls.begin(everyone);
        let third = polls.next(number, &all);
        assert_eq!(third[0], id(2 * max));
        assert_eq!(third[1..], (0..max - 1).map(id).collect::<Vec<_>>()[..]);
    }

    /// People asked about at once go request after request: an open profile among those still to go
    /// goes before them, those no longer in view do not go, and a poll begun anew takes over the rest.
    #[test]
    fn people_asked_at_once_give_way_to_an_open_profile_and_stop_when_gone() {
        let max = mostik_ipc::cmd::PRESENCE_MAX;
        let id = |i: usize| UserId(format!("m{i}"));
        let mut polls = Polls::default();
        polls.begin(vec![]);
        let members: Vec<UserId> = (0..max + 50).map(id).collect();
        let (members_asking, new) = polls.now(members.clone(), None);
        assert_eq!(new.len(), max + 50);
        let mut rest = new.into_iter();
        assert_eq!(polls.take_pending(members_asking, &mut rest, &all).len(), max);
        // The profile of one still to go is asked about at once, and not again with the members; so
        // is one of them a new direct chat brings, the profile first.
        let profile = id(max + 30);
        let peer = id(max + 20);
        let (asking, new) = polls.now(vec![peer.clone()], Some(profile.clone()));
        assert_eq!(new, vec![profile.clone(), peer.clone()]);
        assert_eq!(
            polls.take_pending(asking, &mut new.into_iter(), &all),
            vec![profile.clone(), peer.clone()]
        );
        // The details show only the first half of the rest now.
        let shown = |one: &UserId| members[..max + 25].contains(one);
        let second = polls.take_pending(members_asking, &mut rest, &shown);
        assert_eq!(second.len(), 24);
        assert!(!second.contains(&profile) && !second.contains(&peer));
        // One no longer shown is asked about when shown again.
        assert_eq!(polls.now(vec![id(max + 40)], None).1, vec![id(max + 40)]);
        // One whose request is to go, asked for again, goes once, with the later asking.
        let (first, first_new) = polls.now(vec![id(max + 42)], None);
        let (again, again_new) = polls.now(vec![id(max + 42)], None);
        assert!(polls.take_pending(first, &mut first_new.into_iter(), &all).is_empty());
        assert_eq!(
            polls.take_pending(again, &mut again_new.into_iter(), &all),
            vec![id(max + 42)]
        );
        // An asking before does not take or drop what a later one asks for.
        let (late, again) = polls.now(vec![id(max + 41)], None);
        polls.drop_pending(members_asking, vec![id(max + 41)].into_iter());
        assert_eq!(
            polls.take_pending(late, &mut again.into_iter(), &all),
            vec![id(max + 41)]
        );
        // A poll begun anew takes over those whose request has not gone: none goes after it.
        let (asking, new) = polls.now(vec![id(max + 45)], None);
        let number = polls.begin(members.clone());
        assert!(polls.take_pending(asking, &mut new.into_iter(), &all).is_empty());
        assert!(!polls.next(number, &all).is_empty());
    }

    /// The queue of a poll begun anew keeps only those it asks about too: not the members of details
    /// closed meanwhile.
    #[test]
    fn a_poll_begun_anew_drops_the_turn_of_those_no_longer_asked_about() {
        let max = mostik_ipc::cmd::PRESENCE_MAX;
        let id = |i: usize| UserId(format!("u{i}"));
        let mut polls = Polls::default();
        let number = polls.begin((0..max + 5).map(id).collect());
        polls.next(number, &all);
        let number = polls.begin(vec![id(1), id(max + 1)]);
        assert_eq!(polls.next(number, &all), vec![id(max + 1), id(1)]);
        // Nor, within a poll, those wanted only as members of details closed since.
        let number = polls.begin((0..max + 5).map(id).collect());
        polls.next(number, &all);
        assert_eq!(polls.next(number, &|one: &UserId| *one != id(max + 2)).len(), 4);
    }

    /// An open profile asked about before its turn and refused keeps its turn: the poll asks about it
    /// then, and it is asked about again when shown.
    #[test]
    fn a_refused_profile_keeps_its_turn() {
        let max = mostik_ipc::cmd::PRESENCE_MAX;
        let id = |i: usize| UserId(format!("u{i}"));
        let mut polls = Polls::default();
        let number = polls.begin((0..max + 10).map(id).collect());
        polls.next(number, &all);
        let profile = id(max + 1);
        let (asking, new) = polls.now(vec![], Some(profile.clone()));
        assert_eq!(new, vec![profile.clone()]);
        // Its request goes, and Telemost refuses to tell.
        assert_eq!(
            polls.take_pending(asking, &mut new.into_iter(), &all),
            vec![profile.clone()]
        );
        let refused = refused(std::slice::from_ref(&profile), &[]);
        assert_eq!(refused, vec![profile.clone()]);
        polls.failed(&refused);
        assert!(polls.next(number, &all).contains(&profile));
        polls.failed(std::slice::from_ref(&profile));
        assert_eq!(polls.now(vec![], Some(profile.clone())).1, vec![profile]);
    }

    /// The computer sleeps, or the timer of the hidden window stands: those told about longer ago than a poll
    /// comes are asked about again when shown, also with the clock set back. Not those told about lately,
    /// nor those whose request is on its way or waits for its turn.
    #[test]
    fn those_told_about_long_ago_are_asked_again_when_shown() {
        let ids = ["old", "recent", "flying"].map(|u| UserId(u.into()));
        let every = PRESENCE_EVERY.as_millis() as f64;
        let mut polls = Polls::default();
        let number = polls.begin(ids.to_vec());
        assert_eq!(polls.next(number, &all).len(), 3);
        polls.told(&ids[..1], 1_000.0);
        polls.told(&ids[1..2], 2_000.0);
        polls.forget_old(every, None);
        assert!(polls.now(ids.to_vec(), None).1.is_empty());
        polls.forget_old(1_000.0 + every, None);
        let (asking, new) = polls.now(ids.to_vec(), None);
        assert_eq!(new, ids[..1]);
        // Asked about again, and on its way now: not once more.
        assert_eq!(polls.take_pending(asking, &mut new.into_iter(), &all), ids[..1]);
        polls.forget_old(1_500.0 + every, None);
        assert!(polls.now(ids.to_vec(), None).1.is_empty());
        // The clock set back since the answer.
        polls.forget_old(0.0, None);
        assert_eq!(polls.now(ids.to_vec(), None).1, ids[1..2]);
    }

    #[test]
    fn a_profile_rechecks_just_that_person_and_only_once_while_pending() {
        let ids = ["first", "second"].map(|u| UserId(u.into()));
        let mut polls = Polls::default();
        let number = polls.begin(ids.to_vec());
        polls.next(number, &all);
        polls.told(&ids, 0.0);
        let profile = Some(ids[0].clone());
        polls.forget_old(60_000.0, profile.as_ref());
        let (asking, new) = polls.now(ids.to_vec(), profile.clone());
        assert_eq!(polls.take_pending(asking, &mut new.into_iter(), &all), ids[..1]);
        polls.forget_old(120_000.0, profile.as_ref());
        assert!(polls.now(ids.to_vec(), profile).1.is_empty());
    }

    /// The own status is not asked for by itself while the polls wait after a refusal, nor before its time.
    #[test]
    fn the_own_status_is_not_verified_while_the_polls_wait() {
        let mut backoff = Backoff { until: 0.0, wait: 0.0 };
        let now: Timestamp = 1_000_000_000;
        assert!(may_verify(now, now, &backoff));
        assert!(!may_verify(now, now + 1, &backoff));
        backoff.refused(now as f64 / 1000.0);
        assert!(!may_verify(now + 29_000_000, 0, &backoff));
        assert!(may_verify(now + 30_000_000, 0, &backoff));
    }

    /// Of an answer, those whose heartbeat Telemost refused to tell, or of whom nothing came, are
    /// refused; one heard to have no heartbeat is not.
    #[test]
    fn a_person_whose_heartbeat_did_not_come_is_refused() {
        let told = |user: &str, unknown| PresenceInfo {
            user: UserId(user.into()),
            heartbeat_ago_ms: None,
            heartbeat_at_ms: None,
            online_for_secs: None,
            heartbeat_hidden: false,
            availability: Availability::Default,
            status: None,
            status_unknown: false,
            heartbeat_unknown: unknown,
            status_at: None,
        };
        let ids = ["anna", "boris", "vera"].map(|u| UserId(u.into()));
        let list = [told("anna", false), told("boris", true)];
        assert_eq!(refused(&ids, &list), ids[1..].to_vec());
    }

    /// A person a poll heard before they came into the snapshot, as the peer of a direct chat opened
    /// since, shows online at once; one heard too long ago does not.
    #[test]
    fn a_person_heard_before_they_came_in_shows_online() {
        let mut s = mostik_core::mock::demo(0);
        let person = s.users.iter().find(|u| u.id != s.me).unwrap().clone();
        let (ben, old) = (UserId("ben".into()), UserId("old".into()));
        let now = 1_000_000;
        let mut last = Heartbeats::default();
        last.record(&ben, now - 59_999, None, 1, now);
        last.record(&old, now - 60_000, None, 1, now);
        assert!(!recall_heartbeats(&mut s, &last, std::slice::from_ref(&ben), now));
        for id in [&ben, &old] {
            s.learn_users(vec![User {
                id: id.clone(),
                presence: Presence::Offline,
                ..person.clone()
            }]);
        }
        assert!(recall_heartbeats(&mut s, &last, &[ben.clone(), old.clone()], now));
        assert_eq!(s.user(&ben).unwrap().presence, Presence::Online);
        assert_eq!(s.user(&old).unwrap().presence, Presence::Offline);
        assert!(!recall_heartbeats(&mut s, &last, std::slice::from_ref(&ben), now));
    }

    /// A pause that ended here is newer than a poll asked before it ended: the poll that answers after
    /// does not bring "Do not disturb" back.
    #[test]
    fn a_poll_asked_before_a_pause_ended_does_not_bring_it_back() {
        let me = UserId("me".into());
        let asked = next_status_rev();
        status_ended(me.clone());
        let mut late = [PresenceInfo {
            user: me.clone(),
            heartbeat_ago_ms: None,
            heartbeat_at_ms: None,
            online_for_secs: None,
            heartbeat_hidden: false,
            availability: Availability::DoNotDisturb,
            status: None,
            status_unknown: false,
            heartbeat_unknown: false,
            status_at: None,
        }];
        STATUS_AT.with_borrow_mut(|told| drop_stale_statuses(told, &mut late, asked));
        assert!(late[0].status_unknown);
        // A poll asked after it ended is newer.
        let mut next = [PresenceInfo {
            status_unknown: false,
            heartbeat_unknown: false,
            status_at: None,
            ..late[0].clone()
        }];
        let rev = next_status_rev();
        STATUS_AT.with_borrow_mut(|told| drop_stale_statuses(told, &mut next, rev));
        assert!(!next[0].status_unknown);
    }

    /// A poll is asked, a colleague's newer status is pushed, then the poll answers that our pause is over:
    /// the end is taken from it, the colleague's older status is not. An own status older than the one shown
    /// ends nothing, and one that did not come, or was refused, is not told.
    #[test]
    fn an_answer_that_ends_the_pause_brings_no_older_status_of_a_colleague() {
        let (me, anna) = (UserId("me".into()), UserId("anna".into()));
        let info = |user: &UserId, status_unknown| PresenceInfo {
            user: user.clone(),
            heartbeat_ago_ms: Some(1_000),
            heartbeat_at_ms: None,
            online_for_secs: None,
            heartbeat_hidden: false,
            availability: Availability::Default,
            status: None,
            status_unknown,
            heartbeat_unknown: false,
            status_at: None,
        };
        let mut at = std::collections::HashMap::from([(me.clone(), 1), (anna.clone(), 3)]);
        let mut poll = [info(&anna, false), info(&me, false)];
        drop_stale_statuses(&mut at, &mut poll, 2);
        assert!(own_told(&poll, &me).is_some());
        assert!(own_told(&poll, &anna).is_none());
        assert_eq!(at[&anna], 3);
        let mut late = [info(&me, false)];
        drop_stale_statuses(&mut at, &mut late, 1);
        assert!(own_told(&late, &me).is_none());
        assert!(own_told(&[info(&me, true)], &me).is_none());
        assert!(own_told(&[info(&anna, false)], &me).is_none());
    }

    /// The own status is not known till Telemost tells it, "none" included, nor in a session begun anew:
    /// a change sent before asks first, or it would take the status off.
    #[test]
    fn the_own_status_is_not_known_before_telemost_tells_it() {
        let c = crate::app::new_ctx(true, 1280.0, 0.0);
        let me = UserId("me-at-start".into());
        c.snap.update(|s| s.me = me.clone());
        let told = |status_unknown| PresenceInfo {
            user: me.clone(),
            heartbeat_ago_ms: None,
            heartbeat_at_ms: None,
            online_for_secs: None,
            heartbeat_hidden: false,
            availability: Availability::Default,
            status: None,
            status_unknown,
            heartbeat_unknown: false,
            status_at: None,
        };
        let tell = |p| STATUS_AT.with_borrow_mut(|at| drop_stale_statuses(at, &mut [p], next_status_rev()));
        assert!(!status_known(&me));
        tell(told(true));
        assert!(!status_known(&me));
        tell(told(false));
        assert!(status_known(&me));
        new_session(c);
        assert!(!status_known(&me));
    }

    /// A poll asks about the open profile, ourselves and those in view, each once, not about every direct
    /// chat; with the window hidden, only about ourselves. One not known is not asked about.
    #[test]
    fn a_poll_asks_about_those_in_view_only() {
        let s = mostik_core::mock::demo(0);
        let peers: Vec<UserId> = s.users.iter().map(|u| u.id.clone()).filter(|id| *id != s.me).collect();
        assert!(peers.len() > 3);
        let stranger = UserId("stranger".into());
        let in_view = vec![peers[1].clone(), stranger.clone(), s.me.clone(), peers[2].clone()];
        let ids = to_poll(&s, Some(peers[2].clone()), in_view.clone(), true);
        assert_eq!(ids, [peers[2].clone(), s.me.clone(), peers[1].clone()]);
        assert_eq!(to_poll(&s, Some(stranger), vec![], true), std::slice::from_ref(&s.me));
        assert_eq!(
            to_poll(&s, Some(peers[2].clone()), in_view, false),
            std::slice::from_ref(&s.me)
        );
    }

    /// A person in view in two places (the sidebar and the header of the chat) stays in view till both are
    /// gone.
    #[test]
    fn a_person_is_in_view_while_any_place_shows_them() {
        let anna = UserId("anna".into());
        assert!(count_in_view(&anna, true));
        assert!(!count_in_view(&anna, true));
        assert!(!count_in_view(&anna, false));
        assert_eq!(in_view(), std::slice::from_ref(&anna));
        assert!(!count_in_view(&anna, false));
        assert!(in_view().is_empty());
        assert!(count_in_view(&anna, true));
    }

    /// Refused as too many, the polls wait: longer each time in a row, up to a limit, once for requests
    /// refused together, and shortly again after an answer. The clock set back does not prolong the wait.
    #[test]
    fn the_polls_wait_longer_after_each_refusal() {
        let mut b = Backoff { until: 0.0, wait: 0.0 };
        let mut now = 1_000_000.0;
        assert!(!b.active(now));
        for expected in [30.0, 60.0, 120.0, 240.0, 480.0, 480.0] {
            assert_eq!(b.refused(now), Some(expected * 1000.0));
            assert_eq!(b.refused(now + 1.0), None);
            // An answer to a request sent before does not end the wait.
            b.answered(now + 2.0);
            assert!(b.active(now + expected * 1000.0 - 1.0));
            assert!(!b.active(now - 3_600_000.0));
            now += expected * 1000.0;
            assert!(!b.active(now));
        }
        b.answered(now);
        assert_eq!(b.refused(now), Some(30_000.0));
        // Even the longest backoff is shorter than the subscription lifetime.
        const { assert!(BACKOFF_MOST < 600_000.0) };
    }

    /// A poll that answers after a push, or after a poll asked later, does not bring an older status back.
    #[test]
    fn a_late_poll_does_not_bring_an_older_status_back() {
        let anna = UserId("anna".into());
        let told = |availability| PresenceInfo {
            user: anna.clone(),
            heartbeat_ago_ms: Some(1_000),
            heartbeat_at_ms: None,
            online_for_secs: None,
            heartbeat_hidden: false,
            availability,
            status: None,
            status_unknown: false,
            heartbeat_unknown: false,
            status_at: None,
        };
        let mut at = std::collections::HashMap::new();
        let mut push = [told(Availability::Busy)];
        drop_stale_statuses(&mut at, &mut push, 100);
        assert!(!push[0].status_unknown);
        let mut late = [told(Availability::Default)];
        drop_stale_statuses(&mut at, &mut late, 50);
        assert!(late[0].status_unknown);
        let mut next = [told(Availability::Away)];
        drop_stale_statuses(&mut at, &mut next, 150);
        assert!(!next[0].status_unknown);
        assert_eq!(at[&anna], 150);
        // An unknown status leaves the one shown, but the heartbeat counts.
        let mut s = mostik_core::mock::demo(0);
        let user = s.users.iter().find(|u| u.id != s.me).unwrap().id.clone();
        s.users.iter_mut().find(|u| u.id == user).unwrap().availability = Availability::Busy;
        let status = s.user(&user).unwrap().status.clone();
        let p = PresenceInfo {
            user: user.clone(),
            status_unknown: true,
            heartbeat_unknown: false,
            status_at: None,
            ..told(Availability::Default)
        };
        update_presence(&mut s, vec![p], |_| true);
        let u = s.user(&user).unwrap();
        assert_eq!(
            (u.availability, &u.status, u.presence),
            (Availability::Busy, &status, Presence::Online)
        );
    }

    #[test]
    fn presence_updates_compare_status_availability_and_effective_presence() {
        let mut s = mostik_core::mock::demo(0);
        let user = UserId("anna".into());
        let status = s.user(&user).unwrap().status.clone();
        let mut poll = PresenceInfo {
            user: user.clone(),
            heartbeat_ago_ms: Some(3_600_000),
            heartbeat_at_ms: None,
            online_for_secs: None,
            heartbeat_hidden: false,
            availability: Availability::Default,
            status,
            status_unknown: false,
            heartbeat_unknown: false,
            status_at: None,
        };
        let me = PresenceInfo {
            user: s.me.clone(),
            heartbeat_ago_ms: Some(3_600_000),
            heartbeat_at_ms: None,
            online_for_secs: None,
            heartbeat_hidden: false,
            availability: Availability::Default,
            status: s.user(&s.me).unwrap().status.clone(),
            status_unknown: false,
            heartbeat_unknown: false,
            status_at: None,
        };
        assert!(!update_presence(&mut s, vec![poll.clone(), me], |_| true));
        assert!(update_presence(&mut s, vec![poll.clone()], |_| false));
        assert_eq!(s.user(&user).unwrap().presence, Presence::Offline);
        poll.heartbeat_ago_ms = None;
        poll.heartbeat_unknown = true;
        poll.availability = Availability::Away;
        assert!(update_presence(&mut s, vec![poll.clone()], |_| true));
        assert_eq!(s.user(&user).unwrap().presence, Presence::Offline);
        assert!(!update_presence(&mut s, vec![poll.clone()], |_| true));
        poll.status = None;
        assert!(update_presence(&mut s, vec![poll.clone()], |_| true));
        assert!(!update_presence(&mut s, vec![poll], |_| true));
    }
}
