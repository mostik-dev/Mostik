//! "Send later", as in Slack: the arrow next to Send and its menu, the line above the field of a
//! chat with scheduled messages, "Scheduled" in "Drafts & sent", and the dialogs of a custom time,
//! a new text and deleting. Telemost keeps the messages (`ops::scheduled`).

use std::time::Duration;

use leptos::prelude::*;
use leptos::task::spawn_local;
use leptos::{ev, html};
use mostik_core::scheduled::{self as sched, Day, ScheduledId, ScheduledMessage};
use mostik_core::*;

use crate::i18n::tr;
use crate::icons::{I, Icon};
use crate::modal::Modal;
use crate::ops::{self, scheduled as later};
use crate::time;

use super::ViewMode;
use super::avatar::{Avatar, Mark, chat_face, display_title, kind_icon};
use super::state::{Ctx, CtxMenu, CtxTarget, DraftsTab, SchedulePick, close_menus, ctx};

/// The arrow next to Send, in the field of a chat (the web client does not schedule in threads).
/// Waits, as Send does, while the field has nothing to send; with files only, `only_files` says
/// why.
pub(super) fn send_later_button(
    c: Ctx,
    idle: impl Fn() -> bool + Send + Sync + 'static,
    only_files: impl Fn() -> bool + Send + Sync + 'static,
) -> impl IntoView {
    let open = move || {
        c.ctx_menu.with(|m| {
            matches!(
                m,
                Some(CtxMenu {
                    target: CtxTarget::SendLater(_),
                    ..
                })
            )
        })
    };
    view! {
        <button class="send-later" class:open=open disabled=idle
            title=move || if only_files() { tr().schedule_no_files } else { tr().send_later }
            on:mousedown=|e: ev::MouseEvent| { e.stop_propagation(); e.prevent_default(); }
            on:click=move |e| {
                if open() {
                    return close_menus(c);
                }
                let Some(el) = e
                    .current_target()
                    .and_then(|t| wasm_bindgen::JsCast::dyn_into::<web_sys::Element>(t).ok())
                else {
                    return;
                };
                let r = el.get_bounding_client_rect();
                c.ctx_menu.set(Some(CtxMenu {
                    x: r.right(),
                    y: r.top() - 4.0,
                    target: CtxTarget::SendLater(c.current.get_untracked()),
                }));
            }>
            <Icon icon=I::ChevronDown size=14/>
        </button>
    }
}

/// The menu of the arrow: "Tomorrow at 9:00", "Monday at 9:00" and a custom time. The day is
/// taken again on the click: a menu left open past midnight does not go to a day passed. Files do
/// not go later yet: with attachments the field is to be sent now.
pub(super) fn send_later_items(c: Ctx, chat: ChatId) -> impl IntoView {
    let at = (sched::PRESET_HOUR, 0);
    let label = |day: Day| later::when(day, at).map_or_else(|_| format!("{:02}:00", at.0), time::hm);
    let [tomorrow, monday] = later::preset_days();
    let files = ops::has_attachments(c, &chat, None);
    let go = {
        let chat = chat.clone();
        move |which: usize| {
            let chat = chat.clone();
            move |_| {
                close_menus(c);
                match later::when(later::preset_days()[which], at) {
                    Ok(when) => later::schedule_field(c, chat.clone(), when),
                    Err(why) => ops::report(c, later::bad_time(why).to_owned()),
                }
            }
        }
    };
    view! {
        <div class="menu-label">{tr().send_later}</div>
        {files.then(|| view! { <div class="menu-note">{tr().schedule_no_files}</div> })}
        <button disabled=files on:click=go(0)>{tr().send_tomorrow(&label(tomorrow))}</button>
        <button disabled=files on:click=go(1)>{tr().send_monday(&label(monday))}</button>
        <div class="menu-sep"></div>
        <button disabled=files on:click=move |_| {
            close_menus(c);
            c.schedule_pick.set(Some(SchedulePick::Field(chat.clone())));
        }>{tr().custom_time}</button>
    }
}

