//! Plugins as the UI sees them (see `mostik_plugin_api` for the plugins' own contract).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use mostik_core::{ChatId, Timestamp};
pub use mostik_plugin_api::{
    ActionDecl, Backdrop, CommandDecl, LINK_TO_IP, LINK_TO_OWN_NETWORK, Lang, Look, Permission, PostAuthor, Scene,
    Writes, cleaned, limits, look, scene, slug_ok,
};

/// The installed plugins, for Preferences → Plugins, the composer's commands and the message menu.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginsState {
    /// Grows with each one taken: of two the greater was taken later.
    #[serde(default)]
    pub revision: u64,
    /// Mostik was started with `--safe-mode` (or `MOSTIK_NO_PLUGINS=1`): no plugin runs.
    pub safe_mode: bool,
    /// Why the list of installed plugins could not be read (it is kept aside, not overwritten).
    #[serde(default)]
    pub problem: Option<String>,
    /// The list is not the one Mostik wrote last (removed, emptied, an older copy put back): its
    /// plugins are off and nothing changes until the user accepts it as it is.
    #[serde(default)]
    pub changed_outside: bool,
    /// The list has been read, and is the one Mostik wrote last: a plugin that is not in it is not installed.
    #[serde(default)]
    pub whole: bool,
    pub plugins: Vec<PluginInfo>,
    /// The requests plugins made to Telemost, of those they may make.
    #[serde(default)]
    pub requests: RequestsInfo,
    /// The program AI agents start to reach the plugins' tools over MCP, with its arguments, when
    /// this system has it.
    #[serde(default)]
    pub agent_command: Option<Vec<String>>,
    /// Why agents cannot reach Mostik now, though there are tools for them.
    #[serde(default)]
    pub agent_problem: Option<String>,
    /// The messages agents wrote that wait for the user's word, the first one first.
    #[serde(default)]
    pub outgoing: Vec<Outgoing>,
    /// What agents ask for access to, that waits for the user's word, the first one first.
    #[serde(default)]
    pub asks: Vec<AccessAsk>,
    /// The agent that waits to be let in to a plugin, for the user to allow or not.
    #[serde(default)]
    pub agent_ask: Option<AgentAsk>,
    /// The chats an agent's search found something in, that its plugin may not read. For the user alone.
    #[serde(default)]
    pub hints: Vec<AccessHint>,
    /// Mostik's catalog of reviewed plugins, as last read.
    #[serde(default)]
    pub catalog: CatalogInfo,
    /// The runner of AI agents, where a plugin may ask them.
    #[serde(default)]
    pub runner: Option<RunnerInfo>,
}

/// Mostik's catalog of reviewed plugins: what it offers and how it was read.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogInfo {
    /// It is being fetched now.
    #[serde(default)]
    pub checking: bool,
    /// When the catalog shown was signed (ms since the epoch); none before one was read.
    #[serde(default)]
    pub signed_ms: Option<u64>,
    /// When it was last fetched in this run of Mostik (ms since the epoch).
    #[serde(default)]
    pub checked_ms: Option<u64>,
    /// Why the last fetch failed, or why the catalog cannot be used.
    #[serde(default)]
    pub problem: Option<String>,
    /// It is past its time: nothing is installed from it until a newer one comes.
    #[serde(default)]
    pub expired: bool,
    #[serde(default)]
    pub plugins: Vec<CatalogPlugin>,
}

/// A plugin of the catalog, in the language of the interface.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogPlugin {
    pub id: String,
    pub name: String,
    pub summary: String,
    /// Made by Mostik's developers.
    #[serde(default)]
    pub official: bool,
    /// The fingerprint of its publisher's key.
    pub publisher: String,
    /// Its newest version this Mostik runs, with what it asks for; none when it runs none.
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub permissions: Vec<Permission>,
    /// The version of Mostik its newest version needs, when this one is older.
    #[serde(default)]
    pub needs_mostik: Option<String>,
    /// That the catalog withdraws every version of it and why, in words to show; none while it has
    /// one left.
    #[serde(default)]
    pub withdrawn: Option<String>,
    /// Where its code is.
    #[serde(default)]
    pub repo: String,
    /// Its picture as the page gets it (a `data:` PNG drawn by the backend), when it came, and
    /// whether it is only a shape.
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub icon_plain: bool,
}

