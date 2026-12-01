//! Plugins in the window: Preferences → Plugins (install, turn on and off, remove, chat access,
//! the log) and their items in a message's menu. The page decides nothing for a plugin: it calls
//! the backend, which asks the user in windows of the system, and shows what comes back. The
//! plugins' own texts (names, descriptions, commands) are shown as plain text only.

use std::future::Future;

use leptos::ev;
use leptos::prelude::*;
use leptos::task::spawn_local;
use mostik_core::*;

use crate::bridge::{self, AuditEntry, ChatGrant, Permission, PluginInfo, PluginsState, RequestsLimit};
use crate::i18n::tr;
use crate::icons::{I, Icon};
use crate::{ops, time};

use super::avatar::place_title;
use super::state::{Ctx, close_menus, ctx};

/// The most chats one grant may have, and the hours it may last (the backend's limits).
const MAX_GRANT_CHATS: usize = 50;
const GRANT_HOURS: [u8; 3] = [1, 4, 8];

/// How long the SHA-256 of a plugin's module is shown: 128 bits, more than anyone could match
/// with a module of their own (48 could be, in hours).
const SHA_SHOWN: usize = 32;

/// Runs `ask`, a command that returns the plugins, while `busy`; shows the plugins it returns and
/// hands them to `then`, or puts why it failed in `error`. In the browser demo there is no backend:
/// the error says so. The tab may be closed by the time the answer comes.
pub(super) fn act(
    c: Ctx,
    busy: RwSignal<bool>,
    error: RwSignal<Option<String>>,
    ask: impl Future<Output = Result<PluginsState, String>> + 'static,
    then: impl FnOnce(&PluginsState) + 'static,
) {
    if !c.live {
        error.set(Some(tr().only_in_app_plugins.into()));
        return;
    }
    if busy.get_untracked() {
        return;
    }
    busy.set(true);
    error.set(None);
    spawn_local(async move {
        match ask.await {
            Ok(state) => {
                then(&state);
                ops::set_plugins(c, state);
            }
            Err(e) => {
                error.try_set(Some(e));
            }
        }
        busy.try_set(false);
    });
}

/// A plugin's picture and whether it is only a shape, when it has one.
pub(super) fn icon_of(p: &PluginInfo) -> Option<(String, bool)> {
    p.icon.clone().map(|icon| (icon, p.icon_plain))
}

/// A plugin's picture, `size` pixels a side; Mostik's puzzle piece for a plugin that has none. The
/// picture says nothing of who made the plugin: it is shown only beside the plugin's name. One that
/// is only a shape is in the colour of the text, as the signs of the interface are.
pub(super) fn plugin_icon(icon: Option<&(String, bool)>, size: u32) -> AnyView {
    // Only what the backend draws: a picture in the page itself, never an address.
    let drawn = icon.filter(|(src, _)| {
        src.strip_prefix("data:image/png;base64,").is_some_and(|data| {
            data.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '='))
        })
    });
    match drawn {
        Some((src, true)) => {
            let style =
                format!("width:{size}px;height:{size}px;-webkit-mask-image:url(\"{src}\");mask-image:url(\"{src}\")");
            view! { <span class="plugin-icon plain" style=style aria-hidden="true"></span> }.into_any()
        }
        Some((src, false)) => view! {
            <img class="plugin-icon" src=src.clone() width=size height=size alt="" draggable="false"/>
        }
        .into_any(),
        None => view! { <Icon icon=I::Puzzle size=size/> }.into_any(),
    }
}

/// A command of a plugin in one line: `/name usage: description`.
fn command_line(name: &str, usage: &str, description: &str) -> String {
    let mut line = format!("/{name}");
    if !usage.is_empty() {
        line.push(' ');
        line.push_str(usage);
    }
    if !description.is_empty() {
        line.push_str(": ");
        line.push_str(description);
    }
    line
}

