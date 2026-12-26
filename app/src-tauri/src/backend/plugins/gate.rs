//! The gate every request plugins make to Telemost goes through. Telemost may hold an account that
//! asks too much for a robot and block it, whoever asked: a slash command, an agent over MCP, all
//! plugins together. So the limit is Mostik's, one for the account, and no plugin can get past it:
//! one request at a time, a pause after each, a budget for a minute, an hour and a day (the last
//! two kept on disk, so a restart gives none back), and none at all for a while once Telemost says
//! there are too many or keeps failing. A request refused here was not made.
//!
//! One plugin does not take all of it from the others: while there are others that may make requests,
//! a quarter of each budget is theirs.

use std::collections::{BTreeMap, VecDeque};
use std::path::Path;
use std::sync::Mutex as StdMutex;
use std::time::{Duration, Instant};

use mostik_ipc::plugins::{RequestsInfo, RequestsLimit, SENDS_PER_DAY, SENDS_PER_HOUR};
use serde::{Deserialize, Serialize};

use super::{lock, missing, read_bounded, write_whole};

/// The counts of the hour and the day, in the plugins' directory.
pub(super) const FILE: &str = "requests.json";
const MAX_FILE: usize = 4096;

/// The pause after a request, from its start to the next one's.
const GAP: Duration = Duration::from_millis(700);
/// How long the gate stays closed after Telemost's "too many requests", doubled for each within
/// [`MANY_TIME`] of the one before, and after failures of any kind in a row.
const CLOSED_FOR_MANY: Duration = Duration::from_secs(60);
const MANY_TIME: Duration = Duration::from_secs(6 * 3600);
const MOST_CLOSED: Duration = Duration::from_secs(3600);
const FAILURES_IN_ROW: u32 = 3;
const CLOSED_FOR_FAILURES: Duration = Duration::from_secs(60);
/// The longest a file is believed the gate is closed for: as long as a server's word is.
const MOST_KEPT: Duration = Duration::from_secs(6 * 3600);

/// How many messages plugins may send a minute.
const SENDS_PER_MINUTE: usize = 5;

const HOUR_MS: u64 = 3600 * 1000;
const DAY_MS: u64 = 24 * HOUR_MS;

/// What is kept on disk: which hour and day (since the Unix epoch) it is and the requests in it,
/// until when the gate is closed, how often Telemost said there are too many and when last, and
/// the limit the user chose.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Kept {
    hour: u64,
    in_hour: u32,
    day: u64,
    in_day: u32,
    /// Of the requests, messages sent.
    sent_hour: u32,
    sent_day: u32,
    closed_until_ms: u64,
    many: u32,
    many_ms: u64,
    limit: RequestsLimit,
}

impl Kept {
    /// Starts a new hour and day when the clock `wall_ms` is in one. A clock set back starts none,
    /// so it gives no budget back; one that was far ahead is taken back to the time now with its
    /// counts.
    fn roll(&mut self, wall_ms: u64) {
        let (hour, day) = (wall_ms / HOUR_MS, wall_ms / DAY_MS);
        if hour > self.hour {
            (self.in_hour, self.sent_hour) = (0, 0);
        }
        if day > self.day {
            (self.in_day, self.sent_day) = (0, 0);
        }
        self.hour = hour;
        self.day = day;
    }

    /// A file that does not read (a power failure cut it short, say): an hour's budget is taken for
    /// spent, not given anew.
    fn unread(wall_ms: u64) -> Self {
        let limit = RequestsLimit::default();
        Self {
            hour: wall_ms / HOUR_MS,
            in_hour: limit.per_hour(),
            day: wall_ms / DAY_MS,
            in_day: limit.per_hour(),
            sent_hour: SENDS_PER_HOUR,
            sent_day: SENDS_PER_HOUR,
            limit,
            ..Self::default()
        }
    }
}

/// Whose request it is: the plugin, and whether others may make requests, and send, now. And whether the
/// request sends a message: there are fewer of those.
#[derive(Debug, Clone, Default)]
pub(super) struct Asker {
    pub(super) id: String,
    pub(super) others_read: bool,
    pub(super) others_send: bool,
    pub(super) message: bool,
}

