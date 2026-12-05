//! A plugin's own chat: Mostik's, beside the user's chats, never sent to Telemost (see
//! `mostik_plugin_api::Permission::Chat`). Its messages, the user's and Mostik's lines about the runs are
//! told apart by the page itself, never by what a plugin writes: the plugin's name and picture, the user's
//! own name and photo as in their chats, Mostik's. Messages of one author a few minutes apart go together
//! and days have their line, as in a chat. A link in a message opens that message of a chat. A button of the
//! plugin's message runs it, one press at a time, and so does each message the user writes, when the plugin
//! has a field for them (`mostik_plugin_api::Manifest::chat_input`); what failed of a press shows by its
//! message.

use leptos::ev;
use leptos::html::Div;
use leptos::prelude::*;
use leptos::task::spawn_local;
use wasm_bindgen::JsCast;

use crate::bridge::{self, PluginChat, PluginPost, PostAuthor, PostPart};
use crate::i18n::tr;
use crate::icons::{I, Icon};
use crate::{ops, time};

use super::avatar::{Avatar, face};
use super::plugins::{icon_of, plugin_icon};
use super::state::{Ctx, ViewMode, ctx};

/// How far apart two messages of one author may be to go together, as in a chat.
const TOGETHER_US: u64 = 5 * 60 * 1_000_000;

/// A button of a message: the message, its time and revision as shown, and the action.
type Press = (u64, u64, u64, String);

/// The press under way, of message `n` and its action, and what failed of the last one, by its message.
#[derive(Clone, Copy)]
struct Pressing {
    now: RwSignal<Option<(u64, String)>>,
    failed: RwSignal<Option<(u64, String)>>,
    press: Callback<Press>,
}

/// Opens plugin `id`'s own chat.
pub(crate) fn open_plugin_chat(c: Ctx, id: String) {
    c.plugin_chat.set(Some(id));
    c.view.set(ViewMode::PluginChat);
}