/// Esc closes the topmost of the dialogs of scheduled messages, before anything under them (the
/// reply of the field the message is scheduled from stays). Returns whether one was open.
pub(super) fn close_dialog(c: Ctx) -> bool {
    if c.scheduled_delete.with_untracked(Option::is_some) {
        c.scheduled_delete.set(None);
    } else if c.scheduled_edit.with_untracked(Option::is_some) {
        c.scheduled_edit.set(None);
    } else if c.schedule_pick.with_untracked(Option::is_some) {
        c.schedule_pick.set(None);
    } else {
        return false;
    }
    true
}

/// Another chat is open: the menu and the dialog of "Send later" opened for a chat's field close,
/// unless it is `current`.
pub(super) fn left_for(c: Ctx, current: &ChatId) {
    let elsewhere = |chat: &ChatId| chat != current;
    if c.ctx_menu.with_untracked(|m| {
        m.as_ref()
            .is_some_and(|m| matches!(&m.target, CtxTarget::SendLater(chat) if elsewhere(chat)))
    }) {
        close_menus(c);
    }
    if c.schedule_pick
        .with_untracked(|p| matches!(p, Some(SchedulePick::Field(chat)) if elsewhere(chat)))
    {
        c.schedule_pick.set(None);
    }
}

/// Whether the menu of "Send later" is open: Enter does not send then.
pub(super) fn menu_open(c: Ctx) -> bool {
    c.ctx_menu
        .with_untracked(|m| m.as_ref().is_some_and(|m| matches!(m.target, CtxTarget::SendLater(_))))
}

/// Opens "Scheduled" in "Drafts & sent".
fn open_scheduled(c: Ctx) {
    c.drafts_tab.set(DraftsTab::Scheduled);
    ops::show_page(c, ViewMode::Drafts);
}

/// The grey line above the field of a chat with scheduled messages, as in Slack: how many, and
/// "See all". Asked for as the chat opens.
#[component]
pub(super) fn ScheduledPlate() -> impl IntoView {
    let c = ctx();
    Effect::new(move |_| {
        let chat = c.current.get();
        later::load_hint(c, chat);
    });
    let hint = Memo::new(move |_| {
        let chat = c.current.get();
        c.scheduled.with(|s| s.hints.get(&chat).copied())
    });
    move || {
        hint.get().filter(|h| h.count > 0 && later::offered(c)).map(|h| {
            view! {
                <div class="scheduled-plate">
                    <Icon icon=I::Clock size=14/>
                    <span>{tr().scheduled_count(h.count)}</span>
                    {h.failed.then(|| view! { <span class="scheduled-failed">{tr().scheduled_some_failed}</span> })}
                    <button class="link" on:click=move |_| open_scheduled(c)>{tr().see_all}</button>
                </div>
            }
        })
    }
}

