//! The user and other people: the avatar menu in the rail, the status dialog and the profile pane.

use leptos::prelude::*;
use leptos::task::spawn_local;
use mostik_core::*;

use crate::i18n::tr;
use crate::icons::{I, Icon};
use crate::modal::Modal;
use crate::{bridge, ops, time};

use super::avatar::{Avatar, availability_label, presence_class, status_icon, status_text};
use super::org::org_name;
use super::state::ctx;

/// Avatar menu in the rail, as in Slack: name and status, "Update your status", away / active,
/// pausing notifications for a while, profile, preferences, sign out.
#[component]
pub(super) fn MeMenu() -> impl IntoView {
    let c = ctx();
    let me = Memo::new(move |_| c.snap.with(|s| s.user(&s.me).cloned()));
    let pause_open = RwSignal::new(false);
    let close = move || c.me_menu.set(false);
    let set = move |availability: Availability, duration: Option<u64>| {
        close();
        ops::set_status(c, ops::StatusChange::Availability(availability, duration));
    };
    // Paused here or on another device; an ended pause is cleared every second.
    let paused = Memo::new(move |_| c.snap.with(|s| s.paused));
    // Counted at the click: the submenu may stay open for a while.
    let pauses = move || {
        [
            ((|| 30 * 60) as fn() -> u64, tr().pause_30m),
            (|| 60 * 60, tr().pause_1h),
            (|| 2 * 60 * 60, tr().pause_2h),
            (|| seconds_until_tomorrow_morning(ops::now_mcs()), tr().pause_tomorrow),
        ]
    };
    view! {
        <div class="me-menu" on:mouseleave=move |_| close()>
            {move || me.get().map(|u| {
                let line = match (paused.get().and_then(|p| p.until), u.status.clone()) {
                    (Some(until), _) => format!("{} {}", tr().paused_until, time::hm(until)),
                    (_, Some(st)) if st.in_meeting => status_text(&st),
                    (_, Some(st)) => format!("{} {}", st.emoji, st.text).trim().to_owned(),
                    _ => availability_label(&u).to_owned(),
                };
                view! {
                    <div class="me-head">
                        <Avatar user=u.clone() size=36/>
                        <div>
                            <div class="me-name truncate" title=u.display_name.clone()>{u.display_name.clone()}</div>
                            <div class="me-status"><span class=presence_class(&u)></span>
                                <span class="truncate" title=line>{line.clone()}</span>
                            </div>
                        </div>
                    </div>
                }
            })}
            <button class="me-status-btn" on:click=move |_| { close(); c.status_dialog.set(true); }>
                <Icon icon=I::Smile size=16/><span>{tr().update_status}</span>
            </button>
            <div class="me-sep"></div>
            {move || {
                let away = me.get().is_some_and(|u| u.availability == Availability::Away);
                let dnd = paused.get().is_some() || me.get().is_some_and(|u| u.availability == Availability::DoNotDisturb);
                view! {
                    <button on:click=move |_| set(if away { Availability::Default } else { Availability::Away }, None)>
                        {if away { tr().set_active } else { tr().set_away }}
                    </button>
                    {if dnd {
                        view! { <button on:click=move |_| set(Availability::Default, None)>{tr().resume_notifications}</button> }.into_any()
                    } else {
                        view! {
                            <div class="me-sub" on:mouseenter=move |_| pause_open.set(true) on:mouseleave=move |_| pause_open.set(false)>
                                <button class="me-sub-btn" on:click=move |_| pause_open.set(true)>
                                    <span>{tr().pause_for}</span><Icon icon=I::ChevronRight size=14/>
                                </button>
                                <Show when=move || pause_open.get()>
                                    <div class="me-submenu" node_ref=super::menus::fitted_submenu()>
                                        {pauses().into_iter().map(|(secs, label)| view! {
                                            <button on:click=move |_| set(Availability::DoNotDisturb, Some(secs()))>{label}</button>
                                        }).collect_view()}
                                    </div>
                                </Show>
                            </div>
                        }.into_any()
                    }}
                }
            }}
            <div class="me-sep"></div>
            <button on:click=move |_| {
                close();
                let me = c.snap.with_untracked(|s| s.me.clone());
                ops::open_profile(c, me);
            }>{tr().profile}</button>
            <button on:click=move |_| { close(); c.prefs.set(true); }>{tr().preferences}</button>
            <button on:click=move |_| { close(); c.bug_report.set(true); }>{tr().report_bug}</button>
            {c.live.then(|| view! {
                <div class="me-sep"></div>
                <button on:click=move |_| {
                    close();
                    ops::sign_out(c);
                }>{move || tr().sign_out_of(&org_name(c))}</button>
            })}
        </div>
    }
}

/// From `now` until 9:00 the next day: "Until tomorrow" in the notification pause, as in Slack.
fn seconds_until_tomorrow_morning(now: Timestamp) -> u64 {
    let (y, m, d) = time::ymd(now);
    seconds_to(time::local_moment(y, m, d + 1, 9, 0), now).max(1)
}

/// When a status clears, as the status dialog offers it. Kept by name for "Recent": the list of
/// choices may change, and "Today" is a time that moves.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum ClearAfter {
    Min30,
    Hour1,
    Hours4,
    Today,
    Week,
    /// A date and time the user chose under the list.
    Date,
    /// Also what a choice this Mostik does not know reads as.
    #[serde(other)]
    Never,
}

impl ClearAfter {
    /// The choices in the order the dialog lists them.
    const ALL: [Self; 7] = [
        Self::Never,
        Self::Min30,
        Self::Hour1,
        Self::Hours4,
        Self::Today,
        Self::Week,
        Self::Date,
    ];

    /// In how many seconds the status clears from `now`; 0 never, and for a date the dialog's own.
    fn seconds(self, now: Timestamp) -> u64 {
        match self {
            Self::Never | Self::Date => 0,
            Self::Min30 => 30 * 60,
            Self::Hour1 => 60 * 60,
            Self::Hours4 => 4 * 60 * 60,
            Self::Today => seconds_until_midnight(now),
            Self::Week => {
                let (y, m, d) = time::ymd(now);
                seconds_to(
                    time::local_midnight(y, m, d + days_to_week_end(time::weekday(now))),
                    now,
                )
            }
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Never => tr().clear_never,
            Self::Min30 => tr().clear_30m,
            Self::Hour1 => tr().clear_1h,
            Self::Hours4 => tr().clear_4h,
            Self::Today => tr().clear_today,
            Self::Week => tr().clear_week,
            Self::Date => tr().clear_pick,
        }
    }

    /// Next to a status in "Recent" and the suggestions: the date is still to choose.
    fn short_label(self) -> &'static str {
        match self {
            Self::Date => tr().clear_pick_short,
            _ => self.label(),
        }
    }
}

/// How the suggestions clear, as in Slack: "In a meeting" in an hour, "Commuting" in 30 minutes,
/// "Out sick" and "Working remotely" today; "Vacationing" asks for a date.
const PRESET_CLEARS: [ClearAfter; 5] = [
    ClearAfter::Hour1,
    ClearAfter::Min30,
    ClearAfter::Today,
    ClearAfter::Date,
    ClearAfter::Today,
];

/// Days from a day of the week (0 for Sunday) to the midnight that ends "This week", as in Slack:
/// the end of Friday, and at the weekend the end of Sunday.
fn days_to_week_end(weekday: u32) -> i32 {
    match weekday {
        0 => 1,
        6 => 2,
        d => 6 - d as i32,
    }
}

/// Whole seconds from `now` to `until`, a fraction counted as one: the status must not end early.
fn seconds_to(until: Timestamp, now: Timestamp) -> u64 {
    until.saturating_sub(now).div_ceil(1_000_000)
}

/// "Clear after" in [`StatusDialog`]: one of the list, or a moment as it is, the deadline of the
/// current status or of one from "Recent".
#[derive(Clone, Copy, Debug, PartialEq)]
enum Clearing {
    After(ClearAfter),
    At(Timestamp),
}

/// The day and time "Choose date and time…" starts with: today, the first half hour at least 30
/// minutes from now. A time a clock change skips, or one that comes sooner than that because of
/// the change, gives way to the next.
fn default_pick() -> ((i32, i32, i32), u32) {
    let now = js_sys::Date::new_0();
    let earliest = ops::now_mcs() + 30 * 60 * 1_000_000;
    let mut minutes = first_half_hour(now.get_hours(), now.get_minutes(), now.get_seconds());
    let (y, m, d) = time::today();
    let at = |minutes: u32| {
        let day = time::ymd(time::local_midnight(y, m, d + (minutes / (24 * 60)) as i32));
        (day, minutes % (24 * 60))
    };
    // A clock change moves an hour at most.
    for _ in 0..6 {
        let (day, mins) = at(minutes);
        if local_pick(day, mins).is_some_and(|t| t >= earliest) {
            break;
        }
        minutes += 30;
    }
    at(minutes)
}

/// The moment of a day and a time in minutes from its start; `None` for a time a clock change
/// skips, which `Date` would move on.
fn local_pick((y, m, d): (i32, i32, i32), minutes: u32) -> Option<Timestamp> {
    let (h, min) = (minutes / 60, minutes % 60);
    let t = time::local_moment(y, m, d, h, min);
    (time::ymd(t) == (y, m, d) && time::local_hm(t) == (h, min)).then_some(t)
}

/// The first half hour at least 30 minutes after `h:m:s`, in minutes from the start of the day;
/// those of the next day go on from 24 hours.
fn first_half_hour(h: u32, m: u32, s: u32) -> u32 {
    (h * 60 + m + 30 + u32::from(s > 0)).div_ceil(30) * 30
}

