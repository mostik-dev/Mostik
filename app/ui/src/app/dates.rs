//! Jumping to a date, as in Slack: the "Jump to…" menu of a day pill in the feed, the calendar of
//! "Jump to a specific date", and the button back to the latest messages.

use leptos::prelude::*;
use mostik_core::Timestamp;

use crate::i18n::tr;
use crate::icons::{I, Icon};
use crate::modal::Modal;
use crate::{ops, time};

use super::state::{Ctx, close_menus, ctx};

/// The day pill's menu: "Today", "Yesterday", "Last week", "Last month", "The very beginning"
/// and the calendar, opened on the month of `day`.
pub(super) fn day_menu_items(c: Ctx, day: Timestamp) -> impl IntoView {
    let go = move |from: fn() -> Option<Timestamp>| {
        move |_| {
            close_menus(c);
            ops::jump_to_date(c, c.current.get_untracked(), from());
        }
    };
    view! {
        <div class="menu-label">{tr().jump_to}</div>
        <button on:click=go(|| Some(time::days_ago(0)))>{tr().today}</button>
        <button on:click=go(|| Some(time::days_ago(1)))>{tr().yesterday}</button>
        <button on:click=go(|| Some(time::days_ago(7)))>{tr().jump_last_week}</button>
        <button on:click=go(|| Some(time::month_ago()))>{tr().jump_last_month}</button>
        <button on:click=go(|| None)>{tr().jump_beginning}</button>
        <div class="menu-sep"></div>
        <button on:click=move |_| {
            close_menus(c);
            c.date_picker.set(Some(day));
        }>{tr().jump_to_date}</button>
    }
}

/// "Jump to a specific date": a month of days to pick from, opened on the month of `initial`
/// with its day marked. Days after today cannot be picked.
#[component]
pub(super) fn DatePickerDialog(initial: Timestamp) -> impl IntoView {
    let c = ctx();
    let marked = time::ymd(initial);
    let today = time::today();
    let month = RwSignal::new((marked.0, marked.1));
    let close = move || c.date_picker.set(None);
    let shift = move |by: i32| {
        month.update(|(y, m)| {
            let n = *y * 12 + *m + by;
            (*y, *m) = (n.div_euclid(12), n.rem_euclid(12));
        })
    };
    // Monday first unless the user chose Sunday in "Language & region", whatever the language.
    let from_sunday = move || c.settings.with(|s| s.week_from_sunday);
    let weekdays = move || {
        let mut w = tr().weekdays_short.to_vec();
        if from_sunday() {
            w.rotate_right(1);
        }
        w
    };
    let days = move || {
        let (y, m) = month.get();
        time::month_cells(time::first_weekday(y, m), time::days_in_month(y, m), from_sunday())
            .into_iter()
            .map(|cell| {
                let Some(d) = cell else {
                    return view! { <span></span> }.into_any();
                };
                let date = (y, m, d);
                view! {
                    <button class="cal-day" class:today={date == today} class:marked={date == marked}
                        disabled={date > today}
                        on:click=move |_| {
                            close();
                            ops::jump_to_date(c, c.current.get_untracked(), Some(time::local_midnight(y, m, d)));
                        }>
                        {d}
                    </button>
                }
                .into_any()
            })
            .collect_view()
    };
    view! {
        <Modal class="date-picker" on_close=Callback::new(move |_| close())>
            <header>
                <h2>{tr().jump_date_title}</h2>
                <button class="icon-btn" title=tr().close on:click=move |_| close()>
                    <Icon icon=I::X/>
                </button>
            </header>
            <div class="cal-nav">
                <button class="icon-btn" title=tr().prev_month on:click=move |_| shift(-1)>
                    <Icon icon=I::ChevronLeft size=18/>
                </button>
                <span class="cal-month">
                    {move || {
                        let (y, m) = month.get();
                        format!("{} {y}", tr().months[m as usize])
                    }}
                </span>
                <button class="icon-btn" title=tr().next_month
                    disabled=move || { month.get() >= (today.0, today.1) }
                    on:click=move |_| shift(1)>
                    <Icon icon=I::ChevronRight size=18/>
                </button>
            </div>
            <div class="cal-grid">
                {move || weekdays().into_iter().map(|w| view! { <span class="cal-weekday">{w}</span> }).collect_view()}
                {days}
            </div>
        </Modal>
    }
}

/// Over the feed of the current chat: a spinner while a jump to a date is asked for and, while
/// the feed shows a date jumped to, "Jump to recent messages" (with how many came meanwhile), as
/// in Slack.
#[component]
pub(super) fn JumpBar(stretch: Memo<bool>) -> impl IntoView {
    let c = ctx();
    let jumping = move || c.jumping.with(|j| j.as_ref() == Some(&c.current.get()));
    let fresh = Memo::new(move |_| {
        let id = c.current.get();
        c.snap.with(|s| s.chat(&id).map_or(0, |ch| ch.unread))
    });
    view! {
        <Show when=jumping>
            <div class="jump-progress">
                <div class="spinner small"></div>
                <span>{tr().loading}</span>
            </div>
        </Show>
        <Show when=move || stretch.get()>
            <button class="jump-recent" on:click=move |_| ops::jump_to_recent(c)>
                <Icon icon=I::ChevronDown size=16/>
                <span>
                    {move || match fresh.get() {
                        0 => tr().jump_to_recent.to_owned(),
                        n => tr().new_messages(n),
                    }}
                </span>
            </button>
        </Show>
    }
}
