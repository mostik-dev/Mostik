//! The plugin side: what a plugin is built with (feature `guest`).
//!
//! ```ignore
//! use mostik_plugin_api::guest::{Plugin, export_plugin};
//! use mostik_plugin_api::{ChatView, Effect, Manifest};
//!
//! struct Hello;
//!
//! impl Plugin for Hello {
//!     fn manifest() -> Manifest { /* … */ }
//!     fn command(name: &str, args: &str, chat: &ChatView) -> Result<Vec<Effect>, String> { /* … */ }
//! }
//!
//! export_plugin!(Hello);
//! ```
//!
//! [`export_plugin!`] exports the functions of [`abi`](crate::abi); the helpers here wrap the
//! [`HostCall`]s. Outside WebAssembly (a plain `cargo test` of the plugin) there is no host:
//! every host call answers [`HostReply::Denied`].

#![allow(unsafe_code)]

use std::cell::Cell;
use std::collections::BTreeMap;

use crate::look::Kind;
use crate::scene::Theme;
use crate::{
    AccessRequest, Await, Backdrop, ChatView, Clock, Effect, Heard, HostCall, HostReply, Lang, Look, Manifest,
    MemberView, MessageView, PluginCall, PluginReply, PostView, QuoteView, ToolArgs,
};

/// What a plugin implements. The defaults answer that the plugin has no such command, action or
/// tool.
pub trait Plugin {
    /// Its texts in [`lang`]; the rest is the same in each language.
    fn manifest() -> Manifest;

    /// The user typed `/name args` in `chat`.
    fn command(name: &str, args: &str, chat: &ChatView) -> Result<Vec<Effect>, String> {
        let _ = (args, chat);
        Err(format!("no command {name}"))
    }

    /// The same with where it was typed: the thread under message `here.thread`, replying to `here.quote` (see
    /// [`PluginCall::Command`]). By default [`Plugin::command`].
    fn command_here(name: &str, args: &str, chat: &ChatView, here: &Here) -> Result<Vec<Effect>, String> {
        let _ = here;
        Self::command(name, args, chat)
    }

    /// The user picked the item `action` of `message`'s menu in `chat`.
    fn message_action(action: &str, chat: &ChatView, message: &MessageView) -> Result<Vec<Effect>, String> {
        let _ = (chat, message);
        Err(format!("no action {action}"))
    }

    /// An AI agent called the tool `name`: the text it gets, or why there is none.
    fn tool(name: &str, args: &ToolArgs, now: Clock) -> Result<String, String> {
        let _ = (args, now);
        Err(format!("no tool {name}"))
    }

    /// The same for a plugin with tools that write (see [`ToolDecl::writes`](crate::ToolDecl::writes)).
    fn act(name: &str, args: &ToolArgs, now: Clock) -> Result<Answer, String> {
        Self::tool(name, args, now).map(Answer::Text)
    }

    /// What came of a wait the tool answered with ([`Answer::Await`]): the text the agent gets.
    fn heard(name: &str, args: &ToolArgs, heard: &Heard, now: Clock) -> Result<String, String> {
        let _ = (args, heard, now);
        Err(format!("no tool {name}"))
    }

    /// The user wrote `text` in the plugin's own chat, as its message `n` (see [`PluginCall::Message`]).
    fn message(n: u64, text: &str, now: Clock) -> Result<Vec<Effect>, String> {
        let _ = (n, text, now);
        Err("this plugin does not answer in its chat".into())
    }

    /// The same in conversation `conversation` of the chat, of a plugin that asks agents
    /// ([`Effect::Ask`]). By default [`Plugin::message`].
    fn message_in(n: u64, text: &str, conversation: Option<&str>, now: Clock) -> Result<Vec<Effect>, String> {
        let _ = conversation;
        Self::message(n, text, now)
    }

