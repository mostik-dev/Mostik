//! A plugin's own page of Preferences: its switches, what it has for AI agents (each tool and prompt
//! with what the agent is told of it, and a switch Mostik keeps), how to connect an agent, the agents
//! let in, and the chats it may read. The page decides nothing: it calls the backend.

use leptos::ev;
use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::bridge::{self, PluginInfo, PluginTool, PluginToolParam, Writes};
use crate::i18n::tr;
use crate::icons::{I, Icon};
use crate::time;

use super::info_sign::InfoSign;
use super::plugin_access::PluginAccess;
use super::plugins::{PluginFacts, act, has_chats, has_page, icon_of, plugin_icon};
use super::state::{Ctx, ctx};

/// A command line to start `program` with, for the user to run: each part in quotes when a shell
/// would read it otherwise.
fn shell(parts: &[String]) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "-_./:@%+=".contains(c);
    parts
        .iter()
        .map(|p| {
            if !p.is_empty() && p.chars().all(plain) {
                p.clone()
            } else {
                format!("'{}'", p.replace('\'', "'\\''"))
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// A way to connect an agent.
#[derive(Clone, Copy, PartialEq)]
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
    fn what(self) -> &'static str {
        match self {
            Way::Claude | Way::Codex => tr().agents_command,
            Way::Cursor => tr().agents_json,
        }
    }
}

/// How agents are told to start `program`: the command of each client to connect it, and what
/// others have in their settings. Cursor has no command to add a server. No `agent mcp enable mostik`:
/// it starts the user's own servers without it, and in a project with a server of that name it would
/// approve that one.
fn connect_lines(program: &[String]) -> [(Way, String); 3] {
    let line = shell(program);
    let (first, rest) = program.split_first().map_or(("", &[][..]), |(f, r)| (f.as_str(), r));
    let json = serde_json::json!({ "mcpServers": { "mostik": { "command": first, "args": rest } } });
    [
        (
            Way::Claude,
            format!("claude mcp add --scope user --transport stdio mostik -- {line}"),
        ),
        (Way::Codex, format!("codex mcp add mostik -- {line}")),
        (Way::Cursor, json.to_string()),
    ]
}

/// What the page is made of, apart from what changes in place: a switch flipped does not make the
/// page anew, so it keeps the focus.
#[derive(Clone, PartialEq)]
struct Shape {
    name: String,
    version: String,
    icon: Option<(String, bool)>,
    switches: Vec<(String, String, String)>,
    tools: Vec<PluginTool>,
    chats: bool,
}

impl Shape {
    fn of(p: &PluginInfo) -> Self {
        Shape {
            name: p.name.clone(),
            version: p.version.clone(),
            icon: icon_of(p),
            switches: p
                .settings
                .iter()
                .map(|s| (s.id.clone(), s.title.clone(), s.description.clone()))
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
    let switches = (!shape.switches.is_empty()).then(|| {
        let rows = shape.switches.into_iter().map(|s| switch_row(page, s)).collect_view();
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
                <span class="plugin-version">{shape.version}</span>
                <PluginFacts info=page.info/>
            </div>
        </div>
        {move || page.error.get().map(|e| view! { <p class="pref-error">{e}</p> })}
        {switches}
        {tools}
        {prompts}
        {for_agents.then(|| agents_now(page))}
        {shape.chats.then(|| view! { <PluginAccess id=page.id() info=page.info busy=page.busy error=page.error/> })}
        {for_agents.then(|| connecting(page))}
    }
}

/// A switch of the plugin's own.
fn switch_row(page: Page, (setting, title, description): (String, String, String)) -> impl IntoView {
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
    // What it does besides answering: a sign, whose tip says it.
    let mark = match tool.writes {
        Some(Writes::Message) => Some((tr().tool_sends, true)),
        Some(Writes::Draft) => Some((tr().tool_drafts, false)),
        None => tool.asks_access.then(|| (tr().tool_asks, false)),
    };
    let told = StoredValue::new((tool.description, tool.params, tool.text));
    view! {
        <div class="tool-row" class:off=move || !on()>
            <div class="tool-head">
                <label class="pref-check">
                    <input type="checkbox" prop:checked=on on:change=toggle/>
                    <span class="tool-name"><span>{title}</span><code>{name}</code></span>
                </label>
                {mark.map(|(text, sends)| view! {
                    <span class="tool-mark" class:sends=sends role="img" aria-label=text data-tip=text><Icon icon=I::Alert size=15/></span>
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
                        {a.program.map(|p| view! { <div class="plugin-meta">{tr().agents_program(&p)}</div> })}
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
    let row = move |(way, line): (Way, String)| {
        let text = line.clone();
        let label = move || match copied.get() {
            Some((w, true)) if w == way => tr().command_copied,
            Some((w, false)) if w == way => tr().copy_failed,
            _ => tr().copy_command,
        };
        view! {
            <div class="plugin-connect">
                <span><b>{way.name()}</b>{format!(" ({})", way.what())}</span>
                <code>{line}</code>
                <button class="btn small" on:click=move |_| copy(way, text.clone())>{label}</button>
            </div>
        }
    };
    let lines = move || match program.get() {
        None => view! { <p class="pref-hint flush">{tr().agents_not_here}</p> }.into_any(),
        Some(program) => connect_lines(&program).into_iter().map(row).collect_view().into_any(),
    };
    view! {
        <h3 class="pref-h">{tr().agents_connect}</h3>
        <p class="pref-hint flush">{tr().agents_hint}</p>
        {move || c.plugins.with(|s| s.agent_problem.clone()).map(|why| view! {
            <p class="plugin-banner">{tr().agents_problem(&why)}</p>
        })}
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
            shell(&parts(&["/usr/bin/mostik", "--mcp-stdio"])),
            "/usr/bin/mostik --mcp-stdio"
        );
        assert_eq!(
            shell(&parts(&["/home/a b/it's; rm $X", ""])),
            "'/home/a b/it'\\''s; rm $X' ''"
        );
        let [claude, codex, json] = connect_lines(&parts(&["/a \"b\"", "--mcp-stdio"]));
        assert!(claude.1.ends_with("mostik -- '/a \"b\"' --mcp-stdio"));
        assert!(codex.1.ends_with("mostik -- '/a \"b\"' --mcp-stdio"));
        assert_eq!(
            json.1,
            r#"{"mcpServers":{"mostik":{"args":["--mcp-stdio"],"command":"/a \"b\""}}}"#
        );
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
}