/// The messages "Scheduled" shows, by the time they go: of every chat seen with some, and of the
/// chats found while it is open.
#[component]
pub(super) fn ScheduledList() -> impl IntoView {
    let c = ctx();
    later::open_list(c);
    on_cleanup(move || later::close_list(c));
    // Keyed by chat and id: a row stays with its message when others come or go before it,
    // and its buttons act on it only.
    let list = Memo::new(move |_| {
        c.scheduled.with(|s| {
            let all = s.all().into_iter();
            all.map(|m| (m.chat_id.clone(), m.id.clone())).collect::<Vec<_>>()
        })
    });
    let loading = Memo::new(move |_| c.scheduled.with(|s| !s.loading.is_empty()));
    let failures = Memo::new(move |_| {
        c.scheduled.with(|s| {
            let mut failed: Vec<(ChatId, String)> = s.load_failed.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
            failed.sort();
            failed
        })
    });
    let problems = move || {
        failures.get().into_iter().map(|(chat, why)| {
            let title = c.snap.with(|s| s.chat(&chat).map(|ch| display_title(s, ch))).unwrap_or_else(|| chat.0.clone());
            view! {
                <div class="scheduled-problem">
                    <span>{format!("{} ({title}): {why}", tr().scheduled_load_failed)}</span>
                    <button class="btn small" on:click=move |_| later::load_list(c, chat.clone())>{tr().retry}</button>
                </div>
            }
        }).collect_view()
    };
    let go = move |id: ChatId| {
        c.view.set(ViewMode::Home);
        ops::open_chat(c, id);
    };
    let empty = Memo::new(move |_| list.with(Vec::is_empty));
    move || {
        if empty.get() {
            if loading.get() {
                return view! { {problems} <div class="empty-state"><p>{tr().scheduled_loading}</p></div> }.into_any();
            }
            return view! {
                {problems}
                <div class="empty-state">
                    <h3>{tr().no_scheduled}</h3>
                    <p>{tr().no_scheduled_hint}</p>
                    <p class="scheduled-where">{tr().scheduled_where}</p>
                </div>
            }
            .into_any();
        }
        let row = move |(chat, id): (ChatId, ScheduledId)| {
            let m = Memo::new(move |_| c.scheduled.with(|s| s.message(&chat, &id)));
            move || m.get().map(|m| scheduled_row(c, m, go))
        };
        let rows = view! { <For each=move || list.get() key=|k| k.clone() children=row/> };
        view! {
            {problems}
            {rows}
            <p class="scheduled-where">{tr().scheduled_where}</p>
        }
        .into_any()
    }
}

/// A row of "Scheduled": message `m`, with its actions.
fn scheduled_row(c: Ctx, m: ScheduledMessage, go: impl Fn(ChatId) + Copy + Send + Sync + 'static) -> impl IntoView {
    let (title, face, kind) = c.snap.with(|s| match s.chat(&m.chat_id) {
        Some(ch) => (display_title(s, ch), chat_face(s, ch), Some(Mark::of(ch))),
        None => (m.chat_id.0.clone(), None, None),
    });
    let text = c.snap.with(|s| s.plain(&m.text));
    let text = match (text.trim().is_empty(), m.attachments) {
        (true, true) => tr().with_attachments.to_owned(),
        _ => text,
    };
    let fixed = m.attachments;
    let busy = {
        let id = m.id.clone();
        move || c.scheduled.with(|s| s.busy.contains(&id))
    };
    let chat = m.chat_id.clone();
    let (edit, moved, now, gone) = (m.clone(), m.clone(), m.clone(), m.clone());
    view! {
        <div class="draft-row scheduled-row" class:failed=m.failed on:click=move |_| go(chat.clone())>
            <span>{match (face, kind) {
                (Some(u), _) => view! { <Avatar user=u size=36/> }.into_any(),
                (None, Some(kind)) => view! { <span class="draft-kind">{kind_icon(&kind, 18)}</span> }.into_any(),
                (None, None) => view! { <span class="draft-kind"><Icon icon=I::Clock size=18/></span> }.into_any(),
            }}</span>
            <span class="dm-body">
                <span class="dm-top">
                    <span class="dm-name">{title}</span>
                    <span class="dm-time"><Icon icon=I::Clock size=12/>{time::when_ahead(m.send_at)}</span>
                    {m.important.then(|| view! { <span class="scheduled-mark" title=tr().send_important><Icon icon=I::Bookmark size=12/></span> })}
                    {m.silent.then(|| view! { <span class="scheduled-mark" title=tr().send_silent><Icon icon=I::BellOff size=12/></span> })}
                </span>
                <span class="dm-preview">{text}</span>
            </span>
            {m.failed.then(|| view! { <span class="out-status failed">{tr().not_sent_in_time}</span> })}
            <span class="scheduled-actions">
                <button class="icon-btn" title=if fixed { tr().text_fixed } else { tr().edit_text }
                    disabled={ let busy = busy.clone(); move || fixed || busy() } on:click=move |e| {
                    e.stop_propagation();
                    c.scheduled_edit.set(Some(edit.clone()));
                }><Icon icon=I::Pencil size=16/></button>
                <button class="icon-btn" title=tr().reschedule disabled=busy.clone() on:click=move |e| {
                    e.stop_propagation();
                    c.schedule_pick.set(Some(SchedulePick::Move(moved.clone())));
                }><Icon icon=I::Clock size=16/></button>
                <button class="icon-btn" title=tr().send_now disabled=busy.clone() on:click=move |e| {
                    e.stop_propagation();
                    later::send_now(c, now.clone());
                }><Icon icon=I::Send size=16/></button>
                <button class="icon-btn" title=tr().delete disabled=busy on:click=move |e| {
                    e.stop_propagation();
                    c.scheduled_delete.set(Some(gone.clone()));
                }><Icon icon=I::Trash size=16/></button>
            </span>
        </div>
    }
}

