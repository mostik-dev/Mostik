//! The top bar, as in Slack: back and forward, history, search with its results, and "Update".

use std::time::Duration;

use futures_util::future::join;
use leptos::ev;
use leptos::html;
use leptos::prelude::*;
use leptos::task::spawn_local;
use mostik_core::*;

use crate::i18n::tr;
use crate::icons::{I, Icon};
use crate::keys::{self, Action};
use crate::{bridge, ops, time, word_forms};

use super::avatar::{Avatar, Mark, chat_face, display_title, kind_icon};
use super::dialogs::profile_face;
use super::org::org_name;
use super::state::ctx;
use super::titlebar::{WindowControls, draws_controls, is_custom};
use super::{scoped_window_listener, scoped_window_listener_capture};

/// How many messages the results show at most.
const MESSAGES_SHOWN: usize = 10;

/// Search result row.
#[derive(Clone, PartialEq)]
enum Hit {
    Chat(ChatId, String, Mark),
    Person(User),
    Message(Box<Message>, String),
}

impl Hit {
    /// What the result is, whatever its place in the list: results that come move it.
    fn key(&self) -> String {
        match self {
            Hit::Chat(id, _, _) => format!("c:{}", id.0),
            Hit::Person(u) => format!("p:{}", u.id.0),
            Hit::Message(m, _) => format!("m:{}:{}", m.chat_id.0, m.ts),
        }
    }
}

/// Of the result rows of a list, by what each is and where it is from the top of the list's view
/// to where it ends (`(key, top, bottom)`, in order), the one at the top of the view and how far
/// below the top it starts (less than zero: partly hidden above).
fn top_hit(rows: &[(String, f64, f64)]) -> Option<(String, f64)> {
    rows.iter()
        .find(|(_, _, bottom)| *bottom > 0.0)
        .map(|(key, top, _)| (key.clone(), *top))
}