/// "Until 15:30" in the list for a moment as it is.
fn until_label(at: Timestamp) -> String {
    let words = time::status_until(at);
    let mut chars = words.chars();
    chars
        .next()
        .map(|f| f.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

/// A status the user set, for "Recent" in [`StatusDialog`], as in Slack, with when it was to clear:
/// for a date, the moment, so a Mostik that knows only the name still reads the list.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
struct RecentStatus {
    emoji: String,
    text: String,
    clear: ClearAfter,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    until: Option<Timestamp>,
}

const RECENT_KEY: &str = "mostik.status.recent";
/// How many statuses "Recent" keeps.
const RECENT_KEPT: usize = 5;

/// The statuses set before, the latest first; an empty one or more than [`RECENT_KEPT`] from a
/// damaged store are left out.
fn recent_statuses() -> Vec<RecentStatus> {
    let mut list: Vec<RecentStatus> = crate::storage::load(RECENT_KEY).unwrap_or_default();
    list.retain(|s| !s.emoji.trim().is_empty() || !s.text.trim().is_empty());
    list.truncate(RECENT_KEPT);
    list
}

/// The status of `emoji` and `text` leaves "Recent": the user takes it out with the × of its row, as
/// in Slack. Only the list here: Telemost keeps no such list.
fn forget_status(list: &mut Vec<RecentStatus>, emoji: &str, text: &str) {
    list.retain(|s| (s.emoji.as_str(), s.text.as_str()) != (emoji, text));
}

/// The emoji and text of a status taken out of "Recent", and the number of that taking out.
type Forgotten = (String, String, u64);

thread_local! {
    /// The statuses taken out of "Recent", after the number of the last taking out: a save that
    /// began before one and is told done after it does not bring the status back.
    static FORGOTTEN: std::cell::RefCell<(u64, Vec<Forgotten>)> = Default::default();
}

/// The number of the last taking out of "Recent", for [`forgotten_since`].
fn forget_count() -> u64 {
    FORGOTTEN.with_borrow(|f| f.0)
}

/// Notes that the status of `emoji` and `text` was taken out of "Recent" now.
fn note_forgotten(emoji: &str, text: &str) {
    FORGOTTEN.with_borrow_mut(|(count, list)| {
        *count += 1;
        list.retain(|(e, t, _)| (e.as_str(), t.as_str()) != (emoji, text));
        list.push((emoji.to_owned(), text.to_owned(), *count));
    });
}

/// Whether `status` was taken out of "Recent" after taking out number `since`.
fn forgotten_since(status: &RecentStatus, since: u64) -> bool {
    FORGOTTEN.with_borrow(|(_, list)| {
        list.iter()
            .any(|(e, t, at)| *at > since && (e, t) == (&status.emoji, &status.text))
    })
}

/// `status` goes first in "Recent", once, and the oldest beyond [`RECENT_KEPT`] go.
fn remember_status(list: &mut Vec<RecentStatus>, status: RecentStatus) {
    list.retain(|s| (&s.emoji, &s.text) != (&status.emoji, &status.text));
    list.insert(0, status);
    list.truncate(RECENT_KEPT);
}

/// When a status clears with `when` saved at `now`: at `moment` for a date or a deadline kept as it
/// is, `relative` seconds on for the rest of the list, `None` only with "Don't clear". A moment, not
/// seconds: a deadline saved again as it is stays the same to the microsecond, and so does its end in
/// the text. A deadline that has come, or a date with no such time (`moment` is `None`), is an error,
/// not a status that never clears.
fn clearing_deadline(
    when: Clearing,
    moment: Option<Timestamp>,
    now: Timestamp,
    relative: impl FnOnce(ClearAfter) -> u64,
) -> Result<Option<Timestamp>, ()> {
    match when {
        Clearing::After(ClearAfter::Never) => Ok(None),
        Clearing::At(_) | Clearing::After(ClearAfter::Date) => match moment {
            Some(t) if t > now => Ok(Some(t)),
            _ => Err(()),
        },
        Clearing::After(after) => match relative(after) {
            0 => Err(()),
            seconds => Ok(Some(now + seconds * 1_000_000)),
        },
    }
}

/// Whether the status text does not fit the status field, counted as Telemost counts it, in UTF-16
/// units; a text from a suggestion or "Recent" too, which no input field has cut.
fn too_long(text: &str) -> bool {
    text.trim().encode_utf16().count() > ops::STATUS_MAX_CHARS
}

/// Why a status cannot be saved, with the `deadline` it clears at ([`clearing_deadline`]): too long, or a
/// deadline that has come or a time there is not (`no_such_time`). Also during a pause, with the
/// list locked: the status would go with no deadline at all. Taking it off needs none.
fn save_blocked(
    empty: bool,
    too_long: bool,
    deadline: Result<Option<Timestamp>, ()>,
    no_such_time: bool,
) -> Option<&'static str> {
    if empty {
        None
    } else if too_long {
        Some(tr().status_too_long)
    } else if deadline.is_ok() {
        None
    } else if no_such_time {
        Some(tr().clear_no_such_time)
    } else {
        Some(tr().clear_in_past)
    }
}

/// `entry` goes into "Recent", with how it clears there if it `keeps` it ([`keeps_recent_choice`]).
fn save_recent(mut entry: RecentStatus, keeps: bool) {
    let mut list = recent_statuses();
    if keeps {
        keep_known_clearing(&list, &mut entry);
    }
    remember_status(&mut list, entry);
    crate::storage::save(RECENT_KEY, &list);
}

/// The deadline of a suggestion or "Recent" that clears `when`, at `ahead` if a date still to come:
/// `None` for a date to choose.
fn own_clearing(when: ClearAfter, ahead: Option<Timestamp>) -> Option<Clearing> {
    match (when, ahead) {
        (_, Some(u)) => Some(Clearing::At(u)),
        (ClearAfter::Date, None) => None,
        (when, None) => Some(Clearing::After(when)),
    }
}

/// Whether a suggestion or "Recent" waits for the pause to end: one whose date is to be chosen
/// ([`own_clearing`]), while the date and time cannot be.
fn waits_for_pause(paused: bool, when: ClearAfter, ahead: Option<Timestamp>) -> bool {
    paused && own_clearing(when, ahead).is_none()
}

/// What the dialog does once Telemost has answered for the status it saved: once applied, "Recent"
/// gets `entry` ([`save_recent`]) and the dialog closes; one a later change took the place of stays
/// with what the user wrote; one refused stays with why.
#[derive(Debug, PartialEq)]
enum Saved {
    Close,
    Stay,
    Refused(String),
}

fn saved(result: Result<bool, String>, entry: Option<RecentStatus>, keeps: bool) -> Saved {
    match result {
        Ok(true) => {
            if let Some(entry) = entry {
                save_recent(entry, keeps);
            }
            Saved::Close
        }
        Ok(false) => Saved::Stay,
        Err(why) => Saved::Refused(why),
    }
}

/// The end saying when the status clears that its text came with from Telemost, with no record of
/// it here ([`time::told_until`]), as Mostik anywhere writes it for the status's own deadline: it
/// goes, and the status saved gets one of its own ([`without_told_end`]). Any other end, one for
/// another time included, may be the user's and stays. Only while the text is that one edited: one
/// from "Recent" or a suggestion, a cleared field, a text typed over whole or one that no longer
/// ends so is the user's own.
#[derive(Clone, Debug, Default, PartialEq)]
struct ToldEnd(Option<String>);

impl ToldEnd {
    /// For `text` as Telemost has it (`as_told`), whose own deadline Mostik would tell as any of
    /// `own` ([`time::status_until_any`]).
    fn of(text: &str, as_told: bool, own: &[String]) -> Self {
        let told = time::told_until(text).filter(|end| {
            // Mostik puts the end after a space, unless the text is only the end.
            let spaced = end.starts_with(' ') || end.len() == text.trim_end().len();
            spaced && own.iter().any(|words| end.trim_start() == format!("({words})"))
        });
        Self(told.filter(|_| as_told).map(str::to_owned))
    }

    fn end(&self) -> Option<&str> {
        self.0.as_deref()
    }

    /// The text is now `text`, edited.
    fn typed(&mut self, text: &str) {
        if self
            .0
            .as_ref()
            .is_some_and(|end| !text.trim_end().ends_with(end.trim_start()))
        {
            self.0 = None;
        }
    }

    /// Another text took its place.
    fn replaced(&mut self) {
        self.0 = None;
    }
}

thread_local! {
    /// The status dialogs opened, the last one the one shown.
    static DIALOGS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// A status dialog opens: its number.
fn dialog_opened() -> u64 {
    DIALOGS.set(DIALOGS.get() + 1);
    DIALOGS.get()
}

/// Whether the dialog `n` is the last opened: an answer that comes late closes only its own.
fn is_current(n: u64) -> bool {
    DIALOGS.get() == n
}

/// What the user saved in a status dialog closed before Telemost refused it: the dialog opens again
/// with it and why, as one still open stays.
#[derive(Clone, Debug, PartialEq)]
struct Draft {
    emoji: String,
    text: String,
    clear: Clearing,
    at: Option<Timestamp>,
    day: (i32, i32, i32),
    minutes: u32,
    by_hand: bool,
    touched: bool,
    why: String,
}

thread_local! {
    /// The [`Draft`] the next status dialog opens with.
    static REFUSED: std::cell::RefCell<Option<Draft>> = const { std::cell::RefCell::new(None) };
}

/// Keeps `draft` for the next status dialog; returns whether it opens now. One already open (`open`)
/// keeps what is in it: the draft waits for the dialog to be opened again, and the user is told why.
fn keep_refused(draft: Draft, open: bool) -> bool {
    REFUSED.set(Some(draft));
    !open
}

/// The [`Draft`] kept for this dialog, once.
fn take_refused() -> Option<Draft> {
    REFUSED.take()
}

/// The text `t` to save, without the end `told` that Telemost's text came with, when given: the
/// deadline changed, and an end Mostik put there elsewhere would say another one. Only at the very
/// end, and not when nothing would be left of the status.
fn without_told_end<'a>(t: &'a str, told: Option<&str>, no_emoji: bool) -> &'a str {
    let t = t.trim();
    match told.and_then(|told| t.strip_suffix(told)) {
        Some(body) if !no_emoji || !body.trim().is_empty() => body.trim_end(),
        _ => t,
    }
}

