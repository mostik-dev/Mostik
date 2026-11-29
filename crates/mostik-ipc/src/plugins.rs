//! Plugins as the UI sees them (see `mostik_plugin_api` for the plugins' own contract).

use serde::{Deserialize, Serialize};

use mostik_core::{ChatId, Timestamp};
pub use mostik_plugin_api::{ActionDecl, CommandDecl, Permission, cleaned, slug_ok};

/// The installed plugins, for Preferences → Plugins, the composer's commands and the message menu.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginsState {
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
    /// The chats the plugin may read now, until when.
    pub grants: Vec<ChatGrant>,
    /// Why the plugin is off: its file changed or no longer loads.
    pub problem: Option<String>,
    /// The switches of its section of Preferences, as the user set them.
    #[serde(default)]
    pub settings: Vec<PluginSetting>,
}

/// A switch of a plugin's section of Preferences.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginSetting {
    pub id: String,
    pub title: String,
    pub description: String,
    pub on: bool,
}

/// A chat a plugin may read until `until_ms` (ms since the epoch), or until the session ends.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatGrant {
    pub chat_id: ChatId,
    pub title: String,
    pub until_ms: u64,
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
    Changed { state: PluginsState },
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
            }],
        };
        assert!(p.command_on("always") && p.command_on("switched"));
        p.settings[0].on = false;
        assert!(p.command_on("always") && !p.command_on("switched"));
        assert!(!p.command_on("missing"));
        // A switch the plugin does not have is off.
        assert!(!p.switched_on(Some("other")));
    }
}