/// Preferences → Plugins: what plugins are and may do, installing one, a card for each installed
/// one, turning them all off, how much they may ask of Telemost, and the log. `open` opens a
/// plugin's own page.
#[component]
pub(super) fn PrefPlugins(open: Callback<String>) -> impl IntoView {
    let c = ctx();
    // A chat grant ends by its time with no news: the list is asked for again.
    if c.live {
        ops::load_plugins(c);
    }
    let error: RwSignal<Option<String>> = RwSignal::new(None);
    // A command is going: its window of the system may be open.
    let busy = RwSignal::new(false);
    let ids = Memo::new(move |_| {
        c.plugins
            .with(|s| s.plugins.iter().map(|p| p.id.clone()).collect::<Vec<_>>())
    });
    let safe_mode = move || c.plugins.with(|s| s.safe_mode);
    let any_on = move || c.plugins.with(|s| s.plugins.iter().any(|p| p.enabled));
    let install = move |_| act(c, busy, error, bridge::install_plugin(), |_| {});
    let disable_all = move |_| act(c, busy, error, bridge::disable_all_plugins(), |_| {});
    let accept = move |_| act(c, busy, error, bridge::accept_plugins_list(), |_| {});
    let changed_outside = move || c.plugins.with(|s| s.changed_outside);
    view! {
        <h3>{tr().p_plugins}</h3>
        <p class="pref-hint flush">{tr().plugins_hint}</p>
        {move || safe_mode().then(|| view! { <p class="plugin-banner">{tr().plugins_safe_mode}</p> })}
        {move || changed_outside().then(|| view! {
            <div class="plugin-banner">
                <p>{tr().plugins_changed_outside}</p>
                <button class="btn small" disabled=move || busy.get() on:click=accept>
                    {tr().accept_plugins_list}
                </button>
            </div>
        })}
        {move || c.plugins.with(|s| s.problem.clone()).filter(|_| !changed_outside()).map(|why| view! {
            <p class="plugin-banner">{tr().plugins_unread(&why)}</p>
        })}
        <div class="pref-actions">
            <button class="btn primary small"
                disabled=move || busy.get() || safe_mode() || c.plugins.with(|s| s.problem.is_some())
                on:click=install>
                {tr().install_plugin}
            </button>
            <button class="btn small" disabled=move || busy.get() || !any_on() on:click=disable_all>
                {tr().disable_all_plugins}
            </button>
        </div>
        {move || error.get().map(|e| view! { <p class="pref-error">{e}</p> })}
        {move || c.plugins.with(|s| s.agent_problem.clone()).map(|why| view! {
            <p class="plugin-banner">{tr().agents_problem(&why)}</p>
        })}
        {move || ids.with(Vec::is_empty).then(|| view! { <p class="pref-hint flush">{tr().no_plugins}</p> })}
        <For each=move || ids.get() key=|id| id.clone() children=move |id| view! { <PluginCard id busy error open/> }/>
        <PluginRequests busy error/>
        <PluginLog/>
    }
}

/// How many requests to Telemost the plugins may make and made: the limit is the account's, one for
/// all of them, and Mostik keeps it whatever a plugin does.
#[component]
fn PluginRequests(busy: RwSignal<bool>, error: RwSignal<Option<String>>) -> impl IntoView {
    let c = ctx();
    let requests = Memo::new(move |_| c.plugins.with(|s| s.requests.clone()));
    let choose = move |e: ev::Event| {
        let chosen = event_target_value(&e)
            .parse::<usize>()
            .ok()
            .and_then(|n| RequestsLimit::ALL.get(n).copied());
        if let Some(limit) = chosen {
            act(
                c,
                busy,
                error,
                async move { bridge::set_requests_limit(limit).await },
                |_| {},
            );
        }
    };
    let used = move || {
        let r = requests.get();
        let closed = r.closed_until_ms.filter(|&until| until as f64 > c.now.get());
        view! {
            <p class="pref-hint flush">{tr().plugin_requests(&r)}</p>
            {closed.map(|until| view! {
                <p class="plugin-banner">{tr().plugin_requests_closed(&time::ahead(until.saturating_mul(1000)))}</p>
            })}
        }
    };
    view! {
        <h3 class="pref-h">{tr().requests_title}</h3>
        <p class="pref-hint flush">{tr().requests_hint}</p>
        <select class="pref-select" disabled=move || busy.get() on:change=choose>
            {RequestsLimit::ALL.into_iter().enumerate().map(|(n, limit)| view! {
                <option value=n.to_string() selected=move || requests.with(|r| r.limit == limit)>
                    {tr().requests_limit(limit)}
                </option>
            }).collect_view()}
        </select>
        {used}
    }
}