    /// A wake-up of `tag`, due at `due`, came (see [`PluginCall::Wake`]); the one Mostik gives by itself has
    /// the tag [`START`](crate::START). By default nothing is done.
    fn wake(tag: &str, due: u64, now: Clock) -> Result<Vec<Effect>, String> {
        let _ = (tag, due, now);
        Ok(vec![])
    }

    /// The user pressed the button of `action` in the plugin's message `n` of its own chat (see
    /// [`PluginCall::Press`], [`action_mark`](crate::action_mark)).
    fn press(n: u64, action: &str, now: Clock) -> Result<Vec<Effect>, String> {
        let _ = (n, action, now);
        Err("this plugin has no buttons".into())
    }

    /// How the messages of the chats look (see [`PluginCall::Look`]), in the colours of `theme`: how each of `kinds` is
    /// drawn, as [`Look::new`] makes it of a function. Mostik draws them by itself, and asks again as the user changes the
    /// plugin's settings or the theme. By default there is none.
    fn look(theme: &Theme, kinds: &[Kind]) -> Result<Look, String> {
        let _ = (theme, kinds);
        Err("this plugin has no look of messages".into())
    }

    /// What is behind the messages of the chats now (see [`PluginCall::Backdrop`]), in the colours of `theme`. Mostik
    /// plays it by itself, and asks for it again as the user changes the plugin's settings or the theme, and when it says
    /// so ([`Backdrop::again`]). Where the system asks for less motion (`calm`) it is drawn standing still: give what is
    /// fine so. By default there is none.
    fn backdrop(now: Clock, theme: &Theme, calm: bool) -> Result<Backdrop, String> {
        let _ = (now, theme, calm);
        Ok(Backdrop::default())
    }

    /// The time to put the welcome in the plugin's own chat (see [`PluginCall::Hello`]). By default
    /// nothing is posted.
    fn hello(now: Clock) -> Result<Vec<Effect>, String> {
        let _ = now;
        Ok(vec![])
    }
}

/// Where a command was typed: the thread and the quoted message (see [`PluginCall::Command`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Here {
    pub thread: Option<u64>,
    pub quote: Option<QuoteView>,
}

/// What a tool answers with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    Text(String),
    /// See [`PluginReply::Message`].
    Message {
        chat: String,
        thread: Option<u64>,
        text: String,
    },
    /// See [`PluginReply::Await`].
    Await(Await),
    /// See [`PluginReply::Access`].
    Access(AccessRequest),
}

thread_local! {
    static LANG: Cell<Lang> = const { Cell::new(Lang::En) };
    static NOW: Cell<Clock> = const { Cell::new(Clock { ts: 0, utc_offset_min: 0 }) };
}

/// The time of the call now handled, as Mostik gave it; `ts` is 0 where there is none (an older Mostik, the
/// manifest): not the time then.
pub fn now() -> Clock {
    NOW.get()
}

/// Runs `f` as a call at `now` (tests of a plugin).
pub fn at<T>(now: Clock, f: impl FnOnce() -> T) -> T {
    let before = NOW.replace(now);
    let done = f();
    NOW.set(before);
    done
}

/// The language of the call now handled: that of Mostik's interface, for the texts of the manifest
/// and of the answers.
pub fn lang() -> Lang {
    LANG.get()
}

/// Runs `f` as a call in `lang` (tests of a plugin).
pub fn in_lang<T>(lang: Lang, f: impl FnOnce() -> T) -> T {
    let before = LANG.replace(lang);
    let done = f();
    LANG.set(before);
    done
}

