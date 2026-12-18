//! People: profiles, direct messages, presence and the user's own status.

use leptos::prelude::*;
use leptos::task::spawn_local;
use mostik_core::*;

use crate::app::{Ctx, Phase};
use crate::bridge;
use crate::i18n::tr;

use super::chats::open_chat;
use super::snapshot::sort_sections;
use super::{failed, now_mcs};

/// Opens the "Profile" panel (over the thread or the details, which come back when it closes) and
/// loads data from the directory.
pub fn open_profile(c: Ctx, user: UserId) {
    super::nav::open_profile(c, user.clone());
    if !c.live || c.profiles.with_untracked(|p| p.contains_key(&user)) {
        return;
    }
    spawn_local(async move {
        match bridge::user_profile(&user.0).await {
            Ok(p) => c.profiles.update(|m| {
                m.insert(user, p);
            }),
            Err(e) => failed(c, tr().err_profile, e),
        }
    });
}

/// "Message" in a profile: opens the direct chat, creating it if needed.
pub fn message_user(c: Ctx, user: UserId) {
    let existing = c.snap.with_untracked(|s| {
        s.chats
            .iter()
            .find(|ch| match &ch.kind {
                ChatKind::Direct { peer } => peer == &user,
                ChatKind::Notes => user == s.me,
                _ => false,
            })
            .map(|ch| ch.id.clone())
    });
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
    spawn_local(async move {
        match bridge::open_dm(&user.0).await {
            Ok(dm) => open_chat(c, add_direct_chat(c, dm)),
            Err(e) => failed(c, tr().err_open_dm, e),
        }
    });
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
        if s.chat(&id).is_some() {
            return;
        }
        let section = chat.home_section();
        if let Some(sec) = s.sections.iter_mut().find(|sec| sec.id == section)
            && !sec.chats.contains(&id)
        {
            sec.chats.push(id.clone());
        }
        s.chats.push(chat);
        sort_sections(s);
    });
    id
}

/// How long after their last `Heartbeat` a person stays online. Phones send it less often than once
/// a minute, so a short window would make the dot blink.
const ONLINE_WINDOW_MS: f64 = 10.0 * 60.0 * 1000.0;

/// How often everyone's presence is asked for. Telemost pushes only the heartbeats of a focused
/// window: someone working in another window is known online from these polls alone, so two of
/// them fit into [`ONLINE_WINDOW_MS`], should one fail. The subscription they renew lives 10 minutes.
pub const PRESENCE_EVERY: std::time::Duration = std::time::Duration::from_secs(4 * 60);