#[component]
pub(super) fn TopBar() -> impl IntoView {
    let c = ctx();
    let input = NodeRef::<html::Input>::new();
    let open = RwSignal::new(false);
    let history_open = RwSignal::new(false);
    let selected = RwSignal::new(0usize);
    let hits: RwSignal<Vec<Hit>> = RwSignal::new(vec![]);
    // What found messages must be besides having the words: from whom, important.
    let filter: RwSignal<bridge::SearchFilter> = RwSignal::new(Default::default());
    // What the server found, kept while the results are closed: they open again as they were.
    let found: RwSignal<ops::Found> = RwSignal::new(Default::default());
    // How far the results are scrolled, and the result at the top of their view.
    let results_top = StoredValue::new(0);
    let results_at = StoredValue::new(None::<(String, f64)>);
    // The result to pick once the results are there again, by what it is.
    let pick = StoredValue::new(None::<String>);
    // When the results last closed by a press outside them, or by picking one in another chat.
    let left_at = StoredValue::new(None::<f64>);
    // Changes as a search comes back with its chat: the results go back to where they were scrolled.
    let back_to = RwSignal::new(0u64);
    // The search goes with the chat it was made in, as the rest of what a chat shows (see
    // `ops::Search`): leaving the chat keeps it, and coming back puts it back as it was, the results
    // open again if they were in use: open, or closed by the very press that went to another chat.
    Effect::new(move |prev: Option<ChatId>| {
        let id = c.current.get();
        if let Some(prev) = prev.filter(|prev| *prev != id) {
            let just_left = left_at
                .get_value()
                .is_some_and(|at| js_sys::Date::now() - at < LEFT_FROM_MS);
            let left = ops::Search {
                query: c.search.get_untracked(),
                filter: filter.get_untracked(),
                found: found.get_untracked(),
                selected: hits.with_untracked(|h| h.get(selected.get_untracked()).map(Hit::key)),
                top: results_top.get_value(),
                at: results_at.get_value(),
                open: open.get_untracked() || just_left,
            };
            ops::keep_search(c, &prev, left);
            let back = ops::take_search(&id).unwrap_or_default();
            left_at.set_value(None);
            results_top.set_value(back.top);
            results_at.set_value(back.at);
            pick.set_value(back.selected);
            c.search.set(back.query);
            filter.set(back.filter);
            found.set(back.found);
            selected.set(0);
            // Not under a dialog: Alt+← goes to another chat under Preferences too.
            open.set(back.open && !crate::modal::shown());
            back_to.update(|n| *n += 1);
        }
        id
    });
    let placeholder = move || tr().search_in(&org_name(c));
    // The quick switcher (Ctrl+K, Cmd+K on macOS), back and forward (Alt+← / Alt+→, Cmd+[ / Cmd+]
    // on macOS), as in Slack, or the keys the user gave them (see [`keys`]).
    scoped_window_listener(ev::keydown, move |e| {
        if keys::pressed(&e, Action::Search) {
            e.prevent_default();
            // Not under a dialog: the results would be hidden by it, with Enter and Esc still theirs.
            if crate::modal::shown() {
                return;
            }
            // The avatar menu goes, or it would cover the results.
            c.me_menu.set(false);
            if let Some(el) = input.get_untracked() {
                let _ = el.focus();
                // The query of a search before is there to go on with; typing begins a new one.
                el.select();
                open.set(true);
            }
        } else if e.key() == "Escape" && history_open.get_untracked() {
            history_open.set(false);
        } else if e.key() == "Escape" && open.get_untracked() {
            // Results open again with their chat, the field not in focus: in focus, it has Esc.
            open.set(false);
        } else if keys::pressed(&e, Action::Back) {
            e.prevent_default();
            ops::navigate(c, true);
        } else if keys::pressed(&e, Action::Forward) {
            e.prevent_default();
            ops::navigate(c, false);
        }
    });
    // Preferences opened (Ctrl+, goes with the search in focus) close the drop-downs: the dialog
    // covers them, and Esc must close it, not them under it.
    Effect::new(move |_| {
        if c.prefs.get() {
            open.set(false);
            history_open.set(false);
        }
    });
    // A click outside the search and history closes their drop-downs. Capture phase: the drag
    // region of the in-app title bar stops clicks before they bubble.
    scoped_window_listener_capture(ev::mousedown, move |e| {
        let inside = |sel: &str| {
            e.target()
                .and_then(|t| wasm_bindgen::JsCast::dyn_into::<web_sys::Element>(t).ok())
                .and_then(|el| el.closest(sel).ok().flatten())
                .is_some()
        };
        if !inside(".search-wrap") && open.get_untracked() {
            left_at.set_value(Some(js_sys::Date::now()));
            open.set(false);
        }
        if !inside(".history-wrap") {
            history_open.set(false);
        }
    });
    // A result picked: the search stays, to go back to. Picked in another chat, it stays with
    // this one, open.
    let activate = move |hit: Hit| {
        let here = c.current.get_untracked();
        // Not a chat the user is no longer in.
        let gone = |id: &ChatId| c.snap.with_untracked(|s| s.chat(id).is_none());
        if matches!(&hit, Hit::Chat(id, _, _) if gone(id)) || matches!(&hit, Hit::Message(m, _) if gone(&m.chat_id)) {
            return;
        }
        let away = match &hit {
            Hit::Chat(id, _, _) => *id != here,
            Hit::Person(_) => false,
            Hit::Message(m, _) => m.chat_id != here,
        };
        open.set(false);
        left_at.set_value(away.then(js_sys::Date::now));
        if let Some(el) = input.get_untracked() {
            let _ = el.blur();
        }
        match hit {
            Hit::Chat(id, _, _) => ops::open_chat(c, id),
            Hit::Person(u) => ops::open_profile(c, u.id),
            Hit::Message(m, _) => ops::jump_to_message(c, m.chat_id.clone(), m.ts, m.thread_parent),
        }
    };
    let on_key = move |e: ev::KeyboardEvent| {
        // Under a dialog (Tab reaches the field) Enter picks nothing hidden and Esc closes the dialog.
        if crate::modal::shown() {
            return;
        }
        // Closed results pick nothing: their hits may be of an earlier query, as one changed under
        // Preferences.
        let n = if open.get_untracked() {
            hits.with_untracked(Vec::len)
        } else {
            0
        };
        match e.key().as_str() {
            "Escape" => {
                e.stop_propagation();
                if c.search.with_untracked(String::is_empty) {
                    open.set(false);
                    filter.set(Default::default());
                    if let Some(el) = input.get_untracked() {
                        let _ = el.blur();
                    }
                } else {
                    c.search.set(String::new());
                }
            }
            "ArrowDown" if n > 0 => {
                e.prevent_default();
                selected.update(|i| *i = (*i + 1) % n);
            }
            "ArrowUp" if n > 0 => {
                e.prevent_default();
                selected.update(|i| *i = (*i + n - 1) % n);
            }
            "Enter" => {
                e.prevent_default();
                let hit = (n > 0).then(|| hits.with_untracked(|h| h.get(selected.get_untracked()).cloned()));
                if let Some(hit) = hit.flatten() {
                    activate(hit);
                }
            }
            _ => {}
        }
    };
    let hint = move |name: &'static str, action: Action| {
        move || format!("{name} ({})", c.settings.with(|s| keys::shown(&s.shortcuts, action)))
    };
    let can_back = move || c.nav_back.with(|v| !v.is_empty());
    let can_forward = move || c.nav_forward.with(|v| !v.is_empty());
    view! {
        <header class="topbar" data-tauri-drag-region=move || if is_custom(c) { "deep" } else { "false" }>
            <div class="topbar-nav">
                <button class="tb-btn" title=hint(tr().back, Action::Back) disabled=move || !can_back() on:click=move |_| ops::navigate(c, true)><Icon icon=I::ArrowLeft/></button>
                <button class="tb-btn" title=hint(tr().forward, Action::Forward) disabled=move || !can_forward() on:click=move |_| ops::navigate(c, false)><Icon icon=I::ArrowRight/></button>
                <div class="history-wrap">
                    <button class="tb-btn" class:active=move || history_open.get() title=tr().history
                        on:click=move |_| history_open.update(|v| *v = !*v)><Icon icon=I::Clock/></button>
                    <Show when=move || history_open.get()>
                        <HistoryMenu on_close=Callback::new(move |_| history_open.set(false))/>
                    </Show>
                </div>
            </div>
            <div class="search-wrap">
                <label class="search">
                    <Icon icon=I::Search size=15/>
                    <input
                        node_ref=input
                        placeholder=placeholder
                        prop:value=move || c.search.get()
                        on:focus=move |_| open.set(!crate::modal::shown())
                        on:input=move |e| { c.search.set(event_target_value(&e)); selected.set(0); open.set(!crate::modal::shown()); }
                        on:keydown=on_key
                    />
                    <span class="kbd">{move || c.settings.with(|s| keys::shown(&s.shortcuts, Action::Search)).replace('+', " ")}</span>
                </label>
                <Show when=move || open.get()>
                    <SearchResults hits=hits selected=selected filter=filter remote=found top=results_top at=results_at pick=pick back_to=back_to on_pick=Callback::new(activate)/>
                </Show>
            </div>
            <div class="topbar-right">
                <UpdateButton/>
                <button class="tb-btn" title=tr().about on:click=move |_| c.about.set(true)>
                    <Icon icon=I::Help/>
                </button>
                <Show when=move || draws_controls(c)>
                    <WindowControls/>
                </Show>
            </div>
        </header>
    }
}

