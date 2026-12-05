//! The message fields: the in-place editor of a message and the composer of a chat or thread.

use std::time::Duration;

use leptos::ev;
use leptos::html;
use leptos::prelude::*;
use leptos::task::spawn_local;
use mostik_core::markup::MENTION_ALL;
use mostik_core::*;

use crate::i18n::tr;
use crate::icons::{I, Icon};
use crate::text_edit::{put_command, utf16_len};
use crate::{bridge, ops};

use super::avatar::Avatar;
use super::drafts::{self, DraftKey};
use super::feed::typing_line;
use super::field::{
    Suggestion, command_query, command_suggestions, emoji_query, insert_text, mention_query, mention_suggestions,
    place_caret, selection,
};
use super::message::{ReplyBar, human_size};
use super::state::{ctx, enter_sends};

/// In-place message editing, as in Slack: a text field, "Cancel" and "Save".
/// Enter saves (or Ctrl+Enter, Cmd+Enter on macOS, depending on the preference), Esc cancels.
#[component]
pub(super) fn InlineEditor(msg: Message) -> impl IntoView {
    let c = ctx();
    // Mentions are edited by name and sent back as ids.
    let (shown, named) = c.snap.with_untracked(|s| {
        s.mention_names()
            .with(|who| mostik_core::markup::ids_to_names(&msg.text, who))
    });
    c.picked
        .update(|p| p.extend(named.into_iter().map(|(name, id)| (name, UserId(id)))));
    let original = shown.trim().to_owned();
    // The line may have been built again while the user was typing, or the user may have edited
    // another message meanwhile: go on with the draft of this message's editor.
    let key = DraftKey::Edit(msg.chat_id.clone(), msg.ts);
    let (initial, caret) = match c.drafts.with_untracked(|d| d.get(&key).cloned()) {
        // Emptied on purpose is a draft too.
        Some(draft) => (draft.text, draft.caret),
        None => (shown, None),
    };
    let caret = caret.unwrap_or(utf16_len(&initial));
    let text = RwSignal::new(initial);
    let busy = RwSignal::new(false);
    let area = NodeRef::<html::Div>::new();
    Effect::new({
        let key = key.clone();
        move |first: Option<()>| {
            let text = text.get();
            if first.is_none() {
                return;
            }
            let caret = area.get_untracked().and_then(|el| selection(&el).1);
            drafts::set_text(c, &key, &text, caret);
        }
    });
    let initial = text.get_untracked();
    Effect::new(move |_| {
        if let Some(el) = area.get() {
            // Only the field appearing fills it: the emoji lookup reads the snapshot, and its
            // changes (someone came online) would put the original text back over the typed one.
            untrack(|| place_caret(&el, &initial, caret));
            // The editor is taller than the message: the last message's editor would go under
            // the composer. Once laid out, scroll it fully into view.
            request_animation_frame(move || {
                if let Some(el) = area.try_get_untracked().flatten() {
                    reveal_editor(&el);
                }
            });
        }
    });
    // Closing the editor gives the focus back to the field it was opened from, as in Slack: ↑
    // works again and typing goes on.
    let in_thread = msg.thread_parent.is_some();
    // Cancelled or saved, the edit is over and its draft goes; opening another editor keeps it.
    // Owned, not a stored value: a save may end after this editor is gone.
    let close = {
        let key = key.clone();
        move || {
            drafts::drop_draft(c, &key);
            c.editing.set(None);
            focus_composer(in_thread);
        }
    };
    let cancel = close.clone();
    let cancel_key = close.clone();
    let save = {
        let msg = msg.clone();
        let edit_key = key.clone();
        move || {
            let t = text.get_untracked().trim().to_owned();
            if busy.get_untracked() {
                return;
            }
            if t.is_empty() {
                // As in Slack: empty text offers to delete the message.
                drafts::drop_draft(c, &DraftKey::Edit(msg.chat_id.clone(), msg.ts));
                c.editing.set(None);
                return c.confirm_delete.set(Some(msg.clone()));
            }
            if t == original {
                return close();
            }
            busy.set(true);
            let m = msg.clone();
            let key = (msg.chat_id.clone(), msg.ts);
            let (close, edit_key) = (close.clone(), edit_key.clone());
            spawn_local(async move {
                match ops::edit(c, m, t).await {
                    // Only the editor that sent it closes: while the edit went, the user may have
                    // closed it and opened another one, of this very message too. Its signals are
                    // gone with it.
                    Ok(()) if busy.try_get_untracked().is_some() => close(),
                    // Its draft is saved, unless an editor of the message is open again and
                    // keeps what is typed in it.
                    Ok(())
                        if !c
                            .editing
                            .with_untracked(|e| e.as_ref().is_some_and(|e| (&e.chat_id, e.ts) == (&key.0, key.1))) =>
                    {
                        drafts::drop_draft(c, &edit_key)
                    }
                    Ok(()) => {}
                    Err(e) => ops::failed(c, tr().err_not_sent, e),
                }
                // Saved, the editor closes and its signals go.
                busy.try_set(false);
            });
        }
    };
    let save_key = save.clone();
    let field = crate::compose::Field::new(area, move |t| text.set(t));
    view! {
        <div class="inline-edit" on:click=|e| e.stop_propagation()>
            <div class="inline-edit-box">
                <crate::compose::FieldArea field
                    on_input=move |t: String| {
                        text.set(t);
                        if let Some(el) = area.get_untracked() {
                            reveal_editor(&el);
                        }
                    }
                    on_key=move |e: ev::KeyboardEvent| match e.key().as_str() {
                        "Escape" => { e.prevent_default(); e.stop_propagation(); cancel_key(); }
                        "Enter" if crate::keys::enter_sends_message(&e, enter_sends()) => {
                            e.prevent_default();
                            save_key();
                        }
                        "Enter" => {
                            e.prevent_default();
                            if let Some(t) = field.edit(|el| insert_text(el, "\n", 0)) {
                                text.set(t);
                            }
                        }
                        _ => {}
                    }/>
                <crate::compose::FormatBar field emoji=true/>
            </div>
            <div class="inline-edit-actions">
                <button class="btn small" on:click=move |_| cancel()>{tr().cancel}</button>
                <button class="btn small primary" disabled=move || busy.get() on:click=move |_| save()>
                    <Icon icon=I::Enter size=14/>{tr().save_changes}
                </button>
            </div>
        </div>
    }
}