/// Whether "Recent" keeps its choice for the status saved: unless the user `chosen` the deadline
/// (a suggestion, "Recent", the list), when the list was locked (during a pause), or for the current
/// status saved as it opened, its emoji and text not `changed` and its own deadline kept.
fn keeps_recent_choice(paused: bool, chosen: bool, changed: bool, when: Clearing) -> bool {
    !chosen && (paused || (!changed && matches!(when, Clearing::At(_))))
}

/// A deadline kept as it is keeps the choice "Recent" has for the same status: "1 hour" stays
/// "1 hour", not the moment that is left of it.
fn keep_known_clearing(list: &[RecentStatus], entry: &mut RecentStatus) {
    if let Some(known) = list.iter().find(|r| (&r.emoji, &r.text) == (&entry.emoji, &entry.text)) {
        (entry.clear, entry.until) = (known.clear, known.until);
    }
}

/// "Update your status", as in Slack: emoji, text, recent statuses, presets and when to clear it.
#[component]
pub(super) fn StatusDialog() -> impl IntoView {
    let c = ctx();
    let now = move || (c.now.get() * 1000.0) as Timestamp;
    // Whether a notification pause is on at `now`: one whose end has come is over, even if the
    // snapshot has not heard so yet.
    let paused_at = move |now: Timestamp| c.snap.with(|s| s.paused.is_some_and(|p| p.active_at(now)));
    let paused = Memo::new(move |_| paused_at(now()));
    // The status the dialog set last opens with the text the user wrote and its own deadline, also
    // during a pause after a restart, when Telemost tells only the pause's; any other as it is. A
    // status whose deadline has passed is gone, even if the snapshot has not heard so yet: saving
    // it again would bring it back without one.
    let opened_at = ops::now_mcs();
    let instance = dialog_opened();
    // Told during a pause, with no deadline, until the clock clears the pause.
    let (current, told_paused) = c
        .snap
        .with_untracked(|s| (s.user(&s.me).and_then(|u| u.status.clone()), s.paused.is_some()));
    let opened = current
        .as_ref()
        .and_then(|s| ops::opened(s, ops::sent_status().as_ref(), told_paused, opened_at));
    let current = current.filter(|_| opened.is_some());
    let ops::Opened {
        text: text0,
        until: at0,
        as_told,
    } = opened.unwrap_or_default();
    let own_words = at0.map(time::status_until_any).unwrap_or_default();
    let emoji0 = current.as_ref().map(|s| s.emoji.clone()).unwrap_or_default();
    // A save refused after its dialog closed opens with what the user saved, its text their own.
    let draft = take_refused();
    let told = RwSignal::new(match draft {
        Some(_) => ToldEnd::default(),
        None => ToldEnd::of(&text0, as_told, &own_words),
    });
    let emoji = RwSignal::new(draft.as_ref().map_or_else(|| emoji0.clone(), |d| d.emoji.clone()));
    let text = RwSignal::new(draft.as_ref().map_or_else(|| text0.clone(), |d| d.text.clone()));
    // Saving it as it is keeps that deadline.
    let at = RwSignal::new(draft.as_ref().map_or(at0, |d| d.at));
    let clear = RwSignal::new(match &draft {
        Some(d) => d.clear,
        None => at0.map_or(Clearing::After(ClearAfter::Never), Clearing::At),
    });
    // The user chose the deadline: in the list, or with a suggestion or "Recent" that has one.
    let touched = RwSignal::new(draft.as_ref().is_some_and(|d| d.touched));
    let (day0, minutes0) = draft.as_ref().map_or_else(default_pick, |d| (d.day, d.minutes));
    let day = RwSignal::new(day0);
    let minutes = RwSignal::new(minutes0);
    // The user chose the date or the time: "Choose date and time…" keeps them.
    let by_hand = RwSignal::new(draft.as_ref().is_some_and(|d| d.by_hand));
    let calendar = RwSignal::new(false);
    // During a pause the list is locked: a suggestion or "Recent" sets only the emoji and the text,
    // and the date and time stay as they are.
    let choose = move |when: Clearing| {
        if !paused.get_untracked() {
            touched.set(true);
            clear.set(when);
        }
    };
    let pick_date = move || {
        if paused.get_untracked() {
            return;
        }
        if !by_hand.get_untracked() {
            let (d, m) = default_pick();
            day.set(d);
            minutes.set(m);
        }
        calendar.set(false);
        choose(Clearing::After(ClearAfter::Date));
    };
    // A suggestion or "Recent" brings its own deadline, also during a pause: it goes with an early
    // resume, and the pause's end stays as it is. A date to choose waits for the pause's end.
    let choose_own = move |when: Option<Clearing>| match when {
        Some(when) => {
            if let Clearing::At(u) = when {
                at.set(Some(u));
            }
            touched.set(true);
            clear.set(when);
        }
        None => pick_date(),
    };
    let picked = move || local_pick(day.get(), minutes.get());
    // The moment chosen as a date or kept as it is.
    let moment = move || match clear.get() {
        Clearing::At(t) => Some(t),
        Clearing::After(ClearAfter::Date) => picked(),
        Clearing::After(_) => None,
    };
    let empty = move || emoji.get().trim().is_empty() && text.get().trim().is_empty();
    let too_long = move || text.with(|t| too_long(t));
    // When the status chosen clears if saved at `now`, `None` with "Don't clear"; an error for a
    // deadline that has come or a time there is not.
    let deadline_at = move |now: Timestamp| clearing_deadline(clear.get(), moment(), now, |after| after.seconds(now));
    let blocked_by = move |deadline: Result<Option<Timestamp>, ()>| {
        let no_such_time = clear.get() == Clearing::After(ClearAfter::Date) && picked().is_none();
        save_blocked(empty(), too_long(), deadline, no_such_time)
    };
    let blocked = move || blocked_by(deadline_at(now()));
    // The status is on its way: the dialog closes once Telemost has it, and stays with what the user
    // wrote and why if it refuses.
    let sending = RwSignal::new(false);
    let refused: RwSignal<Option<String>> = RwSignal::new(draft.map(|d| d.why));
    let close = move || c.status_dialog.set(false);
    let recent = RwSignal::new(recent_statuses());
    // Out of "Recent", here and in the store, and out of sight at once.
    let forget = move |emoji: &str, text: &str| {
        let mut list = recent_statuses();
        forget_status(&mut list, emoji, text);
        crate::storage::save(RECENT_KEY, &list);
        note_forgotten(emoji, text);
        recent.update(|shown| forget_status(shown, emoji, text));
    };
    let save = {
        let current = current.clone();
        move || {
            // Counted once, at one moment, and checked and sent as counted: the clock of the
            // button ticks once a second.
            let now = ops::now_mcs();
            let counted = untrack(|| deadline_at(now));
            if sending.get_untracked() || untrack(|| blocked_by(counted)).is_some() {
                return;
            }
            let (e, t) = (emoji.get_untracked(), text.get_untracked());
            let when = clear.get_untracked();
            // The end told elsewhere goes, and the status gets one of its own: one end, and the
            // record and "Recent" have the text without it.
            let body = told.with_untracked(|told| without_told_end(&t, told.end(), e.trim().is_empty()));
            let status = (!e.trim().is_empty() || !t.trim().is_empty()).then(|| CustomStatus {
                emoji: e.trim().to_owned(),
                text: body.to_owned(),
                in_meeting: false,
                until: None,
            });
            // A status taken off has nothing to clear. During a pause a deadline that has come
            // means no deadline of its own: it would have gone without the pause.
            let deadline = match (&status, counted) {
                (Some(_), Ok(deadline)) => deadline,
                _ => None,
            };
            let moment = untrack(moment);
            // Kept for "Recent" next time, with when it was to clear; not the "In a meeting" that
            // Telemost puts on during a call, which it also takes off.
            let meeting = current.as_ref().is_some_and(|m| {
                m.in_meeting
                    && status
                        .as_ref()
                        .is_some_and(|s| (&s.emoji, &s.text) == (&m.emoji, &m.text))
            });
            let changed = (e.trim(), t.trim()) != (emoji0.trim(), text0.trim());
            let chosen = touched.get_untracked();
            let keeps = keeps_recent_choice(untrack(|| paused_at(now)), chosen, changed, when);
            let entry = status.as_ref().filter(|_| !meeting).map(|s| RecentStatus {
                emoji: s.emoji.clone(),
                text: s.text.clone(),
                clear: match when {
                    Clearing::At(_) => ClearAfter::Date,
                    Clearing::After(after) => after,
                },
                until: moment,
            });
            // Opened again with it if Telemost refuses it after the dialog has closed.
            let draft = Draft {
                emoji: e.trim().to_owned(),
                text: body.to_owned(),
                clear: when,
                at: at.get_untracked(),
                day: day.get_untracked(),
                minutes: minutes.get_untracked(),
                by_hand: by_hand.get_untracked(),
                touched: chosen,
                why: String::new(),
            };
            sending.set(true);
            refused.set(None);
            // Into "Recent" once Telemost has it: a status it refused was not set.
            let change = if chosen {
                ops::StatusChange::Chosen(status, deadline)
            } else {
                ops::StatusChange::Custom(status, deadline)
            };
            // Taken out of "Recent" while on its way, it is not put back there.
            let since = forget_count();
            ops::set_status_then(c, change, now, move |result| {
                let entry = entry.filter(|e| !forgotten_since(e, since));
                // The dialog may have been closed meanwhile.
                sending.try_set(false);
                match saved(result, entry, keeps) {
                    // Not another dialog opened meanwhile.
                    Saved::Close if is_current(instance) => close(),
                    Saved::Close | Saved::Stay => {}
                    Saved::Refused(why) => {
                        if let Some(Some(why)) = refused.try_set(Some(why)) {
                            let draft = Draft {
                                why: why.clone(),
                                ..draft
                            };
                            if keep_refused(draft, c.status_dialog.get_untracked()) {
                                c.status_dialog.set(true);
                            } else {
                                ops::report(c, why);
                            }
                        }
                    }
                }
            });
        }
    };
    let emoji_at: RwSignal<Option<(f64, f64)>> = RwSignal::new(None);
    // The text from "Recent", a suggestion or a cleared field is the user's own.
    let replace_text = move |t: String| {
        told.update(ToldEnd::replaced);
        text.set(t);
    };
    view! {
        <Modal class="status-dialog" on_close=Callback::new(move |_| close())>
            <header>
                <h2>{tr().update_status}</h2>
                <button class="icon-btn" title=tr().close on:click=move |_| close()><Icon icon=I::X/></button>
            </header>
            <div class="status-input">
                // The emoji is picked, as in Slack: a text field would need the OS emoji input.
                <button class="emoji-input" title=tr().section_emoji disabled=move || sending.get()
                    on:click=move |e| emoji_at.set(Some(crate::emoji::anchor_of(&e)))>
                    {move || match emoji.get() {
                        e if e.is_empty() => view! { <Icon icon=I::Smile size=20/> }.into_any(),
                        e => view! { <span>{e}</span> }.into_any(),
                    }}
                </button>
                <input class="text-input bare" maxlength=ops::STATUS_MAX_CHARS.to_string() placeholder=tr().status_placeholder
                    readonly=move || sending.get()
                    prop:value=move || text.get()
                    // Typing over the whole text replaces it.
                    on:beforeinput=move |e: leptos::ev::InputEvent| {
                        let input: web_sys::HtmlInputElement = event_target(&e);
                        let all = input.value().encode_utf16().count() as u32;
                        if all > 0 && input.selection_start() == Ok(Some(0)) && input.selection_end() == Ok(Some(all)) {
                            told.update(ToldEnd::replaced);
                        }
                    }
                    on:input=move |e| {
                        let t = event_target_value(&e);
                        told.update(|told| told.typed(&t));
                        text.set(t);
                    }/>
                <Show when=move || !emoji.get().is_empty() || !text.get().is_empty()>
                    <button class="icon-btn" title=tr().clear_status disabled=move || sending.get()
                        on:click=move |_| { emoji.set(String::new()); replace_text(String::new()); }>
                        <Icon icon=I::X size=14/>
                    </button>
                </Show>
            </div>
            {move || emoji_at.get().map(|at| view! {
                <crate::emoji::EmojiPicker source=crate::emoji::Source::Text anchor=(at.0 + 312.0, at.1)
                    on_close=Callback::new(move |_| emoji_at.set(None))
                    on_pick=Callback::new(move |glyph: String| {
                        emoji_at.set(None);
                        if sending.get_untracked() {
                            return;
                        }
                        crate::emoji::remember(crate::emoji::Source::Text, &glyph);
                        emoji.set(glyph);
                    })/>
            })}
            {move || (!recent.with(Vec::is_empty)).then(|| view! {
                <div class="field-label">{tr().status_recent}</div>
                <div class="status-presets">
                    {recent.get().into_iter().map(|r| {
                        let RecentStatus { emoji: e, text: t, clear: when, until } = r;
                        let (shown_e, shown_t) = (e.clone(), t.clone());
                        let (gone_e, gone_t) = (e.clone(), t.clone());
                        // A date that has passed is chosen anew.
                        let ahead = until.filter(|&u| when == ClearAfter::Date && u > ops::now_mcs());
                        let shown_when = match (when, ahead) {
                            (_, Some(u)) => Some(until_label(u)),
                            (ClearAfter::Never, None) => None,
                            (when, None) => Some(when.short_label().to_owned()),
                        };
                        view! {
                            <div class="recent-row">
                            <button class="status-preset"
                                disabled=move || sending.get() || waits_for_pause(paused.get(), when, ahead.filter(|&u| u > now()))
                                on:click=move |_| {
                                let ahead = ahead.filter(|&u| u > ops::now_mcs());
                                if waits_for_pause(paused.get_untracked(), when, ahead) {
                                    return;
                                }
                                emoji.set(e.clone());
                                replace_text(t.clone());
                                choose_own(own_clearing(when, ahead));
                            }>
                                <span class="preset-emoji">{shown_e}</span><span>{shown_t}</span>
                                {shown_when.map(|w| view! { <span class="preset-clear">{format!("· {w}")}</span> })}
                            </button>
                            <button class="icon-btn recent-remove" title=tr().recent_remove aria-label=tr().recent_remove
                                disabled=move || sending.get() on:click=move |_| forget(&gone_e, &gone_t)>
                                <Icon icon=I::X size=14/>
                            </button>
                            </div>
                        }
                    }).collect_view()}
                </div>
            })}
            <div class="field-label">{tr().for_your_org}</div>
            <div class="status-presets">
                {tr().status_presets.into_iter().zip(PRESET_CLEARS).map(|((e, t), when)| view! {
                    <button class="status-preset" disabled=move || sending.get() || waits_for_pause(paused.get(), when, None)
                        on:click=move |_| {
                        if waits_for_pause(paused.get_untracked(), when, None) {
                            return;
                        }
                        emoji.set(e.to_owned());
                        replace_text(t.to_owned());
                        choose_own(own_clearing(when, None));
                    }>
                        <span class="preset-emoji">{e}</span><span>{t}</span>
                        <span class="preset-clear">{format!("· {}", when.short_label())}</span>
                    </button>
                }).collect_view()}
            </div>
            <label class="field-label">{tr().clear_after}</label>
            // Set from "Recent" too: the property, not the attribute, which a choice of the user's
            // would leave behind.
            <select class="pref-select" disabled=move || paused.get() || sending.get() on:change=move |e| {
                let value = event_target_value(&e);
                match (value.as_str(), at.get_untracked()) {
                    ("at", Some(t)) => choose(Clearing::At(t)),
                    _ => match ClearAfter::ALL.get(value.parse::<usize>().unwrap_or(0)).copied().unwrap_or(ClearAfter::Never) {
                        ClearAfter::Date => pick_date(),
                        after => choose(Clearing::After(after)),
                    },
                }
            }>
                {move || at.get().map(|t| view! {
                    <option value="at" prop:selected=move || clear.get() == Clearing::At(t)>{until_label(t)}</option>
                })}
                {ClearAfter::ALL.into_iter().enumerate().map(|(i, when)| view! {
                    <option value=i.to_string() prop:selected=move || clear.get() == Clearing::After(when)>{when.label()}</option>
                }).collect_view()}
            </select>
            <Show when=move || clear.get() == Clearing::After(ClearAfter::Date)>
                <div class="status-until">
                    <button class="pref-select status-day" title=tr().clear_day disabled=move || paused.get() || sending.get()
                        on:click=move |_| calendar.update(|open| *open = !*open)>
                        {move || {
                            let (y, m, d) = day.get();
                            time::day_label(time::local_midnight(y, m, d))
                        }}
                    </button>
                    <select class="pref-select status-time" title=tr().clear_time disabled=move || paused.get() || sending.get()
                        on:change=move |e| {
                            by_hand.set(true);
                            minutes.set(event_target_value(&e).parse().unwrap_or(0));
                        }>
                        {(0..24 * 60).step_by(15).map(|m: u32| view! {
                            <option value=m.to_string() prop:selected=move || minutes.get() == m>{time::clock(m / 60, m % 60)}</option>
                        }).collect_view()}
                    </select>
                </div>
                <Show when=move || calendar.get() && !paused.get()>
                    <super::dates::Calendar marked=day.get_untracked() future=true
                        on_pick=Callback::new(move |d| {
                            if !paused.get_untracked() && !sending.get_untracked() {
                                by_hand.set(true);
                                day.set(d);
                            }
                            calendar.set(false);
                        })/>
                </Show>
            </Show>
            {move || blocked().map(|why| view! { <div class="pref-hint">{why}</div> })}
            {move || refused.get().map(|why| view! { <div class="pref-hint">{why}</div> })}
            {move || paused.get().then(|| view! { <div class="pref-hint">{tr().status_pause_timer}</div> })}
            <div class="modal-actions">
                <button class="btn" on:click=move |_| close()>{tr().cancel}</button>
                <button class="btn primary" disabled=move || sending.get() || blocked().is_some() on:click=move |_| save()>{tr().save}</button>
            </div>
        </Modal>
    }
}