/// Chats where the words an agent searched for are too, that its plugin may not read: the agent does not
/// learn of them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccessHint {
    pub number: u64,
    pub plugin_id: String,
    pub plugin: String,
    /// What the agent calls itself, and the words it searched for.
    pub client: String,
    pub queries: Vec<String>,
    pub chats: Vec<HintChat>,
}

/// A chat of a hint, and how many of the newest matches are in it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HintChat {
    pub chat_id: ChatId,
    pub found: u32,
}

/// An agent that connects to a plugin's tools, for the user to let it in or not.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentAsk {
    pub number: u64,
    pub plugin_id: String,
    pub plugin: String,
    /// What it calls itself: Mostik cannot check it.
    pub client: String,
    /// The programs that started it, the nearest first, as far as the system tells.
    #[serde(default)]
    pub programs: Vec<String>,
    /// One that calls itself the same is let in to the plugin already.
    pub namesake: bool,
    /// The chats it reads, and those it writes in, by their titles; none when the plugin may not.
    pub reads: Option<Vec<String>>,
    pub writes: Option<Vec<AgentWrites>>,
    /// How long it is let in for at most.
    pub hours: u8,
}

/// A chat an agent writes in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentWrites {
    pub title: String,
    /// Without showing each message to the user first.
    pub unasked: bool,
}

/// A request of an agent for access to chats, for the user to pick them or refuse.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccessAsk {
    pub number: u64,
    pub plugin_id: String,
    pub plugin: String,
    /// The approval of the plugin it came under ([`PluginInfo::install`]).
    pub install: u64,
    /// What the agent calls itself.
    pub client: String,
    /// Its own words.
    pub looking_for: String,
    pub why: String,
    pub read: bool,
    pub write: bool,
}

/// A message an agent wrote through a plugin, for the user to send or not.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Outgoing {
    pub number: u64,
    pub plugin_id: String,
    pub plugin: String,
    /// The approval of the plugin it came under ([`PluginInfo::install`]).
    pub install: u64,
    /// What the agent calls itself.
    pub client: String,
    pub chat_id: ChatId,
    pub title: String,
    /// The message whose thread it goes to.
    pub thread: Option<Timestamp>,
    /// As it goes, the words the user set before it included; and what of it the agent wrote.
    pub text: String,
    pub body: String,
}

/// What the user does with a message an agent wrote.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutgoingAnswer {
    Send,
    /// The user takes it into the message field, to change it and send it themselves.
    Take,
    Drop,
}

/// How many messages plugins may send in an hour and a day, all of them together.
pub const SENDS_PER_HOUR: u32 = 30;
pub const SENDS_PER_DAY: u32 = 100;

/// The most chats one window of access gives, the most sections it may be about and a plugin may have, and
/// the most hours a right may be for.
pub const MAX_GRANT_CHATS: usize = 50;
pub const MAX_SECTIONS: usize = 20;
pub const MAX_GRANT_HOURS: u8 = 8;
/// The longest of what may go before a plugin's messages, in characters.
pub const MAX_PREFIX: usize = 32;

/// What a message that starts with `/` is.
#[derive(Debug, PartialEq, Eq)]
pub enum Slash<'a> {
    /// `/name args`: plugin command `name` (a name a command may have) and its arguments, if an enabled
    /// plugin has it.
    Command(&'a str, &'a str),
    /// `//name args` (or with more of them): the text that goes, `/name args`, with the first `/` taken off.
    Escaped(&'a str),
    /// Anything else (`/etc/hosts`, `/Привет`, `// a comment`): it goes as it is.
    Text,
}