/// Puts the focus, with the caret at the end, in the composer of the chat or of the open thread,
/// unless the user has put it somewhere else while a save was going.
fn focus_composer(thread: bool) {
    let elsewhere = document()
        .active_element()
        .is_some_and(|a| a.tag_name() != "BODY" && a.closest(".inline-edit").ok().flatten().is_none());
    if elsewhere {
        return;
    }
    let selector = if thread {
        ".composer-wrap.in-thread .editor"
    } else {
        ".composer-wrap:not(.in-thread) .editor"
    };
    let found = document()
        .query_selector(selector)
        .ok()
        .flatten()
        .and_then(|el| wasm_bindgen::JsCast::dyn_into::<web_sys::HtmlElement>(el).ok());
    if let Some(el) = found {
        let _ = el.focus();
        crate::editor::set_caret(&el, utf16_len(&crate::editor::value(&el)));
    }
}

/// Scrolls the message list just enough for the whole in-place editor (text and buttons) to show,
/// with the gap from `scroll-margin` in the CSS.
fn reveal_editor(area: &web_sys::HtmlElement) {
    if let Ok(Some(editor)) = area.closest(".inline-edit") {
        let opts = web_sys::ScrollIntoViewOptions::new();
        opts.set_block(web_sys::ScrollLogicalPosition::Nearest);
        editor.scroll_into_view_with_scroll_into_view_options(&opts);
    }
}

/// The message field of the open chat, or with `thread` of its open thread; in a chat where the
/// user may not write (a channel they only read), a line that says so instead. It is not a
/// `composer-wrap`, so files dropped there are not taken either.
#[component]
pub(super) fn Composer(#[prop(optional)] thread: bool) -> impl IntoView {
    let c = ctx();
    let may_post = Memo::new(move |_| {
        let id = c.current.get();
        c.snap.with(|s| s.chat(&id).is_none_or(|ch| ch.can_post(thread)))
    });
    move || {
        if may_post.get() {
            view! { <MessageField thread/> }.into_any()
        } else {
            let text = if thread {
                tr().read_only_threads
            } else {
                tr().read_only_chat
            };
            view! {
                <div class=if thread { "read-only-note in-thread" } else { "read-only-note" }>
                    <Icon icon=I::Lock size=14/>
                    <span>{text}</span>
                </div>
            }
            .into_any()
        }
    }
}

