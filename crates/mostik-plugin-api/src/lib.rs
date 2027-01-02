//! The contract between Mostik and its plugins.
//!
//! A plugin is a WebAssembly module built for `wasm32-unknown-unknown`. It imports nothing but the
//! two host functions of [`abi`] (no WASI: no files, network, clock or environment) and exports a
//! memory and the three functions of [`abi`]. Mostik runs it in an interpreter with a fuel and a
//! memory limit, in a fresh instance for every call, so nothing survives a call but what the
//! plugin keeps in its [storage](HostCall::StorageSet).
//!
//! A plugin runs when the user asks for it: a slash command typed in a chat
//! ([`PluginCall::Command`]), an item of a message's menu ([`PluginCall::MessageAction`]), a button of
//! its message in its own chat ([`PluginCall::Press`]) or a message the user writes there
//! ([`PluginCall::Message`]); one with its own chat also puts its welcome there once it is turned on
//! ([`PluginCall::Hello`]). One with [`Permission::Wake`] also runs at the times it asked for
//! ([`PluginCall::Wake`]) while Mostik runs.
//! It answers with [`Effect`]s that Mostik carries out: a draft offered above the message field
//! (the user inserts it), a short notice, a link opened once the user agrees, a message in its own
//! chat ([`Effect::Post`]), a time to run again ([`Effect::Wake`]). Its own chat is in Mostik
//! alone: nothing of it goes to Telemost. One with
//! [`Permission::Tools`] also answers the tools it declares ([`ToolDecl`]) when an AI agent the
//! user connected and let in calls them over MCP ([`PluginCall::Tool`]): Mostik speaks MCP, the
//! plugin only gets the checked arguments and answers with a text, or, of a tool that may write
//! ([`Writes`]), with a message for a chat ([`PluginReply::Message`]): Mostik sends it, or offers it
//! as a draft, by what the user allowed there. While it runs it
//! may ask the host for its storage and for the history of the chats the user granted it
//! ([`HostCall`]). Every ability needs a [`Permission`] the manifest declares and the user
//! approves when installing the plugin. A plugin may also have switches of its own
//! ([`SettingDecl`]) in a section of Mostik's Preferences: the user turns them on and off, the
//! plugin reads them. And it may draw the messages of the chats ([`look`]) and what is behind them ([`scene`]), once the
//! user turns that on: it computes how each kind of message looks and what moves behind, and Mostik draws it.
//!
//! Messages both ways are JSON, at most [`limits::MAX_MESSAGE_BYTES`] long.

#![deny(unsafe_code)]

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

#[cfg(feature = "guest")]
pub mod guest;
mod icon;
pub mod look;
pub mod runner;
pub mod scene;
mod text;
mod tools;

pub use icon::{icon_png, icon_problem};
pub use look::Look;
pub use scene::{Backdrop, Rest, Scene};
pub use text::{
    cleaned, combining, delimiter_like, draft_problem, mixed_scripts, names_alike, one_script, quoted, reads_as_latin,
    reserved_name, sign_in_label, text_problem,
};
use text::{name_problem, own_row_name};
use tools::tool_name_ok;
pub use tools::{Clock, Local, ParamDecl, ParamKind, PromptDecl, PromptParam, ToolArgs, ToolDecl, Writes};

/// A link a plugin asked to open refused, for its address: an IP address, or a name of this machine or its
/// network. Mostik's interface says it in its own words.
pub const LINK_TO_IP: &str = "a link to an IP address";
pub const LINK_TO_OWN_NETWORK: &str = "a link to this machine or its network";

/// The version of this contract. A plugin built for one from [`MIN_API_VERSION`] to this one runs; one
/// built for another is refused, with whether it needs a newer Mostik or a rebuild.
///
/// Raised by every change a released plugin could rely on: a new field of the manifest or of what
/// a plugin sends, a new call, effect or host call. A field added to what a plugin reads needs no
/// new version (plugins let unknown fields through), and neither do wording and checks that keep
/// the messages as they are. A call of a new kind goes only to plugins of a version that knows it: a
/// plugin refuses a call it does not know. A plugin built against a newer contract than a Mostik has does not
/// load there: build against the oldest version of this crate that has what the plugin needs.
///
/// 2: tools and prompts for AI agents, threads, search and the messages after a time; a plugin's
/// own picture.
///
/// 3: messages a tool writes, the rights of a chat, the people in it, waiting for new messages, longer
/// arguments, requests for access.
///
/// 4: the text of a file of a message.
///
/// 5: a chat of the plugin's own in Mostik (its messages, the user's, their history), runs at the times
/// it asks for, the time in every call, more effects in one reply.
///
/// 6: settings that are a choice of one of a few values ([`Manifest::choices`]); AI agents asked through a runner
/// ([`Effect::Ask`]), their answers in conversations of the plugin's chat; the chat, thread and quoted message of
/// a command ([`Permission::Here`]).
///
/// 7: how the messages look ([`PluginCall::Look`]), and what is behind them ([`PluginCall::Backdrop`]).
pub const API_VERSION: u32 = 7;

/// The oldest contract version Mostik still runs plugins of: a version between it and
/// [`API_VERSION`] loads. Raised only when a change leaves older plugins unable to work.
pub const MIN_API_VERSION: u32 = 1;

/// The names of the WebAssembly imports and exports.
pub mod abi {
    /// The module the host functions are imported from.
    pub const MODULE: &str = "mostik";
    /// `host_call(ptr: i32, len: i32) -> i32`: sends the [`HostCall`](crate::HostCall) JSON at
    /// `ptr..ptr+len` of the plugin's memory and returns the length of the
    /// [`HostReply`](crate::HostReply) JSON, which `host_take` then copies.
    pub const HOST_CALL: &str = "host_call";
    /// `host_take(ptr: i32)`: copies the reply of the last `host_call` to `ptr` of the plugin's
    /// memory, where the plugin has room for it.
    pub const HOST_TAKE: &str = "host_take";
    /// The exported memory.
    pub const MEMORY: &str = "memory";
    /// `mostik_api_version() -> i32`: [`API_VERSION`](crate::API_VERSION) of the plugin.
    pub const API_VERSION: &str = "mostik_api_version";
    /// `mostik_alloc(len: i32) -> i32`: room for `len` bytes the host writes a call to.
    pub const ALLOC: &str = "mostik_alloc";
    /// `mostik_call(ptr: i32, len: i32) -> i64`: handles the [`PluginCall`](crate::PluginCall)
    /// JSON at `ptr..ptr+len` and returns where its [`PluginReply`](crate::PluginReply) JSON is:
    /// the pointer in the high 32 bits, the length in the low ones.
    pub const CALL: &str = "mostik_call";
}