/// What `text` is by its first word (white space before it does not count): only a word a command may be
/// named by is one, so a path or any other text that starts with `/` goes as it is. The backend and the page
/// read it alike: a command never goes as a text, nor a text runs a plugin.
pub fn slash(text: &str) -> Slash<'_> {
    let text = text.trim_start();
    let words = text.trim_start_matches('/');
    let (name, args) = words.split_once(char::is_whitespace).unwrap_or((words, ""));
    match text.len() - words.len() {
        1 if slug_ok(name) => Slash::Command(name, args.trim()),
        2.. if slug_ok(name) => Slash::Escaped(&text[1..]),
        _ => Slash::Text,
    }
}

/// The requests plugins made to Telemost in this hour and day, of those all of them together may
/// make ([`RequestsLimit`]), and until when they make none (ms since the epoch) after Telemost
/// refused.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestsInfo {
    #[serde(default)]
    pub limit: RequestsLimit,
    pub hour: u32,
    pub day: u32,
    /// Of them, messages sent.
    #[serde(default)]
    pub sent_hour: u32,
    #[serde(default)]
    pub sent_day: u32,
    #[serde(default)]
    pub closed_until_ms: Option<u64>,
}

/// How many requests to Telemost all plugins together may make. The user chooses; the highest is
/// still less than a person who reads and searches chats in the window makes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestsLimit {
    Careful,
    #[default]
    Normal,
    High,
}

impl RequestsLimit {
    pub const ALL: [Self; 3] = [Self::Careful, Self::Normal, Self::High];

    pub const fn per_minute(self) -> usize {
        match self {
            Self::Careful => 10,
            Self::Normal | Self::High => 20,
        }
    }

    pub const fn per_hour(self) -> u32 {
        match self {
            Self::Careful => 60,
            Self::Normal => 120,
            Self::High => 200,
        }
    }

    pub const fn per_day(self) -> u32 {
        match self {
            Self::Careful => 300,
            Self::Normal => 600,
            Self::High => 1000,
        }
    }
}

impl PluginsState {
    /// The enabled plugin that has slash command `name`, if any.
    pub fn command_owner(&self, name: &str) -> Option<&PluginInfo> {
        self.plugins
            .iter()
            .filter(|p| p.enabled)
            .find(|p| p.commands.iter().any(|c| c.name == name))
    }

    /// The plugin that has slash command `name`, an enabled one first: a command of a plugin that
    /// is off is still a command, not a text to send.
    pub fn command_plugin(&self, name: &str) -> Option<&PluginInfo> {
        self.command_owner(name)
            .or_else(|| self.plugins.iter().find(|p| p.commands.iter().any(|c| c.name == name)))
    }
}

impl PluginInfo {
    /// Whether a command or menu item with switch `when` is there now.
    pub fn switched_on(&self, when: Option<&str>) -> bool {
        when.is_none_or(|w| self.settings.iter().any(|s| s.id == w && s.on))
    }

