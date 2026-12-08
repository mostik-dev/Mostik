//! Plugins as the UI sees them (see `mostik_plugin_api` for the plugins' own contract).

use serde::{Deserialize, Serialize};

use mostik_core::{ChatId, Timestamp};
pub use mostik_plugin_api::{ActionDecl, CommandDecl, Permission, cleaned, slug_ok};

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
}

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

/// A line of the plugins' log: what a plugin did or was refused, never any text of a message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditEntry {
    pub at_ms: u64,
    pub plugin: String,
    /// `install`, `enable`, `command`, `open_link`, …
    pub event: String,
    pub chat_id: Option<ChatId>,
    /// `ok`, `denied`, `failed`, `cancelled`.
    pub outcome: String,
}

/// News of plugins for the UI (event `mostik://plugins`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PluginEvent {
    /// The plugins changed: installed, removed, turned on or off.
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
}
