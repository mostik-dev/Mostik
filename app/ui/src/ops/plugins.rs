//! Plugins: their list from the backend, the texts they offer for the message fields, their
//! notices, and calling them. What a plugin may do is the backend's to decide and the user's to
//! approve in its windows: the page only asks and shows what comes back.

use std::cell::Cell;

use leptos::prelude::*;
use leptos::task::spawn_local;
use mostik_core::*;

use crate::app::Ctx;
use crate::bridge::{self, PluginEvent};
pub use crate::bridge::{Slash, slash};
use crate::i18n::tr;

/// Text a plugin offers for the message field of a chat or thread, shown above that field until
/// the user inserts or hides it, or the plugin is turned off, removed or approved anew. Kept in
/// memory only, never sent by itself.
#[derive(Clone, Debug, PartialEq)]
pub struct Offer {
    /// The plugin's name, as the offer is signed.
    pub plugin: String,
    /// Which plugin, under which approval of the user, it came from.
    pub plugin_id: String,
    pub install: u64,
    pub chat: ChatId,
    /// The parent of the thread whose field it is for; `None` for the chat's own field.
    pub thread: Option<Timestamp>,
    pub text: String,
    /// Of an agent's answer: the turn, the agent, what became of it so far, and why it failed.
    pub answer: Option<OfferAnswer>,
}

/// An agent's answer above a field, as it comes (`PluginEvent::Answer`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OfferAnswer {
    pub turn: u64,
    pub agent: String,
    pub state: bridge::AnswerState,
    pub why: Option<String>,
}

/// A piece of an agent's answer in a plugin's chat (`PluginEvent::Stream`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Piece {
    pub plugin_id: String,
    pub conversation: String,
    pub n: u64,
    pub from: u32,
    pub text: String,
}

thread_local! {
    /// How many changes of the plugins came as events: a list asked for before one of them is
    /// older than it.
    static CHANGES: Cell<u64> = const { Cell::new(0) };
    /// The answers for fields that ended or were dismissed: a late piece of one brings no card back.
    static ENDED: std::cell::RefCell<std::collections::BTreeSet<u64>> = const {
        std::cell::RefCell::new(std::collections::BTreeSet::new())
    };
}

/// Asks the backend for the plugins; an event that comes meanwhile is newer than the answer.
pub fn load_plugins(c: Ctx) {
    let heard = CHANGES.with(Cell::get);
    spawn_local(async move {
        match bridge::plugins().await {
            Ok(state) if CHANGES.with(Cell::get) == heard => set_plugins(c, state),
            Ok(_) => {}
            Err(e) => leptos::logging::warn!("plugins: {e}"),
        }
    });
}

/// The plugins as the backend tells them: from now on the composer knows their commands.
pub fn set_plugins(c: Ctx, state: bridge::PluginsState) {
    if !older(c, &state) {
        c.offers.update(|list| keep_current(list, &state));
        c.plugins.set(state);
        c.plugins_known.set(true);
    }
}

/// Whether `state` was taken before the one the page has: answers and events come as they come.
fn older(c: Ctx, state: &bridge::PluginsState) -> bool {
    c.plugins.with_untracked(|s| state.revision < s.revision)
}

