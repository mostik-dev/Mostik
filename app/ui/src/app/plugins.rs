//! Plugins in the window: Preferences → Plugins (install, turn on and off, remove, chat access,
//! the log) and their items in a message's menu. The page decides nothing for a plugin: it calls
//! the backend, which asks the user in windows of the system, and shows what comes back. The
//! plugins' own texts (names, descriptions, commands) are shown as plain text only.

use std::collections::BTreeSet;
use std::future::Future;

use leptos::ev;
use leptos::prelude::*;
use leptos::task::spawn_local;
use mostik_core::*;

use crate::bridge::{
    self, AuditEntry, CatalogPlugin, ChatRight, Permission, PluginInfo, PluginsState, RequestsLimit, may_read_all,
};
use crate::i18n::{plugin_version, tr};
use crate::icons::{I, Icon};
use crate::{ops, time};

use super::avatar::place_title;
use super::info_sign::InfoSign;
use super::plugin_access::there;
use super::state::{Ctx, close_menus, ctx};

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
                error.try_set(Some(ops::in_own_words(&e)));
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
            let (side, mask) = (format!("{size}px"), format!("url(\"{src}\")"));
            view! {
                <span class="plugin-icon plain" style:width=side.clone() style:height=side
                    style:mask-image=mask.clone() style=("-webkit-mask-image", mask) aria-hidden="true"></span>
            }
            .into_any()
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
/// one, turning them all off, Mostik's catalog of plugins, how much they may ask of Telemost, and the
/// log. `open` opens a plugin's own page.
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
        <p class="pref-hint">{tr().plugins_hint}</p>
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
        {move || ids.with(Vec::is_empty).then(|| view! { <p class="pref-hint">{tr().no_plugins}</p> })}
        <For each=move || ids.get() key=|id| id.clone() children=move |id| view! { <PluginCard id busy error open/> }/>
        <PluginCatalog busy error/>
        <PluginRequests busy error/>
        <PluginLog/>
    }
}

/// Whether plugins cannot be installed now: a command goes, Mostik runs in safe mode, or the list of
/// plugins does not read.
fn installs_blocked(c: Ctx, busy: RwSignal<bool>) -> bool {
    busy.get() || c.plugins.with(|s| s.safe_mode || s.problem.is_some())
}

/// Whether nothing can be installed or updated from the catalog now: as [`installs_blocked`], or the
/// catalog is out of date.
fn catalog_blocked(c: Ctx, busy: RwSignal<bool>) -> bool {
    installs_blocked(c, busy) || c.plugins.with(|s| s.catalog.expired)
}

/// Where a plugin comes from, in a word beside its name: by Mostik's developers, in Mostik's catalog of
/// reviewed plugins, or neither; what it means behind it.
fn origin_badge(official: bool, reviewed: bool, catalog_loaded: bool) -> impl IntoView {
    let (class, text, hint) = match (official, reviewed) {
        (true, _) => ("plugin-badge official", tr().badge_official, tr().catalog_official),
        (false, true) => ("plugin-badge reviewed", tr().badge_reviewed, tr().plugin_reviewed),
        (false, false) if catalog_loaded => ("plugin-badge unreviewed", tr().badge_unreviewed, tr().unreviewed_hint),
        (false, false) => (
            "plugin-badge unreviewed",
            tr().badge_unreviewed,
            tr().unreviewed_no_catalog,
        ),
    };
    view! { <span class=class title=hint>{text}</span> }
}

/// The line under a plugin that has an update: the permissions the newer version adds, if any.
fn adds_line(version: &str, adds: &[Permission], all: bool) -> Option<impl IntoView + use<>> {
    let names: Vec<&str> = adds.iter().map(|&perm| tr().permission(perm, all)).collect();
    (!names.is_empty()).then(|| view! { <p class="plugin-line">{tr().update_adds(version, &names.join(", "))}</p> })
}

