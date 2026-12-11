//! Plugins as the UI sees them (see `mostik_plugin_api` for the plugins' own contract).

use serde::{Deserialize, Serialize};

use mostik_core::{ChatId, Timestamp};
pub use mostik_plugin_api::{ActionDecl, CommandDecl, Permission, Writes, cleaned, slug_ok};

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
    pub plugins: Vec<PluginInfo>,
    /// The requests plugins made to Telemost, of those they may make.
    #[serde(default)]
    pub requests: RequestsInfo,
    /// Mostik's catalog of reviewed plugins, as last read.
    #[serde(default)]
    pub catalog: CatalogInfo,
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

/// How many messages plugins may send in an hour and a day, all of them together.
pub const SENDS_PER_HOUR: u32 = 30;
pub const SENDS_PER_DAY: u32 = 100;

/// The most chats one window of access gives, the most sections it may be about and a plugin may have, and
/// the most hours a right may be for.
pub const MAX_GRANT_CHATS: usize = 50;
pub const MAX_SECTIONS: usize = 20;
pub const MAX_GRANT_HOURS: u8 = 8;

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
    /// Why the plugin is off: its file changed or no longer loads.
    pub problem: Option<String>,
    /// The switches of its section of Preferences, as the user set them.
    #[serde(default)]
    pub settings: Vec<PluginSetting>,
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
    /// A short notice of a plugin, shown with its name.
    #[serde(rename_all = "camelCase")]
    Notice {
        plugin_id: String,
        /// The approval of the plugin it came under ([`PluginInfo::install`]).
        install: u64,
        plugin: String,
        text: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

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