/// News of the plugins: a new list, an offered text, a notice shown with the plugin's name.
pub fn plugin_event(c: Ctx, ev: PluginEvent) {
    match ev {
        PluginEvent::Changed { state } => {
            CHANGES.with(|n| n.set(n.get() + 1));
            set_plugins(c, *state);
        }
        // What a plugin turned off, removed or approved anew sent before the page heard of it is
        // not shown, nor what comes when no session is (a run that ended with a sign-out).
        PluginEvent::Draft {
            ref plugin_id, install, ..
        }
        | PluginEvent::Notice {
            ref plugin_id, install, ..
        }
        | PluginEvent::Answer {
            ref plugin_id, install, ..
        } if !c.plugins.with_untracked(|s| current(s, plugin_id, install))
            || c.phase.get_untracked() != crate::app::Phase::Ready => {}
        PluginEvent::Draft {
            plugin_id,
            install,
            plugin,
            chat_id,
            thread,
            text,
        } => c.offers.update(|list| {
            offer(
                list,
                Offer {
                    plugin,
                    plugin_id,
                    install,
                    chat: chat_id,
                    thread,
                    text,
                    answer: None,
                },
            )
        }),
        PluginEvent::Answer {
            plugin_id,
            install,
            plugin,
            agent,
            chat_id,
            thread,
            turn,
            text,
            state,
            why,
        } => {
            let coming = matches!(state, bridge::AnswerState::Going | bridge::AnswerState::Waiting);
            // Events come as they were sent: a piece sent before the end may come after it.
            if ENDED.with(|e| e.borrow().contains(&turn)) {
                return;
            }
            if !coming {
                ENDED.with(|e| e.borrow_mut().insert(turn));
            }
            let new = Offer {
                plugin,
                plugin_id,
                install,
                chat: chat_id,
                thread,
                text,
                answer: Some(OfferAnswer {
                    turn,
                    agent,
                    state,
                    why,
                }),
            };
            c.offers.update(|list| {
                // The same answer in its place.
                match list
                    .iter_mut()
                    .find(|o| o.answer.as_ref().is_some_and(|a| a.turn == turn))
                {
                    Some(o) => *o = new,
                    None if coming => offer(list, new),
                    None => {}
                }
            });
        }
        // Only for the chat that is open: another one is read again when it opens.
        PluginEvent::Stream {
            plugin_id,
            conversation,
            n,
            from,
            text,
        } => {
            if c.plugin_chat.get_untracked().as_deref() == Some(plugin_id.as_str()) {
                let piece = Piece {
                    plugin_id,
                    conversation,
                    n,
                    from,
                    text,
                };
                c.plugin_stream.update(|q| q.push(piece));
            }
        }
        PluginEvent::Notice { plugin, text, .. } => c.notice.set(Some(tr().plugin_notice(&plugin, &text))),
        // Only the chat open is read again: of another plugin's, nothing is shown.
        PluginEvent::Chat { plugin_id } => {
            if c.plugin_chat.get_untracked().as_deref() == Some(plugin_id.as_str()) {
                c.plugin_chat_news.update(|n| *n += 1);
            }
        }
        PluginEvent::OpenChat { plugin_id } => crate::app::open_plugin_chat(c, plugin_id),
        PluginEvent::Sent { .. } if c.phase.get_untracked() != crate::app::Phase::Ready => {}
        PluginEvent::Sent { plugin, client, title } => {
            c.notice.set(Some(tr().agent_wrote(&client, &plugin, &title)));
        }
    }
}

/// Adds `new` to the offers: it takes the place of the same plugin's older one for the same field; another
/// plugin's stays, and where it is: a new one shows above them.
fn offer(list: &mut Vec<Offer>, new: Offer) {
    let same = |o: &&mut Offer| (&o.chat, o.thread, &o.plugin_id) == (&new.chat, new.thread, &new.plugin_id);
    match list.iter_mut().find(same) {
        Some(o) => *o = new,
        None => list.insert(0, new),
    }
}

/// Whether plugin `id` is on under approval `install`.
fn current(state: &bridge::PluginsState, id: &str, install: u64) -> bool {
    !state.safe_mode
        && state
            .plugins
            .iter()
            .any(|p| p.id == id && p.install == install && p.enabled)
}

/// Keeps only the offers of plugins that are still on under the approval they came under.
fn keep_current(list: &mut Vec<Offer>, state: &bridge::PluginsState) {
    list.retain(|o| current(state, &o.plugin_id, o.install));
}

/// The user takes the message an agent wrote into the field of its chat or thread, to change it and send
/// it themselves: what they send is theirs, so without the words put before an agent's.
pub fn take_outgoing(c: Ctx, m: bridge::Outgoing) {
    // The field is under them.
    c.prefs.set(false);
    crate::ops::open_chat(c, m.chat_id.clone());
    if let Some(parent) = m.thread {
        crate::ops::open_thread(c, parent);
    }
    let new = Offer {
        plugin: m.plugin,
        plugin_id: m.plugin_id,
        install: m.install,
        chat: m.chat_id,
        thread: m.thread,
        text: m.body,
        answer: None,
    };
    c.offers.update(|list| offer(list, new));
}

/// Takes away `offer`: of an answer, for good.
pub fn drop_offer(c: Ctx, offer: &Offer) {
    if let Some(a) = &offer.answer {
        ENDED.with(|e| e.borrow_mut().insert(a.turn));
    }
    c.offers.update(|list| list.retain(|o| o != offer));
}

/// What the field holds after `offer` goes in after its `field`: an offer that would make the
/// field start with a `/command` gets a second `/`, so it goes as the text it shows instead of
/// running a plugin (perhaps another one, with rights the offering plugin lacks); one that starts with
/// more of them gets another, for the one taken off.
pub fn with_offer(field: &str, offer: &str) -> String {
    let joined = crate::text_edit::append_text(field, offer);
    if matches!(slash(field), Slash::Text) && !matches!(slash(&joined), Slash::Text) {
        let at = field.len() + (joined.len() - field.len() - offer.len()) + (offer.len() - offer.trim_start().len());
        return format!("{}/{}", &joined[..at], &joined[at..]);
    }
    joined
}

