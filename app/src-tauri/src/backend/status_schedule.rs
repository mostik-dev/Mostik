//! The status that turns on by itself on selected weekdays and clears at the end time.
//!
//! The schedule is kept with the UI preferences and sent to the backend with them. A single
//! background task waits for the next start in local wall-clock time, sends the same `UserStatus`
//! push as the status dialog with a duration up to the end, and lets Telemost clear the status
//! itself. A start missed while Mostik was closed is applied on launch if its end is still ahead.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use mostik_core::Availability;
use mostik_ipc::cmd::StatusSchedule;
use tauri::{AppHandle, Manager};

use super::{AppState, live};

/// How often the scheduler looks at the wall clock again, so a clock change or a slept computer
/// does not leave it waiting for a stale deadline.
const CHECK_EVERY: Duration = Duration::from_secs(60);
/// How soon a status that could not be sent is tried again.
const RETRY: Duration = Duration::from_secs(60);

const MINUTE_MS: i64 = 60_000;
const DAY_MS: i64 = 86_400_000;
const MINUTES_PER_DAY: u16 = 1440;

/// The scheduler's own state: whether its task is running, the slot and schedule last applied,
/// and a wake-up signal for changed preferences or a new connection.
#[derive(Default)]
pub struct ScheduleState {
    running: AtomicBool,
    applied: std::sync::Mutex<Option<Applied>>,
    wake: tokio::sync::Notify,
}

impl ScheduleState {
    fn applied(&self) -> Option<Applied> {
        self.applied.lock().ok().and_then(|a| a.clone())
    }

    fn set_applied(&self, applied: Option<Applied>) {
        if let Ok(mut a) = self.applied.lock() {
            *a = applied;
        }
    }
}

#[derive(Clone)]
struct Applied {
    slot: i64,
    schedule: StatusSchedule,
}

/// Starts the one scheduler of the app.
pub fn start(app: &AppHandle) {
    let state = app.state::<AppState>();
    if state.schedule.running.swap(true, Ordering::SeqCst) {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move { run(app).await });
}

/// The preferences or the connection changed: look at the schedule again now.
pub(super) fn wake(app: &AppHandle) {
    app.state::<AppState>().schedule.wake.notify_one();
}

async fn run(app: AppHandle) {
    loop {
        let state = app.state::<AppState>();
        let schedule = state.prefs.lock().ok().map(|p| p.status_schedule.clone());
        let now = now_ms();
        let mut pause = CHECK_EVERY;
        if let Some(schedule) = schedule.filter(usable) {
            let today = local_day(now).unwrap_or_else(|| utc_day(now));
            match plan_at(&schedule, now, today, local_at_ms) {
                Plan::Active {
                    slot,
                    end,
                    remaining_ms,
                } => {
                    let done = state
                        .schedule
                        .applied()
                        .is_some_and(|a| a.slot == slot && a.schedule == schedule);
                    if done {
                        pause = wait_for(end);
                    } else if crate::call::info(&app).is_some() {
                        // Telemost shows "In meeting" while a call is on; leave it until the call ends.
                        pause = RETRY;
                    } else {
                        match apply(&app, &schedule, remaining_ms).await {
                            Ok(()) => {
                                state.schedule.set_applied(Some(Applied {
                                    slot,
                                    schedule: schedule.clone(),
                                }));
                                pause = wait_for(end);
                            }
                            Err(e) => {
                                if e != mostik_ipc::cmd::RECONNECTING {
                                    eprintln!("status schedule: {e}");
                                }
                                pause = RETRY;
                            }
                        }
                    }
                }
                Plan::Waiting { start } => {
                    pause = wait_for(start);
                }
            }
        } else {
            // Enabling the schedule again in the same active window applies it afresh.
            state.schedule.set_applied(None);
        }
        let pause = pause.max(Duration::from_millis(50));
        tokio::select! {
            _ = tokio::time::sleep(pause) => {}
            _ = state.schedule.wake.notified() => {}
        }
    }
}