    /// Whether the plugin's command `name` is there now: declared and its switch on.
    pub fn command_on(&self, name: &str) -> bool {
        self.commands
            .iter()
            .any(|c| c.name == name && self.switched_on(c.when.as_deref()))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginInfo {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    /// SHA-256 of the module the user approved, hex.
    pub sha256: String,
    /// The fingerprint of the publisher's minisign key (32 hex digits in groups of four, a hash of
    /// the key itself), when the plugin is signed.
    #[serde(default)]
    pub publisher: Option<String>,
    /// The number of the user's approval: a new install, update or turning on gives a new one,
    /// and what the plugin offered before belongs to the old one.
    #[serde(default)]
    pub install: u64,
    pub permissions: Vec<Permission>,
    pub commands: Vec<CommandDecl>,
    pub message_actions: Vec<ActionDecl>,
    pub enabled: bool,
    /// The chats the plugin may read or write in now, until when: one for each right.
    pub grants: Vec<ChatGrant>,
    /// The sections it has access to as such.
    #[serde(default)]
    pub sections: Vec<SectionGrant>,
    /// What Mostik puts before each message it sends.
    #[serde(default)]
    pub prefix: String,
    /// Why the plugin is off: its file changed or no longer loads.
    pub problem: Option<String>,
    /// The switches of its section of Preferences, as the user set them.
    #[serde(default)]
    pub settings: Vec<PluginSetting>,
    /// Its tools and prompts for AI agents while it is on, those the user turned off included.
    #[serde(default)]
    pub tools: Vec<PluginTool>,
    /// The AI agents let in to its tools now.
    #[serde(default)]
    pub agents: Vec<AgentInfo>,
    /// Until when no agent may ask to be let in (ms since the epoch): the user refused one.
    #[serde(default)]
    pub agents_refused_until_ms: Option<u64>,
    /// Its picture as a `data:` address of a PNG Mostik drew.
    #[serde(default)]
    pub icon: Option<String>,
    /// The picture is only a shape: drawn in the colour of the text.
    #[serde(default)]
    pub icon_plain: bool,
    /// The module is that of a version in Mostik's catalog.
    #[serde(default)]
    pub reviewed: bool,
    /// And of a plugin of Mostik's developers, as the catalog says.
    #[serde(default)]
    pub official: bool,
    /// A newer version in Mostik's catalog, of the same publisher, that this Mostik runs.
    #[serde(default)]
    pub update: Option<String>,
    /// The permissions that version asks for and this one does not.
    #[serde(default)]
    pub update_adds: Vec<Permission>,
    /// Its own chat in Mostik, when it has one ([`Permission::Chat`]).
    #[serde(default)]
    pub chat: Option<PluginChatInfo>,
    /// It draws the messages of the chats, while it is on ([`Permission::Looks`]).
    #[serde(default)]
    pub look: bool,
    /// It draws what is behind the messages, while it is on ([`Permission::Backdrop`]).
    #[serde(default)]
    pub backdrop: bool,
}

/// A plugin's own chat as the sidebar shows it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginChatInfo {
    /// Messages of the plugin and of Mostik the user has not seen.
    pub unread: u32,
    /// Its new messages raise no notification.
    #[serde(default)]
    pub muted: bool,
    /// It has a field to write in (`mostik_plugin_api::Manifest::chat_input`): otherwise only its buttons.
    #[serde(default)]
    pub input: bool,
    /// How many days a conversation with an agent stays after it was last written in: one of [`KEEP_DAYS`].
    #[serde(default)]
    pub keep: u8,
    /// The profile and the model of the agent a new conversation has; the runner's and the agent's own for none.
    #[serde(default)]
    pub profile: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
}

/// How long the user may keep conversations with agents, in days: they are closed after, always (a chat holds
/// at most `mostik_plugin_api::limits::MAX_CONVERSATIONS` anyway).
pub const KEEP_DAYS: [u8; 3] = [1, 3, 7];
/// The days of [`KEEP_DAYS`] when the user chose none.
pub const KEEP_DAYS_DEFAULT: u8 = 7;

/// A plugin's own chat: its messages, oldest first.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginChat {
    pub posts: Vec<PluginPost>,
    /// The last message the user saw.
    #[serde(default)]
    pub read: u64,
    /// Its conversations with AI agents (`mostik_plugin_api::Effect::Ask`), as their tabs go: each message of
    /// one names it ([`PluginPost::conversation`]).
    #[serde(default)]
    pub conversations: Vec<Conversation>,
    /// It asks agents: its page has tabs.
    #[serde(default)]
    pub agents: bool,
    /// The pictures of the agents of its conversations ([`Conversation::agent`]), drawn by Mostik as a `data:`
    /// address, and whether each is only a shape.
    #[serde(default)]
    pub faces: BTreeMap<String, (String, bool)>,
}

