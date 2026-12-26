//! A message an AI agent wrote in the user's name, for them to send or not: all of it as it would go, and
//! where. Nothing goes by a key or a click that was on its way to something else: the buttons come alive
//! a moment after the message shows, and Enter does nothing.

use leptos::leptos_dom::helpers::TimeoutHandle;
use leptos::{ev, prelude::*};
use mostik_core::Snapshot;

use crate::bridge::{self, Outgoing, OutgoingAnswer};
use crate::i18n::tr;
use crate::modal::{Modal, STILL};
use crate::{ops, time};

use super::avatar::{Mark, display_title, kind_icon};
use super::scoped_window_listener;
use super::state::{Ctx, Phase, ctx};

/// How much of the message a thread is under shows.
const PARENT_SHOWN: usize = 160;

/// Whether the buttons of a dialog of an agent do something: not at once after it shows, after what `covered`
/// it goes (a call that rings is over any), or after the window comes back to the front (from a window of the
/// system, whose button may have been where the dialog's is). A click or a key was on its way to something
/// else then.
pub(super) fn settled(covered: impl Fn() -> bool + Send + Sync + 'static) -> RwSignal<bool> {
    let c = ctx();
    let ready = RwSignal::new(false);
    // Under a video full screen too, and till the views are back (see `screen_hold`).
    let covered = Memo::new(move |_| covered() || c.ring.with(Option::is_some) || c.screen_held.get());
    let timer = StoredValue::new(None::<TimeoutHandle>);
    let stop = move || {
        if let Some(Some(timer)) = timer.try_update_value(Option::take) {
            timer.clear();
        }
        ready.try_set(false);
    };
    let wait = move || {
        stop();
        if covered.try_get_untracked() != Some(false) {
            return;
        }
        let started = set_timeout_with_handle(
            move || {
                ready.try_set(true);
            },
            STILL,
        );
        timer.try_set_value(started.ok());
    };
    Effect::new(move |_| {
        covered.track();
        wait();
    });
    scoped_window_listener(ev::focus, move |_| wait());
    on_cleanup(stop);
    ready
}

/// The user gives `answer` to `message`, as it goes to the agent. One they send is sent from here: to a feed or
/// thread on screen it goes as from the field, to the bottom. Taken into the field, or dropped, it moves nothing.
fn answering(c: Ctx, message: &Outgoing, answer: OutgoingAnswer) {
    if answer == OutgoingAnswer::Send {
        ops::sent_aside(c, &message.chat_id, message.thread);
    }
}

/// The message that waits first, when one does.
pub(super) fn first(c: Ctx) -> Option<Outgoing> {
    if c.phase.get() != Phase::Ready {
        return None;
    }
    c.plugins.with(|s| s.outgoing.first().cloned())
}