/// An installed plugin: what it is and what it may do (see [`PluginFacts`]), the switch, in a line
/// each what it has for AI agents and the chats it may read, its own page and "Remove".
#[component]
fn PluginCard(
    id: String,
    busy: RwSignal<bool>,
    error: RwSignal<Option<String>>,
    open: Callback<String>,
) -> impl IntoView {
    let c = ctx();
    let info = {
        let id = id.clone();
        Memo::new(move |_| c.plugins.with(|s| s.plugins.iter().find(|p| p.id == id).cloned()))
    };
    let enabled = move || info.with(|p| p.as_ref().is_some_and(|p| p.enabled));
    let access = move || {
        let now = c.now.get();
        let ready = c.phase.get() == super::state::Phase::Ready;
        info.with(|p| {
            let p = p.as_ref()?;
            if !p.enabled {
                let n = p.grants.len();
                return (ready && n > 0).then(|| tr().chats_once_on(n));
            }
            if !reads(p) {
                return None;
            }
            let (mut lasting, mut timed) = (0, 0);
            for g in p.grants.iter().filter(|g| ready && there(g, now)) {
                *(if g.until_ms.is_some() { &mut timed } else { &mut lasting }) += 1;
            }
            Some(tr().chats_summary(lasting, timed))
        })
    };
    let agents = move || {
        let now = c.now.get();
        info.with(|p| {
            let p = p.as_ref().filter(|p| p.enabled && !p.tools.is_empty())?;
            let on = p.tools.iter().filter(|t| t.there()).count();
            let agents = p.agents.iter().filter(|a| a.until_ms as f64 > now).count();
            Some(tr().agents_summary(on, p.tools.len(), agents))
        })
    };
    let paged = Memo::new(move |_| info.with(|p| p.as_ref().is_some_and(has_page)));
    let (page_id, off_id) = (id.clone(), id.clone());
    let remove = move |_| {
        let id = id.clone();
        act(c, busy, error, async move { bridge::remove_plugin(&id).await }, |_| {});
    };
    view! {
        <div class="plugin-card" class:off=move || !enabled()>
            {move || info.get().map(|p| plugin_about(c, p, info, busy, error))}
            {move || agents().map(|summary| view! { <p class="plugin-line">{summary}</p> })}
            {move || access().map(|summary| view! { <p class="plugin-line">{summary}</p> })}
            <div class="pref-actions">
                {move || (paged.get() && !c.plugins.with(|s| s.safe_mode)).then(|| {
                    let id = page_id.clone();
                    view! { <button class="btn small" on:click=move |_| open.run(id.clone())>{tr().plugin_open_page}</button> }
                })}
                {move || (!enabled() && info.with(|p| p.as_ref().is_some_and(|p| !p.grants.is_empty()))).then(|| {
                    let id = off_id.clone();
                    let revoke = move |_| {
                        let id = id.clone();
                        act(c, busy, error, async move { bridge::revoke_plugin_chats(&id, vec![]).await }, |_| {});
                    };
                    view! { <button class="btn small" disabled=move || busy.get() on:click=revoke>{tr().revoke_access}</button> }
                })}
                <button class="btn small" disabled=move || busy.get() || c.plugins.with(|s| s.problem.is_some())
                    on:click=remove>{tr().remove_plugin}</button>
            </div>
        </div>
    }
}

/// Whether a plugin has a page of its own in Preferences: it is on, and has switches, something for
/// AI agents, or chats to read.
pub(super) fn has_page(p: &PluginInfo) -> bool {
    p.enabled && (!p.settings.is_empty() || !p.tools.is_empty() || reads(p))
}

/// Whether plugin `p` is on and may read the chats the user lets it.
fn reads(p: &PluginInfo) -> bool {
    p.enabled && p.permissions.contains(&Permission::ReadChats)
}

/// Whether grant `g` still holds: one past its time is gone (the backend no longer counts it),
/// shown or not.
fn there(g: &ChatGrant, now: f64) -> bool {
    g.until_ms.is_none_or(|until| until as f64 > now)
}

/// The part of a plugin's card that its info alone makes: name, version, what it may do (behind the
/// sign beside them), description, a problem and the switch.
fn plugin_about(
    c: Ctx,
    p: PluginInfo,
    info: Memo<Option<PluginInfo>>,
    busy: RwSignal<bool>,
    error: RwSignal<Option<String>>,
) -> impl IntoView {
    let on = p.enabled;
    let id = p.id.clone();
    let toggle = move |e: ev::Event| {
        // The box follows the backend: the user may refuse in its window, or it may fail.
        event_target::<web_sys::HtmlInputElement>(&e).set_checked(on);
        let id = id.clone();
        act(
            c,
            busy,
            error,
            async move { bridge::set_plugin_enabled(&id, !on).await },
            |_| {},
        );
    };
    view! {
        <div class="plugin-head">
            <span class="plugin-face">{plugin_icon(icon_of(&p).as_ref(), 32)}</span>
            <div class="plugin-title">
                <span class="plugin-name">{p.name.clone()}</span>
                <span class="plugin-version">{p.version.clone()}</span>
                <PluginFacts info/>
            </div>
            <label class="pref-check plugin-toggle">
                <input type="checkbox" prop:checked=on disabled=move || busy.get() on:change=toggle/>
                <span>{tr().plugin_on}</span>
            </label>
        </div>
        {(!p.description.is_empty()).then(|| view! { <p class="plugin-desc">{p.description.clone()}</p> })}
        {p.problem.clone().map(|why| view! { <p class="plugin-problem">{why}</p> })}
    }
}