/// Installs plugin `id` from Mostik's catalog, or updates it from there.
fn from_catalog(c: Ctx, busy: RwSignal<bool>, error: RwSignal<Option<String>>, id: String) {
    act(
        c,
        busy,
        error,
        async move { bridge::install_from_catalog(&id).await },
        |_| {},
    );
}

/// Mostik's catalog of reviewed plugins: when it was signed and read, "Check", what went wrong, and its
/// plugins, each to install, or to update when the one installed is older. The page decides nothing of
/// it: the backend says what can be installed, and checks it again when it is.
#[component]
fn PluginCatalog(busy: RwSignal<bool>, error: RwSignal<Option<String>>) -> impl IntoView {
    let c = ctx();
    // Read again as the page opens, when the backend finds it old: what comes is news of the plugins.
    if c.live {
        spawn_local(async move {
            if let Ok(state) = bridge::plugin_catalog(false).await {
                ops::set_plugins(c, state);
            }
        });
    }
    let catalog = Memo::new(move |_| c.plugins.with(|s| s.catalog.clone()));
    let ids = Memo::new(move |_| catalog.with(|k| k.plugins.iter().map(|p| p.id.clone()).collect::<Vec<_>>()));
    let check = move |_| act(c, busy, error, bridge::plugin_catalog(true), |_| {});
    let status = move || {
        catalog.with(|k| {
            if k.checking {
                return tr().catalog_checking.to_owned();
            }
            let when = |ms: Option<u64>| ms.map(|ms| time::relative(ms.saturating_mul(1000)));
            tr().catalog_state(k.signed_ms.is_some(), when(k.checked_ms).as_deref())
        })
    };
    view! {
        <h3 class="pref-h">{tr().catalog_title}</h3>
        <p class="pref-hint">{tr().catalog_hint}</p>
        <div class="catalog-state">
            <p class="pref-hint">{status}</p>
            <button class="btn small" disabled=move || busy.get() || catalog.with(|k| k.checking) on:click=check>
                {tr().catalog_check}
            </button>
        </div>
        {move || catalog.with(|k| k.problem.clone()).map(|why| view! { <p class="plugin-banner">{why}</p> })}
        {move || catalog.with(|k| k.expired).then(|| view! { <p class="plugin-banner">{tr().catalog_expired}</p> })}
        {move || catalog.with(|k| k.signed_ms.is_some() && k.plugins.is_empty()).then(|| view! {
            <p class="pref-hint">{tr().catalog_empty}</p>
        })}
        <For each=move || ids.get() key=|id| id.clone() children=move |id| view! { <CatalogItem id busy error/> }/>
    }
}