/// What one plugin may take of `all` while there are others.
const fn share(all: u32) -> u32 {
    all - all / 4
}

/// What one plugin took, since Mostik was started: of the minute, the hour and the day.
#[derive(Debug, Default)]
struct Own {
    minute: VecDeque<Instant>,
    hour: u64,
    in_hour: u32,
    sent_hour: u32,
    day: u64,
    in_day: u32,
    sent_day: u32,
}

impl Own {
    /// As [`Kept::roll`], of the same hour and day.
    fn roll(&mut self, now: Instant, hour: u64, day: u64) {
        if hour > self.hour {
            (self.in_hour, self.sent_hour) = (0, 0);
        }
        if day > self.day {
            (self.in_day, self.sent_day) = (0, 0);
        }
        (self.hour, self.day) = (hour, day);
        last_minute(&mut self.minute, now);
    }
}

/// Only the times of the last minute stay in `times`.
fn last_minute(times: &mut VecDeque<Instant>, now: Instant) {
    let old = |t: &Instant| now.saturating_duration_since(*t) >= Duration::from_secs(60);
    while times.front().is_some_and(old) {
        times.pop_front();
    }
}

/// How a request ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Ended {
    Answered,
    Failed,
    /// Telemost says there are too many, and how long to wait when it says.
    TooMany(Option<Duration>),
    /// Not waited for to its end: it says nothing of Telemost.
    CutShort,
}

#[derive(Debug, Default)]
struct State {
    /// The counts were read from disk.
    read: bool,
    kept: Kept,
    /// The requests of the last minute, and the messages among them.
    minute: VecDeque<Instant>,
    sent: VecDeque<Instant>,
    /// What each plugin took of them.
    own: BTreeMap<String, Own>,
    /// Not before then.
    next: Option<Instant>,
    /// Closed until then.
    closed: Option<Instant>,
    failures: u32,
}

impl State {
    /// Reads the counts from disk the first time; closed as long as it was when Mostik ended.
    fn ready(&mut self, dir: &Path, now: Instant, wall_ms: u64) {
        if std::mem::replace(&mut self.read, true) {
            return;
        }
        self.kept = read(dir, wall_ms);
        let left = Duration::from_millis(self.kept.closed_until_ms.saturating_sub(wall_ms)).min(MOST_KEPT);
        if !left.is_zero() {
            self.closed = Some(now + left);
        }
    }

    /// Closes the gate for `left` at least.
    fn close(&mut self, now: Instant, wall_ms: u64, left: Duration) {
        let until = now + left;
        self.closed = Some(self.closed.map_or(until, |t| t.max(until)));
        let until_ms = wall_ms.saturating_add(left.as_millis() as u64);
        self.kept.closed_until_ms = self.kept.closed_until_ms.max(until_ms);
    }

    /// For how long yet it is closed.
    fn closed_for(&self, now: Instant) -> Option<Duration> {
        let left = self.closed?.saturating_duration_since(now);
        (!left.is_zero()).then_some(left)
    }