#[component]
fn MessageField(thread: bool) -> impl IntoView {
    let c = ctx();
    // The download cards measure the fields again once this one is on screen, and once it is gone.
    Effect::new(move |_| c.fields.update(|n| *n = n.wrapping_add(1)));
    on_cleanup(move || {
        c.fields.try_update(|n| *n = n.wrapping_add(1));
    });
    let (draft, set_draft) = signal(String::new());
    let sending = RwSignal::new(false);
    // The field a plugin command typed in it is running for: that field waits for it, not the
    // field of another chat or thread this one moves to meanwhile.
    let running: RwSignal<Vec<DraftKey>> = RwSignal::new(Vec::new());
    let running_here = move || {
        let here = DraftKey::field(c.current.get(), if thread { c.thread.get() } else { None });
        running.with(|r| r.contains(&here))
    };
    let area = NodeRef::<html::Div>::new();
    let parent = move || if thread { c.thread.get_untracked() } else { None };
    let suggestions: RwSignal<Vec<Suggestion>> = RwSignal::new(vec![]);
    let suggest_sel = RwSignal::new(0usize);
    // How the next message goes, as the buttons by the official client's field set it: without a
    // sound, as important. Both are for one message: they are off again once it has gone and in
    // another chat or thread.
    let silent = RwSignal::new(false);
    let important = RwSignal::new(false);
    // As in the official client: no "without sound" for notes or a bot, nothing important in a
    // channel (Telemost does not take it there).
    let can_silent = Memo::new(move |_| {
        let id = c.current.get();
        c.snap.with(|s| match s.chat(&id).map(|ch| &ch.kind) {
            Some(ChatKind::Notes) | None => false,
            Some(ChatKind::Direct { peer }) => !s.user(peer).is_some_and(|u| u.is_robot),
            Some(_) => true,
        })
    });
    let can_important = Memo::new(move |_| {
        let id = c.current.get();
        c.snap.with(|s| {
            s.chat(&id)
                .is_some_and(|ch| ch.kind != ChatKind::Broadcast && ch.can(Right::MarkAsImportant))
        })
    });
    let can_attach = Memo::new(move |_| {
        let id = c.current.get();
        c.snap
            .with(|s| s.chat(&id).is_none_or(|ch| ch.can(Right::SendAttachments)))
    });

    // The field shows the draft: a restored draft, a sent message clearing it, formatting. Typing
    // already shows, so the field is filled again only when its text differs, or when the emoji set
    // arrives and turns codes into images. The caret stays where it was.
    Effect::new(move |_| {
        let text = draft.get();
        let lookup = crate::custom::lookup(c);
        let Some(el) = area.get() else { return };
        let shown = crate::editor::value(&el);
        if shown == text {
            crate::editor::tidy(&el, &lookup);
            return;
        }
        let focused = document().active_element().is_some_and(|a| a == **el);
        crate::editor::render(&el, &text, &lookup);
        if focused {
            crate::editor::set_caret(&el, utf16_len(&text));
        }
    });

    // Which field this is: the open chat's composer, or the reply field of its open thread.
    let field_key = Memo::new(move |_| {
        let chat = c.current.get();
        if thread {
            c.thread.get().map(|parent| DraftKey::Thread(chat, parent))
        } else {
            Some(DraftKey::Chat(chat))
        }
    });
    let remember = move |text: &str| {
        if let Some(key) = field_key.get_untracked() {
            drafts::set_text(c, &key, text, None);
        }
    };
    let field = crate::compose::Field::new(area, move |text| {
        remember(&text);
        set_draft.set(text);
    });
    // Its draft: filled in when the field becomes another chat's or thread's, saved while typing.
    // A change from elsewhere shows too: a message sent from this field before it was built
    // again clears the draft when it has gone, and "Drafts" can delete it. Ctrl+Z does not go
    // back from it into what the field showed before.
    Effect::new(move |_| {
        let stored = field_key.with(|k| {
            k.as_ref()
                .map(|k| c.drafts.with(|d| d.get(k).map(|d| d.text.clone()).unwrap_or_default()))
        });
        let stored = stored.unwrap_or_default();
        if draft.with_untracked(|d| *d != stored) {
            field.reset_history();
            set_draft.set(stored);
        }
    });

    // The reply this field sends, kept with its draft.
    let reply = Memo::new(move |_| {
        let key = field_key.get()?;
        c.drafts.with(|d| d.get(&key).and_then(|d| d.reply.clone()))
    });
    // Starting a reply puts the caret at the end of this field.
    Effect::new(move |prev: Option<Option<(ChatId, Timestamp)>>| {
        let now = reply.with(|r| r.as_ref().map(|r| (r.msg.chat_id.clone(), r.msg.ts)));
        if now.is_some()
            && prev.flatten() != now
            && let Some(el) = area.get_untracked()
        {
            let _ = el.focus();
            crate::editor::set_caret(&el, utf16_len(&crate::editor::value(&el)));
        }
        now
    });
    Effect::new(move |_| {
        field_key.track();
        silent.set(false);
        important.set(false);
        // Another chat's field: Ctrl+Z does not go back into the one before, even with both empty.
        field.reset_history();
    });

    // What plugins offer for this field, shown above it.
    let offers = Memo::new(move |_| {
        let (chat, parent) = (c.current.get(), if thread { c.thread.get() } else { None });
        c.offers.with(|list| {
            list.iter()
                .filter(|o| o.chat == chat && o.thread == parent)
                .cloned()
                .collect::<Vec<_>>()
        })
    });
    // A moment after what is offered changes: a press was on its way to what was there before.
    let offers_still = RwSignal::new(true);
    Effect::new(
        move |before: Option<(Vec<ops::Offer>, Option<leptos::leptos_dom::helpers::TimeoutHandle>)>| {
            let now = offers.get();
            let (was, timer) = before.unwrap_or_default();
            if was == now {
                return (now, timer);
            }
            if let Some(timer) = timer {
                timer.clear();
            }
            offers_still.set(true);
            let timer = set_timeout_with_handle(
                move || {
                    offers_still.try_set(false);
                },
                crate::modal::STILL,
            );
            (now, timer.ok())
        },
    );
    // An offered text goes after what the field has, never over it, and never as a command; the
    // offer is done then.
    let insert_offer = move |o: ops::Offer| {
        // Not into the command that is still running here, nor the message on its way: it is cleared once
        // it answers.
        if running_here() || sending.get_untracked() || offers_still.get_untracked() {
            return;
        }
        let edited = field.edit(|el| {
            let value = ops::with_offer(&crate::editor::value(el), &o.text);
            place_caret(el, &value, utf16_len(&value));
            value
        });
        let text = edited.unwrap_or_else(|| ops::with_offer(&draft.get_untracked(), &o.text));
        remember(&text);
        set_draft.set(text);
        ops::drop_offer(c, &o);
    };

    let placeholder = move || {
        if thread {
            return tr().reply_placeholder.to_owned();
        }
        let id = c.current.get();
        c.snap.with(|s| {
            s.chat(&id)
                .map(|ch| match ch.kind {
                    ChatKind::Direct { .. } => tr().message_to_person(&chat_title(s, ch)),
                    ChatKind::Notes => tr().note_placeholder.to_owned(),
                    _ => tr().message_to_channel(split_chat_icon(&ch.name).1),
                })
                .unwrap_or_default()
        })
    };
    // After what field `key` had (`sent`) went, as a message or a command: the field and its draft
    // are cleared, unless the user has switched to another chat or thread, or kept typing.
    let clear_sent = move |key: &DraftKey, chat: &ChatId, thread_parent: Option<Timestamp>, sent: &str| {
        let unchanged = |d: &str| d.trim() == sent;
        if unchanged(&drafts::get(c, key).text) {
            drafts::set_text(c, key, "", None);
        }
        let same_place = c.current.get_untracked() == *chat && parent() == thread_parent;
        if same_place && draft.try_get_untracked().is_some_and(|d| unchanged(&d)) {
            // Ctrl+Z does not bring back what has gone.
            field.reset_history();
            set_draft.set(String::new());
        }
    };
    // `/name args` of an enabled plugin runs it instead of going as a message; on a failure the
    // text stays in the field, never sent.
    let run_command = move |typed: String| {
        let chat = c.current.get_untracked();
        let thread_parent = parent();
        let key = DraftKey::field(chat.clone(), thread_parent);
        // The message the field replies to goes with the command: it stays, for the answer to reply to it too.
        let quote = reply.get_untracked().map(|r| r.msg.clone());
        running.update(|r| r.push(key.clone()));
        spawn_local(async move {
            let result = bridge::run_plugin_command(&chat, thread_parent, &typed, quote).await;
            running.try_update(|r| {
                if let Some(i) = r.iter().position(|k| *k == key) {
                    r.remove(i);
                }
            });
            match result {
                Ok(()) => clear_sent(&key, &chat, thread_parent, &typed),
                Err(e) => ops::failed(c, tr().err_plugin_command, e),
            }
        });
    };
    let submit = move || {
        let typed = draft.get_untracked().trim().to_owned();
        let with_files = !ops::attached(c, &c.current.get_untracked(), parent()).is_empty();
        if (typed.is_empty() && !with_files) || sending.get_untracked() || untrack(running_here) {
            return;
        }
        // Telemost has no commands: any other `/text` goes as it is, and `//text` as `/text`. A
        // command of a plugin that is off (or of any in safe mode) stays in the field, not sent, and
        // so does any `/command` until the plugins are known.
        let text = match ops::slash(&typed) {
            ops::Slash::Command(..) if !c.plugins_known.get_untracked() => {
                ops::load_plugins(c);
                return ops::report(c, tr().plugins_not_known.to_owned());
            }
            // The list of plugins did not read, or was changed outside Mostik: no one knows
            // which words are commands, so none goes as text.
            ops::Slash::Command(..) if c.plugins.with_untracked(|p| p.changed_outside) => {
                return ops::report(c, tr().plugins_changed_commands.to_owned());
            }
            ops::Slash::Command(..) if c.plugins.with_untracked(|p| p.problem.is_some()) => {
                return ops::report(c, tr().plugins_unknown_commands.to_owned());
            }
            ops::Slash::Command(name, _) => {
                let owner = c.plugins.with_untracked(|p| {
                    p.command_plugin(name)
                        .map(|o| (o.enabled && !p.safe_mode, o.command_on(name), o.name.clone()))
                });
                match owner {
                    Some((true, true, _)) => return run_command(typed),
                    Some((true, false, plugin)) => return ops::report(c, tr().plugin_command_off(&plugin, name)),
                    Some((false, _, plugin)) => return ops::report(c, tr().plugin_is_off(&plugin, name)),
                    None => typed.clone(),
                }
            }
            ops::Slash::Escaped(rest) if ops::slash_escapes(c) => rest.to_owned(),
            ops::Slash::Escaped(_) | ops::Slash::Text => typed.clone(),
        };
        let chat = c.current.get_untracked();
        let chat_for_draft = chat.clone();
        let thread_parent = parent();
        let sent_text = typed;
        let replying = reply.get_untracked();
        let options = bridge::SendOptions {
            silent: silent.get_untracked() && can_silent.get_untracked(),
            important: important.get_untracked() && can_important.get_untracked(),
            follows: false,
        };
        sending.set(true);
        spawn_local(async move {
            // A reply is a text message: attached files follow it without a caption. Files alone
            // keep the reply bar for the text that comes next.
            let replied = replying.is_some() && !text.is_empty();
            // Files go on their own: the message shows in the feed with their upload at once, and
            // the field is free.
            let result = match (replying.clone(), with_files) {
                (Some(r), true) if !text.is_empty() => {
                    match ops::send(c, chat.clone(), text, thread_parent, Some(r), options).await {
                        // The files go on from the reply: quietly, unmarked.
                        Ok(()) => ops::send_files(
                            c,
                            chat,
                            String::new(),
                            thread_parent,
                            bridge::SendOptions {
                                follows: true,
                                ..options
                            },
                        ),
                        Err(e) => Err(e),
                    }
                }
                (_, true) => ops::send_files(c, chat, text, thread_parent, options),
                (r, false) => ops::send(c, chat, text, thread_parent, r, options).await,
            };
            // The composer may be gone by now (the user left the chat view while files uploaded).
            sending.try_set(false);
            let key = DraftKey::field(chat_for_draft.clone(), thread_parent);
            if result.is_ok() && replied && drafts::get(c, &key).reply == replying {
                drafts::set_reply(c, &key, None);
            }
            match result {
                Ok(()) => {
                    // The options were for this message, unless the field is another one's by now.
                    if field_key.try_get_untracked().flatten() == Some(key.clone()) {
                        silent.try_set(false);
                        important.try_set(false);
                    }
                    clear_sent(&key, &chat_for_draft, thread_parent, &sent_text);
                }
                Err(e) => ops::failed(c, tr().err_not_sent, e),
            }
        });
    };
    // Picking a suggestion replaces the typed `:code`, `@name` or `/command`.
    let accept_suggestion = move |i: usize| {
        let Some(pick) = suggestions.with_untracked(|s| s.get(i).cloned()) else {
            return;
        };
        let picked = field.edit(|el| match pick {
            Suggestion::Emoji { glyph, code } => {
                crate::emoji::remember(crate::emoji::Source::Text, glyph);
                insert_text(
                    el,
                    glyph,
                    code.len().min(emoji_query(el).map_or(0, |q| q.chars().count())) + 1,
                )
            }
            Suggestion::Custom(e) => {
                let code = mostik_core::custom_emoji::caption(&e.name);
                crate::emoji::remember(crate::emoji::Source::Text, &code);
                insert_text(el, &code, emoji_query(el).map_or(0, |q| q.chars().count()) + 1)
            }
            Suggestion::Command { name, .. } => {
                let (value, caret) = put_command(&crate::editor::value(el), &name);
                place_caret(el, &value, caret);
                value
            }
            Suggestion::Person(_) | Suggestion::Channel(_) | Suggestion::All => {
                let name = match pick {
                    Suggestion::Person(u) => {
                        c.picked.update(|p| {
                            p.insert(u.display_name.clone(), u.id);
                        });
                        u.display_name
                    }
                    Suggestion::Channel(n) => n,
                    _ => MENTION_ALL.to_owned(),
                };
                let typed = mention_query(el).map_or(0, |q| q.chars().count() + 1);
                insert_text(el, &format!("@{name} "), typed)
            }
        });
        if let Some(text) = picked {
            remember(&text);
            set_draft.set(text);
        }
        suggestions.set(vec![]);
    };
    if !thread {
        crate::compose::attach_dropped(c);
    }
    let on_key = move |ev: web_sys::KeyboardEvent| {
        let n = suggestions.with_untracked(Vec::len);
        if n > 0 {
            match ev.key().as_str() {
                "ArrowDown" => {
                    ev.prevent_default();
                    return suggest_sel.update(|i| *i = (*i + 1) % n);
                }
                "ArrowUp" => {
                    ev.prevent_default();
                    return suggest_sel.update(|i| *i = (*i + n - 1) % n);
                }
                "Enter" | "Tab" => {
                    ev.prevent_default();
                    return accept_suggestion(suggest_sel.get_untracked());
                }
                "Escape" => {
                    // Closes only the suggestions, not the reply bar.
                    ev.prevent_default();
                    ev.stop_propagation();
                    return suggestions.set(vec![]);
                }
                _ => {}
            }
        }
        match ev.key().as_str() {
            "Enter" if crate::keys::enter_sends_message(&ev, enter_sends()) => {
                ev.prevent_default();
                submit();
            }
            // A line break of our own: the browser would put the new line in a block.
            "Enter" => {
                ev.prevent_default();
                if let Some(text) = field.edit(|el| insert_text(el, "\n", 0)) {
                    remember(&text);
                    set_draft.set(text);
                }
            }
            // ↑ in an empty field edits your last message, as in Slack; not with a modifier.
            "ArrowUp"
                if draft.with_untracked(String::is_empty)
                    && !(ev.ctrl_key() || ev.alt_key() || ev.meta_key() || ev.shift_key()) =>
            {
                let chat = c.current.get_untracked();
                let tp = parent();
                let last = c.snap.with_untracked(|s| {
                    // Not where Telemost does not let the user edit.
                    if !s.chat(&chat).is_none_or(|ch| ch.can(Right::EditMessage)) {
                        return None;
                    }
                    s.messages
                        .iter()
                        .filter(|m| m.chat_id == chat && m.author == s.me && m.thread_parent == tp && m.editable())
                        .max_by_key(|m| m.ts)
                        .cloned()
                });
                if let Some(m) = last {
                    ev.prevent_default();
                    c.editing_in_thread.set(thread);
                    c.editing.set(Some(m));
                }
            }
            _ => {}
        }
    };
    let typing_text = move || if thread { None } else { typing_line(c, &c.current.get()) };
    // The files attached in the open chat, or in its open thread for the thread's field.
    let files = move || {
        let key = (c.current.get(), if thread { c.thread.get() } else { None });
        c.pending_files.with(|all| all.get(&key).cloned().unwrap_or_default())
    };
    view! {
        <div class=if thread { "composer-wrap in-thread" } else { "composer-wrap" }>
            <div class="composer">
                // Each by itself, made anew with its text: no press on one is another's.
                <For each=move || offers.get()
                    key=|o| (o.plugin_id.clone(), o.install, o.chat.clone(), o.thread, o.text.clone(), o.answer.as_ref().map(|a| (a.turn, a.state, a.why.clone())))
                    let:o>
                    <OfferBar offer=o still=offers_still insert=Callback::new(insert_offer)/>
                </For>
                {move || reply.get().map(|r| view! { <ReplyBar target=r/> })}
                <Show when=move || !files().is_empty()>
                    <div class="pending-files">
                        {move || files().into_iter().map(|f| {
                            let path = f.path.clone();
                            view! {
                                <span class="pending-file">
                                    <FileThumb file=f.clone()/>
                                    <span class="file-meta">
                                        // As the sent message will show it: a bidi control would turn the name round (#42).
                                        <span class="file-name">{mostik_core::plain_file_name(&f.name)}</span>
                                        <span class="file-size">{human_size(f.size)}</span>
                                    </span>
                                    <button class="pf-remove" title=tr().remove_file
                                        on:click=move |_| ops::detach_file(c, &c.current.get_untracked(), parent(), &path)>
                                        <Icon icon=I::X size=12/>
                                    </button>
                                </span>
                            }
                        }).collect_view()}
                    </div>
                </Show>
                <crate::compose::FormatBar field/>
                // A placeholder of its own: WebKit does not always restyle `attr()` in `::before` when
                // the chat, and so the attribute, changes.
                <div class="editor-box">
                    <div class="editor-placeholder" hidden=move || !draft.with(String::is_empty)>{placeholder}</div>
                    <crate::compose::FieldArea
                        field
                        placeholder=Signal::derive(placeholder)
                        on_input=move |text: String| {
                            remember(&text);
                            set_draft.set(text);
                            ops::typing(c, c.current.get_untracked());
                            let found = area.get_untracked().map(|el| {
                                if let Some(q) = command_query(&el) {
                                    c.plugins.with_untracked(|p| command_suggestions(p, &q, 8))
                                } else if let Some(q) = emoji_query(&el) {
                                    // Custom emoji first, as in Slack, leaving room for the standard ones.
                                    let standard = crate::emoji::suggest(&q, 8);
                                    let mut found: Vec<Suggestion> = crate::custom::suggest(c, &q, 8).into_iter().map(Suggestion::Custom).collect();
                                    found.truncate(8usize.saturating_sub(standard.len()).max(4));
                                    found.extend(standard.into_iter().map(|(glyph, code)| Suggestion::Emoji { glyph, code }));
                                    found.truncate(8);
                                    found
                                } else if let Some(q) = mention_query(&el) {
                                    let chat = c.current.get_untracked();
                                    c.snap.with_untracked(|s| mention_suggestions(s, &chat, &q, 8))
                                } else {
                                    vec![]
                                }
                            }).unwrap_or_default();
                            suggest_sel.set(0);
                            suggestions.set(found);
                        }
                        on_key=on_key
                        on_paste=move |e: ev::ClipboardEvent| crate::compose::attach_pasted(c, &e, parent())
                        on_blur=move |_: ()| set_timeout(move || { suggestions.try_set(vec![]); }, Duration::from_millis(150))
                    />
                </div>
                <Show when=move || !suggestions.with(Vec::is_empty)>
                    <div class="emoji-suggest">
                        {move || suggestions.get().into_iter().enumerate().map(|(i, pick)| {
                            let row = match pick {
                                Suggestion::Emoji { glyph, code } => view! {
                                    <span class="glyph">{glyph}</span><span>{format!(":{code}:")}</span>
                                }.into_any(),
                                Suggestion::Custom(e) => view! {
                                    <span class="glyph">{crate::custom::image(&e, "custom-emoji")}</span>
                                    <span>{mostik_core::custom_emoji::caption(&e.name)}</span>
                                }.into_any(),
                                Suggestion::Person(u) => {
                                    let name = u.display_name.clone();
                                    let title = u.title.clone().unwrap_or_default();
                                    view! {
                                        <span class="glyph"><Avatar user=u size=20/></span>
                                        <span class="name">{name}</span><span class="hint">{title}</span>
                                    }.into_any()
                                }
                                Suggestion::Channel(n) => view! {
                                    <span class="glyph"><Icon icon=I::Hash size=16/></span>
                                    <span class="name">{n}</span><span class="hint">{tr().mention_channel_hint}</span>
                                }.into_any(),
                                Suggestion::All => view! {
                                    <span class="glyph">"@"</span>
                                    <span class="name">{MENTION_ALL}</span><span class="hint">{tr().mention_all_hint}</span>
                                }.into_any(),
                                // The plugin's own texts, as plain text.
                                Suggestion::Command { name, usage, description, plugin } => view! {
                                    <span class="glyph">"/"</span>
                                    <span class="name">{format!("/{name}")}</span>
                                    <span class="usage">{usage}</span>
                                    <span class="hint">{description}</span>
                                    <span class="from">{plugin}</span>
                                }.into_any(),
                            };
                            view! {
                                <button class:active=move || suggest_sel.get() == i
                                    on:mousedown=move |e| { e.prevent_default(); accept_suggestion(i); }>
                                    {row}
                                </button>
                            }
                        }).collect_view()}
                    </div>
                </Show>
                <div class="composer-bottom">
                    <Show when=move || can_attach.get()>
                        <button class="cb round" title=tr().attach on:click=move |_| {
                            if !c.live {
                                return c.error.set(Some(tr().only_in_app_files.into()));
                            }
                            // The files go to the chat or thread the dialog was opened in.
                            let (chat, thread_parent) = (c.current.get_untracked(), parent());
                            spawn_local(async move {
                                match bridge::pick_files().await {
                                    Ok(files) => ops::attach_files(c, chat, thread_parent, files),
                                    Err(e) => c.error.set(Some(e)),
                                }
                            });
                        }><Icon icon=I::Plus size=16/></button>
                    </Show>
                    <crate::compose::EmojiButton field class="cb" size=18/>
                    // Pressing them keeps the caret in the field.
                    <Show when=move || can_silent.get()>
                        <button class="cb" class:on=move || silent.get() aria-pressed=move || silent.get().to_string()
                            title=move || if silent.get() { tr().send_with_sound } else { tr().send_silent }
                            on:mousedown=|e: ev::MouseEvent| e.prevent_default()
                            on:click=move |_| silent.update(|v| *v = !*v)>
                            <Icon icon=I::BellOff size=16/>
                        </button>
                    </Show>
                    <Show when=move || can_important.get()>
                        <button class="cb important-toggle" class:on=move || important.get() aria-pressed=move || important.get().to_string()
                            title=move || if important.get() { tr().unmark_important } else { tr().send_important }
                            on:mousedown=|e: ev::MouseEvent| e.prevent_default()
                            on:click=move |_| important.update(|v| *v = !*v)>
                            <Icon icon=I::Bookmark size=16/>
                        </button>
                    </Show>
                    {move || sending.get().then(|| view! { <span class="composer-hint">{tr().uploading}</span> })}
                    {move || running_here().then(|| view! { <span class="composer-hint">{tr().plugin_running}</span> })}
                    // Follows the Enter choice in Preferences at once, not only in a field made after it.
                    <span class="composer-hint">{move || {
                        let enter_sends = c.settings.with(|s| s.enter_sends);
                        let (send, newline) = crate::keys::send_and_newline(enter_sends);
                        if enter_sends { tr().hint_newline(&newline) } else { tr().hint_send(&send) }
                    }}</span>
                    <div class="spacer"></div>
                    <div class=move || if (draft.with(|d| d.trim().is_empty()) && files().is_empty()) || sending.get() || running_here() { "send-group empty" } else { "send-group" }>
                        <button class="send" title=tr().send on:click=move |_| submit()><Icon icon=I::Send size=16/></button>
                    </div>
                </div>
            </div>
            <div class="typing">{typing_text}</div>
        </div>
    }
}