/// Whether a `/word` may be a plugin's command, and so `//word` stands for a text that starts with `/`: where
/// there are no plugins every text goes as it is written.
pub fn slash_escapes(c: Ctx) -> bool {
    !c.plugins_known.get_untracked()
        || c.plugins
            .with_untracked(|p| !p.plugins.is_empty() || p.changed_outside || p.problem.is_some())
}

/// `text` as a field holds it for it to go as it is.
pub fn escaped(text: &str) -> String {
    match slash(text) {
        Slash::Text => text.to_owned(),
        Slash::Command(..) | Slash::Escaped(_) => {
            let at = text.len() - text.trim_start().len();
            format!("{}/{}", &text[..at], &text[at..])
        }
    }
}

/// Runs `action` of plugin `id` on `msg`, picked in its menu (in the thread pane of `thread`);
/// a failure shows as an error.
pub fn run_action(c: Ctx, id: String, action: String, thread: Option<Timestamp>, msg: Message) {
    spawn_local(async move {
        if let Err(e) = bridge::run_plugin_action(&id, &action, thread, &msg).await {
            super::failed(c, tr().err_plugin_action, e);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(chat: &str, thread: Option<Timestamp>, text: &str) -> Offer {
        Offer {
            plugin: "Echo".into(),
            plugin_id: "org.example.echo".into(),
            install: 1,
            chat: ChatId(chat.into()),
            thread,
            text: text.into(),
            answer: None,
        }
    }

    #[test]
    fn a_newer_offer_replaces_the_older_for_the_same_field() {
        let mut list = vec![];
        offer(&mut list, at("dev", None, "one"));
        offer(&mut list, at("dev", Some(7), "in the thread"));
        offer(&mut list, at("general", None, "elsewhere"));
        offer(&mut list, at("dev", None, "two"));
        // Another plugin's offer for the same field does not take the place of this one's.
        offer(
            &mut list,
            Offer {
                plugin_id: "org.example.other".into(),
                ..at("dev", None, "other")
            },
        );
        let texts: Vec<&str> = list.iter().map(|o| o.text.as_str()).collect();
        // The newer is where the older was, and a new one above the others: nothing moves under the pointer.
        assert_eq!(texts, ["other", "elsewhere", "in the thread", "two"]);
    }

    #[test]
    fn offers_go_with_their_plugin() {
        let info = |install: u64, enabled: bool| bridge::PluginInfo {
            id: "org.example.echo".into(),
            install,
            enabled,
            ..Default::default()
        };
        let state = |plugins| bridge::PluginsState {
            plugins,
            ..Default::default()
        };
        let mut list = vec![at("dev", None, "one")];
        keep_current(&mut list, &state(vec![info(1, true)]));
        assert_eq!(list.len(), 1);
        // Turned off, approved anew, removed: the offer goes.
        for s in [state(vec![info(1, false)]), state(vec![info(2, true)]), state(vec![])] {
            let mut list = vec![at("dev", None, "one")];
            keep_current(&mut list, &s);
            assert!(list.is_empty());
        }
    }

    #[test]
    fn an_offer_never_becomes_a_command() {
        assert_eq!(with_offer("", "/probe"), "//probe");
        assert_eq!(with_offer("  ", " /probe x"), "   //probe x");
        assert_eq!(with_offer("hi", "/probe"), "hi /probe");
        assert_eq!(with_offer("", "plain"), "plain");
        // The user's own command stays theirs.
        assert_eq!(with_offer("/echo", "text"), "/echo text");
        assert_eq!(slash(&with_offer("", "/probe")), Slash::Escaped("/probe"));
        // Nor does one lose a slash it shows.
        assert_eq!(slash(&with_offer("", "//probe")), Slash::Escaped("//probe"));
    }

    #[test]
    fn an_escaped_text_goes_as_it_is() {
        for text in [
            "/echo hi",
            "  /echo",
            "//todo fix",
            "/etc/hosts",
            "// a comment",
            "plain",
            "",
            " ",
        ] {
            match slash(&escaped(text)) {
                Slash::Escaped(rest) => assert_eq!(rest, text.trim_start()),
                Slash::Text => assert_eq!(escaped(text), text),
                Slash::Command(..) => panic!("{text}"),
            }
        }
    }
}