    /// Takes one request of `asker` from the budgets: how long to wait before making it, or how long it
    /// is until one may be made. `patience` is the longest wait taken.
    fn take(&mut self, asker: &Asker, now: Instant, wall_ms: u64, patience: Duration) -> Result<Duration, Duration> {
        let message = asker.message;
        if let Some(left) = self.closed_for(now) {
            return Err(left);
        }
        self.closed = None;
        self.kept.closed_until_ms = 0;
        self.kept.roll(wall_ms);
        last_minute(&mut self.minute, now);
        last_minute(&mut self.sent, now);
        let own = self.own.entry(asker.id.clone()).or_default();
        own.roll(now, self.kept.hour, self.kept.day);
        let limit = self.kept.limit;
        let next_day = Duration::from_millis(DAY_MS - wall_ms % DAY_MS);
        let next_hour = Duration::from_millis(HOUR_MS - wall_ms % HOUR_MS);
        // The most it may take of a budget, as there are others that need the rest or not.
        let of = |all: u32, others: bool| if others { share(all) } else { all };
        let (read, send) = (asker.others_read, asker.others_send);
        let day = limit.per_day();
        if self.kept.in_day >= day || own.in_day >= of(day, read) {
            return Err(next_day);
        }
        let hour = limit.per_hour();
        if self.kept.in_hour >= hour || own.in_hour >= of(hour, read) {
            return Err(next_hour);
        }
        let in_minute = |times: &VecDeque<Instant>, most: usize| match times.front() {
            Some(first) if times.len() >= most => {
                Err((*first + Duration::from_secs(60)).saturating_duration_since(now))
            }
            _ => Ok(()),
        };
        in_minute(&self.minute, limit.per_minute())?;
        in_minute(&own.minute, of(limit.per_minute() as u32, read) as usize)?;
        if message {
            if self.kept.sent_day >= SENDS_PER_DAY || own.sent_day >= of(SENDS_PER_DAY, send) {
                return Err(next_day);
            }
            if self.kept.sent_hour >= SENDS_PER_HOUR || own.sent_hour >= of(SENDS_PER_HOUR, send) {
                return Err(next_hour);
            }
            in_minute(&self.sent, SENDS_PER_MINUTE)?;
        }
        let wait = self
            .next
            .and_then(|t| t.checked_duration_since(now))
            .unwrap_or_default();
        if wait > patience {
            return Err(wait);
        }
        self.minute.push_back(now + wait);
        own.minute.push_back(now + wait);
        self.next = Some(now + wait + GAP);
        self.kept.in_hour += 1;
        self.kept.in_day += 1;
        own.in_hour += 1;
        own.in_day += 1;
        if message {
            self.sent.push_back(now + wait);
            self.kept.sent_hour += 1;
            self.kept.sent_day += 1;
            own.sent_hour += 1;
            own.sent_day += 1;
        }
        Ok(wait)
    }

    /// Whether the gate closed.
    fn ended(&mut self, now: Instant, wall_ms: u64, how: Ended) -> bool {
        let close = match how {
            // "Too many" is not forgotten for an answer: pages come over the socket, searches over
            // HTTP, and one kind answered says nothing of the other.
            Ended::Answered => {
                self.failures = 0;
                return false;
            }
            Ended::CutShort => return false,
            Ended::TooMany(wait) => {
                let recent = wall_ms.saturating_sub(self.kept.many_ms) < MANY_TIME.as_millis() as u64;
                let before = if recent { self.kept.many } else { 0 };
                let own = CLOSED_FOR_MANY.saturating_mul(1 << before.min(8)).min(MOST_CLOSED);
                self.kept.many = before.saturating_add(1);
                self.kept.many_ms = wall_ms;
                own.max(wait.unwrap_or_default())
            }
            Ended::Failed => {
                self.failures = self.failures.saturating_add(1);
                if self.failures < FAILURES_IN_ROW {
                    return false;
                }
                let more = (self.failures - FAILURES_IN_ROW).min(8);
                CLOSED_FOR_FAILURES.saturating_mul(1 << more).min(MOST_CLOSED)
            }
        };
        self.close(now, wall_ms, close);
        true
    }
}

/// See the module.
#[derive(Debug, Default)]
pub(super) struct Gate {
    state: StdMutex<State>,
    /// Held by the request going on: the others wait for it.
    turn: tokio::sync::Mutex<()>,
}

/// The gate let no request through.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Refused {
    /// None for so long.
    Wait(Duration),
    /// It was not wanted any more when its turn came.
    Over,
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refused::Wait(left) => f.write_str(&mostik_ipc::cmd::plugin_requests_over(left.as_secs().max(1))),
            Refused::Over => f.write_str("the call was cancelled, or its read access ended"),
        }
    }
}

/// How often one that waits for its turn looks whether it is still wanted.
const LOOK: Duration = Duration::from_millis(200);