/// `HH:MM` for the time field, whatever the clock format of the interface.
fn hh_mm((h, m): (u32, u32)) -> String {
    format!("{h:02}:{m:02}")
}

/// What the custom time dialog starts with: the message's time when moving one, otherwise half an
/// hour on, to ten minutes, as in the web client.
fn first_time(pick: &SchedulePick) -> (Day, (u32, u32)) {
    match pick {
        SchedulePick::Move(m) => later::local_day(m.send_at),
        SchedulePick::Field(_) => {
            let soon = (js_sys::Date::now() + 30.0 * 60_000.0) / 600_000.0;
            later::local_day((soon.ceil() * 600_000.0 * 1000.0) as Timestamp)
        }
    }
}

/// "Custom time…" and "Reschedule": a day of a small calendar, today up to a year ahead, and the
/// time. A minimal one of its own: once the shared `Calendar` of `dates.rs` (with days ahead) is
/// there, it takes the place of the grid.
#[component]
pub(super) fn ScheduleDialog(pick: SchedulePick) -> impl IntoView {
    let c = ctx();
    let close = move || c.schedule_pick.set(None);
    let (start_day, start_at) = first_time(&pick);
    let today = later::today();
    let last = sched::last_day(today);
    let day = RwSignal::new(Some(start_day));
    let month = RwSignal::new((start_day.year, start_day.month));
    let at = RwSignal::new(hh_mm(start_at));
    let shift = move |by: i32| {
        let (shown, kept) = shifted(month.get_untracked(), by, day.get_untracked());
        month.set(shown);
        day.set(kept);
    };
    // The moment to send at, or why the time cannot be picked, against the clock as it is now.
    let chosen = move || {
        let day = day.get().ok_or(tr().pick_day)?;
        let hm = sched::parse_hm(&at.get()).ok_or(tr().time_format)?;
        later::when(day, hm).map_err(later::bad_time)
    };
    let problem = move || chosen().err();
    let confirm = {
        let pick = pick.clone();
        move || {
            let Ok(when) = chosen() else {
                return;
            };
            close();
            match pick.clone() {
                SchedulePick::Field(chat) => later::schedule_field(c, chat, when),
                SchedulePick::Move(m) => later::reschedule(c, m, when),
            }
        }
    };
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
        let m0 = m as i32 - 1;
        time::month_cells(time::first_weekday(y, m0), time::days_in_month(y, m0), from_sunday())
            .into_iter()
            .map(|cell| {
                let Some(d) = cell else {
                    return view! { <span></span> }.into_any();
                };
                let this = Day::new(y, m, d as u32);
                view! {
                    <button class="cal-day" class:today={this == today} class:marked=move || day.get() == Some(this)
                        disabled={ this < today || this > last }
                        on:click=move |_| day.set(Some(this))>
                        {d}
                    </button>
                }
                .into_any()
            })
            .collect_view()
    };
    let title = match pick {
        SchedulePick::Field(_) => tr().schedule_title,
        SchedulePick::Move(_) => tr().reschedule_title,
    };
    let button = match pick {
        SchedulePick::Field(_) => tr().schedule_btn,
        SchedulePick::Move(_) => tr().reschedule,
    };
    let on_enter = {
        let confirm = confirm.clone();
        move |e: ev::KeyboardEvent| {
            if e.key() == "Enter" {
                e.prevent_default();
                confirm();
            }
        }
    };
    view! {
        <Modal class="date-picker schedule-picker" on_close=Callback::new(move |_| close())>
            <header>
                <h2>{title}</h2>
                <button class="icon-btn" title=tr().close on:click=move |_| close()>
                    <Icon icon=I::X/>
                </button>
            </header>
            <div class="cal-nav">
                <button class="icon-btn" title=tr().prev_month
                    disabled=move || { month.get() <= (today.year, today.month) }
                    on:click=move |_| shift(-1)>
                    <Icon icon=I::ChevronLeft size=18/>
                </button>
                <span class="cal-month">
                    {move || {
                        let (y, m) = month.get();
                        format!("{} {y}", tr().months[m as usize - 1])
                    }}
                </span>
                <button class="icon-btn" title=tr().next_month
                    disabled=move || { month.get() >= (last.year, last.month) }
                    on:click=move |_| shift(1)>
                    <Icon icon=I::ChevronRight size=18/>
                </button>
            </div>
            <div class="cal-grid">
                {move || weekdays().into_iter().map(|w| view! { <span class="cal-weekday">{w}</span> }).collect_view()}
                {days}
            </div>
            <label class="schedule-time">
                <span>{tr().time_label}</span>
                <input class="text-input" type="text" inputmode="numeric" maxlength="5" placeholder="09:00" prop:value=move || at.get()
                    on:input=move |e| at.set(event_target_value(&e)) on:keydown=on_enter/>
            </label>
            <p class="schedule-problem">{problem}</p>
            <div class="modal-actions">
                <button class="btn" on:click=move |_| close()>{tr().cancel}</button>
                <button class="btn primary" disabled=move || problem().is_some() on:click=move |_| confirm()>{button}</button>
            </div>
        </Modal>
    }
}