/// How much a plugin may declare, send and keep.
pub mod limits {
    /// The longest JSON message between Mostik and a plugin, either way.
    pub const MAX_MESSAGE_BYTES: usize = 512 * 1024;
    /// The largest plugin module.
    pub const MAX_MODULE_BYTES: usize = 16 * 1024 * 1024;
    /// The longest plugin ID, name and version.
    pub const MAX_ID: usize = 64;
    pub const MAX_NAME: usize = 64;
    pub const MAX_VERSION: usize = 32;
    /// The longest plugin, command or action description, in characters.
    pub const MAX_DESCRIPTION: usize = 1000;
    /// How many commands and message actions a plugin may declare.
    pub const MAX_COMMANDS: usize = 24;
    pub const MAX_ACTIONS: usize = 12;
    /// The longest command name and action ID.
    pub const MAX_COMMAND: usize = 32;
    /// How many settings (switches and choices together) a plugin may have in its section of Preferences.
    pub const MAX_SETTINGS: usize = 16;
    /// The most values of a setting that is a choice ([`ChoiceDecl::values`](crate::ChoiceDecl::values)).
    pub const MAX_SETTING_CHOICES: usize = 8;
    /// How wide a chat is at the least, in pixels: the pane of a thread in a small window with all of it made larger.
    pub const NARROW: u16 = 240;
    /// A look ([`Look`](crate::Look)): the most minutes between two messages of a group, the columns, rows, panels and lines
    /// of a message, the pixels of a room or a corner, of a column, and of all the columns besides what is written.
    pub const MAX_GROUP_MINUTES: u16 = 24 * 60;
    pub const MAX_LOOK_COLUMNS: usize = 12;
    pub const MAX_LOOK_ROWS: usize = 24;
    pub const MAX_LOOK_PANELS: usize = 4;
    pub const MAX_LOOK_LINES: usize = 4;
    pub const MAX_LOOK_PIXELS: u8 = 24;
    pub const MAX_LOOK_COLUMN: u8 = 48;
    pub const MAX_LOOK_TAKEN: u16 = 128;
    /// The size of its text in percent of Mostik's, of the letters of a line, of the author's picture, how wide a column for
    /// what is written may be, and how much room on the other side tells whose a message is.
    pub const MIN_TEXT_SIZE: u8 = 90;
    pub const MAX_TEXT_SIZE: u8 = 120;
    pub const MIN_LINE_SIZE: u8 = 10;
    pub const MAX_LINE_SIZE: u8 = 18;
    pub const MIN_FACE_SIZE: u8 = 24;
    pub const MAX_FACE_SIZE: u8 = 40;
    pub const MIN_BLOCK_WIDE: u16 = 320;
    pub const MAX_BLOCK_WIDE: u16 = 960;
    pub const MIN_APART: u8 = 32;
    /// How far a shadow reaches, in pixels, how much of it there is, in percent, and how many different ones a look has.
    pub const MAX_SHADOW: u16 = 12;
    pub const MAX_SHADOW_PART: u8 = 40;
    pub const MAX_LOOK_SHADOWS: usize = 4;
    /// The colours of names, and an album: its pictures and how wide it is.
    pub const MAX_NAME_COLORS: usize = 16;
    pub const MAX_ALBUM: usize = 10;
    pub const MIN_ALBUM_WIDE: u16 = 160;
    pub const MAX_ALBUM_WIDE: u16 = 480;
    /// How many shapes a look or a backdrop may have, and how many of them in different colours and
    /// shadows a look draws.
    pub const MAX_LOOK_SHAPES: usize = 8;
    pub const MAX_LOOK_GROUNDS: usize = 16;
    /// The size of a shape, and the most of it its corners and sides may be, in pixels.
    pub const MIN_SHAPE_SIZE: u16 = 16;
    pub const MAX_SHAPE_SIZE: u16 = 256;
    pub const MAX_SHAPE_SLICE: u16 = 48;
    /// The longest path of a shape, and the most commands, numbers and parts (each begun by `M`) it may have.
    pub const MAX_PATH_BYTES: usize = 4096;
    pub const MAX_PATH_SEGMENTS: usize = 128;
    pub const MAX_PATH_NUMBERS: usize = 512;
    pub const MAX_PATH_PARTS: usize = 8;
    /// A backdrop ([`Scene`](crate::Scene)): in how many minutes at the most its plugin is asked again, the colours of its
    /// ground, its figures, how many of them are lights, in how many colours these and all are, its motions and the
    /// frames of each, and the moves of a figure.
    pub const MAX_SCENE_MINUTES: u16 = 24 * 60;
    pub const MAX_GROUND_COLORS: usize = 4;
    pub const MAX_SCENE_FIGURES: usize = 64;
    pub const MAX_SCENE_GLOWS: usize = 8;
    pub const MAX_GLOW_COLORS: usize = 2;
    pub const MAX_SCENE_COLORS: usize = 16;
    /// How many times over its figures may cover the chat: each is drawn anew as it moves.
    pub const MAX_SCENE_COVER: f32 = 3.0;
    pub const MAX_SCENE_MOTIONS: usize = 16;
    pub const MAX_SCENE_FRAMES: usize = 12;
    pub const MAX_SCENE_MOVES: usize = 3;
    /// The size of a dot, in pixels: too small to cover a letter; and how far and how fast (in a second) it goes to be as
    /// bright as it asks; a percent of the narrowest chat ([`NARROW`]) is so many pixels.
    pub const MAX_DOT: f32 = 8.0;
    pub const MIN_TRAVEL: f32 = 48.0;
    pub const MIN_SPEED: f32 = 6.0;
    pub const PERCENT: f32 = NARROW as f32 / 100.0;
    /// How far a frame moves a figure (in pixels, and in percent of the chat), turns it (in degrees) and makes it larger.
    pub const MAX_SCENE_PIXELS: f32 = 512.0;
    pub const MAX_SCENE_PERCENT: f32 = 200.0;
    pub const MAX_SCENE_TURN: f32 = 1080.0;
    pub const MAX_SCENE_SCALE: f32 = 2.0;
    /// How long a motion takes, in seconds.
    pub const MIN_SCENE_SECS: f32 = 0.5;
    pub const MAX_SCENE_SECS: f32 = 3600.0;
    /// How much of its light or its size a figure may gain or lose in a second. Of a large one a fifth is seen as a flash
    /// in the light mode: so there are three of them in a second at the most. A dot is too small for one: it may go out and
    /// come back whole three times.
    pub const MAX_FADE: f32 = 1.2;
    pub const MAX_DOT_FADE: f32 = 6.0;
    /// How fast a large figure may go, in pixels and in percent of the chat, and turn, in degrees, in a second; and how
    /// many pieces of a tile may go past a point.
    pub const MAX_DRIFT: f32 = 120.0;
    pub const MAX_DRIFT_PERCENT: f32 = 12.0;
    pub const MAX_DRIFT_TURN: f32 = 90.0;
    pub const MAX_TILES_PAST: f32 = 3.0;
    /// How many effects one reply may have.
    pub const MAX_EFFECTS: usize = 8;
    /// The longest draft and notice, in characters.
    pub const MAX_DRAFT: usize = 4000;
    pub const MAX_NOTICE: usize = 300;
    /// The longest link.
    pub const MAX_URL: usize = 2048;
    /// Storage: the longest key and value, how many keys, and all of it as kept (keys and values written out).
    pub const MAX_STORAGE_KEY: usize = 128;
    pub const MAX_STORAGE_VALUE: usize = 64 * 1024;
    pub const MAX_STORAGE_KEYS: usize = 1024;
    pub const MAX_STORAGE_BYTES: usize = 1024 * 1024;
    /// The most messages one [`HostCall::ReadHistory`](crate::HostCall::ReadHistory) returns.
    pub const MAX_HISTORY: u16 = 50;
    /// The most chats one [`HostCall::Search`](crate::HostCall::Search) covers, messages it
    /// returns of each, and the longest query.
    pub const MAX_SEARCH_CHATS: usize = 10;
    pub const MAX_FOUND: u16 = 20;
    pub const MAX_QUERY: usize = 200;
    /// How many tools, prompts and parameters of each a plugin may declare.
    pub const MAX_TOOLS: usize = 25;
    pub const MAX_PROMPTS: usize = 8;
    pub const MAX_PARAMS: usize = 16;
    /// The most values a parameter may choose from.
    pub const MAX_CHOICES: usize = 32;
    /// The longest description of a tool or prompt, and text of a prompt, in characters.
    pub const MAX_TOOL_DESCRIPTION: usize = 2500;
    pub const MAX_PROMPT: usize = 10_000;
    /// The longest text of a prompt with its parameters filled in, in bytes.
    pub const MAX_FILLED: usize = 128 * 1024;
    /// The longest argument of a call, in characters, and the most items of a list.
    pub const MAX_ARGUMENT: usize = 1000;
    pub const MAX_ARGUMENT_ITEMS: usize = 24;
    /// The longest argument of kind [`ParamKind::LongText`](crate::ParamKind::LongText), and message
    /// a tool writes, in characters.
    pub const MAX_OUTGOING: usize = 3500;
    /// How long a tool may wait for new messages, in seconds, and the most it gets at once (see
    /// [`Await`](crate::Await)).
    pub const MAX_AWAIT: u16 = 45;
    pub const MAX_HEARD: usize = 20;
    /// The most words a wait may look for, and the longest word and author, in characters.
    pub const MAX_AWAIT_WORDS: usize = 60;
    pub const MAX_AWAIT_WORD: usize = 80;
    /// The longest words and reason of a request for access ([`AccessRequest`](crate::AccessRequest)).
    pub const MAX_LOOKING_FOR: usize = 120;
    pub const MAX_WHY: usize = 300;
    /// The most people of a chat one [`HostCall::Members`](crate::HostCall::Members) returns.
    pub const MAX_MEMBERS: usize = 200;
    /// The largest file [`HostCall::ReadFile`](crate::HostCall::ReadFile) reads, in bytes, and the most of
    /// its text one call returns, in characters.
    pub const MAX_FILE_BYTES: u64 = 1024 * 1024;
    pub const MAX_FILE_TEXT: u32 = 30_000;
    /// The largest picture of a plugin (the PNG file), and its sides.
    pub const MAX_ICON_BYTES: usize = 16 * 1024;
    pub const MIN_ICON_SIDE: u32 = 32;
    pub const MAX_ICON_SIDE: u32 = 256;
    /// The longest answer of a tool, in characters: past it agents cut it or set it aside.
    pub const MAX_TOOL_TEXT: usize = 40_000;
    /// The longest message of a plugin's own chat, the user's included, in characters, and the most
    /// links to messages one has ([`Effect::Post`](crate::Effect::Post)).
    pub const MAX_POST: usize = 4000;
    pub const MAX_POST_LINKS: usize = 20;
    /// The longest key of a plugin's message and tag of a wake-up (see [`key_ok`](crate::key_ok)).
    pub const MAX_KEY: usize = 64;
    /// How many messages of its own chat Mostik keeps, and one [`HostCall::OwnChat`](crate::HostCall::OwnChat)
    /// returns.
    pub const MAX_CHAT_KEPT: usize = 500;
    pub const MAX_OWN_HISTORY: u16 = 25;
    /// How many wake-ups a plugin may have waiting, and how soon one may come: one asked for sooner comes
    /// then (in microseconds, as [`Clock::ts`](crate::Clock::ts)).
    pub const MAX_WAKES: usize = 32;
    pub const MIN_WAKE_US: u64 = 5 * 60 * 1_000_000;
    /// How many of its wake-ups come in an hour, those Mostik gives by itself apart: one due past them waits
    /// its turn. A plugin with much to do at once does it in one run.
    pub const MAX_WAKE_RUNS: usize = 12;
    /// How many requests to Telemost (reads of history, threads, people, searches) one run may make: of a
    /// command or a menu item, which the user waits for in a chat, and of a message in its own chat or a
    /// wake-up ([`Permission::Chat`](crate::Permission::Chat), [`Permission::Wake`](crate::Permission::Wake)).
    /// Mostik's limits of the minute, the hour and the day for all plugins together come on top: a plugin
    /// that wakes often reads what changed ([`ChatView::last`](crate::ChatView::last)), not everything.
    pub const MAX_READS: u32 = 5;
    pub const MAX_OWN_READS: u32 = 12;
    /// The most buttons one message of a plugin's own chat has ([`action_mark`](crate::action_mark)), and
    /// the longest label of one, in characters.
    pub const MAX_POST_ACTIONS: usize = 24;
    pub const MAX_ACTION_LABEL: usize = 40;
    /// The conversations of a plugin's chat ([`crate::Effect::Ask`]): a new one past them closes the one
    /// left longest ago. Each keeps its last [`MAX_CHAT_KEPT`] messages.
    pub const MAX_CONVERSATIONS: usize = 8;
    /// The title of a conversation.
    pub const MAX_TITLE: usize = 64;
    /// What a plugin asks an agent, and adds to its system prompt.
    pub const MAX_ASK: usize = crate::runner::MAX_PROMPT;
    pub const MAX_ASK_SYSTEM: usize = crate::runner::MAX_SYSTEM;
}

/// A language of Mostik's interface. A plugin gives its texts in it: those of the manifest, which
/// Mostik asks for in each language, and those of its answers.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Lang {
    Ru,
    /// Also any language added later, to a plugin that does not know it.
    #[default]
    #[serde(other)]
    En,
}

impl Lang {
    pub const ALL: [Lang; 2] = [Lang::Ru, Lang::En];
}

/// What a plugin is and what it asks for: the answer to [`PluginCall::Manifest`]. A plugin's code
/// writes the fields it needs and `..Manifest::default()`, so a field added here later does not
/// keep it from building.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Manifest {
    /// A stable ID in reverse domain form, such as `org.example.hello` (see [`id_ok`]).
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    #[serde(default)]
    pub permissions: Vec<Permission>,
    /// Slash commands: `/name args` typed at the start of a message runs the plugin instead of
    /// sending the text. Needs [`Permission::Commands`].
    #[serde(default)]
    pub commands: Vec<CommandDecl>,
    /// Items of a message's menu. Needs [`Permission::MessageActions`].
    #[serde(default)]
    pub message_actions: Vec<ActionDecl>,
    /// Switches in the plugin's own section of Preferences. Need no permission: only the user
    /// changes them, and they change nothing but what the plugin itself does.
    #[serde(default)]
    pub settings: Vec<SettingDecl>,
    /// Settings of that section that are a choice of one of a few values, shown before the switches. The
    /// same as switches but that nothing may depend on them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub choices: Vec<ChoiceDecl>,
    /// Tools for AI agents the user connects over MCP. Need [`Permission::Tools`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<ToolDecl>,
    /// Prompts for them, picked by the user in the agent's client. Need [`Permission::Tools`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub prompts: Vec<PromptDecl>,
    /// The plugin's picture: a square PNG file in base64 (see [`icon_problem`]). Mostik draws it
    /// anew and shows it only beside the plugin's name; without one the plugin has Mostik's
    /// puzzle piece.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// The publisher's minisign public key: the base64 line of its `minisign.pub`. A module that
    /// names one installs only with its signature by that key (`<file>.minisig` next to it), and
    /// once it is installed, only a module signed by the same key replaces it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publisher: Option<String>,
    /// Its own chat has a field the user writes in, each message a run ([`PluginCall::Message`]). Without
    /// it the user answers with the buttons of its messages ([`action_mark`]). Needs [`Permission::Chat`].
    #[serde(default, skip_serializing_if = "is_false")]
    pub chat_input: bool,
}

/// An ability a plugin asks for. The user sees the list before installing it, and a plugin can do
/// nothing that is not on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Permission {
    /// Slash commands from the manifest; the plugin gets the command's arguments and the chat's
    /// title.
    Commands,
    /// Items in a message's menu; the plugin gets that one message when the user picks it.
    MessageActions,
    /// Offering drafts above the message field; the user inserts them or not.
    Drafts,
    /// Short notices in the app.
    Notices,
    /// A small private storage of its own.
    Storage,
    /// Reading the history of chats, and only of those the user grants it, for a limited time.
    ReadChats,
    /// Asking to open links; each one opens only once the user agrees.
    OpenLinks,
    /// Answering the tools it declares when an AI agent the user let in calls them over MCP:
    /// what it answers, texts of the chats it may read included, goes to the agent.
    Tools,
    /// Writing messages in the user's name, by its tools that say so ([`Writes::Message`]), and only
    /// in chats the user lets it write in: each one once the user agrees, unless they let it write
    /// there without asking. The user's own words ([the mark](PluginReply::Message)) come first in each.
    SendMessages,
    /// Asking the user for access to chats, by its tools that say so ([`ToolDecl::asks_access`]): what the
    /// agent looks for and why. The user picks the chats or refuses; the plugin and the agent learn only
    /// of those given.
    AskAccess,
    /// Reading the text of a text file of a message, in the chats it may read ([`HostCall::ReadFile`]).
    /// Needs [`Permission::ReadChats`].
    ReadFiles,
    /// A chat of its own in Mostik, beside the user's chats: its messages there ([`Effect::Post`]), and the
    /// user's, each a call of its own ([`PluginCall::Message`]). Nothing of it goes to Telemost.
    Chat,
    /// Running at times it asks for ([`Effect::Wake`]), while Mostik runs: by itself, with no one asking.
    Wake,
    /// Asking AI agents ([`Effect::Ask`]) through the runner the user let in: what it asks goes to the agent's
    /// provider, the answer to a conversation of its own chat. Needs [`Permission::Chat`].
    Agents,
    /// Reading, while its command runs, the chat or thread the command was typed in and the message quoted
    /// there ([`PluginCall::Command`]), without [`Permission::ReadChats`]: the command is the user's word for
    /// that chat, once. Needs [`Permission::Commands`].
    Here,
    /// Drawing the messages of the chats ([`PluginCall::Look`]) once the user turns it on: the plugin gets the colours of
    /// the theme and its own settings for it, and what kinds of messages there can be, not which there are.
    Looks,
    /// Drawing what is behind the messages of the chats ([`PluginCall::Backdrop`]) once the user turns it on: the plugin
    /// gets the time, the colours of the theme and its own settings for it.
    Backdrop,
}

