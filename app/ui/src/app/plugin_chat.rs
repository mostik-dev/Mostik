//! A plugin's own chat: Mostik's, beside the user's chats, never sent to Telemost (see
//! `mostik_plugin_api::Permission::Chat`). Its messages, the user's and Mostik's lines about the runs are
//! told apart by the page itself, never by what a plugin writes: the plugin's name and picture, the user's
//! own name and photo as in their chats, Mostik's. Messages of one author a few minutes apart go together
//! and days have their line, as in a chat. A link in a message opens that message of a chat. A button of the
//! plugin's message runs it, one press at a time, and so does each message the user writes, when the plugin
//! has a field for them (`mostik_plugin_api::Manifest::chat_input`); what failed of a press shows by its
//! message.
//!
//! The chat of a plugin that asks AI agents (`mostik_plugin_api::Permission::Agents`) is of conversations: a tab
//! each above the messages, "+" for a new one. An agent's answer grows as it comes, with the markup of Telemost's
//! messages; while it comes, "Send" is "Stop", and the text typed stays in the field. "Reply in thread" on an answer
//! opens its thread beside the conversation, as in Telemost's chats: a conversation that goes on from there, the
//! answer and the replies, with a field of its own. One level: a thread's answers have none. The model of a
//! conversation is picked in its head.

use std::collections::HashMap;

use leptos::ev;
use leptos::html::Div;
use leptos::prelude::*;
use leptos::task::spawn_local;
use wasm_bindgen::JsCast;

use crate::bridge::{self, AnswerState, PluginChat, PluginPost, PostAuthor, PostPart};
use crate::i18n::tr;
use crate::icons::{I, Icon};
use crate::{ops, time};