/// Text a plugin offers for the field above it, as plain text with its line breaks: "Insert" puts
/// it after what the field has, "Hide" lets it go. Never sent by itself.
#[component]
fn OfferBar(offer: ops::Offer, still: RwSignal<bool>, insert: Callback<ops::Offer>) -> impl IntoView {
    if offer.answer.is_some() {
        return view! { <AnswerBar offer=offer still=still insert=insert/> }.into_any();
    }
    let c = ctx();
    let hide = offer.clone();
    let head = tr().plugin_offers(&offer.plugin);
    // How long it is, as the bar shows only its start.
    let size = tr().offer_size(offer.text.chars().count(), offer.text.lines().count());
    let text = offer.text.clone();
    let icon = c.plugins.with_untracked(|s| {
        s.plugins
            .iter()
            .find(|p| p.id == offer.plugin_id)
            .and_then(|p| Some((p.icon.clone()?, p.icon_plain)))
    });
    view! {
        <div class="plugin-offer">
            <div class="plugin-offer-head">
                <span class="plugin-offer-from">{super::plugins::plugin_icon(icon.as_ref(), 16)}<span>{head}</span></span>
                <span class="plugin-offer-size">{size}</span>
                // Pressing them keeps the caret in the field.
                <button class="btn small" disabled=still on:mousedown=|e: ev::MouseEvent| e.prevent_default()
                    on:click=move |_| insert.run(offer.clone())>{tr().offer_insert}</button>
                <button class="btn small" on:mousedown=|e: ev::MouseEvent| e.prevent_default()
                    on:click=move |_| ops::drop_offer(c, &hide)>{tr().offer_hide}</button>
            </div>
            <div class="plugin-offer-text">{text}</div>
        </div>
    }
    .into_any()
}