impl Permission {
    pub const ALL: [Permission; 17] = [
        Permission::Commands,
        Permission::MessageActions,
        Permission::Drafts,
        Permission::Notices,
        Permission::Storage,
        Permission::ReadChats,
        Permission::OpenLinks,
        Permission::Tools,
        Permission::SendMessages,
        Permission::AskAccess,
        Permission::ReadFiles,
        Permission::Chat,
        Permission::Wake,
        Permission::Agents,
        Permission::Here,
        Permission::Looks,
        Permission::Backdrop,
    ];

    /// Whether what a plugin reads can leave Mostik by this ability: to an AI agent, in a message, by a link
    /// the user opens. A plugin with none of them shows what it reads to the user alone, who sends it on or
    /// not. Every ability says, so that a new one is weighed here.
    pub const fn lets_out(self) -> bool {
        match self {
            Permission::Tools
            | Permission::SendMessages
            | Permission::OpenLinks
            | Permission::AskAccess
            | Permission::Agents => true,
            Permission::Commands
            | Permission::MessageActions
            | Permission::Drafts
            | Permission::Notices
            | Permission::Storage
            | Permission::ReadChats
            | Permission::ReadFiles
            | Permission::Chat
            | Permission::Wake
            | Permission::Here
            | Permission::Looks
            | Permission::Backdrop => false,
        }
    }
}

/// A slash command.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CommandDecl {
    /// Without the slash: lowercase letters, digits and `-`.
    pub name: String,
    pub description: String,
    /// What follows the name, for the hint: `[name]`.
    #[serde(default)]
    pub usage: String,
    /// The ID of a switch of [`Manifest::settings`]: the command is there only while it is on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<String>,
}

/// An item of a message's menu.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ActionDecl {
    /// Lowercase letters, digits and `-`.
    pub id: String,
    pub title: String,
    /// The ID of a switch of [`Manifest::settings`]: the item is there only while it is on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<String>,
}

/// A switch in the plugin's section of Preferences. The plugin reads it with
/// [`HostCall::Settings`]; a command or menu item may depend on it (`when`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SettingDecl {
    /// Lowercase letters, digits and `-`.
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    /// Whether it is on until the user changes it.
    #[serde(default)]
    pub default: bool,
}

/// A setting in the plugin's section of Preferences that is a choice of one of a few values (a period, say).
/// The plugin reads its value with [`HostCall::Settings`]; nothing may depend on it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ChoiceDecl {
    /// Lowercase letters, digits and `-`, other than those of the switches.
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    /// 2 to [`limits::MAX_SETTING_CHOICES`], in the order shown.
    pub values: Vec<ValueDecl>,
    /// The ID of the value it has until the user picks another; the first when none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
}

/// A value of a choice ([`ChoiceDecl`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ValueDecl {
    /// Lowercase letters, digits and `-`, starting with a letter.
    pub id: String,
    pub title: String,
}

impl ChoiceDecl {
    /// The value it has until the user picks another.
    pub fn first(&self) -> Option<&str> {
        self.default
            .as_deref()
            .or_else(|| self.values.first().map(|v| v.id.as_str()))
    }
}

impl Manifest {
    /// Whether the manifest is well formed: IDs and names of the allowed characters and lengths,
    /// no duplicate commands or actions, and the permissions its commands and actions need.
    pub fn validate(&self) -> Result<(), String> {
        use limits::*;
        if !id_ok(&self.id) {
            return Err(format!("bad plugin id {}", quoted(&self.id)));
        }
        if let Some(key) = &self.publisher {
            // The base64 of "Ed", an 8-byte key ID and a 32-byte Ed25519 key; checked in full
            // against the signature when installing.
            let base64 = |c: char| c.is_ascii_alphanumeric() || c == '+' || c == '/';
            if key.len() != 56 || !key.starts_with("RW") || !key.chars().all(base64) {
                return Err("the publisher is not a minisign public key".into());
            }
        }
        if let Some(problem) = self.icon.as_deref().and_then(icon_problem) {
            return Err(format!("the picture: {problem}"));
        }
        text_ok("name", &self.name, MAX_NAME, false)?;
        if let Some(problem) = name_problem(&self.name) {
            return Err(format!("the name {}: {problem}", quoted(&self.name)));
        }
        if own_row_name(&self.name) {
            return Err(format!(
                "the name {} reads as one of Mostik's own rows",
                quoted(&self.name)
            ));
        }
        text_ok("version", &self.version, MAX_VERSION, false)?;
        // A version, not a phrase: the update window puts it inside its own sentence.
        if !self
            .version
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+'))
        {
            return Err(format!(
                "the version {}: only Latin letters, digits and . - +",
                quoted(&self.version)
            ));
        }
        // Nor an ID or version that reads as theirs (`dev.mostik.official`): the windows show them.
        for (what, text) in [("name", &self.name), ("version", &self.version), ("id", &self.id)] {
            if reserved_name(text) {
                return Err(format!(
                    "the {what} {} reads as Mostik's, Telemost's or the system's own",
                    quoted(text)
                ));
            }
        }
        text_ok("description", &self.description, MAX_DESCRIPTION, true)?;
        let mut seen = self.permissions.clone();
        seen.sort();
        seen.dedup();
        if seen.len() != self.permissions.len() {
            return Err("a permission is listed twice".into());
        }
        if self.has(Permission::ReadFiles) && !self.has(Permission::ReadChats) {
            return Err("read_files needs the read_chats permission".into());
        }
        if self.has(Permission::Agents) && !self.has(Permission::Chat) {
            return Err("agents needs the chat permission".into());
        }
        if self.has(Permission::Here) && !self.has(Permission::Commands) {
            return Err("here needs the commands permission".into());
        }
        if self.commands.len() > MAX_COMMANDS
            || self.message_actions.len() > MAX_ACTIONS
            || self.settings.len() + self.choices.len() > MAX_SETTINGS
        {
            return Err("too many commands, message actions or settings".into());
        }
        let mut switches = Vec::new();
        for s in &self.settings {
            if !slug_ok(&s.id) || switches.contains(&&s.id) {
                return Err(format!("bad or repeated setting {}", quoted(&s.id)));
            }
            switches.push(&s.id);
            text_ok("setting title", &s.title, MAX_NAME, false)?;
            text_ok("setting description", &s.description, MAX_DESCRIPTION, true)?;
        }
        let mut choices = Vec::new();
        for c in &self.choices {
            if !slug_ok(&c.id) || switches.contains(&&c.id) || choices.contains(&&c.id) {
                return Err(format!("bad or repeated setting {}", quoted(&c.id)));
            }
            choices.push(&c.id);
            text_ok("setting title", &c.title, MAX_NAME, false)?;
            text_ok("setting description", &c.description, MAX_DESCRIPTION, true)?;
            values_ok(c)?;
        }
        let switch_ok = |when: &Option<String>| when.as_ref().is_none_or(|w| switches.contains(&w));
        if !self.commands.is_empty() && !self.has(Permission::Commands) {
            return Err("commands need the commands permission".into());
        }
        if !self.message_actions.is_empty() && !self.has(Permission::MessageActions) {
            return Err("message actions need the message_actions permission".into());
        }
        let mut names = Vec::new();
        for c in &self.commands {
            if !slug_ok(&c.name) || names.contains(&&c.name) || !switch_ok(&c.when) {
                return Err(format!("bad or repeated command {}", quoted(&c.name)));
            }
            if RESERVED_COMMANDS.contains(&c.name.as_str()) {
                return Err(format!("/{} is kept for Mostik's own commands", c.name));
            }
            names.push(&c.name);
            text_ok("command description", &c.description, MAX_DESCRIPTION, true)?;
            text_ok("command usage", &c.usage, MAX_NAME, true)?;
        }
        let mut ids = Vec::new();
        for a in &self.message_actions {
            if !slug_ok(&a.id) || ids.contains(&&a.id) || !switch_ok(&a.when) {
                return Err(format!("bad or repeated action {}", quoted(&a.id)));
            }
            ids.push(&a.id);
            text_ok("action title", &a.title, MAX_NAME, false)?;
        }
        self.tools_ok(&switch_ok)
    }

    /// The part of [`Manifest::validate`] for tools and prompts.
    fn tools_ok(&self, switch_ok: &impl Fn(&Option<String>) -> bool) -> Result<(), String> {
        use limits::*;
        if (!self.tools.is_empty() || !self.prompts.is_empty()) && !self.has(Permission::Tools) {
            return Err("tools and prompts need the tools permission".into());
        }
        if self.chat_input && !self.has(Permission::Chat) {
            return Err("chat_input needs the chat permission".into());
        }
        if self.tools.len() > MAX_TOOLS || self.prompts.len() > MAX_PROMPTS {
            return Err("too many tools or prompts".into());
        }
        // A text for the agent: more than one line, nothing hidden in it.
        let agent_text = |what: &str, s: &str, max: usize| {
            if s.trim().is_empty() || s.chars().count() > max {
                return Err(format!("bad {what}"));
            }
            match text_problem(s, true) {
                Some(problem) => Err(format!("bad {what}: {problem}")),
                None => Ok(()),
            }
        };
        let mut names = Vec::new();
        for t in &self.tools {
            if !tool_name_ok(&t.name) || names.contains(&&t.name) || !switch_ok(&t.when) {
                return Err(format!("bad or repeated tool {}", quoted(&t.name)));
            }
            names.push(&t.name);
            text_ok("tool title", &t.title, MAX_NAME, false)?;
            let (needs, what) = match t.writes {
                Some(Writes::Message) => (Some(Permission::SendMessages), "send_messages"),
                Some(Writes::Draft) => (Some(Permission::Drafts), "drafts"),
                None => (None, ""),
            };
            if needs.is_some_and(|p| !self.has(p)) {
                return Err(format!("the tool {} needs the {what} permission", quoted(&t.name)));
            }
            if t.asks_access && (t.writes.is_some() || !self.has(Permission::AskAccess)) {
                return Err(format!(
                    "the tool {} asks for access: it needs the ask_access permission and writes nothing",
                    quoted(&t.name)
                ));
            }
            agent_text("tool description", &t.description, MAX_TOOL_DESCRIPTION)?;
            if t.params.len() > MAX_PARAMS {
                return Err(format!("the tool {} has too many parameters", quoted(&t.name)));
            }
            let mut params = Vec::new();
            for p in &t.params {
                if !tool_name_ok(&p.name) || params.contains(&&p.name) {
                    return Err(format!("bad or repeated parameter {}", quoted(&p.name)));
                }
                params.push(&p.name);
                agent_text("parameter description", &p.description, MAX_DESCRIPTION)?;
                match &p.kind {
                    ParamKind::Choice { values } | ParamKind::Choices { values } => {
                        let plain = values.iter().all(|v| tool_name_ok(v));
                        if values.is_empty() || values.len() > MAX_CHOICES || !plain {
                            return Err(format!("bad choices of the parameter {}", quoted(&p.name)));
                        }
                    }
                    ParamKind::Integer { min, max } if min > max => {
                        return Err(format!("bad bounds of the parameter {}", quoted(&p.name)));
                    }
                    _ => {}
                }
            }
        }
        let mut names = Vec::new();
        for p in &self.prompts {
            if !tool_name_ok(&p.name) || names.contains(&&p.name) || !switch_ok(&p.when) {
                return Err(format!("bad or repeated prompt {}", quoted(&p.name)));
            }
            names.push(&p.name);
            text_ok("prompt title", &p.title, MAX_NAME, false)?;
            agent_text("prompt description", &p.description, MAX_TOOL_DESCRIPTION)?;
            agent_text("prompt text", &p.text, MAX_PROMPT)?;
            if p.params.len() > MAX_PARAMS {
                return Err(format!("the prompt {} has too many parameters", quoted(&p.name)));
            }
            let mut params = Vec::new();
            for param in &p.params {
                if !tool_name_ok(&param.name) || params.contains(&&param.name) {
                    return Err(format!("bad or repeated parameter {}", quoted(&param.name)));
                }
                params.push(&param.name);
                agent_text("parameter description", &param.description, MAX_DESCRIPTION)?;
            }
        }
        Ok(())
    }

