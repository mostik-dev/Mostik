//! Plugins: their list from the backend, the texts they offer for the message fields, their
//! notices, and calling them. What a plugin may do is the backend's to decide and the user's to
//! approve in its windows: the page only asks and shows what comes back.

use std::cell::Cell;

use leptos::prelude::*;
use leptos::task::spawn_local;
use mostik_core::*;

use crate::app::Ctx;
use crate::bridge::{self, PluginEvent};
use crate::i18n::tr;

/// Text a plugin offers for the message field of a chat or thread, shown above that field until
/// the user inserts or hides it. Kept in memory only, never sent by itself.
#[derive(Clone, Debug, PartialEq)]
pub struct Offer {
    /// The plugin's name, as the offer is signed.
    pub plugin: String,
    pub chat: ChatId,
    /// The parent of the thread whose field it is for; `None` for the chat's own field.
    pub thread: Option<Timestamp>,
    pub text: String,
}

thread_local! {
    /// How many changes of the plugins came as events: a list asked for before one of them is
    /// older than it.
    static CHANGES: Cell<u64> = const { Cell::new(0) };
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
    c.plugins.set(state);
    c.plugins_known.set(true);
}

/// News of the plugins: a new list, an offered text, a notice shown with the plugin's name.
pub fn plugin_event(c: Ctx, ev: PluginEvent) {
    match ev {
        PluginEvent::Changed { state } => {
            CHANGES.with(|n| n.set(n.get() + 1));
            set_plugins(c, state);
        }
        PluginEvent::Draft {
            plugin,
            chat_id,
            thread,
            text,
            ..
        } => c.offers.update(|list| {
            offer(
                list,
                Offer {
                    plugin,
                    chat: chat_id,
                    thread,
                    text,
                },
            )
        }),
        PluginEvent::Notice { plugin, text } => c.notice.set(Some(tr().plugin_notice(&plugin, &text))),
    }
}

/// Adds `new` to the offers: it takes the place of an older one for the same field.
fn offer(list: &mut Vec<Offer>, new: Offer) {
    list.retain(|o| (&o.chat, o.thread) != (&new.chat, new.thread));
    list.push(new);
}

/// Takes away the offer for the field of `chat` (of its thread of `thread`).
pub fn drop_offer(c: Ctx, chat: &ChatId, thread: Option<Timestamp>) {
    c.offers
        .update(|list| list.retain(|o| (&o.chat, o.thread) != (chat, thread)));
}

/// What a message that starts with `/` is.
#[derive(Debug, PartialEq, Eq)]
pub enum Slash<'a> {
    /// `/name args`: plugin command `name`, if an enabled plugin has it.
    Command(&'a str),
    /// `//text`: the text that goes, `/text`, with the first `/` taken off.
    Escaped(&'a str),
    /// Anything else: it goes as it is.
    Text,
}

/// What `text` is by its first word (white space before it does not count).
pub fn slash(text: &str) -> Slash<'_> {
    match text.trim_start().strip_prefix('/') {
        Some(rest) if rest.starts_with('/') => Slash::Escaped(rest),
        Some(rest) => match rest.split(char::is_whitespace).next() {
            Some(name) if !name.is_empty() => Slash::Command(name),
            _ => Slash::Text,
        },
        None => Slash::Text,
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
            chat: ChatId(chat.into()),
            thread,
            text: text.into(),
        }
    }

    #[test]
    fn a_newer_offer_replaces_the_older_for_the_same_field() {
        let mut list = vec![];
        offer(&mut list, at("dev", None, "one"));
        offer(&mut list, at("dev", Some(7), "in the thread"));
        offer(&mut list, at("general", None, "elsewhere"));
        offer(&mut list, at("dev", None, "two"));
        let texts: Vec<&str> = list.iter().map(|o| o.text.as_str()).collect();
        assert_eq!(texts, ["in the thread", "elsewhere", "two"]);
    }

    #[test]
    fn slash_tells_commands_from_text() {
        assert_eq!(slash("/echo hi there"), Slash::Command("echo"));
        assert_eq!(slash("  /echo"), Slash::Command("echo"));
        assert_eq!(slash("/echo\nnext line"), Slash::Command("echo"));
        assert_eq!(slash("//echo hi"), Slash::Escaped("/echo hi"));
        assert_eq!(slash("// a path"), Slash::Escaped("/ a path"));
        assert_eq!(slash("/ echo"), Slash::Text);
        assert_eq!(slash("/"), Slash::Text);
        assert_eq!(slash("a /echo"), Slash::Text);
        assert_eq!(slash("hello"), Slash::Text);
    }
}