/// A plugin of the catalog: its name, newest version this Mostik runs, what it is (behind the sign),
/// and "Install", "Update to …", or why it cannot be had.
#[component]
fn CatalogItem(id: String, busy: RwSignal<bool>, error: RwSignal<Option<String>>) -> impl IntoView {
    let c = ctx();
    let item = {
        let id = id.clone();
        Memo::new(move |_| {
            c.plugins
                .with(|s| s.catalog.plugins.iter().find(|p| p.id == id).cloned())
        })
    };
    // Whether a plugin of the ID is installed, the update the backend offers for it, the permissions
    // that adds, its publisher and its version.
    let installed = {
        let id = id.clone();
        Memo::new(move |_| {
            c.plugins.with(|s| {
                s.plugins.iter().find(|p| p.id == id).map(|p| {
                    (
                        p.update.clone(),
                        p.update_adds.clone(),
                        p.publisher.clone(),
                        p.version.clone(),
                    )
                })
            })
        })
    };
    let adds = move || {
        installed.with(|i| match i {
            Some((Some(version), adds, ..)) => {
                let all = item.with(|p| p.as_ref().is_some_and(|p| may_read_all(&p.permissions)));
                adds_line(version, adds, all)
            }
            _ => None,
        })
    };
    let facts = Memo::new(move |_| item.get());
    // Installed from this publisher (its card is above): whether there is no update to offer, and the version.
    let ours = move || {
        installed.with(|i| {
            i.as_ref().and_then(|(update, _, publisher, version)| {
                let same = item.with(|p| {
                    p.as_ref()
                        .is_some_and(|p| publisher.as_deref() == Some(p.publisher.as_str()))
                });
                same.then(|| (update.is_none(), version.clone()))
            })
        })
    };
    // Beside the catalog's version, with no update to offer: "Installed", or which version is, when another (a newer
    // one from a file, or an older one while the catalog is out of date and offers nothing).
    let installed_note = move || {
        let (no_update, version) = ours()?;
        let listed = item.with(|p| p.as_ref().and_then(|p| p.version.clone()));
        // As they are shown: "1.2.0" and "v1.2.0" are one version.
        let same = listed.is_some_and(|listed| plugin_version(&listed) == plugin_version(&version));
        no_update.then(|| match same {
            true => tr().catalog_installed.to_owned(),
            false => tr().catalog_installed_version(&version),
        })
    };
    let action = move || {
        let p = item.get()?;
        let id = p.id.clone();
        let install = move |_| from_catalog(c, busy, error, id.clone());
        let blocked = move || catalog_blocked(c, busy);
        let note = |text: String| view! { <span class="plugin-line">{text}</span> }.into_any();
        let installed = installed.get();
        // Of another publisher, or unsigned: another plugin under the same ID.
        if let Some((_, _, publisher, _)) = &installed
            && publisher.as_deref() != Some(p.publisher.as_str())
        {
            return Some(note(tr().catalog_other.to_owned()));
        }
        // One that is installed says so on its card.
        if installed.is_none()
            && let Some(why) = &p.withdrawn
        {
            return Some(note(why.clone()));
        }
        Some(match (installed.map(|(update, ..)| update), p.version, p.needs_mostik) {
            (Some(Some(version)), _, _) => view! {
                <button class="btn primary small" disabled=blocked on:click=install>{tr().catalog_update(&version)}</button>
            }
            .into_any(),
            // Said beside its version (see `installed_note`).
            (Some(None), _, _) => return None,
            (None, Some(_), _) => view! {
                <button class="btn primary small" disabled=blocked on:click=install>{tr().catalog_install}</button>
            }
            .into_any(),
            (None, None, Some(version)) => note(tr().catalog_needs(&version)),
            (None, None, None) => note(tr().catalog_unfit.to_owned()),
        })
    };
    view! {
        <div class="plugin-card">
            {move || item.get().map(|p| view! {
                <div class="plugin-head">
                    <span class="plugin-face">{plugin_icon(p.icon.clone().map(|icon| (icon, p.icon_plain)).as_ref(), 32)}</span>
                    <div class="plugin-title">
                        <span class="plugin-name">{p.name.clone()}</span>
                        <span class="plugin-about">
                            <span class="plugin-version">{plugin_version(p.version.as_deref().unwrap_or_default())}</span>
                            // Every plugin of the catalog is reviewed: only Mostik's own say more.
                            {p.official.then(|| origin_badge(true, true, true))}
                            {move || installed_note().map(|note| view! { <span class="plugin-version">{note}</span> })}
                            <InfoSign label=tr().plugin_facts>{move || facts.get().map(catalog_facts)}</InfoSign>
                        </span>
                    </div>
                </div>
                // One installed from this publisher has its card above: it is not described twice. By itself, so that
                // what is installed changing does not make the head anew (and close its sign).
                {
                    let summary = p.summary.clone();
                    move || ours().is_none().then(|| plugin_desc(&summary))
                }
            })}
            {adds}
            {move || action().map(|action| view! { <div class="pref-actions">{action}</div> })}
        </div>
    }
}