/// How soon after the search results closed the chat the user goes to counts as gone to from
/// them: the press outside them that closes them is the click that opens another chat.
const LEFT_FROM_MS: f64 = 1000.0;

/// "Update" in the top bar, as in Slack: shown when a new release is out; a click installs it
/// and restarts the app. It turns to "Download", which opens the release, if a deb or rpm did not install.
#[component]
fn UpdateButton() -> impl IntoView {
    let c = ctx();
    move || {
        match c.update.get() {
        _ if !c.settings.with(|s| s.auto_update) => None,
        bridge::UpdateStatus::None | bridge::UpdateStatus::Unsupported => None,
        bridge::UpdateStatus::Available { version } => Some(
            view! {
                <button class="update-btn" title=tr().update_available(&version) on:click=move |_| ops::install_update(c)>
                    <Icon icon=I::Download size=15/>
                    {tr().update_button}
                </button>
            }
            .into_any(),
        ),
        bridge::UpdateStatus::Released { version } => Some(
            view! {
                <button class="update-btn" title=tr().update_released(&version) on:click=move |_| ops::open_release(c)>
                    <Icon icon=I::Download size=15/>
                    {tr().update_download}
                </button>
            }
            .into_any(),
        ),
        bridge::UpdateStatus::Installing { version, percent } => Some(
            view! {
                <button class="update-btn" disabled=true title=tr().update_available(&version)>
                    <span class="update-spinner"></span>
                    {tr().updating(percent)}
                </button>
            }
            .into_any(),
        ),
    }
    }
}