/// A conversation with an AI agent in a plugin's chat.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Conversation {
    pub key: String,
    pub title: String,
    /// Its agent (`mostik_plugin_api::runner::AgentInfo::id`), and its name as the runner gave it.
    pub agent: String,
    pub agent_title: String,
    /// The model, none for the agent's own default.
    #[serde(default)]
    pub model: Option<String>,
    /// The models it may have, as the runner tells; none without one.
    #[serde(default)]
    pub models: Vec<String>,
    /// It began from an answer of another conversation: that one's key and the answer's number.
    #[serde(default)]
    pub origin: Option<(String, u64)>,
    /// It is the thread of that answer: shown by it, not as a tab.
    #[serde(default)]
    pub thread: bool,
    /// An answer is coming, or waits for its place.
    #[serde(default)]
    pub going: bool,
    /// It has an answer the user has not seen.
    #[serde(default)]
    pub unread: bool,
}

/// What became of an agent's answer.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AnswerState {
    /// It waits for its place: other answers are coming.
    Waiting,
    /// It is coming.
    Going,
    #[default]
    Done,
    /// The user stopped it.
    Stopped,
    /// It broke off: the runner went, or Mostik closed.
    Lost,
}

/// A message of a plugin's own chat, as shown.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginPost {
    /// Its number in the chat (see `mostik_plugin_api::PostView::n`).
    pub n: u64,
    /// When it was written, and last changed.
    pub ts: Timestamp,
    #[serde(default)]
    pub edited: Option<Timestamp>,
    /// How many times it was changed: a button pressed is of the message as it was shown.
    #[serde(default)]
    pub rev: u64,
    pub author: PostAuthor,
    pub parts: Vec<PostPart>,
    /// The conversation it is of (see [`PluginChat::conversations`]).
    #[serde(default)]
    pub conversation: Option<String>,
    /// Of an agent's answer, what became of it, and whether a conversation may go on from it.
    #[serde(default)]
    pub answer: Option<AnswerState>,
    #[serde(default)]
    pub forkable: bool,
}

/// A piece of a message of a plugin's own chat: its text, a link to a message of a chat, or a button of the
/// plugin's (`mostik_plugin_api::action_mark`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum PostPart {
    Text {
        text: String,
    },
    #[serde(rename_all = "camelCase")]
    Link {
        chat_id: ChatId,
        ts: Timestamp,
        /// The message the thread is under, of a reply.
        #[serde(default)]
        thread: Option<Timestamp>,
    },
    Action {
        action: String,
        label: String,
    },
}

/// A tool or a prompt a plugin has for AI agents.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginTool {
    /// What [`SetPluginTools`](crate::cmd::SetPluginTools) takes: the name, of a prompt after
    /// [`PROMPT`].
    pub key: String,
    pub title: String,
    /// What the agent is told of it.
    pub description: String,
    pub params: Vec<PluginToolParam>,
    /// Of a prompt: what the agent gets as the user's words.
    #[serde(default)]
    pub text: Option<String>,
    /// The user did not turn it off.
    pub on: bool,
    /// It may send messages in the user's name, or offer drafts.
    #[serde(default)]
    pub writes: Option<Writes>,
    /// It may ask the user for access to chats.
    #[serde(default)]
    pub asks_access: bool,
    /// The title of the plugin's own switch it waits for, when that is off.
    #[serde(default)]
    pub waits_for: Option<String>,
}

/// What a prompt's key starts with; no tool's name has a colon.
pub const PROMPT: &str = "prompt:";

impl PluginTool {
    /// The name agents see.
    pub fn name(&self) -> &str {
        self.key.strip_prefix(PROMPT).unwrap_or(&self.key)
    }

    pub fn is_prompt(&self) -> bool {
        self.key.starts_with(PROMPT)
    }