#[component]
pub(super) fn OutgoingDialog(message: Outgoing) -> impl IntoView {
    let c = ctx();
    let ready = settled(|| false);
    let busy = RwSignal::new(false);
    let answer = {
        let message = message.clone();
        move |answer: OutgoingAnswer| {
            if busy.get_untracked() || !ready.get_untracked() {
                return;
            }
            busy.set(true);
            let message = message.clone();
            answering(c, &message, answer);
            leptos::task::spawn_local(async move {
                match bridge::answer_outgoing(message.number, answer).await {
                    Ok(state) => {
                        ops::set_plugins(c, state);
                        if answer == OutgoingAnswer::Take {
                            ops::take_outgoing(c, message);
                        }
                    }
                    Err(e) => c.notice.set(Some(ops::in_own_words(&e))),
                }
                busy.try_set(false);
            });
        }
    };
    let (send, take, drop) = (answer.clone(), answer.clone(), answer);
    // What tells chats of one name apart: the kind, and the organization where there are several.
    let (mark, place, org) = c.snap.with_untracked(|s| {
        let Some(ch) = s.chat(&message.chat_id) else {
            return (None, message.title.clone(), None);
        };
        let mark = Mark {
            kind: ch.kind.clone(),
            emoji: None,
        };
        let of = |id: &u64| s.organizations.iter().find(|o| o.id == *id).map(|o| o.name.clone());
        let org = ch
            .organizations
            .first()
            .filter(|_| s.organizations.len() > 1)
            .and_then(of);
        (Some(mark), display_title(s, ch), org)
    });
    let parent = message.thread.map(|at| {
        let text = c.snap.with_untracked(|s| parent_of(s, &message));
        text.unwrap_or_else(|| tr().outgoing_unseen(&time::relative(at)))
    });
    let rest = move || c.plugins.with(|s| s.outgoing.len().saturating_sub(1));
    let off = move || busy.get() || !ready.get();
    // All of it was in sight: what is below the first screen of it is not sent unseen.
    let seen = RwSignal::new(false);
    let text = NodeRef::<leptos::html::Div>::new();
    let look = move || {
        // Nor under a video full screen, whose window is larger than the one the dialog is seen in,
        // till the views are back to their size.
        if c.screen_held.get_untracked() || document().fullscreen_element().is_some() {
            return;
        }
        // The frame may come after the dialog is gone.
        if let Some(el) = text.try_get_untracked().flatten() {
            let end = el.scroll_top() + el.client_height() >= el.scroll_height() - 4;
            if end {
                seen.set(true);
            }
        }
    };
    Effect::new(move |_| {
        if text.get().is_some() {
            request_animation_frame(look);
        }
    });
    // In a larger window all of it may be in sight.
    scoped_window_listener(ev::resize, move |_| look());
    // And once they are.
    Effect::new(move |_| {
        if !c.screen_held.get() {
            request_animation_frame(look);
        }
    });
    view! {
        <Modal class="outgoing-modal message-preview-modal" backdrop_class="ring-backdrop" holds=true alert=tr().outgoing_title>
            <header><h2>{tr().outgoing_title}</h2></header>
            <p class="outgoing-from">{tr().outgoing_from(&message.client, &message.plugin)}</p>
            <div class="outgoing-place">
                {mark.map(|m| kind_icon(&m, 15))}
                <span>{bridge::cleaned(&place, false, 80)}</span>
                {org.map(|name| view! { <small>{bridge::cleaned(&name, false, 60)}</small> })}
            </div>
            {parent.map(|text| view! {
                <div class="outgoing-thread message-preview" tabindex="0">
                    {tr().outgoing_thread}<blockquote class="quote">{text}</blockquote>
                </div>
            })}
            <div class="outgoing-text" node_ref=text tabindex="0" role="group" aria-label=tr().outgoing_text on:scroll=move |_| look()>
                {message.text.clone()}
            </div>
            {move || (!seen.get()).then(|| view! { <p class="muted">{tr().outgoing_scroll}</p> })}
            <p class="muted">{tr().outgoing_hint}</p>
            {move || (rest() > 0).then(|| view! { <p class="muted">{tr().outgoing_more(rest())}</p> })}
            <div class="modal-actions" on:keydown=|e: ev::KeyboardEvent| if e.key() == "Enter" { e.prevent_default() }>
                <button class="btn" disabled=off on:click=move |_| drop(OutgoingAnswer::Drop)>{tr().outgoing_drop}</button>
                <button class="btn" disabled=off on:click=move |_| take(OutgoingAnswer::Take)>{tr().outgoing_take}</button>
                <button class="btn primary" disabled=move || off() || !seen.get() on:click=move |_| send(OutgoingAnswer::Send)>{tr().outgoing_send}</button>
            </div>
        </Modal>
    }
}

/// The start of the message the thread is under, when the page has it.
fn parent_of(s: &Snapshot, m: &Outgoing) -> Option<String> {
    let parent = s
        .messages
        .iter()
        .find(|p| p.chat_id == m.chat_id && Some(p.ts) == m.thread && p.thread_parent.is_none())?;
    let text = bridge::cleaned(&parent.text, false, PARENT_SHOWN);
    (!text.trim().is_empty()).then_some(text)
}

#[cfg(test)]
mod tests {
    use mostik_core::ChatId;

    use super::*;

    /// "Send" in an agent's dialog sends from here: the thread on screen it goes to is one more, again for
    /// the next one; "Take" and "Drop" send nothing and move nothing.
    #[test]
    fn only_a_message_sent_from_an_agents_dialog_takes_its_thread_down() {
        let c = crate::ops::test_ctx();
        let a = ChatId("a".into());
        c.current.set(a.clone());
        c.panes.set(vec![crate::app::Pane::Thread(5)]);
        let message = Outgoing {
            number: 1,
            plugin_id: "p".into(),
            plugin: "P".into(),
            install: 1,
            client: "agent".into(),
            chat_id: a.clone(),
            title: "a".into(),
            thread: Some(5),
            text: "AI: hi".into(),
            body: "hi".into(),
        };
        answering(c, &message, OutgoingAnswer::Take);
        answering(c, &message, OutgoingAnswer::Drop);
        assert_eq!(c.sent_aside.get_untracked(), None);
        let pane = |c: Ctx| {
            let aside = c.sent_aside.get_untracked();
            (
                Some((a.clone(), 5)),
                ops::on_their_way(&[], aside.as_ref(), &a, Some(5)),
            )
        };
        let before = pane(c);
        answering(c, &message, OutgoingAnswer::Send);
        let once = pane(c);
        assert!(super::super::just_sent(&before, &once));
        answering(c, &message, OutgoingAnswer::Send);
        assert!(super::super::just_sent(&once, &pane(c)));
    }
}
