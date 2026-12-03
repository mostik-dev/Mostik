//! An agent connects to a plugin: the user lets it in, or does not. What matters is in sight, the lists behind
//! it unfold.

use leptos::{ev, prelude::*};

use crate::bridge::{self, AgentAsk};
use crate::i18n::tr;
use crate::icons::{I, Icon};
use crate::modal::Modal;

use super::outgoing::settled;
use super::plugins::act;
use super::state::{Ctx, Phase, ctx};

/// The number of the agent that waits, when one does.
pub(super) fn number(c: Ctx) -> Option<u64> {
    if c.phase.get() != Phase::Ready {
        return None;
    }
    c.plugins.with(|s| s.agent_ask.as_ref().map(|a| a.number))
}

/// A part of the dialog: a line that unfolds to what it is about.
#[component]
fn Fold(#[prop(into)] line: Signal<String>, #[prop(into)] warn: Signal<bool>, children: Children) -> impl IntoView {
    view! {
        <details class="let-in-part" class:warn=move || warn.get()>
            <summary>
                <span class="access-chevron"><Icon icon=I::ChevronRight size=14/></span>
                <span class="let-in-line">{move || line.get()}</span>
            </summary>
            <div class="let-in-inside">{children()}</div>
        </details>
    }
}

/// The titles of chats, each with whether it is marked.
fn titles(list: Signal<Vec<(String, bool)>>) -> impl IntoView {
    let line = |(title, unasked): (String, bool)| {
        view! {
            <li>
                {bridge::cleaned(&title, false, 80)}
                {unasked.then(|| view! { <small>{tr().access_send.to_lowercase()}</small> })}
            </li>
        }
    };
    view! { <ul class="let-in-chats">{move || list.get().into_iter().map(line).collect_view()}</ul> }
}

#[component]
pub(super) fn AgentDialog(number: u64) -> impl IntoView {
    let c = ctx();
    let (busy, error) = (RwSignal::new(false), RwSignal::new(None::<String>));
    let ready = settled(move || c.plugins.with(|s| !s.outgoing.is_empty()));
    // What it would get changes under the dialog as the user gives and takes away.
    let ask = Memo::new(move |_| {
        let now = c.plugins.with(|s| s.agent_ask.clone());
        now.filter(|a| a.number == number)
    });
    let of = move |f: fn(&AgentAsk) -> String| ask.with(|a| a.as_ref().map(f).unwrap_or_default());
    let reads = Memo::new(move |_| ask.with(|a| a.as_ref().and_then(|a| a.reads.clone())));
    let writes = Memo::new(move |_| ask.with(|a| a.as_ref().and_then(|a| a.writes.clone())));
    let unasked = move || writes.with(|w| w.iter().flatten().filter(|w| w.unasked).count());
    let answer = move |allow: bool| {
        move |_| {
            if !ready.get_untracked() {
                return;
            }
            act(
                c,
                busy,
                error,
                async move { bridge::answer_agent(number, allow).await },
                |_| {},
            );
        }
    };
    let off = move || busy.get() || !ready.get();
    let programs = Memo::new(move |_| ask.with(|a| a.as_ref().map(|a| a.programs.clone()).unwrap_or_default()));
    let program = move || {
        programs.with(|p| match p.split_first() {
            None => view! { <span class="muted">{tr().let_in_unknown}</span> }.into_any(),
            Some((first, rest)) => {
                let by = rest
                    .iter()
                    .map(|p| view! { <div class="let-in-by">{tr().started_by(p)}</div> });
                view! { {first.clone()}{by.collect_view()} }.into_any()
            }
        })
    };
    let reading =
        Signal::derive(move || reads.with(|r| r.iter().flatten().map(|t| (t.clone(), false)).collect::<Vec<_>>()));
    let writing = Signal::derive(move || {
        writes.with(|w| {
            w.iter()
                .flatten()
                .map(|w| (w.title.clone(), w.unasked))
                .collect::<Vec<_>>()
        })
    });
    view! {
        <Modal class="outgoing-modal let-in" backdrop_class="ring-backdrop" holds=true alert=tr().let_in_title>
            <header><h2>{tr().let_in_title}</h2></header>
            <dl class="let-in-who">
                <dt>{tr().let_in_agent}</dt>
                <dd><b>{move || of(|a| a.client.clone())}</b></dd>
                <dt>{tr().let_in_plugin}</dt>
                <dd>{move || of(|a| a.plugin.clone())}</dd>
                <dt>{tr().let_in_program}</dt>
                <dd class="let-in-program">{program}</dd>
            </dl>
            <p class="let-in-unchecked muted">{tr().let_in_unchecked}</p>
            {move || ask.with(|a| a.as_ref().is_some_and(|a| a.namesake)).then(|| view! {
                <p class="access-warn">{tr().let_in_namesake}</p>
            })}
            <div class="let-in-parts">
                <Show when=move || reads.with(Option::is_some)>
                    <Fold line=Signal::derive(move || tr().let_in_reads(reading.with(Vec::len))) warn=false>
                        {titles(reading)}
                        <p>{tr().let_in_model}</p>
                    </Fold>
                </Show>
                <Show when=move || writes.with(Option::is_some)>
                    <Fold line=Signal::derive(move || tr().let_in_writes(writing.with(Vec::len), unasked()))
                        warn=Signal::derive(move || unasked() > 0)>
                        {titles(writing)}
                        <p>{tr().let_in_sends}</p>
                    </Fold>
                </Show>
            </div>
            <p class="muted">{tr().let_in_hint}" "{move || tr().let_in_until(ask.with(|a| a.as_ref().map_or(0, |a| a.hours)))}</p>
            {move || error.get().map(|e| view! { <p class="access-warn">{e}</p> })}
            <div class="modal-actions" on:keydown=|e: ev::KeyboardEvent| if e.key() == "Enter" { e.prevent_default() }>
                <button class="btn" disabled=off on:click=answer(false)>{tr().let_in_refuse}</button>
                <button class="btn primary" disabled=off on:click=answer(true)>{tr().let_in_allow}</button>
            </div>
        </Modal>
    }
}
