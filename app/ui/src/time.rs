//! Message time formatting in the user's time zone, honouring the language and clock format.

use std::cell::Cell;

use js_sys::Date;
use mostik_core::Timestamp;
use wasm_bindgen::JsValue;

use crate::i18n::Lang;

thread_local! {
    static FORMAT: Cell<(Lang, bool)> = const { Cell::new((Lang::Ru, true)) };
}

/// Language and 24-hour format for all functions of the module; called when the preferences change.
pub fn configure(lang: Lang, clock24: bool) {
    FORMAT.with(|f| f.set((lang, clock24)));
}

fn format() -> (Lang, bool) {
    FORMAT.with(Cell::get)
}

const MONTHS_RU: [&str; 12] = [
    "января",
    "февраля",
    "марта",
    "апреля",
    "мая",
    "июня",
    "июля",
    "августа",
    "сентября",
    "октября",
    "ноября",
    "декабря",
];
const WEEKDAYS_RU: [&str; 7] = [
    "воскресенье",
    "понедельник",
    "вторник",
    "среда",
    "четверг",
    "пятница",
    "суббота",
];
const MONTHS_EN: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
const WEEKDAYS_EN: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];

fn date(ts: Timestamp) -> Date {
    Date::new(&JsValue::from_f64(ts as f64 / 1000.0))
}

/// `10:42` or `10:42 AM`.
pub fn hm(ts: Timestamp) -> String {
    let d = date(ts);
    let (h, m) = (d.get_hours(), d.get_minutes());
    if format().1 {
        format!("{h:02}:{m:02}")
    } else {
        let suffix = if h < 12 { "AM" } else { "PM" };
        let h12 = if h % 12 == 0 { 12 } else { h % 12 };
        format!("{h12}:{m:02} {suffix}")
    }
}

/// `10:42:05` or `10:42:05 AM`.
fn hms(ts: Timestamp) -> String {
    let d = date(ts);
    let (h, m, s) = (d.get_hours(), d.get_minutes(), d.get_seconds());
    if format().1 {
        format!("{h:02}:{m:02}:{s:02}")
    } else {
        let suffix = if h < 12 { "AM" } else { "PM" };
        let h12 = if h % 12 == 0 { 12 } else { h % 12 };
        format!("{h12}:{m:02}:{s:02} {suffix}")
    }
}

/// The full date and time for the hover of a message time, as in Slack: "Nov 12th at 01:02:45 PM"
/// ("12 ноября в 13:02:45"), the year only when it is not this one.
pub fn full(ts: Timestamp) -> String {
    let d = date(ts);
    let lang = format().0;
    let year = d.get_full_year();
    let this_year = year == Date::new_0().get_full_year();
    let day = match lang {
        Lang::Ru => format!(
            "{} {}{}",
            d.get_date(),
            MONTHS_RU[d.get_month() as usize],
            if this_year {
                String::new()
            } else {
                format!(" {year} г.")
            }
        ),
        Lang::En => format!(
            "{} {}{}{}",
            &MONTHS_EN[d.get_month() as usize][..3],
            d.get_date(),
            ordinal(d.get_date()),
            if this_year { String::new() } else { format!(", {year}") }
        ),
    };
    crate::i18n::for_lang(lang).day_at(&day, &hms(ts))
}

/// The local midnight starting a date, in microseconds. `month` counts from 0; a day or month
/// past either end rolls over, as in `Date`.
pub fn local_midnight(year: i32, month: i32, day: i32) -> Timestamp {
    let d = Date::new_with_year_month_day(year.max(0) as u32, month, day);
    (d.get_time() * 1000.0).max(0.0) as Timestamp
}

/// The local date of a time: the year, the month from 0 and the day.
pub fn ymd(ts: Timestamp) -> (i32, i32, i32) {
    let d = date(ts);
    (d.get_full_year() as i32, d.get_month() as i32, d.get_date() as i32)
}

/// Today's local date, as [`ymd`].
pub fn today() -> (i32, i32, i32) {
    let d = Date::new_0();
    (d.get_full_year() as i32, d.get_month() as i32, d.get_date() as i32)
}

/// The midnight starting the day `days` days before today.
pub fn days_ago(days: i32) -> Timestamp {
    let (y, m, d) = today();
    local_midnight(y, m, d - days)
}

/// The midnight starting the same day a month ago: the last day of that month when it is shorter
/// (March 31 goes to February 28).
pub fn month_ago() -> Timestamp {
    let (y, m, d) = today();
    local_midnight(y, m - 1, d.min(days_in_month(y, m - 1)))
}

/// The number of days in a month (from 0; one past either end rolls over the year).
pub fn days_in_month(year: i32, month: i32) -> i32 {
    Date::new_with_year_month_day(year.max(0) as u32, month + 1, 0).get_date() as i32
}

/// The weekday of the first of a month: 0 for Sunday.
pub fn first_weekday(year: i32, month: i32) -> u32 {
    Date::new_with_year_month_day(year.max(0) as u32, month, 1).get_day()
}