    /// Whether agents have it now.
    pub fn there(&self) -> bool {
        self.on && self.waits_for.is_none()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginToolParam {
    pub name: String,
    pub description: String,
    pub required: bool,
}

/// An AI agent the user let in to a plugin's tools.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentInfo {
    /// Which connection it is.
    pub number: u64,
    /// What it calls itself: Mostik cannot check it.
    pub client: String,
    /// The programs that started the connection, the nearest first, as far as the system tells.
    #[serde(default)]
    pub programs: Vec<String>,
    /// Until when it is let in (ms since the epoch), if it stays connected.
    pub until_ms: u64,
}

/// A setting of a plugin's section of Preferences: a switch, or a choice of one of a few values.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginSetting {
    pub id: String,
    pub title: String,
    pub description: String,
    /// Of a switch: whether it is on.
    pub on: bool,
    /// Of a choice: its values, and the one it has.
    #[serde(default)]
    pub choices: Vec<PluginChoice>,
    #[serde(default)]
    pub chosen: Option<String>,
}

/// A value of a plugin's setting that is a choice.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginChoice {
    pub id: String,
    pub title: String,
}

/// What a plugin may do in a chat.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatRight {
    #[default]
    Read,
    /// Write in it, each message once the user agrees.
    Ask,
    /// Write in it without asking.
    Send,
}

impl ChatRight {
    pub const fn writes(self) -> bool {
        matches!(self, Self::Ask | Self::Send)
    }

    pub fn is_read(&self) -> bool {
        *self == Self::Read
    }
}

/// A section of the sidebar the user made: a folder of an organization. Or all the user's chats
/// ([`SectionRef::all_chats`]), which is no folder.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SectionRef {
    pub org: String,
    pub folder: String,
}

/// The organization of [`SectionRef::all_chats`]: Telemost keys organizations by numbers.
const ALL_CHATS: &str = "*";

impl SectionRef {
    /// All the user's chats, those they join later too: what a plugin that [`may_read_all`] reads while it is
    /// on, as the window that installed or turned it on said.
    pub fn all_chats() -> Self {
        SectionRef {
            org: ALL_CHATS.into(),
            folder: "all".into(),
        }
    }

    pub fn is_all_chats(&self) -> bool {
        self.org == ALL_CHATS
    }
}

/// Whether a plugin with `permissions` reads all the user's chats: it reads chats, and nothing it reads can
/// leave Mostik by it, not to AI agents (those connected over MCP, or those it asks through the runner), not in a
/// message, not in a link. What it shows, a draft or a notice, the user sees, and sends or not.
pub fn may_read_all(permissions: &[Permission]) -> bool {
    permissions.contains(&Permission::ReadChats) && !permissions.iter().any(|p| p.lets_out())
}

/// A right a plugin has in a chat until `until_ms` (ms since the epoch) or until the session ends, or
/// forever: until the user revokes it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatGrant {
    pub chat_id: ChatId,
    pub title: String,
    pub until_ms: Option<u64>,
    #[serde(default)]
    pub right: ChatRight,
    /// The section the chat has it by; none for one given to the chat itself.
    #[serde(default)]
    pub section: Option<SectionRef>,
}

/// A right a plugin has in the chats of a section the user agreed to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SectionGrant {
    pub section: SectionRef,
    pub title: String,
    pub right: ChatRight,
    pub until_ms: Option<u64>,
    /// The chats in it the user did not decide about: they came there since.
    #[serde(default)]
    pub pending: Vec<ChatId>,
}

/// A line of the plugins' log: what a plugin did or was refused, never any text of a message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditEntry {
    pub at_ms: u64,
    pub plugin: String,
    /// `install`, `enable`, `command`, `read`, `open_link`, …
    pub event: String,
    pub chat_id: Option<ChatId>,
    /// `ok`, `denied`, `failed`, `cancelled`.
    pub outcome: String,
}