use super::avatar::{Avatar, face};
use super::fit_name::FitName;
use super::plugin_drafts::Place;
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
    // Shown already: made again, it would lose the conversation shown and the thread open.
    let shown = c.view.get_untracked() == ViewMode::PluginChat
        && c.plugin_chat.with_untracked(|p| p.as_deref() == Some(id.as_str()));
    if shown {
        return ops::page_over_panes(c);
    }
    c.plugin_chat.set(Some(id));
    ops::show_page(c, ViewMode::PluginChat);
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
    let order = Order::new(c.plugin_chat_news);
    // Of a plugin that asks agents, the conversation shown; a new one for none.
    let tab = RwSignal::new(None::<String>);
    let agents = Memo::new(move |_| chat.with(|ch| ch.agents));
    // The conversation shown as it is now.
    let conversation = Memo::new(move |_| {
        let key = tab.get()?;
        chat.with(|ch| ch.conversations.iter().find(|c| c.key == key).cloned())
    });
    // Its agent's picture: one for all its answers, which change only when it does.
    let picture = Memo::new(move |_| {
        let agent = conversation.with(|c| c.as_ref().map(|c| c.agent.clone()))?;
        chat.with(|ch| ch.faces.get(&agent).cloned())
    });
    // The day of today, which changes once a day: "Today" and "Yesterday" follow it.
    let today = Memo::new(move |_| time::day_key((c.now.get() * 1000.0) as u64));
    let error = RwSignal::new(None::<String>);
    // Not read yet, and why it could not be: a chat not read is not said to be empty.
    let loading = RwSignal::new(c.live);
    let unread = RwSignal::new(None::<String>);
    // The conversation left with a draft is shown once, at the first reading that came.
    let returned = StoredValue::new(false);
    let sending = RwSignal::new(false);
    let list = NodeRef::<Div>::new();
    let list_seen = seen(list);
    // The newest message shown: the list goes down to a new one, not to one changed in place.
    let newest = StoredValue::new(None::<(String, u64)>);
    // Read again when a plugin's chat changes, and when another one is opened.
    Effect::new(move |was: Option<String>| {
        c.plugin_chat_news.track();
        let id = id.get();
        // Another plugin's chat: what comes of what was asked of the one before is not shown under it.
        if was.is_some_and(|was| was != id) {
            order.forget();
        }
        if id.is_empty() || !c.live {
            return id;
        }
        let ticket = order.ask();
        let asked = id.clone();
        spawn_local(async move {
            let got = bridge::plugin_chat(&asked).await;
            if c.plugin_chat.get_untracked().as_deref() != Some(asked.as_str()) {
                return;
            }
            // What came later is shown already, or nothing yet of this chat opened again: it tells nothing.
            let old = order.past(ticket);
            if !old {
                loading.try_set(false);
            }
            match got {
                Ok(got) => {
                    take_chat(chat, tab, (order, ticket), got);
                    if old {
                        return;
                    }
                    unread.try_set(None);
                    // Back in the chat: the conversation the user was typing in, not the last one.
                    let left = c.plugin_drafts.with_untracked(|d| d.left_in(&(asked, false)));
                    let there = |k: &String| {
                        chat.try_with_untracked(|ch| ch.conversations.iter().any(|c| &c.key == k && !c.thread))
                            == Some(true)
                    };
                    let first = returned.try_get_value() == Some(false);
                    returned.try_set_value(true);
                    if let Some(left) = left.filter(|l| first && l.as_ref().is_none_or(there)) {
                        tab.try_set(left);
                    }
                }
                Err(_) if old => {}
                Err(e) => {
                    unread.try_set(Some(ops::in_own_words(&e)));
                }
            }
        });
        id
    });
    // The thread open beside the conversation: of answer `n` of conversation `key`.
    let pane = RwSignal::new(None::<(String, u64)>);
    let pane_open = Memo::new(move |_| pane.with(Option::is_some));
    // Made once a thread opens, and kept closed: its field keeps what was typed in each thread.
    let pane_made = RwSignal::new(false);
    Effect::new(move |_| {
        if pane_open.get() && !pane_made.get_untracked() {
            pane_made.set(true);
        }
    });
    // Another plugin's chat opened: its conversation shown is its last.
    Effect::new(move |_| {
        id.track();
        tab.set(None);
        pane.set(None);
        pane_made.set(false);
        chat.set(PluginChat::default());
        loading.set(c.live);
        unread.set(None);
        returned.set_value(false);
    });
    // The pieces of answers as they come; one that does not fit what is shown has the chat read again.
    Effect::new(move |_| {
        c.plugin_stream.track();
        let pieces = c.plugin_stream.try_update_untracked(std::mem::take).unwrap_or_default();
        let id = id.get_untracked();
        let mut stale = false;
        for piece in pieces.into_iter().filter(|p| p.plugin_id == id) {
            chat.update(|ch| match ch.posts.iter_mut().find(|p| p.n == piece.n) {
                Some(post) => stale |= !grow(post, piece.from, &piece.text),
                None => stale = true,
            });
        }
        if stale {
            c.plugin_chat_news.update(|n| *n += 1);
        }
    });
    // The last message of each conversation the page told as seen: an answer growing tells it once.
    let acked = StoredValue::new(None::<(String, Option<String>, u64)>);
    // What is shown is seen, and the list shows its newest when one comes, or as an answer grows.
    Effect::new(move |_| {
        let key = tab.get();
        // Seen only while shown: in a narrow window a thread takes its place, and gives it back as it closes or
        // the window widens.
        let seen = list_seen.get();
        let (last, read, size) = chat.with(|ch| {
            let shown = || ch.posts.iter().filter(|p| !ch.agents || p.conversation == key);
            let read = match (&key, ch.agents) {
                (Some(k), true) => ch
                    .conversations
                    .iter()
                    .find(|c| &c.key == k)
                    .map_or(u64::MAX, |c| if c.unread { 0 } else { u64::MAX }),
                // The chat's own messages, shown with a new conversation, by the chat's mark.
                (None, _) | (_, false) => ch.read,
            };
            let size: usize = shown().next_back().map_or(0, |p| p.parts.len() + text_of(p).len());
            (shown().next_back().map(|p| p.n), read, size)
        });
        let shown = Some((id.get_untracked(), last.unwrap_or(0)));
        let near = list.get_untracked().is_some_and(|el| near_bottom(&el));
        if newest.get_value() != shown || (size > 0 && near) {
            newest.set_value(shown);
            to_bottom(list);
        }
        let id_now = id.get_untracked();
        let mark = (id_now.clone(), key.clone(), last.unwrap_or(0));
        let Some(last) = last.filter(|l| *l > read) else { return };
        if !seen || acked.get_value() == Some(mark.clone()) {
            return;
        }
        // Once laid out: hidden meanwhile (a thread opened in its place), or another one shown, it is not seen.
        request_animation_frame(move || {
            let shown = list
                .try_get_untracked()
                .flatten()
                .is_some_and(|el| el.client_width() > 0)
                && id.try_get_untracked().as_ref() == Some(&id_now)
                && tab.try_get_untracked().as_ref() == Some(&key);
            if !shown || acked.try_get_value() == Some(Some(mark.clone())) {
                return;
            }
            acked.try_set_value(Some(mark));
            spawn_local(async move {
                if let Ok(state) = bridge::plugin_chat_read(&id_now, key.as_deref(), last).await {
                    ops::set_plugins(c, state);
                    // Its tab loses the dot of what was unread, when nothing came after it: the chat is not read
                    // again for that. Not in another plugin's chat opened meanwhile.
                    if let Some(k) = key
                        && id.try_get_untracked().as_ref() == Some(&id_now)
                    {
                        read_upto(chat, &k, last);
                    }
                }
            });
        });
    });
    let name = move || info.with(|p| p.as_ref().map(|p| p.name.clone()).unwrap_or_default());
    let on = move || info.with(|p| p.as_ref().is_some_and(|p| p.enabled));
    let input = move || info.with(|p| p.as_ref().and_then(|p| p.chat.as_ref()).is_some_and(|ch| ch.input));
    let muted = move || info.with(|p| p.as_ref().and_then(|p| p.chat.as_ref()).is_some_and(|ch| ch.muted));
    let icon = move || info.with(|p| p.as_ref().and_then(icon_of));
    // Of another plugin, a field of its own: what was typed for one is not shown in another's.
    let field_is = Memo::new(move |_| (id.get(), on(), input()));
    // The same for the thread's field: its drafts stay while the plugin's state changes.
    let thread_on = Memo::new(move |_| on() && input());
    let mute = move |_| {
        let (id, muted) = (id.get_untracked(), !muted());
        spawn_local(async move {
            if let Ok(state) = bridge::plugin_chat_mute(&id, muted).await {
                ops::set_plugins(c, state);
            }
        });
    };
    // A conversation made from "+" (the plugin's, its key): opened once the chat shown has it, when the user is
    // still at "+".
    let made_new = RwSignal::new(None::<(String, String)>);
    Effect::new(move |_| {
        let Some((plugin, made)) = made_new.get() else { return };
        let there = plugin == id.get() && chat.with(|ch| ch.conversations.iter().any(|c| c.key == made));
        match tab.get() {
            None if there => {
                made_new.set(None);
                tab.set(Some(made));
            }
            None if plugin == id.get_untracked() => {}
            // The user went elsewhere.
            _ => made_new.set(None),
        }
    });
    // A message that went, and the conversation it went to: the field lets it go, when it still holds it. One that
    // did not stays there.
    let sent = RwSignal::new(None::<(Option<String>, String)>);
    let send = move |text: String| {
        let id = id.get_untracked();
        if sending.get_untracked() || text.trim().is_empty() {
            return;
        }
        if !c.live {
            error.set(Some(tr().only_in_app_plugins.into()));
            return;
        }
        sending.set(true);
        error.set(None);
        // A newer message: a conversation an older one made is not opened over it.
        made_new.set(None);
        let key = tab.get_untracked().filter(|_| agents.get_untracked());
        let before: Vec<String> = chat.with_untracked(|ch| ch.conversations.iter().map(|c| c.key.clone()).collect());
        let ticket = order.ask();
        let place = (id.clone(), false);
        // On its way: no draft for a field made meanwhile, which would send it again.
        c.plugin_drafts.update_untracked(|d| d.set(&place, &key, String::new()));
        spawn_local(async move {
            match bridge::plugin_chat_send(&id, &text, key.as_deref()).await {
                Ok(got) => {
                    if c.plugin_chat.get_untracked().as_deref() == Some(id.as_str()) {
                        // A new conversation is shown once it is made.
                        let made = got
                            .conversations
                            .iter()
                            .find(|c| !c.thread && !before.contains(&c.key))
                            .map(|c| c.key.clone());
                        if key.is_none() {
                            made_new.try_set(made.map(|k| (id.clone(), k)));
                        }
                        take_chat(chat, tab, (order, ticket), got);
                    }
                    c.plugin_drafts.update_untracked(|d| d.went(&place, &key, &text));
                    sent.try_set(Some((key, text)));
                }
                Err(e) => {
                    c.plugin_drafts.update(|d| d.put_back(&place, &key, &text));
                    error.try_set(Some(ops::in_own_words(&e)));
                }
            }
            sending.try_set(false);
        });
    };
    let (now, failed) = (
        RwSignal::new(None::<(u64, String)>),
        RwSignal::new(None::<(u64, String)>),
    );
    // Another plugin's chat: what failed of a press in the one before is not shown under its message of that number.
    Effect::new(move |_| {
        id.track();
        failed.set(None);
    });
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
        let ticket = order.ask();
        spawn_local(async move {
            let got = bridge::plugin_chat_press(&id, (n, ts, rev), &action).await;
            if c.plugin_chat.get_untracked().as_deref() == Some(id.as_str()) {
                match got {
                    Ok(got) => {
                        take_chat(chat, tab, (order, ticket), got);
                    }
                    Err(e) => {
                        failed.try_set(Some((n, ops::in_own_words(&e))));
                        // The message may have changed or gone: as it is now.
                        let ticket = order.ask();
                        if let Ok(got) = bridge::plugin_chat(&id).await
                            && c.plugin_chat.get_untracked().as_deref() == Some(id.as_str())
                            && order.fresh(ticket)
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
    // Of a plugin that asks agents, the messages of the conversation shown.
    let shown = move || {
        chat.with(|ch| {
            let key = tab.get();
            let posts = ch.posts.iter().filter(|p| !ch.agents || p.conversation == key);
            posts.cloned().collect::<Vec<_>>()
        })
    };
    let going = Memo::new(move |_| conversation.with(|c| c.as_ref().is_some_and(|c| c.going)));
    let stop = Callback::new(move |()| {
        let (id, Some(key)) = (id.get_untracked(), tab.get_untracked()) else {
            return;
        };
        let ticket = order.ask();
        spawn_local(async move {
            match bridge::plugin_chat_stop(&id, &key).await {
                Ok(got) => take_chat(chat, tab, (order, ticket), got),
                Err(e) => {
                    error.try_set(Some(ops::in_own_words(&e)));
                }
            }
        });
    });
    // "Reply in thread": the thread of answer `n` opens beside it; it is made with its first message.
    let reply = Callback::new(move |n: u64| {
        if let Some(key) = tab.get_untracked() {
            pane.set(Some((key, n)));
        }
    });
    // Of the conversation shown, the threads of its answers: by the answer, how many replies, and whether one
    // comes or is unread.
    let threads = Memo::new(move |_| {
        let key = tab.get();
        chat.with(|ch| {
            ch.conversations
                .iter()
                .filter(|t| t.thread)
                .filter_map(|t| {
                    let (of, n) = t.origin.as_ref()?;
                    (Some(of) == key.as_ref()).then_some((t, *n))
                })
                .map(|(t, n)| {
                    let replies = ch
                        .posts
                        .iter()
                        .filter(|p| p.conversation.as_ref() == Some(&t.key) && p.author != PostAuthor::Mostik)
                        .count();
                    (n, (replies, t.going || t.unread))
                })
                // A thread of none (its first message did not go) is no thread: the answer offers one again.
                .filter(|(_, (replies, active))| *replies > 0 || *active)
                .collect::<HashMap<u64, (usize, bool)>>()
        })
    });
    // A new conversation is with the agent the runner offers first.
    let first_agent = move || c.plugins.with(|s| s.runner.as_ref().and_then(|r| r.first.clone()));
    let placeholder = Signal::derive(move || match (agents.get(), conversation.get()) {
        (true, Some(c)) => tr().conv_placeholder(&c.agent_title),
        (true, None) => tr().conv_placeholder(&first_agent().unwrap_or_else(|| "Claude".into())),
        _ => tr().plugin_chat_placeholder(&name()),
    });
    view! {
        <div class="plugin-chat-split" class:with-thread=move || pane_open.get()>
        <div class="plugin-chat-col">
        <header class="ch-header">
            <div class="ch-title-row">
                <div class="ch-title">
                    <span class="ch-kind">{move || plugin_icon(icon().as_ref(), 18)}</span>
                    {move || view! { <FitName name=name()/> }}
                </div>
                {move || conversation.get().filter(|c| !c.models.is_empty() || c.model.is_some()).map(|c| {
                    let now = c.model.clone().unwrap_or_default();
                    // The saved one too when the list has it no more: seen, and to be set back to the default.
                    let mut models = c.models.clone();
                    if !now.is_empty() && !models.contains(&now) {
                        models.push(now.clone());
                    }
                    let pick = move |e: ev::Event| {
                        let model = Some(event_target_value(&e)).filter(|m| !m.is_empty());
                        let (id, key) = (id.get_untracked(), c.key.clone());
                        let ticket = order.ask();
                        spawn_local(async move {
                            match bridge::plugin_chat_model(&id, &key, model).await {
                                Ok(got) => take_chat(chat, tab, (order, ticket), got),
                                Err(e) => {
                                    error.try_set(Some(ops::in_own_words(&e)));
                                }
                            }
                        });
                    };
                    view! {
                        <select class="conv-model" title=tr().conv_model_default on:change=pick>
                            <option value="" selected=now.is_empty()>{tr().conv_model_default}</option>
                            {models.into_iter().map(|m| {
                                let on = m == now;
                                view! { <option value=m.clone() selected=on>{m.clone()}</option> }
                            }).collect_view()}
                        </select>
                    }
                })}
                <button class="icon-btn" title=move || if muted() { tr().plugin_chat_unmute } else { tr().plugin_chat_mute }
                    on:click=mute>
                    {move || if muted() { view! { <Icon icon=I::BellOff size=16/> } } else { view! { <Icon icon=I::Bell size=16/> } }}
                </button>
            </div>
            {move || (!agents.get()).then(|| view! { <div class="plugin-chat-note">{tr().plugin_chat_note}</div> })}
            {move || agents.get().then(|| view! { <Tabs chat=chat tab=tab id=id order=order/> })}
        </header>
        <div class="messages plugin-chat" node_ref=list>
            {move || (shown().is_empty() && unread.with(Option::is_none)).then(|| {
                let empty = match (loading.get(), agents.get()) {
                    (true, _) => tr().loading,
                    (false, true) => tr().conv_empty,
                    (false, false) => tr().plugin_chat_empty,
                };
                view! { <div class="empty-state"><h3>{empty}</h3></div> }
            })}
            <For
                each=move || lines(shown())
                key=|l| (l.post.n, l.post.ts, l.post.rev, l.post.edited, l.together, l.new_day, l.post.answer, l.size)
                children=move |l: Line| {
                    let n = l.post.n;
                    view! {
                        <Post line=l name=Signal::derive(name) icon=Signal::derive(icon) today=today
                            pressing=pressing on=Signal::derive(move || on() && !sending.get()) reply=reply stop=stop
                            replies=Signal::derive(move || threads.with(|t| t.get(&n).copied()))
                            agent=Signal::derive(move || conversation.with(|c| c.as_ref().map(|c| c.agent_title.clone()).unwrap_or_default()))
                            picture=picture.into()/>
                    }
                }
            />
        </div>
        {move || unread.get().map(|e| view! {
            <div class="plugin-chat-error" role="alert">
                {format!("{}: {e} ", tr().err_plugin_chat)}
                <button class="link" on:click=move |_| c.plugin_chat_news.update(|n| *n += 1)>{tr().retry}</button>
            </div>
        })}
        {move || error.get().map(|e| view! { <div class="plugin-chat-error">{e}</div> })}
        // Made again only when these change, not with every state of the plugins: the field keeps what is typed.
        // Made anew, not rebuilt in place: the field of another plugin does not show what was typed in this one.
        <For each=move || [field_is.get()] key=Clone::clone let:is>
        {match is {
            (id, true, true) => view! {
                <Field place=(id, false) send=send sending=sending placeholder=placeholder going=Signal::derive(move || going.get()) stop=stop sent=sent
                    to=Signal::derive(move || tab.get().filter(|_| agents.get()))
                    live=Signal::derive(move || (!loading.get() && unread.with(Option::is_none)).then(|| {
                        chat.with(|ch| ch.conversations.iter().map(|c| c.key.clone()).collect())
                    }))/>
            }.into_any(),
            // It answers only its buttons.
            (_, true, false) => ().into_any(),
            (_, false, _) => view! { <div class="read-only-note">{tr().plugin_chat_off}</div> }.into_any(),
        }}
        </For>
        </div>
        {move || pane_made.get().then(|| view! {
            <Thread chat=chat tab=tab id=id order=order open=pane today=today pressing=pressing
                name=Signal::derive(name) icon=Signal::derive(icon)
                on=thread_on.into()/>
        })}
        </div>
    }
}

/// Whether list `el` is at its bottom, or near it.
fn near_bottom(el: &web_sys::Element) -> bool {
    el.scroll_height() - el.scroll_top() - el.client_height() < 80
}

/// Scrolls `list` to its bottom once it is laid out.
fn to_bottom(list: NodeRef<Div>) {
    request_animation_frame(move || {
        if let Some(el) = list.try_get_untracked().flatten() {
            el.set_scroll_top(el.scroll_height());
        }
    });
}

/// Conversation `key` was read up to message `last`: its tab loses the dot of what was unread, when nothing came
/// after it and its answer does not go on.
fn read_upto(chat: RwSignal<PluginChat>, key: &str, last: u64) {
    chat.try_update(|ch| {
        let newer = ch
            .posts
            .iter()
            .any(|p| p.conversation.as_deref() == Some(key) && p.n > last);
        if let Some(conv) = ch.conversations.iter_mut().find(|cv| cv.key == key && !cv.going)
            && !newer
        {
            conv.unread = false;
        }
    });
}

/// Takes the chat as the backend gave it: the conversation shown stays where it still is, the last one otherwise.
fn take_chat(
    chat: RwSignal<PluginChat>,
    tab: RwSignal<Option<String>>,
    (order, ticket): (Order, u64),
    mut got: PluginChat,
) {
    // One asked for before the chat shown is older than it.
    if !order.fresh(ticket) {
        return;
    }
    // An answer coming keeps what came of it since the chat was read: no piece of it comes again.
    chat.with_untracked(|now| {
        let coming = |p: &PluginPost| matches!(p.answer, Some(AnswerState::Going | AnswerState::Waiting));
        for post in got.posts.iter_mut().filter(|p| coming(p)) {
            // The same answer: a chat begun anew may number another one so.
            let same = |p: &&PluginPost| p.n == post.n && p.ts == post.ts && p.conversation == post.conversation;
            let Some(had) = now.posts.iter().find(same) else {
                continue;
            };
            let (had_text, got_text) = (text_of(had), text_of(post));
            if had_text.len() > got_text.len() && had_text.starts_with(&got_text) {
                post.parts = had.parts.clone();
            }
        }
    });
    let shown = tab.get_untracked();
    // Tabs: a thread is shown by its answer.
    let keys: Vec<&String> = got.conversations.iter().filter(|c| !c.thread).map(|c| &c.key).collect();
    match shown {
        Some(key) if keys.contains(&&key) => {}
        // The one shown went (it stayed its days, say): a new one, where what was typed in it goes on.
        Some(_) => tab.set(None),
        // A new one (`None`) stays new, unless there was nothing to show yet.
        None if chat.with_untracked(|ch| !ch.conversations.is_empty() || !ch.posts.is_empty()) => {}
        _ => tab.set(keys.last().map(|k| (*k).clone())),
    }
    chat.try_set(got);
}

/// The order of the chat as the backend gives it: what was asked for later wins, what comes after it is old.
#[derive(Clone, Copy)]
struct Order {
    asked: StoredValue<u64>,
    taken: StoredValue<u64>,
    /// Asks for the chat again.
    news: RwSignal<u64>,
}

impl Order {
    fn new(news: RwSignal<u64>) -> Self {
        Self {
            asked: StoredValue::new(0),
            taken: StoredValue::new(0),
            news,
        }
    }

    /// The chat is asked for: the number of what comes.
    fn ask(self) -> u64 {
        self.asked
            .try_update_value(|n| {
                *n += 1;
                *n
            })
            .unwrap_or_default()
    }

    /// Another plugin's chat is shown: nothing asked for before is.
    fn forget(self) {
        if let Some(asked) = self.asked.try_get_value() {
            self.taken.try_set_value(asked);
        }
    }

    /// Whether what was asked for as `ticket`, or later, is shown.
    fn past(self, ticket: u64) -> bool {
        self.taken.try_get_value().is_none_or(|taken| ticket <= taken)
    }

    /// Whether what came as `ticket` is newer than what is shown: then it is shown. One older may still hold a
    /// change the shown one was read before (a reply comes after the change is made): the chat is read again.
    fn fresh(self, ticket: u64) -> bool {
        // The page is gone: nothing is shown.
        let Some(taken) = self.taken.try_get_value() else {
            return false;
        };
        let newer = ticket > taken;
        match newer {
            true => {
                self.taken.try_set_value(ticket);
            }
            false => {
                self.news.try_update(|n| *n += 1);
            }
        }
        newer
    }
}

/// The text of a message, its pieces of text together.
fn text_of(post: &PluginPost) -> String {
    post.parts
        .iter()
        .filter_map(|p| match p {
            PostPart::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

/// Puts `piece` after the first `from` characters of `post`, an answer coming: whether it fits what the post has.
fn grow(post: &mut PluginPost, from: u32, piece: &str) -> bool {
    let text = text_of(post);
    let had = text.chars().count();
    if had > from as usize {
        // Had already: an answer read again meanwhile.
        return had >= from as usize + piece.chars().count();
    }
    if had < from as usize {
        return false;
    }
    post.parts = vec![PostPart::Text { text: text + piece }];
    true
}

/// The tabs of the conversations of a plugin's chat with agents: a dot where an answer comes or one is unread,
/// "×" closes one, "+" begins a new one.
#[component]
fn Tabs(chat: RwSignal<PluginChat>, tab: RwSignal<Option<String>>, id: Memo<String>, order: Order) -> impl IntoView {
    let close = move |key: String| {
        let id = id.get_untracked();
        let ticket = order.ask();
        spawn_local(async move {
            if let Ok(got) = bridge::plugin_chat_close(&id, &key).await
                && order.fresh(ticket)
            {
                if tab.get_untracked().as_deref() == Some(key.as_str()) {
                    tab.set(got.conversations.iter().rfind(|c| !c.thread).map(|c| c.key.clone()));
                }
                chat.try_set(got);
            }
        });
    };
    // The open tab in view: a new one may be past the end of the bar. Only when the tabs change, not as an
    // answer grows: the user may be looking along the bar.
    let bar = NodeRef::<Div>::new();
    let keys = Memo::new(move |_| {
        chat.with(|ch| {
            ch.conversations
                .iter()
                .filter(|c| !c.thread)
                .map(|c| c.key.clone())
                .collect::<Vec<_>>()
        })
    });
    Effect::new(move |_| {
        tab.track();
        keys.track();
        request_animation_frame(move || {
            let Some(el) = bar.try_get_untracked().flatten() else {
                return;
            };
            if let Ok(Some(on)) = el.query_selector(".conv-tab.active") {
                let opts = web_sys::ScrollIntoViewOptions::new();
                opts.set_block(web_sys::ScrollLogicalPosition::Nearest);
                opts.set_inline(web_sys::ScrollLogicalPosition::Nearest);
                on.scroll_into_view_with_scroll_into_view_options(&opts);
            }
        });
    });
    view! {
        <div class="conv-tabs" role="tablist" node_ref=bar>
            // Each with whether an answer comes, or one is unread, in it or in a thread of its.
            <For
                each=move || chat.with(|ch| {
                    let of = |key: &str, what: fn(&mostik_ipc::plugins::Conversation) -> bool| {
                        ch.conversations
                            .iter()
                            .any(|t| t.thread && t.origin.as_ref().is_some_and(|(o, _)| o == key) && what(t))
                    };
                    ch.conversations
                        .iter()
                        .filter(|c| !c.thread)
                        .map(|c| (c.clone(), of(&c.key, |t| t.going), of(&c.key, |t| t.unread)))
                        .collect::<Vec<_>>()
                })
                key=|(c, going, unread)| (c.key.clone(), c.title.clone(), c.going || *going, c.unread || *unread)
                children=move |(conv, going, unread)| {
                    let key = conv.key.clone();
                    let (pick, gone) = (key.clone(), key.clone());
                    let on = Memo::new(move |_| tab.get().as_deref() == Some(key.as_str()));
                    let going = conv.going || going;
                    let dot = going || conv.unread || unread;
                    view! {
                        <div class="conv-tab" class:active=move || on.get() role="tab" aria-selected=move || on.get().to_string()>
                            <button class="conv-tab-title" title=conv.title.clone() on:click=move |_| tab.set(Some(pick.clone()))>
                                {dot.then(|| view! { <span class="conv-dot" class:going=going></span> })}
                                <span>{conv.title.clone()}</span>
                            </button>
                            <button class="conv-close" title=tr().conv_close on:click=move |_| close(gone.clone())>"×"</button>
                        </div>
                    }
                }
            />
            <button class="conv-tab conv-new" class:active=move || tab.get().is_none() title=tr().conv_new
                on:click=move |_| tab.set(None)>"+"</button>
        </div>
    }
}

/// The thread of an agent's answer, beside its conversation, as a thread of Telemost's chats: the answer, the
/// replies and a field of its own. Its conversation is made with its first message; it closes with the
/// conversation of its answer.
#[component]
#[allow(clippy::too_many_arguments)]
fn Thread(
    chat: RwSignal<PluginChat>,
    tab: RwSignal<Option<String>>,
    id: Memo<String>,
    order: Order,
    /// The answer: its conversation's key and its number.
    open: RwSignal<Option<(String, u64)>>,
    today: Memo<(u32, u32, u32)>,
    pressing: Pressing,
    name: Signal<String>,
    icon: Signal<Option<(String, bool)>>,
    /// The user may write: the plugin is on and has a field.
    on: Signal<bool>,
) -> impl IntoView {
    let c = ctx();
    let parent = Memo::new(move |_| {
        let (key, _) = open.get()?;
        chat.with(|ch| ch.conversations.iter().find(|c| c.key == key).cloned())
    });
    let thread = Memo::new(move |_| {
        let at = open.get()?;
        chat.with(|ch| {
            ch.conversations
                .iter()
                .find(|c| c.thread && c.origin.as_ref() == Some(&at))
                .cloned()
        })
    });
    let root = Memo::new(move |_| {
        let (key, n) = open.get()?;
        chat.with(|ch| {
            ch.posts
                .iter()
                .find(|p| p.n == n && p.conversation.as_deref() == Some(key.as_str()))
                .cloned()
        })
    });
    // Gone with its conversation, or its answer. It opens only from an answer shown, so the chat is read by then.
    Effect::new(move |_| {
        if open.with(Option::is_some) && root.with(Option::is_none) {
            open.set(None);
        }
    });
    let key = move || thread.with(|t| t.as_ref().map(|t| t.key.clone()));
    let replies = move || {
        let key = key();
        chat.with(|ch| {
            ch.posts
                .iter()
                .filter(|p| key.is_some() && p.conversation == key)
                .cloned()
                .collect::<Vec<_>>()
        })
    };
    let count = move || {
        let key = key();
        chat.with(|ch| {
            ch.posts
                .iter()
                .filter(|p| key.is_some() && p.conversation == key && p.author != PostAuthor::Mostik)
                .count()
        })
    };
    let agent = Signal::derive(move || parent.with(|c| c.as_ref().map(|c| c.agent_title.clone()).unwrap_or_default()));
    let picture = Signal::derive(move || {
        let agent = parent.with(|c| c.as_ref().map(|c| c.agent.clone()))?;
        chat.with(|ch| ch.faces.get(&agent).cloned())
    });
    // What failed, and of which answer's thread: another one opened does not show it.
    let (sending, error) = (RwSignal::new(false), RwSignal::new(None::<((String, u64), String)>));
    let sent = RwSignal::new(None::<(Option<String>, String)>);
    // What the field writes in: the answer's thread, made or not yet. The last one opened, while the pane is closed
    // too: what was typed there stays for it.
    let last_open = RwSignal::new(None::<String>);
    Effect::new(move |_| {
        let now = open.get().map(|(key, n)| format!("{key}#{n}"));
        if now.is_some() && now != last_open.get_untracked() {
            last_open.set(now);
        }
    });
    let to = Signal::derive(move || last_open.get());
    // The answers there are: what was typed for one gone goes on in the next.
    let answers = Signal::derive(move || {
        chat.with(|ch| {
            // Made as a thread opens, from an answer shown: the chat is read by then.
            Some(
                ch.posts
                    .iter()
                    .filter(|p| p.author == PostAuthor::Agent)
                    .filter_map(|p| Some(format!("{}#{}", p.conversation.as_ref()?, p.n)))
                    .collect::<Vec<_>>(),
            )
        })
    });
    let send = move |text: String| {
        if sending.get_untracked() || text.trim().is_empty() {
            return;
        }
        let Some((parent, n)) = open.get_untracked() else {
            return;
        };
        let at = (parent.clone(), n);
        if !c.live {
            error.set(Some((at, tr().only_in_app_plugins.into())));
            return;
        }
        let (id, had, field) = (id.get_untracked(), key(), to.get_untracked());
        let place = (id.clone(), true);
        sending.set(true);
        error.set(None);
        c.plugin_drafts
            .update_untracked(|d| d.set(&place, &field, String::new()));
        spawn_local(async move {
            let made = match had {
                Some(key) => Ok(key),
                None => bridge::plugin_chat_fork(&id, &parent, n).await,
            };
            let ticket = order.ask();
            let got = match made {
                Ok(key) => bridge::plugin_chat_send(&id, &text, Some(&key)).await,
                Err(e) => Err(e),
            };
            match got {
                Ok(got) => {
                    if c.plugin_chat.get_untracked().as_deref() == Some(id.as_str()) {
                        take_chat(chat, tab, (order, ticket), got);
                    }
                    c.plugin_drafts.update_untracked(|d| d.went(&place, &field, &text));
                    sent.try_set(Some((field, text)));
                }
                Err(e) => {
                    c.plugin_drafts.update(|d| d.put_back(&place, &field, &text));
                    error.try_set(Some((at, ops::in_own_words(&e))));
                }
            }
            sending.try_set(false);
        });
    };
    let going = Signal::derive(move || thread.with(|t| t.as_ref().is_some_and(|t| t.going)));
    let stop = Callback::new(move |()| {
        let (id, Some(key), Some(at)) = (id.get_untracked(), key(), open.get_untracked()) else {
            return;
        };
        let ticket = order.ask();
        spawn_local(async move {
            match bridge::plugin_chat_stop(&id, &key).await {
                Ok(got) => take_chat(chat, tab, (order, ticket), got),
                Err(e) => {
                    error.try_set(Some((at, ops::in_own_words(&e))));
                }
            }
        });
    });
    // Seen as it is shown: its replies read, the list at its newest.
    let body = NodeRef::<Div>::new();
    let body_seen = seen(body);
    let acked = StoredValue::new(None::<(String, u64)>);
    let shown_last = StoredValue::new(None::<u64>);
    Effect::new(move |_| {
        // Read only while shown: a pane of Telemost over a narrow window hides it.
        let seen = body_seen.get();
        // Run again as the replies change: the list follows an answer as it grows, while the user is at its bottom,
        // and goes down to a new message.
        let last = replies().last().map(|p| p.n);
        let unread = thread.with(|t| t.as_ref().is_some_and(|t| t.unread));
        let near = body.get_untracked().is_none_or(|el| near_bottom(&el));
        if near || shown_last.get_value() != last {
            shown_last.set_value(last);
            to_bottom(body);
        }
        let (Some(key), Some(last)) = (key(), last) else { return };
        if !seen || !unread || acked.get_value() == Some((key.clone(), last)) {
            return;
        }
        let at = open.get_untracked();
        // Once laid out: hidden meanwhile, or another thread shown, it is not seen.
        request_animation_frame(move || {
            let shown = body
                .try_get_untracked()
                .flatten()
                .is_some_and(|el| el.client_width() > 0)
                && open.try_get_untracked() == Some(at);
            if !shown || acked.try_get_value() == Some(Some((key.clone(), last))) {
                return;
            }
            let Some(id) = id.try_get_untracked() else { return };
            acked.try_set_value(Some((key.clone(), last)));
            spawn_local(async move {
                if let Ok(state) = bridge::plugin_chat_read(&id, Some(&key), last).await {
                    ops::set_plugins(c, state);
                    if c.plugin_chat.get_untracked().as_deref() == Some(id.as_str()) {
                        read_upto(chat, &key, last);
                    }
                }
            });
        });
    });
    let placeholder = Signal::derive(move || tr().conv_placeholder(&agent.get()));
    let title = move || parent.with(|p| p.as_ref().map(|p| p.title.clone()).unwrap_or_default());
    let post = move |l: Line| {
        view! {
            <Post line=l name=name icon=icon today=today pressing=pressing on=on
                reply=Callback::new(|_| {}) stop=stop agent=agent picture=picture/>
        }
    };
    view! {
        <aside class="thread-pane plugin-thread" class:closed=move || open.with(Option::is_none)>
            <header class="tp-header">
                <div class="tp-heading">
                    <div class="tp-title">{tr().thread}</div>
                    {move || view! { <FitName class="tp-sub" name=title()/> }}
                </div>
                <button class="icon-btn" title=tr().close on:click=move |_| open.set(None)>
                    <Icon icon=I::X/>
                </button>
            </header>
            <div class="tp-scroll" node_ref=body>
                {move || root.get().map(|p| {
                    // The answer as it is: not a reply of the thread, and with no thread of its own.
                    let p = PluginPost { forkable: false, ..p };
                    post(Line { post: p, together: false, new_day: false, size: 0 })
                })}
                {move || (count() > 0).then(|| view! { <div class="tp-divider"><span>{tr().replies(count() as u32)}</span></div> })}
                <For
                    each=move || lines(replies())
                    key=|l| (l.post.n, l.post.ts, l.post.rev, l.post.edited, l.together, l.new_day, l.post.answer, l.size)
                    children=move |l: Line| post(l)
                />
            </div>
            {move || {
                let at = open.get();
                error.get().filter(|(of, _)| Some(of) == at.as_ref()).map(|(_, e)| view! { <div class="plugin-chat-error">{e}</div> })
            }}
            {move || on.get().then(|| view! {
                <Field place=(id.get_untracked(), true) send=send sending=sending placeholder=placeholder going=going stop=stop sent=sent to=to
                    live=answers in_thread=true/>
            })}
        </aside>
    }
}

/// Whether `el` is laid out with a width, as that changes: a conversation that a thread hides in a narrow window
/// is not seen.
fn seen(el: NodeRef<Div>) -> RwSignal<bool> {
    let seen = RwSignal::new(true);
    type Observer = (
        web_sys::ResizeObserver,
        wasm_bindgen::closure::Closure<dyn Fn(js_sys::Array)>,
    );
    let observer = std::rc::Rc::new(std::cell::RefCell::new(None::<Observer>));
    on_cleanup({
        let observer = leptos::__reexports::send_wrapper::SendWrapper::new(observer.clone());
        move || {
            if let Some((o, _)) = observer.take().borrow_mut().take() {
                o.disconnect();
            }
        }
    });
    let observer = leptos::__reexports::send_wrapper::SendWrapper::new(observer);
    Effect::new(move |attached: Option<bool>| {
        if attached == Some(true) {
            return true;
        }
        let Some(node) = el.get() else { return false };
        let on_resize = wasm_bindgen::closure::Closure::<dyn Fn(js_sys::Array)>::new(move |_: js_sys::Array| {
            if let Some(node) = el.try_get_untracked().flatten() {
                let now = node.client_width() > 0;
                if seen.try_get_untracked() != Some(now) {
                    seen.try_set(now);
                }
            }
        });
        if let Ok(o) = web_sys::ResizeObserver::new(on_resize.as_ref().unchecked_ref()) {
            o.observe(&node);
            *observer.borrow_mut() = Some((o, on_resize));
        }
        // Hidden as it is made, it is not told of at once: seen only when it shows.
        let now = node.client_width() > 0;
        if seen.get_untracked() != now {
            seen.set(now);
        }
        true
    });
    seen
}

/// Focuses button `action` of message `n` in `list`, or, when the press took it away, the first one the message
/// still has.
fn focus_button(list: NodeRef<Div>, n: u64, action: &str) {
    let Some(el) = list.try_get_untracked().flatten() else {
        return;
    };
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
    /// Of an answer coming, how long it is: it is drawn anew as it grows.
    size: usize,
}

fn lines(posts: Vec<PluginPost>) -> Vec<Line> {
    let mut out: Vec<Line> = Vec::with_capacity(posts.len());
    for post in posts {
        let before = out.last().map(|l| &l.post);
        let new_day = before.is_none_or(|b| time::day_key(b.ts) != time::day_key(post.ts));
        let together =
            !new_day && before.is_some_and(|b| b.author == post.author && post.ts.saturating_sub(b.ts) < TOGETHER_US);
        let coming = matches!(post.answer, Some(AnswerState::Going | AnswerState::Waiting));
        let size = if coming { text_of(&post).len() } else { 0 };
        out.push(Line {
            post,
            together,
            new_day,
            size,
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
    /// Of an agent's answer: opens its thread.
    reply: Callback<u64>,
    /// Of an answer with a thread: how many replies it has, and whether one comes or is unread.
    #[prop(optional, into)]
    replies: Signal<Option<(usize, bool)>>,
    /// Of one coming: stops it.
    stop: Callback<()>,
    /// The agent's name, of its answers.
    agent: Signal<String>,
    /// The agent's picture, when the runner gave one: else the first letter of its name.
    picture: Signal<Option<(String, bool)>>,
) -> impl IntoView {
    let c = ctx();
    let Line {
        post,
        together,
        new_day,
        ..
    } = line;
    let answer = post.answer;
    let forkable = post.forkable;
    let me = Memo::new(move |_| c.snap.with(|s| s.user(&s.me).map(face)));
    let author = move || match post.author {
        PostAuthor::Plugin => name.get(),
        PostAuthor::User => me.get().map_or_else(|| tr().you_label.to_owned(), |u| u.display_name),
        PostAuthor::Mostik | PostAuthor::Other => tr().app_name.to_owned(),
        PostAuthor::Agent => agent.get(),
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
            PostAuthor::Mostik | PostAuthor::Other => view! {
                <img class="plugin-chat-face mostik" src="app-icon.png" width="36" height="36" alt="" draggable="false"/>
            }
            .into_any(),
            PostAuthor::Agent => view! {
                <span class="plugin-chat-face agent">{move || match picture.get() {
                    Some(picture) => plugin_icon(Some(&picture), 26),
                    None => agent.get().chars().next().unwrap_or('✳').to_string().into_any(),
                }}</span>
            }
            .into_any(),
        }
    };
    // An agent's answer has the markup of Telemost's messages; its state follows it.
    let markup = post.author == PostAuthor::Agent;
    let state = answer.and_then(|a| match a {
        AnswerState::Waiting => Some(tr().conv_waiting),
        AnswerState::Going => Some(tr().conv_writing),
        AnswerState::Stopped => Some(tr().conv_stopped),
        AnswerState::Lost => Some(tr().conv_lost),
        AnswerState::Done => None,
    });
    let parts = post
        .parts
        .into_iter()
        .map(|part| match part {
            PostPart::Text { text } if markup => super::text::render_answer(&text),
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
        <div class="msg" class:grouped=together class:plugin-chat-mostik=post.author == PostAuthor::Mostik
            class:plugin-chat-agent=markup data-post=n.to_string()>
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
                    {state.map(|s| {
                        let coming = matches!(answer, Some(AnswerState::Going | AnswerState::Waiting));
                        view! {
                            <div class="answer-state" class:coming=coming>
                                <span>{s}</span>
                                {coming.then(|| view! {
                                    // On the press, not the click: the message is drawn anew as the answer grows, and
                                    // a click whose press was on the one before is lost (#118).
                                    // From the keyboard, a click with no press of the mouse.
                                    <button class="msg-link plugin-chat-link answer-stop"
                                        on:mousedown=move |e: leptos::ev::MouseEvent| if e.button() == 0 { stop.run(()) }
                                        on:click=move |e: leptos::ev::MouseEvent| if e.detail() == 0 { stop.run(()) }>{tr().conv_stop}</button>
                                })}
                            </div>
                        }
                    })}
                    {move || match replies.get() {
                        Some((count, new)) => Some(view! {
                            <button class="msg-link plugin-chat-link thread-replies" class:unread=new
                                on:click=move |_| reply.run(n)>{tr().replies(count as u32)}</button>
                        }.into_any()),
                        None => forkable.then(|| view! {
                            <button class="msg-fork" on:click=move |_| reply.run(n)>{tr().reply_in_thread}</button>
                        }.into_any()),
                    }}
                    {failed}
                </div>
            </div>
        </div>
    }
}

/// Where the user writes to the plugin: plain text, Enter sends, Shift+Enter breaks the line.
#[component]
fn Field(
    /// Where it is, for what is typed in it to be there when the user comes back.
    place: Place,
    send: impl Fn(String) + Copy + Send + Sync + 'static,
    sending: RwSignal<bool>,
    placeholder: Signal<String>,
    /// An agent's answer comes: the button stops it, and Enter sends nothing; what is typed stays.
    going: Signal<bool>,
    stop: Callback<()>,
    /// A message that went, and the conversation it went to: it leaves what is typed there, unless something
    /// else was typed meanwhile. Until then, and when it does not go, it stays.
    sent: RwSignal<Option<(Option<String>, String)>>,
    /// The conversation it writes in: each has what was typed in it.
    to: Signal<Option<String>>,
    /// The conversations there are, once the chat is read: what was typed in one that went goes on in a new one.
    live: Signal<Option<Vec<String>>>,
    /// It is a thread's, in its pane.
    #[prop(optional)]
    in_thread: bool,
) -> impl IntoView {
    let field = NodeRef::<leptos::html::Textarea>::new();
    let typed = move || field.get_untracked().map(|el| el.value()).unwrap_or_default();
    // What is typed in each conversation, kept as it is typed, and the one the field shows.
    let drafts = ctx().plugin_drafts;
    let place = StoredValue::new(place);
    let draft =
        move |to: &Option<String>| place.with_value(|p| drafts.with_untracked(|d| d.get(p, to).map(str::to_owned)));
    let keep = move |to: &Option<String>, text: String| {
        place.with_value(|p| drafts.update_untracked(|d| d.set(p, to, text)));
    };
    let shown = StoredValue::new(to.get_untracked());
    Effect::new(move |made: Option<bool>| {
        let now = to.get();
        let Some(el) = field.get() else { return false };
        // Just made: what waits for it. Not by an attribute, which may be set after this and empty it.
        if made != Some(true) {
            el.set_value(&draft(&now).unwrap_or_default());
            shown.set_value(now);
            return true;
        }
        let was = shown.get_value();
        if now == was {
            return true;
        }
        // A message that just went from there is not kept: the effect below has not taken it yet.
        let text = el.value();
        let text = match sent.with_untracked(|s| s.as_ref().is_some_and(|(k, t)| *k == was && *t == text)) {
            true => String::new(),
            false => text,
        };
        // Of one that went, to "+" when nothing is typed there, else dropped: not to another conversation or
        // thread, it was not written for it, nor to one made again with its key. Kept while it goes, as it may.
        let gone = |k: &String| live.with_untracked(|l| l.as_ref().is_some_and(|l| !l.contains(k)));
        let went = !sending.get_untracked() && was.as_ref().is_some_and(gone);
        let at = match went {
            false => Some(was.clone()),
            true => (now.is_none() && draft(&None).is_none()).then_some(None),
        };
        keep(&was, String::new());
        if let Some(at) = at {
            keep(&at, text);
        }
        el.set_value(&draft(&now).unwrap_or_default());
        place.with_value(|p| drafts.update_untracked(|d| d.show(p, &now)));
        shown.set_value(now);
        true
    });
    // What was typed in one that went while another was shown goes with it: not to one made again with its key.
    Effect::new(move |_| {
        live.with(|l| {
            if let Some(l) = l {
                place.with_value(|p| drafts.update_untracked(|d| d.keep_conversations(p, l)));
            }
        });
    });
    Effect::new(move |_| {
        let Some((key, went)) = sent.get() else { return };
        sent.set(None);
        place.with_value(|p| drafts.update_untracked(|d| d.went(p, &key, &went)));
        if key == shown.get_value()
            && typed() == went
            && let Some(el) = field.get_untracked()
        {
            el.set_value("");
        }
    });
    // A text that did not go after all, in a field made since it was sent: there again, if nothing is typed.
    Effect::new(move |_| {
        drafts.track();
        if let Some(el) = field.get_untracked()
            && el.value().is_empty()
            && let Some(text) = shown.with_value(draft)
        {
            el.set_value(&text);
        }
    });
    let go = move || send(typed());
    let keydown = move |e: ev::KeyboardEvent| {
        if e.key() == "Enter" && !e.shift_key() && !e.is_composing() {
            e.prevent_default();
            if !going.get_untracked() {
                go();
            }
        }
    };
    view! {
        <div class="composer-wrap plugin-wrap" class:in-thread=in_thread>
            <div class="composer plugin-chat-field">
                // Read only while a message goes: what is typed meanwhile would stay in the conversation it left.
                <textarea node_ref=field rows="2" maxlength="4000" prop:readOnly=move || sending.get()
                    placeholder=move || placeholder.get()
                    on:input=move |_| shown.with_value(|to| keep(to, typed()))
                    on:keydown=keydown></textarea>
                <div class="composer-bottom">
                    {move || sending.get().then(|| view! { <span class="composer-hint">{tr().plugin_running}</span> })}
                    <span class="spacer"></span>
                    {move || match going.get() {
                        true => view! {
                            <button class="btn small conv-stop" title=tr().conv_stop on:click=move |_| stop.run(())>{tr().conv_stop}</button>
                        }.into_any(),
                        false => view! {
                            <button class="cb" title=tr().send disabled=move || sending.get() on:click=move |_| go()>
                                <Icon icon=I::Send size=16/>
                            </button>
                        }.into_any(),
                    }}
                </div>
            </div>
        </div>
    }
}