/// Handles one call: what `mostik_call` of [`export_plugin!`] runs.
pub fn handle<P: Plugin>(input: &[u8]) -> PluginReply {
    let call: PluginCall = match serde_json::from_slice(input) {
        Ok(c) => c,
        Err(e) => {
            return PluginReply::Error {
                message: format!("bad call: {e}"),
            };
        }
    };
    LANG.set(match &call {
        PluginCall::Manifest { lang }
        | PluginCall::Command { lang, .. }
        | PluginCall::MessageAction { lang, .. }
        | PluginCall::Tool { lang, .. }
        | PluginCall::Heard { lang, .. }
        | PluginCall::Message { lang, .. }
        | PluginCall::Wake { lang, .. }
        | PluginCall::Press { lang, .. }
        | PluginCall::Look { lang, .. }
        | PluginCall::Backdrop { lang, .. }
        | PluginCall::Hello { lang, .. } => *lang,
    });
    NOW.set(match &call {
        PluginCall::Manifest { .. } | PluginCall::Look { .. } => Clock::default(),
        PluginCall::Command { now, .. }
        | PluginCall::MessageAction { now, .. }
        | PluginCall::Tool { now, .. }
        | PluginCall::Heard { now, .. }
        | PluginCall::Message { now, .. }
        | PluginCall::Wake { now, .. }
        | PluginCall::Press { now, .. }
        | PluginCall::Backdrop { now, .. }
        | PluginCall::Hello { now, .. } => *now,
    });
    let result = match call {
        PluginCall::Manifest { .. } => {
            return PluginReply::Manifest {
                manifest: P::manifest(),
            };
        }
        PluginCall::Command {
            name,
            args,
            chat,
            thread,
            quote,
            ..
        } => P::command_here(&name, &args, &chat, &Here { thread, quote }),
        PluginCall::MessageAction {
            action, chat, message, ..
        } => P::message_action(&action, &chat, &message),
        PluginCall::Tool {
            name, arguments, now, ..
        } => {
            return match P::act(&name, &ToolArgs(arguments), now) {
                Ok(Answer::Text(text)) => PluginReply::Tool { text },
                Ok(Answer::Message { chat, thread, text }) => PluginReply::Message { chat, thread, text },
                Ok(Answer::Await(wait)) => PluginReply::Await { wait },
                Ok(Answer::Access(request)) => PluginReply::Access { request },
                Err(message) => PluginReply::Error { message },
            };
        }
        PluginCall::Look { theme, kinds, .. } => {
            return match P::look(&theme, &kinds) {
                Ok(look) => PluginReply::Look(look),
                Err(message) => PluginReply::Error { message },
            };
        }
        PluginCall::Backdrop { now, theme, calm, .. } => {
            return match P::backdrop(now, &theme, calm) {
                Ok(backdrop) => PluginReply::Backdrop(backdrop),
                Err(message) => PluginReply::Error { message },
            };
        }
        PluginCall::Heard {
            name,
            arguments,
            heard,
            now,
            ..
        } => {
            return match P::heard(&name, &ToolArgs(arguments), &heard, now) {
                Ok(text) => PluginReply::Tool { text },
                Err(message) => PluginReply::Error { message },
            };
        }
        PluginCall::Message {
            n,
            text,
            conversation,
            now,
            ..
        } => P::message_in(n, &text, conversation.as_deref(), now),
        PluginCall::Wake { tag, due, now, .. } => P::wake(&tag, due, now),
        PluginCall::Press { n, action, now, .. } => P::press(n, &action, now),
        PluginCall::Hello { now, .. } => P::hello(now),
    };
    match result {
        Ok(effects) => PluginReply::Effects { effects },
        Err(message) => PluginReply::Error { message },
    }
}

/// Sends a [`HostCall`] and returns Mostik's answer.
pub fn call(request: &HostCall) -> HostReply {
    let Ok(bytes) = serde_json::to_vec(request) else {
        return denied("the call does not serialize");
    };
    let Some(reply) = imp::host_call(&bytes) else {
        return denied("no host");
    };
    serde_json::from_slice(&reply).unwrap_or_else(|_| denied("the reply does not parse"))
}

fn denied(reason: &str) -> HostReply {
    HostReply::Denied { reason: reason.into() }
}

/// A value of the plugin's storage.
pub fn storage_get(key: &str) -> Result<Option<String>, String> {
    match call(&HostCall::StorageGet { key: key.into() }) {
        HostReply::Value { value } => Ok(value),
        other => Err(reason(other)),
    }
}

