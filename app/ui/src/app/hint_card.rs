//! "The agent may need more chats": a card in the corner when the words an agent searched for are in chats its
//! plugin may not read. It is for the user alone: the agent learns nothing of it.

use leptos::prelude::*;
use mostik_core::ChatId;

use crate::bridge::{self, AccessHint};
use crate::i18n::tr;
use crate::ops;

use super::avatar::place_title;
use super::org::in_current_org;
use super::state::{Ctx, Phase, ctx};

/// How many chats the card names; the rest are counted.
const NAMED: usize = 2;

/// The hint to show, when nothing else of agents asks for the user's word and Preferences are closed.
fn first(c: Ctx) -> Option<AccessHint> {
    if c.phase.get() != Phase::Ready || c.prefs.get() {
        return None;
    }
    c.plugins.with(|s| {
        let free = s.outgoing.is_empty() && s.asks.is_empty() && s.agent_ask.is_none();
        s.hints.iter().find(|h| free && named(c, h).is_some()).cloned()
    })
}

/// The chats of a hint the page knows, of the organization shown: which they are, and in words.
fn named(c: Ctx, hint: &AccessHint) -> Option<(Vec<ChatId>, String)> {
    c.snap.with(|s| {
        let mut chats: Vec<_> = hint
            .chats
            .iter()
            .filter_map(|h| Some((h.found, s.chat(&h.chat_id)?)))
            .filter(|(_, ch)| in_current_org(c, ch))
            .collect();
        chats.sort_by_key(|(found, _)| std::cmp::Reverse(*found));
        let titles = chats.iter().take(NAMED);
        let titles: Vec<String> = titles
            .map(|(_, ch)| bridge::cleaned(&place_title(s, ch), false, 60))
            .collect();
        let ids = chats.iter().map(|(_, ch)| ch.id.clone()).collect();
        (!titles.is_empty()).then(|| (ids, tr().hint_chats(&titles, chats.len() - titles.len())))
    })
}

#[component]
pub(super) fn HintCard() -> impl IntoView {
    let c = ctx();
    let hint = Memo::new(move |_| first(c));
    let card = move || {
        let hint = hint.get()?;
        let (ids, chats) = named(c, &hint)?;
        let (to_dismiss, to_pick) = (hint.plugin_id.clone(), hint.plugin_id.clone());
        let dismiss = move |_| {
            let (id, ids) = (to_dismiss.clone(), ids.clone());
            leptos::task::spawn_local(async move {
                match bridge::dismiss_hint(id, hint.number, ids).await {
                    Ok(state) => ops::set_plugins(c, state),
                    Err(e) => c.notice.set(Some(e)),
                }
            });
        };
        let pick = move |_| {
            c.hinted.set(Some(to_pick.clone()));
            // Not under the image viewer.
            c.lightbox.set(None);
            c.prefs.set(true);
        };
        Some(view! {
            <div class="hint-card" role="status">
                <b>{tr().hint_title}</b>
                <p>{tr().hint_text(&hint.client, &hint.queries, &chats)}</p>
                <p class="hint-note">{tr().hint_note}</p>
                <div class="hint-actions">
                    <button class="btn small" on:click=dismiss>{tr().hint_later}</button>
                    <button class="btn primary small" on:click=pick>{tr().hint_pick}</button>
                </div>
            </div>
        })
    };
    view! { <div class="hint-cards">{card}</div> }
}