/// What a plugin of the catalog will be able to do, its ID, its publisher's key and its code.
fn catalog_facts(p: CatalogPlugin) -> impl IntoView {
    let all = may_read_all(&p.permissions);
    let can = p
        .permissions
        .iter()
        .map(|&perm| tr().permission(perm, all).to_owned())
        .collect();
    view! {
        {(!p.summary.is_empty()).then(|| view! { <div class="plugin-facts-desc">{p.summary.clone()}</div> })}
        {fact_lines(tr().plugin_can, can)}
        <div class="plugin-meta">{p.id.clone()}</div>
        <div class="plugin-meta">{tr().plugin_signed(&p.publisher)}</div>
        {(!p.repo.is_empty()).then(|| view! { <div class="plugin-meta">{p.repo.clone()}</div> })}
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
            <p class="pref-hint">{tr().plugin_requests(&r)}</p>
            {closed.map(|until| view! {
                <p class="plugin-banner">{tr().plugin_requests_closed(&time::ahead(until.saturating_mul(1000)))}</p>
            })}
        }
    };
    view! {
        <h3 class="pref-h">{tr().requests_title}</h3>
        <p class="pref-hint">{tr().requests_hint}</p>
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
                let n = p.grants.iter().map(|g| &g.chat_id).collect::<BTreeSet<_>>().len();
                let n = n + p.sections.iter().map(|s| &s.section).collect::<BTreeSet<_>>().len();
                return (ready && n > 0).then(|| tr().chats_once_on(n));
            }
            if !has_chats(p) {
                return None;
            }
            let held = || p.grants.iter().filter(|g| ready && there(g.until_ms, now));
            let count = |right: fn(ChatRight) -> bool| {
                let chats: BTreeSet<_> = held().filter(|g| right(g.right)).map(|g| &g.chat_id).collect();
                chats.len()
            };
            let pending = p.sections.iter().any(|s| ready && !s.pending.is_empty());
            Some(tr().chats_summary(count(|r| !r.writes()), count(ChatRight::writes), pending))
        })
    };
    let agents = move || {
        let now = c.now.get();
        info.with(|p| {
            let p = p.as_ref().filter(|p| p.enabled && !p.tools.is_empty())?;
            // Its tools, as its page counts them: the prompts are a list of their own there.
            let tools = || p.tools.iter().filter(|t| !t.is_prompt());
            let on = tools().filter(|t| t.there()).count();
            let agents = p.agents.iter().filter(|a| a.until_ms as f64 > now).count();
            Some(tr().agents_summary(on, tools().count(), agents))
        })
    };
    // What it draws, once the user turns that on.
    let draws = move || {
        let (look, backdrop) = info.with(|p| p.as_ref().map_or((false, false), |p| (p.look, p.backdrop)));
        [(look, tr().look_offered), (backdrop, tr().backdrop_offered)]
            .into_iter()
            .filter(|(has, _)| *has)
            .map(|(_, text)| text.to_owned())
    };
    let paged = Memo::new(move |_| info.with(|p| p.as_ref().is_some_and(has_page)));
    let update = move || info.with(|p| p.as_ref().and_then(|p| p.update.clone()));
    let adds = move || {
        info.with(|p| {
            let p = p.as_ref()?;
            // What the new version has: the permissions kept and those it adds.
            let then: Vec<Permission> = p.permissions.iter().chain(&p.update_adds).copied().collect();
            adds_line(p.update.as_deref()?, &p.update_adds, may_read_all(&then))
        })
    };
    let (page_id, off_id, update_id) = (id.clone(), id.clone(), id.clone());
    let remove = move |_| {
        let id = id.clone();
        act(c, busy, error, async move { bridge::remove_plugin(&id).await }, |_| {});
    };
    view! {
        <div class="plugin-card" class:off=move || !enabled()>
            {move || info.get().map(|p| plugin_about(c, p, info, busy, error))}
            // What it has for agents and in chats, in one line.
            {move || {
                let line: Vec<String> = agents().into_iter().chain(access()).chain(draws()).collect();
                (!line.is_empty()).then(|| view! { <p class="plugin-line">{line.join(" · ")}</p> })
            }}
            {adds}
            <div class="pref-actions">
                // A newer version of the same publisher in Mostik's catalog.
                {move || update().map(|version| {
                    let id = update_id.clone();
                    view! {
                        <button class="btn primary small" disabled=move || catalog_blocked(c, busy)
                            on:click=move |_| from_catalog(c, busy, error, id.clone())>
                            {tr().catalog_update(&version)}
                        </button>
                    }
                })}
                {move || (paged.get() && !c.plugins.with(|s| s.safe_mode)).then(|| {
                    let id = page_id.clone();
                    view! { <button class="btn small" on:click=move |_| open.run(id.clone())>{tr().plugin_open_page}</button> }
                })}
                {move || (!enabled() && info.with(|p| p.as_ref().is_some_and(|p| !p.grants.is_empty() || !p.sections.is_empty()))).then(|| {
                    let id = off_id.clone();
                    let revoke = move |_| {
                        let id = id.clone();
                        act(c, busy, error, async move { bridge::revoke_plugin_chats(&id, vec![], vec![], None).await }, |_| {});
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
    let asks = p.permissions.contains(&Permission::Agents);
    let draws = p.look || p.backdrop;
    p.enabled && (!p.settings.is_empty() || !p.tools.is_empty() || draws || has_chats(p) || asks)
}

/// Whether plugin `p` is on and may read or write in the chats the user lets it. One that reads all chats has
/// none to be let into.
pub(super) fn has_chats(p: &PluginInfo) -> bool {
    let may = |perm| p.permissions.contains(&perm);
    p.enabled && !may_read_all(&p.permissions) && (may(Permission::ReadChats) || may(Permission::SendMessages))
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
    let loaded = move || c.plugins.with(|s| s.catalog.signed_ms.is_some());
    let (official, reviewed) = (p.official, p.reviewed);
    view! {
        <div class="plugin-head">
            <span class="plugin-face">{plugin_icon(icon_of(&p).as_ref(), 32)}</span>
            <div class="plugin-title">
                <span class="plugin-name">{p.name.clone()}</span>
                <span class="plugin-about">
                    <span class="plugin-version">{plugin_version(&p.version)}</span>
                    {move || origin_badge(official, reviewed, loaded())}
                    <PluginFacts info/>
                </span>
            </div>
            <label class="pref-check plugin-toggle">
                <input type="checkbox" prop:checked=on disabled=move || busy.get() on:change=toggle/>
                <span>{tr().plugin_on}</span>
            </label>
        </div>
        {plugin_desc(&p.description)}
        {p.problem.clone().map(|why| view! { <p class="plugin-problem">{why}</p> })}
    }
}

/// A plugin's description on its card: two lines at most, the whole of it on hover, behind the sign and on its page.
fn plugin_desc(text: &str) -> Option<impl IntoView + use<>> {
    (!text.is_empty()).then(|| view! { <p class="plugin-desc" title=text.to_owned()>{text.to_owned()}</p> })
}

/// The sign beside a plugin's name: what the plugin may do, its commands and menu items, and what
/// it is (its ID, hash and publisher).
#[component]
pub(super) fn PluginFacts(info: Memo<Option<PluginInfo>>) -> impl IntoView {
    view! { <InfoSign label=tr().plugin_facts>{move || info.get().map(plugin_facts)}</InfoSign> }
}

/// A part of the facts of a plugin: its title and its lines, when there are any.
fn fact_lines(title: &'static str, lines: Vec<String>) -> impl IntoView {
    (!lines.is_empty()).then(|| {
        view! {
            <div class="plugin-sub">{title}</div>
            <ul class="plugin-lines">{lines.into_iter().map(|l| view! { <li>{l}</li> }).collect_view()}</ul>
        }
    })
}

fn plugin_facts(p: PluginInfo) -> impl IntoView {
    let sha: String = p.sha256.chars().take(SHA_SHOWN).collect();
    let part = fact_lines;
    let all = may_read_all(&p.permissions);
    let can = p
        .permissions
        .iter()
        .map(|&perm| tr().permission(perm, all).to_owned())
        .collect();
    let commands = p
        .commands
        .iter()
        .map(|cmd| command_line(&cmd.name, &cmd.usage, &cmd.description))
        .collect();
    let actions = p.message_actions.iter().map(|a| a.title.clone()).collect();
    view! {
        // Whole here: its card shows two lines of it, and a plugin with no page of its own has no other place.
        {(!p.description.is_empty()).then(|| view! { <div class="plugin-facts-desc">{p.description.clone()}</div> })}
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
                {p.reviewed.then(|| view! { <div class="plugin-meta">{tr().plugin_reviewed}</div> })}
            }
            .into_any()
        }}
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
        // A channel's "#" stays with its name when the line wraps.
        let chat = e.chat_id.as_ref().and_then(|id| {
            c.snap.with_untracked(|s| {
                s.chat(id)
                    .map(|ch| bridge::cleaned(&place_title(s, ch), false, 80).replacen("# ", "#\u{a0}", 1))
            })
        });
        let what = match (chat, &e.chat_id) {
            (Some(chat), _) => format!("{}: {chat}", tr().plugin_event(&e.event)),
            // A chat the user has left since: said so, not left out.
            (None, Some(_)) => format!("{}: {}", tr().plugin_event(&e.event), tr().chat_left),
            (None, None) => tr().plugin_event(&e.event),
        };
        // What went as asked is most of the log: quiet, so that what was refused or failed stands out.
        let tone = match e.outcome.as_str() {
            "denied" | "failed" => "outcome bad",
            "ok" | "cancelled" => "outcome muted",
            _ => "outcome",
        };
        let at = e.at_ms.saturating_mul(1000);
        view! {
            <tr>
                <td class="time" title=time::full(at)>{time::hm(at)}</td>
                <td class="plugin">{plugin}</td>
                <td class="what">{what}</td>
                <td class=tone>{tr().plugin_outcome(&e.outcome)}</td>
            </tr>
        }
    };
    // The lines of a day under its name ("Сегодня", "Вторник, 1 декабря"), each with its time only: the day on
    // every line took a third of the row.
    let lines = move |list: Vec<AuditEntry>| {
        let mut last = None;
        list.into_iter()
            .map(|e| {
                let at = e.at_ms.saturating_mul(1000);
                let day = time::day_key(at);
                let head = (last != Some(day)).then(|| {
                    view! { <tr class="day"><td colspan="4">{time::day_label(at)}</td></tr> }
                });
                last = Some(day);
                view! { {head}{line(e)} }
            })
            .collect_view()
    };
    view! {
        <h3 class="pref-h">
            <button class="plugin-log-toggle" aria-expanded=move || open.get().to_string() on:click=toggle>
                {move || view! { <Icon icon=if open.get() { I::ChevronDown } else { I::ChevronRight } size=16/> }}
                <span>{tr().plugin_log}</span>
            </button>
        </h3>
        <Show when=move || open.get()>
            <p class="pref-hint">{tr().plugin_log_hint}</p>
            {move || match entries.get() {
                None => None,
                Some(Err(e)) => Some(view! { <p class="pref-error">{e}</p> }.into_any()),
                Some(Ok(list)) if list.is_empty() => Some(view! { <p class="pref-hint">{tr().plugin_log_empty}</p> }.into_any()),
                Some(Ok(list)) => Some(view! {
                    <div class="plugin-log-wrap">
                        <table class="plugin-log">
                            <tbody>{lines(list)}</tbody>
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
            view! { <div class="menu-label">{tr().plugin_named(&name)}</div>{buttons} }
        })
        .collect_view();
    // However many there are, Mostik's own stay in sight.
    Some(view! { <div class="menu-sep"></div><div class="plugin-items">{items}</div> }.into_any())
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