/// The sign beside a plugin's name: what the plugin may do, its commands and menu items, and what
/// it is (its ID, hash and publisher), in a box the sign opens and closes.
#[component]
pub(super) fn PluginFacts(info: Memo<Option<PluginInfo>>) -> impl IntoView {
    let open = RwSignal::new(false);
    let whole = NodeRef::<leptos::html::Span>::new();
    let button = NodeRef::<leptos::html::Button>::new();
    super::scoped_window_listener(ev::mousedown, move |e| {
        if !open.get_untracked() {
            return;
        }
        let target = e
            .target()
            .and_then(|t| wasm_bindgen::JsCast::dyn_into::<web_sys::Node>(t).ok());
        if !whole.get_untracked().is_some_and(|w| w.contains(target.as_ref())) {
            open.set(false);
        }
    });
    // Esc closes the box, not Preferences, and the focus goes back to the sign.
    let on_key = move |e: ev::KeyboardEvent| {
        if e.key() == "Escape" && open.get_untracked() {
            e.prevent_default();
            e.stop_propagation();
            open.set(false);
            if let Some(b) = button.get_untracked() {
                let _ = b.focus();
            }
        }
    };
    // The box closes as the focus goes elsewhere, so Esc is never Preferences' while it is open.
    let on_focus_out = move |e: ev::FocusEvent| {
        let to = e
            .related_target()
            .and_then(|t| wasm_bindgen::JsCast::dyn_into::<web_sys::Node>(t).ok());
        let outside = to.is_some() && !whole.get_untracked().is_some_and(|w| w.contains(to.as_ref()));
        if outside {
            open.set(false);
        }
    };
    // The focus goes into the box: a click on the sign does not give it one everywhere.
    let shown = NodeRef::<leptos::html::Div>::new();
    Effect::new(move |_| {
        if let Some(b) = shown.get() {
            let _ = b.focus();
        }
    });
    let facts = move || info.get().map(plugin_facts);
    view! {
        <span class="plugin-facts" node_ref=whole on:keydown=on_key on:focusout=on_focus_out>
            <button class="plugin-info" node_ref=button aria-label=tr().plugin_facts title=tr().plugin_facts
                aria-expanded=move || open.get().to_string() on:click=move |_| open.update(|v| *v = !*v)>
                <Icon icon=I::Info size=16/>
            </button>
            <Show when=move || open.get()>
                <div class="plugin-box" node_ref=shown role="group" aria-label=tr().plugin_facts tabindex="-1">{facts}</div>
            </Show>
        </span>
    }
}

fn plugin_facts(p: PluginInfo) -> impl IntoView {
    let sha: String = p.sha256.chars().take(SHA_SHOWN).collect();
    let part = |title: &'static str, lines: Vec<String>| {
        (!lines.is_empty()).then(|| {
            view! {
                <div class="plugin-sub">{title}</div>
                <ul class="plugin-lines">{lines.into_iter().map(|l| view! { <li>{l}</li> }).collect_view()}</ul>
            }
        })
    };
    let can = p
        .permissions
        .iter()
        .map(|&perm| tr().permission(perm).to_owned())
        .collect();
    let commands = p
        .commands
        .iter()
        .map(|cmd| command_line(&cmd.name, &cmd.usage, &cmd.description))
        .collect();
    let actions = p.message_actions.iter().map(|a| a.title.clone()).collect();
    view! {
        {part(tr().plugin_can, can)}
        {part(tr().plugin_commands, commands)}
        {part(tr().plugin_actions, actions)}
        // A record that did not verify comes with its ID only (see the backend's `snapshot`): no
        // hash, and nothing to say of its signature; its problem says why.
        {if sha.is_empty() {
            view! { <div class="plugin-meta">{p.id.clone()}</div> }.into_any()
        } else {
            view! {
                <div class="plugin-meta">{format!("{} · SHA-256 {sha}", p.id)}</div>
                <div class="plugin-meta">
                    {p.publisher.as_deref().map_or_else(|| tr().plugin_unsigned.to_owned(), |key| tr().plugin_signed(key))}
                </div>
            }
            .into_any()
        }}
    }
}

/// The parts the chats are in, to pick from and to show.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Part {
    Public,
    Private,
    Direct,
}

impl Part {
    const ALL: [Part; 3] = [Part::Public, Part::Private, Part::Direct];