/// Whether the schedule can do anything at all.
fn usable(schedule: &StatusSchedule) -> bool {
    schedule.enabled && schedule.days & 0x7f != 0
}

/// How long to sleep before `until`, checked at least every [`CHECK_EVERY`].
fn wait_for(until: i64) -> Duration {
    let left = (until - now_ms()).max(0) as u64;
    Duration::from_millis(left).min(CHECK_EVERY)
}

async fn apply(app: &AppHandle, schedule: &StatusSchedule, remaining_ms: i64) -> Result<(), String> {
    let state = app.state::<AppState>();
    let live = live(&state).await?;
    let availability = if schedule.dnd {
        Availability::DoNotDisturb.code()
    } else {
        Availability::Default.code()
    };
    let duration = seconds(remaining_ms);
    super::presence::send_status(&live, availability, &schedule.emoji, &schedule.text, Some(duration)).await
}

/// Whole seconds left, a fraction counted as one.
fn seconds(left_ms: i64) -> u64 {
    if left_ms <= 0 {
        1
    } else {
        ((left_ms + 999) / 1000) as u64
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn utc_day(now_ms: i64) -> i64 {
    now_ms.div_euclid(DAY_MS)
}

enum Plan {
    Active {
        /// Start of the scheduled period, in milliseconds since the Unix epoch.
        slot: i64,
        end: i64,
        remaining_ms: i64,
    },
    Waiting {
        start: i64,
    },
}

/// When the schedule is active now (with the end of that period), or when its next period starts.
/// `today` is the local calendar day number (days since 1970-01-01), and `to_unix_ms` turns a local
/// day and minute of that day into Unix milliseconds.
fn plan_at(schedule: &StatusSchedule, now_ms: i64, today: i64, to_unix_ms: fn(i64, u16) -> Option<i64>) -> Plan {
    let days = schedule.days & 0x7f;
    let start_minute = schedule.start_minute % MINUTES_PER_DAY;
    let end_minute = schedule.end_minute % MINUTES_PER_DAY;
    let mut active: Option<(i64, i64)> = None;
    let mut next: Option<i64> = None;
    for offset in -8..=8 {
        let date = today + offset;
        if !day_selected(days, date) {
            continue;
        }
        let Some(start) = to_unix_ms(date, start_minute) else {
            continue;
        };
        let Some(end_date) = slot_end(days, date, start_minute, end_minute) else {
            continue;
        };
        let Some(end) = to_unix_ms(end_date, end_minute) else {
            continue;
        };
        if end <= start {
            continue;
        }
        if start <= now_ms && now_ms < end {
            if active.is_none_or(|(old, _)| start > old) {
                active = Some((start, end));
            }
        } else if start > now_ms && next.is_none_or(|old| start < old) {
            next = Some(start);
        }
    }
    if let Some((start, end)) = active {
        return Plan::Active {
            slot: start,
            end,
            remaining_ms: end - now_ms,
        };
    }
    // With days selected there is always a next start in the range searched; the fallback only
    // keeps the loop alive if a time zone refuses every date.
    let start = next.unwrap_or(now_ms + MINUTE_MS);
    Plan::Waiting { start }
}

/// Whether weekday of the day number `date` is selected by `days` (bit 0 is Monday).
fn day_selected(days: u8, date: i64) -> bool {
    // 1970-01-01 was a Thursday: Monday = 0, Thursday = 3.
    let weekday = (date + 3).rem_euclid(7);
    days & (1u8 << weekday) != 0
}

/// The local day number the period beginning on `date` ends on: the same day when the end time is
/// after the start time, otherwise the next selected weekday.
fn slot_end(days: u8, date: i64, start_minute: u16, end_minute: u16) -> Option<i64> {
    if end_minute > start_minute {
        Some(date)
    } else {
        next_selected(days, date)
    }
}

/// The next selected day strictly after `date`.
fn next_selected(days: u8, date: i64) -> Option<i64> {
    (1..=7).find_map(|offset| day_selected(days, date + offset).then_some(date + offset))
}

/// Local midnight-based day number to a local Unix timestamp in milliseconds.
fn local_at_ms(day: i64, minute: u16) -> Option<i64> {
    let minute = u32::from(minute % MINUTES_PER_DAY);
    let (year, month, date) = civil_from_days(day);
    let seconds = local_to_unix_secs(year, month, date, minute / 60, minute % 60)?;
    Some(seconds * 1000)
}

/// The local calendar day number (days since 1970-01-01) at `now_ms`.
fn local_day(now_ms: i64) -> Option<i64> {
    platform_local_day(now_ms)
}

/// Converts a local date and time to Unix seconds, taking the local time zone and its daylight
/// saving for that date into account.
#[cfg(unix)]
fn local_to_unix_secs(year: i32, month: u32, day: u32, hour: u32, minute: u32) -> Option<i64> {
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    tm.tm_year = year - 1900;
    tm.tm_mon = month as i32 - 1;
    tm.tm_mday = day as i32;
    tm.tm_hour = hour as i32;
    tm.tm_min = minute as i32;
    tm.tm_sec = 0;
    tm.tm_isdst = -1;
    // SAFETY: `tm` is a valid, fully initialized `libc::tm` for this call.
    let timestamp = unsafe { libc::mktime(&mut tm) };
    (timestamp != -1).then_some(timestamp as i64)
}

#[cfg(unix)]
fn platform_local_day(now_ms: i64) -> Option<i64> {
    let seconds = now_ms.div_euclid(1000) as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: `tm` is a valid buffer and `seconds` is a value `localtime_r` can read.
    if unsafe { libc::localtime_r(&seconds, &mut tm) }.is_null() {
        return None;
    }
    Some(days_from_civil(
        tm.tm_year + 1900,
        (tm.tm_mon + 1) as u32,
        tm.tm_mday as u32,
    ))
}

#[cfg(windows)]
fn local_to_unix_secs(year: i32, month: u32, day: u32, hour: u32, minute: u32) -> Option<i64> {
    use windows::Win32::Foundation::SYSTEMTIME;
    use windows::Win32::System::Time::TzSpecificLocalTimeToSystemTime;

    let local = SYSTEMTIME {
        wYear: year as u16,
        wMonth: month as u16,
        wDayOfWeek: 0,
        wDay: day as u16,
        wHour: hour as u16,
        wMinute: minute as u16,
        wSecond: 0,
        wMilliseconds: 0,
    };
    let mut utc = SYSTEMTIME::default();
    // SAFETY: both SYSTEMTIME values are valid for the duration of the call.
    unsafe { TzSpecificLocalTimeToSystemTime(None, &local, &mut utc).ok()? };
    Some(system_time_to_unix_secs(&utc))
}

#[cfg(windows)]
fn platform_local_day(now_ms: i64) -> Option<i64> {
    use windows::Win32::Foundation::SYSTEMTIME;
    use windows::Win32::System::Time::SystemTimeToTzSpecificLocalTime;

    let utc = unix_secs_to_system_time(now_ms.div_euclid(1000));
    let mut local = SYSTEMTIME::default();
    // SAFETY: both SYSTEMTIME values are valid for the duration of the call.
    unsafe { SystemTimeToTzSpecificLocalTime(None, &utc, &mut local).ok()? };
    Some(days_from_civil(
        local.wYear as i32,
        local.wMonth as u32,
        local.wDay as u32,
    ))
}

#[cfg(windows)]
fn system_time_to_unix_secs(time: &windows::Win32::Foundation::SYSTEMTIME) -> i64 {
    days_from_civil(time.wYear as i32, time.wMonth as u32, time.wDay as u32) * 86_400
        + i64::from(time.wHour) * 3600
        + i64::from(time.wMinute) * 60
        + i64::from(time.wSecond)
}

#[cfg(windows)]
fn unix_secs_to_system_time(seconds: i64) -> windows::Win32::Foundation::SYSTEMTIME {
    let day = seconds.div_euclid(86_400);
    let left = seconds.rem_euclid(86_400);
    let (year, month, date) = civil_from_days(day);
    windows::Win32::Foundation::SYSTEMTIME {
        wYear: year as u16,
        wMonth: month as u16,
        wDayOfWeek: 0,
        wDay: date as u16,
        wHour: (left / 3600) as u16,
        wMinute: ((left % 3600) / 60) as u16,
        wSecond: (left % 60) as u16,
        wMilliseconds: 0,
    }
}

/// Days since 1970-01-01 for a civil date (proleptic Gregorian calendar).
fn days_from_civil(year: i32, month: u32, day: u32) -> i64 {
    let year = i64::from(year) - i64::from(month <= 2);
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let yoe = year - era * 400;
    let shifted_month = i64::from(month) + if month > 2 { -3 } else { 9 };
    let doy = (153 * shifted_month + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Civil date for a day number (days since 1970-01-01).
fn civil_from_days(days: i64) -> (i32, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = mp + if mp < 10 { 3 } else { -9 };
    let year = year + i64::from(month <= 2);
    (year as i32, month as u32, day as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn schedule(start: u16, end: u16, days: u8) -> StatusSchedule {
        StatusSchedule {
            enabled: true,
            start_minute: start,
            end_minute: end,
            days,
            emoji: "🌙".into(),
            text: "Сплю".into(),
            dnd: true,
        }
    }

    fn date(year: i32, month: u32, day: u32) -> i64 {
        days_from_civil(year, month, day)
    }

    /// A UTC-like conversion for tests, independent of the machine's time zone.
    fn utc_ms(day: i64, minute: u16) -> Option<i64> {
        Some(day * DAY_MS + i64::from(minute) * MINUTE_MS)
    }

    fn at(year: i32, month: u32, day: u32, hour: u16, minute: u16) -> i64 {
        utc_ms(date(year, month, day), hour * 60 + minute).unwrap()
    }

    fn plan(schedule: &StatusSchedule, now: i64) -> Plan {
        plan_at(schedule, now, utc_day(now), utc_ms)
    }

    fn active(plan: Plan) -> (i64, i64, i64) {
        match plan {
            Plan::Active {
                slot,
                end,
                remaining_ms,
            } => (slot, end, remaining_ms),
            Plan::Waiting { .. } => panic!("expected an active schedule"),
        }
    }

    fn waiting(plan: Plan) -> i64 {
        match plan {
            Plan::Waiting { start } => start,
            Plan::Active { .. } => panic!("expected a waiting schedule"),
        }
    }

    #[test]
    fn friday_evening_lasts_until_monday_morning() {
        let s = schedule(19 * 60, 10 * 60, 0b0001_1111);
        let friday = at(2027, 1, 1, 20, 0);
        let (slot, end, remaining) = active(plan(&s, friday));
        assert_eq!(slot, at(2027, 1, 1, 19, 0));
        assert_eq!(end, at(2027, 1, 4, 10, 0));
        assert_eq!(remaining / MINUTE_MS, 62 * 60);
        // Saturday is still the Friday period.
        let (_, end, _) = active(plan(&s, at(2027, 1, 2, 9, 0)));
        assert_eq!(end, at(2027, 1, 4, 10, 0));
        // Monday morning before 10:00 is too.
        let (_, end, remaining) = active(plan(&s, at(2027, 1, 4, 9, 0)));
        assert_eq!(end, at(2027, 1, 4, 10, 0));
        assert_eq!(remaining / MINUTE_MS, 60);
        // At 10:00 the period is over; the next one starts in the evening.
        assert_eq!(waiting(plan(&s, at(2027, 1, 4, 10, 0))), at(2027, 1, 4, 19, 0));
    }

    #[test]
    fn before_the_start_waits_for_the_evening() {
        let s = schedule(19 * 60, 10 * 60, 0b0001_1111);
        let now = at(2027, 1, 1, 18, 59);
        assert_eq!(waiting(plan(&s, now)), at(2027, 1, 1, 19, 0));
    }

    #[test]
    fn a_same_day_schedule_ends_the_same_day() {
        let s = schedule(9 * 60, 18 * 60, 0b0001_1111);
        let monday = at(2027, 1, 4, 10, 0);
        let (_, end, remaining) = active(plan(&s, monday));
        assert_eq!(end, at(2027, 1, 4, 18, 0));
        assert_eq!(remaining / (60 * MINUTE_MS), 8);
        assert_eq!(waiting(plan(&s, at(2027, 1, 4, 18, 0))), at(2027, 1, 5, 9, 0));
    }

    #[test]
    fn selected_days_decide_when_the_next_period_starts() {
        let s = schedule(19 * 60, 10 * 60, 0b0010_0101); // Monday, Wednesday, Saturday
        // Monday evening lasts until the next selected day, Wednesday morning.
        let (_, end, _) = active(plan(&s, at(2027, 1, 5, 12, 0)));
        assert_eq!(end, at(2027, 1, 6, 10, 0));
        assert_eq!(waiting(plan(&s, at(2027, 1, 6, 10, 0))), at(2027, 1, 6, 19, 0));
        // Wednesday evening lasts until Saturday morning.
        let (_, end, _) = active(plan(&s, at(2027, 1, 9, 1, 0)));
        assert_eq!(end, at(2027, 1, 9, 10, 0));
        // Saturday's own period starts in the evening and lasts until Monday morning.
        assert_eq!(waiting(plan(&s, at(2027, 1, 9, 10, 0))), at(2027, 1, 9, 19, 0));
        let (_, end, _) = active(plan(&s, at(2027, 1, 10, 12, 0)));
        assert_eq!(end, at(2027, 1, 11, 10, 0));
    }

    #[test]
    fn the_slot_end_skips_unselected_days() {
        let monday = date(2027, 1, 4);
        let friday = date(2027, 1, 1);
        let workdays = 0b0001_1111;
        assert_eq!(slot_end(workdays, friday, 19 * 60, 10 * 60), Some(date(2027, 1, 4)));
        assert_eq!(slot_end(workdays, monday, 19 * 60, 10 * 60), Some(date(2027, 1, 5)));
        assert_eq!(slot_end(workdays, monday, 9 * 60, 18 * 60), Some(monday));
        assert_eq!(slot_end(0, monday, 19 * 60, 10 * 60), None);
    }

    #[test]
    fn weekdays_follow_the_day_number() {
        // 2027-01-04 is Monday; Saturday and Sunday are the next two days.
        assert!(day_selected(0b0000_0010, date(2027, 1, 5)));
        assert!(!day_selected(0b0000_0010, date(2027, 1, 4)));
        assert!(day_selected(0b0100_0001, date(2027, 1, 4)));
        assert!(day_selected(0b0100_0001, date(2027, 1, 10)));
        assert!(!day_selected(0b0100_0001, date(2027, 1, 9)));
    }

    #[test]
    fn civil_dates_round_trip() {
        for (y, m, d) in [(1970, 1, 1), (2000, 2, 29), (2027, 1, 4), (2027, 12, 31), (2028, 3, 1)] {
            let day = days_from_civil(y, m, d);
            assert_eq!(civil_from_days(day), (y, m, d));
        }
        assert_eq!(days_from_civil(1970, 1, 1), 0);
    }

    #[test]
    fn duration_counts_a_fraction_as_a_second() {
        assert_eq!(seconds(1), 1);
        assert_eq!(seconds(1000), 1);
        assert_eq!(seconds(1001), 2);
        assert_eq!(seconds(-5), 1);
    }
}