/// From `now` to the midnight that ends its day: a day of a clock change is longer or shorter than
/// 24 hours.
fn seconds_until_midnight(now: Timestamp) -> u64 {
    let (y, m, d) = time::ymd(now);
    seconds_to(time::local_midnight(y, m, d + 1), now).max(1)
}

/// "Profile" panel, as in Slack: a large photo, name, title, buttons, contacts.
#[component]
pub(super) fn ProfilePane() -> impl IntoView {
    let c = ctx();
    let local_time =
        Memo::new(move |_| format!("{} {}", time::hm((c.now.get() * 1000.0) as Timestamp), tr().local_time));
    let data = Memo::new(move |_| {
        let id = c.profile.get()?;
        let user = c.snap.with(|s| s.user(&id).cloned());
        let me = c.snap.with(|s| s.me == id);
        let profile = c.profiles.with(|p| p.get(&id).cloned());
        Some((id, user, profile, me))
    });
    view! {
        <aside class="thread-pane">
            <header class="tp-header">
                <div class="tp-title">{tr().profile}</div>
                <button class="icon-btn" title=tr().close on:click=move |_| ops::close_profile(c)><Icon icon=I::X/></button>
            </header>
            <div class="tp-scroll">
                {move || data.get().map(|(id, user, profile, me)| {
                    let name = profile
                        .as_ref()
                        .map(|p| p.display_name.clone())
                        .filter(|n| !n.is_empty())
                        .or_else(|| user.as_ref().map(|u| u.display_name.clone()))
                        .unwrap_or_else(|| tr().user.to_owned());
                    let base = user.clone().unwrap_or_else(|| User::named(id.clone(), name.clone()));
                    let face = User { avatar: base.avatar.clone().or_else(|| profile.as_ref().and_then(|p| p.avatar.clone())), ..base };
                    let title = profile.as_ref().and_then(|p| p.position.clone()).or_else(|| user.as_ref().and_then(|u| u.title.clone()));
                    let department = profile.as_ref().and_then(|p| p.department.clone());
                    let organization = profile.as_ref().and_then(|p| p.organization.clone());
                    let email = profile.as_ref().and_then(|p| p.email.clone());
                    let nickname = profile.as_ref().and_then(|p| p.nickname.clone());
                    let msg_id = id.clone();
                    let call_id = id.clone();
                    view! {
                        <div class="profile">
                            <div class="profile-photo"><Avatar user=face size=300/></div>
                            <div class="profile-name-row">
                                <h2 class="profile-name truncate" title=name>{name.clone()}</h2>
                                {(me && c.live).then(|| view! {
                                    <button class="link" on:click=move |_| spawn_local(async move {
                                        if let Err(e) = bridge::open_yandex_id().await { c.error.set(Some(e)); }
                                    })>{tr().edit_profile}</button>
                                })}
                            </div>
                            {title.map(|t| view! { <div class="profile-title">{t}</div> })}
                            {user.as_ref().and_then(|u| u.status.clone()).map(|st| view! {
                                <div class="profile-line"><span class="preset-emoji">{status_icon(&st, 18)}</span>{status_text(&st)}</div>
                            })}
                            {user.clone().map(|u| view! {
                                <div class="profile-line"><span class=presence_class(&u)></span>{availability_label(&u)}</div>
                            })}
                            {me.then(|| view! {
                                <div class="profile-line"><Icon icon=I::Clock size=16/>
                                    {local_time}
                                </div>
                            })}
                            {(!me).then(|| view! {
                                <div class="profile-actions">
                                    <button class="btn" on:click=move |_| ops::message_user(c, msg_id.clone())>
                                        <Icon icon=I::Chat size=16/><span>{tr().message_button}</span>
                                    </button>
                                    <button class="btn" on:click={let id = call_id.clone(); move |_| ops::call_user(c, id.clone())}>
                                        <Icon icon=I::Video size=16/><span>{tr().call}</span>
                                    </button>
                                </div>
                            })}
                        </div>
                        {(email.is_some() || nickname.is_some()).then(|| view! {
                        <div class="profile-block">
                            <h3>{tr().contact_info}</h3>
                            {email.map(|e| view! {
                                <div class="profile-field">
                                    <span class="pf-icon"><Icon icon=I::Mail size=18/></span>
                                    <div><div class="pf-label">{tr().email_address}</div><div class="pf-value link-text">{e}</div></div>
                                </div>
                            })}
                            {nickname.map(|n| view! {
                                <div class="profile-field">
                                    <span class="pf-icon"><Icon icon=I::At size=18/></span>
                                    <div><div class="pf-label">{tr().nickname}</div><div class="pf-value">{n}</div></div>
                                </div>
                            })}
                        </div>
                        })}
                        {(department.is_some() || organization.is_some()).then(|| view! {
                            <div class="profile-block">
                                {organization.map(|o| view! {
                                    <div class="profile-field">
                                        <span class="pf-icon"><Icon icon=I::Users size=18/></span>
                                        <div><div class="pf-label">{tr().organization}</div><div class="pf-value">{o}</div></div>
                                    </div>
                                })}
                                {department.map(|d| view! {
                                    <div class="profile-field">
                                        <span class="pf-icon"><Icon icon=I::Home size=18/></span>
                                        <div><div class="pf-label">{tr().department}</div><div class="pf-value">{d}</div></div>
                                    </div>
                                })}
                            </div>
                        })}
                    }
                })}
            </div>
        </aside>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINUTE: Timestamp = 60_000_000;

    fn at(h: u64, m: u64) -> Timestamp {
        (h * 60 + m) * MINUTE
    }

    fn own(s: &Snapshot) -> Option<CustomStatus> {
        s.user(&s.me).and_then(|u| u.status.clone())
    }

    /// "Обед" until 15:30, a pause until 16:00, the dialog opened at 15:29 and saved as it opened
    /// at 15:31: the dialog does not send it, also with the list locked by the pause, else it would go
    /// with no deadline at all. Taking it off it sends, and resuming then sends no status, with and
    /// without a restart during the pause.
    #[test]
    fn a_status_opened_before_its_deadline_is_not_saved_after_it() {
        for restarted in [false, true] {
            let mut s = mostik_core::mock::demo(0);
            s.paused = None;
            let lunch = CustomStatus {
                emoji: "🍔".into(),
                text: "Обед".into(),
                in_meeting: false,
                until: None,
            };
            ops::send_now(
                &mut s,
                ops::StatusChange::Custom(Some(lunch), Some(at(15, 30))),
                at(15, 0),
            );
            ops::send_now(
                &mut s,
                ops::StatusChange::Availability(Availability::DoNotDisturb, Some(50 * 60)),
                at(15, 10),
            );
            if restarted {
                ops::restart(&mut s);
            }
            let sent = ops::sent_status();
            let opened = ops::opened(&own(&s).unwrap(), sent.as_ref(), true, at(15, 29)).unwrap();
            assert_eq!((opened.text.as_str(), opened.until), ("Обед", Some(at(15, 30))));
            let now = at(15, 31);
            let deadline = clearing_deadline(Clearing::At(at(15, 30)), Some(at(15, 30)), now, |_| 0);
            assert_eq!(save_blocked(false, false, deadline, false), Some(tr().clear_in_past));
            assert_eq!(save_blocked(true, false, deadline, false), None);
            let (_, status, until) = ops::send_now(&mut s, ops::StatusChange::Custom(None, None), now);
            assert_eq!((status, until), (None, Some(at(16, 0))));
            let resumed = ops::send_now(
                &mut s,
                ops::StatusChange::Availability(Availability::Default, None),
                at(15, 35),
            );
            assert_eq!(resumed, (Availability::Default, None, None), "restarted {restarted}");
        }
    }

    /// The end told with the text goes with a changed deadline only while the text is that one
    /// edited: not after "Recent", a suggestion, clearing the field or typing it away.
    #[test]
    fn an_end_told_elsewhere_stays_with_the_text_it_came_with() {
        let own = half_past_three();
        let opened = ToldEnd::of("Обед (до 15:30)", true, &own);
        assert_eq!(opened.end(), Some(" (до 15:30)"));
        assert_eq!(ToldEnd::of("Обед (до 15:30)", false, &own).end(), None);
        let mut edited = opened.clone();
        edited.typed("Обед поздний (до 15:30)");
        assert_eq!(
            without_told_end("Обед поздний (до 15:30)", edited.end(), true),
            "Обед поздний"
        );
        // From "Recent": brackets of the user's own.
        let mut recent = opened.clone();
        recent.replaced();
        assert_eq!(
            without_told_end("Приём заявок (до 15:30)", recent.end(), true),
            "Приём заявок (до 15:30)"
        );
        // Typed away and back.
        let mut typed = opened.clone();
        typed.typed("Обед (до 15:3");
        typed.typed("Обед (до 15:30)");
        assert_eq!(typed.end(), None);
    }

    /// During a pause, "Обед · 30 минут" from "Recent" brings its own deadline: the pause's end goes on
    /// the wire, and resuming early sends what is left of the 30 minutes. A suggestion too; a date to
    /// choose waits for the pause's end.
    #[test]
    fn a_recent_status_chosen_during_a_pause_keeps_its_own_deadline() {
        let mut s = mostik_core::mock::demo(0);
        s.paused = None;
        let me = s.me.clone();
        s.users.iter_mut().find(|u| u.id == me).unwrap().status = None;
        ops::send_now(
            &mut s,
            ops::StatusChange::Availability(Availability::DoNotDisturb, Some(3600)),
            at(15, 0),
        );
        let now = at(15, 0);
        let when = own_clearing(ClearAfter::Min30, None).unwrap();
        let deadline = clearing_deadline(when, None, now, |after| after.seconds(now));
        assert_eq!(deadline, Ok(Some(at(15, 30))));
        assert_eq!(save_blocked(false, false, deadline, false), None);
        let lunch = CustomStatus {
            emoji: "🍔".into(),
            text: "Обед".into(),
            in_meeting: false,
            until: None,
        };
        let (a, status, until) = ops::send_now(&mut s, ops::StatusChange::Chosen(Some(lunch), deadline.unwrap()), now);
        assert_eq!(
            (a, status.unwrap().until, until),
            (Availability::DoNotDisturb, Some(at(15, 30)), Some(at(16, 0)))
        );
        let resumed = ops::send_now(
            &mut s,
            ops::StatusChange::Availability(Availability::Default, None),
            at(15, 10),
        );
        assert_eq!(resumed.2, Some(at(15, 30)));
        assert_eq!(
            own_clearing(ClearAfter::Hour1, None),
            Some(Clearing::After(ClearAfter::Hour1))
        );
        assert_eq!(own_clearing(ClearAfter::Date, None), None);
        assert_eq!(
            own_clearing(ClearAfter::Date, Some(at(17, 0))),
            Some(Clearing::At(at(17, 0)))
        );
    }

    fn own_status(s: &mut Snapshot) -> &mut Option<CustomStatus> {
        let me = s.me.clone();
        &mut s.users.iter_mut().find(|u| u.id == me).unwrap().status
    }

    fn on_the_road(until: Option<Timestamp>) -> CustomStatus {
        CustomStatus {
            emoji: "🚌".into(),
            text: "В дороге".into(),
            in_meeting: false,
            until,
        }
    }

    /// "В дороге" with no deadline, a pause, then the suggestion "В дороге · 30 минут": the chosen
    /// deadline goes with an early resume, not the old one; "Recent" gets the choice. Saved as it
    /// opened, with nothing chosen, the status keeps its own.
    #[test]
    fn a_suggestion_chosen_during_a_pause_has_its_deadline_for_the_same_status() {
        for chosen in [true, false] {
            let mut s = mostik_core::mock::demo(0);
            s.paused = None;
            *own_status(&mut s) = Some(on_the_road(None));
            ops::send_now(
                &mut s,
                ops::StatusChange::Availability(Availability::DoNotDisturb, Some(3600)),
                at(15, 0),
            );
            let now = at(15, 0);
            let when = if chosen {
                own_clearing(ClearAfter::Min30, None).unwrap()
            } else {
                Clearing::After(ClearAfter::Never)
            };
            let deadline = clearing_deadline(when, None, now, |after| after.seconds(now)).unwrap();
            let change = if chosen {
                ops::StatusChange::Chosen(Some(on_the_road(None)), deadline)
            } else {
                ops::StatusChange::Custom(Some(on_the_road(None)), deadline)
            };
            ops::send_now(&mut s, change, now);
            let resumed = ops::send_now(
                &mut s,
                ops::StatusChange::Availability(Availability::Default, None),
                at(15, 10),
            );
            let expected = chosen.then_some(at(15, 30));
            assert_eq!(resumed.2, expected, "chosen {chosen}");
            assert_eq!(keeps_recent_choice(true, chosen, false, when), !chosen);
        }
    }

    /// The other way round: "В дороге" until 15:30 set elsewhere, a pause until 16:00, then "В дороге"
    /// with no deadline from "Recent": it stays with none, also once the pause is over at 15:35, and
    /// keeps its record.
    #[test]
    fn a_status_chosen_with_no_deadline_during_a_pause_keeps_none() {
        let mut s = mostik_core::mock::demo(0);
        s.paused = None;
        *own_status(&mut s) = Some(on_the_road(Some(at(15, 30))));
        assert!(ops::sent_status().is_none());
        ops::send_now(
            &mut s,
            ops::StatusChange::Availability(Availability::DoNotDisturb, Some(3600)),
            at(15, 0),
        );
        let when = Clearing::After(ClearAfter::Never);
        let deadline = clearing_deadline(when, None, at(15, 1), |after| after.seconds(at(15, 1))).unwrap();
        assert_eq!(deadline, None);
        ops::send_now(
            &mut s,
            ops::StatusChange::Chosen(Some(on_the_road(None)), deadline),
            at(15, 1),
        );
        assert_eq!(own(&s).unwrap().until, None);
        assert_eq!(ops::sent_status().unwrap().until, None);
        let resumed = ops::send_now(
            &mut s,
            ops::StatusChange::Availability(Availability::Default, None),
            at(15, 35),
        );
        assert_eq!(
            (resumed.1.map(|st| st.text), resumed.2),
            (Some("В дороге".to_owned()), None)
        );
        assert_eq!(own(&s).unwrap().until, None);
        assert!(ops::sent_status().is_some());
    }

    /// 89 letters "until 15:30" set elsewhere, opened here with no record: only the emoji changed,
    /// it goes with one end, its own, and the record and "Recent" have the text without it. Opened
    /// again and given 17:00, it says 17:00 only.
    #[test]
    fn an_end_told_elsewhere_is_told_anew_when_saved_unchanged() {
        let body = "я".repeat(89);
        let told_text = format!("{body} (до 15:30)");
        let mut s = mostik_core::mock::demo(0);
        s.paused = None;
        *own_status(&mut s) = Some(CustomStatus {
            text: told_text.clone(),
            ..on_the_road(Some(at(15, 30)))
        });
        let current = own_status(&mut s).clone().unwrap();
        let opened = ops::opened(&current, ops::sent_status().as_ref(), false, at(14, 0)).unwrap();
        assert!(opened.as_told);
        let told = ToldEnd::of(&opened.text, opened.as_told, &half_past_three());
        let when = Clearing::At(at(15, 30));
        let text = without_told_end(&opened.text, told.end(), false);
        assert_eq!(text, body);
        let now = at(14, 0);
        let deadline = clearing_deadline(when, Some(at(15, 30)), now, |_| 0).unwrap();
        let saved = CustomStatus {
            emoji: "🚗".into(),
            text: text.to_owned(),
            ..on_the_road(None)
        };
        let (_, sent, _) = ops::send_now(&mut s, ops::StatusChange::Custom(Some(saved), deadline), now);
        let sent = sent.unwrap();
        assert_eq!(sent.text.matches('(').count(), 1);
        let record = ops::sent_status().unwrap();
        assert_eq!((record.text.as_str(), record.told), (body.as_str(), false));
        // Opened again: the user's text, and 17:00 tells 17:00 only.
        let current = own_status(&mut s).clone().unwrap();
        let again = ops::opened(&current, Some(&record), false, at(14, 5)).unwrap();
        assert_eq!((again.text.as_str(), again.as_told), (body.as_str(), false));
        let (_, sent, _) = ops::send_now(
            &mut s,
            ops::StatusChange::Chosen(
                Some(CustomStatus {
                    text: again.text,
                    ..sent
                }),
                Some(at(17, 0)),
            ),
            at(14, 5),
        );
        let sent = sent.unwrap();
        assert_eq!(sent.text, format!("{body} (до {})", at(17, 0) / MINUTE));
    }

    /// A status set on 20 Dec until 9:00 next day tells "(до 21 дек. 09:00)". Opened on 21 Dec on
    /// another computer, that end is the status's own and goes when only the emoji changes; then
    /// 12:00 for a long text tells colleagues one end, "(до 12:00)".
    #[test]
    fn an_end_told_on_an_earlier_day_is_told_anew() {
        let body = "я".repeat(75);
        let (set, nine, noon) = (at(14, 0), at(24 + 9, 0), at(24 + 12, 0));
        let mut s = mostik_core::mock::demo(0);
        s.paused = None;
        *own_status(&mut s) = None;
        let first = CustomStatus {
            text: body.clone(),
            ..on_the_road(None)
        };
        let words_on_20 = |t| {
            if t == nine {
                "до 21 дек. 09:00".to_owned()
            } else {
                format!("{t}")
            }
        };
        let change = ops::StatusChange::Chosen(Some(first), Some(nine));
        let (_, sent, _) = ops::send_now_with(&mut s, change, set, words_on_20);
        assert_eq!(sent.unwrap().text, format!("{body} (до 21 дек. 09:00)"));
        // 21 Dec, another computer: no record.
        ops::restart(&mut s);
        let now = at(24 + 8, 0);
        let current = own_status(&mut s).clone().unwrap();
        let opened = ops::opened(&current, None, false, now).unwrap();
        let forms = time::status_until_forms(((2026, 11, 21), (9, 0)), (2026, 11, 21), (2026, 11, 21));
        assert!(forms.contains(&"до 21 дек. 09:00".to_owned()) && forms.contains(&"до 09:00".to_owned()));
        let told = ToldEnd::of(&opened.text, opened.as_told, &forms);
        let text = without_told_end(&opened.text, told.end(), false);
        assert_eq!(text, body);
        let words_on_21 = |t| match t {
            t if t == nine => "до 09:00".to_owned(),
            t if t == noon => "до 12:00".to_owned(),
            t => format!("{t}"),
        };
        let emoji = CustomStatus {
            emoji: "🏠".into(),
            text: text.to_owned(),
            ..on_the_road(None)
        };
        let change = ops::StatusChange::Custom(Some(emoji), Some(nine));
        let (_, sent, _) = ops::send_now_with(&mut s, change, now, words_on_21);
        let sent = sent.unwrap();
        assert_eq!(sent.text, format!("{body} (до 09:00)"));
        let current = own_status(&mut s).clone().unwrap();
        let again = ops::opened(&current, ops::sent_status().as_ref(), false, at(24 + 8, 5)).unwrap();
        let change = ops::StatusChange::Chosen(
            Some(CustomStatus {
                text: again.text,
                ..sent
            }),
            Some(noon),
        );
        let (_, sent, _) = ops::send_now_with(&mut s, change, at(24 + 8, 5), words_on_21);
        assert_eq!(sent.unwrap().text, format!("{body} (до 12:00)"));
    }

    /// What Mostik anywhere writes for a status until 15:30 today, 19 Dec 2026.
    fn half_past_three() -> Vec<String> {
        let today = (2026, 11, 19);
        time::status_until_forms((today, (15, 30)), today, today)
    }

    /// Only an end Mostik would write for the status's own deadline goes: "Приём заявок (до 15:30)"
    /// until the end of the day keeps its text when only the emoji changes; "until 3:30 PM" for 15:30
    /// goes; brackets right after the text are the user's; a status with no deadline has none.
    #[test]
    fn only_an_end_for_the_own_deadline_is_told_anew() {
        let today = (2026, 11, 19);
        let end_of_day = time::status_until_forms(((2026, 11, 20), (0, 0)), today, today);
        assert!(end_of_day.contains(&"до конца дня".to_owned()));
        let own = ToldEnd::of("Приём заявок (до 15:30)", true, &end_of_day);
        assert_eq!(own.end(), None);
        assert_eq!(
            without_told_end("Приём заявок (до 15:30)", own.end(), false),
            "Приём заявок (до 15:30)"
        );
        let other_clock = ToldEnd::of("Обед (until 3:30 PM)", true, &half_past_three());
        assert_eq!(
            without_told_end("Обед (until 3:30 PM)", other_clock.end(), false),
            "Обед"
        );
        assert_eq!(ToldEnd::of("Обед(до 15:30)", true, &half_past_three()).end(), None);
        assert_eq!(
            ToldEnd::of("(до 15:30)", true, &half_past_three()).end(),
            Some("(до 15:30)")
        );
        assert_eq!(ToldEnd::of("Обед (до 15:30)", true, &[]).end(), None);
    }

    /// On 19 Dec "Приём заявок (до конца дня)" until 21 Dec 00:00 is the user's: Mostik says "по 20
    /// дек." for it until 20 Dec, and "до конца дня" only then. Only the emoji changed, it keeps its
    /// text.
    #[test]
    fn an_end_only_a_later_day_would_say_is_the_users() {
        let forms = time::status_until_forms(((2026, 11, 21), (0, 0)), (2026, 11, 20), (2026, 11, 19));
        assert!(forms.contains(&"по 20 дек.".to_owned()));
        assert!(!forms.contains(&"до конца дня".to_owned()));
        let text = "Приём заявок (до конца дня)";
        let told = ToldEnd::of(text, true, &forms);
        assert_eq!(told.end(), None);
        assert_eq!(without_told_end(text, told.end(), false), text);
        // Opened on 20 Dec, it is Mostik's.
        let on_20 = time::status_until_forms(((2026, 11, 21), (0, 0)), (2026, 11, 20), (2026, 11, 20));
        assert_eq!(ToldEnd::of(text, true, &on_20).end(), Some(" (до конца дня)"));
    }

    type Asked = (ops::StatusChange, Box<dyn FnOnce(Result<bool, String>)>);

    /// "Away" on its way, then "В дороге" saved with the window closed, then a pause, all before the
    /// first answer: they go in that order, each reckoned from what the one before left. The save is
    /// not lost to the pause: Telemost gets "В дороге" with the pause, and the dialog's answer puts it
    /// into "Recent".
    #[test]
    fn a_save_waiting_between_other_changes_is_not_lost() {
        crate::storage::remove(RECENT_KEY);
        let mut s = mostik_core::mock::demo(0);
        s.paused = None;
        *own_status(&mut s) = None;
        let same = |a: &Asked, b: &Asked| ops::same_kind(&a.0, &b.0);
        let mut queue: ops::StatusQueue<Asked> = ops::StatusQueue::new();
        let away: Asked = (
            ops::StatusChange::Availability(Availability::Away, None),
            Box::new(|_| {}),
        );
        let (away, away_done) = queue.ask(away, same).ok().unwrap();
        let on_its_way = ops::prepare(&s, away, at(15, 0));
        let road = CustomStatus {
            text: "В дороге".into(),
            ..on_the_road(None)
        };
        let entry = RecentStatus {
            emoji: road.emoji.clone(),
            text: road.text.clone(),
            clear: ClearAfter::Never,
            until: None,
        };
        let answer = std::rc::Rc::new(std::cell::RefCell::new(None));
        let told = answer.clone();
        let save: Asked = (
            ops::StatusChange::Custom(Some(road), None),
            Box::new(move |result| *told.borrow_mut() = Some(saved(result, Some(entry), false))),
        );
        assert!(matches!(queue.ask(save, same), Err(None)));
        let pause: Asked = (
            ops::StatusChange::Availability(Availability::DoNotDisturb, Some(3600)),
            Box::new(|_| {}),
        );
        assert!(matches!(queue.ask(pause, same), Err(None)));
        ops::confirm(&mut s, on_its_way);
        away_done(Ok(true));
        let (save, save_done) = queue.answered().unwrap();
        let on_its_way = ops::prepare(&s, save, at(15, 1));
        ops::confirm(&mut s, on_its_way);
        save_done(Ok(true));
        assert_eq!(*answer.borrow(), Some(Saved::Close));
        let (pause, pause_done) = queue.answered().unwrap();
        let (availability, wire, _) = ops::send_now(&mut s, pause, at(15, 2));
        pause_done(Ok(true));
        assert_eq!(
            (availability, wire.map(|st| st.text)),
            (Availability::DoNotDisturb, Some("В дороге".into()))
        );
        assert!(queue.answered().is_none());
        assert_eq!(recent_statuses()[0].text, "В дороге");
        // Refused, the dialog stays with why; "Recent" stays as it was.
        assert_eq!(
            saved(Err("нет".into()), Some(status("Другой", 0)), false),
            Saved::Refused("нет".into())
        );
        assert_eq!(recent_statuses()[0].text, "В дороге");
    }

    /// A save refused after its dialog closed is what the next dialog opens with, once, with why and
    /// the deadline chosen. While another dialog is open, that one keeps what is in it, the user is
    /// told why, and the draft waits for the dialog opened after it. "Recent" stays as it was.
    #[test]
    fn a_save_refused_after_the_dialog_closed_opens_it_again() {
        save_recent(status("В дороге", 0), false);
        let draft = Draft {
            emoji: "🏠".into(),
            text: "Работаю из дома".into(),
            clear: Clearing::After(ClearAfter::Date),
            at: None,
            day: (2026, 11, 21),
            minutes: 12 * 60,
            by_hand: true,
            touched: true,
            why: String::new(),
        };
        let Saved::Refused(why) = saved(Err("нет связи".into()), Some(status("Работаю из дома", 0)), false)
        else {
            panic!("not refused");
        };
        assert_eq!(recent_statuses()[0].text, "В дороге");
        let refused = Draft { why, ..draft };
        assert!(keep_refused(refused.clone(), false));
        assert_eq!(take_refused(), Some(refused.clone()));
        assert_eq!(take_refused(), None);
        // Refused with the dialog opened again: it stays as it is, the draft is there next time.
        assert!(!keep_refused(refused.clone(), true));
        assert_eq!(take_refused(), Some(refused));
        assert_eq!(take_refused(), None);
    }

    /// During a pause a suggestion or "Recent" whose date is to be chosen waits for its end, so it
    /// cannot leave the deadline of the one picked before; those with a deadline of their own, or a
    /// date still to come, can be picked.
    #[test]
    fn a_choice_that_needs_a_date_waits_for_the_pause() {
        assert!(waits_for_pause(true, ClearAfter::Date, None));
        assert!(!waits_for_pause(false, ClearAfter::Date, None));
        assert!(!waits_for_pause(true, ClearAfter::Date, Some(at(17, 0))));
        assert!(!waits_for_pause(true, ClearAfter::Min30, None));
        assert!(!waits_for_pause(true, ClearAfter::Never, None));
    }

    /// A late answer closes only the dialog it was sent from, not one opened after it.
    #[test]
    fn a_late_answer_closes_only_its_own_dialog() {
        let first = dialog_opened();
        assert!(is_current(first));
        let second = dialog_opened();
        assert!(!is_current(first));
        assert!(is_current(second));
    }

    /// Without a record the text is as Telemost has it: an end Mostik put there elsewhere goes when the
    /// deadline changes, one in the middle stays, and nothing of the status is lost.
    #[test]
    fn an_end_told_elsewhere_goes_when_the_deadline_changes() {
        let told = time::told_until("Обед (до 15:30)");
        assert_eq!(told, Some(" (до 15:30)"));
        assert_eq!(without_told_end("Обед (до 15:30)", told, true), "Обед");
        assert_eq!(without_told_end("Обед (до 15:30)", None, true), "Обед (до 15:30)");
        assert_eq!(
            without_told_end("Обед (до 15:30) тут", told, true),
            "Обед (до 15:30) тут"
        );
        let alone = time::told_until("(до 15:30)");
        assert_eq!(alone, Some("(до 15:30)"));
        assert_eq!(without_told_end("(до 15:30)", alone, true), "(до 15:30)");
        assert_eq!(without_told_end("(до 15:30)", alone, false), "");
    }

    fn status(text: &str, clear: usize) -> RecentStatus {
        RecentStatus {
            emoji: "🗓".into(),
            text: text.into(),
            clear: ClearAfter::ALL[clear],
            until: None,
        }
    }

    /// The latest goes first, a status set again moves up with its new clearing, and only the last
    /// few stay.
    #[test]
    fn recent_statuses_keep_the_latest_few_once() {
        let mut list = vec![];
        for (i, t) in ["a", "b", "c", "d", "e", "f"].into_iter().enumerate() {
            remember_status(&mut list, status(t, i % 5));
        }
        let texts: Vec<&str> = list.iter().map(|s| s.text.as_str()).collect();
        assert_eq!(texts, ["f", "e", "d", "c", "b"]);
        remember_status(&mut list, status("c", 4));
        let texts: Vec<&str> = list.iter().map(|s| s.text.as_str()).collect();
        assert_eq!(texts, ["c", "f", "e", "d", "b"]);
        assert_eq!(list[0].clear, ClearAfter::Today);
    }

    /// A choice an older or newer Mostik wrote that this one does not know reads as "Never".
    #[test]
    fn an_unknown_clearing_is_never() {
        let read: RecentStatus = serde_json::from_str(r#"{"emoji":"","text":"x","clear":"fortnight"}"#).unwrap();
        assert_eq!(read.clear, ClearAfter::Never);
        assert_eq!(serde_json::to_string(&ClearAfter::Hours4).unwrap(), r#""hours4""#);
    }

    /// Mostik 0.10 reads the list this one writes, a date as "Never" and the rest as they are, and
    /// this one reads the list of 0.10.
    #[test]
    fn recent_statuses_read_both_ways() {
        /// [`RecentStatus`] and [`ClearAfter`] as Mostik 0.10 has them.
        #[derive(Debug, PartialEq, serde::Deserialize)]
        #[serde(rename_all = "snake_case")]
        enum OldClear {
            Min30,
            Hour1,
            Hours4,
            Today,
            #[serde(other)]
            Never,
        }
        #[derive(Debug, serde::Deserialize)]
        struct Old {
            emoji: String,
            text: String,
            clear: OldClear,
        }
        let list = vec![
            RecentStatus {
                until: Some(1_798_000_000_000_000),
                ..status("Отпуск", 6)
            },
            status("Неделя", 5),
            status("Обед", 2),
        ];
        let json = serde_json::to_string(&list).unwrap();
        let old: Vec<Old> = serde_json::from_str(&json).unwrap();
        assert!(old.iter().all(|s| s.emoji == "🗓"));
        let read: Vec<(&str, &OldClear)> = old.iter().map(|s| (s.text.as_str(), &s.clear)).collect();
        assert_eq!(
            read,
            [
                ("Отпуск", &OldClear::Never),
                ("Неделя", &OldClear::Never),
                ("Обед", &OldClear::Hour1)
            ]
        );
        assert_eq!(serde_json::from_str::<Vec<RecentStatus>>(&json).unwrap(), list);
        let older = r#"[{"emoji":"🍔","text":"Обед","clear":"hour1"}]"#;
        let read: Vec<RecentStatus> = serde_json::from_str(older).unwrap();
        assert_eq!((read[0].clear, read[0].until), (ClearAfter::Hour1, None));
        assert!(!serde_json::to_string(&read).unwrap().contains("until"));
    }

    /// A text of 100 fits, of 101 does not, an emoji counts twice, the spaces around do not count.
    #[test]
    fn a_status_longer_than_the_field_cannot_be_saved() {
        assert!(!too_long(&"я".repeat(100)));
        assert!(too_long(&"я".repeat(101)));
        assert!(!too_long(&format!("  {}  ", "я".repeat(100))));
        assert!(!too_long(&format!("{}🍔", "я".repeat(98))));
        assert!(too_long(&format!("{}🍔", "я".repeat(99))));
    }

    /// Saving the current status with its deadline as it is keeps how "Recent" clears it; a status
    /// "Recent" does not have yet goes in with the moment.
    #[test]
    fn a_kept_deadline_keeps_the_recent_choice() {
        let list = vec![status("Обед", 2), status("Отпуск", 0)];
        let mut entry = RecentStatus {
            until: Some(1_798_000_000_000_000),
            ..status("Обед", 6)
        };
        keep_known_clearing(&list, &mut entry);
        assert_eq!((entry.clear, entry.until), (ClearAfter::Hour1, None));
        let mut entry = RecentStatus {
            until: Some(1_798_000_000_000_000),
            ..status("Новый", 6)
        };
        keep_known_clearing(&list, &mut entry);
        assert_eq!(
            (entry.clear, entry.until),
            (ClearAfter::Date, Some(1_798_000_000_000_000))
        );
    }

    /// A deadline chosen that has come at the save is an error, never a status that does not clear.
    #[test]
    fn a_deadline_that_has_come_is_not_never() {
        let hour = |_| 3600;
        let at = Clearing::At(10_000_000);
        assert_eq!(clearing_deadline(at, Some(10_000_000), 10_000_000, hour), Err(()));
        assert_eq!(
            clearing_deadline(at, Some(10_000_000), 9_999_999, hour),
            Ok(Some(10_000_000))
        );
        let date = Clearing::After(ClearAfter::Date);
        assert_eq!(clearing_deadline(date, Some(5_000_000), 9_000_000, hour), Err(()));
        assert_eq!(clearing_deadline(date, None, 0, hour), Err(()));
        assert_eq!(
            clearing_deadline(Clearing::After(ClearAfter::Hour1), None, 0, hour),
            Ok(Some(3_600_000_000))
        );
        assert_eq!(
            clearing_deadline(Clearing::After(ClearAfter::Today), None, 0, |_| 0),
            Err(())
        );
        assert_eq!(
            clearing_deadline(Clearing::After(ClearAfter::Never), None, 0, hour),
            Ok(None)
        );
    }

    /// Regression: "Обед" for 30 minutes saved at 10:18:29.5 told "(до 10:48)", and saved again as it
    /// is "(до 10:49)": the deadline went as whole seconds counted up, a fraction of a second on.
    #[test]
    fn a_deadline_saved_again_as_it_is_keeps_its_end() {
        let mut s = mostik_core::mock::demo(0);
        s.paused = None;
        *own_status(&mut s) = None;
        // To the nearest minute, as the text tells it.
        let words = |t: Timestamp| format!("до {}", (t + MINUTE / 2) / MINUTE);
        let set = at(10, 18) + 29_500_000;
        let when = own_clearing(ClearAfter::Min30, None).unwrap();
        let deadline = clearing_deadline(when, None, set, |after| after.seconds(set)).unwrap();
        assert_eq!(deadline, Some(set + 30 * MINUTE));
        let lunch = CustomStatus {
            emoji: "🍔".into(),
            text: "Обед".into(),
            in_meeting: false,
            until: None,
        };
        let (_, sent, _) = ops::send_now_with(
            &mut s,
            ops::StatusChange::Chosen(Some(lunch.clone()), deadline),
            set,
            words,
        );
        let told = sent.unwrap().text;
        assert_eq!(told, format!("Обед (до {})", at(10, 48) / MINUTE));
        let mut now = set;
        for _ in 0..3 {
            now += 700_300;
            // Telemost counts the deadline from its own clock, a little on: past half a minute.
            if let Some(until) = own_status(&mut s).as_mut().and_then(|st| st.until.as_mut()) {
                *until += 900_000;
            }
            let current = own_status(&mut s).clone().unwrap();
            let opened = ops::opened(&current, ops::sent_status().as_ref(), false, now).unwrap();
            assert_eq!((opened.text.as_str(), opened.until), ("Обед", deadline));
            let kept = clearing_deadline(Clearing::At(opened.until.unwrap()), opened.until, now, |_| 0).unwrap();
            assert_eq!(kept, deadline);
            let again = CustomStatus {
                text: opened.text,
                ..lunch.clone()
            };
            let (_, sent, _) = ops::send_now_with(&mut s, ops::StatusChange::Custom(Some(again), kept), now, words);
            assert_eq!(sent.unwrap().text, told);
        }
    }

    /// "Recent" keeps its choice only for the current status saved as it opened or during a pause;
    /// a deadline the user chose, or a status the user changed, goes in as it is.
    #[test]
    fn a_chosen_deadline_goes_into_recent_as_chosen() {
        let kept = Clearing::At(1_798_000_000_000_000);
        assert!(keeps_recent_choice(false, false, false, kept));
        assert!(!keeps_recent_choice(false, false, true, kept));
        assert!(!keeps_recent_choice(false, true, false, kept));
        assert!(!keeps_recent_choice(
            false,
            false,
            false,
            Clearing::After(ClearAfter::Never)
        ));
        // During a pause the locked list keeps it, a suggestion or "Recent" chosen does not.
        assert!(keeps_recent_choice(
            true,
            false,
            true,
            Clearing::After(ClearAfter::Hour1)
        ));
        assert!(!keeps_recent_choice(
            true,
            true,
            false,
            Clearing::After(ClearAfter::Min30)
        ));
    }

    #[test]
    fn this_week_ends_with_friday_or_at_the_weekend_with_sunday() {
        // Sunday 0 … Saturday 6: to the midnight after Friday, after Sunday at the weekend.
        let ends: Vec<i32> = (0..7).map(days_to_week_end).collect();
        assert_eq!(ends, [1, 5, 4, 3, 2, 1, 2]);
    }

    #[test]
    fn a_chosen_time_starts_on_the_half_hour_at_least_30_minutes_on() {
        assert_eq!(first_half_hour(10, 0, 0), 10 * 60 + 30);
        assert_eq!(first_half_hour(10, 0, 1), 11 * 60);
        assert_eq!(first_half_hour(10, 14, 0), 11 * 60);
        assert_eq!(first_half_hour(10, 30, 0), 11 * 60);
        assert_eq!(first_half_hour(23, 45, 0), 24 * 60 + 30);
    }

    /// The × of a row of "Recent" takes out only that status, the others keep their order.
    #[test]
    fn a_status_taken_out_of_recent_leaves_the_others() {
        let status = |e: &str, t: &str| RecentStatus {
            emoji: e.into(),
            text: t.into(),
            clear: ClearAfter::Never,
            until: None,
        };
        let mut list = vec![
            status("🍔", "Обед"),
            status("🚗", "В дороге"),
            status("🍔", "Обед поздний"),
            status("🥗", "Обед"),
        ];
        forget_status(&mut list, "🍔", "Обед");
        assert_eq!(
            list,
            vec![
                status("🚗", "В дороге"),
                status("🍔", "Обед поздний"),
                status("🥗", "Обед")
            ]
        );
        forget_status(&mut list, "🏠", "Дома");
        assert_eq!(list.len(), 3);
        // A save begun before the taking out does not bring the status back; one begun after does.
        let since = forget_count();
        note_forgotten("🚗", "В дороге");
        assert!(forgotten_since(&status("🚗", "В дороге"), since));
        assert!(!forgotten_since(&status("🍔", "Обед поздний"), since));
        assert!(!forgotten_since(&status("🚗", "В дороге"), forget_count()));
    }

    #[test]
    fn a_fraction_of_a_second_left_counts_as_one() {
        assert_eq!(seconds_to(3_000_001, 1_000_000), 3);
        assert_eq!(seconds_to(1_000_000, 2_000_000), 0);
    }
}