thread_local! {
    /// When the last `Heartbeat` of each person was (local time, ms), pushed or found by a poll.
    static LAST_HEARTBEAT: std::cell::RefCell<std::collections::HashMap<UserId, f64>> =
        Default::default();
    /// Who the polls of presence have asked about, and who they are still to ask.
    static POLLS: std::cell::RefCell<Polls> = Default::default();
    /// The members the open channel or group details show: polled after direct chat peers.
    static SHOWN_MEMBERS: std::cell::RefCell<Vec<UserId>> = Default::default();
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
pub fn status_ended(user: UserId) {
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

/// Records what a poll found, unless a push has brought a newer heartbeat. Its time is the one the
/// backend reckoned when the age came, or `now` less the age, whichever is earlier: the clock set back
/// meanwhile makes the backend's time look younger than the age.
fn note_polled(last: &mut std::collections::HashMap<UserId, f64>, list: &[PresenceInfo], now: f64) {
    for p in list {
        if let Some(ago) = p.heartbeat_ago_ms {
            let when = p
                .heartbeat_at_ms
                .map_or(now - ago as f64, |at| (at as f64).min(now - ago as f64));
            let at = last.entry(p.user.clone()).or_insert(f64::MIN);
            *at = at.max(when);
        }
    }
}

/// Shows online those of `ids` whose last heartbeat, as `last` remembers it, is fresh `now`: a poll
/// that heard them before they came into the snapshot (with a new direct chat) had no one to show.
fn recall_heartbeats(
    s: &mut Snapshot,
    last: &std::collections::HashMap<UserId, f64>,
    ids: &[UserId],
    now: f64,
) -> bool {
    let mut changed = false;
    for id in ids {
        if *id != s.me && last.get(id).is_some_and(|t| now - t < ONLINE_WINDOW_MS) {
            changed |= set_online(s, id);
        }
    }
    changed
}

/// The people the polls of presence ask about. A poll asks one request after another; a person shown
/// meanwhile is asked about at once if no request has gone for them yet.
#[derive(Default)]
struct Polls {
    /// Whether a poll has begun in this session: the first one covers everyone.
    begun: bool,
    /// The number of the last poll: a poll begun anew stops the one before.
    number: u64,
    /// Those the poll is still to ask about, in turn.
    queued: std::collections::VecDeque<UserId>,
    /// Those asked about since the poll began: the request is on its way or has answered.
    asked: std::collections::HashSet<UserId>,
}

impl Polls {
    /// Begins a poll of `ids`; returns its number. Those the poll before was still to ask about keep
    /// their turn, before the rest: a poll longer than [`PRESENCE_EVERY`] would never reach the last ones.
    fn begin(&mut self, ids: Vec<UserId>) -> u64 {
        self.begun = true;
        self.number += 1;
        self.asked.clear();
        let waiting: std::collections::HashSet<UserId> = self.queued.iter().cloned().collect();
        self.queued.extend(ids.into_iter().filter(|id| !waiting.contains(id)));
        self.number
    }

    /// The next request of poll `number`, of those still to ask about; empty when it is done or begun anew.
    fn next(&mut self, number: u64) -> Vec<UserId> {
        if number != self.number {
            return vec![];
        }
        let mut batch = vec![];
        while batch.len() < mostik_ipc::cmd::PRESENCE_MAX
            && let Some(id) = self.queued.pop_front()
        {
            if self.asked.insert(id.clone()) {
                batch.push(id);
            }
        }
        batch
    }

    /// Those of `shown` the poll is not to ask about and no request has gone for, and the open
    /// `profile` if none has gone for it: asked about now, the profile before its turn. The profile keeps
    /// its turn too, should the request now be refused: the poll passes it once that one answers.
    fn now(&mut self, shown: Vec<UserId>, profile: Option<UserId>) -> Vec<UserId> {
        let mut new: Vec<UserId> = shown
            .into_iter()
            .filter(|id| !self.queued.contains(id) && !self.asked.contains(id))
            .collect();
        if let Some(id) = profile
            && !self.asked.contains(&id)
            && !new.contains(&id)
        {
            new.push(id);
        }
        self.asked.extend(new.iter().cloned());
        new
    }

    /// The requests for `ids` failed, were refused or were not sent: they are asked about again in their
    /// turn if the poll has not passed it, when shown, or by the next poll.
    fn failed(&mut self, ids: &[UserId]) {
        for id in ids {
            self.asked.remove(id);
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

/// Records freshness even when a heartbeat changes nothing the UI displays.
pub(super) fn heartbeat(snap: RwSignal<Snapshot>, user: UserId, now: f64) {
    LAST_HEARTBEAT.with_borrow_mut(|m| m.insert(user.clone(), now));
    snap.try_maybe_update(|s| (set_online(s, &user), ()));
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
    apply_told(c, list, next_status_rev());
}

/// Applies presence and statuses to the people of the snapshot, as told at revision `rev`. We always
/// count ourselves as online: while Mostik runs, it sends `Heartbeat`. Others are online by their last
/// heartbeat, pushed or polled: the poll may lag behind the push.
fn apply_told(c: Ctx, mut list: Vec<PresenceInfo>, rev: u64) {
    STATUS_AT.with_borrow_mut(|told| drop_stale_statuses(told, &mut list, rev));
    let now = js_sys::Date::now();
    LAST_HEARTBEAT.with_borrow_mut(|m| {
        note_polled(m, &list, now);
        let fresh = |user: &UserId| m.get(user).is_some_and(|t| now - t < ONLINE_WINDOW_MS);
        c.snap.try_maybe_update(|s| (update_presence(s, list, fresh), ()));
    });
}

fn update_presence(s: &mut Snapshot, list: Vec<PresenceInfo>, fresh: impl Fn(&UserId) -> bool) -> bool {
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
            && p.availability == Availability::DoNotDisturb
            && let (Some(current), Some(incoming)) = (&u.status, &mut p.status)
            && incoming.until.is_none()
            && current.emoji == incoming.emoji
            && current.text == incoming.text
            && current.in_meeting == incoming.in_meeting
        {
            incoming.until = current.until;
        }
        let presence = match p.heartbeat_ago_ms {
            Some(_) if u.id != s.me => {
                if fresh(&u.id) {
                    Presence::Online
                } else {
                    Presence::Offline
                }
            }
            _ => u.presence,
        };
        if (u.presence, u.availability, &u.status) != (presence, p.availability, &p.status) {
            (u.presence, u.availability, u.status) = (presence, p.availability, p.status);
            changed = true;
        }
    }
    changed
}

/// Turns gray the people whose last `Heartbeat` is older than the online window: going offline is
/// not pushed.
pub fn expire_presence(c: Ctx) {
    let now = js_sys::Date::now();
    let stale: Vec<UserId> = LAST_HEARTBEAT.with_borrow(|m| {
        m.iter()
            .filter(|(_, t)| now - **t >= ONLINE_WINDOW_MS)
            .map(|(u, _)| u.clone())
            .collect()
    });
    if stale.is_empty() {
        return;
    }
    LAST_HEARTBEAT.with_borrow_mut(|m| m.retain(|u, _| !stale.contains(u)));
    let gone = c.snap.with_untracked(|s| {
        s.users
            .iter()
            .any(|u| u.id != s.me && u.presence == Presence::Online && stale.contains(&u.id))
    });
    if gone {
        c.snap.update(|s| {
            let me = s.me.clone();
            for u in s.users.iter_mut().filter(|u| u.id != me && stale.contains(&u.id)) {
                u.presence = Presence::Offline;
            }
        });
    }
}

fn direct_peers(s: &Snapshot) -> Vec<UserId> {
    let peer = |ch: &Chat| match &ch.kind {
        ChatKind::Direct { peer } => Some(peer.clone()),
        _ => None,
    };
    s.chats.iter().filter_map(peer).collect()
}

/// The people a poll asks about: the open profile, every direct chat peer, ourselves and the members
/// the details show, then others of the snapshot while there is room in one request.
fn to_poll(s: &Snapshot, profile: Option<UserId>, members: &[UserId]) -> Vec<UserId> {
    let mut seen = std::collections::HashSet::new();
    // One not known would be asked about in vain, and seem asked about once they are.
    let profile = profile.filter(|id| s.user(id).is_some());
    let mut ids: Vec<UserId> = profile
        .into_iter()
        .chain(direct_peers(s))
        .chain([s.me.clone()])
        .chain(members.iter().filter(|id| s.user(id).is_some()).cloned())
        .filter(|id| seen.insert(id.clone()))
        .collect();
    let room = mostik_ipc::cmd::PRESENCE_MAX.saturating_sub(ids.len());
    let others = s.users.iter().map(|u| u.id.clone());
    ids.extend(others.filter(|id| seen.insert(id.clone())).take(room));
    ids
}

/// Requests the presence of everyone in the snapshot (the open profile and direct chat peers first).
pub fn refresh_presence(c: Ctx) {
    if !c.live {
        return;
    }
    let profile = c.profile.get_untracked();
    let ids = SHOWN_MEMBERS.with_borrow(|members| c.snap.with_untracked(|s| to_poll(s, profile, members)));
    let number = POLLS.with_borrow_mut(|p| p.begin(ids));
    spawn_local(async move {
        loop {
            let batch = POLLS.with_borrow_mut(|p| p.next(number));
            if batch.is_empty() {
                return;
            }
            if !ask_presence(c, &batch).await {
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

/// Asks about `ids`, as many as one request takes; returns whether it answered. Those of a request that
/// failed, and those Telemost refused to tell about, are left to be asked about again.
async fn ask_presence(c: Ctx, ids: &[UserId]) -> bool {
    let rev = next_status_rev();
    match bridge::presence(ids.iter().map(|id| id.0.clone()).collect()).await {
        Ok(list) => {
            let refused = refused(ids, &list);
            POLLS.with_borrow_mut(|p| p.failed(&refused));
            apply_told(c, list, rev);
            true
        }
        Err(e) => {
            leptos::logging::warn!("presence: {e}");
            POLLS.with_borrow_mut(|p| p.failed(ids));
            false
        }
    }
}

/// Asks at once about a person no request of the poll has gone for, when their profile opens or a
/// direct chat with them appears: they would look offline until their turn or the next poll.
pub fn watch_new_people(c: Ctx) {
    let peers = Memo::new(move |_| c.snap.with(direct_peers));
    Effect::new(move |_| {
        let (peers, profile) = (peers.get(), c.profile.get());
        // The first poll of a session covers everyone.
        if !c.live || c.phase.get() != Phase::Ready || !POLLS.with_borrow(|p| p.begun) {
            return;
        }
        // One not in the snapshot is asked about once a direct chat brings them in.
        let (peers, profile): (Vec<UserId>, _) = c.snap.with_untracked(|s| {
            let known = |id: &UserId| s.user(id).is_some();
            (peers.into_iter().filter(known).collect(), profile.filter(known))
        });
        // A poll may have heard them before they were in the snapshot: it had no one to show online.
        let now = js_sys::Date::now();
        let shown: Vec<UserId> = peers.iter().chain(&profile).cloned().collect();
        LAST_HEARTBEAT.with_borrow(|last| {
            c.snap
                .try_maybe_update(|s| (recall_heartbeats(s, last, &shown, now), ()))
        });
        ask_now(c, POLLS.with_borrow_mut(|p| p.now(peers, profile)));
    });
}

/// Asks about `new` at once, request after request; those a failed request leaves are asked about
/// when shown, or by the next poll.
fn ask_now(c: Ctx, new: Vec<UserId>) {
    if new.is_empty() {
        return;
    }
    spawn_local(async move {
        let max = mostik_ipc::cmd::PRESENCE_MAX;
        for (i, batch) in new.chunks(max).enumerate() {
            if !ask_presence(c, batch).await {
                return POLLS.with_borrow_mut(|p| p.failed(&new[((i + 1) * max).min(new.len())..]));
            }
        }
    });
}

/// The members of a channel or group its details show, as the roster shows people: with their
/// presence. Those not in the snapshot come into it (the dot follows the snapshot), and no request of
/// the poll having gone for them, they are asked about at once; while the details show them, polls ask
/// about them after direct chat peers. `vec![]` once the details close.
pub fn show_members(c: Ctx, people: Vec<User>) {
    let ids: Vec<UserId> = people.iter().map(|u| u.id.clone()).collect();
    SHOWN_MEMBERS.with_borrow_mut(|shown| *shown = ids.clone());
    if ids.is_empty() {
        return;
    }
    c.snap.try_maybe_update(|s| (s.learn_users(people), ()));
    // A poll may have heard them before they were in the snapshot: it had no one to show online.
    let now = js_sys::Date::now();
    LAST_HEARTBEAT.with_borrow(|last| c.snap.try_maybe_update(|s| (recall_heartbeats(s, last, &ids, now), ())));
    // The first poll of a session asks about everyone in the snapshot.
    if c.live && POLLS.with_borrow(|p| p.begun) {
        ask_now(c, POLLS.with_borrow_mut(|p| p.now(ids, None)));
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
    Custom(Option<CustomStatus>, Option<u64>),
}

impl StatusChange {
    fn resolve(self, s: &Snapshot, now: Timestamp) -> (Availability, Option<CustomStatus>, Option<Timestamp>) {
        let me = s.user(&s.me);
        let deadline = |seconds: u64| now + seconds * 1_000_000;
        match self {
            Self::Availability(availability, seconds) => {
                let status = me
                    .and_then(|u| u.status.as_ref())
                    .filter(|st| st.until.is_none_or(|t| t > now))
                    .cloned();
                // A new pause sets the wire duration but leaves the status timer intact.
                let until = seconds.map(deadline).or_else(|| status.as_ref()?.until);
                (availability, status, until)
            }
            Self::Custom(mut status, seconds) => {
                let pause = s.paused.filter(|p| p.active_at(now));
                let until = seconds.map(deadline);
                if let Some(st) = &mut status {
                    // The pause takes the wire duration. Keep the status timer for an early resume.
                    st.until = match me.and_then(|u| u.status.as_ref()) {
                        Some(old) if pause.is_some() && old.emoji == st.emoji && old.text == st.text => old.until,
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
        }
    }
}

/// Even a fraction of a second left must not turn a timed status into an indefinite one.
fn remaining(until: Timestamp, now: Timestamp) -> u64 {
    (until - now).div_ceil(1_000_000)
}

pub fn set_status(c: Ctx, change: StatusChange) {
    let now = now_mcs();
    let (me, (availability, status, until)) = c.snap.with_untracked(|s| (s.me.clone(), change.resolve(s, now)));
    let duration = until.map(|t| remaining(t, now));
    let (emoji, text) = status
        .clone()
        .map_or((String::new(), String::new()), |s| (s.emoji, s.text));
    let apply = move |c: Ctx| {
        apply_presence(
            c,
            vec![PresenceInfo {
                user: me.clone(),
                heartbeat_ago_ms: None,
                heartbeat_at_ms: None,
                availability,
                status: status.clone(),
                status_unknown: false,
                heartbeat_unknown: false,
            }],
        );
        // What Telemost will say in the `status` bucket a moment later.
        let pause = (availability == Availability::DoNotDisturb).then_some(Pause { until });
        if c.snap.with_untracked(|s| s.paused != pause) {
            c.snap.update(|s| s.paused = pause);
        }
    };
    if !c.live {
        return apply(c);
    }
    spawn_local(async move {
        match bridge::set_status(availability.code(), &emoji, &text, duration).await {
            Ok(()) => apply(c),
            Err(e) => failed(c, tr().err_status, e),
        }
    });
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
        for (st, seconds) in [(status.clone(), None), (status.clone(), Some(1800)), (None, None)] {
            let (a, saved, until) = StatusChange::Custom(st.clone(), seconds).resolve(&s, now);
            assert_eq!(a, Availability::DoNotDisturb);
            assert_eq!(remaining(until.unwrap(), now), 3600);
            assert_eq!(saved, st);
        }
        s.users.iter_mut().find(|u| u.id == s.me).unwrap().availability = Availability::DoNotDisturb;
        let (a, _, until) = StatusChange::Custom(status.clone(), Some(1800)).resolve(&s, end);
        assert_eq!(a, Availability::Default);
        assert_eq!(until, Some(end + 1_800_000_000));
        s.paused = Some(Pause { until: None });
        assert_eq!(StatusChange::Custom(status, Some(1800)).resolve(&s, now).2, None);
    }

    #[test]
    fn saving_during_a_pause_then_resuming_uses_only_the_status_timer() {
        let four_hours = Some(14_400_000_000);
        for (original, edit_text, edit_emoji, seconds, expected) in [
            (None, false, false, None, None),
            (four_hours, false, false, None, four_hours),
            (None, true, false, None, None),
            (four_hours, true, false, None, None),
            (four_hours, false, true, Some(3600), Some(3_700_000_000)),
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
            let (availability, status, until) = StatusChange::Custom(Some(edited), seconds).resolve(&s, 100_000_000);
            assert_eq!(availability, Availability::DoNotDisturb);
            assert_eq!(until, Some(1_800_000_000));
            let mut echo = PresenceInfo {
                user: s.me.clone(),
                heartbeat_ago_ms: None,
                heartbeat_at_ms: None,
                availability,
                status,
                status_unknown: false,
                heartbeat_unknown: false,
            };
            update_presence(&mut s, vec![echo.clone()], |_| false);
            echo.status.as_mut().unwrap().until = None;
            update_presence(&mut s, vec![echo], |_| false);
            let (_, saved, until) = StatusChange::Availability(Availability::Default, None).resolve(&s, 300_000_000);
            assert_eq!(saved.unwrap().until, expected);
            assert_eq!(until, expected);
        }
    }

    #[test]
    fn changing_availability_sends_only_the_time_left_on_the_status() {
        let mut s = mostik_core::mock::demo(0);
        let status = s.user(&s.me).unwrap().status.clone();
        let (_, timed, end) = StatusChange::Custom(status, Some(3600)).resolve(&s, 0);
        s.users.iter_mut().find(|u| u.id == s.me).unwrap().status = timed;
        for a in [Availability::Away, Availability::Default] {
            let now = 600_000_000;
            let (_, status, until) = StatusChange::Availability(a, None).resolve(&s, now);
            assert_eq!(status.unwrap().until, end);
            assert_eq!(remaining(until.unwrap(), now), 3000);
            assert_eq!(remaining(until.unwrap(), end.unwrap() - 1), 1);
            assert_eq!(
                StatusChange::Availability(a, None).resolve(&s, end.unwrap()),
                (a, None, None)
            );
        }
        let (_, status, until) = StatusChange::Availability(Availability::DoNotDisturb, Some(60)).resolve(&s, 0);
        assert_eq!(until, Some(60_000_000));
        assert_eq!(status.unwrap().until, end);
    }

    #[test]
    fn resuming_early_keeps_the_status_deadline_across_pause_echoes() {
        for seconds in [None, Some(4 * 3600), Some(60)] {
            let mut s = mostik_core::mock::demo(0);
            let original = s.user(&s.me).unwrap().status.clone();
            let (_, status, end) = StatusChange::Custom(original, seconds).resolve(&s, 0);
            s.users.iter_mut().find(|u| u.id == s.me).unwrap().status = status;
            let (availability, status, until) =
                StatusChange::Availability(Availability::DoNotDisturb, Some(1800)).resolve(&s, 0);
            assert_eq!(until, Some(1_800_000_000));
            assert_eq!(status.as_ref().unwrap().until, end);
            s.paused = Some(Pause { until });
            let mut echo = PresenceInfo {
                user: s.me.clone(),
                heartbeat_ago_ms: None,
                heartbeat_at_ms: None,
                availability,
                status,
                status_unknown: false,
                heartbeat_unknown: false,
            };
            update_presence(&mut s, vec![echo.clone()], |_| false);
            echo.status.as_mut().unwrap().until = None;
            update_presence(&mut s, vec![echo.clone()], |_| false);
            let now = 300_000_000;
            for a in [Availability::Default, Availability::Away] {
                let (_, saved, until) = StatusChange::Availability(a, None).resolve(&s, now);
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
            let (_, saved, until) = StatusChange::Availability(Availability::Default, None).resolve(&s, now);
            assert_eq!(saved.unwrap().text, "Other");
            assert_eq!(until, None);
        }
    }

    #[test]
    fn stale_availability_cannot_restart_a_cleared_pause() {
        let mut s = mostik_core::mock::demo(0);
        s.paused = None;
        let me = s.users.iter_mut().find(|u| u.id == s.me).unwrap();
        me.availability = Availability::DoNotDisturb;
        let status = me.status.clone();
        let (availability, _, until) = StatusChange::Custom(status, None).resolve(&s, 100);
        assert_eq!(availability, Availability::Default);
        assert_eq!(until, None);
    }

    #[test]
    fn duplicate_and_unknown_heartbeats_refresh_without_recomputing_snapshot_subscribers() {
        Owner::new().with(|| {
            let snap = RwSignal::new(mostik_core::mock::demo(0));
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
            heartbeat(snap, user.clone(), 1.0);
            assert_eq!(observed.get(), Presence::Online);
            for now in 2..=1001 {
                heartbeat(snap, user.clone(), f64::from(now));
                assert_eq!(observed.get(), Presence::Online);
            }
            heartbeat(snap, unknown.clone(), 1002.0);
            assert_eq!(observed.get(), Presence::Online);
            assert_eq!(reads.load(Ordering::Relaxed), 2);
            LAST_HEARTBEAT.with_borrow(|m| {
                assert_eq!(m.get(&user), Some(&1001.0));
                assert_eq!(m.get(&unknown), Some(&1002.0));
            });
        });
    }

    /// Someone working in another window sends heartbeats that only a poll finds: they stay online
    /// though the last push (from when their window had the focus) is long past.
    #[test]
    fn a_polled_heartbeat_keeps_a_person_online_as_a_pushed_one_does() {
        let user = UserId("anna".into());
        let poll = |ago| PresenceInfo {
            user: user.clone(),
            heartbeat_ago_ms: ago,
            heartbeat_at_ms: None,
            availability: Availability::Default,
            status: None,
            status_unknown: false,
            heartbeat_unknown: false,
        };
        let pushed = 1_000.0;
        let mut last = std::collections::HashMap::from([(user.clone(), pushed)]);
        let now = pushed + ONLINE_WINDOW_MS + 60_000.0;
        note_polled(&mut last, &[poll(None)], now);
        assert_eq!(last[&user], pushed);
        note_polled(&mut last, &[poll(Some(20_000))], now);
        assert_eq!(last[&user], now - 20_000.0);
        // A poll answered late does not take a newer heartbeat back.
        note_polled(&mut last, &[poll(Some(90_000))], now);
        assert_eq!(last[&user], now - 20_000.0);
        // The next poll comes before that heartbeat grows old, even if one fails.
        assert!(2.0 * PRESENCE_EVERY.as_millis() as f64 + 90_000.0 < ONLINE_WINDOW_MS);
        // The time the backend reckoned holds, however late the answer comes: the computer may have
        // slept meanwhile.
        let slept = PresenceInfo {
            heartbeat_at_ms: Some(1_000),
            ..poll(Some(20_000))
        };
        let mut last = std::collections::HashMap::new();
        note_polled(&mut last, &[slept], 1_000.0 + 20_000.0 + ONLINE_WINDOW_MS);
        assert_eq!(last[&user], 1_000.0);
        // The clock set back an hour after the backend reckoned the time: the age still holds.
        let minute = 60_000.0;
        let set_back = PresenceInfo {
            heartbeat_at_ms: Some((705.0 * minute) as u64),
            ..poll(Some((15.0 * minute) as u64))
        };
        let mut last = std::collections::HashMap::new();
        note_polled(&mut last, &[set_back], 660.0 * minute);
        assert_eq!(last[&user], 645.0 * minute);
    }

    /// A poll asks one request after another. The open profile is asked about at once, before its turn,
    /// and a new direct chat peer the poll does not cover too, but not a peer waiting for their turn. A
    /// request that fails leaves its people, and those the poll did not get to, to be asked again.
    #[test]
    fn a_poll_asks_in_turn_and_an_open_profile_at_once() {
        let max = mostik_ipc::cmd::PRESENCE_MAX;
        let id = |i: usize| UserId(format!("u{i}"));
        let mut polls = Polls::default();
        let number = polls.begin((0..max + 50).map(id).collect());
        let first = polls.next(number);
        assert_eq!(first, (0..max).map(id).collect::<Vec<_>>());
        // While the first request is on its way: peer max + 10 waits, the profile of max + 20 and a new
        // peer do not, a peer asked already is not asked again.
        let new = polls.now(vec![id(max + 10), id(5), id(999)], Some(id(max + 20)));
        assert_eq!(new, vec![id(999), id(max + 20)]);
        assert!(polls.now(vec![id(999)], Some(id(max + 20))).is_empty());
        let second = polls.next(number);
        assert_eq!(second.len(), 49);
        assert!(second.contains(&id(max + 10)) && !second.contains(&id(max + 20)));
        assert!(polls.next(number).is_empty());
        // The profile's request failed: it is asked about again when shown.
        polls.failed(&[id(max + 20)]);
        assert_eq!(polls.now(vec![], Some(id(max + 20))), vec![id(max + 20)]);
        // A poll that stops on a failed request leaves the rest to be asked when shown.
        let number = polls.begin((0..max + 50).map(id).collect());
        let first = polls.next(number);
        polls.failed(&first);
        polls.stopped(number);
        assert!(polls.next(number).is_empty());
        assert_eq!(polls.now(vec![id(3), id(max + 3)], None), vec![id(3), id(max + 3)]);
        // One begun anew stops the one before.
        let old = number;
        polls.begin(vec![id(1)]);
        assert!(polls.next(old).is_empty());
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
        assert_eq!(polls.next(number), (0..max).map(id).collect::<Vec<_>>());
        let number = polls.begin(everyone.clone());
        assert_eq!(polls.next(number), (max..2 * max).map(id).collect::<Vec<_>>());
        let number = polls.begin(everyone);
        let third = polls.next(number);
        assert_eq!(third[0], id(2 * max));
        assert_eq!(third[1..], (0..max - 1).map(id).collect::<Vec<_>>()[..]);
    }

    /// An open profile asked about before its turn and refused keeps its turn: the poll asks about it
    /// then, and it is asked about again when shown.
    #[test]
    fn a_refused_profile_keeps_its_turn() {
        let max = mostik_ipc::cmd::PRESENCE_MAX;
        let id = |i: usize| UserId(format!("u{i}"));
        let mut polls = Polls::default();
        let number = polls.begin((0..max + 10).map(id).collect());
        polls.next(number);
        let profile = id(max + 1);
        assert_eq!(polls.now(vec![], Some(profile.clone())), vec![profile.clone()]);
        let refused = refused(std::slice::from_ref(&profile), &[]);
        assert_eq!(refused, vec![profile.clone()]);
        polls.failed(&refused);
        assert!(polls.next(number).contains(&profile));
        polls.failed(std::slice::from_ref(&profile));
        assert_eq!(polls.now(vec![], Some(profile.clone())), vec![profile]);
    }

    /// Of an answer, those whose heartbeat Telemost refused to tell, or of whom nothing came, are
    /// refused; one heard to have no heartbeat is not.
    #[test]
    fn a_person_whose_heartbeat_did_not_come_is_refused() {
        let told = |user: &str, unknown| PresenceInfo {
            user: UserId(user.into()),
            heartbeat_ago_ms: None,
            heartbeat_at_ms: None,
            availability: Availability::Default,
            status: None,
            status_unknown: false,
            heartbeat_unknown: unknown,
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
        let now = 1_000_000.0;
        let last =
            std::collections::HashMap::from([(ben.clone(), now - 60_000.0), (old.clone(), now - ONLINE_WINDOW_MS)]);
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
            availability: Availability::DoNotDisturb,
            status: None,
            status_unknown: false,
            heartbeat_unknown: false,
        }];
        STATUS_AT.with_borrow_mut(|told| drop_stale_statuses(told, &mut late, asked));
        assert!(late[0].status_unknown);
        // A poll asked after it ended is newer.
        let mut next = [PresenceInfo {
            status_unknown: false,
            heartbeat_unknown: false,
            ..late[0].clone()
        }];
        let rev = next_status_rev();
        STATUS_AT.with_borrow_mut(|told| drop_stale_statuses(told, &mut next, rev));
        assert!(!next[0].status_unknown);
    }

    /// Every direct chat peer is asked about in each poll, past what one request takes; the rest of
    /// the snapshot fills one request at most. A profile of someone not known is not asked about.
    #[test]
    fn a_poll_covers_every_direct_peer_and_fills_one_request_with_others() {
        let max = mostik_ipc::cmd::PRESENCE_MAX;
        let mut s = mostik_core::mock::demo(0);
        let dm = s
            .chats
            .iter()
            .find(|ch| matches!(ch.kind, ChatKind::Direct { .. }))
            .unwrap()
            .clone();
        let person = s.users[0].clone();
        s.chats.retain(|ch| !matches!(ch.kind, ChatKind::Direct { .. }));
        s.users.retain(|u| u.id == s.me);
        for i in 0..max + 30 {
            let id = UserId(format!("peer{i}"));
            s.users.push(User {
                id: id.clone(),
                ..person.clone()
            });
            s.chats.push(Chat {
                id: ChatId(format!("dm{i}")),
                kind: ChatKind::Direct { peer: id },
                ..dm.clone()
            });
        }
        for i in 0..40 {
            s.users.push(User {
                id: UserId(format!("other{i}")),
                ..person.clone()
            });
        }
        let ids = to_poll(&s, Some(UserId("stranger".into())), &[]);
        assert_eq!(ids.len(), max + 31);
        assert_eq!(ids[max + 29], UserId(format!("peer{}", max + 29)));
        assert_eq!(ids[max + 30], s.me);
        // With few peers, others fill the request.
        s.chats.truncate(s.chats.len() - (max + 30) + 10);
        let ids = to_poll(&s, Some(UserId("other39".into())), &[]);
        assert_eq!(ids.len(), max);
        assert_eq!(ids[0], UserId("other39".into()));
        assert!(!ids.contains(&UserId("stranger".into())));
        // The members the details show come after the peers and ourselves, before the others; one not
        // in the snapshot is not asked about.
        let members = [
            UserId("other30".into()),
            UserId("stranger".into()),
            UserId("other5".into()),
        ];
        let ids = to_poll(&s, None, &members);
        assert_eq!(ids.len(), max);
        assert_eq!(ids[11..13], [UserId("other30".into()), UserId("other5".into())]);
        assert!(!ids.contains(&UserId("stranger".into())));
        assert_eq!(ids.iter().filter(|id| **id == UserId("other30".into())).count(), 1);
    }

    /// A poll that answers after a push, or after a poll asked later, does not bring an older status back.
    #[test]
    fn a_late_poll_does_not_bring_an_older_status_back() {
        let anna = UserId("anna".into());
        let told = |availability| PresenceInfo {
            user: anna.clone(),
            heartbeat_ago_ms: Some(1_000),
            heartbeat_at_ms: None,
            availability,
            status: None,
            status_unknown: false,
            heartbeat_unknown: false,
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
            availability: Availability::Default,
            status,
            status_unknown: false,
            heartbeat_unknown: false,
        };
        let me = PresenceInfo {
            user: s.me.clone(),
            heartbeat_ago_ms: Some(3_600_000),
            heartbeat_at_ms: None,
            availability: Availability::Default,
            status: s.user(&s.me).unwrap().status.clone(),
            status_unknown: false,
            heartbeat_unknown: false,
        };
        assert!(!update_presence(&mut s, vec![poll.clone(), me], |_| true));
        assert!(update_presence(&mut s, vec![poll.clone()], |_| false));
        assert_eq!(s.user(&user).unwrap().presence, Presence::Offline);
        poll.heartbeat_ago_ms = None;
        poll.availability = Availability::Away;
        assert!(update_presence(&mut s, vec![poll.clone()], |_| true));
        assert_eq!(s.user(&user).unwrap().presence, Presence::Offline);
        assert!(!update_presence(&mut s, vec![poll.clone()], |_| true));
        poll.status = None;
        assert!(update_presence(&mut s, vec![poll.clone()], |_| true));
        assert!(!update_presence(&mut s, vec![poll], |_| true));
    }
}