impl Gate {
    /// Waits for a turn and makes `request` in it, when the budgets allow and it can start within
    /// `patience`; `dir` is the plugins' directory, where the counts are kept. Closed for as long as
    /// Telemost wants no requests of the app's own either (`throttled`), and made only while
    /// `goes_on`. What the request answers says how it ended.
    pub(super) async fn pass<T>(
        &self,
        dir: &Path,
        asker: Asker,
        patience: Duration,
        throttled: impl Fn() -> Option<Duration>,
        goes_on: impl Fn() -> bool,
        request: impl Future<Output = (Ended, T)>,
    ) -> Result<T, Refused> {
        let asked = Instant::now();
        let over = async {
            while goes_on() {
                tokio::time::sleep(LOOK).await;
            }
        };
        let _turn = tokio::select! {
            turn = tokio::time::timeout(patience, self.turn.lock()) => turn.map_err(|_| Refused::Wait(GAP))?,
            () = over => return Err(Refused::Over),
        };
        if !goes_on() {
            return Err(Refused::Over);
        }
        let wait = {
            let mut state = lock(&self.state);
            let (now, wall_ms) = (Instant::now(), mostik_yandex::clock::now_ms());
            state.ready(dir, now, wall_ms);
            let closed = throttled().map(|left| state.close(now, wall_ms, left)).is_some();
            let left = patience.saturating_sub(asked.elapsed());
            let taken = state.take(&asker, now, wall_ms, left);
            // The close too: a restart gives nothing back.
            if taken.is_ok() || closed {
                write(dir, &state.kept);
            }
            taken.map_err(Refused::Wait)?
        };
        tokio::time::sleep(wait).await;
        // Counted all the same. Closed meanwhile: Telemost told the app so.
        if !goes_on() {
            return Err(Refused::Over);
        }
        if let Some(left) = lock(&self.state).closed_for(Instant::now()) {
            return Err(Refused::Wait(left));
        }
        // A request dropped before its end (its run gave up on it) was made and not answered.
        let mut ended = Unanswered {
            gate: self,
            dir,
            how: Ended::Failed,
        };
        let (how, answer) = request.await;
        ended.how = how;
        Ok(answer)
    }

    /// Closed for `left`: Telemost told the app so. Written at once: a restart gives nothing back.
    pub(super) fn hold(&self, dir: &Path, left: Duration) {
        let mut state = lock(&self.state);
        let (now, wall_ms) = (Instant::now(), mostik_yandex::clock::now_ms());
        state.ready(dir, now, wall_ms);
        state.close(now, wall_ms, left);
        write(dir, &state.kept);
    }

    /// The limit the user chose.
    pub(super) fn set_limit(&self, dir: &Path, limit: RequestsLimit) {
        let mut state = lock(&self.state);
        state.ready(dir, Instant::now(), mostik_yandex::clock::now_ms());
        state.kept.limit = limit;
        write(dir, &state.kept);
    }

    /// The budgets for Preferences.
    pub(super) fn info(&self, dir: &Path) -> RequestsInfo {
        let mut state = lock(&self.state);
        let (now, now_ms) = (Instant::now(), mostik_yandex::clock::now_ms());
        state.ready(dir, now, now_ms);
        state.kept.roll(now_ms);
        let closed = state.closed.and_then(|t| t.checked_duration_since(now));
        RequestsInfo {
            limit: state.kept.limit,
            hour: state.kept.in_hour,
            day: state.kept.in_day,
            sent_hour: state.kept.sent_hour,
            sent_day: state.kept.sent_day,
            closed_until_ms: closed.filter(|d| !d.is_zero()).map(|d| now_ms + d.as_millis() as u64),
        }
    }
}

struct Unanswered<'a> {
    gate: &'a Gate,
    dir: &'a Path,
    how: Ended,
}

impl Drop for Unanswered<'_> {
    fn drop(&mut self) {
        let mut state = lock(&self.gate.state);
        if state.ended(Instant::now(), mostik_yandex::clock::now_ms(), self.how) {
            write(self.dir, &state.kept);
        }
    }
}

fn read(dir: &Path, wall_ms: u64) -> Kept {
    let path = dir.join(FILE);
    match read_bounded(&path, MAX_FILE) {
        Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|_| Kept::unread(wall_ms)),
        Err(_) if missing(&path) => Kept::default(),
        Err(_) => Kept::unread(wall_ms),
    }
}