/// The cells of a month in a calendar of whole weeks: the days, and `None` for the places of the
/// days of the months around it. `first` is the weekday of the 1st (0 for Sunday), `days` the
/// length of the month; the weeks start on Monday unless `from_sunday`.
pub fn month_cells(first: u32, days: i32, from_sunday: bool) -> Vec<Option<i32>> {
    let lead = if from_sunday { first % 7 } else { (first + 6) % 7 };
    let mut cells = vec![None; lead as usize];
    cells.extend((1..=days).map(Some));
    while cells.len() % 7 != 0 {
        cells.push(None);
    }
    cells
}

/// Calendar day key for the feed separators.
pub fn day_key(ts: Timestamp) -> (u32, u32, u32) {
    let d = date(ts);
    (d.get_full_year(), d.get_month(), d.get_date())
}

enum Day {
    Today,
    Yesterday,
    Other,
}

fn which_day(ts: Timestamp) -> Day {
    let now = Date::new_0();
    let today = (now.get_full_year(), now.get_month(), now.get_date());
    let y = Date::new(&JsValue::from_f64(now.get_time() - 86_400_000.0));
    let yesterday = (y.get_full_year(), y.get_month(), y.get_date());
    match day_key(ts) {
        k if k == today => Day::Today,
        k if k == yesterday => Day::Yesterday,
        _ => Day::Other,
    }
}

/// "Today", "Yesterday", "Monday, November 9th" (and the Russian equivalents).
pub fn day_label(ts: Timestamp) -> String {
    let d = date(ts);
    let lang = format().0;
    let tr = crate::i18n::for_lang(lang);
    match which_day(ts) {
        Day::Today => tr.today.to_owned(),
        Day::Yesterday => tr.yesterday.to_owned(),
        Day::Other => match lang {
            Lang::Ru => format!(
                "{}, {} {}",
                WEEKDAYS_RU[d.get_day() as usize],
                d.get_date(),
                MONTHS_RU[d.get_month() as usize]
            ),
            Lang::En => format!(
                "{}, {} {}{}",
                WEEKDAYS_EN[d.get_day() as usize],
                MONTHS_EN[d.get_month() as usize],
                d.get_date(),
                ordinal(d.get_date())
            ),
        },
    }
}

fn ordinal(n: u32) -> &'static str {
    match (n % 10, n % 100) {
        (_, 11..=13) => "th",
        (1, _) => "st",
        (2, _) => "nd",
        (3, _) => "rd",
        _ => "th",
    }
}

/// "today at 23:10", "tomorrow at 04:00": a time ahead, such as when a plugin's grant ends (and
/// the Russian equivalent).
pub fn ahead(ts: Timestamp) -> String {
    // The next day of the calendar, not 24 hours on: a day of a clock change is longer or shorter.
    let t = Date::new_0();
    t.set_date(t.get_date() + 1);
    if day_key(ts) == (t.get_full_year(), t.get_month(), t.get_date()) {
        let tr = crate::i18n::for_lang(format().0);
        return tr.day_at(tr.tomorrow_in_text, &hm(ts));
    }
    relative(ts)
}

/// "today at 10:41" (and the Russian equivalent).
pub fn relative(ts: Timestamp) -> String {
    let tr = crate::i18n::for_lang(format().0);
    let day = match which_day(ts) {
        Day::Today => tr.today_in_text.to_owned(),
        Day::Yesterday => tr.yesterday_in_text.to_owned(),
        Day::Other => day_label(ts),
    };
    tr.day_at(&day, &hm(ts))
}

/// Short date for lists: the time today, "Yesterday", otherwise "Nov 9" (or the Russian short form).
pub fn short_date(ts: Timestamp) -> String {
    let d = date(ts);
    let lang = format().0;
    match which_day(ts) {
        Day::Today => hm(ts),
        Day::Yesterday => crate::i18n::for_lang(lang).yesterday.to_owned(),
        Day::Other => match lang {
            Lang::Ru => format!(
                "{} {}",
                d.get_date(),
                MONTHS_RU[d.get_month() as usize].chars().take(3).collect::<String>()
            ),
            Lang::En => format!("{} {}", &MONTHS_EN[d.get_month() as usize][..3], d.get_date()),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::month_cells;

    #[test]
    fn a_month_fills_whole_weeks_from_its_first_weekday() {
        // November 2026 starts on a Sunday and has 30 days.
        let monday = month_cells(0, 30, false);
        assert_eq!(&monday[..7], &[None, None, None, None, None, None, Some(1)]);
        assert_eq!(monday.len(), 42);
        assert_eq!(monday.iter().flatten().count(), 30);
        let sunday = month_cells(0, 30, true);
        assert_eq!(sunday[0], Some(1));
        assert_eq!(sunday.len(), 35);
        // February 2027 starts on a Monday: four whole weeks.
        assert_eq!(month_cells(1, 28, false).len(), 28);
    }
}