/// An agent's answer for the field above it (`mostik_plugin_api::Effect::Ask` of a command), as it comes:
/// "×" stops it while it comes; once it came, "Insert" puts it after what the field has. Never sent by itself.
#[component]
fn AnswerBar(offer: ops::Offer, still: RwSignal<bool>, insert: Callback<ops::Offer>) -> impl IntoView {
    use bridge::AnswerState;
    let c = ctx();
    let Some(answer) = offer.answer.clone() else {
        return ().into_any();
    };
    let coming = matches!(answer.state, AnswerState::Going | AnswerState::Waiting);
    let head = tr().answer_head(&answer.agent, !coming);
    let can_insert = !coming && !offer.text.trim().is_empty();
    // How long it is, as the bar shows only its start: what is inserted is all of it.
    let size = can_insert.then(|| tr().offer_size(offer.text.chars().count(), offer.text.lines().count()));
    let hide = offer.clone();
    let close = move |_| {
        if coming {
            let turn = answer.turn;
            spawn_local(async move {
                if let Err(e) = bridge::stop_answer(turn).await {
                    leptos::logging::warn!("stop: {e}");
                }
            });
        } else {
            ops::drop_offer(c, &hide);
        }
    };
    let text = offer.text.clone();
    let why = answer.why.clone();
    let icon = c.plugins.with_untracked(|s| {
        s.plugins
            .iter()
            .find(|p| p.id == offer.plugin_id)
            .and_then(|p| Some((p.icon.clone()?, p.icon_plain)))
    });
    view! {
        <div class="plugin-offer agent-answer" class:coming=coming aria-busy=coming.to_string()>
            <div class="plugin-offer-head">
                <span class="plugin-offer-from">{super::plugins::plugin_icon(icon.as_ref(), 16)}<span>{head}</span></span>
                <span class="spacer"></span>
                {size.map(|size| view! { <span class="plugin-offer-size">{size}</span> })}
                {can_insert.then(|| view! {
                    <button class="btn small" disabled=still on:mousedown=|e: ev::MouseEvent| e.prevent_default()
                        on:click=move |_| insert.run(offer.clone())>{tr().offer_insert}</button>
                })}
                <button class="btn small" title=if coming { tr().answer_stop } else { tr().offer_hide }
                    on:mousedown=|e: ev::MouseEvent| e.prevent_default() on:click=close>
                    {if coming { tr().answer_stop } else { tr().offer_hide }}
                </button>
            </div>
            <div class="plugin-offer-text">{text}</div>
            {why.map(|w| view! { <div class="plugin-chat-error">{w}</div> })}
        </div>
    }
    .into_any()
}

/// The largest picture shown as itself in the card of an attached file: a photo of many
/// megapixels takes far more memory decoded than the card is worth.
const THUMB_MAX: u64 = 20 * 1024 * 1024;

/// What an attached file looks like in its card: a picture shows itself, anything else (or a
/// picture that does not load) an icon.
#[component]
pub(super) fn FileThumb(file: bridge::PendingFile) -> impl IntoView {
    let broken = RwSignal::new(false);
    let thumb = file.image && file.size <= THUMB_MAX;
    let url = bridge::local_file_url(&file);
    move || {
        if thumb && !broken.get() {
            view! { <img class="file-thumb small" src=url.clone() alt="" decoding="async" on:error=move |_| broken.set(true)/> }.into_any()
        } else {
            view! { <super::file_kind::FileIcon name=file.name.clone() small=true/> }.into_any()
        }
    }
}