/// "History" in the top bar: recently opened chats.
#[component]
fn HistoryMenu(on_close: Callback<()>) -> impl IntoView {
    let c = ctx();
    let rows = move || {
        c.snap.with(|s| {
            c.recent
                .get()
                .into_iter()
                .filter_map(|id| {
                    s.chat(&id)
                        .map(|ch| (id, display_title(s, ch), Mark::of(ch), chat_face(s, ch)))
                })
                .collect::<Vec<_>>()
        })
    };
    view! {
        <div class="popover menu history-menu" data-tauri-drag-region="false">
            <div class="sr-title">{tr().recent_chats}</div>
            {move || {
                let list = rows();
                if list.is_empty() {
                    return view! { <div class="sr-empty">{tr().no_history}</div> }.into_any();
                }
                list.into_iter().map(|(id, title, kind, face)| view! {
                    <button class="sr-item" on:click=move |_| { on_close.run(()); ops::open_chat(c, id.clone()); }>
                        <span class="sr-icon">{match face {
                            Some(u) => view! { <Avatar user=u size=20/> }.into_any(),
                            None => kind_icon(&kind, 15),
                        }}</span>
                        <span>{title}</span>
                    </button>
                }).collect_view().into_any()
            }}
        </div>
    }
}

/// Most messages a search brings with an organization, and from each chat without one, as the backend
/// asks for them: one more may be there unasked.
const FOUND_MAX: usize = 100;
const FOUND_IN_CHAT_MAX: usize = 10;

/// Whether message `m`, found by a search, is not to be shown: `deleted` since, a reply of a thread
/// whose parent was, or of a chat the user is no longer in.
fn gone(s: &Snapshot, deleted: &std::collections::VecDeque<(ChatId, Timestamp)>, m: &Message) -> bool {
    let is_deleted = |ts| deleted.contains(&(m.chat_id.clone(), ts));
    s.chat(&m.chat_id).is_none() || is_deleted(m.ts) || m.thread_parent.is_some_and(is_deleted)
}

/// Messages with the words of `query`; if none of them is to be shown, those with other forms of them,
/// as they show (mentions by name), and whether more of those may be there than came. Those are not
/// asked for once the search is no longer `current`.
async fn search_messages(
    c: crate::app::Ctx,
    query: &str,
    chats: Vec<String>,
    org: Option<u64>,
    filter: bridge::SearchFilter,
    current: impl Fn() -> bool,
) -> (bridge::FoundMessages, bool) {
    let found = bridge::search_messages(query, chats.clone(), org, filter.clone()).await;
    let shown = c.snap.with_untracked(|s| {
        c.deleted
            .with_untracked(|d| found.messages.iter().any(|m| !gone(s, d, m)))
    });
    if shown || found.error.is_some() {
        return (found, false);
    }
    let forms = word_forms::Forms::new(query);
    let Some(wider) = forms.wider().filter(|_| current()) else {
        return (found, false);
    };
    let mut found = bridge::search_messages(&wider, chats, org, filter).await;
    let partial = match org {
        Some(_) => found.messages.len() >= FOUND_MAX,
        None => {
            let mut per_chat = std::collections::HashMap::<&ChatId, usize>::new();
            for m in &found.messages {
                *per_chat.entry(&m.chat_id).or_default() += 1;
            }
            per_chat.values().any(|n| *n >= FOUND_IN_CHAT_MAX)
        }
    };
    let mut names = c.snap.with_untracked(Snapshot::mention_names);
    let named = found.users.iter().filter(|u| u.has_name());
    names
        .ids
        .extend(named.map(|u| (u.id.0.clone(), u.display_name.clone())));
    names.with(|who| {
        found
            .messages
            .retain(|m| forms.in_text(&mostik_core::markup::plain(&m.text, who)))
    });
    (found, partial)
}

/// Results from the part that succeeded stay visible, but only a complete answer is cached.
#[derive(Debug)]
struct SearchFailure {
    reason: String,
    messages: Vec<Message>,
    people: Vec<User>,
}

