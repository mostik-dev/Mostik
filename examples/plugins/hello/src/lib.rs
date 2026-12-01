//! An example Mostik plugin (see docs/plugins.md).
//!
//! - `/hello [name]` offers a greeting as a draft above the message field and counts the
//!   greetings in the plugin's storage.
//! - "Count words" in a message's menu shows how many words and characters the message has.
//! - Its section of Preferences has two switches: "Formal greeting", which the plugin reads, and
//!   "Count words in the message menu", which the menu item depends on.

use mostik_plugin_api::guest::{self, Plugin, export_plugin};
use mostik_plugin_api::{ActionDecl, ChatView, CommandDecl, Effect, Manifest, MessageView, Permission, SettingDecl};

struct Hello;

impl Plugin for Hello {
    fn manifest() -> Manifest {
        Manifest {
            id: "org.example.hello".into(),
            name: "Hello".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            description: "Drafts a greeting and counts the words of a message.".into(),
            permissions: vec![
                Permission::Commands,
                Permission::MessageActions,
                Permission::Drafts,
                Permission::Notices,
                Permission::Storage,
            ],
            commands: vec![CommandDecl {
                name: "hello".into(),
                description: "Drafts a greeting".into(),
                usage: "[name]".into(),
                when: None,
            }],
            message_actions: vec![ActionDecl {
                id: "count-words".into(),
                title: "Count words".into(),
                // Not in the menu while this switch is off.
                when: Some("count-words".into()),
            }],
            settings: vec![
                SettingDecl {
                    id: "formal".into(),
                    title: "Formal greeting".into(),
                    description: "\"Good day, Anna.\" instead of \"Hello, Anna!\"".into(),
                    default: false,
                },
                SettingDecl {
                    id: "count-words".into(),
                    title: "Count words in the message menu".into(),
                    description: String::new(),
                    default: true,
                },
            ],
            // A published plugin names its minisign key here (`publisher`) and ships
            // `<file>.minisig` with the module (see docs/plugins.md); the example is unsigned.
            ..Manifest::default()
        }
    }

    fn command(name: &str, args: &str, chat: &ChatView) -> Result<Vec<Effect>, String> {
        if name != "hello" {
            return Err(format!("no command {name}"));
        }
        let who = match args.trim() {
            "" => chat.title.as_str(),
            name => name,
        };
        // Storage is optional: the greeting works without it.
        let count = guest::storage_get("greetings")
            .ok()
            .flatten()
            .and_then(|n| n.parse::<u64>().ok())
            .unwrap_or(0)
            + 1;
        let _ = guest::storage_set("greetings", Some(&count.to_string()));
        Ok(vec![
            Effect::Draft {
                text: greeting(who, guest::setting_on("formal")),
            },
            Effect::Notice {
                text: format!("Greeting number {count} is ready to insert"),
            },
        ])
    }

    fn message_action(action: &str, _chat: &ChatView, message: &MessageView) -> Result<Vec<Effect>, String> {
        if action != "count-words" {
            return Err(format!("no action {action}"));
        }
        let words = message.text.split_whitespace().count();
        let chars = message.text.chars().count();
        Ok(vec![Effect::Notice {
            text: format!("{words} words, {chars} characters"),
        }])
    }
}

fn greeting(who: &str, formal: bool) -> String {
    if formal {
        format!("Good day, {who}.")
    } else {
        format!("Hello, {who}!")
    }
}

export_plugin!(Hello);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_manifest_is_valid() {
        assert_eq!(Hello::manifest().validate(), Ok(()));
    }

    #[test]
    fn hello_drafts_a_greeting() {
        let chat = ChatView {
            id: "c".into(),
            title: "#dev".into(),
            ..ChatView::default()
        };
        let effects = Hello::command("hello", " Anna ", &chat).unwrap();
        assert_eq!(
            effects[0],
            Effect::Draft {
                text: "Hello, Anna!".into()
            }
        );
        let effects = Hello::command("hello", "", &chat).unwrap();
        assert_eq!(
            effects[0],
            Effect::Draft {
                text: "Hello, #dev!".into()
            }
        );
    }

    #[test]
    fn the_formal_greeting_is_another() {
        assert_eq!(greeting("Anna", true), "Good day, Anna.");
        assert_eq!(greeting("Anna", false), "Hello, Anna!");
    }

    #[test]
    fn words_are_counted() {
        let message = MessageView {
            chat: "c".into(),
            ts: 1,
            author: "Anna".into(),
            text: "two words".into(),
            ..MessageView::default()
        };
        let chat = ChatView {
            id: "c".into(),
            title: "#dev".into(),
            ..ChatView::default()
        };
        assert_eq!(
            Hello::message_action("count-words", &chat, &message).unwrap(),
            vec![Effect::Notice {
                text: "2 words, 9 characters".into()
            }]
        );
    }
}