/// Not waited for the disk: a request a power failure forgets is no harm. A count that does not
/// write is kept in memory all the same.
fn write(dir: &Path, kept: &Kept) {
    if let Ok(bytes) = serde_json::to_vec(kept)
        && let Err(e) = write_whole(&dir.join(FILE), &bytes, false)
    {
        eprintln!("plugins: the count of requests: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LONG: Duration = Duration::from_secs(3600);
    const NORMAL: RequestsLimit = RequestsLimit::Normal;

    /// Times to ask a state at: a monotonic one and a wall one from the same start.
    fn at(start: Instant, s: u64) -> (Instant, u64) {
        (start + Duration::from_secs(s), 1_800_000_000_000 + s * 1000)
    }

    /// A plugin alone.
    fn of(id: &str) -> Asker {
        Asker {
            id: id.into(),
            ..Asker::default()
        }
    }

    fn dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("mostik-gate-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let _ = std::fs::remove_file(dir.join(FILE));
        dir
    }

    #[test]
    fn requests_go_apart_and_within_the_minute() {
        let start = Instant::now();
        let mut state = State::default();
        let (now, wall) = at(start, 0);
        assert_eq!(state.take(&of("a"), now, wall, LONG), Ok(Duration::ZERO));
        assert_eq!(state.take(&of("a"), now, wall, LONG), Ok(GAP));
        // No longer than one is ready to wait, and what is refused takes nothing.
        let before = state.kept;
        assert_eq!(state.take(&of("a"), now, wall, GAP), Err(GAP * 2));
        assert_eq!(state.kept, before);
        for i in 2..NORMAL.per_minute() {
            let (now, wall) = at(start, i as u64);
            assert!(state.take(&of("a"), now, wall, LONG).is_ok(), "{i}");
        }
        let (now, wall) = at(start, 30);
        assert_eq!(state.take(&of("a"), now, wall, LONG), Err(Duration::from_secs(30)));
        let (now, wall) = at(start, 60);
        assert!(state.take(&of("a"), now, wall, LONG).is_ok());
    }

    #[test]
    fn the_hour_and_the_day_have_their_budgets() {
        let start = Instant::now();
        for limit in [RequestsLimit::Careful, RequestsLimit::Normal, RequestsLimit::High] {
            let mut state = State::default();
            state.kept.limit = limit;
            let mut made = 0;
            // One request in 10 s: an hour lets only its budget through.
            for s in (0..3600).step_by(10) {
                let (now, wall) = at(start, s);
                made += u32::from(state.take(&of("a"), now, wall, LONG).is_ok());
            }
            // The start is inside an hour: two parts of hours at most.
            assert!((limit.per_hour()..=2 * limit.per_hour()).contains(&made), "{made}");
            state.kept.in_day = limit.per_day();
            let (now, wall) = at(start, 7200);
            let left = state.take(&of("a"), now, wall, LONG).unwrap_err();
            assert!(left <= Duration::from_secs(24 * 3600) && left > LONG, "{left:?}");
            let (now, wall) = at(start, 7200 + 24 * 3600);
            assert!(state.take(&of("a"), now, wall, LONG).is_ok());
        }
    }

    #[test]
    fn one_plugin_leaves_a_part_of_each_budget_to_the_others() {
        let among = |id: &str| Asker {
            others_read: true,
            others_send: true,
            ..of(id)
        };
        let sends = |asker: Asker| Asker { message: true, ..asker };
        let start = Instant::now();
        // The minute.
        let mut state = State::default();
        let (now, wall) = at(start, 0);
        let its = share(NORMAL.per_minute() as u32);
        for _ in 0..its {
            assert!(state.take(&among("a"), now, wall, LONG).is_ok());
        }
        assert!(state.take(&among("a"), now, wall, LONG).is_err());
        for _ in its..NORMAL.per_minute() as u32 {
            assert!(state.take(&among("b"), now, wall, LONG).is_ok());
        }
        assert!(state.take(&among("b"), now, wall, LONG).is_err());
        // The hour and the day, of messages too.
        let mut state = State::default();
        let made = |state: &mut State, id: &str, from: u64, message: bool| {
            let times = (from..from + 3600).step_by(6).map(|s| at(start, s));
            let asker = if message { sends(among(id)) } else { among(id) };
            times
                .filter(|(now, wall)| state.take(&asker, *now, *wall, LONG).is_ok())
                .count() as u32
        };
        // From the start of an hour.
        let first = 3600 - at(start, 0).1 / 1000 % 3600;
        assert_eq!(made(&mut state, "a", first, false), share(NORMAL.per_hour()));
        let (now, wall) = at(start, first + 3599);
        assert!(state.take(&among("b"), now, wall, LONG).is_ok());
        assert_eq!(made(&mut state, "a", first + 3600, true), share(SENDS_PER_HOUR));
        // Alone it may have all of it.
        let (now, wall) = at(start, first + 7199);
        assert!(state.take(&sends(of("a")), now, wall, LONG).is_ok());
        let mut state = State::default();
        let day: u32 = (0..24).map(|h| made(&mut state, "a", first + h * 3600, false)).sum();
        assert!(
            day <= 2 * share(NORMAL.per_day()) && state.own["a"].in_day <= share(NORMAL.per_day()),
            "{day}"
        );
    }

    #[test]
    fn a_clock_set_back_gives_nothing_back() {
        let day = 20_000 * DAY_MS;
        let mut kept = Kept {
            hour: day / HOUR_MS,
            in_hour: 7,
            day: day / DAY_MS,
            in_day: 9,
            ..Kept::default()
        };
        kept.roll(day - DAY_MS);
        assert_eq!((kept.in_hour, kept.in_day), (7, 9));
        // The time goes on from there: an hour later it is a new hour, of the same day.
        kept.roll(day - DAY_MS + HOUR_MS);
        assert_eq!((kept.in_hour, kept.in_day), (0, 9));
    }

    #[test]
    fn telemost_s_refusals_close_the_gate() {
        let start = Instant::now();
        let (now, wall) = at(start, 0);
        let mut state = State::default();
        assert!(state.ended(now, wall, Ended::TooMany(None)));
        assert_eq!(state.take(&of("a"), now, wall, LONG), Err(CLOSED_FOR_MANY));
        // Longer each time, also with an answer of another kind between, and as long as Telemost says.
        state.ended(now, wall, Ended::Answered);
        state.ended(now, wall, Ended::TooMany(None));
        assert_eq!(state.take(&of("a"), now, wall, LONG), Err(CLOSED_FOR_MANY * 2));
        state.ended(now, wall, Ended::TooMany(Some(LONG * 2)));
        assert_eq!(state.take(&of("a"), now, wall, LONG), Err(LONG * 2));
        for _ in 0..20 {
            state.ended(now, wall, Ended::TooMany(None));
        }
        let (later, wall) = at(start, 7200);
        assert!(state.take(&of("a"), later, wall, LONG).is_ok());
        // Long after, it starts over.
        let (late, wall) = at(start, 7200 + MANY_TIME.as_secs());
        state.ended(late, wall, Ended::TooMany(None));
        assert_eq!(state.take(&of("a"), late, wall, LONG), Err(CLOSED_FOR_MANY));
    }

    #[test]
    fn failures_in_a_row_close_the_gate() {
        let start = Instant::now();
        let (now, wall) = at(start, 0);
        let mut state = State::default();
        for _ in 1..FAILURES_IN_ROW {
            assert!(!state.ended(now, wall, Ended::Failed));
        }
        assert!(state.take(&of("a"), now, wall, LONG).is_ok());
        state.ended(now, wall, Ended::Answered);
        for _ in 0..FAILURES_IN_ROW {
            state.ended(now, wall, Ended::Failed);
        }
        assert_eq!(state.take(&of("a"), now, wall, LONG), Err(CLOSED_FOR_FAILURES));
    }

    #[tokio::test]
    async fn a_restart_gives_no_budget_back() {
        let dir = dir("restart");
        let gate = Gate::default();
        let (open, on) = (|| None, || true);
        let made = gate
            .pass(&dir, of("a"), LONG, open, on, async { (Ended::Answered, 5) })
            .await;
        assert_eq!(made, Ok(5));
        gate.set_limit(&dir, RequestsLimit::High);
        let next = Gate::default();
        assert_eq!((next.info(&dir).day, next.info(&dir).limit), (1, RequestsLimit::High));
        // A request given up on counts as a failed one.
        for _ in 0..FAILURES_IN_ROW {
            let (start, started) = tokio::sync::oneshot::channel();
            let request = next.pass(&dir, of("a"), LONG, open, on, async {
                start.send(()).unwrap();
                std::future::pending::<(Ended, ())>().await
            });
            let wait = async {
                tokio::select! {
                    result = started => result.expect("the request starts before cancellation"),
                    result = request => panic!("the request ended before cancellation: {result:?}"),
                }
            };
            tokio::time::timeout(Duration::from_secs(30), wait)
                .await
                .expect("the request starts in time");
        }
        assert!(next.info(&dir).closed_until_ms.is_some());
        assert!(
            next.pass(&dir, of("a"), LONG, open, on, async { (Ended::Answered, ()) })
                .await
                .is_err()
        );
        // Nor does it open what was closed.
        assert!(Gate::default().info(&dir).closed_until_ms.is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_request_not_wanted_any_more_is_not_made() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let dir = dir("over");
        let (gate, made) = (Gate::default(), AtomicBool::new(false));
        let request = async || {
            made.store(true, Ordering::Relaxed);
            (Ended::Answered, ())
        };
        let gone = gate.pass(&dir, of("a"), LONG, || None, || false, request()).await;
        assert_eq!((gone, gate.info(&dir).hour), (Err(Refused::Over), 0));
        // It waits for its turn no longer either.
        let wanted = AtomicBool::new(true);
        let turn = gate.turn.lock().await;
        let (gone, ()) = tokio::join!(
            gate.pass(
                &dir,
                of("a"),
                LONG,
                || None,
                || wanted.load(Ordering::Relaxed),
                request()
            ),
            async {
                tokio::time::sleep(LOOK).await;
                wanted.store(false, Ordering::Relaxed);
            }
        );
        drop(turn);
        assert_eq!(gone, Err(Refused::Over));
        assert!(!made.load(Ordering::Relaxed));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_wait_told_while_a_request_waits_stops_it() {
        let dir = dir("told");
        let gate = Gate::default();
        let made = gate
            .pass(&dir, of("a"), LONG, || None, || true, async { (Ended::Answered, ()) })
            .await;
        assert_eq!(made, Ok(()));
        let (next, ()) = tokio::join!(
            gate.pass(&dir, of("a"), LONG, || None, || true, async { (Ended::Answered, ()) }),
            async {
                tokio::time::sleep(GAP / 4).await;
                gate.hold(&dir, LONG);
            }
        );
        assert!(matches!(next, Err(Refused::Wait(_))), "{next:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_wait_told_to_the_app_is_kept_at_once() {
        let dir = dir("hold");
        Gate::default().hold(&dir, LONG);
        assert!(Gate::default().info(&dir).closed_until_ms.is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn the_app_s_own_refusals_close_it_too() {
        let dir = dir("throttled");
        let gate = Gate::default();
        let wait = || Some(LONG);
        let made = gate
            .pass(&dir, of("a"), LONG, wait, || true, async { (Ended::Answered, ()) })
            .await;
        assert_eq!(made, Err(Refused::Wait(LONG)));
        assert_eq!(gate.info(&dir).hour, 0);
        assert!(Gate::default().info(&dir).closed_until_ms.is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_file_that_does_not_read_gives_no_budget() {
        let dir = dir("broken");
        let wall = mostik_yandex::clock::now_ms();
        assert_eq!(read(&dir, wall), Kept::default());
        std::fs::write(dir.join(FILE), b"{\"hour\":").unwrap();
        assert_eq!(Gate::default().info(&dir).hour, NORMAL.per_hour());
        // One of the first builds: the counts alone.
        std::fs::write(dir.join(FILE), b"{\"hour\":1,\"inHour\":2,\"day\":3,\"inDay\":4}").unwrap();
        assert_eq!((read(&dir, wall).in_day, read(&dir, wall).limit), (4, NORMAL));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