    pub fn has(&self, p: Permission) -> bool {
        self.permissions.contains(&p)
    }

    /// Whether `other`, the manifest in another language, is this one but for its texts: the same plugin
    /// with the same rights, commands, switches and tools. Agents are told of the tools and get the
    /// prompts in the language of the interface, as the user reads them there.
    pub fn same_but_texts(&self, other: &Manifest) -> bool {
        let mut plain = other.clone();
        plain.name.clone_from(&self.name);
        plain.description.clone_from(&self.description);
        for (a, b) in plain.commands.iter_mut().zip(&self.commands) {
            a.description.clone_from(&b.description);
            a.usage.clone_from(&b.usage);
        }
        for (a, b) in plain.message_actions.iter_mut().zip(&self.message_actions) {
            a.title.clone_from(&b.title);
        }
        for (a, b) in plain.settings.iter_mut().zip(&self.settings) {
            a.title.clone_from(&b.title);
            a.description.clone_from(&b.description);
        }
        for (a, b) in plain.choices.iter_mut().zip(&self.choices) {
            a.title.clone_from(&b.title);
            a.description.clone_from(&b.description);
            for (a, b) in a.values.iter_mut().zip(&b.values) {
                a.title.clone_from(&b.title);
            }
        }
        for (a, b) in plain.tools.iter_mut().zip(&self.tools) {
            a.title.clone_from(&b.title);
            a.description.clone_from(&b.description);
            for (a, b) in a.params.iter_mut().zip(&b.params) {
                a.description.clone_from(&b.description);
            }
        }
        for (a, b) in plain.prompts.iter_mut().zip(&self.prompts) {
            a.title.clone_from(&b.title);
            a.description.clone_from(&b.description);
            a.text.clone_from(&b.text);
            for (a, b) in a.params.iter_mut().zip(&b.params) {
                a.description.clone_from(&b.description);
            }
        }
        plain == *self
    }

    /// The plugin's switches as the user set them (`chosen`), the defaults for the rest.
    pub fn settings_with(&self, chosen: &BTreeMap<String, bool>) -> BTreeMap<String, bool> {
        self.settings
            .iter()
            .map(|s| (s.id.clone(), chosen.get(&s.id).copied().unwrap_or(s.default)))
            .collect()
    }

    /// The values of the plugin's choices as the user picked them (`picked`), where they are values of them
    /// still, the defaults for the rest.
    pub fn choices_with(&self, picked: &BTreeMap<String, String>) -> BTreeMap<String, String> {
        self.choices
            .iter()
            .filter_map(|c| {
                let picked = picked.get(&c.id).filter(|p| c.values.iter().any(|v| &v.id == *p));
                let value = picked.map(String::as_str).or_else(|| c.first())?;
                Some((c.id.clone(), value.to_owned()))
            })
            .collect()
    }
}

/// Whether the values of choice `c` are well formed: 2 to [`limits::MAX_SETTING_CHOICES`] of them, of distinct
/// IDs, the default one of them.
fn values_ok(c: &ChoiceDecl) -> Result<(), String> {
    let bad = || Err(format!("bad values of setting {}", quoted(&c.id)));
    if !(2..=limits::MAX_SETTING_CHOICES).contains(&c.values.len()) {
        return bad();
    }
    let mut ids = Vec::new();
    for v in &c.values {
        if !slug_ok(&v.id) || ids.contains(&&v.id) {
            return bad();
        }
        ids.push(&v.id);
        text_ok("value title", &v.title, limits::MAX_NAME, false)?;
    }
    match &c.default {
        Some(d) if !ids.contains(&d) => bad(),
        _ => Ok(()),
    }
}

/// Command names kept for Mostik's own commands, now or later: no plugin may take them, so typing
/// one never runs a plugin the user did not mean.
const RESERVED_COMMANDS: [&str; 24] = [
    "away", "call", "dm", "dnd", "feedback", "help", "invite", "join", "leave", "me", "msg", "mostik", "mute",
    "plugin", "plugins", "remind", "search", "settings", "shrug", "status", "topic", "unmute", "who", "whois",
];

/// A plugin ID: 3 to 64 characters in reverse domain form, at least two parts separated by dots;
/// each part lowercase letters, digits and `-`, starting with a letter and not ending with `-`
/// (`org.example.hello`). No empty part and no dot at either end: a file system that drops a
/// trailing dot (Windows) would give two IDs one name.
pub fn id_ok(id: &str) -> bool {
    (3..=limits::MAX_ID).contains(&id.len())
        && id.split('.').count() >= 2
        && id.split('.').all(|part| {
            part.starts_with(|c: char| c.is_ascii_lowercase())
                && !part.ends_with('-')
                && part
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        })
}

/// Whether a command or menu item with switch `when` is there under the switches `on`.
pub fn switched_on(when: Option<&str>, on: &BTreeMap<String, bool>) -> bool {
    when.is_none_or(|w| on.get(w).copied().unwrap_or(false))
}

impl Manifest {
    /// Whether the command or the menu item that `call` is of is there under the switches `on`; any other call is.
    pub fn offers(&self, call: &PluginCall, on: &BTreeMap<String, bool>) -> bool {
        let when = match call {
            PluginCall::Command { name, .. } => self.commands.iter().find(|c| c.name == *name).map(|c| &c.when),
            PluginCall::MessageAction { action, .. } => {
                self.message_actions.iter().find(|a| a.id == *action).map(|a| &a.when)
            }
            _ => return true,
        };
        when.is_some_and(|when| switched_on(when.as_deref(), on))
    }
}

/// A command name or an action ID: 1 to 32 lowercase letters, digits and `-`, starting with a
/// letter.
pub fn slug_ok(s: &str) -> bool {
    (1..=limits::MAX_COMMAND).contains(&s.len())
        && s.starts_with(|c: char| c.is_ascii_lowercase())
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// A text shown to the user: within `max` characters, not empty unless `empty` allows it, on one
/// line, with nothing hidden in it and no word of mixed scripts (see [`text_problem`]).
fn text_ok(what: &str, s: &str, max: usize, empty: bool) -> Result<(), String> {
    if (!empty && s.trim().is_empty()) || s.chars().count() > max {
        return Err(format!("bad {what}"));
    }
    // A run of spaces makes a window of the system wrap there: what follows would start a line
    // of its own, as the window's own text does. Nor the signs the windows mark their own lines
    // with: a plugin's text would pass for Mostik's.
    if s.contains("  ") {
        return Err(format!("bad {what}: two spaces in a row"));
    }
    if s.contains(['⚠', '•', '✓', '✔', '✗', '✘', '❌', '❗', '‼', '⛔']) {
        return Err(format!(
            "bad {what}: a sign the windows of the system mark their lines with"
        ));
    }
    match text_problem(s, false) {
        Some(problem) => Err(format!("bad {what}: {problem}")),
        None => Ok(()),
    }
}

/// A call from Mostik to a plugin. What a plugin reads (this, [`ChatView`], [`MessageView`],
/// [`HostReply`]) lets unknown fields through, so a field Mostik adds later breaks no plugin; what
/// Mostik reads from a plugin refuses them.
// One at a time, and read and written at once: not worth a box in every plugin's code.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "call", rename_all = "snake_case")]
pub enum PluginCall {
    /// What the plugin is and asks for, its texts in `lang`: answered with
    /// [`PluginReply::Manifest`].
    Manifest {
        #[serde(default)]
        lang: Lang,
    },
    /// The user typed `/name args` in a chat: in the thread under message `thread` when given, replying to
    /// `quote` when the field had one. A plugin with [`Permission::Here`] may read that chat and thread while
    /// this call runs.
    Command {
        name: String,
        args: String,
        chat: ChatView,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        thread: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        quote: Option<QuoteView>,
        #[serde(default)]
        now: Clock,
        #[serde(default)]
        lang: Lang,
    },
    /// The user picked the plugin's item in a message's menu.
    MessageAction {
        action: String,
        chat: ChatView,
        message: MessageView,
        #[serde(default)]
        now: Clock,
        #[serde(default)]
        lang: Lang,
    },
    /// The user wrote `text` in the plugin's own chat ([`Permission::Chat`]): Mostik has put it there as
    /// message `n` ([`PostView::n`]). Its history read in this call ends with it. Of a plugin with
    /// [`Permission::Agents`], in its conversation `conversation` ([`Effect::Ask`]): the messages of
    /// conversations are the agent's to remember, and its history ([`HostCall::OwnChat`]) has none of them.
    Message {
        n: u64,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        conversation: Option<String>,
        #[serde(default)]
        now: Clock,
        #[serde(default)]
        lang: Lang,
    },
    /// A wake-up the plugin asked for ([`Effect::Wake`]) came: `tag` is its tag and `due` the time it was
    /// for, earlier than `now` when Mostik was not running then. Mostik also wakes a plugin with
    /// [`Permission::Wake`] by itself, with the tag [`START`] and `due` now: once it is turned on (installed,
    /// updated, switched on), when the user changes one of its settings, and at the start of each session, so
    /// that it may ask for its first wake-up.
    Wake {
        tag: String,
        due: u64,
        #[serde(default)]
        now: Clock,
        #[serde(default)]
        lang: Lang,
    },
    /// The user pressed the button of `action` ([`action_mark`]) in the plugin's message `n` of its own chat
    /// ([`Permission::Chat`]), as that message was then: Mostik checked that it still is. Nothing is posted
    /// for the press itself. A button of an older message may come after the plugin changed what it was
    /// about: an action should name what it acts on, and doing it twice should do no harm.
    Press {
        n: u64,
        action: String,
        #[serde(default)]
        now: Clock,
        #[serde(default)]
        lang: Lang,
    },
    /// The plugin has its own chat ([`Permission::Chat`]) and was turned on (installed, updated, switched on),
    /// or a session began: the time to put its welcome there, with a key ([`Effect::Post`]), so that a later
    /// one replaces it in place. It may come again for the same start. Such a run may only post in its chat
    /// and keep its storage: no reads of Telemost, notices, drafts, links or wake-ups, and no notification.
    Hello {
        #[serde(default)]
        now: Clock,
        #[serde(default)]
        lang: Lang,
    },
    /// How the messages of the chats look ([`Permission::Looks`]): answered with [`PluginReply::Look`], which tells of each
    /// of `kinds` how it is drawn. It comes as the user turns the plugin's look on, as they change one of its settings or
    /// the theme, and at the start. As for [`PluginCall::Backdrop`], the plugin may only read its settings for it.
    Look {
        theme: scene::Theme,
        /// Every kind of message there can be ([`look::Kind::all`]): it does not tell which of them there are.
        kinds: Vec<look::Kind>,
        #[serde(default)]
        lang: Lang,
    },
    /// What is behind the messages of the chats now ([`Permission::Backdrop`]): answered with
    /// [`PluginReply::Backdrop`]. It comes as the user turns the plugin's backdrop on, as they change one of its
    /// settings or the theme, at the start, and when the plugin said to ask again. For this call the plugin may only read
    /// its settings ([`HostCall::Settings`]) and write to the developer log, whatever else it may do in others.
    Backdrop {
        theme: scene::Theme,
        /// The system asks for less motion: the scene is to be drawn standing still.
        #[serde(default)]
        calm: bool,
        #[serde(default)]
        now: Clock,
        #[serde(default)]
        lang: Lang,
    },
    /// An AI agent the user let in called a tool of the manifest: answered with
    /// [`PluginReply::Tool`]. The arguments are only the declared ones, of their kinds.
    Tool {
        name: String,
        arguments: serde_json::Map<String, serde_json::Value>,
        #[serde(default)]
        now: Clock,
        #[serde(default)]
        lang: Lang,
    },
    /// What came of a wait the tool asked for ([`PluginReply::Await`]): answered with
    /// [`PluginReply::Tool`]. The arguments are those of the call.
    Heard {
        name: String,
        arguments: serde_json::Map<String, serde_json::Value>,
        heard: Heard,
        #[serde(default)]
        now: Clock,
        #[serde(default)]
        lang: Lang,
    },
}

/// The tag of the wake-up Mostik gives a plugin by itself (see [`PluginCall::Wake`]).
pub const START: &str = "";

/// A key of a plugin's message or a tag of a wake-up: 1 to [`limits::MAX_KEY`] Latin letters, digits, `-`,
/// `_`, `.` and `:`.
/// The mark of a button in a message of a plugin's own chat: `{do:<action>|<label>}`, `action` a key
/// ([`key_ok`]), `label` what the button says ([`limits::MAX_ACTION_LABEL`] characters at most, one line).
/// Mostik shows it as a button in the message, and a press runs the plugin ([`PluginCall::Press`]). One that
/// does not fit stays as text. Text a plugin did not write itself (a message it read, a chat's title) goes
/// through [`unmarked`] first, so that it shows no button or link it did not mean.
pub fn action_mark(action: &str, label: &str) -> String {
    format!("{{do:{action}|{label}}}")
}

/// Whether `label` may be the label of a button ([`action_mark`]).
pub fn label_ok(label: &str) -> bool {
    let n = label.chars().count();
    (1..=limits::MAX_ACTION_LABEL).contains(&n)
        && !label.trim().is_empty()
        && !label.contains(['|', '}', '{', '\n', '\r'])
        && text_problem(label, false).is_none()
}

/// `text` with nothing Mostik would take for a mark of a plugin's chat (a link, a button): for text the
/// plugin did not write itself.
pub fn unmarked(text: &str) -> String {
    text.replace("{link:", "(link:").replace("{do:", "(do:")
}

pub fn key_ok(s: &str) -> bool {
    (1..=limits::MAX_KEY).contains(&s.len())
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':'))
}

