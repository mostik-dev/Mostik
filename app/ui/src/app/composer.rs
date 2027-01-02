//! The message fields: the in-place editor of a message and the composer of a chat or thread.

use std::collections::HashSet;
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
    place_caret, selection, text_without,
};
use super::message::{ReplyBar, human_size};
use super::state::{ctx, enter_sends};

/// In-place message editing, as in Slack: a text field, "Cancel" and "Save".
/// Enter saves (or Ctrl+Enter, Cmd+Enter on macOS, depending on the preference), Esc cancels.
#[component]
pub(super) fn InlineEditor(msg: Message) -> impl IntoView {
    let c = ctx();
    // The line may have been built again while the user was typing, or the user may have edited
    // another message meanwhile: go on with the draft of this message's editor.
    let key = DraftKey::Edit(msg.chat_id.clone(), msg.ts);
    let draft = c.drafts.with_untracked(|d| d.get(&key).cloned());
    // Mentions are edited by name and sent back as ids.
    let picked = draft.as_ref().map(|d| d.picked.clone()).unwrap_or_default();
    let base = ops::EditBase::new(c, msg.clone(), picked);
    let (initial, caret) = match draft {
        // Emptied on purpose is a draft too.
        Some(draft) => (draft.text, draft.caret),
        None => (ops::edit_text(c, &base), None),
    };
    let base = StoredValue::new(base);
    let caret = caret.unwrap_or(utf16_len(&initial));
    let text = RwSignal::new(initial);
    // Of the message, not of this editor: one built again while an edit of it is on its way waits for that too,
    // and then goes by the text saved.
    let busy = Memo::new({
        let key = (msg.chat_id.clone(), msg.ts);
        move |_| c.saving_edits.with(|s| s.contains_key(&key))
    });
    let built_busy = busy.get_untracked();
    Effect::new(move |was: Option<bool>| {
        let now = busy.get();
        if was.unwrap_or(built_busy) && !now {
            base.update_value(|b| *b = b.clone().renewed(c));
        }
        now
    });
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
            base.with_value(|b| drafts::set_picked(c, &key, &b.picked));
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
            let base = base.get_value();
            if base.unchanged(&t) {
                return close();
            }
            let m = base.msg;
            let (close, edit_key) = (close.clone(), edit_key.clone());
            spawn_local(async move {
                match ops::edit(c, m, t.clone(), base.picked).await {
                    // Only the editor that sent it closes, and not with more typed in it since: while the
                    // edit went, the user may have closed it and opened another one, of this very message
                    // too. Its signals are gone with it.
                    Ok(()) if text.try_get_untracked().is_some_and(|now| now.trim() == t) => close(),
                    // What was typed since, here or in an editor built again, stays to be saved.
                    Ok(()) => drafts::edit_saved(c, &edit_key, &t),
                    Err(e) => ops::failed(c, tr().err_not_sent, e),
                }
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
pub(super) fn focus_composer(thread: bool) {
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

/// The bar over a field while a voice message is recorded for it, as Slack shows a clip being recorded: the
/// time, the loudness as it comes, "Delete recording" and "Done".
#[component]
fn RecordingBar(key: DraftKey) -> impl IntoView {
    let c = ctx();
    // Out of sight with its field (another chat, the files or pins of this one): the recording stops.
    {
        let key = key.clone();
        on_cleanup(move || ops::recording::left(c, &key));
    }
    // Or hidden by the layout: a thread or a profile over the chat in a narrow window.
    let bar = NodeRef::<leptos::html::Div>::new();
    let check = move || {
        let key = key.clone();
        request_animation_frame(move || {
            let hidden = bar
                .try_get_untracked()
                .flatten()
                .is_some_and(|el| el.get_client_rects().length() == 0);
            if hidden {
                ops::recording::left(c, &key);
            }
        });
    };
    // Whatever moves the layout: a pane, the window's width, the widths of the sidebar and the thread.
    Effect::new(move |_| {
        c.panes.track();
        c.win_w.track();
        c.sidebar_w.track();
        c.thread_w.track();
        check();
    });
    let ms = move || c.recording.with(|r| r.as_ref().map_or(0, |r| r.ms));
    let waiting = move || c.recording.with(|r| r.as_ref().is_none_or(|r| r.waiting));
    let bars = move || {
        let levels = c
            .recording
            .with(|r| r.as_ref().map(|r| r.levels.clone()).unwrap_or_default());
        // The latest on the right, the bar filling up from there.
        let blank = ops::recording::LIVE_BARS.saturating_sub(levels.len());
        std::iter::repeat_n(0u8, blank)
            .chain(levels)
            .map(|level| {
                let height = f64::from(level.max(1)) / 15.0 * 20.0;
                view! { <span class="rec-bar-level" style:height=format!("{height:.1}px")></span> }
            })
            .collect_view()
    };
    view! {
        <div class="rec-bar" node_ref=bar role="status" aria-label=tr().voice_recording>
            <span class="rec-dot" aria-hidden="true"></span>
            <span class="rec-time">{move || super::voice::clock(ms())}</span>
            <div class="rec-wave" aria-hidden="true">{bars}</div>
            <button class="cb" title=tr().voice_discard
                on:mousedown=|e: ev::MouseEvent| e.prevent_default()
                on:click=move |_| ops::recording::cancel(c)>
                <Icon icon=I::Trash size=16/>
            </button>
            <button class="btn small primary" disabled=waiting
                on:mousedown=|e: ev::MouseEvent| e.prevent_default()
                on:click=move |_| ops::recording::stop(c)>
                {tr().voice_done}
            </button>
        </div>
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
            view! {
                {(!thread).then(|| view! { <super::scheduled::ScheduledPlate/> })}
                <MessageField thread/>
            }
            .into_any()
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

fn command_running(running: RwSignal<HashSet<DraftKey>>, field: Memo<Option<DraftKey>>) -> Memo<bool> {
    Memo::new(move |_| field.with(|key| key.as_ref().is_some_and(|k| running.with(|r| r.contains(k)))))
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
    let area = NodeRef::<html::Div>::new();
    let parent = move || if thread { c.thread.get_untracked() } else { None };
    let suggestions: RwSignal<Vec<Suggestion>> = RwSignal::new(vec![]);
    let suggest_sel = RwSignal::new(0usize);
    // The text before the caret they are for. With the caret elsewhere they are for nothing: what is typed there is not
    // the name to replace.
    let suggested_for = StoredValue::new(String::new());
    let drop_stale = move || {
        let before = || area.get_untracked().and_then(|el| crate::editor::before_caret(&el));
        let stale = suggestions.with_untracked(|s| !s.is_empty()) && before() != Some(suggested_for.get_value());
        if stale {
            suggestions.set(vec![]);
        }
        stale
    };
    // As in the official client: no "without sound" for notes or a bot, nothing important in a
    // channel (Telemost does not take it there).
    let can_silent = Memo::new(move |_| {
        let id = c.current.get();
        c.snap.with(|s| s.can_send_silent(&id))
    });
    let can_important = Memo::new(move |_| {
        let id = c.current.get();
        c.snap.with(|s| s.chat(&id).is_some_and(|ch| ch.can_mark_important()))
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
            return crate::spelling::refresh(&el);
        }
        let focused = document().active_element().is_some_and(|a| a == **el);
        crate::editor::render(&el, &text, &lookup);
        if focused {
            crate::editor::set_caret(&el, utf16_len(&text));
        }
        crate::spelling::refresh(&el);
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
    let running_here = command_running(c.running_commands, field_key);
    // The chat's field is being scheduled: it goes neither now nor later again until Telemost answers.
    let scheduling_here = Memo::new(move |_| !thread && ops::scheduled::pending(c, &c.current.get()));
    let waits = move || running_here.get() || scheduling_here.get();
    let options = Memo::new(move |_| {
        field_key
            .get()
            .and_then(|key| c.drafts.with(|d| d.get(&key).map(|d| d.options)))
            .unwrap_or_default()
    });
    let sticker_target = Memo::new(move |_| {
        let key = field_key.get()?;
        (!waits() && c.snap.with(|s| ops::stickers::allowed(s, &key))).then_some(key)
    });
    let sticker_bar = crate::stickers::SuggestBar::new(c, sticker_target);
    // A voice message being recorded for this field, and one recorded and kept in it to send.
    let recording_here = Memo::new(move |_| {
        let key = field_key.get();
        c.recording
            .with(|r| r.as_ref().is_some_and(|r| Some(&r.key) == key.as_ref()))
    });
    let voice_here = Memo::new(move |_| {
        let key = field_key.get()?;
        c.pending_voice.with(|all| all.get(&key).cloned())
    });
    let can_record = Memo::new(move |_| c.live && !waits() && c.recording.with(Option::is_none));
    let toggle = move |change: fn(&mut bridge::SendOptions)| {
        if let Some(key) = field_key.get_untracked() {
            drafts::change_options(c, &key, change);
        }
    };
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
    // A change from elsewhere shows too: a failed send can restore the draft and "Drafts"
    // can delete it. Ctrl+Z does not go back into the previous draft.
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
    // Not as an agent's answer grows: its text is not what a press goes to while it comes.
    let offers_still = RwSignal::new(true);
    Effect::new(
        move |before: Option<(Vec<OfferShown>, Option<leptos::leptos_dom::helpers::TimeoutHandle>)>| {
            let now: Vec<OfferShown> = offers.with(|list| list.iter().map(offer_shown).collect());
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
        if running_here.get() || offers_still.get_untracked() {
            return;
        }
        let edited = field.edit(|el| {
            let value = ops::with_offer(&crate::editor::value(el), &o.text, |name| ops::is_command(c, name));
            place_caret(el, &value, utf16_len(&value));
            value
        });
        let text =
            edited.unwrap_or_else(|| ops::with_offer(&draft.get_untracked(), &o.text, |name| ops::is_command(c, name)));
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
    // A successful plugin command clears only its original, unchanged field.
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
        c.running_commands.update(|r| {
            r.insert(key.clone());
        });
        spawn_local(async move {
            let result = bridge::run_plugin_command(&chat, thread_parent, &typed, quote).await;
            c.running_commands.try_update(|r| r.remove(&key));
            match result {
                Ok(()) => clear_sent(&key, &chat, thread_parent, &typed),
                Err(e) => ops::failed(c, tr().err_plugin_command, e),
            }
        });
    };
    let submit = move || {
        // Enter with the menu of "Send later" open picks nothing and sends nothing: the menu closes.
        if super::scheduled::menu_open(c) {
            return c.ctx_menu.set(None);
        }
        let typed = draft.get_untracked().trim().to_owned();
        let with_files = ops::has_attachments(c, &c.current.get_untracked(), parent());
        // Nothing goes while a voice message is being recorded or stopped for this field: the one kept there
        // is about to give way to it.
        if running_here.get_untracked() || scheduling_here.get_untracked() || recording_here.get_untracked() {
            return;
        }
        // A recorded voice message goes first, with the reply and the options; the text and files follow it,
        // with the same options.
        if let Some(key) = field_key.get_untracked()
            && voice_here.with_untracked(Option::is_some)
        {
            let options = c
                .drafts
                .with_untracked(|d| d.get(&key).map(|d| d.options))
                .unwrap_or_default();
            let (silent, important) = (can_silent.get_untracked(), can_important.get_untracked());
            ops::send_voice(c, &key, allowed_options(options, silent, important));
            // Sent alone, as a message is: its options are over.
            if typed.is_empty() && !with_files {
                drafts::change_options(c, &key, |o| {
                    o.silent = false;
                    o.important = false;
                });
            }
        }
        if typed.is_empty() && !with_files {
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
            ops::Slash::Escaped(rest) if ops::slash_escapes(c, &typed) => rest.to_owned(),
            ops::Slash::Escaped(_) | ops::Slash::Text => typed.clone(),
        };
        let chat = c.current.get_untracked();
        if with_files && !c.live {
            return ops::report(c, tr().only_in_app_files.into());
        }
        let thread_parent = parent();
        let (silent, important) = (can_silent.get_untracked(), can_important.get_untracked());
        let to = chat.clone();
        // Without the text once Telemost has sent it itself: the files alone.
        let go = move |with_text: bool| {
            let key = DraftKey::field(to.clone(), thread_parent);
            let mut sent = drafts::take_for_send(&mut c.drafts.write(), &key);
            sent.options = allowed_options(sent.options, silent, important);
            if !with_text {
                // They follow the text, which has the reply and notifies.
                sent.reply = None;
                sent.options.follows = true;
            }
            // Another chat may be open by now (see `ops::scheduled::send_field`).
            if c.current.get_untracked() == to && draft.try_get_untracked().is_some() {
                field.reset_history();
                set_draft.set(String::new());
            }
            ops::send(c, to, if with_text { text } else { String::new() }, thread_parent, sent);
        };
        // Only the chat's own field schedules.
        if thread {
            go(true);
        } else {
            ops::scheduled::send_field(c, chat, go);
        }
    };
    // Picking a suggestion replaces the typed `:code`, `@name` or `/command`.
    let accept_suggestion = move |i: usize| {
        drop_stale();
        let Some(pick) = suggestions.with_untracked(|s| s.get(i).cloned()) else {
            return;
        };
        let mut person = None;
        let everyone = matches!(pick, Suggestion::All);
        // How many characters of the name are typed, without its `:` or `@`.
        let typed = |el: &web_sys::HtmlElement, query: fn(&str) -> Option<String>| {
            let name = crate::editor::before_caret(el).and_then(|before| query(&before));
            name.map(|name| name.chars().count())
        };
        // Another person of the name is in the text already.
        let taken = |rest: &str, user: &User| {
            let Some(key) = field_key.get_untracked() else {
                return false;
            };
            c.drafts.with_untracked(|d| {
                d.get(&key)
                    .is_some_and(|d| c.snap.with_untracked(|s| ops::names_another(s, rest, &d.picked, user)))
            })
        };
        let picked = field.edit(|el| match pick {
            Suggestion::Emoji { glyph, code } => {
                crate::emoji::remember(crate::emoji::Source::Text, glyph);
                insert_text(el, glyph, code.len().min(typed(el, emoji_query).unwrap_or(0)) + 1)
            }
            Suggestion::Custom(e) => {
                let code = mostik_core::custom_emoji::caption(&e.name);
                crate::emoji::remember(crate::emoji::Source::Text, &code);
                insert_text(el, &code, typed(el, emoji_query).unwrap_or(0) + 1)
            }
            Suggestion::Command { name, .. } => {
                let (value, caret) = put_command(&crate::editor::value(el), &name);
                place_caret(el, &value, caret);
                value
            }
            Suggestion::Person(_) | Suggestion::Channel(_) | Suggestion::All => {
                let drop = typed(el, mention_query).map_or(0, |n| n + 1);
                let name = match pick {
                    Suggestion::Person(u) if taken(&text_without(el, drop), &u) => u.id.0,
                    Suggestion::Person(u) => {
                        person = Some((u.display_name.clone(), u.id));
                        u.display_name
                    }
                    Suggestion::Channel(n) => n,
                    _ => MENTION_ALL.to_owned(),
                };
                insert_text(el, &format!("@{name} "), drop)
            }
        });
        if let Some(text) = picked {
            remember(&text);
            if let (Some((name, user)), Some(key)) = (person, field_key.get_untracked()) {
                drafts::pick(c, &key, name, user);
            }
            if let (true, Some(key)) = (everyone, field_key.get_untracked()) {
                drafts::pick_everyone(c, &key);
            }
            set_draft.set(text);
        }
        suggestions.set(vec![]);
    };
    let on_key = move |ev: web_sys::KeyboardEvent| {
        // While the field is being scheduled, Enter neither sends nor changes it: a line break
        // would keep the field from emptying once Telemost has taken the message.
        if ev.key() == "Enter" && scheduling_here.get_untracked() {
            return ev.prevent_default();
        }
        // A key meant for a list still in sight does nothing else: Enter does not send.
        if drop_stale() && matches!(ev.key().as_str(), "Enter" | "Tab" | "Escape") {
            // Escape would close the reply bar next.
            ev.stop_propagation();
            return ev.prevent_default();
        }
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
        // Closes only the sticker suggestions, not the reply bar.
        if ev.key() == "Escape" && sticker_bar.is_shown() {
            ev.prevent_default();
            ev.stop_propagation();
            return sticker_bar.hide();
        }
        match ev.key().as_str() {
            "Enter" if crate::keys::enter_sends_message(&ev, enter_sends()) => {
                ev.prevent_default();
                // A key held down sends once: its repeats would send what the first one only closed.
                if !ev.repeat() {
                    submit();
                }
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
                // Of a thread, among the replies it shows; of the feed, among the messages it shows.
                let thread_key = tp.map(|tp| (chat.clone(), tp));
                let pages = thread_key.and_then(|key| c.thread_pages.with_untracked(|all| all.get(&key).cloned()));
                let stretch_to = ops::stretch_of(c, &chat);
                let shown = |m: &Message| match tp {
                    Some(_) => pages.as_ref().is_none_or(|p| p.shows(m.ts)),
                    None => ops::in_feed(&chat, m.ts, stretch_to),
                };
                let last = c.snap.with_untracked(|s| {
                    // Not where Telemost does not let the user edit.
                    if !s.chat(&chat).is_none_or(|ch| ch.can(Right::EditMessage)) {
                        return None;
                    }
                    s.messages
                        .iter()
                        .filter(|m| m.chat_id == chat && m.author == s.me && m.thread_parent == tp && m.editable())
                        .filter(|m| shown(m))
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
                // An agent's answer by its turn: the card stays as its text comes (#118).
                <For each=move || offers.get()
                    key=|o| (o.plugin_id.clone(), o.install, o.chat.clone(), o.thread, o.answer.as_ref().map(|a| a.turn), o.answer.is_none().then(|| o.text.clone()))
                    let:o>
                    <OfferBar offer=o offers=offers still=offers_still insert=Callback::new(insert_offer)/>
                </For>
                {move || reply.get().map(|r| view! { <ReplyBar target=r/> })}
                <crate::stickers::Suggestions bar=sticker_bar/>
                {move || recording_here.get().then(|| field_key.get_untracked().map(|key| view! { <RecordingBar key/> }))}
                {move || voice_here.get().map(|v| {
                    let voice = ops::recording::as_voice(&v);
                    view! {
                        <div class="pending-voice">
                            <super::voice::VoiceCard voice/>
                            <button class="pf-remove" title=tr().voice_remove
                                on:click=move |_| if let Some(key) = field_key.get_untracked() { ops::recording::discard(c, &key) }>
                                <Icon icon=I::X size=12/>
                            </button>
                        </div>
                    }
                })}
                <Show when=move || !files().is_empty()>
                    <div class="pending-files">
                        // An overwritten file refreshes its own card (#74), not its neighbours.
                        <For each=move || cards(files())
                            key=|(f, thumb)| (f.path.clone(), f.modified, f.size, *thumb)
                            children=move |(f, thumb)| {
                                let path = f.path.clone();
                                let name = mostik_core::plain_file_name(&f.name);
                                let size = human_size(f.size);
                                view! {
                                    <span class="pending-file">
                                        <FileThumb file=f thumb/>
                                        <span class="file-meta">
                                            <span class="file-name">{name}</span>
                                            <span class="file-size">{size}</span>
                                        </span>
                                        <button class="pf-remove" title=tr().remove_file
                                            on:click=move |_| ops::detach_file(c, &c.current.get_untracked(), parent(), &path)>
                                            <Icon icon=I::X size=12/>
                                        </button>
                                    </span>
                                }
                            }/>
                    </div>
                </Show>
                <crate::compose::FormatBar field/>
                // A placeholder of its own: WebKit does not always restyle `attr()` in `::before` when
                // the chat, and so the attribute, changes.
                <div class="editor-box" on:keyup=move |_| _ = drop_stale() on:mouseup=move |_| _ = drop_stale()>
                    <div class="editor-placeholder" hidden=move || !draft.with(String::is_empty)>{placeholder}</div>
                    <crate::compose::FieldArea
                        field
                        placeholder=Signal::derive(placeholder)
                        // Enter with the focus elsewhere (the page, a dialog) still edits the field.
                        no_breaks=scheduling_here
                        on_input=move |text: String| {
                            remember(&text);
                            set_draft.set(text);
                            ops::typing(c, c.current.get_untracked());
                            let before = area.get_untracked().and_then(|el| crate::editor::before_caret(&el));
                            let found = before.as_deref().map(|before| {
                                if let Some(q) = command_query(before) {
                                    c.plugins.with_untracked(|p| command_suggestions(p, &q, 8))
                                } else if let Some(q) = emoji_query(before) {
                                    // Custom emoji first, as in Slack, leaving room for the standard ones.
                                    let standard = crate::emoji::suggest(&q, 8);
                                    let mut found: Vec<Suggestion> = crate::custom::suggest(c, &q, 8).into_iter().map(Suggestion::Custom).collect();
                                    found.truncate(8usize.saturating_sub(standard.len()).max(4));
                                    found.extend(standard.into_iter().map(|(glyph, code)| Suggestion::Emoji { glyph, code }));
                                    found.truncate(8);
                                    found
                                } else if let Some(q) = mention_query(before) {
                                    let chat = c.current.get_untracked();
                                    c.snap.with_untracked(|s| mention_suggestions(s, &chat, &q, 8))
                                } else {
                                    vec![]
                                }
                            }).unwrap_or_default();
                            suggested_for.set_value(before.unwrap_or_default());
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
                                    Ok(picked) => ops::attach_picked(c, chat, thread_parent, picked),
                                    Err(e) => c.error.set(Some(e)),
                                }
                            });
                        }><Icon icon=I::Plus size=16/></button>
                    </Show>
                    <crate::compose::EmojiButton field class="cb" size=18 stickers=sticker_target/>
                    // As Slack's "Record audio clip": again, it stops the recording and keeps it.
                    <Show when=move || can_record.get() || recording_here.get()>
                        <button class="cb" class:on=move || recording_here.get() aria-pressed=move || recording_here.get().to_string()
                            title=move || if recording_here.get() { tr().voice_done } else { tr().voice_record }
                            on:mousedown=|e: ev::MouseEvent| e.prevent_default()
                            on:click=move |_| {
                                if recording_here.get_untracked() {
                                    ops::recording::stop(c);
                                } else if let Some(key) = field_key.get_untracked() {
                                    ops::recording::start(c, key);
                                }
                            }>
                            <Icon icon=I::Mic size=16/>
                        </button>
                    </Show>
                    // Pressing them keeps the caret in the field.
                    <Show when=move || can_silent.get()>
                        <button class="cb" class:on=move || options.get().silent aria-pressed=move || options.get().silent.to_string()
                            title=move || if options.get().silent { tr().send_with_sound } else { tr().send_silent }
                            on:mousedown=|e: ev::MouseEvent| e.prevent_default()
                            on:click=move |_| toggle(|o| o.silent = !o.silent)>
                            <Icon icon=I::BellOff size=16/>
                        </button>
                    </Show>
                    <Show when=move || can_important.get()>
                        <button class="cb important-toggle" class:on=move || options.get().important aria-pressed=move || options.get().important.to_string()
                            title=move || if options.get().important { tr().unmark_important } else { tr().send_important }
                            on:mousedown=|e: ev::MouseEvent| e.prevent_default()
                            on:click=move |_| toggle(|o| o.important = !o.important)>
                            <Icon icon=I::Bookmark size=16/>
                        </button>
                    </Show>
                    {move || running_here.get().then(|| view! { <span class="composer-hint">{tr().plugin_running}</span> })}
                    {move || scheduling_here.get().then(|| view! {
                        <span class="composer-hint">{
                            if ops::scheduled::checking(c, &c.current.get()) { tr().schedule_checking } else { tr().scheduling_now }
                        }</span>
                    })}
                    // Follows the Enter choice in Preferences at once, not only in a field made after it.
                    <span class="composer-hint">{move || {
                        let enter_sends = c.settings.with(|s| s.enter_sends);
                        let (send, newline) = crate::keys::send_and_newline(enter_sends);
                        if enter_sends { tr().hint_newline(&newline) } else { tr().hint_send(&send) }
                    }}</span>
                    <div class="spacer"></div>
                    <div class=move || if (draft.with(|d| d.trim().is_empty()) && files().is_empty() && voice_here.with(Option::is_none)) || waits() { "send-group empty" } else { "send-group" }>
                        <button class="send" title=tr().send on:click=move |_| submit()><Icon icon=I::Send size=16/></button>
                        // "Send later" for the text of a chat's field.
                        {move || (!thread && ops::scheduled::offered(c)).then(|| super::scheduled::send_later_button(
                            c,
                            move || draft.with(|d| d.trim().is_empty()) || waits(),
                            move || draft.with(|d| d.trim().is_empty()) && !files().is_empty(),
                        ))}
                    </div>
                </div>
            </div>
            <div class="typing">{typing_text}</div>
        </div>
    }
}

/// Permissions may have changed since the switches were set.
fn allowed_options(mut options: bridge::SendOptions, silent: bool, important: bool) -> bridge::SendOptions {
    options.silent &= silent;
    options.important &= important;
    options
}

/// Text a plugin offers for the field above it, as plain text with its line breaks: "Insert" puts
/// it after what the field has, "Hide" lets it go. Never sent by itself.
#[component]
fn OfferBar(
    offer: ops::Offer,
    offers: Memo<Vec<ops::Offer>>,
    still: RwSignal<bool>,
    insert: Callback<ops::Offer>,
) -> impl IntoView {
    if offer.answer.is_some() {
        return view! { <AnswerBar offer=offer offers=offers still=still insert=insert/> }.into_any();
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

/// What of an offer a press goes to: of an agent's answer that still comes, not its text.
type OfferShown = (String, u64, Option<u64>, Option<bridge::AnswerState>, Option<String>);

fn offer_shown(o: &ops::Offer) -> OfferShown {
    use bridge::AnswerState;
    let state = o.answer.as_ref().map(|a| a.state);
    let coming = matches!(state, Some(AnswerState::Going | AnswerState::Waiting));
    let turn = o.answer.as_ref().map(|a| a.turn);
    (
        o.plugin_id.clone(),
        o.install,
        turn,
        state,
        (!coming).then(|| o.text.clone()),
    )
}

/// An agent's answer for the field above it (`mostik_plugin_api::Effect::Ask` of a command), as it comes:
/// "×" stops it while it comes; once it came, "Insert" puts it after what the field has. Never sent by itself.
/// The card is of the answer's turn and follows it in `offers`: drawn once, not at each piece.
#[component]
fn AnswerBar(
    offer: ops::Offer,
    offers: Memo<Vec<ops::Offer>>,
    still: RwSignal<bool>,
    insert: Callback<ops::Offer>,
) -> impl IntoView {
    use bridge::AnswerState;
    let c = ctx();
    let Some(turn) = offer.answer.as_ref().map(|a| a.turn) else {
        return ().into_any();
    };
    let first = offer.clone();
    let live = Memo::new(move |_| {
        offers
            .with(|list| {
                list.iter()
                    .find(|o| o.answer.as_ref().is_some_and(|a| a.turn == turn))
                    .cloned()
            })
            .unwrap_or_else(|| first.clone())
    });
    let answer = move || {
        live.with(|o| o.answer.clone()).unwrap_or_else(|| ops::OfferAnswer {
            turn,
            agent: String::new(),
            state: AnswerState::Lost,
            why: None,
        })
    };
    let coming = Memo::new(move |_| matches!(answer().state, AnswerState::Going | AnswerState::Waiting));
    let head = move || tr().answer_head(&answer().agent, !coming.get());
    let can_insert = move || !coming.get() && live.with(|o| !o.text.trim().is_empty());
    // How long it is, as the bar shows only its start: what is inserted is all of it.
    let size =
        move || can_insert().then(|| live.with(|o| tr().offer_size(o.text.chars().count(), o.text.lines().count())));
    let stop = move |_| {
        spawn_local(async move {
            if let Err(e) = bridge::stop_answer(turn).await {
                leptos::logging::warn!("stop: {e}");
            }
        });
    };
    let hide = move |_| ops::drop_offer(c, &live.get_untracked());
    let text = move || live.with(|o| o.text.clone());
    let why = move || answer().why;
    let icon = c.plugins.with_untracked(|s| {
        s.plugins
            .iter()
            .find(|p| p.id == offer.plugin_id)
            .and_then(|p| Some((p.icon.clone()?, p.icon_plain)))
    });
    view! {
        <div class="plugin-offer agent-answer" class:coming=move || coming.get() aria-busy=move || coming.get().to_string()>
            <div class="plugin-offer-head">
                <span class="plugin-offer-from">{super::plugins::plugin_icon(icon.as_ref(), 16)}<span>{head}</span></span>
                <span class="spacer"></span>
                {move || size().map(|size| view! { <span class="plugin-offer-size">{size}</span> })}
                {move || can_insert().then(|| view! {
                    <button class="btn small" disabled=still on:mousedown=|e: ev::MouseEvent| e.prevent_default()
                        on:click=move |_| insert.run(live.get_untracked())>{tr().offer_insert}</button>
                })}
                // Each its own: a press on "Stop" as the answer ends does not hide it.
                {move || if coming.get() {
                    view! {
                        <button class="btn small" title=tr().answer_stop
                            on:mousedown=|e: ev::MouseEvent| e.prevent_default() on:click=stop>{tr().answer_stop}</button>
                    }.into_any()
                } else {
                    view! {
                        <button class="btn small" title=tr().offer_hide
                            on:mousedown=|e: ev::MouseEvent| e.prevent_default() on:click=hide>{tr().offer_hide}</button>
                    }.into_any()
                }}
            </div>
            <div class="plugin-offer-text">{text}</div>
            {move || why().map(|w| view! { <div class="plugin-chat-error">{w}</div> })}
        </div>
    }
    .into_any()
}

/// A large drop still attaches every file, with icons beyond the first dozen previews.
fn cards(files: Vec<bridge::PendingFile>) -> impl Iterator<Item = (bridge::PendingFile, bool)> {
    let mut left = 12;
    files.into_iter().map(move |file| {
        let thumb = left > 0 && file.image && file.size <= mostik_ipc::THUMB_MAX;
        if thumb {
            left -= 1;
        }
        (file, thumb)
    })
}

/// What an attached file looks like in its card: a picture shows itself, anything else (or a
/// picture that does not load) an icon.
#[component]
fn FileThumb(file: bridge::PendingFile, thumb: bool) -> impl IntoView {
    let broken = RwSignal::new(false);
    let url = bridge::local_file_url(&file, Some("thumb"));
    move || {
        if thumb && !broken.get() {
            view! { <img class="file-thumb small" src=url.clone() alt="" decoding="async" on:error=move |_| broken.set(true)/> }.into_any()
        } else {
            view! { <super::file_kind::FileIcon name=file.name.clone() small=true/> }.into_any()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn running_command_follows_its_draft_across_composer_rebuilds() {
        Owner::new().with(|| {
            let running = RwSignal::new(HashSet::new());
            let field = |id: &str, parent| {
                let key = DraftKey::field(ChatId(id.into()), parent);
                command_running(running, Memo::new(move |_| Some(key.clone())))
            };
            let first = field("a", None);
            let key = DraftKey::Chat(ChatId("a".into()));
            assert!(!first.get());
            running.set(HashSet::from([key]));
            assert!(first.get());
            assert!(!field("b", None).get());
            assert!(!field("a", Some(42)).get());
            let reopened = field("a", None);
            assert!(reopened.get());
            running.update(HashSet::clear);
            assert!(!reopened.get());
        });
    }

    #[test]
    fn send_options_are_consumed_at_submit() {
        let key = DraftKey::Chat(ChatId("chat".into()));
        let mut drafts = drafts::Drafts::new();
        let draft = drafts.entry(key.clone()).or_default();
        draft.options.important = true;
        draft.options.silent = true;
        let first = drafts::take_for_send(&mut drafts, &key);
        assert!(first.options.important && first.options.silent);
        assert!(drafts.is_empty());
        drafts.entry(key.clone()).or_default().options.important = true;
        let second = drafts::take_for_send(&mut drafts, &key);
        assert!(second.options.important && !second.options.silent);
        assert_eq!(
            allowed_options(first.options, false, false),
            bridge::SendOptions::default()
        );
    }

    #[test]
    fn preview_budget_counts_only_small_images_and_keeps_all_cards() {
        let file = bridge::PendingFile {
            path: "a.png".into(),
            source: None,
            name: "a.png".into(),
            size: 12,
            image: true,
            modified: None,
        };
        let mut files = vec![file; 15];
        files[0].image = false;
        files[1].size = mostik_ipc::THUMB_MAX + 1;
        let flags: Vec<_> = cards(files).map(|(_, thumb)| thumb).collect();
        assert_eq!(flags.len(), 15);
        assert!(!flags[0] && !flags[1] && !flags[14]);
        assert!(flags[2..14].iter().all(|t| *t));
    }
}