/// The chat of the plugin [`Ctx::plugin_chat`] names.
#[component]
pub(super) fn PluginChatView() -> impl IntoView {
    let c = ctx();
    let id = Memo::new(move |_| c.plugin_chat.get().unwrap_or_default());
    let info = Memo::new(move |_| {
        let id = id.get();
        c.plugins.with(|s| s.plugins.iter().find(|p| p.id == id).cloned())
    });
    let chat = RwSignal::new(PluginChat::default());
    // The day of today, which changes once a day: "Today" and "Yesterday" follow it.
    let today = Memo::new(move |_| time::day_key((c.now.get() * 1000.0) as u64));
    let error = RwSignal::new(None::<String>);
    let sending = RwSignal::new(false);
    let list = NodeRef::<Div>::new();
    // The newest message shown: the list goes down to a new one, not to one changed in place.
    let newest = StoredValue::new(None::<(String, u64)>);
    // Read again when a plugin's chat changes, and when another one is opened.
    Effect::new(move |_| {
        c.plugin_chat_news.track();
        let id = id.get();
        if id.is_empty() || !c.live {
            return;
        }
        spawn_local(async move {
            if let Ok(got) = bridge::plugin_chat(&id).await
                && c.plugin_chat.get_untracked().as_deref() == Some(id.as_str())
            {
                chat.try_set(got);
            }
        });
    });
    // What is shown is seen, and the list shows its newest when one comes.
    Effect::new(move |_| {
        let (last, read) = chat.with(|ch| (ch.posts.last().map(|p| p.n), ch.read));
        let shown = Some((id.get_untracked(), last.unwrap_or(0)));
        if newest.get_value() != shown {
            newest.set_value(shown);
            request_animation_frame(move || {
                if let Some(el) = list.get_untracked() {
                    el.set_scroll_top(el.scroll_height());
                }
            });
        }
        if let Some(last) = last.filter(|l| *l > read) {
            let id = id.get_untracked();
            spawn_local(async move {
                if let Ok(state) = bridge::plugin_chat_read(&id, last).await {
                    ops::set_plugins(c, state);
                }
            });
        }
    });
    let name = move || info.with(|p| p.as_ref().map(|p| p.name.clone()).unwrap_or_default());
    let on = move || info.with(|p| p.as_ref().is_some_and(|p| p.enabled));
    let input = move || info.with(|p| p.as_ref().and_then(|p| p.chat.as_ref()).is_some_and(|ch| ch.input));
    let muted = move || info.with(|p| p.as_ref().and_then(|p| p.chat.as_ref()).is_some_and(|ch| ch.muted));
    let icon = move || info.with(|p| p.as_ref().and_then(icon_of));
    let mute = move |_| {
        let (id, muted) = (id.get_untracked(), !muted());
        spawn_local(async move {
            if let Ok(state) = bridge::plugin_chat_mute(&id, muted).await {
                ops::set_plugins(c, state);
            }
        });
    };
    let send = move |text: String| {
        let id = id.get_untracked();
        if sending.get_untracked() || text.trim().is_empty() {
            return false;
        }
        if !c.live {
            error.set(Some(tr().only_in_app_plugins.into()));
            return false;
        }
        sending.set(true);
        error.set(None);
        spawn_local(async move {
            match bridge::plugin_chat_send(&id, &text).await {
                Ok(got) => {
                    if c.plugin_chat.get_untracked().as_deref() == Some(id.as_str()) {
                        chat.try_set(got);
                    }
                }
                Err(e) => {
                    error.try_set(Some(e));
                }
            }
            sending.try_set(false);
        });
        true
    };
    let (now, failed) = (
        RwSignal::new(None::<(u64, String)>),
        RwSignal::new(None::<(u64, String)>),
    );
    let press = Callback::new(move |(n, ts, rev, action): Press| {
        if now.get_untracked().is_some() || sending.get_untracked() {
            return;
        }
        if !c.live {
            failed.set(Some((n, tr().only_in_app_plugins.into())));
            return;
        }
        let id = id.get_untracked();
        now.set(Some((n, action.clone())));
        failed.set(None);
        spawn_local(async move {
            let got = bridge::plugin_chat_press(&id, (n, ts, rev), &action).await;
            if c.plugin_chat.get_untracked().as_deref() == Some(id.as_str()) {
                match got {
                    Ok(got) => {
                        chat.try_set(got);
                    }
                    Err(e) => {
                        failed.try_set(Some((n, e)));
                        // The message may have changed or gone: as it is now.
                        if let Ok(got) = bridge::plugin_chat(&id).await
                            && c.plugin_chat.get_untracked().as_deref() == Some(id.as_str())
                        {
                            chat.try_set(got);
                        }
                    }
                }
            }
            now.try_set(None);
            // Back on the button, where it still is (it was off while the plugin ran), or on another of its message.
            request_animation_frame(move || focus_button(list, n, &action));
        });
    });
    let pressing = Pressing { now, failed, press };
    view! {
        <header class="ch-header">
            <div class="ch-title-row">
                <div class="ch-title">
                    <span class="ch-kind">{move || plugin_icon(icon().as_ref(), 18)}</span>
                    <span>{name}</span>
                </div>
                <button class="icon-btn" title=move || if muted() { tr().plugin_chat_unmute } else { tr().plugin_chat_mute }
                    on:click=mute>
                    {move || if muted() { view! { <Icon icon=I::BellOff size=16/> } } else { view! { <Icon icon=I::Bell size=16/> } }}
                </button>
            </div>
            <div class="plugin-chat-note">{tr().plugin_chat_note}</div>
        </header>
        <div class="messages plugin-chat" node_ref=list>
            {move || chat.with(|ch| ch.posts.is_empty()).then(|| view! {
                <div class="empty-state"><h3>{tr().plugin_chat_empty}</h3></div>
            })}
            <For
                each=move || lines(chat.get().posts)
                key=|l| (l.post.n, l.post.ts, l.post.rev, l.post.edited, l.together, l.new_day)
                children=move |l: Line| view! {
                    <Post line=l name=Signal::derive(name) icon=Signal::derive(icon) today=today
                        pressing=pressing on=Signal::derive(move || on() && !sending.get())/>
                }
            />
        </div>
        {move || error.get().map(|e| view! { <div class="plugin-chat-error">{e}</div> })}
        {move || match (on(), input()) {
            (true, true) => view! { <Field send=send sending=sending name=Signal::derive(name)/> }.into_any(),
            // It answers only its buttons.
            (true, false) => ().into_any(),
            (false, _) => view! { <div class="read-only-note">{tr().plugin_chat_off}</div> }.into_any(),
        }}
    }
}

