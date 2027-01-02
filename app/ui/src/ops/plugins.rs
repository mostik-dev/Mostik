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
    /// The page hears the plugins' events: what a command answers comes as one.
    static LISTENING: Cell<bool> = const { Cell::new(false) };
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

/// The page hears the plugins' events from now on. A list that came before is asked for again: a
/// change of it may have gone unheard, and only now may commands run.
pub fn listening(c: Ctx) {
    LISTENING.set(true);
    // Nor does an answer still on its way count: it may be from before such a change.
    CHANGES.set(CHANGES.get() + 1);
    if c.phase.get_untracked() == crate::app::Phase::Ready {
        load_plugins(c);
    }
}

/// The plugins as the backend tells them: from now on the composer knows their commands, once what
/// they answer is heard ([`listening`]).
pub fn set_plugins(c: Ctx, state: bridge::PluginsState) {
    if !older(c, &state) {
        c.offers.update(|list| keep_current(list, &state));
        c.plugin_drafts
            .update_untracked(|d| d.keep_plugins(|id| state.plugins.iter().any(|p| p.id == id)));
        forget_picks(c, &state);
        c.plugins.set(state);
        if !c.live || LISTENING.get() {
            c.plugins_known.set(true);
        }
    }
}

/// The user's pick of a look or a backdrop goes with its plugin: one that comes under the same ID later is picked
/// anew. Nor is a record nobody approved (its `install` is 0) the plugin it was picked of.
fn forget_picks(c: Ctx, state: &bridge::PluginsState) {
    let installed = |id: &str| !state.whole || state.plugins.iter().any(|p| p.id == id && p.install != 0);
    let gone = |id: &Option<String>| id.as_ref().is_some_and(|id| !installed(id));
    if c.settings.with_untracked(|s| gone(&s.look) || gone(&s.backdrop)) {
        c.settings.update(|s| {
            s.look.take_if(|id| !installed(id));
            s.backdrop.take_if(|id| !installed(id));
        });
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
            if !older(c, &state) {
                CHANGES.set(CHANGES.get() + 1);
            }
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
/// field start with a `/word` gets a second `/`, so it never runs a plugin (perhaps another one,
/// with rights the offering plugin lacks, or one installed after it went in); one that starts with
/// more of them gets another where `word` is a command (`command`), or it would lose one as it goes.
/// Where `word` is no plugin's command the field goes as it shows.
pub fn with_offer(field: &str, offer: &str, command: impl Fn(&str) -> bool) -> String {
    let joined = crate::text_edit::append_text(field, offer);
    let guarded = match slash(&joined) {
        Slash::Text => false,
        Slash::Command(..) => true,
        // It runs nothing as it is, whatever is installed later.
        Slash::Escaped(_) => slash_word(&joined).is_some_and(command),
    };
    if matches!(slash(field), Slash::Text) && guarded {
        let at = field.len() + (joined.len() - field.len() - offer.len()) + (offer.len() - offer.trim_start().len());
        return format!("{}/{}", &joined[..at], &joined[at..]);
    }
    joined
}

/// The word after the `/` (or the `//`, `///` …) `text` starts with, when it is one a command may be
/// named by.
fn slash_word(text: &str) -> Option<&str> {
    match slash(text) {
        Slash::Command(name, _) => Some(name),
        Slash::Escaped(rest) => rest.trim_start_matches('/').split(char::is_whitespace).next(),
        Slash::Text => None,
    }
}

/// Whether `/name` may be a plugin's command: one of an installed plugin (on or off), or any word
/// while nobody knows which are (the plugins are not known yet, or their list did not read).
pub fn is_command(c: Ctx, name: &str) -> bool {
    !c.plugins_known.get_untracked()
        || c.plugins
            .with_untracked(|p| p.changed_outside || p.problem.is_some() || p.command_plugin(name).is_some())
}

/// Whether `text`, which starts with `//word` (or more slashes), stands for the text with one `/`
/// less: only when `/word` would be a plugin's command. Any other text goes as it is written, so
/// `//todo` stays `//todo` where no plugin has a `todo` command.
pub fn slash_escapes(c: Ctx, text: &str) -> bool {
    matches!(slash(text), Slash::Escaped(_)) && slash_word(text).is_some_and(|name| is_command(c, name))
}

/// `text` as a field holds it for it to go as it is, where the word after its `/` is a command
/// (`command`).
pub fn escaped(text: &str, command: impl Fn(&str) -> bool) -> String {
    match slash_word(text) {
        Some(name) if !command(name) => text.to_owned(),
        None => text.to_owned(),
        Some(_) => {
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

    /// A command runs only once its answer would be heard, though the list of plugins came before.
    #[test]
    fn commands_wait_until_the_plugins_are_heard() {
        let _ = crate::ops::test_ctx();
        let c = crate::app::new_ctx(true, 1280.0, 0.0);
        set_plugins(c, bridge::PluginsState::default());
        assert!(!c.plugins_known.get_untracked());
        listening(c);
        assert!(!c.plugins_known.get_untracked());
        set_plugins(c, bridge::PluginsState::default());
        assert!(c.plugins_known.get_untracked());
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

    /// What draws the messages and what is behind them goes with its plugin, whenever that was removed; not before the
    /// plugins are read, nor as it is turned off.
    #[test]
    fn a_pick_of_a_look_or_a_backdrop_goes_with_its_plugin() {
        let c = crate::ops::test_ctx();
        let list = |whole: bool, of: &[(&str, u64, bool)]| bridge::PluginsState {
            whole,
            plugins: of
                .iter()
                .map(|(id, install, enabled)| bridge::PluginInfo {
                    id: (*id).into(),
                    install: *install,
                    enabled: *enabled,
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        let picks = || c.settings.with_untracked(|s| (s.look.clone(), s.backdrop.clone()));
        let looks = Some("org.example.looks".to_owned());
        c.settings
            .update(|s| (s.look, s.backdrop) = (looks.clone(), looks.clone()));
        for state in [
            list(false, &[]),
            list(true, &[("org.example.looks", 1, true), ("org.example.echo", 2, true)]),
            list(true, &[("org.example.looks", 1, false)]),
            list(false, &[]),
        ] {
            set_plugins(c, state);
            assert_eq!(picks(), (looks.clone(), looks.clone()));
        }
        // Removed, or put there by nobody's approval.
        let other = Some("org.example.echo".to_owned());
        for install in [None, Some(0)] {
            c.settings
                .update(|s| (s.look, s.backdrop) = (looks.clone(), other.clone()));
            let mut left = vec![("org.example.echo", 2, false)];
            left.extend(install.map(|n| ("org.example.looks", n, true)));
            set_plugins(c, list(true, &left));
            assert_eq!(picks(), (None, other.clone()));
        }
    }

    #[test]
    fn an_offer_never_becomes_a_command() {
        assert_eq!(with_offer("", "/probe", |_| true), "//probe");
        assert_eq!(with_offer("  ", " /probe x", |_| true), "   //probe x");
        assert_eq!(with_offer("hi", "/probe", |_| true), "hi /probe");
        assert_eq!(with_offer("", "plain", |_| true), "plain");
        // The user's own command stays theirs.
        assert_eq!(with_offer("/echo", "text", |_| true), "/echo text");
        assert_eq!(slash(&with_offer("", "/probe", |_| true)), Slash::Escaped("/probe"));
        // Nor does one lose a slash it shows.
        assert_eq!(slash(&with_offer("", "//probe", |_| true)), Slash::Escaped("//probe"));
        // `//todo` with no such command goes as it is written; `/todo` is guarded all the same.
        assert_eq!(with_offer("", "//todo", |_| false), "//todo");
        assert_eq!(with_offer("", "/todo", |_| false), "//todo");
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
            match slash(&escaped(text, |_| true)) {
                Slash::Escaped(rest) => assert_eq!(rest, text.trim_start()),
                Slash::Text => assert_eq!(escaped(text, |_| true), text),
                Slash::Command(..) => panic!("{text}"),
            }
            // Where the word is no plugin's command, the text is left as it is.
            assert_eq!(escaped(text, |_| false), text);
        }
        assert_eq!(escaped("/todo x", |n| n == "echo"), "/todo x");
        assert_eq!(escaped("/echo x", |n| n == "echo"), "//echo x");
        assert_eq!(escaped("//echo x", |n| n == "echo"), "///echo x");
    }
}