fn search_answer(
    snap: RwSignal<Snapshot>,
    query: String,
    filter: bridge::SearchFilter,
    org: Option<u64>,
    (found, partial): (bridge::FoundMessages, bool),
    profiles: Result<Vec<UserProfile>, String>,
) -> Result<ops::Found, SearchFailure> {
    let bridge::FoundMessages { messages, users, error } = found;
    let (people, people_error) = match profiles {
        Ok(list) => (list.iter().map(profile_face).collect::<Vec<_>>(), None),
        Err(e) => (vec![], Some(e)),
    };
    if !users.is_empty() || !people.is_empty() {
        let found = users.into_iter().chain(people.iter().cloned()).collect();
        snap.try_maybe_update(|s| (s.learn_users(found), ()));
    }
    let failure = error
        .map(|e| (tr().err_search_messages, e))
        .or_else(|| people_error.map(|e| (tr().err_search, e)));
    if let Some((what, e)) = failure {
        return Err(SearchFailure {
            reason: format!("{what}: {}", ops::in_own_words(&e)),
            messages,
            people,
        });
    }
    Ok(ops::Found {
        query,
        filter,
        org,
        messages,
        people,
        partial,
    })
}

/// The search results. `remote`: the server results, messages from all chats and people from the
/// directory (app only), for the words and the filter they were asked with. `top`: how far the
/// results are scrolled, kept as they close; `back_to` changes as a search comes back with its
/// chat, to be scrolled there again.
#[component]
fn SearchResults(
    hits: RwSignal<Vec<Hit>>,
    selected: RwSignal<usize>,
    filter: RwSignal<bridge::SearchFilter>,
    remote: RwSignal<ops::Found>,
    top: StoredValue<i32>,
    at: StoredValue<Option<(String, f64)>>,
    pick: StoredValue<Option<String>>,
    back_to: RwSignal<u64>,
    on_pick: Callback<Hit>,
) -> impl IntoView {
    let c = ctx();
    let results = NodeRef::<html::Div>::new();
    // Back where they were scrolled as they open, and as a search comes back with its chat while
    // they are open: once the rows are there.
    Effect::new(move |_| {
        back_to.track();
        request_animation_frame(move || {
            let Some(el) = results.try_get_untracked().flatten() else {
                return;
            };
            // The result that was at the top, where it was; else as far down as it was.
            let row = at.try_get_value().flatten().and_then(|(key, offset)| {
                let row = el.query_selector(&format!("[data-hit=\"{key}\"]")).ok()??;
                Some(row.get_bounding_client_rect().top() - el.get_bounding_client_rect().top() - offset)
            });
            match row {
                Some(shift) => el.set_scroll_top(el.scroll_top() + shift.round() as i32),
                None => el.set_scroll_top(top.try_get_value().unwrap_or(0)),
            }
        });
    });
    let loading = RwSignal::new(false);
    let failed = RwSignal::new(None::<SearchFailure>);
    let retry = Trigger::new();
    let seq = RwSignal::new(0u32);
    // Where the pointer last was, anywhere in the window. Results that come in move rows under a resting pointer,
    // and WebKit tells the row under it as if the mouse moved: only a pointer that did move picks a row. A row
    // hears of a move before the window does, so it compares with the place before it.
    let pointer: StoredValue<Option<(i32, i32)>> = StoredValue::new(None);
    super::scoped_window_listener(ev::mousemove, move |e| {
        pointer.set_value(Some((e.screen_x(), e.screen_y())))
    });
    Effect::new(move |_| {
        retry.track();
        failed.set(None);
        let q = c.search.get().trim().to_owned();
        let f = filter.get();
        // Whatever changes (the words, the filter, the chat the search is of, the organization),
        // an answer asked for before is not taken.
        let chat = c.current.get();
        c.org_now.track();
        let org = super::org::search_org(c);
        let n = seq.get_untracked() + 1;
        seq.set(n);
        // A filter alone is a search too: all the important messages. Not asked again when the
        // results open again on what was found.
        let answered = remote.with_untracked(|r| r.answers(&q, &f, org) && !r.partial);
        if !c.live || (q.chars().count() < 2 && f.is_empty()) || answered {
            loading.set(false);
            return;
        }
        loading.set(true);
        // The search may close before the timer fires or the answer comes: its signals are gone then.
        set_timeout(
            move || {
                if seq.try_get_untracked() != Some(n) {
                    return;
                }
                spawn_local(async move {
                    // Without an organization the server searches one chat at a time: the current
                    // one and the most recent ones.
                    let chats: Vec<String> = c.snap.with_untracked(|s| {
                        let cur = c.current.get_untracked();
                        let mut list: Vec<&Chat> = s.chats.iter().filter(|ch| ch.id != cur).collect();
                        list.sort_by_key(|ch| std::cmp::Reverse(ch.last_ts));
                        std::iter::once(cur.0)
                            .chain(list.into_iter().map(|ch| ch.id.0.clone()))
                            .filter(|id| !id.is_empty())
                            .take(20)
                            .collect()
                    });
                    // People are found by name, not by a filter.
                    let people = async {
                        match q.chars().count() >= 2 && f.is_empty() {
                            true => bridge::search_people(&q, None).await,
                            false => Ok(vec![]),
                        }
                    };
                    // Not after the words, the chat or the organization have changed, or the search has closed.
                    let current = move || {
                        seq.try_get_untracked() == Some(n)
                            && c.current.with_untracked(|cur| *cur == chat)
                            && super::org::search_org(c) == org
                    };
                    let messages = search_messages(c, &q, chats, org, f.clone(), current.clone());
                    let (found, people) = join(messages, people).await;
                    if !current() {
                        return;
                    }
                    match search_answer(c.snap, q, f, org, found, people) {
                        Ok(answer) => remote.set(answer),
                        Err(e) => failed.set(Some(e)),
                    }
                    loading.try_set(false);
                });
            },
            Duration::from_millis(300),
        );
    });
    Effect::new(move |_| {
        let q = c.search.get().trim().to_lowercase();
        let f = filter.get();
        if q.is_empty() && f.is_empty() {
            return hits.set(vec![]);
        }
        c.org_now.track();
        let org = super::org::search_org(c);
        let passes =
            |m: &Message| (!f.important || m.important) && f.sender.as_ref().is_none_or(|who| &m.author == who);
        // Not one deleted since, nor a reply of a thread whose parent was, nor one of a chat the
        // user is no longer in.
        let gone = |s: &Snapshot, m: &Message| c.deleted.with(|d| gone(s, d, m));
        let list = c.snap.with(|s| {
            // Chats and people are found by name: not with a filter on.
            let by_name = f.is_empty();
            let mut out: Vec<Hit> = s
                .chats
                .iter()
                .filter(|ch| by_name && !matches!(ch.kind, ChatKind::Direct { .. }))
                .map(|ch| (ch.id.clone(), display_title(s, ch), Mark::of(ch)))
                .filter(|(_, t, _)| t.to_lowercase().contains(&q))
                .take(6)
                .map(|(id, t, k)| Hit::Chat(id, t, k))
                .collect();
            let mut people: Vec<User> = s
                .users
                .iter()
                .filter(|u| by_name && !u.is_robot && u.display_name.to_lowercase().contains(&q))
                .cloned()
                .collect();
            let cached = remote.read();
            let partial = failed.read();
            let (extra_people, extra_messages) = match partial.as_ref() {
                Some(r) => (&r.people[..], &r.messages[..]),
                None if cached.answers(&q, &f, org) => (&cached.people[..], &cached.messages[..]),
                None => (&[][..], &[][..]),
            };
            for u in extra_people {
                if !people.iter().any(|p| p.id == u.id) {
                    people.push(u.clone());
                }
            }
            out.extend(people.into_iter().take(6).map(Hit::Person));
            // The latest that match, and no more: reading the text of every message takes long.
            let mut latest: Vec<&Message> = s.messages.iter().filter(|m| passes(m) && !gone(s, m)).collect();
            latest.sort_unstable_by_key(|m| std::cmp::Reverse(m.ts));
            let mut messages: Vec<Message> = s.mention_names().with(|who| {
                latest
                    .into_iter()
                    .filter(|m| mostik_core::markup::plain(&m.text, who).to_lowercase().contains(&q))
                    .take(MESSAGES_SHOWN)
                    .cloned()
                    .collect()
            });
            for m in extra_messages {
                if !gone(s, m) && !messages.iter().any(|x| x.chat_id == m.chat_id && x.ts == m.ts) {
                    messages.push(m.clone());
                }
            }
            messages.sort_by_key(|m| std::cmp::Reverse(m.ts));
            out.extend(messages.into_iter().take(MESSAGES_SHOWN).map(|m| {
                let chat = s.chat(&m.chat_id).map(|ch| display_title(s, ch)).unwrap_or_default();
                Hit::Message(Box::new(m), chat)
            }));
            out
        });
        // The result picked before the search came back with its chat, wherever it is now.
        if let Some(key) = pick.try_update_value(Option::take).flatten() {
            selected.set(list.iter().position(|h| h.key() == key).unwrap_or(0));
        } else if selected.get_untracked() >= list.len() {
            selected.set(0);
        }
        // The rows are built anew only for other results, not for every push: their faces would blink.
        if hits.with_untracked(|shown| *shown != list) {
            hits.set(list);
        }
    });
    let me = c.snap.with_untracked(|s| s.me.clone());
    // The filters above the results: important ones, one's own, from a person picked in the list.
    let chips = move || {
        let f = filter.get();
        let mine = f.sender.as_ref() == Some(&me);
        let other = f.sender.clone().filter(|who| who != &me).map(|who| {
            c.snap
                .with_untracked(|s| s.user(&who).map(|u| u.display_name.clone()))
                .unwrap_or_default()
        });
        let me = me.clone();
        view! {
            <div class="sr-filters" on:mousedown=|e: ev::MouseEvent| e.prevent_default()>
                <button class="sr-chip" class:on=f.important on:click=move |_| filter.update(|f| f.important = !f.important)>
                    <Icon icon=I::Bookmark size=12/>{tr().search_important}
                </button>
                <button class="sr-chip" class:on=mine on:click=move |_| {
                    let me = me.clone();
                    filter.update(|f| f.sender = if f.sender.as_ref() == Some(&me) { None } else { Some(me) });
                }>{tr().search_mine}</button>
                {other.map(|name| view! {
                    <button class="sr-chip on" title=tr().search_any_sender on:click=move |_| filter.update(|f| f.sender = None)>
                        {tr().search_from(&name)}<Icon icon=I::X size=12/>
                    </button>
                })}
            </div>
        }
    };
    // One scroll box for all that shows in it: it keeps where it is scrolled as the rows change.
    let rows = move || {
        let q = c.search.get();
        // Nothing asked yet: only the filters, so a search can start from one of them.
        if q.trim().is_empty() && filter.with(bridge::SearchFilter::is_empty) {
            return view! { <>{chips.clone()}</> }.into_any();
        }
        let list = hits.get();
        let mut last_kind = "";
        let rows = list
            .into_iter()
            .enumerate()
            .map(|(i, hit)| {
                let kind = match &hit { Hit::Chat(..) => "chat", Hit::Person(_) => "person", Hit::Message(..) => "msg" };
                let title = (kind != last_kind).then(|| {
                    let t = match kind { "chat" => tr().search_chats, "person" => tr().search_people, _ => tr().search_messages };
                    view! { <div class="sr-title">{t}</div> }
                });
                last_kind = kind;
                let picked = hit.clone();
                let body = match hit {
                    Hit::Chat(_, title, kind) => view! {
                        <span class="sr-icon">{kind_icon(&kind, 15)}</span><span>{title}</span>
                    }.into_any(),
                    Hit::Person(u) => {
                        let name = u.display_name.clone();
                        let title = u.title.clone().unwrap_or_default();
                        view! {
                            <span class="sr-icon"><Avatar user=u size=20 presence=true/></span>
                            <span>{name}</span><span class="sr-sub">{title}</span>
                        }.into_any()
                    }
                    Hit::Message(m, chat) => {
                        // The names in them may come later.
                        let who = m.author.clone();
                        let author = move || c.snap.with(|s| s.user(&who).map(|u| u.display_name.clone())).unwrap_or_default();
                        let at = m.ts;
                        let text = move || c.snap.with(|s| super::message::message_preview(s, &m)).chars().take(120).collect::<String>();
                        view! {
                            <span class="sr-msg-head"><span class="sr-chat">{chat}</span><span class="sr-sub">{author}" · "{time::relative(at)}</span></span>
                            <span class="sr-text">{text}</span>
                        }.into_any()
                    }
                };
                let cls = if kind == "msg" { "sr-item msg" } else { "sr-item" };
                // A person's messages: the search goes on with them as the sender, without the name.
                let from = match &picked {
                    Hit::Person(u) => Some(u.id.clone()),
                    _ => None,
                };
                let key = picked.key();
                let row = view! {
                    <button class=cls class:selected=move || selected.get() == i data-hit=key
                        on:mousemove=move |e: ev::MouseEvent| {
                            let at = (e.screen_x(), e.screen_y());
                            let moved = pointer.get_value().is_some_and(|was| was != at);
                            if moved && selected.get_untracked() != i {
                                selected.set(i);
                            }
                        }
                        on:click=move |_| on_pick.run(picked.clone())>{body}</button>
                };
                let row = match from {
                    Some(id) => view! {
                        <div class="sr-person">
                            {row}
                            <button class="sr-from" title=tr().search_from_title on:mousedown=|e: ev::MouseEvent| e.prevent_default()
                                on:click=move |_| {
                                    filter.update(|f| f.sender = Some(id.clone()));
                                    c.search.set(String::new());
                                }>{tr().search_messages}</button>
                        </div>
                    }.into_any(),
                    None => row.into_any(),
                };
                view! { {title}{row} }
            })
            .collect_view();
        let empty = hits.with(Vec::is_empty);
        view! {
            <>
                {chips.clone()}
                {move || failed.with(|f| f.as_ref().map(|e| view! {
                    <div class="sr-empty">
                        {e.reason.clone()}" "
                        <button class="link" on:mousedown=|e: ev::MouseEvent| e.prevent_default()
                            on:click=move |_| retry.notify()>{tr().retry}</button>
                    </div>
                }))}
                {rows}
                {move || loading.get().then(|| view! { <div class="sr-empty">{tr().searching}</div> })}
                {move || (empty && !loading.get() && failed.with(Option::is_none)).then(|| view! { <div class="sr-empty">{tr().nothing_found}</div> })}
            </>
        }
        .into_any()
    };
    view! {
        <div class="search-results" data-tauri-drag-region="false" node_ref=results on:scroll=move |_| {
            if let Some(el) = results.get_untracked() {
                top.set_value(el.scroll_top());
                at.set_value(top_of(&el));
            }
        }>
            {rows}
        </div>
    }
}

