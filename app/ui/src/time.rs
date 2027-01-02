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
    clock(d.get_hours(), d.get_minutes())
}

/// An hour and minute as [`hm`] writes them.
pub fn clock(h: u32, m: u32) -> String {
    clock_in(h, m, format().1)
}

fn clock_in(h: u32, m: u32, clock24: bool) -> String {
    if clock24 {
        format!("{h:02}:{m:02}")
    } else {
        let suffix = if h < 12 { "AM" } else { "PM" };
        let h12 = if h.is_multiple_of(12) { 12 } else { h % 12 };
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

/// A local date and time, in microseconds. `month` counts from 0; a value past either end rolls
/// over, as in `Date`.
pub fn local_moment(year: i32, month: i32, day: i32, hour: u32, minute: u32) -> Timestamp {
    let d = Date::new_with_year_month_day_hr_min(year.max(0) as u32, month, day, hour as i32, minute as i32);
    (d.get_time() * 1000.0).max(0.0) as Timestamp
}

/// The local hour and minute of a time.
pub fn local_hm(ts: Timestamp) -> (u32, u32) {
    let d = date(ts);
    (d.get_hours(), d.get_minutes())
}

/// The local weekday of a time: 0 for Sunday.
pub fn weekday(ts: Timestamp) -> u32 {
    date(ts).get_day()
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

/// The activity line in a profile or direct chat. Yesterday starts at the preceding local
/// midnight, including across daylight saving changes and New Year.
pub fn last_seen(ts: Timestamp, now: Timestamp) -> String {
    let today @ (y, m, d) = ymd(now);
    let yesterday = ymd(local_midnight(y, m, d - 1));
    let minutes = (now.saturating_sub(ts) / 60_000_000) as u32;
    last_seen_in(format(), today, yesterday, (ymd(ts), local_hm(ts)), minutes)
}

fn last_seen_in(
    (lang, clock24): (Lang, bool),
    today: Ymd,
    yesterday: Ymd,
    (day, (h, min)): End,
    minutes: u32,
) -> String {
    let tr = crate::i18n::for_lang(lang);
    let clock = || clock_in(h, min, clock24);
    if day == today {
        return if minutes < 60 {
            format!("{} {}", tr.last_seen, tr.minutes_ago(minutes))
        } else {
            tr.day_at(tr.last_seen, &clock())
        };
    }
    let when = if day == yesterday {
        tr.day_at(tr.yesterday_in_text, &clock())
    } else {
        let (year, month, day) = day;
        let date = match lang {
            Lang::Ru if year == today.0 => format!("{day:02}.{:02}", month + 1),
            Lang::Ru => format!("{day:02}.{:02}.{year}", month + 1),
            Lang::En => short_day(lang, (year, month, day), today.0),
        };
        if year == today.0 {
            tr.day_at(&date, &clock())
        } else {
            date
        }
    };
    format!("{} {when}", tr.last_seen)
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

/// Months in a date at the end of a status: "24 дек.", as `Intl` shortens them in Russian.
const MONTHS_RU_SHORT: [&str; 12] = [
    "янв.",
    "февр.",
    "мар.",
    "апр.",
    "мая",
    "июн.",
    "июл.",
    "авг.",
    "сент.",
    "окт.",
    "нояб.",
    "дек.",
];

/// "24 дек." or "Dec 24", with the year when it is not `this_year`: "2 янв. 2027", "Jan 2, 2027".
fn short_day(lang: Lang, (y, m, d): (i32, i32, i32), this_year: i32) -> String {
    let year = (y != this_year).then_some(y);
    match (lang, year) {
        (Lang::Ru, None) => format!("{d} {}", MONTHS_RU_SHORT[m as usize]),
        (Lang::Ru, Some(y)) => format!("{d} {} {y}", MONTHS_RU_SHORT[m as usize]),
        (Lang::En, None) => format!("{} {d}", &MONTHS_EN[m as usize][..3]),
        (Lang::En, Some(y)) => format!("{} {d}, {y}", &MONTHS_EN[m as usize][..3]),
    }
}

/// When a status that clears at `until` ends, as its text says it after [`with_until`]: "до 15:30",
/// "до конца дня", "до 24 дек. 15:30", "по 23 дек." (and the English equivalents). Another day is
/// a date, not "tomorrow": the text stays as it is after midnight. To the nearest minute: Telemost
/// counts the time from its own clock.
pub fn status_until(until: Timestamp) -> String {
    let (lang, clock24) = format();
    let (day, last) = status_end(until);
    status_until_in(lang, clock24, today(), day, last)
}

/// A date: year, month from 0, day of the month.
type Ymd = (i32, i32, i32);

/// The day, hour and minute a status ends.
type End = (Ymd, (u32, u32));

/// The day, hour and minute a status that clears at `until` ends, to the nearest minute, and the day
/// of the minute before it.
fn status_end(until: Timestamp) -> (End, Ymd) {
    const MINUTE: Timestamp = 60_000_000;
    let end = (until + MINUTE / 2) / MINUTE * MINUTE;
    ((ymd(end), local_hm(end)), ymd(end.saturating_sub(MINUTE)))
}

/// [`status_until`] as Mostik anywhere may have said it, in either language and clock, on today or
/// any day before ([`status_until_forms`]).
pub fn status_until_any(until: Timestamp) -> Vec<String> {
    let (day, last) = status_end(until);
    status_until_forms(day, last, today())
}

/// [`status_until_in`] for the end `day`, `last` the day of the minute before it, in either language
/// and clock, as said on `today` or any day before it: on its own day or the day before a midnight
/// ("до 09:00", "до конца дня"), on another day of its year ("до 21 дек. 09:00", "по 23 дек.") or of
/// the year before (with the year). Not what only a day still to come would say: "до конца дня" for
/// tomorrow's end is the user's.
pub fn status_until_forms(day: End, last: Ymd, today: Ymd) -> Vec<String> {
    // A day of each kind up to today: today, the end's day, the last day, others of this year and
    // one of the year before.
    let year = today.0;
    let said_on = [
        today,
        day.0,
        last,
        (year, 0, 1),
        (year, 0, 2),
        (year, 0, 3),
        (year - 1, 0, 1),
    ];
    let mut forms = vec![];
    for on in said_on.into_iter().filter(|&on| on <= today) {
        for (lang, clock24) in [(Lang::Ru, true), (Lang::Ru, false), (Lang::En, true), (Lang::En, false)] {
            let words = status_until_in(lang, clock24, on, day, last);
            if !forms.contains(&words) {
                forms.push(words);
            }
        }
    }
    forms
}

/// [`status_until`] for the end on a day at an hour and minute, `last` the day of the minute before
/// it, seen on `today`.
fn status_until_in(
    lang: Lang,
    clock24: bool,
    today: (i32, i32, i32),
    (day, (h, m)): ((i32, i32, i32), (u32, u32)),
    last: (i32, i32, i32),
) -> String {
    let tr = crate::i18n::for_lang(lang);
    // A midnight ends the day before it.
    if (h, m) == (0, 0) {
        return if last == today {
            tr.until_end_of_day.to_owned()
        } else {
            format!("{}{}", tr.through_prefix, short_day(lang, last, today.0))
        };
    }
    let at = clock_in(h, m, clock24);
    let when = if day == today {
        at
    } else {
        format!("{} {at}", short_day(lang, day, today.0))
    };
    format!("{}{when}", tr.until_prefix)
}

/// The text of a status as Telemost shows it to others: `body`, then when it clears, `(until 15:30)`,
/// if it does. The body is never cut: when the whole would be longer than `max` UTF-16 units (as
/// the field's `maxlength` counts), it goes without the end.
pub fn with_until(body: &str, until: Option<&str>, max: usize) -> String {
    let Some(words) = until else {
        return body.to_owned();
    };
    // A body that already ends so, as written by the user or by Mostik elsewhere, keeps one end.
    let end = format!("({words})");
    let trimmed = body.trim_end();
    if trimmed == end || trimmed.ends_with(&format!(" {end}")) {
        return body.to_owned();
    }
    let text = match body.trim_end() {
        "" => format!("({words})"),
        body => format!("{body} ({words})"),
    };
    if text.encode_utf16().count() <= max {
        text
    } else {
        body.to_owned()
    }
}

/// The end of `text` saying when a status clears, as [`with_until`] puts it in either language and
/// clock, with the space before it: " (до 15:30)", " (until Dec 24 3:30 PM)"; `None` for any other.
pub fn told_until(text: &str) -> Option<&str> {
    let text = text.trim_end();
    let open = text.strip_suffix(')')?.rfind('(')?;
    let words = &text[open + 1..text.len() - 1];
    let start = if text[..open].ends_with(' ') { open - 1 } else { open };
    until_words(words).then(|| &text[start..])
}

fn until_words(words: &str) -> bool {
    let day_then_clock = |rest: &str, day: fn(&str) -> bool| {
        is_clock(rest)
            || rest
                .match_indices(' ')
                .any(|(i, _)| day(&rest[..i]) && is_clock(&rest[i + 1..]))
    };
    match words {
        "до конца дня" | "until end of day" => true,
        _ => {
            if let Some(day) = words.strip_prefix("по ") {
                ru_day(day)
            } else if let Some(day) = words.strip_prefix("through ") {
                en_day(day)
            } else if let Some(rest) = words.strip_prefix("до ") {
                day_then_clock(rest, ru_day)
            } else if let Some(rest) = words.strip_prefix("until ") {
                day_then_clock(rest, en_day)
            } else {
                false
            }
        }
    }
}

/// A number of `len` digits at most, with no leading zero.
fn plain_number(s: &str, len: usize) -> Option<u32> {
    (!s.is_empty() && s.len() <= len && !s.starts_with('0') && s.bytes().all(|b| b.is_ascii_digit()))
        .then(|| s.parse().ok())
        .flatten()
}

/// "15:30" or "3:30 PM", as [`clock_in`] writes it.
fn is_clock(s: &str) -> bool {
    let (t, twelve) = match s.strip_suffix(" AM").or_else(|| s.strip_suffix(" PM")) {
        Some(t) => (t, true),
        None => (s, false),
    };
    let Some((h, m)) = t.split_once(':') else {
        return false;
    };
    let two = |x: &str| {
        (x.len() == 2 && x.bytes().all(|b| b.is_ascii_digit()))
            .then(|| x.parse::<u32>().ok())
            .flatten()
    };
    let minutes = two(m).is_some_and(|m| m < 60);
    let hours = if twelve {
        plain_number(h, 2).is_some_and(|h| (1..=12).contains(&h))
    } else {
        two(h).is_some_and(|h| h < 24)
    };
    minutes && hours
}

/// "24 дек." or "2 янв. 2027", as [`short_day`] writes it.
fn ru_day(s: &str) -> bool {
    let parts: Vec<&str> = s.split(' ').collect();
    let (day, month, year) = match parts[..] {
        [d, m] => (d, m, None),
        [d, m, y] => (d, m, Some(y)),
        _ => return false,
    };
    plain_number(day, 2).is_some_and(|d| (1..=31).contains(&d))
        && MONTHS_RU_SHORT.contains(&month)
        && year.is_none_or(|y| plain_number(y, 4).is_some_and(|y| y >= 1000))
}

/// "Dec 24" or "Jan 2, 2027", as [`short_day`] writes it.
fn en_day(s: &str) -> bool {
    let (s, year) = match s.split_once(", ") {
        Some((s, y)) => (s, Some(y)),
        None => (s, None),
    };
    let Some((month, day)) = s.split_once(' ') else {
        return false;
    };
    MONTHS_EN.iter().any(|m| &m[..3] == month)
        && plain_number(day, 2).is_some_and(|d| (1..=31).contains(&d))
        && year.is_none_or(|y| plain_number(y, 4).is_some_and(|y| y >= 1000))
}

/// When a scheduled message goes: "today at 18:30", "tomorrow at 09:00", otherwise "Dec 21st at
/// 09:00" ("21 декабря в 09:00"), the year only when it is not this one.
pub fn when_ahead(ts: Timestamp) -> String {
    let tr = crate::i18n::for_lang(format().0);
    let t = Date::new_0();
    let today = (t.get_full_year(), t.get_month(), t.get_date());
    t.set_date(t.get_date() + 1);
    let day = match day_key(ts) {
        k if k == today => tr.today_in_text.to_owned(),
        k if k == (t.get_full_year(), t.get_month(), t.get_date()) => tr.tomorrow_in_text.to_owned(),
        _ => {
            let d = date(ts);
            let year = d.get_full_year();
            let this_year = year == Date::new_0().get_full_year();
            match format().0 {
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
            }
        }
    };
    tr.day_at(&day, &hm(ts))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn last_seen_switches_from_whole_minutes_to_local_time_at_one_hour() {
        let today = (2027, 1, 16);
        let ago = |lang, minutes| last_seen_in((lang, true), today, (2027, 1, 15), (today, (9, 5)), minutes);
        for (minutes, expected) in [
            (0, "меньше минуты назад"),
            (1, "1 минуту назад"),
            (2, "2 минуты назад"),
            (8, "8 минут назад"),
            (11, "11 минут назад"),
            (21, "21 минуту назад"),
            (59, "59 минут назад"),
            (60, "в 09:05"),
            (119, "в 09:05"),
            (660, "в 09:05"),
        ] {
            assert_eq!(ago(Lang::Ru, minutes), format!("был(а) {expected}"));
        }
        assert_eq!(ago(Lang::En, 1), "Last seen 1 minute ago");
        assert_eq!(ago(Lang::En, 8), "Last seen 8 minutes ago");
        assert_eq!(ago(Lang::En, 60), "Last seen at 09:05");
        assert_eq!(
            last_seen_in((Lang::En, false), today, (2027, 1, 15), (today, (14, 30)), 120),
            "Last seen at 2:30 PM"
        );
    }

    #[test]
    fn last_seen_prefers_yesterday_even_across_a_year_boundary() {
        let seen = |lang, day| last_seen_in((lang, true), (2027, 2, 1), (2027, 1, 28), (day, (14, 30)), 1200);
        assert_eq!(seen(Lang::Ru, (2027, 1, 28)), "был(а) вчера в 14:30");
        assert_eq!(seen(Lang::Ru, (2027, 1, 5)), "был(а) 05.02 в 14:30");
        assert_eq!(seen(Lang::En, (2027, 1, 15)), "Last seen Feb 15 at 14:30");
        assert_eq!(seen(Lang::Ru, (2025, 1, 15)), "был(а) 15.02.2025");
        assert_eq!(seen(Lang::En, (2025, 1, 15)), "Last seen Feb 15, 2025");
        let dec = (2026, 11, 31);
        let jan = (2027, 0, 1);
        assert_eq!(
            last_seen_in((Lang::Ru, true), jan, dec, (dec, (23, 58)), 3),
            "был(а) вчера в 23:58"
        );
        assert_eq!(
            last_seen_in((Lang::En, false), jan, dec, (dec, (14, 30)), 1200),
            "Last seen yesterday at 2:30 PM"
        );
    }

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

#[cfg(test)]
mod status_until_tests {
    use super::*;

    /// The ends [`status_until_in`] writes, in either language and clock, are told apart from the
    /// user's own brackets.
    #[test]
    fn an_end_mostik_wrote_is_known_by_its_form() {
        for words in [
            "до 15:30",
            "до 3:30 PM",
            "до 12:05 AM",
            "до конца дня",
            "по 23 дек.",
            "по 2 мая 2027",
            "до 24 дек. 15:30",
            "до 2 янв. 2027 9:15 AM",
            "until 15:30",
            "until end of day",
            "through Dec 23",
            "until Jan 2, 2027 3:30 PM",
        ] {
            let text = format!("Обед ({words})");
            assert_eq!(told_until(&text), Some(&text[text.find(" (").unwrap()..]), "{words}");
        }
        for text in [
            "Обед",
            "Обед (до 15:30) тут",
            "Обед (до 25:30)",
            "Обед (до 3:30)",
            "Обед (до 15:3)",
            "Обед (до 03:30 PM)",
            "Обед (до 13:30 PM)",
            "Обед (до вечера)",
            "Обед (по 32 дек.)",
            "Обед (по 23 декабря)",
            "Обед (до 24 дек.15:30)",
            "Обед (through Dec 23, 27)",
            "Обед (до 15:30 и дольше)",
        ] {
            assert_eq!(told_until(text), None, "{text}");
        }
    }

    /// A body that already ends with the same end keeps one.
    #[test]
    fn the_same_end_is_not_added_twice() {
        assert_eq!(with_until("Обед (до 15:30)", Some("до 15:30"), 100), "Обед (до 15:30)");
        assert_eq!(with_until("(до 15:30)", Some("до 15:30"), 100), "(до 15:30)");
        assert_eq!(
            with_until("Обед(до 15:30)", Some("до 15:30"), 100),
            "Обед(до 15:30) (до 15:30)"
        );
        assert_eq!(
            with_until("Обед (до 15:30)", Some("до 17:00"), 100),
            "Обед (до 15:30) (до 17:00)"
        );
    }

    const TODAY: (i32, i32, i32) = (2026, 11, 19);

    fn until(lang: Lang, clock24: bool, day: (i32, i32, i32), at: (u32, u32), last: (i32, i32, i32)) -> String {
        status_until_in(lang, clock24, TODAY, (day, at), last)
    }

    #[test]
    fn the_end_of_a_status_says_the_date_when_it_is_not_today() {
        assert_eq!(until(Lang::Ru, true, TODAY, (15, 30), TODAY), "до 15:30");
        assert_eq!(until(Lang::En, false, TODAY, (15, 30), TODAY), "until 3:30 PM");
        assert_eq!(until(Lang::Ru, true, (2026, 11, 20), (0, 0), TODAY), "до конца дня");
        assert_eq!(until(Lang::En, true, (2026, 11, 20), (0, 0), TODAY), "until end of day");
        assert_eq!(
            until(Lang::Ru, true, (2026, 11, 20), (9, 0), (2026, 11, 20)),
            "до 20 дек. 09:00"
        );
        assert_eq!(
            until(Lang::En, false, (2026, 11, 20), (9, 0), (2026, 11, 20)),
            "until Dec 20 9:00 AM"
        );
        assert_eq!(
            until(Lang::Ru, true, (2026, 11, 24), (15, 30), (2026, 11, 24)),
            "до 24 дек. 15:30"
        );
        assert_eq!(
            until(Lang::En, true, (2026, 11, 24), (15, 30), (2026, 11, 24)),
            "until Dec 24 15:30"
        );
        assert_eq!(
            until(Lang::Ru, true, (2026, 11, 24), (0, 0), (2026, 11, 23)),
            "по 23 дек."
        );
        assert_eq!(
            until(Lang::En, true, (2027, 0, 1), (0, 0), (2026, 11, 31)),
            "through Dec 31"
        );
        assert_eq!(
            until(Lang::Ru, true, (2027, 0, 2), (13, 15), (2027, 0, 2)),
            "до 2 янв. 2027 13:15"
        );
        assert_eq!(
            until(Lang::En, true, (2027, 0, 2), (13, 15), (2027, 0, 2)),
            "until Jan 2, 2027 13:15"
        );
        assert_eq!(
            until(Lang::Ru, true, (2027, 4, 2), (0, 0), (2027, 4, 1)),
            "по 1 мая 2027"
        );
        assert_eq!(
            until(Lang::En, true, (2027, 4, 2), (0, 0), (2027, 4, 1)),
            "through May 1, 2027"
        );
    }

    #[test]
    fn twelve_hours_go_from_12_am() {
        assert_eq!(clock_in(0, 5, false), "12:05 AM");
        assert_eq!(clock_in(12, 45, false), "12:45 PM");
        assert_eq!(clock_in(23, 59, false), "11:59 PM");
        assert_eq!(clock_in(9, 0, true), "09:00");
    }

    #[test]
    fn a_status_too_long_for_its_end_goes_whole_without_it() {
        // " (до 15:30)" takes 11 units: 89 letters fit with it, 90 do not.
        let fits = "ё".repeat(89);
        assert_eq!(with_until(&fits, Some("до 15:30"), 100), format!("{fits} (до 15:30)"));
        assert_eq!(with_until(&"ё".repeat(90), Some("до 15:30"), 100), "ё".repeat(90));
        let body = "ё".repeat(100);
        assert_eq!(with_until(&body, Some("до 15:30"), 100), body);
        // UTF-16 units, as `maxlength` counts them: an emoji takes two.
        let emoji = "😀".repeat(45);
        assert_eq!(with_until(&emoji, Some("до 15:30"), 100), emoji);
        assert_eq!(
            with_until(&"😀".repeat(44), Some("до 15:30"), 100),
            format!("{} (до 15:30)", "😀".repeat(44))
        );
        assert_eq!(with_until(&"x".repeat(150), None, 100), "x".repeat(150));
    }
}