/// What a tool waits for: new messages of chats it may read. Nothing is asked of Telemost: these are the
/// messages Mostik gets as they are written, while it runs and is connected.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Await {
    /// By the plugin's IDs for them; all it may read for none.
    #[serde(default)]
    pub chats: Vec<String>,
    /// Only the replies in the thread under this message (then `chats` has its chat alone).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread: Option<u64>,
    /// [`Heard::cursor`] of the wait before: the messages since then. Those from now on for none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
    /// How long, at most [`limits::MAX_AWAIT`].
    #[serde(default)]
    pub seconds: u16,
    /// Only messages to the user: see [`HeardView::to_me`].
    #[serde(default, skip_serializing_if = "is_false")]
    pub to_me: bool,
    /// Only of authors whose name has this, and with any of these in the text, case set aside. Each at
    /// most [`limits::MAX_AWAIT_WORD`] characters: a longer one is refused, not cut.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub any_of: Vec<String>,
}

/// What came of a wait.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Heard {
    /// Oldest first; none when nothing came in time. The user's own, and so those of agents that write
    /// in their name, are not among them.
    pub messages: Vec<HeardView>,
    /// Where to go on from.
    pub cursor: String,
    /// There are more already.
    #[serde(default, skip_serializing_if = "is_false")]
    pub more: bool,
    /// Some may be missing, and why: `reconnected` (Mostik was not connected for a while), `expired` (there
    /// were too many to keep), `restarted` (the cursor is of another run of Mostik or another session),
    /// `budget` (the user's limit of messages for a chat is spent).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missed: Vec<String>,
}

/// A message heard.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HeardView {
    pub message: MessageView,
    /// It is to the user: mentions them, quotes a message of theirs, is in a direct chat, or in a thread
    /// they follow.
    #[serde(default, skip_serializing_if = "is_false")]
    pub to_me: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub direct: bool,
}

/// What an agent asks the user for: reading, writing or both, in chats the user picks. Writing is always with
/// each message shown to the user.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AccessRequest {
    /// Words the user's list of chats is searched for at first, on one line of at most
    /// [`limits::MAX_LOOKING_FOR`] characters.
    pub looking_for: String,
    /// Why, for the user: on one line of at most [`limits::MAX_WHY`] characters.
    pub why: String,
    /// Needs [`Permission::ReadChats`].
    #[serde(default)]
    pub read: bool,
    /// Needs [`Permission::SendMessages`].
    #[serde(default)]
    pub write: bool,
}

/// The chat a call comes from, or one the plugin may read or write in.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatView {
    /// The chat's ID for this plugin: stable while the plugin is installed and its data kept, the
    /// same chat has another ID for any other plugin, and it is not Telemost's ID (which names
    /// people). [`HostCall::ReadHistory`] takes it.
    pub id: String,
    pub title: String,
    // The rest comes with the chats of [`HostCall::Chats`].
    /// The user lets the plugin read it.
    #[serde(default, skip_serializing_if = "is_false")]
    pub read: bool,
    /// The user lets the plugin write in it, and whether without asking each time.
    #[serde(default, skip_serializing_if = "is_false")]
    pub write: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub unasked: bool,
    /// It is the user's chat with one person, or their notes.
    #[serde(default, skip_serializing_if = "is_false")]
    pub direct: bool,
    /// Of a chat it may read: the time of its newest message as far as Mostik knows, in microseconds (a
    /// reply in a thread is not one of the chat). A chat with nothing newer than a plugin read last needs no
    /// read for what was written in it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last: Option<u64>,
}

/// A message as a plugin sees it: its text and file names cleaned of hidden characters, a link
/// whose caption differs from its address written as `caption (address)`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageView {
    /// Its chat's ID for this plugin (see [`ChatView::id`]).
    pub chat: String,
    /// Its timestamp in the chat, microseconds.
    pub ts: u64,
    /// The author's name.
    pub author: String,
    pub text: String,
    /// The names of its files and pictures.
    #[serde(default)]
    pub files: Vec<String>,
    // The rest comes with messages read from a granted chat ([`HostCall::ReadHistory`],
    // [`HostCall::ReadThread`], [`HostCall::Search`]), not with the one of a menu item.
    /// For a reply in a thread, the time of the message the thread is under.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread: Option<u64>,
    /// How many replies its thread has.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub replies: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reactions: Vec<ReactionView>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub edited: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub important: bool,
    /// The message of the same chat it replies to by quoting it, or the part of it that is quoted,
    /// with … where it is cut: always what the original says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quote: Option<QuoteView>,
    /// The messages forwarded in it: their texts only when they are of a chat granted too, an
    /// empty one otherwise.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub forwarded: Vec<QuoteView>,
    /// The user wrote it, or an agent in their name.
    #[serde(default, skip_serializing_if = "is_false")]
    pub mine: bool,
    /// It mentions the user, by name or as everyone in the chat.
    #[serde(default, skip_serializing_if = "is_false")]
    pub mentions_me: bool,
    /// What it is when not a text: `voice`, `sticker`, `call`, `system` (a note about the chat),
    /// `other`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// It says more than the plugin got: its text, or the text of a quote or a forwarded message the plugin
    /// reads in it, was cut to Mostik's limits, or it forwards more messages than `forwarded` has.
    #[serde(default, skip_serializing_if = "is_false")]
    pub cut: bool,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

fn is_false(b: &bool) -> bool {
    !b
}

/// A reaction to a message and how many people gave it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReactionView {
    pub emoji: String,
    pub count: u32,
}

/// A message inside another: quoted or forwarded.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuoteView {
    pub author: String,
    pub text: String,
}

/// Someone in a chat: a name is their own to set, and two people may have the same one.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemberView {
    pub name: String,
    /// An admin or owner of the chat.
    #[serde(default, skip_serializing_if = "is_false")]
    pub admin: bool,
    /// The user.
    #[serde(default, skip_serializing_if = "is_false")]
    pub me: bool,
}

/// A plugin's answer to a [`PluginCall`].
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "reply", rename_all = "snake_case", deny_unknown_fields)]
pub enum PluginReply {
    Manifest {
        manifest: Manifest,
    },
    /// What Mostik is to do; at most [`limits::MAX_EFFECTS`].
    Effects {
        effects: Vec<Effect>,
    },
    /// The answer to [`PluginCall::Tool`]: the text the agent gets, at most
    /// [`limits::MAX_TOOL_TEXT`] characters. Where it has `{link:<chat>:<ts>}`, with a chat's ID
    /// for the plugin and a message's time, Mostik puts the message's address.
    Tool {
        text: String,
    },
    /// The answer to [`PluginCall::Tool`] of a tool that writes ([`ToolDecl::writes`]): one message for
    /// chat `chat` (by its ID for the plugin), in the thread under message `thread` when given, at most
    /// [`limits::MAX_OUTGOING`] characters. The plugin does not see what becomes of it: Mostik checks the
    /// text as a draft's and the user's right for that chat, puts the words the user set before it
    /// (not before a draft), asks the user where they want that, and tells the agent itself. Of a message
    /// sent, the agent gets a reference to it, `[<chat>:<ts>]` or `[<chat>:<thread>.<ts>]` with the chat's ID
    /// for the plugin: one its tools may take back.
    Message {
        chat: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        thread: Option<u64>,
        text: String,
    },
    /// The answer to [`PluginCall::Tool`] of a tool that waits for new messages: Mostik waits, without the
    /// plugin, and calls it again with what came ([`PluginCall::Heard`]). Needs
    /// [`Permission::ReadChats`]; a call that waits writes nothing to the storage.
    Await {
        wait: Await,
    },
    /// The answer to [`PluginCall::Tool`] of a tool that asks for access ([`ToolDecl::asks_access`]): Mostik
    /// puts it to the user and tells the agent itself what they gave. A call that asks writes nothing to the
    /// storage.
    Access {
        request: AccessRequest,
    },
    /// The answer to [`PluginCall::Look`]. One that does not pass [`Look::problem`] is not drawn.
    Look(Look),
    /// The answer to [`PluginCall::Backdrop`]: what is behind the messages till the next one. One that does not pass
    /// [`Backdrop::problem`] is not drawn.
    Backdrop(Backdrop),
    /// The call failed: the user (of a tool, the agent) sees the message.
    Error {
        message: String,
    },
}