/// The month `by` months from `month`, and the day picked if it is in it: a day of a month not
/// shown is not picked unseen.
fn shifted(month: (i32, u32), by: i32, day: Option<Day>) -> ((i32, u32), Option<Day>) {
    let n = month.0 * 12 + month.1 as i32 - 1 + by;
    let shown = (n.div_euclid(12), n.rem_euclid(12) as u32 + 1);
    (shown, day.filter(|d| (d.year, d.month) == shown))
}

/// "Edit text" of a scheduled message, with mentions by name. It closes once Telemost has the new
/// text; on a failure it stays open with the text as typed and says why.
#[component]
pub(super) fn ScheduledTextDialog(msg: ScheduledMessage) -> impl IntoView {
    let c = ctx();
    let close = move || c.scheduled_edit.set(None);
    let text = RwSignal::new(later::editable_text(c, &msg));
    let saving = RwSignal::new(false);
    let problem: RwSignal<Option<String>> = RwSignal::new(None);
    // Closed and opened again meanwhile, it is another editor, with its own number.
    let mine = c.scheduled.try_update(|s| s.open_editor()).unwrap_or_default();
    let save = move || {
        if saving.get_untracked() {
            return;
        }
        saving.set(true);
        problem.set(None);
        let m = msg.clone();
        spawn_local(async move {
            let result = later::change_text(c, m, text.get_untracked()).await;
            saving.try_set(false);
            match result {
                // Only this editor closes: another may have opened meanwhile.
                Ok(()) => {
                    if c.scheduled.try_with_untracked(|s| s.editor == mine) == Some(true)
                        && c.scheduled_edit.with_untracked(Option::is_some)
                    {
                        close();
                    }
                }
                Err(why) => {
                    problem.try_set(Some(format!("{}: {why}", tr().err_scheduled_text)));
                }
            }
        });
    };
    // The field gets focus right away, the caret after the text.
    let field = NodeRef::<html::Textarea>::new();
    Effect::new(move |_| {
        if let Some(el) = field.get() {
            // Once the value is in.
            set_timeout(
                move || {
                    let _ = el.focus();
                    let end = el.text_length();
                    let _ = el.set_selection_range(end, end);
                },
                Duration::ZERO,
            );
        }
    });
    view! {
        <Modal class="scheduled-text" on_close=Callback::new(move |_| close())>
            <header><h2>{tr().edit_scheduled_title}</h2></header>
            <textarea class="text-input area scheduled-input" rows="6" node_ref=field prop:value=move || text.get()
                disabled=move || saving.get()
                on:input=move |e| text.set(event_target_value(&e))></textarea>
            <p class="schedule-problem">{move || problem.get()}</p>
            <div class="modal-actions">
                <button class="btn" on:click=move |_| close()>{tr().cancel}</button>
                <button class="btn primary" disabled=move || saving.get() || text.with(|t| t.trim().is_empty())
                    on:click=move |_| save()>{tr().save}</button>
            </div>
        </Modal>
    }
}