/// News of plugins for the UI (event `mostik://plugins`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PluginEvent {
    /// The plugins changed: installed, removed, turned on or off, a grant given or ended.
    Changed { state: Box<PluginsState> },
    /// A plugin offers `text` for the message field of a chat or thread: the user inserts it or not.
    #[serde(rename_all = "camelCase")]
    Draft {
        plugin_id: String,
        /// The approval of the plugin it came under ([`PluginInfo::install`]).
        install: u64,
        plugin: String,
        chat_id: ChatId,
        thread: Option<Timestamp>,
        text: String,
    },
    /// A message an agent wrote went out without asking.
    #[serde(rename_all = "camelCase")]
    Sent {
        plugin: String,
        client: String,
        title: String,
    },
    /// A short notice of a plugin, shown with its name.
    #[serde(rename_all = "camelCase")]
    Notice {
        plugin_id: String,
        /// The approval of the plugin it came under ([`PluginInfo::install`]).
        install: u64,
        plugin: String,
        text: String,
    },
    /// A plugin's own chat changed: read it again ([`crate::cmd::PluginChat`]).
    #[serde(rename_all = "camelCase")]
    Chat { plugin_id: String },
    /// Open a plugin's own chat: its notification was clicked.
    #[serde(rename_all = "camelCase")]
    OpenChat { plugin_id: String },
    /// More of an agent's answer, message `n` of a plugin's chat: `text` after its first `from` characters.
    #[serde(rename_all = "camelCase")]
    Stream {
        plugin_id: String,
        conversation: String,
        n: u64,
        from: u32,
        text: String,
    },
    /// An agent's answer for the field of a chat or thread, all of it so far: the user inserts it once it is
    /// done, or stops it before ([`crate::cmd::StopAnswer`]).
    #[serde(rename_all = "camelCase")]
    Answer {
        plugin_id: String,
        install: u64,
        plugin: String,
        /// The agent's name.
        agent: String,
        chat_id: ChatId,
        thread: Option<Timestamp>,
        turn: u64,
        text: String,
        state: AnswerState,
        /// Why there is none, of one that failed.
        #[serde(default)]
        why: Option<String>,
    },
}

/// The runner's name: what starts it when its folder is in `PATH`.
pub const RUNNER: &str = "mostik-agents";

/// What starts the runner in a terminal: the program let in last, `shown` as Mostik shows it (`~/` for the home
/// directory, which the shell puts back), when it is a path of a POSIX system of plain characters only: such a
/// one is shown as it is. Else (cut short, a character put in place or spaces joined, a path of Windows) the
/// runner's name.
pub fn runner_command(shown: Option<&str>) -> String {
    let plain = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "/._-+@".contains(c));
    match shown {
        Some(s) if s.strip_prefix("~/").is_some_and(plain) || (s.starts_with('/') && plain(s)) => s.into(),
        _ => RUNNER.into(),
    }
}