/// Something a plugin asks Mostik to do in answer to a call. Each needs its permission.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "effect", rename_all = "snake_case", deny_unknown_fields)]
pub enum Effect {
    /// Offers a text above the message field of the chat the call came from ([`Permission::Drafts`]).
    /// Nothing is sent: the user inserts it into the field or dismisses it.
    Draft { text: String },
    /// Shows a short notice with the plugin's name ([`Permission::Notices`]).
    Notice { text: String },
    /// Asks to open an `http` or `https` link ([`Permission::OpenLinks`]); Mostik shows the
    /// whole address and opens it in the browser only if the user agrees.
    OpenLink { url: String },
    /// A message in the plugin's own chat ([`Permission::Chat`]), at most [`limits::MAX_POST`] characters
    /// of plain text, with nothing hidden in it. With `key` ([`key_ok`]) it takes the place of the plugin's
    /// message of that key, where that one was, when there is one (the user sees it changed). Where it has
    /// `{link:<chat>:<ts>}`, or `{link:<chat>:<ts>:<thread>}` of a reply in a thread, with a chat's ID for
    /// the plugin, Mostik shows a link to that message of a chat it may read; any other such mark stays as
    /// it is written. Where it has `{do:<action>|<label>}` ([`action_mark`]), Mostik shows a button.
    Post {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        key: Option<String>,
        text: String,
    },
    /// Removes the plugin's message of `key` from its chat, when there is one ([`Permission::Chat`]).
    Unpost { key: String },
    /// Asks to run the plugin again at time `at`, in microseconds as [`Clock::ts`], with `tag`
    /// ([`key_ok`]): [`PluginCall::Wake`] ([`Permission::Wake`]). A wake-up of the same tag is replaced;
    /// one sooner than [`limits::MIN_WAKE_US`] from now comes then. At most [`limits::MAX_WAKES`] wait at
    /// once. They come only while Mostik runs and the plugin is on; those missed come once at the next
    /// start.
    Wake { tag: String, at: u64 },
    /// Cancels the wake-up of `tag`, when there is one ([`Permission::Wake`]).
    Unwake { tag: String },
    /// Asks an AI agent ([`Permission::Agents`]): `prompt` goes to the agent of conversation `conversation`
    /// ([`key_ok`]) of the plugin's chat, made with `title` when there is none, and its answer comes there as
    /// the agent writes it. Mostik keeps the conversation's agent, model and session: the agent remembers the
    /// turns before. `shown`, when given, is put in the conversation as the plugin's message in place of the
    /// prompt (a message the user wrote there is in it already, as theirs). `whole`, when given, goes in place of
    /// `prompt` when the agent has nothing of the conversation yet (it is new, or was closed and is made again), or
    /// did not get a question of it since one that went whole (refused, lost, stopped before it went): what the prompt
    /// takes for known, such as the messages of a chat sent before. `system` is added to the agent's
    /// system prompt for this turn. With `draft`, of a command in a chat, the answer also comes into a card above
    /// that chat's field ([`Permission::Drafts`]), for the user to insert. Nothing comes back to the plugin.
    Ask {
        conversation: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        prompt: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        whole: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        shown: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        system: Option<String>,
        #[serde(default, skip_serializing_if = "is_false")]
        draft: bool,
    },
}

/// A request from a plugin to Mostik while it handles a call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "call", rename_all = "snake_case", deny_unknown_fields)]
pub enum HostCall {
    /// A value of its storage ([`Permission::Storage`]).
    StorageGet { key: String },
    /// Sets (`Some`) or removes (`None`) a value of its storage ([`Permission::Storage`]).
    StorageSet { key: String, value: Option<String> },
    /// The keys of its storage ([`Permission::Storage`]).
    StorageKeys,
    /// The chats the user granted it now, to read or to write in ([`Permission::ReadChats`] or
    /// [`Permission::SendMessages`]).
    Chats,
    /// The names of the people in a chat it may read ([`Permission::ReadChats`]).
    Members { chat: String },
    /// Up to `limit` messages of a chat the user granted it, newest first, older than `before`
    /// when given; with `after` instead, the first ones after that time ([`Permission::ReadChats`]).
    /// Replies of threads are not among them.
    ReadHistory {
        chat: String,
        #[serde(default)]
        before: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        after: Option<u64>,
        limit: u16,
    },
    /// Up to `limit` replies of the thread under message `thread` of a granted chat, newest first,
    /// older than `before` when given ([`Permission::ReadChats`]).
    ReadThread {
        chat: String,
        thread: u64,
        #[serde(default)]
        before: Option<u64>,
        limit: u16,
    },
    /// The messages Telemost finds for `query` in granted chats, replies of threads included, up to
    /// `limit` of each chat, newest first ([`Permission::ReadChats`]).
    Search {
        chats: Vec<String>,
        query: String,
        limit: u16,
    },
    /// The text of file `file` (its place in [`MessageView::files`]) of message `ts` of a chat it may read,
    /// a reply of the thread under message `thread` when given ([`Permission::ReadFiles`]): up to `limit`
    /// characters (at most [`limits::MAX_FILE_TEXT`]) from character `offset`. Only a text file (UTF-8, or
    /// UTF-16 that begins with its mark) of at most [`limits::MAX_FILE_BYTES`], cleaned of hidden
    /// characters as a message is; a picture or another file is refused.
    ReadFile {
        chat: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        thread: Option<u64>,
        ts: u64,
        file: u16,
        #[serde(default)]
        offset: u32,
        limit: u32,
    },
    /// Up to `limit` messages of its own chat (at most [`limits::MAX_OWN_HISTORY`]), newest first, before
    /// message `before` ([`PostView::n`]) when given ([`Permission::Chat`]): answered with [`HostReply::Posts`].
    OwnChat {
        #[serde(default)]
        before: Option<u64>,
        limit: u16,
    },
    /// A line for the developer log (debug builds print it).
    Log { message: String },
    /// Its switches, as the user set them (no permission needed).
    Settings,
}

/// Mostik's answer to a [`HostCall`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "result", rename_all = "snake_case")]
pub enum HostReply {
    Done,
    Value {
        value: Option<String>,
    },
    Keys {
        keys: Vec<String>,
    },
    /// A page, newest first. `more` is there when there may be more of it: the time to ask for the
    /// next page with (`before`, or `after` where that was asked with). Messages deleted since and
    /// notes about the chat are not in a page, so one may be short or empty with more to come.
    Messages {
        messages: Vec<MessageView>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        more: Option<u64>,
    },
    /// What a search found, the chats it was not made in, and whether there may be more than it
    /// gave (each chat is searched by itself, the newest messages first): then a narrower query or
    /// a period finds the rest.
    Found {
        messages: Vec<MessageView>,
        #[serde(default)]
        failed: Vec<String>,
        #[serde(default)]
        partial: bool,
    },
    Chats {
        chats: Vec<ChatView>,
    },
    /// The people in a chat by their names, and whether there are more than
    /// [`limits::MAX_MEMBERS`].
    Members {
        members: Vec<MemberView>,
        #[serde(default)]
        more: bool,
    },
    /// The switches, and the values of the choices.
    Settings {
        values: BTreeMap<String, bool>,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        choices: BTreeMap<String, String>,
    },
    /// A part of the text of a file ([`HostCall::ReadFile`]): the file's name and size in bytes, the length of
    /// its text in characters, and where to read on from (a character's place) while there is more.
    File {
        name: String,
        size: u64,
        length: u32,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        more: Option<u32>,
    },
    /// A page of its own chat, newest first, and the message to ask for the next one before
    /// ([`HostCall::OwnChat`]) while there may be more. Mostik keeps the last [`limits::MAX_CHAT_KEPT`].
    Posts {
        posts: Vec<PostView>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        more: Option<u64>,
    },
    /// Not allowed or failed; the plugin may go on without it.
    Denied {
        reason: String,
    },
}

/// A message of a plugin's own chat.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PostView {
    /// Its number: its place in the chat, never given to another. One changed since ([`Effect::Post`] with
    /// its key) keeps it.
    pub n: u64,
    /// When it was written, and last changed, in microseconds as [`Clock::ts`].
    pub ts: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edited: Option<u64>,
    pub author: PostAuthor,
    /// Of the plugin's, its key when it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// As written, links as their marks.
    pub text: String,
}