/// Focuses button `action` of message `n` in `list`, or, when the press took it away, the first one the message
/// still has.
fn focus_button(list: NodeRef<Div>, n: u64, action: &str) {
    let Some(el) = list.get_untracked() else { return };
    let find = |selector: String| {
        el.query_selector(&selector)
            .ok()
            .flatten()
            .and_then(|b| b.dyn_into::<web_sys::HtmlElement>().ok())
    };
    let button = find(format!("button[data-n=\"{n}\"][data-action=\"{action}\"]"))
        .or_else(|| find(format!("button[data-n=\"{n}\"]")));
    if let Some(b) = button {
        let _ = b.focus();
    }
}

/// A message as the chat shows it: with the one before of its author a few minutes ago, and the first of its day.
#[derive(Clone)]
struct Line {
    post: PluginPost,
    together: bool,
    new_day: bool,
}

fn lines(posts: Vec<PluginPost>) -> Vec<Line> {
    let mut out: Vec<Line> = Vec::with_capacity(posts.len());
    for post in posts {
        let before = out.last().map(|l| &l.post);
        let new_day = before.is_none_or(|b| time::day_key(b.ts) != time::day_key(post.ts));
        let together =
            !new_day && before.is_some_and(|b| b.author == post.author && post.ts.saturating_sub(b.ts) < TOGETHER_US);
        out.push(Line {
            post,
            together,
            new_day,
        });
    }
    out
}