/// Sets (`Some`) or removes (`None`) a value of the plugin's storage.
pub fn storage_set(key: &str, value: Option<&str>) -> Result<(), String> {
    match call(&HostCall::StorageSet {
        key: key.into(),
        value: value.map(str::to_owned),
    }) {
        HostReply::Done => Ok(()),
        other => Err(reason(other)),
    }
}

/// The keys of the plugin's storage.
pub fn storage_keys() -> Result<Vec<String>, String> {
    match call(&HostCall::StorageKeys) {
        HostReply::Keys { keys } => Ok(keys),
        other => Err(reason(other)),
    }
}

/// The people in a granted chat, and whether there are more.
pub fn members(chat: &str) -> Result<(Vec<MemberView>, bool), String> {
    match call(&HostCall::Members { chat: chat.into() }) {
        HostReply::Members { members, more } => Ok((members, more)),
        other => Err(reason(other)),
    }
}

/// The chats the user granted the plugin now, with their IDs for [`read_history`] and what it may do
/// in each.
pub fn chats() -> Result<Vec<ChatView>, String> {
    match call(&HostCall::Chats) {
        HostReply::Chats { chats } => Ok(chats),
        other => Err(reason(other)),
    }
}

/// A page of messages, newest first, and the time to read on from when there may be more (see
/// [`HostReply::Messages`]).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Page {
    pub messages: Vec<MessageView>,
    pub more: Option<u64>,
}

/// Up to `limit` messages of a chat the user granted the plugin, older than `before` when given.
pub fn history_page(chat: &str, before: Option<u64>, limit: u16) -> Result<Page, String> {
    page(&HostCall::ReadHistory {
        chat: chat.into(),
        before,
        after: None,
        limit,
    })
}

/// The first `limit` messages of a granted chat after time `after`.
pub fn after_page(chat: &str, after: u64, limit: u16) -> Result<Page, String> {
    page(&HostCall::ReadHistory {
        chat: chat.into(),
        before: None,
        after: Some(after),
        limit,
    })
}

/// Up to `limit` replies of the thread under message `thread` of a granted chat, older than `before`
/// when given.
pub fn thread_page(chat: &str, thread: u64, before: Option<u64>, limit: u16) -> Result<Page, String> {
    page(&HostCall::ReadThread {
        chat: chat.into(),
        thread,
        before,
        limit,
    })
}

/// The messages of [`history_page`].
pub fn read_history(chat: &str, before: Option<u64>, limit: u16) -> Result<Vec<MessageView>, String> {
    history_page(chat, before, limit).map(|p| p.messages)
}

/// What a search found (see [`HostReply::Found`]).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Found {
    pub messages: Vec<MessageView>,
    pub failed: Vec<String>,
    pub partial: bool,
}

/// The messages Telemost finds for `query` in granted `chats`, up to `limit` of each, newest
/// first.
pub fn search(chats: &[String], query: &str, limit: u16) -> Result<Found, String> {
    match call(&HostCall::Search {
        chats: chats.to_vec(),
        query: query.into(),
        limit,
    }) {
        HostReply::Found {
            messages,
            failed,
            partial,
        } => Ok(Found {
            messages,
            failed,
            partial,
        }),
        other => Err(reason(other)),
    }
}

fn page(request: &HostCall) -> Result<Page, String> {
    match call(request) {
        HostReply::Messages { messages, more } => Ok(Page { messages, more }),
        other => Err(reason(other)),
    }
}

/// Up to `limit` messages of the plugin's own chat, newest first, before message `before` when given, and
/// the message to read on before while there may be more. Needs [`Permission::Chat`](crate::Permission::Chat).
pub fn own_chat(before: Option<u64>, limit: u16) -> Result<(Vec<PostView>, Option<u64>), String> {
    match call(&HostCall::OwnChat { before, limit }) {
        HostReply::Posts { posts, more } => Ok((posts, more)),
        other => Err(reason(other)),
    }
}