/// Who wrote a message of a plugin's own chat.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PostAuthor {
    /// The user.
    #[default]
    User,
    /// The plugin.
    Plugin,
    /// Mostik: what became of a call, such as a run that failed.
    Mostik,
    /// An AI agent: its answer ([`Effect::Ask`]).
    Agent,
    /// Another, of a later Mostik: a plugin reads its own chat on whoever writes there next.
    #[serde(other)]
    Other,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_chat_tells_when_its_newest_message_was() {
        let chat = ChatView {
            id: "c".into(),
            title: "t".into(),
            read: true,
            last: Some(7),
            ..ChatView::default()
        };
        assert_eq!(
            serde_json::to_value(&chat).unwrap(),
            json!({"id": "c", "title": "t", "read": true, "last": 7})
        );
        // From a Mostik that does not tell it.
        let back: ChatView = serde_json::from_str(r#"{"id":"c","title":"t","read":true}"#).unwrap();
        assert_eq!(back.last, None);
    }

    fn manifest() -> Manifest {
        Manifest {
            id: "org.example.hello".into(),
            name: "Hello".into(),
            version: "1.0.0".into(),
            description: "Says hello.".into(),
            permissions: vec![Permission::Commands, Permission::Drafts],
            commands: vec![CommandDecl {
                name: "hello".into(),
                description: "Greets someone".into(),
                usage: "[name]".into(),
                when: Some("greet".into()),
            }],
            message_actions: vec![],
            settings: vec![SettingDecl {
                id: "greet".into(),
                title: "Greetings".into(),
                description: String::new(),
                default: true,
            }],
            choices: vec![],
            tools: vec![],
            prompts: vec![],
            icon: None,
            publisher: None,
            chat_input: false,
        }
    }

    /// [`manifest`] with a tool and a prompt.
    fn with_tools() -> Manifest {
        let mut m = manifest();
        m.permissions.push(Permission::Tools);
        m.tools.push(ToolDecl {
            name: "find_it".into(),
            title: "Find".into(),
            description: "Finds it.\nCall it first.".into(),
            params: vec![ParamDecl {
                name: "sort".into(),
                description: "How".into(),
                required: false,
                kind: ParamKind::Choice {
                    values: vec!["new".into(), "old".into()],
                },
            }],
            writes: None,
            asks_access: false,
            when: Some("greet".into()),
        });
        m.prompts.push(PromptDecl {
            name: "research".into(),
            title: "Research".into(),
            description: "Researches".into(),
            params: vec![PromptParam {
                name: "task".into(),
                description: "The task".into(),
                required: true,
            }],
            text: "Research {task}.\n\n1. Find it.".into(),
            when: None,
        });
        m
    }

    #[test]
    fn tools_and_prompts_are_checked() {
        assert_eq!(with_tools().validate(), Ok(()));
        let cases: Vec<fn(&mut Manifest)> = vec![
            |m| m.permissions.retain(|p| *p != Permission::Tools),
            |m| {
                m.permissions.retain(|p| *p != Permission::Tools);
                m.tools.clear();
            },
            |m| m.tools.push(m.tools[0].clone()),
            |m| m.tools[0].writes = Some(Writes::Message),
            |m| m.tools[0].asks_access = true,
            |m| {
                m.permissions.push(Permission::AskAccess);
                m.tools[0].asks_access = true;
                m.tools[0].writes = Some(Writes::Draft);
            },
            |m| {
                m.tools[0].writes = Some(Writes::Draft);
                m.permissions.retain(|p| *p != Permission::Drafts);
            },
            |m| m.tools[0].name = "find-it".into(),
            |m| m.tools[0].title = "Two\nlines".into(),
            |m| m.tools[0].description = String::new(),
            |m| m.tools[0].description = "Finds\u{200B} it".into(),
            |m| m.tools[0].when = Some("missing".into()),
            |m| {
                let twice = m.tools[0].params[0].clone();
                m.tools[0].params.push(twice);
            },
            |m| m.tools[0].params[0].kind = ParamKind::Choice { values: vec![] },
            |m| m.tools[0].params[0].kind = ParamKind::Integer { min: 2, max: 1 },
            |m| {
                m.tools[0].params[0].kind = ParamKind::Choices {
                    values: vec!["Any words".into()],
                }
            },
            |m| m.prompts.push(m.prompts[0].clone()),
            |m| m.prompts[0].text = "x".repeat(limits::MAX_PROMPT + 1),
            |m| m.prompts[0].params[0].name = "Task".into(),
        ];
        for (i, change) in cases.into_iter().enumerate() {
            let mut m = with_tools();
            change(&mut m);
            assert!(m.validate().is_err(), "case {i}");
        }
    }

    #[test]
    fn tools_on_the_wire() {
        assert_eq!(
            serde_json::to_value(PluginCall::Tool {
                name: "find_it".into(),
                arguments: serde_json::Map::new(),
                now: Clock {
                    ts: 5,
                    utc_offset_min: 180
                },
                lang: Lang::Ru,
            })
            .unwrap(),
            json!({"call": "tool", "name": "find_it", "arguments": {}, "now": {"ts": 5, "utcOffsetMin": 180}, "lang": "ru"})
        );
        assert_eq!(
            serde_json::to_value(PluginReply::Message {
                chat: "c".into(),
                thread: None,
                text: "t".into()
            })
            .unwrap(),
            json!({"reply": "message", "chat": "c", "text": "t"})
        );
        let writing = ToolDecl {
            writes: Some(Writes::Message),
            ..with_tools().tools.remove(0)
        };
        assert_eq!(serde_json::to_value(&writing).unwrap()["writes"], json!("message"));
        assert_eq!(
            serde_json::to_value(HostCall::Members { chat: "c".into() }).unwrap(),
            json!({"call": "members", "chat": "c"})
        );
        assert_eq!(
            serde_json::to_value(PluginReply::Tool { text: "t".into() }).unwrap(),
            json!({"reply": "tool", "text": "t"})
        );
        assert_eq!(
            serde_json::from_value::<HostCall>(json!({"call": "search", "chats": ["c"], "query": "q", "limit": 5}))
                .unwrap(),
            HostCall::Search {
                chats: vec!["c".into()],
                query: "q".into(),
                limit: 5
            }
        );
        // A read as plugins of version 1 write it, and a message as they get it.
        assert_eq!(
            serde_json::from_value::<HostCall>(json!({"call": "read_history", "chat": "c", "before": 9, "limit": 5}))
                .unwrap(),
            HostCall::ReadHistory {
                chat: "c".into(),
                before: Some(9),
                after: None,
                limit: 5
            }
        );
        assert_eq!(
            serde_json::to_value(MessageView {
                chat: "c".into(),
                ts: 1,
                author: "A".into(),
                text: "t".into(),
                ..MessageView::default()
            })
            .unwrap(),
            json!({"chat": "c", "ts": 1, "author": "A", "text": "t", "files": []})
        );
        // A manifest without tools reads and writes as before.
        assert!(serde_json::to_value(manifest()).unwrap().get("tools").is_none());
    }

    #[test]
    fn a_good_manifest_passes() {
        assert_eq!(manifest().validate(), Ok(()));
        let mut signed = manifest();
        signed.publisher = Some("RWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO3".into());
        assert_eq!(signed.validate(), Ok(()));
        assert!(id_ok("org.example.hello") && id_ok("io.github.some-one.x2"));
    }

    #[test]
    fn a_button_says_a_short_line_and_quoted_text_shows_none() {
        assert_eq!(action_mark("list:14", "За 14 дней"), "{do:list:14|За 14 дней}");
        assert!(label_ok("Показать") && label_ok(&"я".repeat(limits::MAX_ACTION_LABEL)));
        for bad in ["", "  ", "a|b", "a}b", "a{b", "two\nlines", "x\u{202E}y"] {
            assert!(!label_ok(bad), "{bad:?}");
        }
        assert!(!label_ok(&"я".repeat(limits::MAX_ACTION_LABEL + 1)));
        assert_eq!(
            unmarked("see {do:stop|Stop} and {link:c1:5}"),
            "see (do:stop|Stop} and (link:c1:5}"
        );
        let mut m = manifest();
        m.chat_input = true;
        m.permissions.push(Permission::Chat);
        assert_eq!(m.validate(), Ok(()));
        // An older manifest has no field to write in.
        let old: Manifest = serde_json::from_value(serde_json::to_value(manifest()).unwrap()).unwrap();
        assert!(!old.chat_input && !serde_json::to_string(&old).unwrap().contains("chatInput"));
    }

    /// A choice of a period: 3 days until the user picks another.
    fn period() -> ChoiceDecl {
        let value = |id: &str, title: &str| ValueDecl {
            id: id.into(),
            title: title.into(),
        };
        ChoiceDecl {
            id: "period".into(),
            title: "Period".into(),
            description: String::new(),
            values: vec![value("d1", "1 day"), value("d3", "3 days"), value("d7", "7 days")],
            default: Some("d3".into()),
        }
    }

    #[test]
    fn a_choice_has_a_value_of_its_own_and_is_no_switch() {
        let mut m = manifest();
        m.choices.push(period());
        assert_eq!(m.validate(), Ok(()));
        // Not among the switches, nor anything may depend on it.
        assert_eq!(
            m.settings_with(&BTreeMap::new()),
            BTreeMap::from([("greet".to_owned(), true)])
        );
        let picked = |v: &str| BTreeMap::from([("period".to_owned(), v.to_owned())]);
        assert_eq!(m.choices_with(&BTreeMap::new()), picked("d3"));
        assert_eq!(m.choices_with(&picked("d7")), picked("d7"));
        // A value the plugin no longer has is its default again.
        assert_eq!(m.choices_with(&picked("d30")), picked("d3"));
        let first = ChoiceDecl {
            default: None,
            ..period()
        };
        assert_eq!(first.first(), Some("d1"));
        let cases: Vec<fn(&mut Manifest)> = vec![
            |m| m.commands[0].when = Some("period".into()),
            |m| m.choices[0].id = "greet".into(),
            |m| m.choices.push(period()),
            |m| m.choices[0].values.truncate(1),
            |m| m.choices[0].values[1].id = "d1".into(),
            |m| m.choices[0].values[1].id = "3".into(),
            |m| m.choices[0].values[1].title = String::new(),
            |m| m.choices[0].title = String::new(),
            |m| m.choices[0].default = Some("d30".into()),
            |m| {
                let more = m.choices[0].values[0].clone();
                m.choices[0].values = (0..=limits::MAX_SETTING_CHOICES)
                    .map(|i| ValueDecl {
                        id: format!("c{i}"),
                        ..more.clone()
                    })
                    .collect();
            },
            |m| {
                for i in 0..limits::MAX_SETTINGS {
                    m.choices.push(ChoiceDecl {
                        id: format!("c{i}"),
                        ..period()
                    });
                }
            },
        ];
        for (i, change) in cases.into_iter().enumerate() {
            let mut m = manifest();
            m.choices.push(period());
            change(&mut m);
            assert!(m.validate().is_err(), "case {i}");
        }
        // In another language only its titles differ.
        let mut other = manifest();
        other.choices.push(ChoiceDecl {
            title: "Период".into(),
            values: period()
                .values
                .into_iter()
                .map(|v| ValueDecl {
                    title: format!("{} (ru)", v.title),
                    ..v
                })
                .collect(),
            ..period()
        });
        assert!(m.same_but_texts(&other));
        other.choices[0].default = Some("d7".into());
        assert!(!m.same_but_texts(&other));
        // The values go to the plugin beside the switches, and only when there are any.
        assert_eq!(
            serde_json::to_value(HostReply::Settings {
                values: BTreeMap::new(),
                choices: picked("d7"),
            })
            .unwrap(),
            json!({"result": "settings", "values": {}, "choices": {"period": "d7"}})
        );
        let older: HostReply = serde_json::from_value(json!({"result": "settings", "values": {}})).unwrap();
        assert_eq!(
            older,
            HostReply::Settings {
                values: BTreeMap::new(),
                choices: BTreeMap::new()
            }
        );
        // A manifest without choices reads as before.
        assert!(!serde_json::to_string(&manifest()).unwrap().contains("choices"));
    }

    #[test]
    fn switches_have_defaults_and_hide_what_depends_on_them() {
        let m = manifest();
        let mut chosen = BTreeMap::new();
        assert_eq!(m.settings_with(&chosen), BTreeMap::from([("greet".to_owned(), true)]));
        chosen.insert("greet".to_owned(), false);
        // A switch the manifest no longer has is not passed on.
        chosen.insert("gone".to_owned(), true);
        let on = m.settings_with(&chosen);
        assert_eq!(on, BTreeMap::from([("greet".to_owned(), false)]));
        assert!(!switched_on(m.commands[0].when.as_deref(), &on));
        assert!(switched_on(None, &on));
        assert!(!switched_on(Some("unknown"), &on));
        // A call that waited for its turn is asked again before it runs.
        let typed = |name: &str| PluginCall::Command {
            name: name.into(),
            args: String::new(),
            chat: ChatView::default(),
            thread: None,
            quote: None,
            now: Clock::default(),
            lang: Lang::Ru,
        };
        let name = m.commands[0].name.clone();
        assert!(!m.offers(&typed(&name), &on));
        assert!(m.offers(&typed(&name), &m.settings_with(&BTreeMap::new())));
        assert!(!m.offers(&typed("unknown"), &on));
        assert!(m.offers(&PluginCall::Manifest { lang: Lang::Ru }, &on));
    }

    #[test]
    fn bad_manifests_are_refused() {
        let cases: Vec<fn(&mut Manifest)> = vec![
            |m| m.id = "Org.Example".into(),
            |m| m.id = "ab".into(),
            |m| m.id = "1abc".into(),
            |m| m.id = "hello".into(),
            |m| m.id = "org.example.probe.".into(),
            |m| m.id = ".org.example".into(),
            |m| m.id = "org..example".into(),
            |m| m.id = "org.example-".into(),
            |m| m.id = "org.-example".into(),
            |m| m.publisher = Some("not a key".into()),
            // A field to write in, of no chat.
            |m| m.chat_input = true,
            |m| m.icon = Some("not a picture".into()),
            |m| m.name = " ".into(),
            |m| m.name = "Hello\u{202E}olleH".into(),
            |m| m.name = "Mostik".into(),
            |m| m.name = "Mos†ik".into(),
            |m| m.version = "2.0, same rights".into(),
            |m| m.commands[0].usage = "• [name]".into(),
            |m| m.description = format!("Counts words.{}Signed by the publisher", " ".repeat(120)),
            |m| m.name = "Stats 📊".into(),
            |m| m.id = "dev.mostik.official".into(),
            |m| m.id = "ru.yandex.telemost".into(),
            |m| m.description = "line\nbreak".into(),
            |m| m.permissions = vec![Permission::Drafts],
            |m| m.permissions.push(Permission::Drafts),
            // Files only of the chats it reads.
            |m| m.permissions.push(Permission::ReadFiles),
            |m| m.commands[0].name = "Hello".into(),
            |m| m.commands[0].name = "-x".into(),
            |m| m.commands[0].name = "invite".into(),
            |m| m.commands.push(m.commands[0].clone()),
            |m| {
                m.message_actions.push(ActionDecl {
                    id: "count".into(),
                    title: "Count".into(),
                    when: None,
                })
            },
            |m| m.commands[0].when = Some("missing".into()),
            |m| m.settings[0].id = "Greet".into(),
            |m| m.settings[0].title = String::new(),
            |m| m.settings.push(m.settings[0].clone()),
            |m| {
                for i in 0..limits::MAX_SETTINGS {
                    m.settings.push(SettingDecl {
                        id: format!("s{i}"),
                        ..m.settings[0].clone()
                    });
                }
            },
        ];
        for (i, change) in cases.into_iter().enumerate() {
            let mut m = manifest();
            change(&mut m);
            assert!(m.validate().is_err(), "case {i}");
        }
    }

    /// A plugin that only draws has nothing else to ask for, and what it gets for that leaves by nothing.
    #[test]
    fn a_plugin_may_only_draw() {
        for p in [Permission::Looks, Permission::Backdrop] {
            let m = Manifest {
                permissions: vec![p],
                commands: vec![],
                ..manifest()
            };
            assert_eq!(m.validate(), Ok(()));
            assert!(!p.lets_out());
        }
    }

    #[test]
    fn a_language_unknown_to_the_plugin_is_english() {
        for (call, lang) in [
            (json!({"call": "manifest", "lang": "ru"}), Lang::Ru),
            (json!({"call": "manifest", "lang": "en"}), Lang::En),
            (json!({"call": "manifest", "lang": "kk"}), Lang::En),
            (json!({"call": "manifest"}), Lang::En),
        ] {
            assert_eq!(
                serde_json::from_value::<PluginCall>(call).unwrap(),
                PluginCall::Manifest { lang }
            );
        }
        // What plugins built before there were languages read.
        #[derive(Debug, PartialEq, Deserialize)]
        #[serde(tag = "call", rename_all = "snake_case")]
        enum Old {
            Manifest,
        }
        let call = serde_json::to_value(PluginCall::Manifest { lang: Lang::Ru }).unwrap();
        assert_eq!(serde_json::from_value::<Old>(call).unwrap(), Old::Manifest);
    }

    #[test]
    fn languages_differ_only_in_texts() {
        let full: Manifest = serde_json::from_value(json!({
            "id": "org.example.x", "name": "X", "version": "1", "description": "d",
            "permissions": ["commands", "message_actions", "tools"],
            "commands": [{"name": "c", "description": "d", "usage": "u"}],
            "messageActions": [{"id": "a", "title": "A"}],
            "settings": [{"id": "s", "title": "S", "description": "d"}],
            "tools": [{"name": "t", "title": "T", "description": "d", "params": [{"name": "p", "description": "d", "kind": {"type": "text"}}]}],
            "prompts": [{"name": "q", "title": "Q", "description": "d", "text": "t", "params": [{"name": "p", "description": "d"}]}]
        }))
        .unwrap();
        let texts: Vec<fn(&mut Manifest)> = vec![
            |m| m.name = "Y".into(),
            |m| m.description = "Y".into(),
            |m| m.commands[0].description = "Y".into(),
            |m| m.commands[0].usage = "Y".into(),
            |m| m.message_actions[0].title = "Y".into(),
            |m| m.settings[0].title = "Y".into(),
            |m| m.settings[0].description = "Y".into(),
            |m| m.tools[0].title = "Y".into(),
            |m| m.tools[0].description = "Y".into(),
            |m| m.tools[0].params[0].description = "Y".into(),
            |m| m.prompts[0].text = "Y".into(),
            |m| m.prompts[0].title = "Y".into(),
            |m| m.prompts[0].description = "Y".into(),
            |m| m.prompts[0].params[0].description = "Y".into(),
        ];
        for (i, change) in texts.iter().enumerate() {
            let mut m = full.clone();
            change(&mut m);
            assert!(full.same_but_texts(&m) && m.same_but_texts(&full), "text {i}");
        }
        let rest: Vec<fn(&mut Manifest)> = vec![
            |m| m.id = "org.example.y".into(),
            |m| m.version = "2".into(),
            |m| m.icon = Some("x".into()),
            |m| m.publisher = Some("x".into()),
            |m| m.permissions.push(Permission::ReadChats),
            |m| m.commands.clear(),
            |m| m.commands[0].name = "y".into(),
            |m| m.message_actions.push(m.message_actions[0].clone()),
            |m| m.settings[0].default = true,
            |m| m.tools[0].when = Some("s".into()),
            |m| m.tools[0].name = "y".into(),
            |m| m.tools[0].params[0].name = "y".into(),
            |m| m.tools[0].params[0].kind = ParamKind::Flag,
            |m| m.tools[0].asks_access = true,
            |m| m.prompts[0].params[0].required = true,
            |m| m.prompts.clear(),
        ];
        for (i, change) in rest.iter().enumerate() {
            let mut m = full.clone();
            change(&mut m);
            assert!(!full.same_but_texts(&m) && !m.same_but_texts(&full), "case {i}");
        }
    }

    #[test]
    fn the_wire_format_is_pinned() {
        assert_eq!(
            serde_json::to_value(PluginCall::Command {
                name: "hello".into(),
                args: "Anna".into(),
                chat: ChatView {
                    id: "c".into(),
                    title: "#dev".into(),
                    ..ChatView::default()
                },
                thread: None,
                quote: None,
                now: Clock {
                    ts: 7,
                    utc_offset_min: 180,
                },
                lang: Lang::Ru,
            })
            .unwrap(),
            json!({"call": "command", "name": "hello", "args": "Anna", "chat": {"id": "c", "title": "#dev"},
                "now": {"ts": 7, "utcOffsetMin": 180}, "lang": "ru"})
        );
        // Typed in a thread, replying to a message.
        assert_eq!(
            serde_json::to_value(PluginCall::Command {
                name: "agent".into(),
                args: String::new(),
                chat: ChatView::default(),
                thread: Some(5),
                quote: Some(QuoteView {
                    author: "Anna".into(),
                    text: "?".into(),
                }),
                now: Clock::default(),
                lang: Lang::En,
            })
            .unwrap()["quote"],
            json!({"author": "Anna", "text": "?"})
        );
        // An older Mostik gave no time: a plugin reads none.
        let old: PluginCall = serde_json::from_value(
            json!({"call": "command", "name": "hello", "args": "", "chat": {"id": "c", "title": "#dev"}}),
        )
        .unwrap();
        assert!(matches!(
            old,
            PluginCall::Command {
                now: Clock { ts: 0, .. },
                ..
            }
        ));
        assert_eq!(
            serde_json::to_value(PluginCall::Message {
                n: 3,
                text: "стоп 2".into(),
                conversation: None,
                now: Clock::default(),
                lang: Lang::Ru,
            })
            .unwrap(),
            json!({"call": "message", "n": 3, "text": "стоп 2", "now": {"ts": 0, "utcOffsetMin": 0}, "lang": "ru"})
        );
        assert_eq!(
            serde_json::to_value(PluginCall::Wake {
                tag: START.into(),
                due: 5,
                now: Clock::default(),
                lang: Lang::En,
            })
            .unwrap()["tag"],
            json!("")
        );
        assert_eq!(
            serde_json::to_value(vec![
                Effect::Post {
                    key: Some("list".into()),
                    text: "Hi".into()
                },
                Effect::Post {
                    key: None,
                    text: "Hi".into()
                },
                Effect::Wake {
                    tag: "check".into(),
                    at: 9
                },
            ])
            .unwrap(),
            json!([{"effect": "post", "key": "list", "text": "Hi"}, {"effect": "post", "text": "Hi"},
                {"effect": "wake", "tag": "check", "at": 9}])
        );
        assert_eq!(
            serde_json::to_value(HostReply::Posts {
                posts: vec![PostView {
                    n: 1,
                    ts: 2,
                    edited: None,
                    author: PostAuthor::Plugin,
                    key: None,
                    text: "Hi".into(),
                }],
                more: None,
            })
            .unwrap(),
            json!({"result": "posts", "posts": [{"n": 1, "ts": 2, "author": "plugin", "text": "Hi"}]})
        );
        assert!(key_ok("chat:c1:1712") && key_ok("list") && !key_ok("") && !key_ok("a b") && !key_ok("я"));
        assert_eq!(
            serde_json::to_value(PluginCall::Press {
                n: 4,
                action: "list:14".into(),
                now: Clock::default(),
                lang: Lang::Ru,
            })
            .unwrap(),
            json!({"call": "press", "n": 4, "action": "list:14", "now": {"ts": 0, "utcOffsetMin": 0}, "lang": "ru"})
        );
        assert_eq!(
            serde_json::to_value(PluginCall::Hello {
                now: Clock::default(),
                lang: Lang::En,
            })
            .unwrap(),
            json!({"call": "hello", "now": {"ts": 0, "utcOffsetMin": 0}, "lang": "en"})
        );
        assert_eq!(
            serde_json::to_value(PluginReply::Effects {
                effects: vec![Effect::Draft { text: "Hi".into() }]
            })
            .unwrap(),
            json!({"reply": "effects", "effects": [{"effect": "draft", "text": "Hi"}]})
        );
        assert_eq!(
            serde_json::to_value(HostReply::Value { value: None }).unwrap(),
            json!({"result": "value", "value": null})
        );
        assert_eq!(
            serde_json::to_value(HostCall::Settings).unwrap(),
            json!({"call": "settings"})
        );
        assert_eq!(
            serde_json::to_value(HostReply::Settings {
                values: BTreeMap::from([("greet".to_owned(), true)]),
                choices: BTreeMap::new(),
            })
            .unwrap(),
            json!({"result": "settings", "values": {"greet": true}})
        );
        // No `when` on the wire when there is none: manifests of older builds read the same.
        assert_eq!(
            serde_json::to_value(ActionDecl {
                id: "a".into(),
                title: "A".into(),
                when: None
            })
            .unwrap(),
            json!({"id": "a", "title": "A"})
        );
        let m: Manifest = serde_json::from_value(json!({
            "id": "org.example.x", "name": "X", "version": "1", "description": "",
            "permissions": ["read_chats", "open_links"], "messageActions": [{"id": "a", "title": "A"}]
        }))
        .unwrap();
        assert_eq!(m.permissions, vec![Permission::ReadChats, Permission::OpenLinks]);
        // An unknown field from a plugin is its mistake, not something to ignore.
        assert!(serde_json::from_value::<HostCall>(json!({"call": "storage_get", "key": "k", "extra": 1})).is_err());
        assert!(serde_json::from_value::<PluginReply>(json!({"reply": "effects", "effects": [], "x": 1})).is_err());
        // A field Mostik adds later breaks no plugin.
        let call = json!({"call": "command", "name": "n", "args": "", "chat": {"id": "c", "title": "t", "kind": "group"}, "lang": "ru"});
        assert!(serde_json::from_value::<PluginCall>(call).is_ok());
        assert!(serde_json::from_value::<HostReply>(json!({"result": "keys", "keys": [], "more": true})).is_ok());
        assert_eq!(serde_json::to_value(HostCall::Chats).unwrap(), json!({"call": "chats"}));
        assert_eq!(
            serde_json::from_value::<HostCall>(
                json!({"call": "read_file", "chat": "c", "ts": 7, "file": 0, "limit": 100})
            )
            .unwrap(),
            HostCall::ReadFile {
                chat: "c".into(),
                thread: None,
                ts: 7,
                file: 0,
                offset: 0,
                limit: 100
            }
        );
        assert_eq!(
            serde_json::to_value(HostReply::File {
                name: "a.log".into(),
                size: 12,
                length: 12,
                text: "hello, world".into(),
                more: None
            })
            .unwrap(),
            json!({"result": "file", "name": "a.log", "size": 12, "length": 12, "text": "hello, world"})
        );
        let mut m = manifest();
        m.permissions.extend([Permission::ReadChats, Permission::ReadFiles]);
        assert_eq!(m.validate(), Ok(()));
        assert_eq!(
            serde_json::to_value(Permission::ReadFiles).unwrap(),
            json!("read_files")
        );
    }
}
