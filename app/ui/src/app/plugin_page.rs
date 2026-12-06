//! A plugin's own page of Preferences: its switches, what it has for AI agents (each tool and prompt
//! with what the agent is told of it, and a switch Mostik keeps), how to connect an agent, the agents
//! let in, and the chats it may read. The page decides nothing: it calls the backend.

use leptos::ev;
use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::bridge::{self, Permission, PluginInfo, PluginTool, PluginToolParam, Writes};
use crate::i18n::{plugin_version, tr};
use crate::icons::{I, Icon};
use crate::time;
use mostik_ipc::plugins::RunnerAgent;

use super::info_sign::InfoSign;
use super::plugin_access::PluginAccess;
use super::plugins::{PluginFacts, act, has_chats, has_page, icon_of, plugin_icon};
use super::state::{Ctx, ctx};

/// Whether agents start `program` on Windows: its path begins with a drive or a share.
fn on_windows(program: &[String]) -> bool {
    let path = program.first().map_or("", String::as_str);
    path.starts_with(r"\\") || path.get(1..3) == Some(r":\")
}

/// Whether both shells of Windows read `path` in double quotes as it is written: PowerShell puts values in
/// place of `$…` and takes what looks like a quote for one; cmd puts them in place of `%…%` and `!…!`, and ends a
/// command at `&`, which PowerShell may hand it without the quotes.
fn as_written(path: &str) -> bool {
    path.chars()
        .all(|c| c.is_alphanumeric() || r" \:._-()+=@,~#'[]".contains(c))
}

/// A command line of `parts`, for the user to run: each in quotes when a shell would read it otherwise. On
/// Windows as both of its shells read it: PowerShell keeps a bare `--` from what npm installs.
fn shell(parts: &[String], windows: bool) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "-_./:@%+=".contains(c);
    parts
        .iter()
        .map(|p| match windows {
            true if p != "--" && !p.is_empty() && p.chars().all(|c| plain(c) && c != '%') => p.clone(),
            true => format!("\"{p}\""),
            false if !p.is_empty() && p.chars().all(plain) => p.clone(),
            false => format!("'{}'", p.replace('\'', "'\\''")),
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// A way to connect an agent.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Way {
    Claude,
    Codex,
    Cursor,
}

impl Way {
    fn name(self) -> &'static str {
        match self {
            Way::Claude => "Claude Code",
            Way::Codex => "Codex",
            Way::Cursor => "Cursor",
        }
    }

    /// What is to copy.
    fn what(self, windows: bool) -> String {
        match self {
            Way::Claude | Way::Codex => tr().agents_command.to_owned(),
            Way::Cursor => tr().agents_json(match windows {
                true => r"%USERPROFILE%\.cursor\mcp.json",
                false => "~/.cursor/mcp.json",
            }),
        }
    }
}

/// How agents are told to start `program`: the command of each client to connect it, and what
/// others have in their settings. Cursor has no command to add a server. No `agent mcp enable mostik`:
/// it starts the user's own servers without it, and in a project with a server of that name it would
/// approve that one. Without a command both shells of Windows would read alike there is the JSON alone.
fn connect_lines(program: &[String]) -> Vec<(Way, String)> {
    let windows = on_windows(program);
    let line = |words: &str| {
        let words = words.split(' ').map(str::to_owned);
        shell(&words.chain(program.iter().cloned()).collect::<Vec<_>>(), windows)
    };
    let (first, rest) = program.split_first().map_or(("", &[][..]), |(f, r)| (f.as_str(), r));
    let json = serde_json::json!({ "mcpServers": { "mostik": { "command": first, "args": rest } } });
    let mut lines = vec![(Way::Cursor, json.to_string())];
    if !windows || program.iter().all(|p| as_written(p)) {
        lines.insert(0, (Way::Codex, line("codex mcp add mostik --")));
        let claude = line("claude mcp add --scope user --transport stdio mostik --");
        lines.insert(0, (Way::Claude, claude));
    }
    lines
}

/// What the page is made of, apart from what changes in place: a switch flipped does not make the
/// page anew, so it keeps the focus.
#[derive(Clone, PartialEq)]
struct Shape {
    name: String,
    version: String,
    description: String,
    icon: Option<(String, bool)>,
    settings: Vec<Setting>,
    tools: Vec<PluginTool>,
    chats: bool,
}

impl Shape {
    fn of(p: &PluginInfo) -> Self {
        Shape {
            name: p.name.clone(),
            version: p.version.clone(),
            description: p.description.clone(),
            icon: icon_of(p),
            settings: p
                .settings
                .iter()
                .map(|s| Setting {
                    id: s.id.clone(),
                    title: s.title.clone(),
                    description: s.description.clone(),
                    choices: s.choices.iter().map(|c| (c.id.clone(), c.title.clone())).collect(),
                })
                .collect(),
            tools: p
                .tools
                .iter()
                .map(|t| PluginTool {
                    on: true,
                    waits_for: None,
                    ..t.clone()
                })
                .collect(),
            chats: has_chats(p),
        }
    }
}

/// A setting of the plugin's own as the page shows it: a switch, or a choice of `choices` (ID, title).
#[derive(Clone, PartialEq)]
struct Setting {
    id: String,
    title: String,
    description: String,
    choices: Vec<(String, String)>,
}

/// What a part of the page works with.
#[derive(Clone, Copy)]
struct Page {
    c: Ctx,
    id: StoredValue<String>,
    info: Memo<Option<PluginInfo>>,
    busy: RwSignal<bool>,
    error: RwSignal<Option<String>>,
}

impl Page {
    fn id(self) -> String {
        self.id.get_value()
    }

    /// Turns tools `keys` on or off.
    fn set_tools(self, keys: Vec<String>, on: bool) {
        let id = self.id();
        act(
            self.c,
            self.busy,
            self.error,
            async move { bridge::set_plugin_tools(&id, keys, on).await },
            |_| {},
        );
    }
}

/// The page of plugin `id`. A plugin that is gone or turned off shows that it is.
#[component]
pub(super) fn PrefPluginPage(id: String) -> impl IntoView {
    let c = ctx();
    if c.live {
        crate::ops::load_plugins(c);
    }
    let info = {
        let id = id.clone();
        Memo::new(move |_| c.plugins.with(|s| s.plugins.iter().find(|p| p.id == id).cloned()))
    };
    let page = Page {
        c,
        id: StoredValue::new(id),
        info,
        busy: RwSignal::new(false),
        error: RwSignal::new(None),
    };
    let shape = Memo::new(move |_| info.with(|p| p.as_ref().filter(|p| has_page(p)).map(Shape::of)));
    move || match shape.get() {
        None => view! { <p class="pref-hint flush">{tr().plugin_settings_gone}</p> }.into_any(),
        Some(shape) => whole(page, shape).into_any(),
    }
}

fn whole(page: Page, shape: Shape) -> impl IntoView {
    let (prompts, tools): (Vec<PluginTool>, Vec<PluginTool>) = shape.tools.into_iter().partition(PluginTool::is_prompt);
    let for_agents = !tools.is_empty() || !prompts.is_empty();
    // Only this: what else changes of the plugin would make the section again, and take the focus off its lists.
    let asks_agents = Memo::new(move |_| {
        page.info
            .with(|p| p.as_ref().is_some_and(|p| p.permissions.contains(&Permission::Agents)))
    });
    let switches = (!shape.settings.is_empty()).then(|| {
        let rows = shape
            .settings
            .into_iter()
            .map(|s| match s.choices.is_empty() {
                true => switch_row(page, s).into_any(),
                false => choice_row(page, s).into_any(),
            })
            .collect_view();
        view! {
            <h3 class="pref-h">{tr().plugin_switches}</h3>
            <p class="pref-hint flush">{tr().plugin_settings_hint}</p>
            {rows}
        }
    });
    let tools = (!tools.is_empty()).then(|| tool_list(page, tr().tools_title, tr().tools_hint, tools));
    let prompts = (!prompts.is_empty()).then(|| tool_list(page, tr().prompts_title, tr().prompts_hint, prompts));
    view! {
        <div class="plugin-head">
            <span class="plugin-face">{plugin_icon(shape.icon.as_ref(), 32)}</span>
            <div class="plugin-title">
                <span class="plugin-name">{shape.name}</span>
                <span class="plugin-about">
                    <span class="plugin-version">{plugin_version(&shape.version)}</span>
                    <PluginFacts info=page.info/>
                </span>
            </div>
        </div>
        // Whole here: its card shows two lines of it.
        {(!shape.description.is_empty()).then(|| view! { <p class="plugin-page-desc">{shape.description}</p> })}
        {move || page.error.get().map(|e| view! { <p class="pref-error">{e}</p> })}
        {switches}
        {tools}
        {prompts}
        {for_agents.then(|| agents_now(page))}
        {shape.chats.then(|| view! { <PluginAccess id=page.id() info=page.info busy=page.busy error=page.error/> })}
        {for_agents.then(|| connecting(page))}
        {move || asks_agents.get().then(|| runner(page))}
    }
}

/// The runner of AI agents the plugin asks: whether it is connected, its agents, and the programs let in once for
/// all, each of which may be forgotten.
fn runner(page: Page) -> impl IntoView {
    let c = page.c;
    let runner = Memo::new(move |_| c.plugins.with(|s| s.runner.clone()));
    // The command copied last, and whether it was.
    let copied: RwSignal<Option<(String, bool)>> = RwSignal::new(None);
    let command = move |line: String| {
        let text = line.clone();
        let label = {
            let line = line.clone();
            move || match copied.get() {
                Some((l, true)) if l == line => tr().command_copied,
                Some((l, false)) if l == line => tr().copy_failed,
                _ => tr().copy_command,
            }
        };
        let copy = move |_| {
            let text = text.clone();
            let write = window().navigator().clipboard().write_text(&text);
            spawn_local(async move {
                let done = wasm_bindgen_futures::JsFuture::from(write).await.is_ok();
                copied.try_set(Some((text, done)));
            });
        };
        let whole = line.clone();
        view! {
            <div class="runner-program">
                <code title=whole><bdi>{line}</bdi></code>
                <button class="btn small" on:click=copy>{label}</button>
            </div>
        }
    };
    view! {
        <h3 class="pref-h">{tr().runner_title}</h3>
        {move || runner.get().map(|r| {
            let status = match (r.connected, r.client.as_deref()) {
                (true, Some(client)) => tr().runner_on(client),
                _ => tr().runner_off.to_owned(),
            };
            // How to start it: the program let in last, or its name.
            let start = (!r.connected).then(|| {
                let line = match r.command.is_empty() {
                    true => "mostik-agents".to_owned(),
                    false => r.command.clone(),
                };
                view! {
                    <p class="pref-hint flush">{tr().runner_hint}</p>
                    <p class="pref-hint flush">{tr().runner_start}</p>
                    {command(line.clone())}
                    <p class="pref-hint flush">{tr().runner_autostart}</p>
                    {command(format!("{line} --autostart on"))}
                }
            });
            let agents = r.agents.iter().map(|a| {
                let line = match (&a.version, &a.why) {
                    (_, Some(why)) => format!("{}: {why}", a.title),
                    (Some(v), None) => format!("{} {v}", a.title),
                    (None, None) => a.title.clone(),
                };
                view! { <p class="pref-hint flush">{line}</p> }
            }).collect_view();
            let programs = r.remembered.clone();
            let remembered = (!programs.is_empty()).then(|| {
                let rows = programs.into_iter().map(|program| {
                    let forget = program.clone();
                    let whole = program.clone();
                    let go = move |_| {
                        let program = forget.clone();
                        act(c, page.busy, page.error, async move { bridge::forget_runner(&program).await }, |_| {});
                    };
                    view! {
                        <div class="runner-program">
                            <code title=whole><bdi>{program}</bdi></code>
                            <button class="btn small" disabled=move || page.busy.get() on:click=go>{tr().runner_forget}</button>
                        </div>
                    }
                }).collect_view();
                view! { <p class="pref-hint flush">{tr().runner_let_in}</p>{rows} }
            });
            view! { <p class="pref-hint flush">{status}</p>{start}{agents}{remembered} }
        })}
        <div class="pref-grid">{agent_defaults(page)}{keep(page)}</div>
    }
}

/// The saved profile and model of a new conversation's agent.
type Defaults = (Option<String>, Option<String>);

/// The profile and the model of the agent a new conversation has: of those the runner tells (those it told when
/// it was last connected, while it is not), and the one saved though it no longer tells it, which may be set back
/// to the default.
fn agent_defaults(page: Page) -> impl IntoView {
    let c = page.c;
    // The runner's first ready agent: the one a new conversation is with; with whether it is connected: only
    // then is something saved missing.
    let lists = Memo::new(move |_| {
        c.plugins.with(|s| {
            let r = s.runner.as_ref();
            let connected = r.is_some_and(|r| r.connected);
            let agents = r.map(|r| if connected { &r.agents } else { &r.known });
            let a = agents.and_then(|all| all.iter().find(|a| a.ready).or(all.first()));
            // Profiles only of a runner that takes them: else a conversation of one would never be asked.
            let profiles = |a: &RunnerAgent| if a.profile { a.profiles.clone() } else { vec![] };
            (
                connected,
                a.map(|a| (profiles(a), a.models.clone())).unwrap_or_default(),
            )
        })
    });
    let chosen = Memo::new(move |_| {
        page.info.with(|p| {
            p.as_ref()
                .and_then(|p| p.chat.as_ref())
                .map(|c| (c.profile.clone(), c.model.clone()))
                .unwrap_or_default()
        })
    });
    // The lists, each with what is saved though not in it: the rows are made again only when these change, and
    // what is chosen follows in place.
    let rows = Memo::new(move |_| {
        let (connected, (profiles, models)) = lists.get();
        let (profile, model) = chosen.get();
        let with = |mut list: Vec<String>, now: Option<String>| -> (Vec<String>, Option<String>) {
            let gone = now.filter(|n| !list.contains(n));
            list.extend(gone.clone());
            (list, gone.filter(|_| connected))
        };
        (with(profiles, profile), with(models, model))
    });
    let set = move |profile: Option<String>, model: Option<String>| {
        let id = page.id();
        act(
            c,
            page.busy,
            page.error,
            async move { bridge::plugin_chat_agent(&id, profile, model).await },
            |_| {},
        );
    };
    // `of` gives the saved value of the row from both; `pick` saves its new one.
    let select = move |title: &'static str,
                       (options, gone): (Vec<String>, Option<String>),
                       of: fn(&Defaults) -> &Option<String>,
                       pick: fn(&Defaults, Option<String>) -> Defaults| {
        let change = move |e: ev::Event| {
            let value = event_target_value(&e);
            let now = chosen.get_untracked();
            // The list follows the backend: back to what it has until that answers.
            event_target::<web_sys::HtmlSelectElement>(&e).set_value(of(&now).as_deref().unwrap_or(""));
            let (profile, model) = pick(&now, Some(value).filter(|v| !v.is_empty()));
            set(profile, model);
        };
        let items = options
            .into_iter()
            .map(|o| {
                let text = match gone.as_deref() == Some(o.as_str()) {
                    true => format!("{o} ({})", tr().agent_missing),
                    false => o.clone(),
                };
                let value = o.clone();
                let on = move || chosen.with(|c| of(c).as_deref() == Some(o.as_str()));
                view! { <option value=value prop:selected=on>{text}</option> }
            })
            .collect_view();
        view! {
            <label class="pref-choice">
                <span>{title}</span>
                <select class="pref-select" on:change=change>
                    <option value="" prop:selected=move || chosen.with(|c| of(c).is_none())>{tr().agent_default}</option>
                    {items}
                </select>
            </label>
        }
    };
    move || {
        let (profiles, models) = rows.get();
        let profile_row =
            (!profiles.0.is_empty()).then(|| select(tr().agent_profile, profiles, |c| &c.0, |c, p| (p, c.1.clone())));
        let model_row =
            (!models.0.is_empty()).then(|| select(tr().agent_model, models, |c| &c.1, |c, m| (c.0.clone(), m)));
        let later = (profile_row.is_none() && model_row.is_none() && !lists.with(|l| l.0))
            .then(|| view! { <p class="pref-hint flush pref-grid-wide">{tr().agent_lists_later}</p> });
        view! { {later}{profile_row}{model_row} }
    }
}

/// How many days the conversations of the plugin's chat stay after they were last written in.
fn keep(page: Page) -> impl IntoView {
    let chosen = Memo::new(move |_| {
        page.info.with(|p| {
            p.as_ref()
                .and_then(|p| p.chat.as_ref())
                .map(|c| c.keep)
                .filter(|d| mostik_ipc::plugins::KEEP_DAYS.contains(d))
                .unwrap_or(mostik_ipc::plugins::KEEP_DAYS_DEFAULT)
        })
    });
    let pick = move |e: ev::Event| {
        let Ok(days) = event_target_value(&e).parse::<u8>() else {
            return;
        };
        // The list follows the backend: back to what it has until that answers, and keeps its focus.
        event_target::<web_sys::HtmlSelectElement>(&e).set_value(&chosen.get_untracked().to_string());
        let id = page.id();
        act(
            page.c,
            page.busy,
            page.error,
            async move { bridge::plugin_chat_keep(&id, days).await },
            |_| {},
        );
    };
    let options = mostik_ipc::plugins::KEEP_DAYS
        .into_iter()
        .map(|d| view! { <option value=d.to_string() prop:selected=move || chosen.get() == d>{tr().keep_days(d)}</option> })
        .collect_view();
    view! {
        <label class="pref-choice">
            <span>{tr().conv_keep}</span>
            <select class="pref-select" on:change=pick>{options}</select>
        </label>
    }
}

/// A switch of the plugin's own.
fn switch_row(page: Page, s: Setting) -> impl IntoView {
    let Setting {
        id: setting,
        title,
        description,
        ..
    } = s;
    let of = setting.clone();
    let on = Memo::new(move |_| {
        page.info.with(|p| {
            p.as_ref()
                .is_some_and(|p| p.settings.iter().any(|s| s.id == of && s.on))
        })
    });
    let toggle = move |e: ev::Event| {
        let was = on.get_untracked();
        // The box follows the backend, and keeps its focus: it is not disabled meanwhile.
        event_target::<web_sys::HtmlInputElement>(&e).set_checked(was);
        let (id, setting) = (page.id(), setting.clone());
        act(
            page.c,
            page.busy,
            page.error,
            async move { bridge::set_plugin_setting(&id, &setting, !was).await },
            |_| {},
        );
    };
    view! {
        <label class="pref-check">
            <input type="checkbox" prop:checked=on on:change=toggle/>
            <span>{title}</span>
        </label>
        {(!description.is_empty()).then(|| view! { <p class="pref-hint">{description}</p> })}
    }
}

/// A choice of the plugin's own: its title, and its values to pick one of.
fn choice_row(page: Page, s: Setting) -> impl IntoView {
    let Setting {
        id: setting,
        title,
        description,
        choices,
    } = s;
    let of = setting.clone();
    let chosen = Memo::new(move |_| {
        page.info.with(|p| {
            p.as_ref()
                .and_then(|p| p.settings.iter().find(|s| s.id == of))
                .and_then(|s| s.chosen.clone())
        })
    });
    let pick = move |e: ev::Event| {
        let choice = event_target_value(&e);
        // The list follows the backend: back to what it has until that answers, and keeps its focus.
        if let Some(was) = chosen.get_untracked() {
            event_target::<web_sys::HtmlSelectElement>(&e).set_value(&was);
        }
        let (id, setting) = (page.id(), setting.clone());
        act(
            page.c,
            page.busy,
            page.error,
            async move { bridge::set_plugin_choice(&id, &setting, &choice).await },
            |_| {},
        );
    };
    let options = choices
        .into_iter()
        .map(|(id, title)| {
            let value = id.clone();
            view! { <option value=value prop:selected=move || chosen.get().as_deref() == Some(id.as_str())>{title}</option> }
        })
        .collect_view();
    view! {
        <label class="pref-choice">
            <span>{title}</span>
            <select class="pref-select" on:change=pick>{options}</select>
        </label>
        {(!description.is_empty()).then(|| view! { <p class="pref-hint flush">{description}</p> })}
    }
}

/// Tools or prompts: how many are on, all at once, and each by itself.
fn tool_list(page: Page, title: &'static str, hint: &'static str, list: Vec<PluginTool>) -> impl IntoView {
    let keys: Vec<String> = list.iter().map(|t| t.key.clone()).collect();
    let total = keys.len();
    let of = keys.clone();
    let on = Memo::new(move |_| {
        page.info.with(|p| {
            let tools = p.iter().flat_map(|p| &p.tools);
            tools.filter(|t| t.on && of.contains(&t.key)).count()
        })
    });
    let all = move |on: bool| {
        let keys = keys.clone();
        move |_| page.set_tools(keys.clone(), on)
    };
    view! {
        <h3 class="pref-h">{title}</h3>
        <p class="pref-hint flush">{hint}</p>
        <div class="tools-all">
            <span>{move || tr().tools_count(on.get(), total)}</span>
            <button class="btn small" disabled=move || page.busy.get() || on.get() == total on:click=all(true)>
                {tr().tools_all_on}
            </button>
            <button class="btn small" disabled=move || page.busy.get() || on.get() == 0 on:click=all(false)>
                {tr().tools_all_off}
            </button>
        </div>
        {list.into_iter().map(|t| tool_row(page, t)).collect_view()}
    }
}

/// A tool or a prompt: its switch, and the sign that shows what the agent is told of it.
fn tool_row(page: Page, tool: PluginTool) -> impl IntoView {
    let state = Memo::new({
        let key = tool.key.clone();
        move |_| {
            page.info.with(|p| {
                let tool = p.iter().flat_map(|p| &p.tools).find(|t| t.key == key)?;
                Some((tool.on, tool.waits_for.clone()))
            })
        }
    });
    let on = move || state.with(|s| s.as_ref().is_some_and(|(on, _)| *on));
    let waits = move || {
        let (on, waits_for) = state.get()?;
        waits_for.filter(|_| on)
    };
    let name = tool.name().to_owned();
    let key = tool.key;
    let toggle = move |e: ev::Event| {
        let was = untrack(on);
        event_target::<web_sys::HtmlInputElement>(&e).set_checked(was);
        page.set_tools(vec![key.clone()], !was);
    };
    let title = tool.title.clone();
    // What it does besides answering: a sign of its own, whose tip says it.
    let mark = match tool.writes {
        Some(Writes::Message) => Some((I::Send, tr().tool_sends, true)),
        Some(Writes::Draft) => Some((I::Pencil, tr().tool_drafts, false)),
        None => tool.asks_access.then(|| (I::Key, tr().tool_asks, false)),
    };
    let told = StoredValue::new((tool.description, tool.params, tool.text));
    view! {
        <div class="tool-row" class:off=move || !on()>
            <div class="tool-head">
                <label class="pref-check">
                    <input type="checkbox" prop:checked=on on:change=toggle/>
                    <span class="tool-name"><span>{title}</span><code>{name}</code></span>
                </label>
                {mark.map(|(icon, text, sends)| view! {
                    <span class="tool-mark" class:sends=sends role="img" aria-label=text data-tip=text><Icon icon=icon size=15/></span>
                })}
                <InfoSign label=tr().tool_more>{move || told.with_value(|(d, p, t)| agent_sees(d, p, t.as_deref()))}</InfoSign>
            </div>
            {move || waits().map(|title| view! { <p class="pref-hint">{tr().tool_waits(&title)}</p> })}
        </div>
    }
}

/// What the agent is told of a tool or a prompt, word for word.
fn agent_sees(description: &str, params: &[PluginToolParam], text: Option<&str>) -> impl IntoView + use<> {
    let params = (!params.is_empty()).then(|| {
        let rows = params.iter().map(|p| {
            let required = p
                .required
                .then(|| view! { <span class="tool-required">{tr().tool_required}</span> });
            view! { <li><code>{p.name.clone()}</code>{required}<span class="tool-text">{p.description.clone()}</span></li> }
        });
        view! {
            <div class="plugin-sub">{tr().tool_params}</div>
            <ul class="tool-params">{rows.collect_view()}</ul>
        }
    });
    let text = text.map(|text| {
        view! {
            <div class="plugin-sub">{tr().prompt_text}</div>
            <pre class="tool-prompt">{text.to_owned()}</pre>
        }
    });
    view! {
        <div class="plugin-sub">{tr().tool_more}</div>
        <p class="tool-text">{description.to_owned()}</p>
        {params}
        {text}
    }
}

/// The agents let in now, and whether others may ask.
fn agents_now(page: Page) -> impl IntoView {
    let c = page.c;
    let agents = Memo::new(move |_| {
        page.info
            .with(|p| p.as_ref().map(|p| p.agents.clone()).unwrap_or_default())
    });
    let refused = Memo::new(move |_| page.info.with(|p| p.as_ref().and_then(|p| p.agents_refused_until_ms)));
    let disconnect = move |_| {
        let id = page.id();
        act(
            c,
            page.busy,
            page.error,
            async move { bridge::disconnect_agents(&id).await },
            |_| {},
        );
    };
    let may_ask = move |_| {
        let id = page.id();
        act(
            c,
            page.busy,
            page.error,
            async move { bridge::allow_agents(&id).await },
            |_| {},
        );
    };
    let list = move || {
        let now = c.now.get();
        let list: Vec<_> = agents.get().into_iter().filter(|a| a.until_ms as f64 > now).collect();
        if list.is_empty() {
            return view! { <p class="pref-hint flush">{tr().agents_none}</p> }.into_any();
        }
        view! {
            <ul class="plugin-lines">
                {list.into_iter().map(|a| view! {
                    <li>
                        <span>{a.client}</span>
                        <span class="plugin-until">{tr().grant_expires(&time::ahead(a.until_ms.saturating_mul(1000)))}</span>
                        {(!a.programs.is_empty()).then(|| view! { <div class="plugin-meta">{tr().agents_program(&a.programs)}</div> })}
                    </li>
                }).collect_view()}
            </ul>
            <div class="pref-actions">
                <button class="btn small" disabled=move || page.busy.get() on:click=disconnect>{tr().agents_disconnect}</button>
            </div>
        }
        .into_any()
    };
    let refusal = move || {
        let until = refused.get().filter(|&until| until as f64 > c.now.get())?;
        Some(view! {
            <div class="plugin-banner">
                <p>{tr().agents_refused(&time::ahead(until.saturating_mul(1000)))}</p>
                <button class="btn small" disabled=move || page.busy.get() on:click=may_ask>{tr().agents_may_ask}</button>
            </div>
        })
    };
    view! {
        <h3 class="pref-h">{tr().agents_now}</h3>
        {list}
        {refusal}
    }
}

/// How to connect an agent: a line for each client, copied with a button.
fn connecting(page: Page) -> impl IntoView {
    let c = page.c;
    let program = Memo::new(move |_| c.plugins.with(|s| s.agent_command.clone()));
    // The line copied last, and whether it was.
    let copied: RwSignal<Option<(Way, bool)>> = RwSignal::new(None);
    let copy = move |way: Way, text: String| {
        let write = window().navigator().clipboard().write_text(&text);
        spawn_local(async move {
            let done = wasm_bindgen_futures::JsFuture::from(write).await.is_ok();
            copied.try_set(Some((way, done)));
        });
    };
    let row = move |windows: bool, (way, line): (Way, String)| {
        let text = line.clone();
        let label = move || match copied.get() {
            Some((w, true)) if w == way => tr().command_copied,
            Some((w, false)) if w == way => tr().copy_failed,
            _ => tr().copy_command,
        };
        view! {
            <div class="plugin-connect">
                <span><b>{way.name()}</b>{format!(" ({})", way.what(windows))}</span>
                <code>{line}</code>
                <button class="btn small" on:click=move |_| copy(way, text.clone())>{label}</button>
            </div>
        }
    };
    let problem = Memo::new(move |_| c.plugins.with(|s| s.agent_problem.clone()));
    let lines = move || match program.get() {
        // What keeps them from connecting is said above.
        None if problem.with(Option::is_some) => ().into_any(),
        None => view! { <p class="pref-hint flush">{tr().agents_not_here}</p> }.into_any(),
        Some(program) => {
            let windows = on_windows(&program);
            let rows = connect_lines(&program).into_iter().map(|l| row(windows, l));
            rows.collect_view().into_any()
        }
    };
    view! {
        <h3 class="pref-h">{tr().agents_connect}</h3>
        <p class="pref-hint flush">{tr().agents_hint}</p>
        {move || problem.get().map(|why| view! { <p class="plugin-banner">{tr().agents_problem(&why)}</p> })}
        {lines}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_is_quoted_for_a_shell() {
        let parts = |p: &[&str]| p.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(
            shell(&parts(&["/usr/bin/mostik", "--mcp-stdio"]), false),
            "/usr/bin/mostik --mcp-stdio"
        );
        assert_eq!(
            shell(&parts(&["/home/a b/it's; rm $X", ""]), false),
            "'/home/a b/it'\\''s; rm $X' ''"
        );
        let three = |p: &[&str]| <[(Way, String); 3]>::try_from(connect_lines(&parts(p))).ok().unwrap();
        let [claude, codex, json] = three(&["/a \"b\"", "--mcp-stdio"]);
        assert!(claude.1.ends_with("mostik -- '/a \"b\"' --mcp-stdio"));
        assert!(codex.1.ends_with("mostik -- '/a \"b\"' --mcp-stdio"));
        assert_eq!(
            json.1,
            r#"{"mcpServers":{"mostik":{"args":["--mcp-stdio"],"command":"/a \"b\""}}}"#
        );
    }

    #[test]
    fn on_windows_both_shells_take_the_line() {
        let parts = |p: &[&str]| p.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        let path = r"C:\Program Files\Mostik\mostik.exe";
        let three = <[(Way, String); 3]>::try_from(connect_lines(&parts(&[path, "--mcp-stdio"])));
        let [claude, codex, json] = three.ok().unwrap();
        assert_eq!(
            claude.1,
            format!("claude mcp add --scope user --transport stdio mostik \"--\" \"{path}\" --mcp-stdio")
        );
        assert_eq!(codex.1, format!("codex mcp add mostik \"--\" \"{path}\" --mcp-stdio"));
        assert!(
            json.1.contains(r#""command":"C:\\Program Files\\Mostik\\mostik.exe""#),
            "{}",
            json.1
        );
        assert!(on_windows(&parts(&[r"\\server\share\mostik.exe"])) && !on_windows(&parts(&["/opt/mostik"])));
        // A path one of them would read otherwise is for the JSON alone.
        for odd in [
            r"C:\$(calc)\m.exe",
            r"C:\a`b\m.exe",
            r"C:\%TEMP%\m.exe",
            r"C:\!TEMP!\m.exe",
            r"C:\R&D\m.exe",
            "C:\\a“b\\m.exe",
        ] {
            let lines = connect_lines(&parts(&[odd, "--mcp-stdio"]));
            assert!(lines.len() == 1 && lines[0].0 == Way::Cursor, "{odd}");
        }
        assert!(!on_windows(&[]) && !on_windows(&parts(&["я:"])));
    }

    #[test]
    fn a_switch_flipped_does_not_make_the_page_anew() {
        let tool = |on, waits_for: Option<&str>| PluginTool {
            key: "find".into(),
            on,
            waits_for: waits_for.map(str::to_owned),
            ..PluginTool::default()
        };
        let plugin = |t: PluginTool| PluginInfo {
            enabled: true,
            tools: vec![t],
            ..PluginInfo::default()
        };
        let (on, off) = (plugin(tool(true, None)), plugin(tool(false, Some("Deep"))));
        assert!(has_page(&on) && Shape::of(&on) == Shape::of(&off));
        assert!(!has_page(&PluginInfo::default()));
    }

    #[test]
    fn a_plugin_that_reads_all_chats_has_no_chats_to_give() {
        use crate::bridge::Permission::{OpenLinks, ReadChats};
        let plugin = |permissions: Vec<crate::bridge::Permission>| PluginInfo {
            enabled: true,
            permissions,
            ..PluginInfo::default()
        };
        assert!(!has_chats(&plugin(vec![ReadChats])) && !has_page(&plugin(vec![ReadChats])));
        assert!(has_chats(&plugin(vec![ReadChats, OpenLinks])));
    }
}