/// A part of the text of a file (see [`HostReply::File`]).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FilePart {
    pub name: String,
    /// In bytes.
    pub size: u64,
    /// Of all its text, in characters.
    pub length: u32,
    pub text: String,
    /// The character to read on from, while there is more.
    pub more: Option<u32>,
}

/// Up to `limit` characters, from character `offset`, of text file `file` (its place in
/// [`MessageView::files`]) of message `ts` of a granted chat; of a reply, `thread` is the time of the message
/// its thread is under ([`MessageView::thread`]). Needs [`Permission::ReadFiles`](crate::Permission::ReadFiles).
pub fn file_text(
    chat: &str,
    thread: Option<u64>,
    ts: u64,
    file: u16,
    offset: u32,
    limit: u32,
) -> Result<FilePart, String> {
    match call(&HostCall::ReadFile {
        chat: chat.into(),
        thread,
        ts,
        file,
        offset,
        limit,
    }) {
        HostReply::File {
            name,
            size,
            length,
            text,
            more,
        } => Ok(FilePart {
            name,
            size,
            length,
            text,
            more,
        }),
        other => Err(reason(other)),
    }
}

/// The plugin's switches (see [`Manifest::settings`](crate::Manifest::settings)), as the user set
/// them in Preferences.
pub fn settings() -> Result<BTreeMap<String, bool>, String> {
    match call(&HostCall::Settings) {
        HostReply::Settings { values, .. } => Ok(values),
        other => Err(reason(other)),
    }
}

/// The values of the plugin's choices (see [`Manifest::choices`](crate::Manifest::choices)), as the
/// user picked them in Preferences.
pub fn choices() -> Result<BTreeMap<String, String>, String> {
    match call(&HostCall::Settings) {
        HostReply::Settings { choices, .. } => Ok(choices),
        other => Err(reason(other)),
    }
}

/// Whether switch `id` is on; off when it cannot be read.
pub fn setting_on(id: &str) -> bool {
    settings().is_ok_and(|s| s.get(id).copied().unwrap_or(false))
}

/// [`Manifest::icon`] of a PNG file: `icon(include_bytes!("icon.png"))`.
pub fn icon(png: &[u8]) -> String {
    crate::icon::encode(png)
}

/// A line for the developer log.
pub fn log(message: &str) {
    call(&HostCall::Log {
        message: message.into(),
    });
}

fn reason(reply: HostReply) -> String {
    match reply {
        HostReply::Denied { reason } => reason,
        other => format!("unexpected reply {other:?}"),
    }
}

/// Room for `len` bytes that outlives the call: the instance is dropped after it anyway.
pub fn alloc(len: u32) -> *mut u8 {
    let mut buf = Vec::<u8>::with_capacity(len as usize);
    let ptr = buf.as_mut_ptr();
    std::mem::forget(buf);
    ptr
}

/// Leaves `bytes` in memory and packs where they are for `mostik_call`.
fn leak(bytes: Vec<u8>) -> u64 {
    let bytes = bytes.into_boxed_slice();
    let len = bytes.len() as u64;
    let ptr = Box::into_raw(bytes) as *mut u8 as usize as u64;
    (ptr << 32) | len
}