    /// Where `chat` is; a channel, of which it is not known who may read it, is not a public one.
    fn of(kind: &ChatKind) -> Self {
        match kind {
            ChatKind::Group { public: true } => Part::Public,
            ChatKind::Group { public: false } | ChatKind::Broadcast => Part::Private,
            ChatKind::Direct { .. } | ChatKind::Notes => Part::Direct,
        }
    }

    fn title(self) -> &'static str {
        match self {
            Part::Public => tr().chats_public,
            Part::Private => tr().chats_private,
            Part::Direct => tr().chats_direct,
        }
    }
}

/// The chats a plugin may read now and until when, by parts, each with a button to end it; ending
/// all of them, and "Allow reading chats…" with its picker.
#[component]
pub(super) fn PluginGrants(
    id: String,
    info: Memo<Option<PluginInfo>>,
    busy: RwSignal<bool>,
    error: RwSignal<Option<String>>,
) -> impl IntoView {
    let c = ctx();
    let picking = RwSignal::new(false);
    let grants = Memo::new(move |_| info.with(|p| p.as_ref().map(|p| p.grants.clone()).unwrap_or_default()));
    let id = StoredValue::new(id);
    let revoke = move |chats: Vec<ChatId>| {
        let id = id.get_value();
        act(
            c,
            busy,
            error,
            async move { bridge::revoke_plugin_chats(&id, chats).await },
            |_| {},
        );
    };
    let row = move |g: ChatGrant| {
        let until = match g.until_ms {
            Some(until) => tr().grant_expires(&time::ahead(until.saturating_mul(1000))),
            None => tr().grant_no_end.to_owned(),
        };
        let (label, chat) = (tr().revoke_one(&g.title), g.chat_id.clone());
        view! {
            <li>
                <span class="plugin-chat">{g.title}</span>
                <span class="plugin-until">{until}</span>
                <button class="icon-btn plugin-revoke" title=label.clone() aria-label=label disabled=move || busy.get()
                    on:click=move |_| revoke(vec![chat.clone()])>
                    <Icon icon=I::X size=14/>
                </button>
            </li>
        }
    };
    let list = move || {
        let now = c.now.get();
        // Every grant is gone once the session ends.
        let ready = c.phase.get() == super::state::Phase::Ready;
        let all: Vec<_> = grants.get().into_iter().filter(|g| ready && there(g, now)).collect();
        if all.is_empty() {
            return view! { <p class="pref-hint flush">{tr().plugin_no_grants}</p> }.into_any();
        }
        let part_of = |g: &ChatGrant| {
            let known = c.snap.with(|s| {
                s.chats
                    .iter()
                    .find(|ch| ch.id == g.chat_id)
                    .map(|ch| Part::of(&ch.kind))
            });
            // A chat that is not in the list: a group's ID has a slash.
            known.unwrap_or(if g.chat_id.0.contains('/') {
                Part::Private
            } else {
                Part::Direct
            })
        };
        let mut parted: Vec<(Part, ChatGrant)> = all.into_iter().map(|g| (part_of(&g), g)).collect();
        parted.sort_by_cached_key(|(part, g)| (*part, g.title.to_lowercase()));
        Part::ALL
            .into_iter()
            .filter_map(|part| {
                let here: Vec<ChatGrant> = parted
                    .iter()
                    .filter(|(p, _)| *p == part)
                    .map(|(_, g)| g.clone())
                    .collect();
                (!here.is_empty()).then(|| {
                    view! {
                        <div class="plugin-part">{format!("{} · {}", part.title(), here.len())}</div>
                        <ul class="plugin-lines granted">{here.into_iter().map(row).collect_view()}</ul>
                    }
                })
            })
            .collect_view()
            .into_any()
    };
    view! {
        <div class="plugin-sub">{tr().plugin_chat_access}</div>
        {list}
        <div class="pref-actions">
            <button class="btn small" disabled=move || busy.get() on:click=move |_| picking.update(|v| *v = !*v)>
                {tr().grant_chats}
            </button>
            {move || (!grants.with(Vec::is_empty)).then(|| view! {
                <button class="btn small" disabled=move || busy.get() on:click=move |_| revoke(vec![])>{tr().revoke_access}</button>
            })}
        </div>
        <Show when=move || picking.get()>
            <GrantPicker id=id.get_value() info busy error open=picking/>
        </Show>
    }
}