/// A message of the chat: who wrote it is the page's to say. The user's as in their chats, with their name
/// and photo.
#[component]
fn Post(
    line: Line,
    name: Signal<String>,
    icon: Signal<Option<(String, bool)>>,
    today: Memo<(u32, u32, u32)>,
    pressing: Pressing,
    /// Its buttons may be pressed: the plugin is on, and runs nothing the user waits for.
    on: Signal<bool>,
) -> impl IntoView {
    let c = ctx();
    let Line {
        post,
        together,
        new_day,
    } = line;
    let me = Memo::new(move |_| c.snap.with(|s| s.user(&s.me).map(face)));
    let author = move || match post.author {
        PostAuthor::Plugin => name.get(),
        PostAuthor::User => me
            .get()
            .map_or_else(|| tr().plugin_chat_you.to_owned(), |u| u.display_name),
        PostAuthor::Mostik => tr().plugin_chat_mostik.to_owned(),
    };
    let (ts, n, rev) = (post.ts, post.n, post.rev);
    let gutter = move || {
        if together {
            return view! { <span class="msg-hover-time" title=time::full(ts)>{time::hm(ts)}</span> }.into_any();
        }
        match post.author {
            PostAuthor::Plugin => view! {
                <span class="plugin-chat-face">{move || plugin_icon(icon.get().as_ref(), 22)}</span>
            }
            .into_any(),
            PostAuthor::User => match me.get() {
                Some(u) => view! { <Avatar user=u size=36/> }.into_any(),
                None => view! { <span class="avatar unknown"></span> }.into_any(),
            },
            PostAuthor::Mostik => view! {
                <img class="plugin-chat-face mostik" src="app-icon.png" width="36" height="36" alt="" draggable="false"/>
            }
            .into_any(),
        }
    };
    let parts = post
        .parts
        .into_iter()
        .map(|part| match part {
            PostPart::Text { text } => view! { <span>{text}</span> }.into_any(),
            PostPart::Link { chat_id, ts, thread } => view! {
                <button class="msg-link plugin-chat-link" on:click=move |_| {
                    c.view.set(ViewMode::Home);
                    ops::jump_to_message(c, chat_id.clone(), ts, thread);
                }>{tr().plugin_chat_to_message}</button>
            }
            .into_any(),
            PostPart::Action { action, label } => {
                let busy = {
                    let action = action.clone();
                    move || {
                        pressing
                            .now
                            .with(|p| p.as_ref().is_some_and(|(pn, pa)| *pn == n && *pa == action))
                    }
                };
                let running = busy.clone();
                let pressed = action.clone();
                view! {
                    <button class="plugin-chat-action" class:busy=busy.clone()
                        aria-busy=move || busy().to_string()
                        data-n=n.to_string() data-action=action
                        disabled=move || pressing.now.with(Option::is_some) || !on.get()
                        on:click=move |_| pressing.press.run((n, ts, rev, pressed.clone()))>{label}</button>
                    {move || running().then(|| view! {
                        <span class="plugin-chat-running" role="status">{tr().plugin_running}</span>
                    })}
                }
                .into_any()
            }
        })
        .collect_view();
    let failed = move || {
        let e = pressing
            .failed
            .with(|f| f.as_ref().filter(|(at, _)| *at == n).map(|(_, e)| e.clone()));
        e.map(|e| view! { <div class="plugin-chat-error by-post" role="alert">{e}</div> })
    };
    let edited = post.edited;
    view! {
        {new_day.then(|| view! {
            <div class="day-divider"><span class="day-pill plain">{move || {
                // Read, not only tracked: a memo no one reads does not follow the clock.
                let _ = today.get();
                time::day_label(ts)
            }}</span></div>
        })}
        <div class="msg" class:grouped=together class:plugin-chat-mostik=post.author == PostAuthor::Mostik>
            <div class="msg-row">
                <div class="msg-gutter">{gutter}</div>
                <div class="msg-content">
                    {(!together).then(|| view! {
                        <div class="msg-head">
                            <span class="msg-author">{author}</span>
                            <span class="msg-time" title=time::full(ts)>{time::hm(ts)}</span>
                            {edited.map(|_| view! { <span class="msg-time">{tr().edited}</span> })}
                        </div>
                    })}
                    <div class="msg-text">
                        {parts}
                        // Without its head, a message changed says so after its text.
                        {(together && edited.is_some()).then(|| view! { <span class="msg-time edited-after">{tr().edited}</span> })}
                    </div>
                    {failed}
                </div>
            </div>
        </div>
    }
}

/// Where the user writes to the plugin: plain text, Enter sends, Shift+Enter breaks the line.
#[component]
fn Field(
    send: impl Fn(String) -> bool + Copy + 'static,
    sending: RwSignal<bool>,
    name: Signal<String>,
) -> impl IntoView {
    let text = RwSignal::new(String::new());
    let field = NodeRef::<leptos::html::Textarea>::new();
    let go = move || {
        if send(text.get_untracked()) {
            text.set(String::new());
            if let Some(el) = field.get_untracked() {
                el.set_value("");
            }
        }
    };
    let keydown = move |e: ev::KeyboardEvent| {
        if e.key() == "Enter" && !e.shift_key() && !e.is_composing() {
            e.prevent_default();
            go();
        }
    };
    view! {
        <div class="composer-wrap">
            <div class="composer plugin-chat-field">
                <textarea node_ref=field rows="2" maxlength="4000"
                    placeholder=move || tr().plugin_chat_placeholder(&name.get())
                    on:input=move |e| text.set(event_target_value(&e))
                    on:keydown=keydown></textarea>
                <div class="composer-bottom">
                    {move || sending.get().then(|| view! { <span class="composer-hint">{tr().plugin_running}</span> })}
                    <span class="spacer"></span>
                    <button class="cb" title=tr().send disabled=move || sending.get() on:click=move |_| go()>
                        <Icon icon=I::Send size=16/>
                    </button>
                </div>
            </div>
        </div>
    }
}