/// The runner of AI agents (`mostik-agents`) as Preferences show it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunnerInfo {
    /// It is connected and let in now.
    pub connected: bool,
    /// What it calls itself, and its program as the system tells.
    #[serde(default)]
    pub client: Option<String>,
    #[serde(default)]
    pub program: Option<String>,
    /// Programs let in once for all: they need no window again.
    #[serde(default)]
    pub remembered: Vec<String>,
    /// Its agents: name, version, and why one is not ready.
    #[serde(default)]
    pub agents: Vec<RunnerAgent>,
    /// While none is connected, the agents of the runner connected last: their profiles and models are picked
    /// from meanwhile.
    #[serde(default)]
    pub known: Vec<RunnerAgent>,
    /// What starts it in a terminal (see [`runner_command`]); empty while it is connected.
    #[serde(default)]
    pub command: String,
    /// The title of the agent a new conversation is with.
    #[serde(default)]
    pub first: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunnerAgent {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub why: Option<String>,
    /// Whether it answers now: a new conversation is with the first that does.
    #[serde(default)]
    pub ready: bool,
    /// A turn may ask for one of [`RunnerAgent::profiles`]: a runner without this has none to offer.
    #[serde(default)]
    pub profile: bool,
    /// The models and profiles a conversation may have (see `mostik_plugin_api::runner::AgentInfo`).
    #[serde(default)]
    pub models: Vec<String>,
    #[serde(default)]
    pub profiles: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_runner_starts_as_it_was_let_in() {
        assert_eq!(runner_command(None), "mostik-agents");
        assert_eq!(runner_command(Some("/opt/m/mostik-agents")), "/opt/m/mostik-agents");
        assert_eq!(
            runner_command(Some("~/.local/bin/mostik-agents")),
            "~/.local/bin/mostik-agents"
        );
        // Not surely its path as it is: spaces (joined when shown), cut, a character put in place, Windows.
        for shown in [
            "~/my bin (1)/mostik-agents",
            "/home/a b/x",
            "…/bin/mostik-agents",
            "/home/a?b/x",
            r"C:\Program Files\mostik-agents.exe",
        ] {
            assert_eq!(runner_command(Some(shown)), "mostik-agents", "{shown}");
        }
    }

    #[test]
    fn a_switch_turns_its_command_off() {
        let command = |name: &str, when: Option<&str>| CommandDecl {
            name: name.into(),
            description: String::new(),
            usage: String::new(),
            when: when.map(str::to_owned),
        };
        let mut p = PluginInfo {
            id: "org.example.x".into(),
            name: "X".into(),
            version: "1".into(),
            description: String::new(),
            sha256: String::new(),
            publisher: None,
            install: 1,
            permissions: vec![Permission::Commands],
            commands: vec![command("always", None), command("switched", Some("s"))],
            message_actions: vec![],
            enabled: true,
            grants: vec![],
            problem: None,
            settings: vec![PluginSetting {
                id: "s".into(),
                title: "S".into(),
                description: String::new(),
                on: true,
                choices: vec![],
                chosen: None,
            }],
            ..PluginInfo::default()
        };
        assert!(p.command_on("always") && p.command_on("switched"));
        p.settings[0].on = false;
        assert!(p.command_on("always") && !p.command_on("switched"));
        assert!(!p.command_on("missing"));
        // A switch the plugin does not have is off.
        assert!(!p.switched_on(Some("other")));
    }

    #[test]
    fn slash_tells_commands_from_text() {
        assert_eq!(slash("/echo"), Slash::Command("echo", ""));
        assert_eq!(
            slash("  /echo  Anna  Ivanova "),
            Slash::Command("echo", "Anna  Ivanova")
        );
        assert_eq!(slash("/echo\nnext line"), Slash::Command("echo", "next line"));
        assert_eq!(slash("//echo hi"), Slash::Escaped("/echo hi"));
        assert_eq!(slash(" ///echo hi"), Slash::Escaped("//echo hi"));
        // Only what could be a command is one: paths, other words and comments go as they are.
        for text in [
            "// a comment",
            "/etc/hosts",
            "//etc/hosts",
            "/Привет",
            "/2026/11",
            "/Echo",
            "/ echo",
            "/",
            "a /echo",
            "hello",
            "",
        ] {
            assert_eq!(slash(text), Slash::Text, "{text}");
        }
    }

    #[test]
    fn all_chats_are_read_by_plugins_whose_reads_stay_in_mostik() {
        use Permission::*;
        assert!(may_read_all(&[
            ReadChats, Drafts, Notices, Storage, Commands, ReadFiles, Here
        ]));
        for out in [Tools, SendMessages, OpenLinks, AskAccess, Agents] {
            assert!(!may_read_all(&[ReadChats, out]), "{out:?}");
        }
        assert!(!may_read_all(&[Drafts]));
        assert!(SectionRef::all_chats().is_all_chats());
        let folder = SectionRef {
            org: "0".into(),
            folder: "all".into(),
        };
        assert!(!folder.is_all_chats());
    }
}