/// Picks up to [`MAX_GRANT_CHATS`] chats of the snapshot, by parts, each of which may be picked
/// whole, and how long the plugin may read them; "Allow" asks the backend, which asks the user (and
/// refuses a service chat). It closes once the plugin has them.
#[component]
fn GrantPicker(
    id: String,
    info: Memo<Option<PluginInfo>>,
    busy: RwSignal<bool>,
    error: RwSignal<Option<String>>,
    open: RwSignal<bool>,
) -> impl IntoView {
    let c = ctx();
    let query = RwSignal::new(String::new());
    let chosen: RwSignal<Vec<ChatId>> = RwSignal::new(vec![]);
    // None: without an end.
    let hours: RwSignal<Option<u8>> = RwSignal::new(Some(GRANT_HOURS[0]));
    let chats = Memo::new(move |_| {
        let q = query.with(|q| q.trim().to_lowercase());
        // Not the chats of a session that has ended (Preferences open over the sign-in screen).
        if c.phase.get() != super::state::Phase::Ready {
            return vec![];
        }
        c.snap.with(|s| {
            let mut list: Vec<(Part, ChatId, String)> = s
                .chats
                .iter()
                // A group's title is its members' to set: without bidi controls or stacks of marks
                // that would cover the other lines.
                .map(|ch| {
                    let title = bridge::cleaned(&place_title(s, ch), false, 80);
                    (Part::of(&ch.kind), ch.id.clone(), title)
                })
                .filter(|(.., title)| q.is_empty() || title.to_lowercase().contains(&q))
                .collect();
            list.sort_by_cached_key(|(part, _, title)| (*part, title.to_lowercase()));
            list
        })
    });
    let full = move || chosen.with(|v| v.len() >= MAX_GRANT_CHATS);
    let allow = move |_| {
        let picked = chosen.get_untracked();
        if picked.is_empty() {
            return;
        }
        let (id, h) = (id.clone(), hours.get_untracked());
        let (ask_id, ask_chats) = (id.clone(), picked.clone());
        // Until when each picked chat was granted before: a grant given anew ends at another time,
        // a window answered "no" leaves them as they were.
        let until_of = |state: &PluginsState, id: &str, chat: &ChatId| {
            state
                .plugins
                .iter()
                .find(|p| p.id == id)
                .and_then(|p| p.grants.iter().find(|g| &g.chat_id == chat))
                .map(|g| g.until_ms)
        };
        let before: Vec<Option<Option<u64>>> = c
            .plugins
            .with_untracked(|s| picked.iter().map(|ch| until_of(s, &id, ch)).collect());
        act(
            c,
            busy,
            error,
            async move { bridge::grant_plugin_chats(&ask_id, ask_chats, h).await },
            move |state| {
                // Not all of them need be: a chat left meanwhile is not given.
                let changed = picked
                    .iter()
                    .zip(&before)
                    .any(|(chat, was)| until_of(state, &id, chat).is_some_and(|until| *was != Some(until)));
                // Those that had access without an end already have it still.
                let there = |chat: &ChatId| c.snap.with_untracked(|s| s.chats.iter().any(|ch| &ch.id == chat));
                let has = |chat: &ChatId| until_of(state, &id, chat) == Some(None);
                let lasting =
                    h.is_none() && picked.iter().any(has) && picked.iter().all(|chat| has(chat) || !there(chat));
                if changed || lasting {
                    open.try_set(false);
                }
            },
        );
    };
    let row = move |(_, chat, title): (Part, ChatId, String)| {
        let on = {
            let chat = chat.clone();
            move || chosen.with(|v| v.contains(&chat))
        };
        let has = {
            let chat = chat.clone();
            move || {
                let now = c.now.get();
                info.with(|p| {
                    let g = p.as_ref()?.grants.iter().find(|g| g.chat_id == chat && there(g, now))?;
                    Some(match g.until_ms {
                        Some(until) => tr().grant_expires(&time::ahead(until.saturating_mul(1000))),
                        None => tr().grant_no_end.to_owned(),
                    })
                })
            }
        };
        let toggle = {
            let chat = chat.clone();
            move |e: ev::Event| {
                let checked = event_target_checked(&e);
                chosen.update(|v| {
                    v.retain(|x| x != &chat);
                    if checked && v.len() < MAX_GRANT_CHATS {
                        v.push(chat.clone());
                    }
                });
            }
        };
        let disabled = {
            let on = on.clone();
            move || !on() && full()
        };
        view! {
            <label class="pref-check">
                <input type="checkbox" prop:checked=on disabled=disabled on:change=toggle/>
                <span>{title}{move || has().map(|until| view! { <small class="plugin-until">{until}</small> })}</span>
            </label>
        }
    };
    let part = move |part: Part| {
        let here = Memo::new(move |_| {
            chats.with(|l| {
                let all = l.iter().filter(|(p, ..)| *p == part);
                all.map(|(_, chat, _)| chat.clone()).collect::<Vec<_>>()
            })
        });
        let picked =
            Memo::new(move |_| chosen.with(|v| here.with(|h| h.iter().filter(|chat| v.contains(chat)).count())));
        let all_on = move || picked.get() > 0 && picked.get() == here.with(Vec::len);
        let some_on = move || picked.get() > 0 && !all_on();
        // The part whole, as far as one window may give.
        let toggle = move |e: ev::Event| {
            let on = event_target_checked(&e);
            let here = here.get_untracked();
            chosen.update(|v| {
                let missing: Vec<ChatId> = here.iter().filter(|chat| !v.contains(chat)).cloned().collect();
                let room = MAX_GRANT_CHATS.saturating_sub(v.len());
                // Those picked already stay; with no room for more, it clears the part.
                if on && room > 0 {
                    v.extend(missing.into_iter().take(room));
                } else {
                    v.retain(|chat| !here.contains(chat));
                }
            });
            // What it shows follows what is picked: not all of a long part may be.
            event_target::<web_sys::HtmlInputElement>(&e).set_checked(all_on());
        };
        view! {
            <Show when=move || here.with(|h| !h.is_empty())>
                <label class="pref-check plugin-part">
                    <input type="checkbox" prop:checked=all_on prop:indeterminate=some_on on:change=toggle/>
                    <span>{move || format!("{} · {}", part.title(), here.with(Vec::len))}</span>
                </label>
                <div class="plugin-part-chats">
                    {move || chats.get().into_iter().filter(|(p, ..)| *p == part).map(row).collect_view()}
                </div>
            </Show>
        }
    };
    view! {
        <div class="plugin-picker">
            <input class="text-input" placeholder=tr().grant_find_chat prop:value=move || query.get()
                on:input=move |e| query.set(event_target_value(&e))/>
            <div class="plugin-chats">
                {Part::ALL.into_iter().map(part).collect_view()}
                {move || chats.with(Vec::is_empty).then(|| view! { <p class="pref-hint flush">{tr().grant_no_chats}</p> })}
            </div>
            <div class="plugin-picker-foot">
                <span>{move || tr().grant_selected(chosen.with(Vec::len), MAX_GRANT_CHATS)}</span>
                <span>{tr().grant_for}</span>
                <select class="pref-select" on:change=move |e| {
                    hours.set(event_target_value(&e).parse::<u8>().ok().filter(|h| GRANT_HOURS.contains(h)));
                }>
                    {GRANT_HOURS.into_iter().map(|h| view! {
                        <option value=h.to_string() selected=move || hours.get() == Some(h)>{tr().hours(h)}</option>
                    }).collect_view()}
                    <option value="none" selected=move || hours.get().is_none()>{tr().grant_lasting}</option>
                </select>
            </div>
            {move || hours.get().is_none().then(|| view! { <p class="pref-hint flush">{tr().grant_lasting_hint}</p> })}
            <div class="pref-actions">
                <button class="btn small" on:click=move |_| open.set(false)>{tr().cancel}</button>
                <button class="btn primary small" disabled=move || busy.get() || chosen.with(Vec::is_empty) on:click=allow>
                    {tr().grant_allow}
                </button>
            </div>
        </div>
    }
}