/// "Delete" of a scheduled message, after a question, as for a message sent.
#[component]
pub(super) fn DeleteScheduledDialog(msg: ScheduledMessage) -> impl IntoView {
    let c = ctx();
    let close = move || c.scheduled_delete.set(None);
    let preview = c.snap.with_untracked(|s| s.plain(&msg.text));
    view! {
        <Modal class="message-preview-modal" on_close=Callback::new(move |_| close())>
            <header><h2>{tr().delete_scheduled_title}</h2></header>
            <p>{tr().delete_scheduled_warning}</p>
            {(!preview.trim().is_empty()).then(|| view! { <blockquote class="quote message-preview">{preview}</blockquote> })}
            <div class="modal-actions">
                <button class="btn" on:click=move |_| close()>{tr().cancel}</button>
                <button class="btn danger" on:click=move |_| {
                    later::delete(c, msg.clone());
                    close();
                }>{tr().delete}</button>
            </div>
        </Modal>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::drafts::{self, Draft, DraftKey};
    use crate::ops::ReplyTarget;

    /// The menu and the dialog of "Send later" belong to the chat they were opened in: another
    /// chat open closes them; the same one leaves them.
    #[test]
    fn send_later_closes_when_another_chat_opens() {
        let c = crate::ops::test_ctx();
        let (here, there) = (ChatId("0/0/here".into()), ChatId("0/0/there".into()));
        c.ctx_menu.set(Some(CtxMenu {
            x: 0.0,
            y: 0.0,
            target: CtxTarget::SendLater(here.clone()),
        }));
        c.schedule_pick.set(Some(SchedulePick::Field(here.clone())));
        left_for(c, &here);
        assert!(menu_open(c) && c.schedule_pick.with_untracked(Option::is_some));
        left_for(c, &there);
        assert!(!menu_open(c) && c.schedule_pick.with_untracked(Option::is_none));
    }

    /// Turning the month lets the day of the month left go; a day of the month shown stays.
    #[test]
    fn a_day_of_a_month_not_shown_is_not_picked() {
        let day = Some(Day::new(2027, 1, 15));
        assert_eq!(shifted((2027, 1), 1, day), ((2027, 2), None));
        assert_eq!(shifted((2027, 2), -1, day), ((2027, 1), day));
        assert_eq!(shifted((2026, 12), 1, day), ((2027, 1), day));
        assert_eq!(shifted((2027, 1), -1, None), ((2026, 12), None));
    }

    /// Escape closes the scheduling dialog alone: the reply of the field under it stays.
    #[test]
    fn escape_closes_the_scheduling_dialog_and_keeps_the_reply() {
        let c = crate::ops::test_ctx();
        let msg = mostik_core::mock::demo(1_794_300_000_000_000).messages.remove(0);
        let key = DraftKey::Chat(msg.chat_id.clone());
        let chat = msg.chat_id.clone();
        drafts::put(
            c,
            &key,
            Draft {
                text: "later".into(),
                reply: Some(ReplyTarget { msg, quote: None }),
                ..Draft::default()
            },
        );
        c.schedule_pick.set(Some(SchedulePick::Field(chat)));
        assert!(close_dialog(c));
        assert!(c.schedule_pick.with_untracked(Option::is_none));
        assert!(drafts::get(c, &key).reply.is_some());
        assert!(!close_dialog(c));
    }
}