/// The body of `mostik_call`: reads the call at `ptr..ptr+len`, handles it, leaves the reply.
///
/// # Safety
///
/// `ptr..ptr+len` must be memory the host wrote a call to, as `mostik_alloc` gave it out.
pub unsafe fn dispatch<P: Plugin>(ptr: *mut u8, len: u32) -> u64 {
    // SAFETY: the caller vouches for the range.
    let input = unsafe { std::slice::from_raw_parts(ptr, len as usize) };
    let reply = handle::<P>(input);
    let bytes = serde_json::to_vec(&reply).unwrap_or_else(|_| br#"{"reply":"error","message":"reply"}"#.to_vec());
    leak(bytes)
}

/// Exports the functions Mostik calls (see [`abi`](crate::abi)) for the [`Plugin`] type given.
#[macro_export]
macro_rules! export_plugin {
    ($plugin:ty) => {
        #[unsafe(no_mangle)]
        pub extern "C" fn mostik_api_version() -> u32 {
            $crate::API_VERSION
        }

        #[unsafe(no_mangle)]
        pub extern "C" fn mostik_alloc(len: u32) -> *mut u8 {
            $crate::guest::alloc(len)
        }

        /// # Safety
        ///
        /// Called by Mostik with a range `mostik_alloc` gave out.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn mostik_call(ptr: *mut u8, len: u32) -> u64 {
            // SAFETY: Mostik passes the range it wrote the call to.
            unsafe { $crate::guest::dispatch::<$plugin>(ptr, len) }
        }
    };
}

pub use crate::export_plugin;

#[cfg(target_arch = "wasm32")]
mod imp {
    #[link(wasm_import_module = "mostik")]
    unsafe extern "C" {
        #[link_name = "host_call"]
        fn raw_host_call(ptr: *const u8, len: u32) -> u32;
        #[link_name = "host_take"]
        fn raw_host_take(ptr: *mut u8);
    }

    pub fn host_call(request: &[u8]) -> Option<Vec<u8>> {
        // SAFETY: the host reads `request` and remembers its reply; `host_take` writes exactly the
        // length `host_call` returned into a buffer of that length.
        unsafe {
            let len = raw_host_call(request.as_ptr(), request.len() as u32) as usize;
            let mut reply = vec![0u8; len];
            raw_host_take(reply.as_mut_ptr());
            Some(reply)
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod imp {
    /// Outside WebAssembly there is no host.
    pub fn host_call(_request: &[u8]) -> Option<Vec<u8>> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CommandDecl, Permission};

    struct Echo;

    impl Plugin for Echo {
        fn manifest() -> Manifest {
            Manifest {
                id: "org.example.echo".into(),
                name: "Echo".into(),
                version: "1".into(),
                description: String::new(),
                permissions: vec![Permission::Commands, Permission::Notices],
                commands: vec![CommandDecl {
                    name: "echo".into(),
                    description: "Echoes".into(),
                    usage: String::new(),
                    when: None,
                }],
                ..Manifest::default()
            }
        }

        fn tool(name: &str, args: &ToolArgs, now: Clock) -> Result<String, String> {
            Ok(format!("{name} {} {}", args.text("q").unwrap_or("-"), now.ts))
        }

        fn command(_name: &str, args: &str, _chat: &ChatView) -> Result<Vec<Effect>, String> {
            Ok(vec![Effect::Notice { text: args.into() }])
        }
    }

    #[test]
    fn calls_are_dispatched() {
        assert!(matches!(
            handle::<Echo>(br#"{"call":"manifest"}"#),
            PluginReply::Manifest { .. }
        ));
        assert_eq!(
            handle::<Echo>(br#"{"call":"command","name":"echo","args":"hi","chat":{"id":"c","title":"t"}}"#),
            PluginReply::Effects {
                effects: vec![Effect::Notice { text: "hi".into() }]
            }
        );
        assert!(matches!(handle::<Echo>(b"nonsense"), PluginReply::Error { .. }));
        assert!(matches!(
            handle::<Echo>(
                br#"{"call":"message_action","action":"x","chat":{"id":"c","title":"t"},"message":{"chat":"c","ts":1,"author":"a","text":"t"}}"#
            ),
            PluginReply::Error { .. }
        ));
        assert_eq!(
            handle::<Echo>(br#"{"call":"tool","name":"say","arguments":{"q":"hi"},"now":{"ts":7}}"#),
            PluginReply::Tool {
                text: "say hi 7".into()
            }
        );
        assert_eq!(storage_get("k"), Err("no host".into()));
        assert_eq!(after_page("c", 1, 5), Err("no host".into()));
        assert_eq!(search(&["c".into()], "q", 5), Err("no host".into()));
    }
}