/// "Log", folded: what plugins did and were refused, newest first, read again each time it opens.
#[component]
fn PluginLog() -> impl IntoView {
    let c = ctx();
    let open = RwSignal::new(false);
    let entries: RwSignal<Option<Result<Vec<AuditEntry>, String>>> = RwSignal::new(None);
    let load = move || {
        if !c.live {
            return entries.set(Some(Ok(vec![])));
        }
        spawn_local(async move {
            let got = bridge::plugin_audit().await;
            entries.try_set(Some(got));
        });
    };
    let toggle = move |_| {
        let now = !open.get_untracked();
        open.set(now);
        if now {
            load();
        }
    };
    // While it is open, what changes the plugins shows in it too.
    Effect::new(move |seen: Option<()>| {
        c.plugins.track();
        if seen.is_some() && open.get_untracked() {
            load();
        }
    });
    // The log is the session's account's: it closes and goes when the session ends (Preferences
    // may stay open over the sign-in screen).
    Effect::new(move |_| {
        if c.phase.get() != super::state::Phase::Ready {
            open.set(false);
            entries.set(None);
        }
    });
    let line = move |e: AuditEntry| {
        let plugin = if e.plugin == "*" {
            tr().all_plugins.to_owned()
        } else {
            c.plugins
                .with_untracked(|s| s.plugins.iter().find(|p| p.id == e.plugin).map(|p| p.name.clone()))
                .unwrap_or_else(|| e.plugin.clone())
        };
        let chat = e.chat_id.as_ref().and_then(|id| {
            c.snap
                .with_untracked(|s| s.chat(id).map(|ch| bridge::cleaned(&place_title(s, ch), false, 80)))
        });
        let what = match (chat, &e.chat_id) {
            (Some(chat), _) => format!("{}: {chat}", tr().plugin_event(&e.event)),
            // A chat the user has left since: said so, not left out.
            (None, Some(_)) => format!("{}: {}", tr().plugin_event(&e.event), tr().chat_left),
            (None, None) => tr().plugin_event(&e.event),
        };
        let tone = match e.outcome.as_str() {
            "denied" | "failed" => "bad",
            "cancelled" => "muted",
            _ => "",
        };
        let at = e.at_ms.saturating_mul(1000);
        view! {
            <tr>
                <td class="time" title=time::full(at)>{time::relative(at)}</td>
                <td>{plugin}</td>
                <td>{what}</td>
                <td class=tone>{tr().plugin_outcome(&e.outcome)}</td>
            </tr>
        }
    };
    view! {
        <h3 class="pref-h">
            <button class="plugin-log-toggle" aria-expanded=move || open.get().to_string() on:click=toggle>
                {move || view! { <Icon icon=if open.get() { I::ChevronDown } else { I::ChevronRight } size=16/> }}
                <span>{tr().plugin_log}</span>
            </button>
        </h3>
        <Show when=move || open.get()>
            <p class="pref-hint flush">{tr().plugin_log_hint}</p>
            {move || match entries.get() {
                None => None,
                Some(Err(e)) => Some(view! { <p class="pref-error">{e}</p> }.into_any()),
                Some(Ok(list)) if list.is_empty() => Some(view! { <p class="pref-hint flush">{tr().plugin_log_empty}</p> }.into_any()),
                Some(Ok(list)) => Some(view! {
                    <div class="plugin-log-wrap">
                        <table class="plugin-log">
                            <tbody>{list.into_iter().map(line).collect_view()}</tbody>
                        </table>
                    </div>
                }.into_any()),
            }}
        </Show>
    }
}

