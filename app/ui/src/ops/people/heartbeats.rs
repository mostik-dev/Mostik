//! One clock for the dots and the profile. A heartbeat can expire without another event.

use std::collections::HashMap;

use mostik_core::{PresenceInfo, UserId};

/// Telemost web 3.12.6, UserHeartbeatSubscriptionController: a minute unless the
/// heartbeat gives its own duration (OnlineUntil, in seconds).
const DEFAULT_ONLINE_SECS: u32 = 60;

#[derive(Default)]
struct Activity {
    seen_ms: u64,
    until_ms: u64,
    /// Access decisions come from subscriptions only. A push can overtake an
    /// empty answer, but cannot override a denial.
    hidden: bool,
    poll_rev: u64,
    push_rev: u64,
}

/// Kept separately from the snapshot: a heartbeat that only moves a deadline should
/// not redraw the chat list. Expiration leaves the last seen time available to profiles.
#[derive(Default)]
pub struct Heartbeats {
    people: HashMap<UserId, Activity>,
    next_expiry: Option<u64>,
}

impl Heartbeats {
    pub fn last_seen_ms(&self, user: &UserId) -> Option<u64> {
        self.people.get(user).map(|p| p.seen_ms).filter(|&t| t > 0)
    }

    pub(super) fn online(&self, user: &UserId, now: u64) -> bool {
        self.people
            .get(user)
            .is_some_and(|p| p.seen_ms <= now && now < p.until_ms)
    }

    pub(crate) fn record(&mut self, user: &UserId, at: u64, seconds: Option<u32>, rev: u64, now: u64) {
        let p = self.people.entry(user.clone()).or_default();
        if p.hidden || at == 0 || at > now {
            return;
        }
        p.push_rev = rev;
        Self::observe(p, &mut self.next_expiry, at, seconds, now);
    }

    fn observe(p: &mut Activity, next_expiry: &mut Option<u64>, at: u64, seconds: Option<u32>, now: u64) {
        let until = at.saturating_add(u64::from(seconds.unwrap_or(DEFAULT_ONLINE_SECS)) * 1000);
        // Multiple devices can have different lifetimes. Keep the latest of each,
        // as the web client does, even when a poll crosses a push.
        p.seen_ms = p.seen_ms.max(at);
        p.until_ms = p.until_ms.max(until);
        if p.until_ms > now {
            *next_expiry = Some(next_expiry.unwrap_or(u64::MAX).min(p.until_ms));
        }
    }

    pub(super) fn note_polled(&mut self, list: &[PresenceInfo], rev: u64, now: u64) {
        for p in list.iter().filter(|p| !p.heartbeat_unknown) {
            let current = self.people.entry(p.user.clone()).or_default();
            if rev < current.poll_rev {
                continue;
            }
            current.poll_rev = rev;
            current.hidden = p.heartbeat_hidden;
            if current.hidden || (p.heartbeat_ago_ms.is_none() && rev >= current.push_rev) {
                current.seen_ms = 0;
                current.until_ms = 0;
            } else if let Some(ago) = p.heartbeat_ago_ms {
                // A slow batch or sleep must not make the heartbeat younger. Its age
                // also bounds the time if the local clock has moved back meanwhile.
                let at = p.heartbeat_at_ms.unwrap_or(u64::MAX).min(now.saturating_sub(ago));
                if at > 0 {
                    Self::observe(current, &mut self.next_expiry, at, p.online_for_secs, now);
                }
            }
        }
    }

    /// The visible clock ticks once a second. Only scan people at a deadline or after
    /// the clock moves back. The next deadline may have been extended by another push.
    pub(super) fn due(&mut self, now: u64, went_back: bool) -> bool {
        if !went_back && self.next_expiry.is_none_or(|t| t > now) {
            return false;
        }
        if went_back {
            self.people.retain(|_, p| p.seen_ms <= now);
        }
        self.next_expiry = self.people.values().map(|p| p.until_ms).filter(|&t| t > now).min();
        true
    }
}