/// The result at the top of the view of the results `list` ([`top_hit`]).
fn top_of(list: &web_sys::Element) -> Option<(String, f64)> {
    let edge = list.get_bounding_client_rect().top();
    let all = list.query_selector_all("[data-hit]").ok()?;
    let rows: Vec<(String, f64, f64)> = (0..all.length())
        .filter_map(|i| wasm_bindgen::JsCast::dyn_into::<web_sys::Element>(all.item(i)?).ok())
        .filter_map(|el| {
            let rect = el.get_bounding_client_rect();
            Some((el.get_attribute("data-hit")?, rect.top() - edge, rect.bottom() - edge))
        })
        .collect();
    top_hit(&rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_complete_search_can_answer_the_same_query_again() {
        Owner::new().with(|| {
            let snap = RwSignal::new(mostik_core::mock::demo(0));
            let answer = |found, people| search_answer(snap, "hello".into(), Default::default(), None, found, people);
            let offline = bridge::FoundMessages {
                error: Some("offline".into()),
                ..Default::default()
            };
            assert!(
                answer((offline, false), Ok(vec![]))
                    .unwrap_err()
                    .reason
                    .contains("offline")
            );
            let hit = bridge::FoundMessages {
                messages: vec![snap.with(|s| s.messages[0].clone())],
                ..Default::default()
            };
            let partial = answer((hit, false), Err("busy".into())).unwrap_err();
            assert!(partial.reason.contains("busy"));
            assert_eq!(partial.messages.len(), 1);
            let retried = answer(Default::default(), Ok(vec![])).unwrap();
            assert!(retried.answers("hello", &Default::default(), None) && !retried.partial);
            // Other forms of the words, maybe more of them than came: shown, but asked for again.
            let widened = answer((Default::default(), true), Ok(vec![])).unwrap();
            assert!(widened.partial);
        });
    }

    /// The results go back to the one that was at the top of their view: the first that ends below
    /// the top, even partly hidden above it.
    #[test]
    fn the_result_at_the_top_is_the_first_ending_below_it() {
        let rows = |list: &[(&str, f64, f64)]| -> Vec<(String, f64, f64)> {
            list.iter().map(|(k, t, b)| (k.to_string(), *t, *b)).collect()
        };
        let list = rows(&[("m:a:1", -80.0, -40.0), ("m:a:2", -40.0, 10.0), ("m:b:3", 10.0, 60.0)]);
        assert_eq!(top_hit(&list), Some(("m:a:2".into(), -40.0)));
        assert_eq!(top_hit(&rows(&[("c:x", -50.0, 0.0)])), None);
        assert_eq!(top_hit(&[]), None);
    }
}