/// The message actions of the enabled plugins for the menu of `msg`, each plugin's under its name,
/// after a separator; nothing for a call or a note about the chat, or in safe mode. A row of the
/// thread pane (`in_pane`) names the open thread to the plugin.
pub(super) fn plugin_menu_items(c: Ctx, msg: &Message, in_pane: bool) -> Option<AnyView> {
    if msg.system.is_some() || msg.call.is_some() {
        return None;
    }
    type Group = (String, String, Option<(String, bool)>, Vec<bridge::ActionDecl>);
    let groups: Vec<Group> = c.plugins.with_untracked(|s| {
        if s.safe_mode {
            return vec![];
        }
        s.plugins
            .iter()
            .filter(|p| p.enabled && p.permissions.contains(&Permission::MessageActions))
            .map(|p| {
                // An item whose switch is off in the plugin's section is not there.
                let actions: Vec<_> = p
                    .message_actions
                    .iter()
                    .filter(|a| p.switched_on(a.when.as_deref()))
                    .cloned()
                    .collect();
                (p.id.clone(), p.name.clone(), icon_of(p), actions)
            })
            .filter(|(.., actions)| !actions.is_empty())
            .collect()
    });
    if groups.is_empty() {
        return None;
    }
    let thread = if in_pane { c.thread.get_untracked() } else { None };
    let items = groups
        .into_iter()
        .map(|(id, name, icon, actions)| {
            let buttons = actions
                .into_iter()
                .map(|a| {
                    let (id, msg) = (id.clone(), msg.clone());
                    view! {
                        <button class="menu-icon-item" on:click=move |_| {
                            close_menus(c);
                            ops::run_action(c, id.clone(), a.id.clone(), thread, msg.clone());
                        }>
                            {plugin_icon(icon.as_ref(), 16)}<span>{a.title.clone()}</span>
                        </button>
                    }
                })
                .collect_view();
            view! { <div class="menu-label">{name}</div>{buttons} }
        })
        .collect_view();
    Some(view! { <div class="menu-sep"></div>{items} }.into_any())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_in_one_line() {
        assert_eq!(
            command_line("echo", "[text]", "Says it back"),
            "/echo [text]: Says it back"
        );
        assert_eq!(command_line("time", "", "The time"), "/time: The time");
        assert_eq!(command_line("ping", "", ""), "/ping");
        assert!(!command_line("a", "b", "c").contains(['\u{2013}', '\u{2014}']));
    }
}
