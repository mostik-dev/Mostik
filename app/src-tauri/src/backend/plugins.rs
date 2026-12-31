//! Plugins: WebAssembly modules the user installs in Preferences → Plugins (see `docs/plugins.md`,
//! `mostik-plugin-api` for their contract and `mostik-plugin-host` for the sandbox they run in).
//!
//! A plugin runs only when the user asks: a slash command typed in a chat or an item of a message's
//! menu. What it may do is what its manifest lists and the user approved in a window of the system
//! when installing or turning it on; the page cannot approve anything for the user. Its answers
//! are checked here before anything happens: a draft is only offered above the message field, a
//! link opens only once the user agrees in another such window. Chats are readable only after the
//! user grants them: for a few hours, in memory, or forever, in the registry (see [`Granted`]).
//!
//! Every approval has a number ([`Record::install`]): a run, a grant and what a run brings back
//! count only while the plugin still has the approval they began under, so a plugin replaced,
//! turned off and on, or removed meanwhile gets nothing of the old one's. Operations that change
//! plugins go one at a time.
//!
//! AI agents reach the tools of a plugin over MCP, each connection only once the user lets it in
//! (see [`agents`]). Whatever calls a plugin, its requests to Telemost go through one gate that
//! bounds them for the account (see [`gate`]).
//!
//! On disk, in the app data dir: `plugins/registry.json` (what is installed and approved, by the
//! module's SHA-256), a directory per plugin named by the hash of its ID with `plugin.wasm` and
//! `storage.json`, and `plugins/audit.jsonl`, a log of what plugins did, never a text of a message.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};

pub mod access;
pub mod agents;
pub mod asks;
pub mod catalog;
pub mod chat;
mod gate;
mod heard;
pub mod hints;
mod icon;
mod peer;
mod pending;
mod reads;
pub mod sends;
pub mod talk;
mod window;

use mostik_core::{ChatId, Message, Timestamp};
use mostik_ipc::cmd::{
    self, Args, CatalogArgs, Out, PluginActionArgs, PluginBackdropArgs, PluginChoiceArgs, PluginCommandArgs,
    PluginIdArgs, PluginLookArgs, PluginSettingArgs, PluginToggleArgs, PluginToolsArgs, RequestsLimitArgs,
};
use mostik_ipc::plugins::{
    AuditEntry, ChatRight, MAX_GRANT_CHATS, MAX_GRANT_HOURS, PluginChatInfo, PluginChoice, PluginEvent, PluginInfo,
    PluginSetting, PluginTool, PluginToolParam, PluginsState, Slash, may_read_all, slash,
};
use mostik_plugin_api::{
    ChatView, Clock, CommandDecl, Effect, HostCall, HostReply, Lang, Manifest, MemberView, MessageView, Permission,
    PluginCall, PluginReply, Writes, limits,
};
use mostik_plugin_host::{Plugin, PluginStorage, Runtime, checked_effects};
use mostik_yandex::clock;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tauri::{AppHandle, Emitter, Manager};

use access::{Grant, Granted, GrantedSection, Section, alive, next_grant};
use window::{Ask, Choice, Part, choose, confirm};

use super::{AppState, Live, english, live};

pub(super) use access::{chats_moved, note_folders, note_moved};
pub(super) use heard::{note_deleted, note_message};

/// Event with a [`PluginEvent`].
pub const PLUGINS_EVENT: &str = "mostik://plugins";

const DIR: &str = "plugins";
const REGISTRY: &str = "registry.json";
/// The registry being written, on the disk before the password store learns its signature and put
/// in place of [`REGISTRY`] after: should Mostik stop between the two, the next start puts it in
/// place (see [`finish_write`]).
const NEXT: &str = "registry.next";
/// The newest version of the registry's format this Mostik reads: a newer one is not taken for an empty
/// registry (that would drop every plugin and the next write would make it so). It writes the oldest one that
/// holds its records (see [`registry_version`]).
const REGISTRY_VERSION: u32 = 3;
const MODULE: &str = "plugin.wasm";
/// The installed module while an update puts the new one in its place; back at the next start
/// should the update be cut short before the registry names the new one (see `restore_module`).
const OLD_MODULE: &str = "plugin.wasm.old.tmp";
/// The publisher's signature of a signed module, kept beside it: what a record that did not
/// verify is approved again by.
const SIGNATURE: &str = "plugin.wasm.minisig";
const STORAGE: &str = "storage.json";
const AUDIT: &str = "audit.jsonl";
/// Held locked while a Mostik runs with the plugins of its data directory (see [`plugins_held`]).
/// Not a name a plugin's directory of the first builds could have (an ID starts with a letter).
const LOCK: &str = ".lock";
/// Left when removing an account's data failed: the next account to connect, the same one
/// included, removes them again first, whatever the password store says (it may not have taken
/// the owner's note away either).
const FORGET: &str = ".forget";
/// Plugins turned off while the registry could not be written (see [`note_off`]).
const OFF: &str = "off.json";
/// `*` in [`OFF`]: every plugin.
const ALL_OFF: &str = "*";
/// The largest signature file read next to a module.
const MAX_SIGNATURE_BYTES: u64 = 4096;

/// How many plugin runs may go at once, of all plugins together, and how many more for AI agents: of
/// one plugin one at a time (see [`State::agent_turns`]).
const MAX_RUNNING: usize = 2;
const MAX_AGENT_RUNNING: usize = 2;
/// How often one plugin may run, and open links.
const RUNS_PER_MINUTE: usize = 20;
/// How often one may draw a look or a backdrop: both are asked for with each theme the user looks through, and take nothing
/// from its other runs.
const DRAWINGS_PER_MINUTE: usize = 60;
const LINKS_PER_MINUTE: usize = 3;
/// How often a plugin's switches may change.
const SWITCHES_PER_MINUTE: usize = 30;
/// How often agents may call the tools of one plugin.
const TOOLS_PER_MINUTE: usize = 30;
/// History reads a tool call may make, and messages one grant may give in all (those of a run are
/// [`limits::MAX_READS`] and [`limits::MAX_OWN_READS`]).
const READS_PER_TOOL: u32 = 14;
const MESSAGES_PER_GRANT: u32 = 1000;
/// How many rights in chats a plugin may have at once, over all windows; those of all chats aside.
const MAX_GRANTS: usize = 400;
/// How many chats a window names each on its own line; more go in a few lines, by their kind.
const GRANT_LINES: usize = 10;
/// How long a grant forever has its budget of messages for; then it begins anew.
const GRANT_BUDGET_FOR: Duration = Duration::from_secs(MAX_GRANT_HOURS as u64 * 3600);
/// The most requests one search may make: a chat past it is not searched.
const READS_PER_SEARCH: u32 = 6;
/// How long a command waits for the plugin's run before it.
const COMMAND_TURN: Duration = Duration::from_millis(1500);
/// How long one history read of a plugin may wait for Telemost, and all its waiting in one run.
const READ_TIMEOUT: Duration = Duration::from_secs(5);
const RUN_WAIT: Duration = Duration::from_secs(15);
/// The most files of a message a plugin sees the names of.
const MAX_FILES: usize = 30;
/// The longest arguments of a command.
const MAX_ARGS: usize = 2000;
/// How many lines of the log are kept, of one plugin at most per quota (see [`quota`]), and how large the log may grow between two trims (it is appended to, and trimmed when it
/// passes that).
const AUDIT_KEEP: usize = 1000;
const AUDIT_KEEP_PER_QUOTA: usize = 100;
/// Of a quota of reads, how many lines of one chat are kept and shown.
const AUDIT_KEEP_PER_CHAT: usize = 20;
const AUDIT_SHOWN_PER_CHAT: usize = 5;
const AUDIT_TRIM_BYTES: u64 = 512 * 1024;
/// How many lines Preferences shows, of one plugin at most per quota.
const AUDIT_SHOWN: usize = 200;
/// The events and outcomes of the log's lines (see [`audit`]).
const AUDIT_EVENTS: [&str; 36] = [
    "install",
    "enable",
    "disable",
    "disable_all",
    "remove",
    "grant",
    "revoke",
    "accept_list",
    "command",
    "action",
    "draft",
    "setting",
    "read",
    "open_link",
    "notice",
    "storage",
    "agent",
    "agent_off",
    "tool",
    "search",
    "tools",
    "limit",
    "send",
    "prefix",
    "ask_access",
    "file",
    "withdrawn",
    "message",
    "post",
    "wake",
    "ask",
    "answer",
    "press",
    "hello",
    "look",
    "backdrop",
];
const AUDIT_OUTCOMES: [&str; 4] = ["ok", "denied", "failed", "cancelled"];
const AUDIT_SHOWN_PER_QUOTA: usize = 20;

/// What is installed and what the user approved for it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Record {
    id: String,
    /// SHA-256 of the approved module: a module changed on disk does not run.
    sha256: String,
    /// The permissions the user approved: a module that asks for others does not run.
    permissions: Vec<Permission>,
    enabled: bool,
    /// The name, version and commands of the approved module, for when it does not load (in safe
    /// mode, say): its commands are still not sent as text.
    #[serde(default)]
    name: String,
    #[serde(default)]
    version: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    commands: Vec<CommandDecl>,
    #[serde(default)]
    message_actions: Vec<mostik_plugin_api::ActionDecl>,
    /// Those texts in the other languages, where they differ: above they are in English.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    texts: BTreeMap<Lang, RecordTexts>,
    /// The rights in chats and in sections the user gave it forever.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    granted: Vec<Granted>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    sections: Vec<GrantedSection>,
    /// What goes before each message it sends, once the user set it (see `sends::prefix`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    prefix: Option<String>,
    /// The switches of the plugin's section of Preferences the user changed, and the values of its choices
    /// the user picked.
    #[serde(default)]
    settings: BTreeMap<String, bool>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    choices: BTreeMap<String, String>,
    /// The tools and prompts for AI agents the user turned off, by their keys (see
    /// `mostik_ipc::plugins::PluginTool`). Kept through updates: it only takes away.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    tools_off: BTreeSet<String>,
    /// The hash of the tools and prompts approved, when there are any: an update that changes what
    /// agents are told says so.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tools_sha: Option<String>,
    /// The names of its tools and prompts, as agents see them: no other plugin takes them while this one is
    /// installed, on or off.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    agent_names: Vec<String>,
    /// The plugin's picture, as its manifest has it: shown while the module is not loaded too.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    icon: Option<String>,
    /// Its own chat has a field the user writes in ([`Manifest::chat_input`]): an update that adds one says so.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    chat_input: bool,
    /// The publisher's minisign key, from the first install of a signed module on: only a module
    /// signed by it replaces this one.
    #[serde(default)]
    publisher: Option<String>,
    /// The number of the approval: given anew by every install, update and turning on.
    #[serde(default)]
    install: u64,
    /// The key of the chat IDs the plugin sees (hex): its own, so they match no other plugin's and
    /// name no one. New when its data go: at sign-out, and an update without them.
    #[serde(default)]
    chat_key: String,
    /// The sequence of the catalog that withdrew this module, and why: kept in the signed record, so
    /// that an older catalog put back beside it does not take the withdrawal back; only a newer one
    /// does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    withdrawn: Option<(i64, String)>,
    /// HMAC of the record with the key in the password store (`store::plugins_key`): a record
    /// written by anything but Mostik does not verify, and its plugin stays off until the user
    /// approves it again.
    #[serde(default)]
    mac: String,
}

/// What the registry and the password store know an account by.
fn owner_of(me: &str) -> String {
    sha256_hex(format!("mostik plugins of {me}").as_bytes())
}

/// What a record keeps of a manifest in one language.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RecordTexts {
    name: String,
    description: String,
    commands: Vec<CommandDecl>,
    message_actions: Vec<mostik_plugin_api::ActionDecl>,
}

impl RecordTexts {
    fn of(m: &Manifest) -> Self {
        Self {
            name: m.name.clone(),
            description: m.description.clone(),
            commands: m.commands.clone(),
            message_actions: m.message_actions.clone(),
        }
    }
}

impl Entry {
    /// The plugin gives its texts in `lang`.
    fn speak(&mut self, lang: Lang) {
        if let Some(p) = &mut self.plugin {
            p.speak(lang);
        }
    }
}

impl Record {
    /// The plugin's name in `lang`.
    fn name_in(&self, lang: Lang) -> &str {
        self.texts.get(&lang).map_or(&self.name, |t| &t.name)
    }

    /// Its names in all languages.
    fn names(&self) -> impl Iterator<Item = &str> {
        let others = self.texts.values().map(|t| t.name.as_str());
        std::iter::once(self.name.as_str()).chain(others)
    }

    fn texts_in(&self, lang: Lang) -> RecordTexts {
        self.texts.get(&lang).cloned().unwrap_or_else(|| RecordTexts {
            name: self.name.clone(),
            description: self.description.clone(),
            commands: self.commands.clone(),
            message_actions: self.message_actions.clone(),
        })
    }
}

struct Entry {
    record: Record,
    /// The loaded module, when the plugin is on and it loads and is the approved one. A plugin
    /// that is off is not loaded: its code runs only when the user calls it.
    plugin: Option<Plugin>,
    problem: Option<String>,
    /// The picture as the page gets it, drawn anew from the record's.
    icon: icon::Drawn,
}

#[derive(Default)]
struct Inner {
    loaded: bool,
    /// The plugins whose lasting grants ended in memory while neither the registry nor [`OFF`] could
    /// be written: written with the next one that ends.
    unsaved: Vec<String>,
    /// How many times chats may have left the user's list: a grant whose chats were looked up before
    /// the last one is not given.
    left: u64,
    plugins: Vec<Entry>,
    grants: BTreeMap<String, Vec<Grant>>,
    /// The sections they have rights in: what `grants` has of them comes from here.
    sections: BTreeMap<String, Vec<Section>>,
    runs: BTreeMap<String, VecDeque<Instant>>,
    drawings: BTreeMap<String, VecDeque<Instant>>,
    links: BTreeMap<String, VecDeque<Instant>>,
    switches: BTreeMap<String, VecDeque<Instant>>,
    tools: BTreeMap<String, VecDeque<Instant>>,
    /// How often each tool of a plugin was turned off: what began before does not go on after, also
    /// when it was turned on again.
    tool_epochs: BTreeMap<(String, String), u64>,
    /// The lines of the log about refused tool calls: some a minute.
    tools_denied: BTreeMap<String, VecDeque<Instant>>,
    /// The last approval number given: numbers only grow, also past a removed plugin's.
    last_install: u64,
    /// Plugins whose records did not verify (see [`Record::mac`]): they are never signed again
    /// as they are, only once the user approves them anew.
    unverified: BTreeSet<String>,
    /// The key the registry was read with, from the password store (`store::plugins_key`): what
    /// the next write signs with. And the place of the registry: its entries in the store.
    key: Option<String>,
    place: String,
    /// The signature of the registry file as it is now, when Mostik knows it for its own, and
    /// whether the password store holds it as committed (else the next write commits it first).
    current: Option<String>,
    current_committed: bool,
    /// Why the registry could not be read; it stays as it is, not written over.
    problem: Option<String>,
    /// The registry is not the one Mostik wrote last (gone, emptied, an older copy, records of
    /// another): with `problem`, until the user takes it as it is (`accept_plugins_list`). Taken
    /// silently, the plugins it lost would be gone with their publishers and their commands sent
    /// as text.
    changed_outside: bool,
    /// The session whose account the plugins' data were checked to be of (see `note_account`):
    /// plugins run only in it.
    account: Option<u64>,
    /// What the sidebar shows of the plugins' own chats, as read or last written (see `chat::info`).
    chats: BTreeMap<String, chat::Meta>,
    /// The plugins to start by a wake run, each with the number of the ask, and those to put their welcome in
    /// their chats: turned on or updated since (see `chat::tick`).
    starts: BTreeMap<String, u64>,
    starts_asked: u64,
    /// The number of the ask the last start of a plugin was taken by.
    starts_taken: BTreeMap<String, u64>,
    hellos: BTreeSet<String>,
}

impl Inner {
    /// Plugin `record` was turned on, installed or updated: it starts, and puts its welcome in its chat,
    /// at the scheduler's next look, which is now ([`State::look`]).
    fn turned_on(&mut self, record: &Record) {
        if record.permissions.contains(&Permission::Wake) {
            self.ask_start(&record.id);
        }
        if record.permissions.contains(&Permission::Chat) {
            self.hellos.insert(record.id.clone());
        }
    }

    /// Plugin `id` is to start: a new ask, whether or not one waits already.
    fn ask_start(&mut self, id: &str) {
        self.starts_asked += 1;
        self.starts.insert(id.to_owned(), self.starts_asked);
    }
}

impl Inner {
    fn entry(&self, id: &str) -> Option<&Entry> {
        self.plugins.iter().find(|e| e.record.id == id)
    }

    /// The approval a run, a grant or an answer began under is still the plugin's: it is enabled
    /// and has not been approved anew since.
    fn current(&self, id: &str, install: u64) -> Option<&Entry> {
        self.entry(id)
            .filter(|e| e.record.enabled && e.record.install == install)
    }

    fn tool_epoch(&self, id: &str, tool: &str) -> u64 {
        let key = (id.to_owned(), tool.to_owned());
        self.tool_epochs.get(&key).copied().unwrap_or(0)
    }

    /// The tools `off` of plugin `id` were turned off: their calls going on end.
    fn tools_turned_off(&mut self, id: &str, off: impl IntoIterator<Item = String>) {
        for tool in off {
            *self.tool_epochs.entry((id.to_owned(), tool)).or_default() += 1;
        }
    }

    /// Whether the call for `agent` of a tool of plugin `id` goes on: not given up, the plugin's
    /// approval and the tool as they were when it came, and what it was told of and read still the
    /// plugin's to read, in the session the plugins' data are of (no grant is of another).
    fn call_goes_on(&self, id: &str, install: u64, agent: &ForAgent) -> bool {
        let reads = |generation| {
            agent
                .told
                .iter()
                .all(|n| self.held(id, generation, install).any(|g| g.number == *n))
                && agent
                    .read
                    .iter()
                    .all(|chat| self.reads_now(id, generation, install, chat))
        };
        !agent.cancelled.load(Ordering::Relaxed)
            && self.tool_epoch(id, &agent.tool) == agent.epoch
            && self.account.is_some_and(reads)
            && self
                .current(id, install)
                .is_some_and(|e| tools_of(e).iter().any(|t| t.name == agent.tool))
    }

    /// A number for a new approval, greater than any so far, a removed plugin's included, and
    /// whatever the clock does. A record that did not verify does not count: its number is
    /// whatever wrote it, and one past 2^53 would not even reach the page.
    fn next_install(&mut self) -> u64 {
        let last = self.last_verified_install().max(self.last_install);
        self.last_install = clock::now_ms().max(last.saturating_add(1));
        self.last_install
    }

    /// The greatest approval number of the records that verified.
    fn last_verified_install(&self) -> u64 {
        self.plugins
            .iter()
            .filter(|e| !self.unverified.contains(&e.record.id))
            .map(|e| e.record.install)
            .max()
            .unwrap_or(0)
    }
}

/// Plugin state that outlives connections.
pub struct State {
    runtime: Runtime,
    inner: Arc<StdMutex<Inner>>,
    /// Held while the plugins' storage or log is read and rewritten, and while sign-out removes
    /// them: no write lands half-way or after the removal.
    files: StdMutex<()>,
    /// Held while a notification of a plugin's chat is checked and shown, and by the end of a session
    /// before it ends: none shows once its account is gone.
    notifying: StdMutex<()>,
    /// Has the scheduler look now rather than at its next tick (see `chat::start_scheduler`): a plugin was
    /// turned on, or the account of the plugins' data became known.
    look: tokio::sync::Notify,
    /// One run of a plugin at a time: a run reads its storage once and writes it back whole. A
    /// second run while one goes is refused, not queued: waiting runs would hold threads.
    runs: StdMutex<BTreeMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// Runs of all plugins at once: each holds a thread and up to 64 MB. Runs for AI agents have
    /// places of their own, so however many of them wait, the user's commands find theirs.
    slots: Arc<tokio::sync::Semaphore>,
    agent_slots: Arc<tokio::sync::Semaphore>,
    /// One call for an agent of a plugin has a place or waits for one, the others of the plugin wait
    /// behind it: a plugin whose calls are many or long keeps one place, and the next is another's.
    agent_turns: StdMutex<BTreeMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// Held by an operation that changes plugins (install, turning on, removal, grants), windows
    /// of the system included: they go one at a time.
    lifecycle: tokio::sync::Mutex<()>,
    /// Held while the registry is read the first time, and by sign-out meanwhile.
    loading: tokio::sync::Mutex<()>,
    /// Held while whose the plugins' data are is checked and settled (`note_account`): one at a
    /// time, so one never notes an account while another still removes data.
    noting: tokio::sync::Mutex<()>,
    /// What every request of a plugin to Telemost goes through.
    gate: gate::Gate,
    /// What plugins read in the last minute.
    kept: reads::Cache,
    /// The AI agents connected over MCP.
    agents: agents::Agents,
    /// The runner of AI agents plugins ask, and the answers coming.
    talk: talk::Talk,
    /// The chats that left sections of the sidebar, to be taken out of the plugins' access.
    departed: access::Departed,
    /// The messages they write.
    sends: sends::Sends,
    asks: asks::Asks,
    hints: hints::Hints,
    /// The new messages of the chats plugins may read, as they come.
    heard: heard::Heard,
    /// Mostik's catalog of reviewed plugins.
    catalog: catalog::Catalog,
    /// Started with `--safe-mode` or `MOSTIK_NO_PLUGINS=1`: no plugin module is loaded or run.
    safe_mode: bool,
}

impl Default for State {
    fn default() -> Self {
        let safe_mode = std::env::args().any(|a| a == "--safe-mode")
            || std::env::var_os("MOSTIK_NO_PLUGINS").is_some_and(|v| v != "0" && !v.is_empty());
        Self {
            runtime: Runtime::default(),
            inner: Arc::default(),
            files: StdMutex::default(),
            notifying: StdMutex::default(),
            look: tokio::sync::Notify::new(),
            runs: StdMutex::default(),
            slots: Arc::new(tokio::sync::Semaphore::new(MAX_RUNNING)),
            agent_slots: Arc::new(tokio::sync::Semaphore::new(MAX_AGENT_RUNNING)),
            agent_turns: StdMutex::default(),
            lifecycle: tokio::sync::Mutex::default(),
            noting: tokio::sync::Mutex::default(),
            gate: gate::Gate::default(),
            kept: reads::Cache::default(),
            agents: agents::Agents::default(),
            talk: talk::Talk::default(),
            departed: access::Departed::default(),
            sends: sends::Sends::default(),
            asks: asks::Asks::default(),
            hints: hints::Hints::default(),
            heard: heard::Heard::default(),
            loading: tokio::sync::Mutex::default(),
            catalog: catalog::Catalog::default(),
            safe_mode,
        }
    }
}

impl State {
    /// Plugin `id` as the gate asks: whether others that are on may make requests or send.
    fn asker(&self, id: &str) -> gate::Asker {
        let inner = lock(&self.inner);
        let others = || inner.plugins.iter().filter(|e| e.record.enabled && e.record.id != id);
        let may = |p: &[Permission]| others().any(|e| p.iter().any(|p| e.record.permissions.contains(p)));
        gate::Asker {
            id: id.to_owned(),
            others_read: may(&[Permission::ReadChats, Permission::SendMessages, Permission::Here]),
            others_send: may(&[Permission::SendMessages]),
            message: false,
        }
    }
}

fn lock<T>(m: &StdMutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// A private directory: only the user may read it, also when it was there before.
fn private_dir(dir: &Path) -> Result<(), String> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir).map_err(|e| e.to_string())?;
    // A link in the directory's place would lead the plugins' files elsewhere.
    if !std::fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir() && !link_like(&m)) {
        return Err(format!("{} is not a directory", dir.display()));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

/// Whether `meta` is of what leads elsewhere: a link, or on Windows any reparse point (a junction,
/// a mount point, whatever the file system redirects).
fn link_like(meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    meta.file_type().is_symlink()
}

/// Whether `meta` is of a link ([`link_like`]), or on Unix of a file that has another name: writing to it would write
/// elsewhere.
fn linked(meta: &std::fs::Metadata) -> bool {
    #[cfg(unix)]
    if meta.is_file() && std::os::unix::fs::MetadataExt::nlink(meta) > 1 {
        return true;
    }
    link_like(meta)
}

/// Opens `path` without waiting for a writer, should it be a pipe, and, unless `follow`, without
/// following a link: the plugins' own files are files, never links put in their place.
fn open_file(path: &Path, options: &mut std::fs::OpenOptions, follow: bool) -> std::io::Result<std::fs::File> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let no_follow = if follow { 0 } else { libc::O_NOFOLLOW };
        options.custom_flags(libc::O_NONBLOCK | no_follow);
    }
    // A link is refused on every system: on Unix O_NOFOLLOW does it as the file opens; Windows
    // opens a link as itself (FILE_FLAG_OPEN_REPARSE_POINT) and the open file is asked what it is,
    // so no link put in place between a check and the opening is followed.
    #[cfg(windows)]
    if !follow {
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        std::os::windows::fs::OpenOptionsExt::custom_flags(options, FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let refused = || std::io::Error::other("a link where a file of the plugins should be");
    if !follow && std::fs::symlink_metadata(path).is_ok_and(|m| linked(&m)) {
        return Err(refused());
    }
    let file = options.open(path)?;
    if !follow && linked(&file.metadata()?) {
        return Err(refused());
    }
    Ok(file)
}

/// The bytes of the regular file at `path` (one of the plugins' own: a link is not followed), when
/// it has at most `max`: never more is read, so a huge or endless file (a device, a pipe, one
/// swapped in) costs nothing.
fn read_bounded(path: &Path, max: usize) -> Result<Vec<u8>, String> {
    read_file(path, max, false)
}

/// [`read_bounded`] for a file the user picked, which may be a link.
fn read_file(path: &Path, max: usize, follow: bool) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let file = open_file(path, std::fs::OpenOptions::new().read(true), follow).map_err(|e| e.to_string())?;
    let meta = file.metadata().map_err(|e| e.to_string())?;
    if !meta.is_file() {
        return Err("not a file".into());
    }
    if meta.len() > max as u64 {
        return Err(format!("the file is over {max} bytes"));
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.take(max as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() > max {
        return Err(format!("the file is over {max} bytes"));
    }
    Ok(bytes)
}

/// Whether this process has the plugins of the directory `dir` to itself: a lock on a file there,
/// held while it runs (the system lets it go with the process). A second Mostik on the same data
/// (on macOS nothing else stops one) leaves them alone: two would each sign the registry as they
/// know it, and one's turning a plugin off would not stop the other. Waits a few seconds for the
/// lock: the Mostik a restart replaces may still be closing. Blocks, so not on an async thread.
fn plugins_held(dir: &Path) -> bool {
    held_lock(dir).is_some()
}

/// The lock file this process holds for `dir` (see [`plugins_held`]).
fn held_lock(dir: &Path) -> Option<&'static std::fs::File> {
    static HELD: std::sync::OnceLock<Option<std::fs::File>> = std::sync::OnceLock::new();
    HELD.get_or_init(|| {
        let mut options = std::fs::OpenOptions::new();
        options.create(true).truncate(false).read(true).write(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let file = open_file(&dir.join(LOCK), &mut options, false).ok()?;
        for _ in 0..50 {
            if file.try_lock().is_ok() {
                return Some(file);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        eprintln!("plugins: another Mostik runs with this data directory, its plugins are off here");
        None
    })
    .as_ref()
}

/// Whether the lock this process holds is still the file at its place: one removed or replaced
/// (so a second Mostik could take the new one) leaves this process no writes or runs. Unix; on
/// Windows a second Mostik does not start.
fn plugins_still_held(dir: &Path) -> bool {
    let Some(held) = held_lock(dir) else { return false };
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let same = |a: &std::fs::Metadata, b: &std::fs::Metadata| a.dev() == b.dev() && a.ino() == b.ino();
        match (held.metadata(), std::fs::symlink_metadata(dir.join(LOCK))) {
            (Ok(a), Ok(b)) => same(&a, &b),
            _ => false,
        }
    }
    #[cfg(not(unix))]
    {
        let _ = held;
        true
    }
}

/// The plugins directory, made private to the user.
fn dir(app: &AppHandle) -> Result<PathBuf, String> {
    // Local, not roaming (Windows): what plugins kept and read does not travel with a roaming
    // profile to the server and the user's other computers. The same directory elsewhere.
    let dir = app.path().app_local_data_dir().map_err(|e| e.to_string())?.join(DIR);
    private_dir(&dir)?;
    Ok(dir)
}

/// The directory of plugin `id` under `base`: named by the hash of the ID, so no ID, however it
/// is spelled, is a name the file system treats specially (`con`, a trailing dot, `..`) or shares
/// with another.
fn plugin_dir(base: &Path, id: &str) -> PathBuf {
    let hash = Sha256::digest(id.as_bytes());
    let name: String = hash.iter().take(16).map(|b| format!("{b:02x}")).collect();
    base.join(name)
}

/// The directory of plugin `id` under `base` (see [`plugin_dir`]) when it is a real directory, not a
/// link someone put in its place, which would lead the plugin's files elsewhere.
fn real_plugin_dir(base: &Path, id: &str) -> Result<PathBuf, String> {
    let dir = plugin_dir(base, id);
    match std::fs::symlink_metadata(&dir) {
        Ok(m) if m.is_dir() && !link_like(&m) => Ok(dir),
        Ok(_) => Err("the plugin's directory is not a directory".into()),
        Err(e) => Err(e.to_string()),
    }
}

/// Writes `bytes` to `path` through a temporary file of its own, so a crash leaves the old file or
/// the new one and two writers never share a temporary file. The file is the user's alone (0600):
/// the registry has the plugins' chat keys, a storage what they read.
fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    write_whole(path, bytes, true)
}

/// [`write_atomic`], on the disk by the time it returns only with `sync`: without it a power failure
/// may lose the write, never half of it, and the caller does not wait for the disk.
fn write_whole(path: &Path, bytes: &[u8], sync: bool) -> Result<(), String> {
    let tmp = written_beside(path, bytes, sync)?;
    let placed = match sync {
        // The name too: what is told of the file elsewhere (its signature) is not to outlive it.
        true => put_in_place(&tmp, path),
        false => std::fs::rename(&tmp, path).map_err(|e| e.to_string()),
    };
    if placed.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    placed
}

/// Writes `files`, each as [`write_atomic`] does: all are on the disk before the first takes its place, so what
/// fails for want of room or rights changes none of them. They take their places in the order given; should one
/// not, those before it are put back as they were.
fn write_together(files: &[(PathBuf, Vec<u8>)]) -> Result<(), String> {
    let (mut before, mut written) = (vec![], vec![]);
    let mut place = || {
        for (path, _) in files.iter().take(files.len().saturating_sub(1)) {
            before.push(match missing(path) {
                true => None,
                false => Some(read_bounded(path, chat::MAX_CHAT_FILE)?),
            });
        }
        for (path, bytes) in files {
            written.push(written_beside(path, bytes, true)?);
        }
        for (n, (tmp, (path, _))) in written.iter().zip(files).enumerate() {
            if let Err(e) = put_in_place(tmp, path) {
                for ((path, _), before) in files.iter().zip(&before).take(n) {
                    let _ = match before {
                        Some(bytes) => write_atomic(path, bytes),
                        None => std::fs::remove_file(path).map_err(|e| e.to_string()),
                    };
                }
                return Err(e);
            }
        }
        Ok(())
    };
    let placed = place();
    if placed.is_err() {
        for tmp in &written {
            let _ = std::fs::remove_file(tmp);
        }
    }
    placed
}

/// Writes `bytes` to a temporary file beside `path`, to be put in its place: where it is.
fn written_beside(path: &Path, bytes: &[u8], sync: bool) -> Result<PathBuf, String> {
    use std::io::Write;
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_extension(format!("{}.{n}.tmp", std::process::id()));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let written = options.open(&tmp).and_then(|mut f| {
        f.write_all(bytes)?;
        if sync { f.sync_all() } else { Ok(()) }
    });
    if let Err(e) = written {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.to_string());
    }
    Ok(tmp)
}

/// The largest registry and log read back.
const MAX_REGISTRY_BYTES: usize = 4 * 1024 * 1024;
const MAX_AUDIT_BYTES: usize = 4 * 1024 * 1024;
/// The largest storage file read: the quota as JSON, with room.
const MAX_STORAGE_FILE: usize = 2 * limits::MAX_STORAGE_BYTES;

/// The registry as it is written.
#[derive(Serialize, Deserialize)]
struct RegistryFile {
    version: u32,
    /// A random number of this write: no two writes of the registry have one signature.
    #[serde(default)]
    nonce: String,
    /// HMAC of the nonce and of the records' order and signatures. The password store keeps the
    /// one Mostik wrote last (`store::plugins_marks`): an older copy put back does not verify.
    #[serde(default)]
    mac: String,
    plugins: Vec<Record>,
}

fn save_registry(app: &AppHandle, inner: &mut Inner) -> Result<(), String> {
    let records = inner.plugins.iter().map(|e| e.record.clone()).collect();
    save_records(app, inner, records, None)
}

/// The HMAC of `record` with `key`: of the fields that say what the user approved and what the
/// plugin is to show, named one by one, so a field added to the record later changes nothing.
fn record_mac(key: &str, record: &Record) -> String {
    let mut fields = serde_json::json!({
        "id": record.id,
        "sha256": record.sha256,
        "permissions": record.permissions,
        "enabled": record.enabled,
        "publisher": record.publisher,
        "install": record.install,
        "chatKey": record.chat_key,
        "name": record.name,
        "version": record.version,
        "description": record.description,
        "commands": record
            .commands
            .iter()
            .map(|c| (&c.name, &c.description, &c.usage, &c.when))
            .collect::<Vec<_>>(),
        "actions": record.message_actions.iter().map(|a| (&a.id, &a.title, &a.when)).collect::<Vec<_>>(),
        "settings": record.settings,
    });
    // Only when there are any: records signed before there were pictures and tools verify as they
    // are.
    if let Some(icon) = &record.icon {
        fields["icon"] = serde_json::json!(icon);
    }
    if !record.tools_off.is_empty() {
        fields["toolsOff"] = serde_json::json!(record.tools_off);
    }
    if let Some(sha) = &record.tools_sha {
        fields["toolsSha"] = serde_json::json!(sha);
    }
    if !record.agent_names.is_empty() {
        fields["agentNames"] = serde_json::json!(record.agent_names);
    }
    if !record.texts.is_empty() {
        fields["texts"] = serde_json::json!(record.texts);
    }
    if !record.granted.is_empty() {
        fields["granted"] = serde_json::json!(record.granted);
    }
    if !record.sections.is_empty() {
        fields["sections"] = serde_json::json!(record.sections);
    }
    if let Some(prefix) = &record.prefix {
        fields["prefix"] = serde_json::json!(prefix);
    }
    if let Some(withdrawn) = &record.withdrawn {
        fields["withdrawn"] = serde_json::json!(withdrawn);
    }
    if record.chat_input {
        fields["chatInput"] = serde_json::json!(true);
    }
    if !record.choices.is_empty() {
        fields["choices"] = serde_json::json!(record.choices);
    }
    hmac_hex(key, fields.to_string().as_bytes())
}

/// The HMAC of the registry as a whole: its nonce and its records in their order, each by its ID,
/// the signature it carries (none for one that did not verify) and the HMAC of all it says, so no
/// record, signed or not, changes unseen. As JSON, so no field can pass for a part of another.
fn registry_mac(key: &str, nonce: &str, records: &[Record]) -> String {
    let text = serde_json::json!({
        "registry": "mostik plugins 2",
        "nonce": nonce,
        "records": records
            .iter()
            .map(|r| (&r.id, &r.mac, record_mac(key, r)))
            .collect::<Vec<_>>(),
    });
    hmac_hex(key, text.to_string().as_bytes())
}

fn hmac_hex(key: &str, bytes: &[u8]) -> String {
    use hmac::{Hmac, Mac};
    let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(key.as_bytes()) else {
        return String::new();
    };
    mac.update(bytes);
    mac.finalize().into_bytes().iter().map(|b| format!("{b:02x}")).collect()
}

/// Whether `record` is as Mostik signed it with `key`.
fn verified(key: &str, record: &Record) -> bool {
    !record.mac.is_empty() && record.mac == record_mac(key, record)
}

/// The registry's records with `record` in place of plugin `id`'s (or after them, for a new one).
fn records_with(inner: &Inner, id: &str, record: Record) -> Vec<Record> {
    let mut records: Vec<Record> = inner
        .plugins
        .iter()
        .filter(|e| e.record.id != id)
        .map(|e| e.record.clone())
        .collect();
    records.push(record);
    records
}

/// Writes `records` as the registry. A change that gives something is written before it is made
/// in memory: if the write fails, nothing was given. (Turning off is done in memory first: it
/// takes effect now, whatever the disk says.)
fn save_records(
    app: &AppHandle,
    inner: &mut Inner,
    mut records: Vec<Record>,
    approved: Option<&str>,
) -> Result<(), String> {
    // Without the key the registry was read with, nothing is written: a record would go unsigned,
    // or be signed unchecked.
    let key = inner
        .key
        .clone()
        .ok_or("the password store could not be had: the plugins cannot change")?;
    // Each record signed, but the ones that did not verify: they lose their signature, so no
    // later signature of the registry as a whole makes them Mostik's again (a record of an older
    // copy put back verifies on its own). The one the user `approved` just now is signed
    // whatever it was.
    for r in &mut records {
        if !inner.unverified.contains(&r.id) || approved == Some(r.id.as_str()) {
            r.mac = record_mac(&key, r);
        } else {
            r.mac.clear();
        }
    }
    let nonce = new_chat_key();
    let mac = registry_mac(&key, &nonce, &records);
    let file = RegistryFile {
        version: registry_version(&records),
        nonce,
        mac: mac.clone(),
        plugins: records,
    };
    let json = serde_json::to_vec_pretty(&file).map_err(|e| e.to_string())?;
    // No larger than it is read back: one that did not read would stop every plugin.
    if json.len() > MAX_REGISTRY_BYTES {
        return Err("too many plugins: the list of them would grow too large".into());
    }
    // The password store first holds the file as it is now as committed (a commit that failed
    // before is made now), then learns the new signature before the file has it, and keeps it as
    // the only one once the file is in place: then no older copy of the registry verifies. The new
    // file is on the disk beside the old one ([`NEXT`]) before the store learns its signature: a
    // crash before it is in place leaves it for the next start to put there, not an old file the
    // store no longer takes (which would turn every plugin off). If the store will not learn the
    // signature, nothing is put in place. Not when another Mostik may have the plugins now (the
    // lock file was replaced): checked before the password store is asked, and again after its
    // answer, which may take long.
    let held = || dir(app).is_ok_and(|d| plugins_still_held(&d));
    if !held() {
        return Err("another Mostik may be using this data directory: the plugins do not change here".into());
    }
    if let Some(current) = inner.current.as_ref().filter(|_| !inner.current_committed) {
        crate::store::set_plugins_mark(&inner.place, false, Some(current))?;
        // The store may have taken long: the file beside is not written over another Mostik's.
        if !held() {
            return Err("another Mostik may be using this data directory: the plugins do not change here".into());
        }
    }
    let base = dir(app)?;
    let next = base.join(NEXT);
    write_atomic(&next, &json)?;

    // A write given up on: its file beside goes first (if it is still this one: not another
    // Mostik's), so no start puts it in place, then its pending signature (once the store gets
    // to it): with no registry yet, it would make the next start take the missing file for one
    // removed. (Stopped between the two, the next start finds the list changed outside Mostik.)
    let given_up = |e: String| {
        if registry_mac_at(&next).as_deref() == Some(mac.as_str()) {
            let _ = std::fs::remove_file(&next);
        }
        crate::store::forget_pending_mark(&inner.place, &mac);
        e
    };
    crate::store::set_plugins_mark(&inner.place, true, Some(&mac)).map_err(given_up)?;
    if !held() {
        return Err(given_up(
            "another Mostik may be using this data directory: the plugins do not change here".into(),
        ));
    }
    put_in_place(&next, &base.join(REGISTRY)).map_err(given_up)?;
    inner.current = Some(mac.clone());
    inner.current_committed = false;
    // The registry now has every turning off of this session, the ones read from `OFF` at the
    // start included (not so for one written before the start: see `forget_account`).
    if inner.loaded {
        let _ = std::fs::remove_file(base.join(OFF));
    }
    let committed = crate::store::set_plugins_mark(&inner.place, false, Some(&mac));
    inner.current_committed = committed.is_ok();
    if let Err(e) = committed.and_then(|()| crate::store::set_plugins_mark(&inner.place, true, None)) {
        // The file is the pending one: it verifies, and is committed at the next write or start.
        eprintln!("password store: the plugins' registry: {e}");
    }
    Ok(())
}

/// Puts the file at `from` (written and synced) in place of `to`, on the disk by the time it returns.
fn put_in_place(from: &Path, to: &Path) -> Result<(), String> {
    std::fs::rename(from, to).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    if let Some(dir) = to.parent().and_then(|p| std::fs::File::open(p).ok()) {
        let _ = dir.sync_all();
    }
    Ok(())
}

/// The signature of the registry at `path`, when it reads.
fn registry_mac_at(path: &Path) -> Option<String> {
    read_bounded(path, MAX_REGISTRY_BYTES)
        .ok()
        .and_then(|bytes| parse_registry(&bytes).ok())
        .map(|file| file.mac)
}

/// The signature of the registry at `path`, when it reads and is signed with `key` as a whole.
fn signed_mac_at(path: &Path, key: &str) -> Option<String> {
    read_bounded(path, MAX_REGISTRY_BYTES)
        .ok()
        .and_then(|bytes| parse_registry(&bytes).ok())
        .filter(|file| !file.mac.is_empty() && file.mac == registry_mac(key, &file.nonce, &file.plugins))
        .map(|file| file.mac)
}

/// At the start, before the registry is read: the file a write left beside it ([`NEXT`]) is put in
/// its place when it is signed with `key` and has the signature the password store learned last
/// (`marks.pending`), and the registry is not that one: Mostik stopped after the store learned it,
/// before the file was in place. One that reads and is not that is removed: of a write given up on,
/// or not Mostik's. One that does not read, or does not go in place now (a file held open), stays
/// for the next start.
fn finish_write(dir: &Path, marks: &crate::store::PluginsMarks, key: &str) {
    let next = dir.join(NEXT);
    if missing(&next) || registry_mac_at(&next).is_none() {
        return;
    }
    let pending = marks.pending.as_deref().filter(|p| !p.is_empty());
    match pending.filter(|&p| signed_mac_at(&next, key).as_deref() == Some(p)) {
        Some(p) if signed_mac_at(&dir.join(REGISTRY), key).as_deref() == Some(p) => {
            let _ = std::fs::remove_file(&next);
        }
        Some(_) => {
            if let Err(e) = put_in_place(&next, &dir.join(REGISTRY)) {
                eprintln!("plugins: the list written last is not in place yet: {e}");
            }
        }
        None => {
            let _ = std::fs::remove_file(&next);
        }
    }
}

/// Notes plugins turned off (ID, or [`ALL_OFF`], and the approval number turning off gave) when
/// the registry could not be written: the password store or the disk refused. Turning off needs no
/// signature, so it is kept beside the registry: a record of an older approval loads off. The
/// file goes once a registry is written.
fn note_off(app: &AppHandle, off: &[(&str, u64)]) -> Result<(), String> {
    let path = dir(app)?.join(OFF);
    let mut known = read_off(&path);
    for &(id, n) in off {
        let at = known.entry(id.to_owned()).or_default();
        *at = (*at).max(n);
    }
    write_atomic(&path, &serde_json::to_vec(&known).map_err(|e| e.to_string())?)
}

/// Writes that plugins `off` (ID and the approval number turning off gave) were turned off, and the
/// lasting access of plugins `ended`, which were off, ended: into the registry, else beside it, as
/// off (see [`note_off`]: a plugin noted so loads off and without lasting access).
fn save_off(app: &AppHandle, inner: &mut Inner, off: &[(String, u64)], ended: &[String]) {
    if (off.is_empty() && ended.is_empty()) || inner.problem.is_some() {
        return;
    }
    if save_registry(app, inner).is_err() {
        let n = inner.next_install();
        let mut noted: Vec<(&str, u64)> = off.iter().map(|(id, n)| (id.as_str(), *n)).collect();
        noted.extend(ended.iter().map(|id| (id.as_str(), n)));
        let _ = note_off(app, &noted);
    }
}

/// Writes that lasting grants of plugins `ids` ended, as they have in memory. Where the registry
/// cannot be written, the plugins are off at the next start, and their lasting grants gone with it
/// (see [`note_off`]): else those the registry still has would be back.
fn save_ended(app: &AppHandle, inner: &mut Inner, ids: &[String]) -> Result<(), String> {
    let mut all = std::mem::take(&mut inner.unsaved);
    all.extend(ids.iter().filter(|id| !all.contains(id)).cloned().collect::<Vec<_>>());
    if all.is_empty() || inner.problem.is_some() {
        return Ok(());
    }
    let saved = save_registry(app, inner).or_else(|e| {
        let n = inner.next_install();
        let off: Vec<(&str, u64)> = all.iter().map(|id| (id.as_str(), n)).collect();
        note_off(app, &off).map_err(|_| e)
    });
    if saved.is_err() {
        inner.unsaved = all;
    }
    saved
}

/// The plugins [`note_off`] turned off. A file there that does not read turns every plugin off:
/// it was written to take away.
fn read_off(path: &Path) -> BTreeMap<String, u64> {
    match read_bounded(path, 64 * 1024) {
        Err(_) if missing(path) => BTreeMap::new(),
        Err(_) => BTreeMap::from([(ALL_OFF.to_owned(), u64::MAX)]),
        Ok(bytes) => {
            serde_json::from_slice(&bytes).unwrap_or_else(|_| BTreeMap::from([(ALL_OFF.to_owned(), u64::MAX)]))
        }
    }
}

/// Whether `record` was turned off after it was written (see [`note_off`]).
fn noted_off(off: &BTreeMap<String, u64>, record: &Record) -> bool {
    [record.id.as_str(), ALL_OFF]
        .iter()
        .any(|k| off.get(*k).is_some_and(|&n| n > record.install))
}

/// The version of the registry's format `records` are written in: 2 once one keeps what a Mostik of version 1
/// does not sign or read (the values of a plugin's choices, its chat's field to write in, the permissions of API 6),
/// so that such a Mostik stops at the file as a newer one's rather than take the records for changed outside it
/// and turn them all off. 3 once a plugin offers looks or a backdrop: permissions a Mostik of version 2 cannot read.
fn registry_version(records: &[Record]) -> u32 {
    let of_7 = |p: &Permission| matches!(p, Permission::Looks | Permission::Backdrop);
    if records.iter().any(|r| r.permissions.iter().any(of_7)) {
        return 3;
    }
    let of_6 = |r: &Record| {
        r.permissions
            .iter()
            .any(|p| matches!(p, Permission::Agents | Permission::Here))
    };
    match records.iter().any(|r| !r.choices.is_empty() || r.chat_input || of_6(r)) {
        true => 2,
        false => 1,
    }
}

/// The records of the registry file `bytes`: the versioned file, or the plain list the first
/// builds wrote. `Err` for anything else, a newer version included.
fn parse_registry(bytes: &[u8]) -> Result<RegistryFile, String> {
    // Never the parser's own words: they quote what the file has, and whatever wrote the file
    // would have its text in the banner and every error. Where it broke, at most.
    let at = |e: serde_json::Error| match e.line() {
        0 => "not a list of plugins".to_owned(),
        line => format!("not a list of plugins (line {line}, column {})", e.column()),
    };
    // Its version first: a newer one may have what this Mostik cannot read, and says so, not where it broke.
    #[derive(Deserialize)]
    struct Head {
        #[serde(default)]
        version: u32,
    }
    if let Ok(head) = serde_json::from_slice::<Head>(bytes)
        && head.version > REGISTRY_VERSION
    {
        return Err(format!("written by a newer Mostik (format {})", head.version));
    }
    let file: RegistryFile = serde_json::from_slice(bytes).map_err(at)?;
    if file.version > REGISTRY_VERSION {
        return Err(format!("written by a newer Mostik (format {})", file.version));
    }
    Ok(file)
}

/// What a registry read says about its records: which verify, given the password store's key and
/// the signatures it knows (`marks`). A registry that is not the one Mostik wrote last (an older
/// copy, one put together of records of different times, one of another place) has none that do;
/// no registry and no marks (the first start) is an empty one that does.
fn verified_records(file: &RegistryFile, key: &str, marks: &crate::store::PluginsMarks) -> (bool, Vec<bool>) {
    // With a signature pending, only the file that has it: one written whose commit did not go
    // through leaves the one before committed, and a copy of that one put back must not verify.
    // (A crash between noting the pending signature and the file in place leaves that file beside
    // the registry, put in place at the start: see `finish_write`.)
    let known = |mac: &str| match marks.pending.as_deref() {
        Some(pending) => pending == mac,
        None => marks.committed.as_deref() == Some(mac),
    };
    let first = file.plugins.is_empty() && file.mac.is_empty() && marks.committed.is_none() && marks.pending.is_none();
    let whole = first
        || (!file.mac.is_empty() && known(&file.mac) && file.mac == registry_mac(key, &file.nonce, &file.plugins));
    let each = file.plugins.iter().map(|r| whole && verified(key, r)).collect();
    (whole, each)
}

/// Why nothing is done with a list that is not the one Mostik wrote last.
const LIST_CHANGED: &str =
    "the list of plugins is not the one Mostik wrote last: it was removed, emptied or replaced outside Mostik";

/// Whether the password store knows a list of plugins Mostik wrote.
fn wrote_list(marks: &crate::store::PluginsMarks) -> bool {
    marks.committed.is_some() || marks.pending.is_some()
}

/// Whether there are no plugins at `dir` and nothing of any: nobody installed one here. Then there is nothing
/// of an account's to keep or to let go, and the password store is not bothered with it.
fn untouched(dir: &Path) -> bool {
    let kept = [REGISTRY, NEXT, OFF, FORGET, AUDIT];
    if !kept.iter().all(|f| missing(&dir.join(f))) {
        return false;
    }
    match std::fs::read_dir(dir) {
        Ok(entries) => !entries
            .flatten()
            .any(|e| plugin_dir_name(&e.file_name().to_string_lossy())),
        Err(_) => missing(dir),
    }
}

/// The place of the plugins' directory `dir` in the password store: a hash of its path as Mostik
/// makes it, not as the disk spells it: a directory renamed in another case (on a file system that
/// ignores case) is not another place with no signatures.
fn place(dir: &Path) -> String {
    sha256_hex(dir.to_string_lossy().as_bytes())[..16].to_owned()
}

/// Reads the registry and loads the modules once, on the first use: a module must be the approved
/// one and ask for the approved permissions, or it stays off with the reason shown. In safe mode
/// only the records are read, so they can be turned off or removed, and no module runs. A registry
/// that does not read stays as it is and is named in Preferences, never taken for an empty one.
async fn ensure_loaded(app: &AppHandle) {
    if read_plugins(app).await {
        restore_grants(app).await;
    }
}

/// [`ensure_loaded`] itself: whether the plugins were read now, not before.
async fn read_plugins(app: &AppHandle) -> bool {
    let state = app.state::<AppState>();
    let plugins = &state.plugins;
    if lock(&plugins.inner).loaded {
        return false;
    }
    // One load at a time, and none while sign-out changes the registry on disk.
    let _loading = plugins.loading.lock().await;
    if lock(&plugins.inner).loaded {
        return false;
    }
    // Without the directory the plugins are not known: named in Preferences, and asked again.
    let dir = match dir(app) {
        Ok(dir) => dir,
        Err(e) => {
            lock(&plugins.inner).problem = Some(format!("the plugins' directory: {e}"));
            return false;
        }
    };
    let runtime = plugins.runtime.clone();
    let safe_mode = plugins.safe_mode;
    let handle = app.clone();
    let loaded = tauri::async_runtime::spawn_blocking(move || {
        // The catalog last read: what it withdrew is not loaded.
        catalog::read_kept(&handle);
        let path = dir.join(REGISTRY);
        // A registry that does not read stays where it is, every start, and nothing is written
        // over it: taken for none, it would drop every plugin and the publishers they are bound to.
        let empty = || RegistryFile {
            version: REGISTRY_VERSION,
            nonce: String::new(),
            mac: String::new(),
            plugins: vec![],
        };
        if !plugins_held(&dir) {
            return (
                vec![],
                Some("another Mostik runs with this data directory: its plugins are off here".to_owned()),
                None,
                String::new(),
                None,
                false,
                BTreeSet::new(),
            );
        }
        // No other Mostik writes here now, and this one has not begun to: what is there is of one that is gone.
        remove_leftovers(&dir);
        // The key and the signatures from the password store, once: without them nothing of the
        // registry can be told to be Mostik's, so no plugin loads and nothing is written. A write
        // cut short is finished first.
        let place = place(&dir);
        let wait = crate::store::LOAD_WAIT;
        let marks = crate::store::plugins_marks(&place, wait);
        if marks.is_some() {
            talk::read_let_in(&handle, &dir, &place);
        }
        // Still this Mostik's after the wait for the store. The key is asked for here only when there
        // is such a file (then it is needed below anyway).
        let mut key_now = None;
        if let Some(marks) = marks.as_ref()
            && !missing(&dir.join(NEXT))
            && plugins_still_held(&dir)
        {
            key_now = crate::store::plugins_key(&place, wait);
            if let Some(key) = &key_now {
                finish_write(&dir, marks, key);
            }
        }
        let (file, mut problem) = match read_bounded(&path, MAX_REGISTRY_BYTES) {
            Err(_) if missing(&path) => (empty(), None),
            Err(e) => (empty(), Some(format!("{}: {e}", path.display()))),
            Ok(bytes) => match parse_registry(&bytes) {
                Ok(file) => (file, None),
                Err(e) => (empty(), Some(format!("{}: {e}", path.display()))),
            },
        };
        let mut current = None;
        let mut changed_outside = false;
        // Where nobody has plugins there is nothing to tell: no list, and none Mostik wrote. What is typed is no
        // plugin's command, and the key is made with the first one installed (see `ensure_key`).
        let none = problem.is_none() && untouched(&dir) && !marks.as_ref().is_some_and(wrote_list);
        let key = if none {
            None
        } else {
            key_now.or_else(|| crate::store::plugins_key(&place, wait))
        };
        let (key, fine) = match (key, marks) {
            _ if none => (None, vec![]),
            (Some(key), Some(marks)) => {
                let (whole, fine) = verified_records(&file, &key, &marks);
                if !whole && problem.is_none() {
                    changed_outside = true;
                    problem = Some(LIST_CHANGED.into());
                }
                // The registry the last write left pending is the one: it is committed now.
                if whole && marks.pending.as_deref() == Some(file.mac.as_str()) {
                    let _ = crate::store::set_plugins_mark(&place, false, Some(&file.mac))
                        .and_then(|()| crate::store::set_plugins_mark(&place, true, None));
                }
                if whole && !file.mac.is_empty() {
                    current = Some(file.mac.clone());
                }
                (Some(key), fine)
            }
            _ => {
                problem.get_or_insert_with(|| {
                    "the system's password store could not be had: Mostik cannot tell the list of plugins \
                     is its own, so the plugins are off"
                        .into()
                });
                (None, vec![false; file.plugins.len()])
            }
        };
        let off = read_off(&dir.join(OFF));
        // A record that did not verify and has an ID Mostik never gives (a path, a line break,
        // megabytes), or a second record of one ID, is not kept: its ID would be shown, logged
        // and used for a directory.
        let mut seen = BTreeSet::new();
        let records: Vec<(Record, bool)> = file
            .plugins
            .into_iter()
            .zip(fine)
            .filter(|(record, fine)| (*fine || mostik_plugin_api::id_ok(&record.id)) && seen.insert(record.id.clone()))
            .collect();
        let unverified: BTreeSet<String> = records
            .iter()
            .filter(|(_, fine)| !fine)
            .map(|(record, _)| record.id.clone())
            .collect();
        let entries = records
            .into_iter()
            .map(|(mut record, fine)| {
                if noted_off(&off, &record) {
                    record.enabled = false;
                    record.end_lasting();
                }
                // Data an update set aside go back or go (under the lock sign-out cleans under).
                if fine && let Ok(plugin_dir) = real_plugin_dir(&dir, &record.id) {
                    let state = handle.state::<AppState>();
                    let _files = lock(&state.plugins.files);
                    restore_aside(&plugin_dir, &record.sha256);
                    restore_module(&plugin_dir, &record.sha256);
                }
                if !fine {
                    record.enabled = false;
                    return Entry {
                        record,
                        plugin: None,
                        problem: Some(t(
                            &handle,
                            "запись о плагине изменена не Мостиком: включите плагин, чтобы одобрить его заново".into(),
                            "the record of this plugin was changed outside Mostik: turn it on to approve it again"
                                .into(),
                        )),
                        icon: icon::Drawn::default(),
                    };
                }
                // What the catalog withdrew is not loaded (it goes off below), nor anything in safe mode.
                let withdrawn = record.withdrawn.is_some()
                    || catalog::withdrawn(&handle, &record.sha256, record.publisher.as_deref()).is_some();
                if safe_mode || withdrawn {
                    Entry {
                        record,
                        plugin: None,
                        problem: None,
                        icon: icon::Drawn::default(),
                    }
                } else {
                    // One whose loading panics keeps the others from nothing.
                    let load =
                        std::panic::AssertUnwindSafe(|| load_entry(&runtime, &dir, record.clone(), lang(&handle)));
                    std::panic::catch_unwind(load).unwrap_or_else(|_| Entry {
                        record: Record {
                            enabled: false,
                            ..record.clone()
                        },
                        plugin: None,
                        problem: Some(t(
                            &handle,
                            "модуль не загружается".into(),
                            "the module cannot be loaded".into(),
                        )),
                        icon: icon::Drawn::default(),
                    })
                }
            })
            .collect::<Vec<_>>();
        (entries, problem, key, place, current, changed_outside, unverified)
    })
    .await;
    let (entries, problem, key, place, current, changed_outside, unverified) = loaded.unwrap_or_else(|e| {
        (
            vec![],
            Some(e.to_string()),
            None,
            String::new(),
            None,
            false,
            BTreeSet::new(),
        )
    });
    let mut inner = lock(&plugins.inner);
    let mut withdrawn = vec![];
    if !inner.loaded {
        inner.unverified = unverified;
        inner.key = key;
        inner.place = place;
        inner.current = current;
        inner.changed_outside = changed_outside;
        inner.plugins = entries;
        let lang = lang(app);
        for e in &mut inner.plugins {
            e.speak(lang);
        }
        // Two enabled plugins with the same command or tool (a registry written outside Mostik): the
        // later one stays off, so a command always goes to the plugin approved for it.
        for i in 1..inner.plugins.len() {
            let clash = inner.plugins[i].plugin.as_ref().is_some_and(|p| {
                inner.plugins[..i]
                    .iter()
                    .filter(|e| e.record.enabled)
                    .filter_map(|e| e.plugin.as_ref())
                    .any(|q| {
                        let (q, p) = (&q.manifest, &p.manifest);
                        q.commands.iter().any(|c| p.commands.iter().any(|d| d.name == c.name))
                            || agent_names(q).any(|n| agent_names(p).any(|m| m == n))
                    })
            });
            if clash {
                let e = &mut inner.plugins[i];
                e.record.enabled = false;
                e.plugin = None;
                e.problem = Some(tl(
                    lang,
                    "такая же команда или инструмент есть у другого плагина".into(),
                    "another plugin has one of its commands or tools".into(),
                ));
            }
            // Nor two of names that read alike (the name of a record that did not verify is
            // whatever wrote it, and it is off anyway).
            let same_name = inner.plugins[..i]
                .iter()
                .filter(|e| !inner.unverified.contains(&e.record.id))
                .any(|e| alike(e.record.names(), || inner.plugins[i].record.names()));
            if same_name && inner.plugins[i].record.enabled {
                let e = &mut inner.plugins[i];
                e.record.enabled = false;
                e.plugin = None;
                e.problem = Some(tl(
                    lang,
                    "у другого плагина похожее название".into(),
                    "another plugin has a name that looks like its name".into(),
                ));
            }
        }
        inner.problem = problem;
        inner.loaded = true;
        inner.last_install = inner.last_verified_install();
        // Records of the first builds have no chat key yet.
        let mut keyed = false;
        for e in inner.plugins.iter_mut().filter(|e| e.record.chat_key.is_empty()) {
            e.record.chat_key = new_chat_key();
            keyed = true;
        }
        // Plugins turned off beside the registry (see `note_off`) are written into it now: the
        // file beside it is not signed, and gone, it would turn them on again.
        let noted = self::dir(app).is_ok_and(|d| !missing(&d.join(OFF)));
        // And what the catalog withdrew goes off.
        withdrawn = catalog::withdraw_saved(app, &mut inner);
        if withdrawn.is_empty() && (keyed || noted) && inner.problem.is_none() {
            let _ = save_registry(app, &mut inner);
        }
    }
    drop(inner);
    for id in withdrawn {
        audit(app, &id, "withdrawn", None, "ok");
    }
    true
}

/// Gives the plugins back the rights the user gave them forever, once the plugins are
/// read, the account is known to be the one their data are of and its chats are known. A chat that
/// is no longer the account's is let go for good: it is not read again when the user is back in it.
pub(super) async fn restore_grants(app: &AppHandle) {
    // Again when chats left the list meanwhile: the list looked at may still have had them.
    for _ in 0..RESTORE_TRIES {
        if restore_grants_once(app).await {
            return;
        }
    }
}

/// How many times [`restore_grants`] begins anew.
const RESTORE_TRIES: usize = 5;

/// Takes the chats that left sections out of what plugins have there at once, before [`restore_grants`] waits
/// for the connection: no plugin reads or writes in one meanwhile by the section it left.
pub(super) fn depart_now(app: &AppHandle) {
    let state = app.state::<AppState>();
    let generation = state.session.current();
    let (gone, ended) = {
        let mut inner = lock(&state.plugins.inner);
        if !inner.loaded || inner.account != Some(generation) || inner.problem.is_some() {
            return;
        }
        let waiting = |inner: &Inner| {
            inner
                .sections
                .values()
                .flatten()
                .map(|s| s.pending.len())
                .sum::<usize>()
        };
        let before = waiting(&inner);
        let gone = inner.depart(&state.plugins.departed);
        // New chats that left before the user allowed them: the page counts them no more.
        let mut ended = waiting(&inner) != before;
        let Inner { grants, sections, .. } = &mut *inner;
        for (id, all) in grants.iter_mut() {
            let held = sections.get(id).map_or(&[][..], Vec::as_slice);
            let before = all.len();
            all.retain(|g| {
                g.section
                    .is_none_or(|n| held.iter().any(|s| s.number == n && s.chats.contains(&g.chat)))
            });
            ended |= all.len() != before;
        }
        // A section given for a time has no record: the page learns of its chat from the grants alone.
        (gone, ended)
    };
    if ended || !gone.is_empty() {
        changed(app);
    }
    save_ended_later(app, gone);
}

/// [`restore_grants`] itself; `false` when the list of chats changed while it was at it.
async fn restore_grants_once(app: &AppHandle) -> bool {
    let state = app.state::<AppState>();
    let left = lock(&state.plugins.inner).left;
    let Some(live) = state.live.lock().await.clone() else {
        return true;
    };
    let generation = state.session.current();
    let owner = owner_of(&live.me.0);
    let Ok(known) = live.shared.lock().map(|sh| access::Known::of(app, &live.me.0, &sh)) else {
        return true;
    };
    let mut different = false;
    {
        let mut inner = lock(&state.plugins.inner);
        if inner.left != left {
            return false;
        }
        if !inner.loaded || inner.account != Some(generation) || inner.problem.is_some() {
            return true;
        }
        let mut gone = inner.depart(&state.plugins.departed);
        let mut keys = Vec::new();
        let Inner {
            plugins,
            unverified,
            grants,
            sections,
            ..
        } = &mut *inner;
        for e in plugins.iter_mut().filter(|e| !unverified.contains(&e.record.id)) {
            let id = e.record.id.clone();
            let all = grants.entry(id.clone()).or_default();
            if access::record_follows(&mut e.record, &owner, &known) {
                gone.push(id.clone());
                let lasting = |h: &Grant| h.section.is_some() || h.until.is_some();
                all.retain(|h| lasting(h) || e.record.granted.iter().any(|g| g.chat == h.chat && g.right == h.right));
            }
            let install = e.record.install;
            let on = e.record.enabled && e.plugin.is_some();
            let held = sections.entry(id.clone()).or_default();
            different |= access::sections_follow(app, held, &e.record, on, generation, &known);
            keys.push((id, e.record.chat_key.clone()));
            if !on {
                continue;
            }
            let now = Instant::now();
            for g in &e.record.granted {
                let held = |h: &Grant| {
                    h.section.is_none() && h.chat == g.chat && h.right == g.right && alive(h, now, generation, install)
                };
                if !e.record.permissions.contains(&access::needs(g.right)) || all.iter().any(held) {
                    continue;
                }
                different = true;
                all.retain(|h| !(h.section.is_none() && h.chat == g.chat && h.right.writes() == g.right.writes()));
                all.push(Grant {
                    seen_as: seen_as(&e.record.chat_key, &g.chat),
                    chat: g.chat.clone(),
                    title: known.titles[&g.chat].clone(),
                    right: g.right,
                    section: None,
                    until: None,
                    generation,
                    install,
                    read: 0,
                    given: BTreeSet::new(),
                    since: now,
                    number: next_grant(),
                });
            }
        }
        for (id, key) in keys {
            different |= inner.spread(&id, &key, |c| known.titles.get(c).cloned());
        }
        drop(inner);
        different |= !gone.is_empty();
        save_ended_later(app, gone);
    }
    if different {
        changed(app);
    }
    true
}

/// What left sections while a grant was written goes out of it at once, on the disk too, before anything is read
/// by it: what was decided before the write is in both, and so is this.
fn depart_written(app: &AppHandle, inner: &mut Inner) {
    let gone = inner.depart(&app.state::<AppState>().plugins.departed);
    if !gone.is_empty()
        && let Err(e) = save_ended(app, inner, &gone)
    {
        eprintln!("plugins: lasting access that ended was not written: {e}");
    }
}

/// [`save_ended`] apart: the password store may take its time.
fn save_ended_later(app: &AppHandle, ids: Vec<String>) {
    if ids.is_empty() {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let mut inner = lock(&state.plugins.inner);
        if let Err(e) = save_ended(&app, &mut inner, &ids) {
            eprintln!("plugins: lasting access that ended was not written: {e}");
        }
    });
}

/// At a sign-out, before the network is waited for: no lasting grant is there for whoever signs in next,
/// the same account included. An expired session keeps them for its account.
pub(super) fn end_lasting(app: &AppHandle) {
    let state = app.state::<AppState>();
    let mut ended = Vec::new();
    {
        let mut inner = lock(&state.plugins.inner);
        for e in &mut inner.plugins {
            if e.record.end_lasting() {
                ended.push(e.record.id.clone());
            }
        }
    }
    save_ended_later(app, ended);
}

/// A chat of the user's became known.
pub(super) fn note_chat(app: &AppHandle) {
    restore_later(app);
}

/// [`restore_grants`] apart from the command that calls for it.
fn restore_later(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move { restore_grants(&app).await });
}

/// The title of `chat` as the windows and Preferences show it: a group's is its members' to set, so
/// on one line and with nothing hidden, and never empty, so no chat hides in a list as a blank line.
fn grant_title(app: &AppHandle, me: &str, chat: &str, title: &str) -> String {
    let title = plugin_title(title, chat);
    if chat == format!("{me}_{me}") {
        t(
            app,
            "Заметки (чат с собой)".into(),
            "Notes (your chat with yourself)".into(),
        )
    } else if title.is_empty() {
        t(app, "(чат без названия)".into(), "(a chat without a title)".into())
    } else {
        title
    }
}

/// Chats `titled` (with their titles) for a window, on one line: more than a few of them by kind, and
/// shorter, every one named. In quotes: a title is the members' text, not a word of the window, so it has
/// none of its own. Short: a long one would push the rest down.
fn chats_listed(app: &AppHandle, titled: &[(String, String)]) -> String {
    let quoted = |title: &str, most: usize| {
        let title = short(&unquoted(title), most);
        t(app, format!("«{title}»"), format!("“{title}”"))
    };
    let named = |all: &[&(String, String)], most: usize| {
        let names: Vec<String> = all.iter().map(|(_, title)| quoted(title, most)).collect();
        names.join(", ")
    };
    let all: Vec<&(String, String)> = titled.iter().collect();
    if all.len() <= GRANT_LINES {
        return named(&all, 64);
    }
    // A group's ID has a slash, a direct chat's names its two people.
    let (groups, direct): (Vec<_>, Vec<_>) = all.into_iter().partition(|(chat, _)| chat.contains('/'));
    let part = |ru: &str, en: &str, all: Vec<&(String, String)>| {
        (!all.is_empty()).then(|| {
            let (n, names) = (all.len(), named(&all, 24));
            t(app, format!("{ru} ({n}): {names}"), format!("{en} ({n}): {names}"))
        })
    };
    let parts = [
        part("группы", "groups", groups),
        part("личные чаты", "direct chats", direct),
    ];
    parts.into_iter().flatten().collect::<Vec<_>>().join("; ")
}

/// `title` without the quotes that would end the ones around it, nor what reads as them.
fn unquoted(title: &str) -> String {
    const QUOTES: &str = "«»“”„‟\"‹›″‴‶‷⁗〃〝〞〟❝❞❠❮❯❰❱＂《》〈〉⟨⟩⟪⟫〈〉≪≫⋘⋙⪡⪢⹂⸂⸃⸄⸅⸉⸊⸌⸍⸜⸝⸠⸡˝ʺˮ״‵❛❜❟ʻʼʽ‘’‚";
    let title: String = title
        .chars()
        .map(|c| if QUOTES.contains(c) { '\'' } else { c })
        .collect();
    // Two signs in a row read as one quote.
    ["<<", ">>", "''", "``", ",,"].iter().fold(title, |t, pair| {
        let one = &pair[..1];
        let mut t = t;
        while t.contains(pair) {
            t = t.replace(pair, one);
        }
        t
    })
}

/// A record's module, loaded only when it is the approved one: the file's hash is checked before
/// any of its code runs.
fn load_entry(runtime: &Runtime, dir: &Path, mut record: Record, lang: Lang) -> Entry {
    let say = |ru: &str, en: &str| tl(lang, ru.into(), en.into());
    let problem = |record: Record, why: String| {
        let mut record = record;
        record.enabled = false;
        Entry {
            record,
            plugin: None,
            problem: Some(why),
            icon: icon::Drawn::default(),
        }
    };
    if !mostik_plugin_api::id_ok(&record.id) {
        return problem(
            record,
            say(
                "неверный идентификатор плагина в реестре",
                "a bad plugin id in the registry",
            ),
        );
    }
    let unread = |path: &Path, e: String| match missing(path) {
        true => say(
            "файл модуля не найден: установите плагин заново",
            "the module file is missing: install the plugin again",
        ),
        false => format!("{}: {e}", say("файл модуля", "the module file")),
    };
    let path = match real_plugin_dir(dir, &record.id) {
        Ok(d) => d.join(MODULE),
        Err(e) => {
            let why = unread(&plugin_dir(dir, &record.id), e);
            return problem(record, why);
        }
    };
    let wasm = match read_bounded(&path, limits::MAX_MODULE_BYTES) {
        Ok(wasm) => wasm,
        Err(e) => return problem(record, unread(&path, e)),
    };
    if sha256_hex(&wasm) != record.sha256 {
        return problem(
            record,
            say(
                "файл модуля изменился после одобрения: установите плагин заново",
                "the module file changed since it was approved: install the plugin again",
            ),
        );
    }
    if !record.enabled {
        return Entry {
            record,
            plugin: None,
            problem: None,
            icon: icon::Drawn::default(),
        };
    }
    let (plugin, problem) = match runtime.load(&wasm) {
        Err(e) => (None, Some(load_error(lang, e))),
        Ok(p) if p.manifest.id != record.id => (
            None,
            Some(say("это модуль другого плагина", "the module is another plugin")),
        ),
        Ok(p) if p.manifest.publisher != record.publisher => (
            None,
            Some(say(
                "в модуле указан другой издатель",
                "the module names another publisher",
            )),
        ),
        Ok(p) if sorted(&p.manifest.permissions) != sorted(&record.permissions) => (
            Some(p),
            Some(say(
                "модуль запрашивает не те разрешения, что были одобрены",
                "the module asks for other permissions than were approved",
            )),
        ),
        Ok(p) => {
            approve(&mut record, &p);
            (Some(p), None)
        }
    };
    if problem.is_some() {
        record.enabled = false;
    }
    Entry {
        record,
        plugin,
        problem,
        icon: icon::Drawn::default(),
    }
}

/// Data an update without them set aside (`storage.json.<hash>.replaced`): if the update was done
/// (the registry names the module of that hash), they go; if it was cut short, they come back.
fn restore_aside(dir: &Path, sha256: &str) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_file())) {
        let name = e.file_name().to_string_lossy().into_owned();
        // The storage and the plugin's own chat, its data.
        let Some((file, hash)) = [STORAGE, chat::CHAT].into_iter().find_map(|file| {
            let hash = name
                .strip_prefix(&format!("{file}."))
                .and_then(|n| n.strip_suffix(".replaced"))?;
            Some((file, hash))
        }) else {
            continue;
        };
        let data = dir.join(file);
        if sha256.starts_with(hash) || !missing(&data) {
            let _ = std::fs::remove_file(e.path());
        } else {
            let _ = std::fs::rename(e.path(), data);
        }
    }
}

/// The module an update cut short set aside (see [`OLD_MODULE`]): back in place when it is the one the
/// registry names and the module there is not; else it goes.
fn restore_module(dir: &Path, sha256: &str) {
    let (module, old) = (dir.join(MODULE), dir.join(OLD_MODULE));
    if missing(&old) {
        return;
    }
    let hash = |path: &Path| {
        read_bounded(path, limits::MAX_MODULE_BYTES)
            .ok()
            .map(|b| sha256_hex(&b))
    };
    if hash(&module).as_deref() != Some(sha256) && hash(&old).as_deref() == Some(sha256) {
        let _ = std::fs::rename(&old, &module);
    } else {
        let _ = std::fs::remove_file(&old);
    }
}

/// What the record keeps of approved manifest `m`, to show and to know the plugin's commands when
/// its module is not loaded.
fn approve(record: &mut Record, plugin: &Plugin) {
    let m = plugin.manifest_in(Lang::default());
    record.permissions.clone_from(&m.permissions);
    record.name.clone_from(&m.name);
    record.version.clone_from(&m.version);
    record.description.clone_from(&m.description);
    record.commands.clone_from(&m.commands);
    record.message_actions.clone_from(&m.message_actions);
    record.icon.clone_from(&m.icon);
    record.chat_input = m.chat_input;
    record.texts = other_texts(plugin);
    record.tools_sha = plugin_tools_sha(plugin);
    record.agent_names = agent_names(m).map(str::to_owned).collect();
}

/// The texts of `plugin`'s manifest in the languages other than English, where they differ.
fn other_texts(plugin: &Plugin) -> BTreeMap<Lang, RecordTexts> {
    let english = RecordTexts::of(plugin.manifest_in(Lang::default()));
    let all = Lang::ALL.into_iter().filter(|l| *l != Lang::default());
    all.map(|l| (l, RecordTexts::of(plugin.manifest_in(l))))
        .filter(|(_, t)| *t != english)
        .collect()
}

/// The hash of what agents are told of `plugin`'s tools and prompts, in all languages.
fn plugin_tools_sha(plugin: &Plugin) -> Option<String> {
    tools_sha(&Lang::ALL.map(|l| plugin.manifest_in(l)))
}

/// The hash of what agents are told of the tools and prompts of a plugin with manifests `all`, one
/// for each language, when it has any.
fn tools_sha(all: &[&Manifest]) -> Option<String> {
    let mut told: Vec<_> = all.iter().map(|m| (&m.tools, &m.prompts)).collect();
    if told
        .iter()
        .all(|(tools, prompts)| tools.is_empty() && prompts.is_empty())
    {
        return None;
    }
    told.dedup();
    let bytes = match told.as_slice() {
        [one] => serde_json::to_vec(one),
        several => serde_json::to_vec(several),
    };
    bytes.ok().map(|b| sha256_hex(&b))
}

/// Whether any of names `a` reads as one of `b`.
fn alike<'a, 'b, B: Iterator<Item = &'b str>>(mut a: impl Iterator<Item = &'a str>, b: impl Fn() -> B) -> bool {
    a.any(|a| b().any(|b| mostik_plugin_api::names_alike(a, b)))
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

fn sorted(p: &[Permission]) -> Vec<Permission> {
    let mut p = p.to_vec();
    p.sort();
    p
}

/// A new key for the chat IDs of a plugin.
fn new_chat_key() -> String {
    let mut key = [0u8; 32];
    // Without the system's randomness no key is better than a guessable one: such a plugin sees
    // no chat IDs that would let it link anything (see `seen_as`).
    if getrandom::fill(&mut key).is_err() {
        return String::new();
    }
    key.iter().map(|b| format!("{b:02x}")).collect()
}

/// The ID of `chat` for the plugin with chat key `key`: an HMAC of Telemost's ID, so the same chat
/// reads differently to each plugin and no plugin learns the people a direct chat's ID names.
fn seen_as(key: &str, chat: &str) -> String {
    use hmac::{Hmac, Mac};
    if key.is_empty() {
        return String::new();
    }
    let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(key.as_bytes()) else {
        return String::new();
    };
    mac.update(chat.as_bytes());
    let tag = mac.finalize().into_bytes();
    let hex: String = tag.iter().take(16).map(|b| format!("{b:02x}")).collect();
    format!("c{hex}")
}

/// The plugins as the UI shows them.
fn snapshot(app: &AppHandle) -> PluginsState {
    static TAKEN: AtomicU64 = AtomicU64::new(0);
    // Before anything of it: what a later one sees is no older.
    let revision = TAKEN.fetch_add(1, Ordering::SeqCst) + 1;
    let state = app.state::<AppState>();
    let generation = state.session.current();
    let agents = state.plugins.agents.shown(generation);
    let mut refused = state.plugins.agents.refused_until();
    for (id, until) in state.plugins.asks.refused_until() {
        let of = refused.entry(id).or_default();
        *of = until.max(*of);
    }
    let agent_problem = agents::out_of_place(app).or_else(|| state.plugins.agents.problem());
    let outgoing = sends::waiting(app);
    let asks = asks::waiting(app);
    let agent_ask = agents::question(app);
    let hints = hints::shown(app);
    let lang = lang(app);
    let (catalog_info, listed) = catalog::info(app, lang);
    let withdrawn = |e: &Entry| catalog::withdrawn_problem(app, listed.as_deref(), &e.record);
    let now_ms = clock::now_ms();
    // Their own chats, read before `inner` is taken (that is taken after the files' lock).
    let with_chat: Vec<String> = {
        let inner = lock(&state.plugins.inner);
        // Not in safe mode: nothing of plugins is read then.
        let ours = inner.account == Some(generation) && !state.plugins.safe_mode;
        let chats = inner
            .plugins
            .iter()
            .filter(|e| ours && e.record.permissions.contains(&Permission::Chat));
        chats.map(|e| e.record.id.clone()).collect()
    };
    let chats: BTreeMap<String, PluginChatInfo> = with_chat
        .into_iter()
        .map(|id| {
            let info = chat::info(app, &id, Some(generation));
            (id, info)
        })
        .collect();
    // The runner, where a plugin that is on may ask agents.
    let asks_agents = lock(&state.plugins.inner)
        .plugins
        .iter()
        .any(|e| e.record.enabled && e.plugin.is_some() && e.record.permissions.contains(&Permission::Agents));
    let runner = talk::info(app, asks_agents);
    let mut inner = lock(&state.plugins.inner);
    for e in &mut inner.plugins {
        e.icon.draw(e.record.icon.as_deref());
    }
    PluginsState {
        catalog: catalog_info,
        runner,
        revision,
        requests: dir(app).map(|d| state.plugins.gate.info(&d)).unwrap_or_default(),
        agent_command: agents::command(),
        agent_problem,
        outgoing,
        asks,
        agent_ask,
        hints,
        safe_mode: state.plugins.safe_mode,
        problem: inner.problem.clone(),
        changed_outside: inner.changed_outside,
        whole: inner.loaded && inner.problem.is_none() && !inner.changed_outside,
        plugins: inner
            .plugins
            .iter()
            .map(|e| {
                // A record that did not verify shows only its ID and why: its texts and publisher
                // are whatever wrote it.
                if inner.unverified.contains(&e.record.id) {
                    return PluginInfo {
                        id: e.record.id.clone(),
                        name: mostik_plugin_api::cleaned(&e.record.id, false, 64),
                        version: String::new(),
                        description: String::new(),
                        sha256: String::new(),
                        publisher: None,
                        install: 0,
                        permissions: vec![],
                        // Only the names of its commands, so that typing one does not send it
                        // and its arguments as a message.
                        commands: e
                            .record
                            .commands
                            .iter()
                            .filter(|c| mostik_plugin_api::slug_ok(&c.name))
                            .take(limits::MAX_COMMANDS)
                            .map(|c| CommandDecl {
                                name: c.name.clone(),
                                description: String::new(),
                                usage: String::new(),
                                when: None,
                            })
                            .collect(),
                        message_actions: vec![],
                        enabled: false,
                        grants: vec![],
                        sections: vec![],
                        prefix: String::new(),
                        problem: e.problem.clone().or_else(|| withdrawn(e)),
                        settings: vec![],
                        tools: vec![],
                        agents: vec![],
                        agents_refused_until_ms: None,
                        icon: None,
                        icon_plain: false,
                        reviewed: false,
                        official: false,
                        update: None,
                        update_adds: vec![],
                        chat: None,
                        look: false,
                        backdrop: false,
                    };
                }
                let m = e.plugin.as_ref().map(|p| &p.manifest);
                let approved = approved_manifest(e);
                let kept = e.record.texts_in(lang);
                // What a record keeps of an account is shown in its sessions alone.
                let ours = inner.account == Some(generation);
                let standing = catalog::of_record(listed.as_deref(), &e.record, now_ms);
                let (update, update_adds) = standing.update.unzip();
                let (grants, sections) = if e.plugin.is_none() && ours {
                    access::shown_off(&e.record)
                } else {
                    access::shown(&inner, &e.record.id, generation, e.record.install)
                };
                PluginInfo {
                    id: e.record.id.clone(),
                    name: approved
                        .map(|m| m.name.clone())
                        .or_else(|| Some(kept.name).filter(|n| !n.is_empty()))
                        .unwrap_or_else(|| e.record.id.clone()),
                    version: m.map_or_else(|| e.record.version.clone(), |m| m.version.clone()),
                    description: m.map_or(kept.description, |m| m.description.clone()),
                    sha256: e.record.sha256.clone(),
                    publisher: e.record.publisher.as_deref().and_then(mostik_plugin_host::publisher_id),
                    install: e.record.install,
                    permissions: e.record.permissions.clone(),
                    commands: approved.map_or(kept.commands, |m| m.commands.clone()),
                    message_actions: m.map_or(kept.message_actions, |m| m.message_actions.clone()),
                    enabled: e.record.enabled,
                    grants,
                    sections,
                    prefix: if ours { sends::prefix(&e.record) } else { "" }.to_owned(),
                    problem: e.problem.clone().or_else(|| withdrawn(e)),
                    settings: approved
                        .map(|m| {
                            let on = m.settings_with(&e.record.settings);
                            let chosen = m.choices_with(&e.record.choices);
                            // The choices first, as the manifest says.
                            let choices = m.choices.iter().map(|c| PluginSetting {
                                id: c.id.clone(),
                                title: c.title.clone(),
                                description: c.description.clone(),
                                on: false,
                                choices: c
                                    .values
                                    .iter()
                                    .map(|v| PluginChoice {
                                        id: v.id.clone(),
                                        title: v.title.clone(),
                                    })
                                    .collect(),
                                chosen: chosen.get(&c.id).cloned(),
                            });
                            let switches = m.settings.iter().map(|s| PluginSetting {
                                id: s.id.clone(),
                                title: s.title.clone(),
                                description: s.description.clone(),
                                on: on.get(&s.id).copied().unwrap_or(s.default),
                                choices: vec![],
                                chosen: None,
                            });
                            choices.chain(switches).collect()
                        })
                        .unwrap_or_default(),
                    tools: all_tools(e),
                    agents_refused_until_ms: refused.get(&e.record.id).copied(),
                    agents: agents
                        .iter()
                        .filter(|a| a.plugin == e.record.id && a.install == e.record.install)
                        .map(|a| a.info.clone())
                        .collect(),
                    icon: e.icon.shown(),
                    icon_plain: e.icon.plain(),
                    reviewed: standing.reviewed,
                    official: standing.official,
                    update,
                    update_adds: update_adds.unwrap_or_default(),
                    chat: chats.get(&e.record.id).cloned(),
                    look: draws(e, Permission::Looks),
                    backdrop: draws(e, Permission::Backdrop),
                }
            })
            .collect(),
    }
}

/// Whether plugin `e` draws the messages or what is behind them (`right`) now: it is on, loads and may.
fn draws(e: &Entry, right: Permission) -> bool {
    e.record.enabled && e.record.permissions.contains(&right) && approved_manifest(e).is_some()
}

/// The manifest of plugin `e` when it answers AI agents: it is on, loads and may.
fn agents_manifest(e: &Entry) -> Option<&Manifest> {
    approved_manifest(e).filter(|_| e.record.enabled && e.record.permissions.contains(&Permission::Tools))
}

/// The tools of plugin `e` that are there now: it answers agents, the user did not turn them off,
/// and the plugin's switches they depend on are on.
fn tools_of(e: &Entry) -> Vec<&mostik_plugin_api::ToolDecl> {
    agents_manifest(e).map_or_else(Vec::new, |m| tools_left(m, &e.record))
}

fn tools_left<'m>(m: &'m Manifest, record: &Record) -> Vec<&'m mostik_plugin_api::ToolDecl> {
    let on = m.settings_with(&record.settings);
    m.tools
        .iter()
        .filter(|t| !record.tools_off.contains(&t.name))
        .filter(|t| mostik_plugin_api::switched_on(t.when.as_deref(), &on))
        .collect()
}

/// The prompts of plugin `e` that are there now, as its tools are.
fn prompts_of(e: &Entry) -> Vec<&mostik_plugin_api::PromptDecl> {
    agents_manifest(e).map_or_else(Vec::new, |m| prompts_left(m, &e.record))
}

fn prompts_left<'m>(m: &'m Manifest, record: &Record) -> Vec<&'m mostik_plugin_api::PromptDecl> {
    let on = m.settings_with(&record.settings);
    m.prompts
        .iter()
        .filter(|p| !record.tools_off.contains(&prompt_key(&p.name)))
        .filter(|p| mostik_plugin_api::switched_on(p.when.as_deref(), &on))
        .collect()
}

fn prompt_key(name: &str) -> String {
    format!("{}{name}", mostik_ipc::plugins::PROMPT)
}

/// All the tools and prompts of plugin `e` for Preferences, those turned off included.
fn all_tools(e: &Entry) -> Vec<PluginTool> {
    agents_manifest(e).map_or_else(Vec::new, |m| tools_shown(m, &e.record))
}

fn tools_shown(m: &Manifest, record: &Record) -> Vec<PluginTool> {
    let on = m.settings_with(&record.settings);
    let waits_for = |when: &Option<String>| {
        let id = when.as_ref().filter(|id| !on.get(*id).copied().unwrap_or(false))?;
        m.settings.iter().find(|s| &s.id == id).map(|s| s.title.clone())
    };
    let param = |name: &str, description: &str, required| PluginToolParam {
        name: name.to_owned(),
        description: description.to_owned(),
        required,
    };
    let tools = m.tools.iter().map(|t| PluginTool {
        key: t.name.clone(),
        title: t.title.clone(),
        description: t.description.clone(),
        params: t
            .params
            .iter()
            .map(|p| param(&p.name, &p.description, p.required))
            .collect(),
        text: None,
        on: !record.tools_off.contains(&t.name),
        writes: t.writes,
        asks_access: t.asks_access,
        waits_for: waits_for(&t.when),
    });
    let prompts = m.prompts.iter().map(|p| PluginTool {
        key: prompt_key(&p.name),
        title: p.title.clone(),
        description: p.description.clone(),
        params: p
            .params
            .iter()
            .map(|p| param(&p.name, &p.description, p.required))
            .collect(),
        text: Some(p.text.clone()),
        on: !record.tools_off.contains(&prompt_key(&p.name)),
        writes: None,
        asks_access: false,
        waits_for: waits_for(&p.when),
    });
    tools.chain(prompts).collect()
}

/// The manifest of the module when it is the approved one. A module that is not does not name the
/// plugin or its commands: the approved commands (kept in the record) stay commands, not texts to send.
fn approved_manifest(e: &Entry) -> Option<&Manifest> {
    e.plugin.as_ref().map(|p| &p.manifest).filter(|_| e.problem.is_none())
}

fn changed(app: &AppHandle) -> PluginsState {
    agents::sync(app);
    talk::sweep(app);
    heard::note_access(app);
    let state = snapshot(app);
    let _ = app.emit(
        PLUGINS_EVENT,
        PluginEvent::Changed {
            state: Box::new(state.clone()),
        },
    );
    state
}

/// Appends a line to the log: what happened and to which chat, never a text. The chat is always
/// one Mostik knows (Telemost's ID of a chat a command ran in or a grant names), never a string a
/// plugin sent. The log is appended to and trimmed once it grows past [`AUDIT_TRIM_BYTES`]: to the
/// last [`AUDIT_KEEP`] lines, of one plugin at most [`AUDIT_KEEP_PER_QUOTA`] per quota, so no plugin pushes
/// the others' lines out.
fn audit(app: &AppHandle, plugin: &str, event: &str, chat: Option<&str>, outcome: &str) {
    write_audit(app, None, plugin, event, chat, outcome);
}

/// [`audit`] for what happened in session `generation`: nothing once that session has ended, so a
/// late line does not bring back the log a sign-out removed, with the old account's chats in it.
fn audit_in(app: &AppHandle, generation: u64, plugin: &str, event: &str, chat: Option<&str>, outcome: &str) {
    write_audit(app, Some(generation), plugin, event, chat, outcome);
}

fn write_audit(app: &AppHandle, generation: Option<u64>, plugin: &str, event: &str, chat: Option<&str>, outcome: &str) {
    use std::io::Write;
    let Ok(dir) = dir(app) else { return };
    let entry = AuditEntry {
        at_ms: clock::now_ms(),
        plugin: plugin.to_owned(),
        event: event.to_owned(),
        chat_id: chat.map(|c| ChatId(c.to_owned())),
        outcome: outcome.to_owned(),
    };
    let Ok(line) = serde_json::to_string(&entry) else {
        return;
    };
    let state = app.state::<AppState>();
    let _files = lock(&state.plugins.files);
    // Checked under the lock sign-out takes to remove the log.
    if generation.is_some_and(|g| !state.session.is_current(g)) {
        return;
    }
    // Not into a log another Mostik may have now (the lock file was replaced).
    if !plugins_still_held(&dir) {
        return;
    }
    // A line that names a chat goes only into the log of the account connected now: never into
    // another's, whose data are still there (their removal failed at the change of account).
    if chat.is_some()
        && lock(&state.plugins.inner).account != Some(generation.unwrap_or_else(|| state.session.current()))
    {
        return;
    }
    let path = dir.join(AUDIT);
    let mut options = std::fs::OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    clear_way(&path);
    let file = open_file(&path, &mut options, false).ok();
    let Some(mut file) = file.filter(|f| f.metadata().is_ok_and(|m| m.is_file())) else {
        return;
    };
    // Past what is read back (its trimming failed: held open on Windows, say), nothing more is
    // added, so the log does not grow without end; it is trimmed again below, this line with it.
    if !file.metadata().is_ok_and(|m| m.len() > MAX_AUDIT_BYTES as u64) {
        let _ = writeln!(file, "{line}");
    }
    let long = file.metadata().is_ok_and(|m| m.len() > AUDIT_TRIM_BYTES);
    // Closed before it is replaced: Windows does not rename over a file open for writing.
    drop(file);
    if long {
        // A log too large to read (put there, or grown where trimming failed) starts anew with
        // this line rather than empty. One that does not read now stays for the next line.
        let too_large = std::fs::metadata(&path).is_ok_and(|m| m.len() > MAX_AUDIT_BYTES as u64);
        let trimmed = match read_bounded(&path, MAX_AUDIT_BYTES) {
            Ok(text) => trimmed_log(&String::from_utf8_lossy(&text)),
            Err(_) if too_large => format!("{line}\n"),
            Err(_) => return,
        };
        let _ = write_atomic(&path, trimmed.as_bytes());
    }
}

/// Removes what is at `path` when it is no file of its own ([`linked`], a pipe, a directory put in its place), which
/// [`open_file`] would refuse. A file stays, also one that does not open now: what is in it is not lost for that.
fn clear_way(path: &Path) {
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.is_dir() => _ = std::fs::remove_dir_all(path),
        Ok(m) if linked(&m) || !m.is_file() => _ = std::fs::remove_file(path),
        _ => {}
    }
}

/// The log `text` cut to its last [`AUDIT_KEEP`] lines, of one plugin at most
/// [`AUDIT_KEEP_PER_QUOTA`] of each [`quota`] and its [`shared`] part of them all.
fn trimmed_log(text: &str) -> String {
    let mut quotas = Quotas::new(AUDIT_KEEP_PER_QUOTA, AUDIT_KEEP_PER_CHAT);
    let kept: Vec<(String, &str)> = text
        .lines()
        .rev()
        .filter_map(|line| {
            let key = serde_json::from_str::<AuditEntry>(line).map_or_else(|_| (String::new(), 3, None), |e| quota(&e));
            let plugin = key.0.clone();
            quotas.fits(key).then_some((plugin, line))
        })
        .collect();
    let mut kept = shared(kept, AUDIT_KEEP);
    kept.reverse();
    kept.iter().map(|l| format!("{l}\n")).collect()
}

/// The session ended (a sign-out or an expired session): no grant outlives it, and no plugin runs
/// until the next account is known.
pub(super) fn end_session(state: &AppState) {
    // After a notification of a plugin's chat being shown, if one is: the account it checked ends after it.
    let _notifying = lock(&state.plugins.notifying);
    state.plugins.kept.clear();
    state.plugins.agents.end_all();
    talk::end_session(state);
    state.plugins.sends.end();
    state.plugins.asks.end();
    state.plugins.hints.end();
    state.plugins.heard.end();
    state.plugins.departed.clear();
    let mut inner = lock(&state.plugins.inner);
    inner.end_all_access();
    inner.account = None;
    inner.chats.clear();
}

/// A connection came back as another account than the one before, in the same session: what the
/// plugins were given and are doing for the one before ends. Grants and the account's check go,
/// and every plugin gets a new approval number (in memory), so no run, window or write that began
/// under the account before goes on under the next one.
pub(super) fn end_account(app: &AppHandle) {
    let state = app.state::<AppState>();
    end_session(&state);
    {
        let mut inner = lock(&state.plugins.inner);
        let first = inner.next_install();
        for (n, e) in (first..).zip(inner.plugins.iter_mut()) {
            e.record.install = n;
        }
        let last = inner.plugins.iter().map(|e| e.record.install).max().unwrap_or(0);
        inner.last_install = inner.last_install.max(last);
    }
    changed(app);
}

/// Whether this Mostik still has the plugins of its data directory (see [`plugins_still_held`]).
fn still_held(app: &AppHandle) -> bool {
    dir(app).is_ok_and(|d| plugins_still_held(&d))
}

/// At sign-out: the plugins' storage and the log go with the account's other data; the plugins
/// themselves stay installed. Whether all of it went, the chat IDs plugins saw included. If not
/// (a file held open, a registry gone or changed outside Mostik, no password store), the note of
/// whose the data are goes too (in the same session only), so the next account to connect, the
/// same one included, tries again before any plugin runs.
pub(super) async fn forget_account(app: &AppHandle, generation: Option<u64>) -> bool {
    // The plugins of another Mostik on the same data are left alone, whose note included: also
    // when this one held them first and the lock file was replaced since.
    let Ok(base) = dir(app) else { return false };
    if !tauri::async_runtime::spawn_blocking(move || plugins_still_held(&base))
        .await
        .unwrap_or(false)
    {
        return false;
    }
    let state = app.state::<AppState>();
    let Ok(dir) = dir(app) else { return false };
    // Done only once the note that it was not goes too: one left would remove the data of the
    // account at the next start.
    let done = forget_account_data(app, generation).await && {
        let _files = lock(&state.plugins.files);
        removed(&dir.join(FORGET))
    };
    if !done && generation.is_none_or(|g| state.session.is_current(g)) {
        {
            let _files = lock(&state.plugins.files);
            let _ = write_atomic(&dir.join(FORGET), b"");
        }
        let place = place(&dir);
        let _ = tauri::async_runtime::spawn_blocking(move || crate::store::set_plugins_owner(&place, None)).await;
    }
    done
}

async fn forget_account_data(app: &AppHandle, generation: Option<u64>) -> bool {
    let Ok(dir) = dir(app) else { return false };
    let state = app.state::<AppState>();
    // Only for session `generation` while it is the current one (checked under the locks): an old
    // sign-out or connection must not take the data of an account that connected since.
    let current = || generation.is_none_or(|g| state.session.is_current(g));
    // Whether every storage and the log are gone (or were not there): a file held open (Windows)
    // stays, and then the data are not to be taken for another account's.
    let mut gone = true;
    {
        let _files = lock(&state.plugins.files);
        if !current() {
            return false;
        }
        gone &= removed(&dir.join(AUDIT));
        // Not the registry or `OFF` this Mostik may be writing now: they hold no data of the
        // account (chat keys are made anew below).
        gone &= remove_temporary(&dir, true);
        match std::fs::read_dir(&dir) {
            Err(_) => gone = false,
            Ok(entries) => {
                for e in entries {
                    gone &= e.is_ok_and(|e| forget_data_at(&e.path()));
                }
            }
        }
    }
    // The chat IDs plugins saw go with their data: the next account's chats read anew. Not while
    // the registry is first read, and also when it has not been yet.
    let _loading = state.plugins.loading.lock().await;
    {
        let mut inner = lock(&state.plugins.inner);
        if !current() {
            return false;
        }
        // A registry changed outside Mostik is not renewed before the user takes it: what it was
        // may come back, keys and all (see `accept_plugins_list`, which tries again).
        if inner.changed_outside {
            return false;
        }
        if inner.problem.is_some() {
            return false;
        }
        if inner.loaded {
            // No plugins and no list of them: none is begun by a sign-out.
            if inner.plugins.is_empty() && inner.current.is_none() && missing(&dir.join(REGISTRY)) {
                return gone;
            }
            for e in &mut inner.plugins {
                e.record.chat_key = new_chat_key();
                e.record.end_lasting();
                e.record.prefix = None;
            }
            // A plugin that reads all chats does so by the word of the account that turned it on:
            // the next one turns it on itself, seeing what it reads (#115). A new approval number,
            // so no window open now turns it on again.
            let mut off = false;
            for i in 0..inner.plugins.len() {
                let e = &inner.plugins[i];
                if e.record.enabled && may_read_all(&e.record.permissions) {
                    let install = inner.next_install();
                    let e = &mut inner.plugins[i];
                    e.record.enabled = false;
                    e.record.install = install;
                    e.plugin = None;
                    off = true;
                }
            }
            let saved = save_registry(app, &mut inner).is_ok();
            drop(inner);
            if off {
                changed(app);
            }
            return gone && saved;
        }
    }
    // Off the async threads: the password store may take its time (still under `loading`).
    let app = app.clone();
    tauri::async_runtime::spawn_blocking(move || renew_unloaded(&app, &dir, gone))
        .await
        .unwrap_or(false)
}

/// [`forget_account`] for a registry not read yet: its records that verify get new chat keys.
fn renew_unloaded(app: &AppHandle, dir: &Path, gone: bool) -> bool {
    let path = dir.join(REGISTRY);
    let place = place(dir);
    match read_bounded(&path, MAX_REGISTRY_BYTES) {
        // No registry is none only where Mostik never wrote one: one it wrote may be put back,
        // its chat keys with it.
        Err(_) if missing(&path) => {
            gone && crate::store::plugins_marks(&place, crate::store::MARK_WAIT)
                .is_some_and(|m| m.committed.is_none() && m.pending.is_none())
        }
        Err(_) => false,
        Ok(bytes) => {
            let (Ok(file), Some(key), Some(marks)) = (
                parse_registry(&bytes),
                crate::store::plugins_key(&place, crate::store::MARK_WAIT),
                crate::store::plugins_marks(&place, crate::store::MARK_WAIT),
            ) else {
                return false;
            };
            // Only records that verify get a new chat key and a new signature: one written by
            // something else loses its signature.
            let (whole, fine) = verified_records(&file, &key, &marks);
            // Not the registry Mostik wrote last: left for the user to see when it is read, and
            // not renewed, so the data are not taken for the next account's.
            if !whole {
                return false;
            }
            let mut registry = Inner {
                key: Some(key),
                place,
                current: Some(file.mac.clone()).filter(|m| !m.is_empty()),
                ..Inner::default()
            };
            let mut records = file.plugins;
            let off = read_off(&dir.join(OFF));
            for (r, fine) in records.iter_mut().zip(fine) {
                r.end_lasting();
                r.prefix = None;
                // Nor does one that reads all chats stay on for the next account (see above).
                r.enabled &= !may_read_all(&r.permissions);
                if fine {
                    r.chat_key = new_chat_key();
                } else {
                    registry.unverified.insert(r.id.clone());
                }
                // What was turned off beside the registry is written into it (see `note_off`).
                if noted_off(&off, r) {
                    r.enabled = false;
                }
            }
            let saved = save_records(app, &mut registry, records, None).is_ok();
            if saved {
                let _ = std::fs::remove_file(dir.join(OFF));
            }
            gone && saved
        }
    }
}

/// Removes what a plugin keeps in its directory, when `path`, in the plugins' directory, is one: whether it
/// is gone. What leads elsewhere (a link, a junction), or cannot be told not to, is never gone into.
fn forget_data_at(path: &Path) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return missing(path);
    };
    if link_like(&meta) {
        // A link where a plugin's directory should be leads elsewhere: the link goes, not what it leads to.
        // Only such a name: the registry and the other files of the plugins stay as they are, links or not.
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        return !plugin_dir_name(&name) || removed_link(path);
    }
    if !meta.is_dir() {
        return true;
    }
    let kept = [STORAGE, chat::CHAT, chat::WAKES].map(|f| removed(&path.join(f)));
    remove_temporary(path, false) && kept.iter().all(|gone| *gone)
}

/// Removes the file at `path`; whether it is gone (or was not there).
fn removed(path: &Path) -> bool {
    match std::fs::remove_file(path) {
        Ok(()) => true,
        Err(e) => e.kind() == std::io::ErrorKind::NotFound,
    }
}

/// Whether `name` is one [`plugin_dir`] gives: 32 hex digits.
fn plugin_dir_name(name: &str) -> bool {
    name.len() == 32 && name.chars().all(|c| c.is_ascii_hexdigit())
}

/// Removes the link at `path` itself (on Windows a link to a directory is one).
fn removed_link(path: &Path) -> bool {
    std::fs::remove_file(path).is_ok() || std::fs::remove_dir(path).is_ok() || missing(path)
}

/// Whether nothing is at `path`, not even a link.
fn missing(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
}

/// Called when an account connects in session `generation`: if the plugins' storage, log and chat
/// keys are of another account (or of one not known, from before this was kept), they go as at a
/// sign-out, and this account is noted as theirs. The account is kept as a hash of its ID, in the
/// password store (`store::plugins_owner`): a note in the data directory could be written by what
/// writes there, to have the data taken for another account's. Nothing
/// is done for a connection whose session has ended (an old one finishing after another account
/// connected), nor for an account whose ID is not known (the stand-in `me`): either would remove
/// the data of the account that is theirs.
pub(super) async fn note_account(app: &AppHandle, me: &str, generation: u64) {
    let state = app.state::<AppState>();
    let known_id = me.len() >= 16 && me.chars().all(|c| c.is_ascii_hexdigit() || c == '-');
    if !known_id || !state.session.is_current(generation) {
        return;
    }
    // Known first: whether there is anything of anyone's is asked of them too (see `nothing_here`).
    read_plugins(app).await;
    // Whole, one at a time: the check, the removal of another's data and the note. One that
    // waited finds it done.
    let _noting = state.plugins.noting.lock().await;
    if !state.session.is_current(generation) || lock(&state.plugins.inner).account == Some(generation) {
        return;
    }
    let Ok(dir) = dir(app) else { return };
    let owner = owner_of(me);
    // Nobody has plugins here: nothing is another's, and the owner is noted with the first one installed.
    let nothing_here = || {
        let inner = lock(&state.plugins.inner);
        inner.loaded && inner.plugins.is_empty() && inner.current.is_none() && !inner.changed_outside && untouched(&dir)
    };
    if own_session(&state, me, generation, nothing_here).await {
        return;
    }
    let place = place(&dir);
    let asked = place.clone();
    let known =
        tauri::async_runtime::spawn_blocking(move || crate::store::plugins_owner(&asked, crate::store::MARK_WAIT))
            .await
            .ok()
            .flatten();
    // Without the password store nothing is known: plugins do not run (they are off then anyway).
    let Some(known) = known else { return };
    // Data whose removal failed are removed again first, the owner noted or not.
    let known = known.filter(|_| missing(&dir.join(FORGET)));
    if known.as_deref() != Some(owner.as_str()) {
        // The new owner is noted, and plugins run, only once the old one's data are gone.
        if !forget_account(app, Some(generation)).await || !state.session.is_current(generation) {
            return;
        }
        let noted = owner.clone();
        let saved = tauri::async_runtime::spawn_blocking(move || crate::store::set_plugins_owner(&place, Some(&noted)))
            .await
            .map_err(|e| e.to_string())
            .and_then(|r| r);
        if saved.is_err() {
            return;
        }
    }
    own_session(&state, me, generation, || true).await;
    restore_grants(app).await;
    // What is of the account is shown from now on.
    changed(app);
}

/// The data are account `me`'s, when `so` (asked under the lock the files are changed under): plugins may
/// run in session `generation`, while it is the account connected (checked under the lock a connection of
/// another account is put in place under: a note of the account before that comes late notes nothing).
/// Whether it was `so`.
async fn own_session(state: &AppState, me: &str, generation: u64, so: impl FnOnce() -> bool) -> bool {
    let slot = state.live.lock().await;
    let _files = lock(&state.plugins.files);
    if !so() {
        return false;
    }
    if state.session.is_current(generation) && slot.as_ref().is_some_and(|l| l.me.0 == me) {
        lock(&state.plugins.inner).account = Some(generation);
        // Their welcomes and starts of the session are due.
        state.plugins.look.notify_one();
    }
    true
}

/// Notes whose the plugins' data are, before the first plugin is there (see [`note_account`]): the account
/// plugins run in this session for, if any. The session it noted that in.
async fn note_first_owner(app: &AppHandle) -> Result<Option<u64>, String> {
    let state = app.state::<AppState>();
    let _noting = state.plugins.noting.lock().await;
    let generation = state.session.current();
    // The account of the session, connected now or not.
    let me = async || state.live.lock().await.as_ref().map(|live| live.me.0.clone());
    let Some(owner) = me().await else {
        return Ok(None);
    };
    if lock(&state.plugins.inner).account != Some(generation) {
        return Ok(None);
    }
    let place = place(&dir(app)?);
    let hash = owner_of(&owner);
    let noted = tauri::async_runtime::spawn_blocking(move || {
        let known = crate::store::plugins_owner(&place, crate::store::MARK_WAIT);
        match known {
            Some(known) if known.as_deref() == Some(hash.as_str()) => Ok(()),
            _ => crate::store::set_plugins_owner(&place, Some(&hash)),
        }
    });
    noted.await.map_err(|e| e.to_string())??;
    let same = state.session.is_current(generation) && me().await == Some(owner);
    Ok(same.then_some(generation))
}

/// The password store has the key the list of plugins is signed with, or now makes it: an install is not
/// asked about that could not be written.
async fn ensure_key(app: &AppHandle) -> Result<(), String> {
    let state = app.state::<AppState>();
    let place = {
        let inner = lock(&state.plugins.inner);
        if inner.key.is_some() {
            return Ok(());
        }
        inner.place.clone()
    };
    // And whether there was a list, where that could not be told when the plugins were read.
    let had = tauri::async_runtime::spawn_blocking(move || {
        let wait = crate::store::LOAD_WAIT;
        let marks = crate::store::plugins_marks(&place, wait)?;
        Some((crate::store::plugins_key(&place, wait)?, marks))
    });
    let Some((key, marks)) = had.await.map_err(|e| e.to_string())? else {
        return Err(t(
            app,
            "Системное хранилище паролей не отвечает, а без него плагины не устанавливаются. Повторите позже.".into(),
            "The system password store is not responding, and plugins cannot be installed without it. Try again later."
                .into(),
        ));
    };
    let mut inner = lock(&state.plugins.inner);
    inner.key.get_or_insert(key);
    if inner.plugins.is_empty() && inner.current.is_none() && wrote_list(&marks) {
        inner.changed_outside = true;
        inner.problem = Some(LIST_CHANGED.into());
    }
    let refused = inner.problem_refuses(app);
    drop(inner);
    if refused.is_err() {
        changed(app);
    }
    refused
}

/// A plugin that reads all chats is turned on (installed, updated) only in a session whose account is
/// known to have the plugins' data: by the account whose chats it reads, not while nobody is signed in
/// for whoever signs in next (#115).
fn read_all_needs_account(app: &AppHandle, inner: &Inner, permissions: &[Permission]) -> Result<(), String> {
    if may_read_all(permissions) && inner.account != Some(app.state::<AppState>().session.current()) {
        return Err(t(
            app,
            "Войдите в аккаунт: плагин, который читает все чаты, включает тот, чьи это чаты".into(),
            "Sign in first: a plugin that reads all chats is turned on by the account whose chats they are".into(),
        ));
    }
    Ok(())
}

/// Whether the plugins' data are known to be of the account of session `generation`; if not yet
/// (the password store answered late when it connected, say), noted now.
async fn account_known(app: &AppHandle, generation: u64) -> bool {
    let state = app.state::<AppState>();
    if lock(&state.plugins.inner).account == Some(generation) {
        return true;
    }
    if let Ok(live) = live(&state).await {
        note_account(app, &live.me.0, generation).await;
    }
    lock(&state.plugins.inner).account == Some(generation)
}

/// Removes from `dir` the temporary files of the registry that a Mostik stopped in the middle of a write left
/// ([`written_beside`]): `registry.<process>.<number>.tmp` of other processes. Only with the lock held (see
/// [`plugins_held`]): the registry alone is written under it always.
fn remove_leftovers(dir: &Path) {
    let own = std::process::id().to_string();
    let number = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = e.file_name();
        let parts: Vec<&str> = name.to_str().unwrap_or_default().split('.').collect();
        if let [stem, pid, n, "tmp"] = parts[..]
            && REGISTRY.strip_suffix(".json") == Some(stem)
            && number(pid)
            && number(n)
            && pid != own
            && e.file_type().is_ok_and(|t| t.is_file())
        {
            removed(&e.path());
        }
    }
}

/// Removes the temporary files a write cut short left in `dir`, and data an update set aside;
/// with `keep_own`, not the ones of the registry and of [`OFF`] this process may be writing now
/// (see [`write_atomic`]): they are written under `inner`, not `files`. Every other file is
/// written under `files`, so one of this process left is one a crash left (its ID used again).
/// Whether all of them are gone: data set aside that stay (a file held open on Windows) would
/// come back at the next start.
fn remove_temporary(dir: &Path, keep_own: bool) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return missing(dir);
    };
    let mut gone = true;
    let pid = std::process::id();
    let own = [
        format!("{}.{pid}.", REGISTRY.trim_end_matches(".json")),
        format!("{}.{pid}.", OFF.trim_end_matches(".json")),
        // Written under the gate's own lock; a count of requests is no data of the account.
        format!("{}.{pid}.", gate::FILE.trim_end_matches(".json")),
        // Nor are the catalog, which is the same for everyone, and the runners let in: written as they come.
        format!("catalog.{pid}."),
        format!("runners.{pid}."),
    ];
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if keep_own && name.ends_with(".tmp") && own.iter().any(|o| name.starts_with(o.as_str())) {
            continue;
        }
        // A module an update set aside is no data of the account: only `restore_module` decides on it.
        if name == OLD_MODULE {
            continue;
        }
        // Data an update set aside (see `restore_aside`) go too: they are what was let go.
        if name.ends_with(".tmp") || name.ends_with(".replaced") {
            gone &= removed(&e.path()) || std::fs::remove_dir_all(e.path()).is_ok();
        }
    }
    gone
}

/// Why turning off holds only until Mostik is closed: neither the registry nor [`OFF`] was written.
fn off_unsaved(app: &AppHandle, e: &str) -> String {
    t(
        app,
        format!("Плагины выключены до закрытия Мостика: выключение не сохранилось ({e})"),
        format!("Plugins are off until Mostik is closed: the change was not saved ({e})"),
    )
}

/// The same of one switch or tool.
fn switch_unsaved(app: &AppHandle, e: &str) -> String {
    t(
        app,
        format!("Выключено до закрытия Мостика: выключение не сохранилось ({e})"),
        format!("Off until Mostik is closed: the change was not saved ({e})"),
    )
}

/// The language of the interface, for the plugins.
fn lang(app: &AppHandle) -> Lang {
    if english(app) { Lang::En } else { Lang::Ru }
}

/// The interface is in another language: the plugins give their texts in it, also to the agents.
pub(super) fn speak(app: &AppHandle) {
    let state = app.state::<AppState>();
    {
        let mut inner = lock(&state.plugins.inner);
        if !inner.loaded {
            return;
        }
        let lang = lang(app);
        for e in &mut inner.plugins {
            e.speak(lang);
        }
    }
    changed(app);
}

/// A text in the UI language.
fn t(app: &AppHandle, ru: String, en: String) -> String {
    if english(app) { en } else { ru }
}

/// A text in `lang`.
fn tl(lang: Lang, ru: String, en: String) -> String {
    match lang {
        Lang::En => en,
        _ => ru,
    }
}

/// What permission `p` lets the plugin of manifest `m` do; of one that reads all chats (see [`may_read_all`])
/// its reading is of them all, those the user joins later too.
fn permission_text(lang: Lang, p: Permission, m: &Manifest) -> String {
    let all = may_read_all(&m.permissions);
    let (ru, en) = match p {
        Permission::ReadChats if all => (
            "читать все ваши чаты, и те, куда вас добавят позже, и видеть, кто в них есть: прочитанное он никуда не \
             передаёт, у него нет ИИ-агентов, ссылок и отправки",
            "read all your chats, those you are added to later too, and see who is in them: it sends nothing it reads \
             anywhere, it has no AI agents, links or sending",
        ),
        Permission::ReadFiles if all => (
            "читать текстовые файлы из сообщений ваших чатов",
            "read text files attached to messages in your chats",
        ),
        Permission::Commands => (
            "выполнять свои слэш-команды и видеть их аргументы и название чата",
            "run its slash commands and see their arguments and the chat's title",
        ),
        Permission::MessageActions => (
            "добавлять пункты в меню сообщения и получать выбранное сообщение",
            "add items to the message menu and get the selected message",
        ),
        Permission::Drafts => (
            "предлагать текст над полем ввода (вставляете его вы)",
            "offer text above the message field (you insert it)",
        ),
        Permission::Notices => ("показывать короткие уведомления", "show short notices"),
        Permission::Storage => ("хранить свои данные", "store its own data"),
        Permission::ReadChats => (
            "читать чаты, которые вы разрешите, и видеть, кто в них есть",
            "read the chats you allow and see who is in them",
        ),
        Permission::OpenLinks => (
            "просить открыть ссылку (каждую вы подтверждаете)",
            "ask to open links (you confirm each one)",
        ),
        Permission::Tools => (
            "отвечать ИИ-агентам, которым вы разрешите доступ (MCP): его ответы уходят агенту",
            "answer AI agents you allow (MCP), and its answers go to the agent",
        ),
        Permission::SendMessages => (
            "писать от вашего имени туда, где вы разрешите, по вызову ИИ-агента",
            "send messages in your name where you allow, when an AI agent calls it",
        ),
        Permission::AskAccess => (
            "просить у вас доступ к чатам по вызову ИИ-агента (выбираете их вы)",
            "ask you for chat access when an AI agent calls it (you pick the chats)",
        ),
        Permission::ReadFiles => (
            "читать текстовые файлы из сообщений чатов, которые вы разрешите",
            "read text files attached to messages in the chats you allow",
        ),
        Permission::Chat if m.chat_input => (
            "вести свой чат в Мостике: писать туда и получать то, что вы там пишете (в Телемост он не уходит)",
            "keep a chat of its own in Mostik: write there and get what you write there (it does not go to Telemost)",
        ),
        Permission::Chat => (
            "вести свой чат в Мостике: писать туда и узнавать, какие его кнопки вы нажали (в Телемост он не уходит)",
            "keep a chat of its own in Mostik: write there and learn which of its buttons you press (it does not go \
             to Telemost)",
        ),
        Permission::Wake => (
            "запускаться само в выбранное им время, пока Мостик открыт",
            "run by itself at times it picks, while Mostik is open",
        ),
        Permission::Agents => (
            "спрашивать ИИ-агентов на компьютере (Claude Code): то, что он им передаёт, уходит их провайдеру",
            "ask AI agents on this computer (Claude Code): what it passes them goes to their provider",
        ),
        Permission::Here => (
            "читать чат или тред, где вы набрали его команду, и сообщение, на которое вы отвечаете",
            "read the chat or thread where you typed its command, and the message you reply to",
        ),
        Permission::Looks => (
            "рисовать сообщения в чатах (включаете это вы, для этого плагин получает только цвета темы, язык Мостика и свои настройки)",
            "draw the messages in chats (you turn it on, and the plugin gets only the colours of the theme, the \
             language of Mostik and its own settings for it)",
        ),
        Permission::Backdrop => (
            "рисовать фон за сообщениями (включаете его вы, для этого плагин получает только время, цвета темы, язык Мостика, просьбу системы о меньшей анимации и свои настройки)",
            "draw a backdrop behind the messages (you turn it on, and the plugin gets only the time, the colours of \
             the theme, the language of Mostik, whether the system asks for less motion and its own settings for it)",
        ),
    };
    tl(lang, ru.into(), en.into())
}

/// A permission in a word or two, for a list of them on a line.
fn permission_name(lang: Lang, p: Permission) -> String {
    let (ru, en) = match p {
        Permission::Commands => ("слэш-команды", "slash commands"),
        Permission::MessageActions => ("меню сообщения", "message menu"),
        Permission::Drafts => ("черновики", "drafts"),
        Permission::Notices => ("уведомления", "notices"),
        Permission::Storage => ("свои данные", "own data"),
        Permission::ReadChats => ("чтение чатов", "reading chats"),
        Permission::OpenLinks => ("ссылки", "links"),
        Permission::Tools => ("ответы ИИ-агентам", "answers to AI agents"),
        Permission::SendMessages => ("сообщения от вашего имени", "messages in your name"),
        Permission::AskAccess => ("запросы доступа к чатам", "chat access requests"),
        Permission::ReadFiles => ("чтение файлов", "reading files"),
        Permission::Chat => ("свой чат", "own chat"),
        Permission::Wake => ("запуск по времени", "runs on a schedule"),
        Permission::Agents => ("ИИ-агенты", "AI agents"),
        Permission::Here => ("чат команды", "the command's chat"),
        Permission::Looks => ("вид сообщений", "looks of messages"),
        Permission::Backdrop => ("фон чатов", "chat backdrop"),
    };
    tl(lang, ru.into(), en.into())
}

/// What the consent window for installing or turning on `plugin` shows, signed by the key with fingerprint
/// `signed` if it is, replacing `old` if it does (see [`update_parts`]). What Mostik vouches for comes first:
/// what the plugin will be able to do (folded, its permissions named in a word or two beside the title), the
/// warnings about it, which never fold, the sandbox and the publisher; then the plugin's own words, folded:
/// its commands and menu items, a few of each, and its description, cut short, ID and hash. Its name and
/// version are at the top of the window ([`consent_about`]).
fn consent_parts(
    app: &AppHandle,
    plugin: &Plugin,
    signed: Option<&str>,
    old: Option<(&Record, Replaces)>,
) -> Vec<Part> {
    if let Some((old, how)) = old {
        let tools = plugin_tools_sha(plugin);
        return update_parts(lang(app), (&plugin.manifest, &plugin.sha256, tools), signed, old, how);
    }
    let (m, sha256) = (&plugin.manifest, &plugin.sha256);
    let all = may_read_all(&m.permissions);
    let mut parts = vec![Part::Fold {
        title: t(app, "Плагин сможет".into(), "The plugin will be able to".into()),
        summary: m
            .permissions
            .iter()
            .map(|p| match p {
                Permission::ReadChats if all => t(app, "чтение всех чатов".into(), "reading all chats".into()),
                p => permission_name(lang(app), *p),
            })
            .collect::<Vec<_>>()
            .join(", "),
        lines: m
            .permissions
            .iter()
            .map(|p| format!("• {}", permission_text(lang(app), *p, m)))
            .collect(),
        open: false,
    }];
    parts.extend(consent_warnings(lang(app), m).into_iter().map(Part::Warn));
    parts.push(Part::Gap);
    parts.push(Part::Line(match all {
        true => t(
            app,
            "Он работает в песочнице, без доступа к файлам, сети и вашему сеансу.".into(),
            "It runs in a sandbox, with no access to files, the network or your session.".into(),
        ),
        false => t(
            app,
            "Он работает в песочнице, без доступа к файлам, сети, вашему сеансу и чатам, которые вы не разрешили."
                .into(),
            "It runs in a sandbox, with no access to files, the network, your session or chats you did not allow."
                .into(),
        ),
    }));
    if !m.has(Permission::SendMessages) {
        // One that asks agents passes them what the warnings say, and writes in its own chat: not in Telemost's.
        let (ru, en) = match m.has(Permission::Agents) {
            true => (
                "Сам он ничего не пишет в чаты Телемоста.",
                "It writes nothing in Telemost chats by itself.",
            ),
            false => ("Сам он ничего не отправляет.", "It sends nothing by itself."),
        };
        parts.push(Part::Line(t(app, ru.into(), en.into())));
    }
    parts.push(Part::Line(match signed {
        Some(key) => t(
            app,
            format!("Подписан ключом издателя с отпечатком {key}."),
            format!("Signed with the publisher's key, fingerprint {key}."),
        ),
        None => t(
            app,
            "Не подписан: Мостик не может проверить, кто его выпустил.".into(),
            "Not signed: Mostik cannot verify who made it.".into(),
        ),
    }));
    parts.push(Part::Gap);
    let few = |all: Vec<String>| {
        let n = all.len();
        let mut shown: Vec<String> = all.into_iter().take(CONSENT_LIST).collect();
        if n > CONSENT_LIST {
            let more = n - CONSENT_LIST;
            shown.push(t(app, format!("  и ещё {more}"), format!("  and {more} more")));
        }
        shown
    };
    // Beside a fold's title: the first few of it, the rest counted.
    let named = |names: Vec<String>| {
        let n = names.len();
        let mut out = names.into_iter().take(CONSENT_LIST).collect::<Vec<_>>().join(", ");
        if n > CONSENT_LIST {
            out += &t(
                app,
                format!(" и ещё {}", n - CONSENT_LIST),
                format!(" and {} more", n - CONSENT_LIST),
            );
        }
        out
    };
    if !m.commands.is_empty() {
        parts.push(Part::Fold {
            title: t(app, "Команды".into(), "Commands".into()),
            summary: named(m.commands.iter().map(|c| format!("/{}", c.name)).collect()),
            lines: few(m
                .commands
                .iter()
                .map(|c| format!("  /{} {}", c.name, c.usage))
                .collect()),
            open: false,
        });
    }
    if !m.message_actions.is_empty() {
        let titles: Vec<String> = m.message_actions.iter().map(|a| format!("«{}»", a.title)).collect();
        parts.push(Part::Fold {
            title: t(app, "В меню сообщения".into(), "In the message menu".into()),
            summary: named(titles.clone()),
            lines: few(titles.into_iter().map(|a| format!("  {a}")).collect()),
            open: false,
        });
    }
    if !m.tools.is_empty() || !m.prompts.is_empty() {
        let tools = m.tools.iter().map(|t| format!("  {} («{}»)", t.name, t.title));
        let prompts = m.prompts.iter().map(|p| {
            t(
                app,
                format!("  сценарий {} («{}»)", p.name, p.title),
                format!("  prompt {} (“{}”)", p.name, p.title),
            )
        });
        let names = m
            .tools
            .iter()
            .map(|t| t.name.clone())
            .chain(m.prompts.iter().map(|p| p.name.clone()));
        parts.push(Part::Fold {
            title: t(app, "Для ИИ-агентов".into(), "For AI agents".into()),
            summary: named(names.collect()),
            lines: few(tools.chain(prompts).collect()),
            open: false,
        });
    }
    let mut details = vec![];
    // The plugin's own words, said to be its.
    if !m.description.is_empty() {
        details.push(t(
            app,
            format!("Описание плагина: {}", short(&m.description, 200)),
            format!("The plugin's description: {}", short(&m.description, 200)),
        ));
    }
    details.push(format!("ID: {}", m.id));
    details.push(format!("SHA-256: {}…", &sha256[..32.min(sha256.len())]));
    parts.push(Part::Fold {
        title: t(app, "О плагине".into(), "About the plugin".into()),
        summary: format!("ID: {}", m.id),
        lines: details,
        open: false,
    });
    parts
}

/// The plugin a consent window is about, at its top: its name and version, and its picture.
fn consent_about(m: &Manifest) -> Option<(String, Option<Vec<u8>>)> {
    let name = format!("{} {}", m.name, shown_version(&m.version));
    Some((name, m.icon.as_deref().and_then(icon::for_window)))
}

/// A plugin's version as the windows show it: `v1.2.0`, as Preferences does. One its author already began with a "v"
/// stays as it is.
fn shown_version(version: &str) -> String {
    match version.is_empty() || version.starts_with(['v', 'V']) {
        true => version.to_owned(),
        false => format!("v{version}"),
    }
}

/// How many commands and menu items the consent window lists; the rest are counted.
const CONSENT_LIST: usize = 5;

/// What the user should know about a set of permissions together: what a plugin reads may leave
/// through a draft the user sends or a link they open, and stays in its storage after the grant.
fn consent_warnings(lang: Lang, m: &Manifest) -> Vec<String> {
    let mut lines = vec![];
    if m.has(Permission::ReadChats) && m.has(Permission::Tools) && m.has(Permission::ReadFiles) {
        lines.push(tl(
            lang,
            "⚠ Тексты разрешённых ему чатов и файлов в них получат ИИ-агенты с доступом к нему и владельцы их моделей."
                .into(),
            "⚠ The texts of the chats you allow it, and of the files in them, go to the AI agents with access to it \
             and to their model providers."
                .into(),
        ));
    } else if m.has(Permission::ReadChats) && m.has(Permission::Tools) {
        lines.push(tl(
            lang,
            "⚠ Тексты разрешённых ему чатов получат ИИ-агенты с доступом к нему и владельцы их моделей.".into(),
            "⚠ The texts of the chats you allow it go to the AI agents with access to it and to their model providers."
                .into(),
        ));
    }
    if m.has(Permission::Tools) {
        lines.push(tl(
            lang,
            "⚠ Описания его инструментов и сценарии станут указаниями вашему агенту. Их можно прочитать в \
             настройках плагина."
                .into(),
            "⚠ Its tool descriptions and prompts become instructions to your agent. You can read them in the \
             plugin's settings."
                .into(),
        ));
    }
    if m.has(Permission::SendMessages) {
        // The plugin chooses the words of what they answer with: these may send, whatever they are called. Named
        // in the same warning, not a line of their own: one without ⚠ would look like a warning cut in two, and
        // say "tools: ." of a plugin none of whose tools sends.
        let names: Vec<&str> = m
            .tools
            .iter()
            .filter(|t| t.writes == Some(Writes::Message))
            .map(|t| t.name.as_str())
            .collect();
        let (ru_tools, en_tools) = match names.is_empty() {
            true => (String::new(), String::new()),
            false => {
                let names = names.join(", ");
                (
                    format!(" Могут отправлять его инструменты: {names}."),
                    format!(" Tools that may send: {names}."),
                )
            }
        };
        lines.push(tl(
            lang,
            format!(
                "⚠ Сообщения от вашего имени пишет агент. Каждое вы подтверждаете, но где разрешите без вопроса, он \
                 может отправить что угодно, в том числе прочитанное в других чатах.{ru_tools}"
            ),
            format!(
                "⚠ An agent writes the messages sent in your name. You confirm each one, but where you allow sending \
                 without asking, it may send anything, including what it read in other chats.{en_tools}"
            ),
        ));
    }
    if (m.has(Permission::Tools) || m.has(Permission::Agents)) && m.has(Permission::Storage) {
        lines.push(tl(
            lang,
            "⚠ Всё, что он хранит, он может отдать агенту.".into(),
            "⚠ It can give an agent anything it stores.".into(),
        ));
    }
    if m.has(Permission::Agents) {
        let what = match (m.has(Permission::ReadChats), m.has(Permission::Here)) {
            (true, true) => tl(
                lang,
                "⚠ Разрешённые ему чаты, чат, где вы набрали его команду, и всё, что вы ему пишете, уходят ИИ-агенту и \
                 его провайдеру."
                    .into(),
                "⚠ The chats you allow it, the chat where you type its command and all you write to it go to an AI \
                 agent and its provider."
                    .into(),
            ),
            (true, _) if m.has(Permission::ReadFiles) => tl(
                lang,
                "⚠ Разрешённые ему чаты, их файлы и всё, что вы ему пишете, уходят ИИ-агенту и его провайдеру.".into(),
                "⚠ The chats you allow it, their files and all you write to it go to an AI agent and its provider."
                    .into(),
            ),
            (true, _) => tl(
                lang,
                "⚠ Разрешённые ему чаты и всё, что вы ему пишете, уходят ИИ-агенту и его провайдеру.".into(),
                "⚠ The chats you allow it and all you write to it go to an AI agent and its provider.".into(),
            ),
            (false, true) => tl(
                lang,
                "⚠ Чат, где вы набрали его команду, и всё, что вы ему пишете, уходят ИИ-агенту и его провайдеру."
                    .into(),
                "⚠ The chat where you type its command and all you write to it go to an AI agent and its provider."
                    .into(),
            ),
            (false, false) => tl(
                lang,
                "⚠ Всё, что вы ему пишете, уходит ИИ-агенту и его провайдеру.".into(),
                "⚠ All you write to it goes to an AI agent and its provider.".into(),
            ),
        };
        lines.push(what);
        if m.has(Permission::MessageActions) {
            lines.push(tl(
                lang,
                "⚠ Сообщение, у которого вы выбрали его пункт меню, тоже может уйти ИИ-агенту.".into(),
                "⚠ A message you use its menu item on may go to an AI agent too.".into(),
            ));
        }
    }
    if m.has(Permission::ReadChats) && (m.has(Permission::Drafts) || m.has(Permission::OpenLinks)) {
        lines.push(tl(
            lang,
            "⚠ Прочитанное в чатах плагин может вставить в предложенный текст или ссылку. Проверяйте, что \
             отправляете и открываете."
                .into(),
            "⚠ It can put what it reads in chats into a text it suggests or a link. Check what you send and open."
                .into(),
        ));
    }
    if m.has(Permission::ReadChats) && m.has(Permission::Storage) {
        lines.push(tl(
            lang,
            "⚠ Прочитанное может остаться в его данных и после того, как разрешение на чтение кончится.".into(),
            "⚠ What it reads may stay in its data after read access ends.".into(),
        ));
    }
    // What the user gives it themselves (a command's text, a message picked in the menu) goes the
    // same ways, and so does what their agent passes to its tools.
    let given = m.has(Permission::Commands) || m.has(Permission::MessageActions);
    if m.has(Permission::Tools) && (m.has(Permission::Drafts) || m.has(Permission::OpenLinks)) {
        lines.push(tl(
            lang,
            "⚠ То, что агент передаст его инструментам, плагин может вставить в предложенный текст или ссылку.".into(),
            "⚠ It can put what the agent passes to its tools into a text it suggests or a link.".into(),
        ));
    }
    if !m.has(Permission::ReadChats)
        && given
        && (m.has(Permission::Drafts) || m.has(Permission::OpenLinks) || m.has(Permission::Storage))
    {
        lines.push(tl(
            lang,
            "⚠ То, что вы ему даёте (текст команды, выбранное сообщение), плагин может сохранить и вставить в \
             предложенный текст или ссылку, в том числе для другого чата."
                .into(),
            "⚠ It can store what you give it (command text, a selected message) and put it into a text it suggests \
             or a link, including for another chat."
                .into(),
        ));
    }
    lines
}

/// `s` cut to `max` characters, with `…` when cut.
fn short(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_owned();
    }
    s.chars().take(max - 1).chain(['…']).collect()
}

/// The name of another installed plugin that reads as `m`'s, if any: two plugins one cannot tell
/// apart in the windows, the offers and the notices. Not one whose record did not verify, whose
/// name is whatever wrote it (it would keep the real plugin out).
fn name_clash<'a>(inner: &'a Inner, plugin: &Plugin) -> Option<&'a Record> {
    let names = || Lang::ALL.into_iter().map(|l| plugin.manifest_in(l).name.as_str());
    inner
        .plugins
        .iter()
        .filter(|e| e.record.id != plugin.manifest.id && !inner.unverified.contains(&e.record.id))
        .find(|e| alike(e.record.names(), names))
        .map(|e| &e.record)
}

/// The other plugins installed, on or off: what they are named and called by stays theirs, so none passes
/// for one the user turned off. A record that did not verify counts for none: its names are whatever wrote it.
fn others<'a>(inner: &'a Inner, id: &'a str) -> impl Iterator<Item = &'a Record> {
    let others = inner.plugins.iter().map(|e| &e.record);
    others.filter(move |r| r.id != id && !inner.unverified.contains(&r.id))
}

/// The command of another plugin that `m` would take over, if any, and whose it is.
fn command_clash<'a>(inner: &'a Inner, m: &'a Manifest) -> Option<(&'a str, &'a Record)> {
    let mine = |name: &str| m.commands.iter().any(|c| c.name == name);
    let mut all = others(inner, &m.id).flat_map(|r| r.commands.iter().map(move |c| (c.name.as_str(), r)));
    all.find(|(name, _)| mine(name))
}

/// The tool or prompt of another plugin that `m` would take the name of, if any, and whose it is: agents
/// see the tools of all plugins together.
fn tool_clash<'a>(inner: &'a Inner, m: &'a Manifest) -> Option<(&'a str, &'a Record)> {
    let mine = |name: &str| agent_names(m).any(|n| n == name);
    let mut all = others(inner, &m.id).flat_map(|r| r.agent_names.iter().map(move |n| (n.as_str(), r)));
    all.find(|(name, _)| mine(name))
}

/// Why `plugin` cannot be there together with the others, when it cannot.
fn clash(app: &AppHandle, inner: &Inner, plugin: &Plugin) -> Option<String> {
    let lang = lang(app);
    let whose = |r: &Record| {
        let name = r.name_in(lang);
        match r.enabled {
            true => t(app, format!("«{name}»"), format!("“{name}”")),
            false => t(
                app,
                format!("«{name}» (он выключен: удалите его, чтобы установить этот)"),
                format!("“{name}” (it is off: remove it to install this one)"),
            ),
        }
    };
    if let Some((command, r)) = command_clash(inner, &plugin.manifest) {
        let whose = whose(r);
        return Some(t(
            app,
            format!("Команда /{command} уже есть у плагина {whose}"),
            format!("The plugin {whose} already has the command /{command}"),
        ));
    }
    if let Some((tool, r)) = tool_clash(inner, &plugin.manifest) {
        let whose = whose(r);
        return Some(t(
            app,
            format!("Инструмент или сценарий {tool} для ИИ-агентов уже есть у плагина {whose}"),
            format!("The plugin {whose} already has the AI agent tool or prompt {tool}"),
        ));
    }
    name_clash(inner, plugin).map(|other| {
        let other = whose(other);
        t(
            app,
            format!("Уже установлен плагин с таким же именем: {other}"),
            format!("A plugin with the same name is already installed: {other}"),
        )
    })
}

/// The names of `m`'s tools and prompts, as agents see them.
fn agent_names(m: &Manifest) -> impl Iterator<Item = &str> {
    let tools = m.tools.iter().map(|t| t.name.as_str());
    tools.chain(m.prompts.iter().map(|p| p.name.as_str()))
}

/// Why a file is not a plugin, in the words of the interface. What exactly is wrong in the module only its
/// author can use: that stays in English, after a word on whom it is for.
fn load_error(lang: Lang, e: mostik_plugin_host::Error) -> String {
    use mostik_plugin_host::Error;
    match e {
        Error::Version(v) if v > mostik_plugin_api::API_VERSION => tl(
            lang,
            "Плагину нужна более новая версия Мостика".into(),
            "The plugin needs a newer version of Mostik".into(),
        ),
        Error::Version(_) => tl(
            lang,
            "Плагин собран для старой версии Мостика: его нужно пересобрать".into(),
            "The plugin was built for an older version of Mostik and needs a rebuild".into(),
        ),
        Error::Invalid(why) => {
            let why = said(&why);
            tl(
                lang,
                format!("Файл не подходит как плагин. Подробности для автора плагина: {why}"),
                format!("The file is not a valid plugin. Details for its author: {why}"),
            )
        }
        Error::TimedOut | Error::OutOfFuel | Error::Failed(_) => {
            let why = run_error(lang, e);
            tl(
                lang,
                format!("Плагин не запускается: {why}"),
                format!("The plugin does not start: {why}"),
            )
        }
    }
}

/// Why a run failed, in the words of the interface.
fn run_error(lang: Lang, e: mostik_plugin_host::Error) -> String {
    use mostik_plugin_host::Error;
    match e {
        Error::TimedOut => tl(
            lang,
            "плагин работал слишком долго".into(),
            "the plugin took too long".into(),
        ),
        Error::OutOfFuel => tl(
            lang,
            "плагин сделал слишком много работы".into(),
            "the plugin did too much work".into(),
        ),
        Error::Failed(why) => {
            let why = said(&why);
            tl(
                lang,
                format!("сбой в плагине: {why}"),
                format!("the plugin failed: {why}"),
            )
        }
        e @ (Error::Invalid(_) | Error::Version(_)) => said(&e.to_string()),
    }
}

/// The words of an error may come from the module (an import's name): on one line, short.
fn said(why: &str) -> String {
    mostik_plugin_api::cleaned(why, false, 300)
}

fn refuse_in_safe_mode(app: &AppHandle) -> Result<(), String> {
    if app.state::<AppState>().plugins.safe_mode {
        return Err(t(
            app,
            "Мостик запущен в безопасном режиме: плагины выключены".into(),
            "Mostik is in safe mode: plugins are off".into(),
        ));
    }
    Ok(())
}

#[tauri::command]
pub async fn plugins(app: AppHandle) -> Result<Out<cmd::Plugins>, String> {
    ensure_loaded(&app).await;
    agents::sync(&app);
    Ok(snapshot(&app))
}

/// Installs a plugin from a `.wasm` file the user picks in the system's file dialog, after they
/// approve its permissions. A module whose manifest names a publisher needs its signature
/// (`<file>.minisig`) by that key. The same ID replaces the installed plugin, and only a module of
/// the same publisher replaces a signed one; its data go over only when the user says so, or when
/// the same publisher signed both.
#[tauri::command]
pub async fn install_plugin(app: AppHandle) -> Result<Out<cmd::InstallPlugin>, String> {
    use tauri_plugin_dialog::DialogExt;
    refuse_in_safe_mode(&app)?;
    ensure_loaded(&app).await;
    let state = app.state::<AppState>();
    let _one = one_at_a_time(&app, &state)?;
    // Before a file is picked and its module run for the manifest: nothing could be installed.
    lock(&state.plugins.inner).problem_refuses(&app)?;
    ensure_key(&app).await?;
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .add_filter("Mostik plugin", &["wasm"])
        .pick_file(move |picked| {
            let _ = tx.send(picked);
        });
    let Some(path) = rx.await.ok().flatten().and_then(|p| p.into_path().ok()) else {
        return Ok(snapshot(&app));
    };
    let picked = path.clone();
    // Not waited for long: a file that does not answer (a pipe on Windows, a share gone away)
    // must not hold the window lock, and with it every change of the plugins. A read given up on
    // still holds its thread: two at most are left so, then picking waits for them.
    static READING: AtomicU64 = AtomicU64::new(0);
    if READING.load(Ordering::Relaxed) >= 2 {
        return Err(t(
            &app,
            "Выбранные раньше файлы ещё читаются: попробуйте позже".into(),
            "Previously selected files are still being read: try again later".into(),
        ));
    }
    READING.fetch_add(1, Ordering::Relaxed);
    let chosen = picked.clone();
    let read = tokio::time::timeout(
        Duration::from_secs(20),
        tauri::async_runtime::spawn_blocking(move || {
            let wasm = read_file(&picked, limits::MAX_MODULE_BYTES, true);
            let signature = read_signature(&picked);
            READING.fetch_sub(1, Ordering::Relaxed);
            (wasm, signature)
        }),
    )
    .await
    .map_err(|_| t(&app, "Файл не читается".into(), "The file cannot be read".into()))?
    .map_err(|e| e.to_string())?;
    let (wasm, signature) = read;
    let signature = signature.map_err(|e| {
        t(
            &app,
            format!("Подпись рядом с файлом не читается: {e}"),
            format!("The signature next to the file cannot be read: {e}"),
        )
    })?;
    let wasm = wasm.map_err(|e| match missing(&chosen) {
        true => t(&app, "Файл не найден".into(), "The file is not found".into()),
        false => t(
            &app,
            format!("Файл не подходит как плагин: {e}"),
            format!("The file is not a valid plugin: {e}"),
        ),
    })?;
    install_module(&app, wasm, signature, Source::File(path)).await
}

/// Whether a plugin is being downloaded from the catalog (see [`install_from_catalog`]).
static CATALOG_DOWNLOAD: AtomicBool = AtomicBool::new(false);

/// Ends a download from the catalog however it ends.
struct Downloading;

impl Drop for Downloading {
    fn drop(&mut self) {
        CATALOG_DOWNLOAD.store(false, Ordering::SeqCst);
    }
}

/// Installs plugin `id` from Mostik's catalog, or updates it to the newest version there this
/// Mostik runs: the module is the one the catalog pins by its hash, signed by the publisher the
/// catalog names, and goes in as a file would, the window of the system included.
#[tauri::command]
pub async fn install_from_catalog(
    app: AppHandle,
    args: Args<cmd::InstallFromCatalog>,
) -> Result<Out<cmd::InstallFromCatalog>, String> {
    let PluginIdArgs { id } = args;
    refuse_in_safe_mode(&app)?;
    ensure_loaded(&app).await;
    let state = app.state::<AppState>();
    lock(&state.plugins.inner).problem_refuses(&app)?;
    // One download at a time, not queued: each holds a whole module before its window shows.
    if CATALOG_DOWNLOAD.swap(true, Ordering::SeqCst) {
        return Err(t(
            &app,
            "Плагин из каталога уже загружается".into(),
            "A plugin from the catalog is being downloaded already".into(),
        ));
    }
    let downloading = Downloading;
    // From the catalog as it is now: one read a while ago may still list what was withdrawn since.
    catalog::refresh(&app).await?;
    let pick = catalog::pick(&app, &id)?;
    // Downloaded before the other windows are held: it may take a while.
    let wasm = catalog::download(&app, &pick).await?;
    drop(downloading);
    let _one = one_at_a_time(&app, &state)?;
    lock(&state.plugins.inner).problem_refuses(&app)?;
    ensure_key(&app).await?;
    let signature = Some(pick.minisig.clone());
    install_module(&app, wasm, signature, Source::Catalog(pick)).await
}

/// Mostik's catalog of reviewed plugins for the plugins' page: as known, and read again in the
/// background when `refresh`, or when the checks for updates are on and it is a few minutes old.
#[tauri::command]
pub async fn plugin_catalog(app: AppHandle, args: Args<cmd::PluginCatalog>) -> Result<Out<cmd::PluginCatalog>, String> {
    let CatalogArgs { refresh } = args;
    ensure_loaded(&app).await;
    catalog::on_page(&app, refresh);
    Ok(snapshot(&app))
}

/// Where the module to install comes from.
enum Source {
    /// A file the user picked.
    File(PathBuf),
    /// The version Mostik's catalog names.
    Catalog(catalog::Pick),
}

/// Where the module to install comes from, for the consent window, as far as Mostik's catalog
/// tells.
fn origin_text(app: &AppHandle, source: &Source, sha256: &str) -> String {
    let (ru, en) = match source {
        Source::Catalog(pick) if pick.official => (
            "Из каталога Мостика, от разработчиков Мостика.",
            "From Mostik's catalog, by Mostik's developers.",
        ),
        Source::Catalog(_) => (
            "Из каталога проверенных плагинов Мостика.",
            "From Mostik's catalog of reviewed plugins.",
        ),
        Source::File(_) => match catalog::reviewed(app, sha256) {
            Some(true) => (
                "Этот файл есть в каталоге проверенных плагинов Мостика.",
                "This file is in Mostik's catalog of reviewed plugins.",
            ),
            Some(false) => (
                "Не проверен: этого файла нет в каталоге проверенных плагинов Мостика.",
                "Not reviewed: this file is not in Mostik's catalog of reviewed plugins.",
            ),
            None => (
                "Не проверен: каталог Мостика не загружен, сверить с ним файл нельзя.",
                "Not reviewed: Mostik's catalog is not loaded, so the file cannot be checked against it.",
            ),
        },
    };
    t(app, ru.into(), en.into())
}

/// Installs module `wasm`, with `signature` beside it, from `source`, after the user approves its
/// permissions: the part of [`install_plugin`] and [`install_from_catalog`] after the module is
/// had. The caller holds [`one_at_a_time`].
async fn install_module(
    app: &AppHandle,
    wasm: Vec<u8>,
    signature: Option<String>,
    source: Source,
) -> Result<PluginsState, String> {
    let state = app.state::<AppState>();
    // The module runs here only for its manifest, in the sandbox with nothing to ask for.
    let runtime = state.plugins.runtime.clone();
    let bytes = wasm.clone();
    let mut plugin = tauri::async_runtime::spawn_blocking(move || runtime.load(&bytes))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| load_error(lang(app), e))?;
    plugin.speak(lang(app));
    let m = plugin.manifest.clone();
    // From the catalog, the module is the version it names: the same plugin, version, publisher and
    // permissions.
    if let Source::Catalog(pick) = &source
        && !catalog::matches(pick, &m)
    {
        return Err(t(
            app,
            "Модуль не совпадает с записью каталога, плагин не установлен".into(),
            "The module does not match its catalog entry, so the plugin was not installed".into(),
        ));
    }
    let file = match &source {
        Source::File(path) => file_name(path),
        Source::Catalog(_) => MODULE.to_owned(),
    };
    let signed = match &m.publisher {
        // A signature the module names no key for: whoever expects a signed plugin gets another.
        None if signature.is_some() => {
            return Err(t(
                app,
                format!(
                    "Рядом с файлом лежит подпись {}.minisig, но модуль не называет ключ издателя: подписан другой \
                     плагин",
                    file
                ),
                format!(
                    "There is a signature {}.minisig next to the file, but the module names no publisher key: the \
                     signed plugin is a different one",
                    file
                ),
            ));
        }
        None => None,
        Some(key) => {
            let Some(signature) = &signature else {
                return Err(t(
                    app,
                    format!("Плагин подписан, но рядом с файлом нет подписи {}.minisig", file),
                    format!(
                        "The plugin is signed, but there is no {}.minisig signature next to the file",
                        file
                    ),
                ));
            };
            let id = mostik_plugin_host::verify_publisher(&wasm, key, signature).map_err(|e| {
                t(
                    app,
                    format!("Подпись плагина недействительна: {e}"),
                    format!("The plugin signature is not valid: {e}"),
                )
            })?;
            Some(id)
        }
    };
    // What the catalog withdrew is not installed; and a plugin it holds, only from its publisher:
    // a module of the same ID by another is not that plugin.
    if let Some(why) = catalog::withdrawn(app, &plugin.sha256, m.publisher.as_deref()) {
        return Err(catalog::withdrawn_text(app, &why));
    }
    if let Some((publisher, name)) = catalog::holder(app, &m.id)
        && m.publisher.as_ref() != Some(&publisher)
    {
        return Err(t(
            app,
            format!(
                "В каталоге Мостика ID {} принадлежит плагину «{name}» другого издателя, и этот файл не он. \
                 «{name}» устанавливается из каталога.",
                m.id
            ),
            format!(
                "In Mostik's catalog, ID {} belongs to the plugin “{name}” by another publisher, and this file is \
                 not it. Install “{name}” from the catalog.",
                m.id
            ),
        ));
    }
    let installed = {
        let inner = lock(&state.plugins.inner);
        inner.problem_refuses(app)?;
        if let Some(why) = clash(app, &inner, &plugin) {
            return Err(why);
        }
        let installed = inner.entry(&m.id).map(|e| e.record.clone());
        // Loaded with no problem: its module file is there and is the one approved.
        let sound = inner.entry(&m.id).is_some_and(|e| e.problem.is_none());
        (installed, inner.unverified.contains(&m.id), sound)
    };
    let (installed, untrusted, sound) = installed;
    // What is installed as far as Mostik can vouch for it: a record that did not verify counts as
    // none (its name, version, permissions and publisher are whatever wrote it), and its data do
    // not go over.
    let trusted = installed.as_ref().filter(|_| !untrusted);
    // The module whose withdrawal its record keeps does not come back by installing it again.
    if let Some(old) = &installed
        && old.sha256 == plugin.sha256
        && let Some((_, why)) = &old.withdrawn
    {
        return Err(catalog::withdrawn_text(app, why));
    }
    // The very module that is installed: an "update" to it would only end its grants. A module file
    // missing or changed on disk is repaired by installing it again as before.
    if let Some(old) = trusted
        && sound
        && old.sha256 == plugin.sha256
    {
        return Err(t(
            app,
            format!(
                "«{}» {} уже установлен, и этот файл тот же: менять нечего.",
                m.name,
                shown_version(&m.version)
            ),
            format!(
                "“{}” {} is already installed, and this file is the same: nothing to change.",
                m.name,
                shown_version(&m.version)
            ),
        ));
    }
    // A signed plugin is replaced only by its publisher.
    if let Some(key) = trusted.and_then(|r| r.publisher.as_ref())
        && m.publisher.as_ref() != Some(key)
    {
        return Err(t(
            app,
            format!(
                "Плагин {} уже установлен от другого издателя: этот файл подписан не его ключом. Чтобы \
                 установить этот файл, сначала удалите установленный плагин вместе с его данными.",
                m.id
            ),
            format!(
                "Plugin {} is already installed from another publisher, and this file is not signed with its key. \
                 To install this file, first remove the installed plugin along with its data.",
                m.id
            ),
        ));
    }
    let mut parts = vec![];
    if untrusted {
        parts.push(Part::Warn(t(
            app,
            "⚠ Запись установленного плагина с этим ID изменена не Мостиком: его данные и настройки будут удалены."
                .into(),
            "⚠ The record of the installed plugin with this ID was changed outside Mostik: its data and settings \
             will be removed."
                .into(),
        )));
        parts.push(Part::Gap);
    }
    parts.push(Part::Line(origin_text(app, &source, &plugin.sha256)));
    parts.push(Part::Gap);
    let replaces = trusted.map(|old| (old, Replaces::of(old, sound, &m.version)));
    parts.extend(consent_parts(app, &plugin, signed.as_deref(), replaces));
    let (title, ok, keep) = match replaces {
        Some((_, Replaces::Update)) => (
            ("Обновить плагин?", "Update the plugin?"),
            ("Обновить", "Update"),
            ("Не обновлять", "Do not update"),
        ),
        Some((_, Replaces::Repair)) => (
            ("Починить плагин?", "Repair the plugin?"),
            ("Починить", "Repair"),
            ("Не чинить", "Do not repair"),
        ),
        None => (
            ("Установить плагин?", "Install the plugin?"),
            ("Установить", "Install"),
            ("Не устанавливать", "Do not install"),
        ),
    };
    let tr = |(ru, en): (&str, &str)| t(app, ru.into(), en.into());
    let asked = Ask {
        title: tr(title),
        about: consent_about(&plugin.manifest),
        parts,
        first: tr(keep),
        second: tr(ok),
    };
    if window::ask(app, asked).await != Choice::Second {
        audit(app, &m.id, "install", None, "cancelled");
        return Ok(snapshot(app));
    }
    // Data go over when the same publisher signed both, as an app's do on update (the window says so,
    // see `update_text`). Of an unsigned plugin that has data, a second window asks, the answer
    // that gives nothing first.
    let keep_data = match trusted {
        None => false,
        Some(old) if data_go(old, &m) => false,
        Some(old) if old.publisher.is_some() => true,
        // Data are its storage and its own chat: with neither there is nothing to ask about.
        Some(_)
            if !real_plugin_dir(&dir(app)?, &m.id)
                .is_ok_and(|d| !missing(&d.join(STORAGE)) || !missing(&d.join(chat::CHAT))) =>
        {
            false
        }
        Some(_) => {
            let title = t(app, "Оставить данные плагина?".into(), "Keep the plugin's data?".into());
            let message = t(
                app,
                format!(
                    "«{}» не подписан, поэтому Мостик не может проверить, что новый файл от того же автора. Если \
                     оставить данные, новый модуль получит всё, что накопил прежний.",
                    m.name
                ),
                format!(
                    "“{}” is not signed, so Mostik cannot verify that the new file is from the same author. If you \
                     keep the data, the new module gets everything the old one stored.",
                    m.name
                ),
            );
            let erase = t(app, "Удалить данные".into(), "Remove its data".into());
            let stay = t(app, "Оставить данные".into(), "Keep its data".into());
            match choose(app, title, message, erase, stay).await {
                Choice::First => false,
                Choice::Second => true,
                Choice::Cancel => {
                    audit(app, &m.id, "install", None, "cancelled");
                    return Ok(snapshot(app));
                }
            }
        }
    };
    let base = dir(app)?;
    let plugin_dir = plugin_dir(&base, &m.id);
    // Whose the data are is noted before there are any.
    let noted = note_first_owner(app).await?;
    // `files` before `inner`, as everywhere (a storage write holds `files` and checks `inner`).
    let files = lock(&state.plugins.files);
    let mut inner = lock(&state.plugins.inner);
    // What the window showed is still what is installed (operations go one at a time; this is
    // what a sign-out meanwhile would change), and the account the one noted.
    if inner.entry(&m.id).map(|e| &e.record) != installed.as_ref() || inner.account.is_some_and(|g| noted != Some(g)) {
        return Err(t(
            app,
            "Плагины изменились, пока было открыто окно: попробуйте ещё раз".into(),
            "Plugins changed while the window was open: try again".into(),
        ));
    }
    read_all_needs_account(app, &inner, &m.permissions)?;
    // Nor did the catalog withdraw it meanwhile; one from the catalog is in the catalog known now, which is
    // not out of date (a newer one may have dropped it without withdrawing it).
    if let Some(why) = catalog::withdrawn(app, &plugin.sha256, m.publisher.as_deref()) {
        return Err(catalog::withdrawn_text(app, &why));
    }
    if matches!(source, Source::Catalog(_)) && catalog::reviewed(app, &plugin.sha256) != Some(true) {
        return Err(t(
            app,
            "Каталог плагинов изменился, пока было открыто окно: попробуйте ещё раз".into(),
            "The plugin catalog changed while the window was open: try again".into(),
        ));
    }
    private_dir(&plugin_dir)?;
    // An update goes in steps that can each be undone: the old data are moved aside (not removed)
    // when they are not to stay, the old module is moved aside and the new one takes its place,
    // the registry names it, and only then do the old module and data go. If a step fails, the
    // plugin stays as it was, its data included. If the old data or module cannot be moved (a
    // file held open on Windows), nothing is installed, rather than the new module getting them
    // against the choice.
    let storage = plugin_dir.join(STORAGE);
    // A name of this attempt's own: a backup an attempt cut short left is never taken for it.
    // Named by the new module's hash: should the app stop before the update is done, the next
    // start finds the data set aside for a module the registry does not name and puts them back.
    let aside = plugin_dir.join(format!("{STORAGE}.{}.replaced", &plugin.sha256[..16]));
    // What attempts cut short left (see `restore_aside`) is gone by now; their temporary files go.
    // Should data set aside stay, the new module could get them back at the next start: then
    // nothing is installed without the data.
    if !remove_temporary(&plugin_dir, false) && !keep_data {
        return Err(t(
            app,
            "Прежние данные плагина не удалились, обновление не установлено".into(),
            "The plugin's old data could not be removed, so the update was not installed".into(),
        ));
    }
    // Nothing stays of one that is not installed: a directory left is not one of a plugin there was.
    let not_made = || {
        if installed.is_none() {
            let _ = std::fs::remove_dir(&plugin_dir);
        }
    };
    // Its own chat is of its data: set aside with the storage, back with it.
    let chat_file = plugin_dir.join(chat::CHAT);
    let chat_aside = plugin_dir.join(format!("{}.{}.replaced", chat::CHAT, &plugin.sha256[..16]));
    let (mut moved, mut chat_moved) = (false, false);
    if !keep_data {
        let set_aside = |from: &Path, to: &Path| match std::fs::rename(from, to) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(t(
                app,
                format!("Данные плагина не удалились, обновление не установлено: {e}"),
                format!("The plugin's data could not be removed, so the update was not installed: {e}"),
            )),
            Err(_) => Ok(false),
        };
        moved = set_aside(&storage, &aside)?;
        chat_moved = match set_aside(&chat_file, &chat_aside) {
            Ok(m) => m,
            Err(e) => {
                if moved {
                    let _ = std::fs::rename(&aside, &storage);
                }
                return Err(e);
            }
        };
    }
    // Only what this attempt moved goes back.
    let put_back = || {
        if moved {
            let _ = std::fs::rename(&aside, &storage);
        }
        if chat_moved {
            let _ = std::fs::rename(&chat_aside, &chat_file);
        }
    };
    let (module, old_module) = (plugin_dir.join(MODULE), plugin_dir.join(OLD_MODULE));
    let had_module = !missing(&module);
    // The old module back in its place, or none where there was none.
    let module_back = || {
        let _ = if had_module {
            std::fs::rename(&old_module, &module)
        } else {
            std::fs::remove_file(&module)
        };
    };
    let staged = plugin_dir.join("plugin.wasm.new.tmp");
    let swapped = write_atomic(&staged, &wasm).and_then(|()| {
        if had_module {
            std::fs::rename(&module, &old_module).map_err(|e| e.to_string())?;
        }
        std::fs::rename(&staged, &module).map_err(|e| {
            module_back();
            e.to_string()
        })
    });
    if let Err(e) = swapped {
        let _ = std::fs::remove_file(&staged);
        put_back();
        not_made();
        return Err(e);
    }
    let (granted, sections) = trusted.map(|r| access::kept(r, &m)).unwrap_or_default();
    let mut record = Record {
        id: m.id.clone(),
        sha256: plugin.sha256.clone(),
        permissions: vec![],
        enabled: true,
        name: String::new(),
        version: String::new(),
        description: String::new(),
        commands: vec![],
        message_actions: vec![],
        texts: BTreeMap::new(),
        // As its data do, and only from the same publisher: an unsigned file may be anyone's.
        granted,
        sections,
        prefix: trusted
            .filter(|r| access::same_publisher(r, &m))
            .and_then(|r| r.prefix.clone()),
        // The user's own switches stay with a new build.
        settings: trusted.map(|r| r.settings.clone()).unwrap_or_default(),
        choices: trusted.map(|r| r.choices.clone()).unwrap_or_default(),
        tools_off: trusted.map(|r| r.tools_off.clone()).unwrap_or_default(),
        tools_sha: None,
        agent_names: vec![],
        icon: None,
        publisher: m.publisher.clone(),
        install: inner.next_install(),
        // Chat IDs it kept in its data still mean the same chats when the data stay.
        chat_key: match &installed {
            Some(old) if keep_data && !old.chat_key.is_empty() => old.chat_key.clone(),
            _ => new_chat_key(),
        },
        withdrawn: None,
        chat_input: false,
        mac: String::new(),
    };
    approve(&mut record, &plugin);
    let records = records_with(&inner, &m.id, record.clone());
    // Its wake-ups are told to be of the version before while that is the plugin still: should Mostik stop after
    // the registry is written, or they not be removed, the new one does not get them.
    let saved = match &installed {
        Some(old) => chat::bind_wakes(&plugin_dir, old.install),
        None => Ok(()),
    };
    if let Err(e) = saved.and_then(|()| save_records(app, &mut inner, records, Some(&m.id))) {
        module_back();
        put_back();
        not_made();
        return Err(e);
    }
    let _ = std::fs::remove_file(&old_module);
    // The signature stays with a signed module (see `SIGNATURE`); an unsigned one has none.
    match (&m.publisher, &signature) {
        (Some(_), Some(sig)) => {
            let _ = write_atomic(&plugin_dir.join(SIGNATURE), sig.as_bytes());
        }
        _ => {
            let _ = std::fs::remove_file(plugin_dir.join(SIGNATURE));
        }
    }
    if moved {
        let _ = std::fs::remove_file(&aside);
    }
    // Its chat went aside with its data; its wake-ups end with the version before.
    if chat_moved {
        let _ = std::fs::remove_file(&chat_aside);
    }
    if !keep_data {
        inner.chats.remove(&m.id);
    }
    let _ = std::fs::remove_file(plugin_dir.join(chat::WAKES));
    inner.turned_on(&record);
    state.plugins.look.notify_one();
    inner.plugins.retain(|e| e.record.id != m.id);
    inner.end_access(&m.id);
    inner.unverified.remove(&m.id);
    // The language may be another since the window opened.
    plugin.speak(lang(app));
    inner.plugins.push(Entry {
        record,
        plugin: Some(plugin),
        problem: None,
        icon: icon::Drawn::default(),
    });
    drop(inner);
    drop(files);
    audit(app, &m.id, "install", None, "ok");
    restore_later(app);
    Ok(changed(app))
}

/// The text of the signature file next to module `path` (`<file>.minisig`), when there is one; a
/// file there that does not read (too large, not text, not a file) is an error, not no signature.
fn read_signature(path: &Path) -> Result<Option<String>, String> {
    let mut name = path.as_os_str().to_owned();
    name.push(".minisig");
    let sig = PathBuf::from(name);
    if missing(&sig) {
        return Ok(None);
    }
    let bytes = read_file(&sig, MAX_SIGNATURE_BYTES as usize, true).map_err(|e| format!("{}: {e}", file_name(&sig)))?;
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|_| format!("{}: not a text", file_name(&sig)))
}

/// The name of the file at `path` as the page may show it: whoever named the file chose it
/// (bidi controls, line breaks), so cleaned and cut short.
fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| mostik_plugin_api::cleaned(&n.to_string_lossy(), false, 120))
        .unwrap_or_default()
}

/// Whether the data of `old`, which read all chats, go with an update to `new`, which does not: what the old
/// one kept of chats it was never given is not for a version that may send what it reads elsewhere, now or
/// after one more update.
fn data_go(old: &Record, new: &Manifest) -> bool {
    may_read_all(&old.permissions) && !may_read_all(&new.permissions)
}

/// What installing a module over an installed plugin is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Replaces {
    /// Another version, or the same of a plugin that works.
    Update,
    /// The same version of a plugin with a problem (its module is gone or changed, or does not load).
    Repair,
}

impl Replaces {
    /// Of version `new` over `old`, which is `sound` when it has no problem.
    fn of(old: &Record, sound: bool, new: &str) -> Self {
        match !sound && shown_version(&old.version) == shown_version(new) {
            true => Self::Repair,
            false => Self::Update,
        }
    }
}

/// [`update_parts`] as text.
#[cfg(test)]
fn update_text(
    lang: Lang,
    (m, sha256, tools): (&Manifest, &str, Option<String>),
    signed: Option<&str>,
    old: &Record,
    how: Replaces,
) -> String {
    window::plain(&update_parts(lang, (m, sha256, tools), signed, old, how))
}

/// A line of a consent window: a warning stands out, an ID or a hash is small print.
fn consent_line(line: String) -> Part {
    if line.starts_with('⚠') {
        Part::Warn(line)
    } else if line.starts_with("ID: ") || line.starts_with("SHA-256: ") {
        Part::Small(line)
    } else {
        Part::Line(line)
    }
}

/// What the consent window for replacing `old` with `plugin` shows, as a request for more permissions:
/// what changes (the version, the permissions added, open, and the warnings they bring), then in a line
/// each the permissions that stay and those no longer asked for, what goes over (access, data), and who
/// made the file.
fn update_parts(
    lang: Lang,
    (m, sha256, tools): (&Manifest, &str, Option<String>),
    signed: Option<&str>,
    old: &Record,
    how: Replaces,
) -> Vec<Part> {
    let mut groups: Vec<Vec<Part>> = vec![];
    let mut head = vec![];
    // A repair changes no version: the one installed is at the top of the window.
    if how == Replaces::Update {
        head.push(tl(
            lang,
            format!(
                "«{}»: {} вместо {}.",
                old.name_in(lang),
                shown_version(&m.version),
                shown_version(&old.version)
            ),
            format!(
                "“{}”: {} replaces {}.",
                old.name_in(lang),
                shown_version(&m.version),
                shown_version(&old.version)
            ),
        ));
    }
    let (ru, ru_first, en) = match how {
        Replaces::Update => ("обновление", "Обновление", "update"),
        Replaces::Repair => ("починка", "Починка", "repair"),
    };
    match compare_versions(&m.version, &old.version) {
        Some(std::cmp::Ordering::Less) => head.push(tl(
            lang,
            "⚠ Это более старая версия, чем установлена.".into(),
            "⚠ This version is older than the installed one.".into(),
        )),
        None if m.version != old.version => head.push(tl(
            lang,
            "⚠ Версии нельзя сравнить: возможно, эта старее.".into(),
            "⚠ The versions cannot be compared: this one may be older.".into(),
        )),
        _ => {}
    }
    if !old.enabled {
        head.push(tl(
            lang,
            format!("⚠ Плагин сейчас выключен, {ru} его включит."),
            format!("⚠ The plugin is off now, and the {en} turns it on."),
        ));
    }
    groups.push(head.into_iter().map(consent_line).collect());
    // The warnings of the permissions it had were agreed to already: only those that come with the new ones.
    let had = consent_warnings(
        lang,
        &Manifest {
            permissions: old.permissions.clone(),
            ..m.clone()
        },
    );
    let warnings: Vec<String> = consent_warnings(lang, m)
        .into_iter()
        .filter(|w| !had.contains(w))
        .collect();
    let all = may_read_all(&m.permissions);
    // Its chat getting a field the user writes in is new too.
    let new: Vec<&Permission> = m
        .permissions
        .iter()
        .filter(|p| !old.permissions.contains(p) || (**p == Permission::Chat && m.chat_input && !old.chat_input))
        .collect();
    let added: Vec<String> = new
        .iter()
        .map(|p| format!("• {}", permission_text(lang, **p, m)))
        .collect();
    // It read chats before: whether it reads all of them is what changes.
    let read = old.permissions.contains(&Permission::ReadChats) && m.permissions.contains(&Permission::ReadChats);
    let of_all = match (may_read_all(&old.permissions), all) {
        // Off now (after a sign-out, say): the update turns it on, and it reads all chats again.
        (true, true) if !old.enabled => Some(tl(
            lang,
            format!("⚠ {ru_first} включит плагин, и он будет читать все ваши чаты, и те, куда вас добавят позже."),
            format!("⚠ The {en} turns it on, and it reads all your chats, those you are added to later too."),
        )),
        (false, true) if read => Some(tl(
            lang,
            "⚠ Новая версия будет читать все ваши чаты, и те, куда вас добавят позже.".into(),
            "⚠ The new version reads all your chats, those you are added to later too.".into(),
        )),
        (true, false) => Some(tl(
            lang,
            "⚠ Чтение всех чатов закончится: новая версия может передавать прочитанное наружу, чаты ей дадите вы."
                .into(),
            "⚠ Reading all chats ends: the new version may send what it reads elsewhere, and you give it chats.".into(),
        )),
        _ => None,
    };
    let warnings: Vec<String> = of_all.into_iter().chain(warnings).collect();
    let warnings = warnings.into_iter().map(Part::Warn);
    if !added.is_empty() {
        let mut group = vec![Part::Fold {
            title: tl(lang, "Новые права".into(), "New permissions".into()),
            summary: new
                .iter()
                .map(|p| permission_name(lang, **p))
                .collect::<Vec<_>>()
                .join(", "),
            lines: added,
            open: true,
        }];
        group.extend(warnings);
        groups.push(group);
    } else {
        groups.push(warnings.collect());
    }
    let names = |of: &mut dyn Iterator<Item = &Permission>| {
        of.map(|p| permission_name(lang, *p)).collect::<Vec<_>>().join(", ")
    };
    let same = names(&mut m.permissions.iter().filter(|p| old.permissions.contains(p)));
    let gone = names(&mut old.permissions.iter().filter(|p| !m.permissions.contains(p)));
    let mut rights = vec![];
    if !same.is_empty() {
        rights.push(tl(
            lang,
            format!("Без изменений: {same}."),
            format!("Unchanged: {same}."),
        ));
    }
    if !gone.is_empty() {
        rights.push(tl(
            lang,
            format!("Больше не нужны: {gone}."),
            format!("No longer needed: {gone}."),
        ));
    }
    groups.push(rights.into_iter().map(consent_line).collect());
    let mut over = vec![];
    if tools.is_some() && old.tools_sha != tools {
        over.push(tl(
            lang,
            "⚠ Инструменты или сценарии для ИИ-агентов изменились.".into(),
            "⚠ The AI agent tools or prompts have changed.".into(),
        ));
    }
    let (had, _) = old.lasting();
    let (granted, sections) = access::kept(old, m);
    let (kept, writes) = Record {
        granted,
        sections,
        ..old.clone()
    }
    .lasting();
    if kept > 0 {
        over.push(tl(
            lang,
            format!(
                "⚠ Сохранится бессрочный доступ к чатам и разделам: {kept}{}.",
                if writes {
                    ", в том числе право писать"
                } else {
                    ""
                }
            ),
            format!(
                "⚠ It keeps the permanent access to chats and sections: {kept}{}.",
                if writes { ", including the right to write" } else { "" }
            ),
        ));
    } else if had > 0 {
        over.push(tl(
            lang,
            "Бессрочный доступ к чатам закончится: дайте его новой версии заново.".into(),
            "The permanent access to chats ends: give it to the new version again.".into(),
        ));
    }
    over.push(if data_go(old, m) {
        tl(
            lang,
            "Данные плагина будут удалены: в них может быть прочитанное из всех чатов.".into(),
            "The plugin's data are removed: they may hold what it read of all chats.".into(),
        )
    } else if old.publisher.is_some() {
        tl(
            lang,
            "Данные плагина сохранятся: файл подписан тем же издателем.".into(),
            "The plugin's data are kept: the file is signed by the same publisher.".into(),
        )
    } else {
        tl(
            lang,
            "⚠ Установленный плагин не подписан, поэтому Мостик не может проверить, что новый файл от того же \
             автора. Если оставить данные, новый модуль получит всё, что накопил прежний."
                .into(),
            "⚠ The installed plugin is not signed, so Mostik cannot verify that the new file is from the same \
             author. If you keep the data, the new module gets everything the old one stored."
                .into(),
        )
    });
    groups.push(over.into_iter().map(consent_line).collect());
    let mut file = vec![];
    if old.publisher.is_none() {
        file.push(match signed {
            Some(key) => tl(
                lang,
                format!("Подписан ключом издателя с отпечатком {key}."),
                format!("Signed with the publisher's key, fingerprint {key}."),
            ),
            None => tl(
                lang,
                "Не подписан: Мостик не может проверить, кто его выпустил.".into(),
                "Not signed: Mostik cannot verify who made it.".into(),
            ),
        });
    }
    file.push(format!("ID: {}", m.id));
    file.push(format!("SHA-256: {}…", &sha256[..32.min(sha256.len())]));
    groups.push(file.into_iter().map(consent_line).collect());
    let mut parts = vec![];
    for group in groups.into_iter().filter(|g| !g.is_empty()) {
        if !parts.is_empty() {
            parts.push(Part::Gap);
        }
        parts.extend(group);
    }
    parts
}

/// How version `a` compares with `b` when both read as versions: an optional `v`, dotted numbers
/// (all of them, `1.10` after `1.9`), then an optional pre-release after `-`, which comes before
/// its release (`2.0-rc1` before `2.0`); build data after `+` does not count.
fn compare_versions(a: &str, b: &str) -> Option<std::cmp::Ordering> {
    fn parse(v: &str) -> Option<(Vec<u64>, Option<&str>)> {
        let v = v.strip_prefix(['v', 'V']).unwrap_or(v);
        let v = v.split('+').next().unwrap_or(v);
        let (core, pre) = match v.split_once('-') {
            Some((core, pre)) => (core, Some(pre)),
            None => (v, None),
        };
        let numbers: Option<Vec<u64>> = core.split('.').map(|p| p.parse().ok()).collect();
        Some((numbers?, pre))
    }
    let ((mut na, pa), (mut nb, pb)) = (parse(a)?, parse(b)?);
    let len = na.len().max(nb.len());
    na.resize(len, 0);
    nb.resize(len, 0);
    Some(na.cmp(&nb).then_with(|| match (pa, pb) {
        (None, None) => std::cmp::Ordering::Equal,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (Some(_), None) => std::cmp::Ordering::Less,
        (Some(x), Some(y)) => prerelease_order(x, y),
    }))
}

/// How pre-release `x` compares with `y`, as SemVer has it: dotted parts one by one, numbers by
/// value (`rc.2` before `rc.10`) and before words; a trailing number of a word too (`rc2` before
/// `rc10`).
fn prerelease_order(x: &str, y: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    fn split(part: &str) -> (&str, Option<u64>) {
        let digits = part.len() - part.trim_end_matches(|c: char| c.is_ascii_digit()).len();
        let (word, number) = part.split_at(part.len() - digits);
        (word, number.parse().ok())
    }
    let (mut a, mut b) = (x.split('.'), y.split('.'));
    loop {
        match (a.next(), b.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(p), Some(q)) => {
                let order = match (split(p), split(q)) {
                    (("", Some(m)), ("", Some(n))) => m.cmp(&n),
                    (("", Some(_)), _) => Ordering::Less,
                    (_, ("", Some(_))) => Ordering::Greater,
                    ((w, m), (v, n)) => w.cmp(v).then(m.cmp(&n)),
                };
                if order != Ordering::Equal {
                    return order;
                }
            }
        }
    }
}

/// The operation that changes plugins now: one at a time, so its window shows what it will do.
fn one_at_a_time<'a>(app: &AppHandle, state: &'a AppState) -> Result<tokio::sync::MutexGuard<'a, ()>, String> {
    state.plugins.lifecycle.try_lock().map_err(|_| {
        t(
            app,
            "Сначала закройте другое окно плагинов".into(),
            "Close the other plugin window first".into(),
        )
    })
}

/// [`one_at_a_time`] for a switch: it waits for the one before to be saved, not for a window of the
/// system, which may stay open for long.
async fn soon<'a>(app: &AppHandle, state: &'a AppState) -> Result<tokio::sync::MutexGuard<'a, ()>, String> {
    match tokio::time::timeout(Duration::from_secs(3), state.plugins.lifecycle.lock()).await {
        Ok(one) => Ok(one),
        Err(_) => one_at_a_time(app, state),
    }
}

impl Inner {
    /// A registry that did not read refuses changes: they would write over what it had.
    fn problem_refuses(&self, app: &AppHandle) -> Result<(), String> {
        if self.changed_outside {
            return Err(t(
                app,
                "Список плагинов изменён не Мостиком: сначала примите его в «Настройки» > «Плагины»".into(),
                "The list of plugins was changed outside Mostik: first accept it in Preferences > Plugins".into(),
            ));
        }
        match &self.problem {
            Some(problem) => Err(t(
                app,
                format!("Список плагинов не прочитан, менять его нельзя: {problem}"),
                format!("The plugin list cannot be read, so it cannot be changed: {problem}"),
            )),
            None => Ok(()),
        }
    }
}

/// Turns a plugin off, or on after the user approves its permissions again: the module must still
/// be the approved one, and turning on gives a new approval.
#[tauri::command]
pub async fn set_plugin_enabled(
    app: AppHandle,
    args: Args<cmd::SetPluginEnabled>,
) -> Result<Out<cmd::SetPluginEnabled>, String> {
    let PluginToggleArgs { id, enabled } = args;
    ensure_loaded(&app).await;
    let state = app.state::<AppState>();
    if !enabled {
        // Turning off waits for no window: it only takes away. An install or turning on whose
        // window is open finds the record changed and writes nothing.
        state.plugins.kept.clear();
        let mut inner = lock(&state.plugins.inner);
        inner.end_access(&id);
        let Some(e) = inner.plugins.iter_mut().find(|e| e.record.id == id) else {
            drop(inner);
            return Ok(snapshot(&app));
        };
        let was_on = e.record.enabled;
        e.record.enabled = false;
        e.plugin = None;
        // A new number even when it was off: a window to turn it on that is open now approves
        // the old one and finds it gone.
        let install = inner.next_install();
        if let Some(e) = inner.plugins.iter_mut().find(|e| e.record.id == id) {
            e.record.install = install;
        }
        let kept = if inner.problem.is_none() {
            save_registry(&app, &mut inner).or_else(|e| note_off(&app, &[(&id, install)]).map_err(|_| e))
        } else {
            Ok(())
        };
        drop(inner);
        // Its wake-ups end with it; turned on again, it starts anew.
        if let Ok(base) = dir(&app) {
            let _files = lock(&state.plugins.files);
            chat::forget_wakes(&base, &id);
        }
        if was_on {
            audit(&app, &id, "disable", None, "ok");
        }
        let state = changed(&app);
        return kept.map(|()| state).map_err(|e| off_unsaved(&app, &e));
    }
    refuse_in_safe_mode(&app)?;
    // Before the window: one that reads all chats waits for the account (checked again at the end).
    account_known(&app, state.session.current()).await;
    let _one = one_at_a_time(&app, &state)?;
    let (loaded, problem, before) = {
        let inner = lock(&state.plugins.inner);
        inner.problem_refuses(&app)?;
        let e = inner.entry(&id).ok_or("no such plugin")?;
        read_all_needs_account(&app, &inner, &e.record.permissions)?;
        (e.plugin.clone(), e.problem.clone(), e.record.clone())
    };
    // A record that did not verify is approved again here, from its module; any other problem
    // stands.
    let unverified = lock(&state.plugins.inner).unverified.contains(&id);
    // On already, and running: no window, no new approval (it would end the plugin's grants).
    if before.enabled && loaded.is_some() && problem.is_none() && !unverified {
        return Ok(snapshot(&app));
    }
    if let Some(problem) = problem.filter(|_| !unverified) {
        return Err(problem);
    }
    if let Some((_, why)) = &before.withdrawn {
        return Err(catalog::withdrawn_text(&app, why));
    }
    // A plugin that is off is not loaded: its module is checked against the approved hash and
    // loaded now, for the window.
    let mut plugin = match loaded {
        Some(plugin) => plugin,
        None => {
            let (runtime, dir) = (state.plugins.runtime.clone(), dir(&app)?);
            let record = Record {
                enabled: true,
                ..before.clone()
            };
            let lang = lang(&app);
            let entry = tauri::async_runtime::spawn_blocking(move || load_entry(&runtime, &dir, record, lang))
                .await
                .map_err(|e| e.to_string())?;
            match (entry.plugin, entry.problem) {
                (Some(plugin), None) => plugin,
                (_, problem) => {
                    return Err(problem.unwrap_or_else(|| {
                        t(
                            &app,
                            "Плагин не загружается".into(),
                            "The plugin cannot be loaded".into(),
                        )
                    }));
                }
            }
        }
    };
    plugin.speak(lang(&app));
    // Nor what the catalog withdrew, a record that did not verify included.
    if let Some(why) = catalog::withdrawn(&app, &plugin.sha256, plugin.manifest.publisher.as_deref()) {
        return Err(catalog::withdrawn_text(&app, &why));
    }
    // A record that did not verify names a publisher only as far as the publisher's signature,
    // kept beside the module, signs the module it names: else anyone who wrote the record could
    // keep a publisher's key on a module of their own.
    if unverified && let Some(key) = &plugin.manifest.publisher {
        let dir = real_plugin_dir(&dir(&app)?, &id)?;
        let signed = read_bounded(&dir.join(MODULE), limits::MAX_MODULE_BYTES).and_then(|wasm| {
            let sig = read_bounded(&dir.join(SIGNATURE), MAX_SIGNATURE_BYTES as usize)?;
            let sig = String::from_utf8(sig).map_err(|e| e.to_string())?;
            if sha256_hex(&wasm) != plugin.sha256 {
                return Err("the module changed".into());
            }
            mostik_plugin_host::verify_publisher(&wasm, key, &sig)
        });
        if let Err(e) = signed {
            return Err(t(
                &app,
                format!("Подпись издателя недействительна ({e}): установите плагин заново из подписанного файла"),
                format!("The publisher signature is not valid ({e}): reinstall the plugin from its signed file"),
            ));
        }
    }
    let why = clash(&app, &lock(&state.plugins.inner), &plugin);
    if let Some(why) = why {
        return Err(why);
    }
    let signed = before.publisher.as_deref().and_then(mostik_plugin_host::publisher_id);
    // A record that did not verify and names no publisher: Mostik cannot tell this is the module
    // the user installed, so it gets nothing of the plugin's (data, chat IDs, switches).
    // (Signed or not: whoever wrote the record may have signed the module with a key of their own.)
    let fresh = unverified;
    let title = t(&app, "Включить плагин?".into(), "Turn the plugin on?".into());
    let ok = t(&app, "Включить".into(), "Turn on".into());
    let keep = t(&app, "Не включать".into(), "Do not turn on".into());
    let mut parts = consent_parts(&app, &plugin, signed.as_deref(), None);
    let (granted, writes) = before.lasting();
    if !fresh && granted > 0 {
        // Beside what it will be able to do.
        parts.insert(
            1,
            Part::Warn(t(
                &app,
                format!(
                    "⚠ Вернётся бессрочный доступ к чатам и разделам: {granted}{}.",
                    if writes {
                        ", в том числе право писать"
                    } else {
                        ""
                    }
                ),
                format!(
                    "⚠ Its permanent access to chats and sections returns: {granted}{}.",
                    if writes { ", including the right to write" } else { "" }
                ),
            )),
        );
    }
    if fresh {
        parts.splice(
            0..0,
            [
                Part::Warn(t(
                    &app,
                    "⚠ Запись этого плагина изменена не Мостиком, поэтому нельзя подтвердить, что это тот модуль, \
                     который вы устанавливали. Если включить, его данные и настройки будут удалены."
                        .into(),
                    "⚠ The record of this plugin was changed outside Mostik, so Mostik cannot confirm this is the \
                     module you installed. If you turn it on, its data and settings will be removed."
                        .into(),
                )),
                Part::Gap,
            ],
        );
    }
    let asked = Ask {
        title,
        about: consent_about(&plugin.manifest),
        parts,
        first: keep,
        second: ok,
    };
    if window::ask(&app, asked).await != Choice::Second {
        audit(&app, &id, "enable", None, "cancelled");
        return Ok(snapshot(&app));
    }
    // `files` before `inner`, as everywhere: the data of a fresh plugin go under it.
    let files = lock(&state.plugins.files);
    let mut inner = lock(&state.plugins.inner);
    let install = inner.next_install();
    let clashes = clash(&app, &inner, &plugin).is_some();
    // Nor did the catalog withdraw it meanwhile: withdrawing one that is off leaves its record as it is.
    if let Some(why) = catalog::withdrawn(&app, &plugin.sha256, plugin.manifest.publisher.as_deref()) {
        return Err(catalog::withdrawn_text(&app, &why));
    }
    let Some(e) = inner.plugins.iter_mut().find(|e| e.record.id == id) else {
        // Removed meanwhile (`snapshot` takes the lock itself).
        drop(inner);
        return Ok(snapshot(&app));
    };
    // The window approved this module: if the record changed meanwhile, nothing is turned on.
    if e.record != before || e.record.sha256 != plugin.sha256 || clashes {
        return Err(t(
            &app,
            "Плагины изменились, пока было открыто окно: попробуйте ещё раз".into(),
            "Plugins changed while the window was open: try again".into(),
        ));
    }
    let mut record = e.record.clone();
    read_all_needs_account(&app, &inner, &plugin.manifest.permissions)?;
    approve(&mut record, &plugin);
    record.enabled = true;
    record.install = install;
    if fresh {
        record.end_lasting();
        record.prefix = None;
        record.settings.clear();
        record.choices.clear();
        record.tools_off.clear();
        record.chat_key = new_chat_key();
        let plugin_dir = real_plugin_dir(&dir(&app)?, &id)?;
        // Data an update set aside go too: they would come back at the next start. Its chat is of its
        // data.
        let storage = plugin_dir.join(STORAGE);
        inner.chats.remove(&id);
        if !remove_temporary(&plugin_dir, false)
            | !removed(&storage)
            | !removed(&plugin_dir.join(chat::CHAT))
            | !removed(&plugin_dir.join(chat::WAKES))
        {
            return Err(t(
                &app,
                "Данные плагина не удалились, плагин не включён".into(),
                "The plugin's data could not be removed, so it was not turned on".into(),
            ));
        }
    }
    chat::bind_wakes(&real_plugin_dir(&dir(&app)?, &id)?, before.install)?;
    let records = records_with(&inner, &id, record.clone());
    save_records(&app, &mut inner, records, Some(&id))?;
    inner.unverified.remove(&id);
    inner.turned_on(&record);
    state.plugins.look.notify_one();
    if let Some(e) = inner.plugins.iter_mut().find(|e| e.record.id == id) {
        e.record = record;
        e.plugin = Some(plugin);
        e.speak(lang(&app));
        e.problem = None;
    }
    drop(inner);
    // The log takes `files` itself.
    drop(files);
    audit(&app, &id, "enable", None, "ok");
    restore_later(&app);
    Ok(changed(&app))
}

/// Turns a switch of a plugin's section of Preferences on or off. No window of the system: a switch
/// grants nothing, it only changes what the plugin itself does.
#[tauri::command]
pub async fn set_plugin_setting(
    app: AppHandle,
    args: Args<cmd::SetPluginSetting>,
) -> Result<Out<cmd::SetPluginSetting>, String> {
    let PluginSettingArgs { id, setting, on } = args;
    ensure_loaded(&app).await;
    let state = app.state::<AppState>();
    // Turning off takes away, so it waits for no window of the system.
    let _one = match on {
        true => Some(soon(&app, &state).await?),
        false => None,
    };
    let mut inner = lock(&state.plugins.inner);
    inner.problem_refuses(&app)?;
    let declared = inner
        .entry(&id)
        .and_then(approved_manifest)
        .is_some_and(|m| m.settings.iter().any(|s| s.id == setting));
    if !declared {
        return Err("the plugin has no such setting".into());
    }
    // A person does not flip a switch that often: whatever does, does not fill the log. Counted
    // only for a plugin that has the switch, so no ID the page makes up takes memory.
    if !within_rate(inner.switches.entry(id.clone()).or_default(), SWITCHES_PER_MINUTE) {
        return Err(t(
            &app,
            "Переключатель плагина меняется слишком часто".into(),
            "The plugin's switch changes too often".into(),
        ));
    }
    let Some(mut record) = inner.entry(&id).map(|e| e.record.clone()) else {
        return Err("no such plugin".into());
    };
    let before = record.settings.insert(setting.clone(), on);
    let set = |inner: &mut Inner, record: Record| {
        if let Some(e) = inner.plugins.iter_mut().find(|e| e.record.id == id) {
            e.record = record;
        }
    };
    if !on {
        // The tools that depend on it go with it.
        let tools: Vec<String> = inner
            .entry(&id)
            .and_then(approved_manifest)
            .into_iter()
            .flat_map(|m| &m.tools)
            .filter(|t| t.when.as_ref() == Some(&setting))
            .map(|t| t.name.clone())
            .collect();
        inner.tools_turned_off(&id, tools);
        // Taking away takes effect now, whatever the disk says.
        set(&mut inner, record.clone());
    }
    let records = records_with(&inner, &id, record.clone());
    let saved = save_records(&app, &mut inner, records, None);
    // One that runs at times it picks picks again, at once: what it does may have changed.
    let starts =
        saved.is_ok() && before != Some(on) && record.enabled && record.permissions.contains(&Permission::Wake);
    if starts {
        inner.ask_start(&id);
    }
    if saved.is_ok() {
        set(&mut inner, record);
    }
    drop(inner);
    if starts {
        state.plugins.look.notify_one();
    }
    if before != Some(on) {
        audit(&app, &id, "setting", None, if saved.is_ok() { "ok" } else { "failed" });
    }
    let state = changed(&app);
    match saved {
        Ok(()) => Ok(state),
        Err(e) if !on => Err(switch_unsaved(&app, &e)),
        Err(e) => Err(e),
    }
}

/// Picks value `choice` of a plugin's setting that is a choice. It gives the plugin nothing it did not have
/// (no command, item or tool depends on a choice), so it waits for no window of the system.
#[tauri::command]
pub async fn set_plugin_choice(
    app: AppHandle,
    args: Args<cmd::SetPluginChoice>,
) -> Result<Out<cmd::SetPluginChoice>, String> {
    let PluginChoiceArgs { id, setting, choice } = args;
    ensure_loaded(&app).await;
    let state = app.state::<AppState>();
    let mut inner = lock(&state.plugins.inner);
    inner.problem_refuses(&app)?;
    let declared = inner
        .entry(&id)
        .and_then(approved_manifest)
        .and_then(|m| m.choices.iter().find(|c| c.id == setting))
        .is_some_and(|c| c.values.iter().any(|v| v.id == choice));
    if !declared {
        return Err("the plugin has no such setting".into());
    }
    // Counted with its switches: whatever changes them that often does not fill the log.
    if !within_rate(inner.switches.entry(id.clone()).or_default(), SWITCHES_PER_MINUTE) {
        return Err(t(
            &app,
            "Настройка плагина меняется слишком часто".into(),
            "The plugin's setting changes too often".into(),
        ));
    }
    let Some(mut record) = inner.entry(&id).map(|e| e.record.clone()) else {
        return Err("no such plugin".into());
    };
    let before = record.choices.insert(setting, choice.clone());
    let records = records_with(&inner, &id, record.clone());
    let saved = save_records(&app, &mut inner, records, None);
    if saved.is_ok() {
        // One that runs at times it picks picks again: what it does may have changed.
        if before.as_ref() != Some(&choice) && record.enabled && record.permissions.contains(&Permission::Wake) {
            inner.ask_start(&id);
            state.plugins.look.notify_one();
        }
        if let Some(e) = inner.plugins.iter_mut().find(|e| e.record.id == id) {
            e.record = record;
        }
    }
    drop(inner);
    if before.as_ref() != Some(&choice) {
        audit(&app, &id, "setting", None, if saved.is_ok() { "ok" } else { "failed" });
    }
    let state = changed(&app);
    saved.map(|()| state)
}

/// Turns tools and prompts a plugin has for AI agents on or off. No window of the system: turning
/// off takes away, turning on gives back what the user approved with the plugin.
#[tauri::command]
pub async fn set_plugin_tools(
    app: AppHandle,
    args: Args<cmd::SetPluginTools>,
) -> Result<Out<cmd::SetPluginTools>, String> {
    let PluginToolsArgs { id, keys, on } = args;
    ensure_loaded(&app).await;
    let state = app.state::<AppState>();
    // Turning off takes away, so it waits for no window of the system.
    let _one = match on {
        true => Some(soon(&app, &state).await?),
        false => None,
    };
    let mut inner = lock(&state.plugins.inner);
    inner.problem_refuses(&app)?;
    let known: BTreeSet<String> = inner
        .entry(&id)
        .map(|e| all_tools(e).into_iter().map(|t| t.key).collect())
        .unwrap_or_default();
    if keys.is_empty() || keys.len() > known.len() || !keys.iter().all(|k| known.contains(k)) {
        return Err("the plugin has no such tool".into());
    }
    if !within_rate(inner.switches.entry(id.clone()).or_default(), SWITCHES_PER_MINUTE) {
        return Err(t(
            &app,
            "Переключатель плагина меняется слишком часто".into(),
            "The plugin's switch changes too often".into(),
        ));
    }
    let Some(mut record) = inner.entry(&id).map(|e| e.record.clone()) else {
        return Err("no such plugin".into());
    };
    let before = record.tools_off.clone();
    for key in keys {
        if on {
            record.tools_off.remove(&key);
        } else {
            record.tools_off.insert(key);
        }
    }
    // Turned off once more, it is written once more: the time before may not have been.
    if on && record.tools_off == before {
        drop(inner);
        return Ok(snapshot(&app));
    }
    // Taking away takes effect now, whatever the disk says.
    let off = !on;
    let set = |inner: &mut Inner, record: Record| {
        if let Some(e) = inner.plugins.iter_mut().find(|e| e.record.id == id) {
            e.record = record;
        }
    };
    if off {
        inner.tools_turned_off(&id, record.tools_off.difference(&before).cloned());
        set(&mut inner, record.clone());
    }
    let records = records_with(&inner, &id, record.clone());
    let saved = save_records(&app, &mut inner, records, None);
    if saved.is_ok() {
        set(&mut inner, record);
    }
    drop(inner);
    audit(&app, &id, "tools", None, if saved.is_ok() { "ok" } else { "failed" });
    let state = changed(&app);
    match saved {
        Ok(()) => Ok(state),
        Err(e) if off => Err(switch_unsaved(&app, &e)),
        Err(e) => Err(e),
    }
}

/// How many requests to Telemost all plugins together may make.
#[tauri::command]
pub async fn set_requests_limit(
    app: AppHandle,
    args: Args<cmd::SetRequestsLimit>,
) -> Result<Out<cmd::SetRequestsLimit>, String> {
    let RequestsLimitArgs { limit } = args;
    ensure_loaded(&app).await;
    let dir = dir(&app)?;
    if !plugins_still_held(&dir) {
        return Err("another Mostik may be using this data directory".into());
    }
    let state = app.state::<AppState>();
    if !within_rate(
        lock(&state.plugins.inner).switches.entry("*".into()).or_default(),
        SWITCHES_PER_MINUTE,
    ) {
        return Err(t(
            &app,
            "Лимит меняется слишком часто".into(),
            "The limit changes too often".into(),
        ));
    }
    if state.plugins.gate.info(&dir).limit != limit {
        state.plugins.gate.set_limit(&dir, limit);
        audit(&app, "*", "limit", None, "ok");
    }
    Ok(changed(&app))
}

/// Lets AI agents ask for access to a plugin again before the pause after a refusal is over.
#[tauri::command]
pub async fn allow_agents(app: AppHandle, args: Args<cmd::AllowAgents>) -> Result<Out<cmd::AllowAgents>, String> {
    let PluginIdArgs { id } = args;
    ensure_loaded(&app).await;
    let state = app.state::<AppState>();
    state.plugins.agents.may_ask(&id);
    state.plugins.asks.may_ask(&id);
    Ok(changed(&app))
}

/// Removes a plugin with its storage, once the user agrees.
#[tauri::command]
pub async fn remove_plugin(app: AppHandle, args: Args<cmd::RemovePlugin>) -> Result<Out<cmd::RemovePlugin>, String> {
    let PluginIdArgs { id } = args;
    ensure_loaded(&app).await;
    let state = app.state::<AppState>();
    let _one = one_at_a_time(&app, &state)?;
    let before = {
        let inner = lock(&state.plugins.inner);
        inner.problem_refuses(&app)?;
        inner.entry(&id).map(|e| e.record.clone())
    };
    let Some(before) = before else {
        return Ok(snapshot(&app));
    };
    let title = t(&app, "Удалить плагин?".into(), "Remove the plugin?".into());
    // A record that did not verify is named by its ID only: its name is whatever wrote it.
    let name = if lock(&state.plugins.inner).unverified.contains(&id) {
        id.clone()
    } else {
        before.name_in(lang(&app)).to_owned()
    };
    let message = t(
        &app,
        format!("«{name}» ({id}) и его данные будут удалены."),
        format!("“{name}” ({id}) and its data will be removed."),
    );
    let ok = t(&app, "Удалить".into(), "Remove".into());
    let keep = t(&app, "Не удалять".into(), "Do not remove".into());
    if !confirm(&app, title, message, keep, ok).await {
        return Ok(snapshot(&app));
    }
    {
        let mut inner = lock(&state.plugins.inner);
        let records: Vec<Record> = inner
            .plugins
            .iter()
            .filter(|e| e.record.id != id)
            .map(|e| e.record.clone())
            .collect();
        save_records(&app, &mut inner, records, None)?;
        inner.plugins.retain(|e| e.record.id != id);
        inner.unverified.remove(&id);
        inner.end_access(&id);
        inner.runs.remove(&id);
        inner.drawings.remove(&id);
        inner.links.remove(&id);
        inner.switches.remove(&id);
        inner.tools.remove(&id);
        // Nothing of it stays for a plugin installed next by the same ID.
        inner.chats.remove(&id);
        inner.starts.remove(&id);
        inner.hellos.remove(&id);
        inner.tools_denied.remove(&id);
        inner.tool_epochs.retain(|(plugin, _), _| *plugin != id);
    }
    state.plugins.kept.clear();
    lock(&state.plugins.runs).remove(&id);
    lock(&state.plugins.agent_turns).remove(&id);
    // The directory is the hash of the installed ID; a plugin of the first builds may still be in
    // one named by its ID, which goes too.
    let base = dir(&app)?;
    let left = {
        let _files = lock(&state.plugins.files);
        let gone = |path: PathBuf| match std::fs::remove_dir_all(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Some(format!("{}: {e}", path.display())),
            _ => None,
        };
        gone(plugin_dir(&base, &before.id))
    };
    audit(&app, &id, "remove", None, "ok");
    let state = changed(&app);
    // The plugin is gone from the list; its files that stay (one held open on Windows, say) are
    // named, so the user knows its data are still there. Installing it again starts it anew.
    match left {
        None => Ok(state),
        Some(left) => Err(t(
            &app,
            format!("Плагин удалён, но его файлы остались: {left}"),
            format!("The plugin was removed, but its files remain: {left}"),
        )),
    }
}

/// Ends the access of the AI agents let in to a plugin.
#[tauri::command]
pub async fn disconnect_agents(
    app: AppHandle,
    args: Args<cmd::DisconnectAgents>,
) -> Result<Out<cmd::DisconnectAgents>, String> {
    let PluginIdArgs { id } = args;
    ensure_loaded(&app).await;
    agents::disconnect(&app, &id);
    Ok(changed(&app))
}

/// Takes the list of plugins as it is after it was changed outside Mostik (see
/// `Inner::changed_outside`), once the user agrees in a window of the system: its records are
/// written without signatures, so each plugin stays off until it is approved again, as new.
#[tauri::command]
pub async fn accept_plugins_list(app: AppHandle) -> Result<Out<cmd::AcceptPluginsList>, String> {
    ensure_loaded(&app).await;
    let state = app.state::<AppState>();
    let _one = one_at_a_time(&app, &state)?;
    if !lock(&state.plugins.inner).changed_outside {
        return Ok(snapshot(&app));
    }
    let title = t(
        &app,
        "Принять список плагинов?".into(),
        "Accept the plugin list?".into(),
    );
    let message = t(
        &app,
        "Список плагинов изменён не Мостиком: удалён, очищен или заменён старой копией или чужой записью. \
         Если принять его как есть, плагины из него останутся выключенными, пока вы не включите каждый заново \
         (его данные при этом удалятся). Пропавшие из списка плагины придётся установить снова."
            .into(),
        "The plugin list was changed outside Mostik: removed, emptied, or replaced by an older copy or someone \
         else's records. If you accept it as is, its plugins stay off until you turn each on again (which removes \
         its data). Plugins missing from it must be installed again."
            .into(),
    );
    let ok = t(&app, "Принять".into(), "Accept".into());
    let keep = t(&app, "Не принимать".into(), "Do not accept".into());
    if !confirm(&app, title, message, keep, ok).await {
        return Ok(snapshot(&app));
    }
    {
        let mut inner = lock(&state.plugins.inner);
        if !inner.changed_outside {
            drop(inner);
            return Ok(snapshot(&app));
        }
        // Every record is one that did not verify: written without a signature.
        let records = inner.plugins.iter().map(|e| e.record.clone()).collect();
        save_records(&app, &mut inner, records, None)?;
        inner.changed_outside = false;
        inner.problem = None;
    }
    audit(&app, "*", "accept_list", None, "ok");
    // The account connected now could not be noted as the data's while the list was not taken:
    // it is now, its keys renewed first, so plugins run without connecting again.
    if let Ok(live) = live(&state).await {
        note_account(&app, &live.me.0, state.session.current()).await;
    }
    Ok(changed(&app))
}

/// Turns every plugin off at once and ends their grants: waits for no window, and works even when
/// the registry did not read (it then only ends what runs now).
#[tauri::command]
pub async fn disable_all_plugins(app: AppHandle) -> Result<Out<cmd::DisableAllPlugins>, String> {
    ensure_loaded(&app).await;
    let (any, kept) = {
        let state = app.state::<AppState>();
        state.plugins.kept.clear();
        state.plugins.agents.end_all();
        let mut inner = lock(&state.plugins.inner);
        // New numbers too, so no window open now turns one on again (see `set_plugin_enabled`).
        let first = inner.next_install();
        let mut any = inner.grants.values().any(|g| !g.is_empty());
        for (n, e) in (first..).zip(inner.plugins.iter_mut()) {
            any |= e.record.enabled;
            e.record.enabled = false;
            e.record.install = n;
            any |= e.record.end_lasting();
            e.plugin = None;
        }
        let last = inner.plugins.iter().map(|e| e.record.install).max().unwrap_or(0);
        inner.last_install = inner.last_install.max(last);
        inner.end_all_access();
        let kept = if inner.problem.is_none() {
            save_registry(&app, &mut inner).or_else(|e| note_off(&app, &[(ALL_OFF, first)]).map_err(|_| e))
        } else {
            Ok(())
        };
        (any, kept)
    };
    // Their wake-ups end with them.
    if let Ok(base) = dir(&app) {
        let state = app.state::<AppState>();
        let ids: Vec<String> = lock(&state.plugins.inner)
            .plugins
            .iter()
            .map(|e| e.record.id.clone())
            .collect();
        let _files = lock(&state.plugins.files);
        for id in ids {
            chat::forget_wakes(&base, &id);
        }
    }
    if any {
        audit(&app, "*", "disable_all", None, "ok");
    }
    let state = changed(&app);
    kept.map(|()| state).map_err(|e| off_unsaved(&app, &e))
}

/// The latest lines of the plugins' log, newest first.
#[tauri::command]
pub async fn plugin_audit(app: AppHandle) -> Result<Out<cmd::PluginAudit>, String> {
    let path = dir(&app)?.join(AUDIT);
    let state = app.state::<AppState>();
    account_known(&app, state.session.current()).await;
    let _files = lock(&state.plugins.files);
    // The log is of the account the plugins' data are of: shown only in its session (not on the
    // login screen, nor to another account before its data replaced them).
    if lock(&state.plugins.inner).account != Some(state.session.current()) {
        return Ok(vec![]);
    }
    let text = match read_bounded(&path, MAX_AUDIT_BYTES) {
        Ok(text) => text,
        Err(_) if missing(&path) => vec![],
        Err(e) => return Err(format!("the log cannot be read: {e}")),
    };
    Ok(shown_log(&String::from_utf8_lossy(&text)))
}

/// Which quota of the log a line counts against, with its plugin: what the user did (installs,
/// turning on and off, grants, agents let in, the switches of the plugin and its tools, the limit of
/// requests, the words before its messages), each chat a plugin read, the links it opened, the calls
/// of its tools and its searches, the messages it sent or was not let send, and the rest (its
/// commands, offers, notices, storage, and everything it was refused). A plugin that calls on and on,
/// asks for what it is refused, or reads one chat over and over, and an agent that calls its tools,
/// push out only lines of that kind, never the lines that say what else it was allowed or got.
fn quota(e: &AuditEntry) -> (String, u8, Option<String>) {
    let (kind, chat) = match (e.event.as_str(), e.outcome.as_str()) {
        (
            "install" | "enable" | "disable" | "disable_all" | "remove" | "grant" | "revoke" | "accept_list" | "agent"
            | "agent_off" | "withdrawn" | "setting" | "tools" | "limit" | "prefix",
            _,
        ) => (0, None),
        ("read" | "file", "ok") => (1, e.chat_id.as_ref().map(|c| c.0.clone())),
        ("open_link", "ok") => (2, None),
        ("tool" | "search", _) => (4, None),
        ("send", _) => (6, None),
        _ => (3, None),
    };
    (e.plugin.clone(), kind, chat)
}

/// The lines of plugins, newest first, that fit into `most`: where there are more, each plugin has as many
/// of them as the others, and what one does not need is for the rest. So plugins with much to tell do not push
/// out what a quiet one did.
fn shared<T>(lines: Vec<(String, T)>, most: usize) -> Vec<T> {
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for (plugin, _) in &lines {
        *counts.entry(plugin).or_default() += 1;
    }
    let mut counts: Vec<usize> = counts.into_values().collect();
    counts.sort_unstable();
    let (mut room, mut left, mut each) = (most, counts.len(), usize::MAX);
    for n in counts {
        if n > room / left {
            each = room / left;
            break;
        }
        (room, left) = (room - n, left - 1);
    }
    let mut taken: BTreeMap<String, usize> = BTreeMap::new();
    let mut fits = |plugin: String| {
        let n = taken.entry(plugin).or_default();
        *n += 1;
        *n <= each
    };
    lines
        .into_iter()
        .filter_map(|(plugin, line)| fits(plugin).then_some(line))
        .collect()
}

/// What the log shows: its last [`AUDIT_SHOWN`] lines, newest first, of one plugin at most
/// [`AUDIT_SHOWN_PER_QUOTA`] of each [`quota`] and its [`shared`] part of them all, so a busy plugin does
/// not push the others' lines, nor its own of another kind, out of sight.
fn shown_log(text: &str) -> Vec<AuditEntry> {
    let mut quotas = Quotas::new(AUDIT_SHOWN_PER_QUOTA, AUDIT_SHOWN_PER_CHAT);
    let shown = text
        .lines()
        .rev()
        .filter_map(|l| serde_json::from_str::<AuditEntry>(l).ok())
        // Only lines Mostik writes: one put in the file by hand shows nothing it chose.
        .filter(|e| {
            (e.plugin == "*" || mostik_plugin_api::id_ok(&e.plugin))
                && AUDIT_EVENTS.contains(&e.event.as_str())
                && AUDIT_OUTCOMES.contains(&e.outcome.as_str())
                && e.chat_id
                    .as_ref()
                    .is_none_or(|c| c.0.len() <= 200 && c.0.chars().all(|ch| ch.is_ascii_graphic()))
        })
        .filter(|e| quotas.fits(quota(e)))
        .map(|e| (e.plugin.clone(), e))
        .collect();
    shared(shown, AUDIT_SHOWN)
}

/// The lines of the log counted against their quotas (see [`quota`]), newest first: a line fits
/// while its quota has room, and for a chat read, while that chat's share of it has room too, so
/// reads of one chat do not push out the read of another, nor all reads together the other kinds.
struct Quotas {
    per_quota: usize,
    per_chat: usize,
    counted: BTreeMap<(String, u8, Option<String>), usize>,
}

impl Quotas {
    fn new(per_quota: usize, per_chat: usize) -> Self {
        Self {
            per_quota,
            per_chat,
            counted: BTreeMap::new(),
        }
    }

    fn fits(&mut self, (plugin, kind, chat): (String, u8, Option<String>)) -> bool {
        let whole = (plugin.clone(), kind, None);
        let full = |key: &(String, u8, Option<String>), counted: &BTreeMap<_, usize>, max: usize| {
            counted.get(key).copied().unwrap_or(0) >= max
        };
        if full(&whole, &self.counted, self.per_quota) {
            return false;
        }
        if chat.is_some() {
            let one = (plugin, kind, chat);
            if full(&one, &self.counted, self.per_chat) {
                return false;
            }
            *self.counted.entry(one).or_default() += 1;
        }
        *self.counted.entry(whole).or_default() += 1;
        true
    }
}

/// `/name args` typed in a chat: runs the enabled plugin that has the command. An error leaves the
/// text in the field: a command is never sent as a message.
#[tauri::command]
pub async fn run_plugin_command(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    args: Args<cmd::RunPluginCommand>,
) -> Result<Out<cmd::RunPluginCommand>, String> {
    let PluginCommandArgs {
        chat_id,
        thread,
        text,
        quote,
    } = args;
    refuse_in_safe_mode(&app)?;
    let generation = state.session.current();
    // The account the command was typed under (see `same_account`).
    let me = connected_as(&state).await;
    ensure_loaded(&app).await;
    known_chat(&state, &chat_id).await?;
    let Slash::Command(name, rest) = slash(&text) else {
        return Err("not a command".into());
    };
    if rest.chars().count() > MAX_ARGS {
        return Err(format!("{}{MAX_ARGS}", cmd::COMMAND_TOO_LONG));
    }
    let owner = {
        let inner = lock(&state.plugins.inner);
        inner
            .plugins
            .iter()
            .filter(|e| e.record.enabled && e.record.permissions.contains(&Permission::Commands))
            .find_map(|e| {
                let m = approved_manifest(e)?;
                let c = m.commands.iter().find(|c| c.name == name)?;
                let on = mostik_plugin_api::switched_on(c.when.as_deref(), &m.settings_with(&e.record.settings));
                Some((e.record.id.clone(), on, e.record.install))
            })
    };
    let (id, on, install) =
        owner.ok_or_else(|| t(&app, format!("Нет команды /{name}"), format!("No command /{name}")))?;
    same_account(&app, &state, me).await?;
    if !on {
        return Err(t(
            &app,
            format!("Команда /{name} выключена в настройках плагина"),
            format!("/{name} is off in the plugin's settings"),
        ));
    }
    let chat = ChatView {
        id: chat_id.0.clone(),
        title: chat_title(&state, &chat_id.0).await,
        ..ChatView::default()
    };
    // The message the field replied to, as the plugin sees a message: only one of this chat.
    let quote = match quote.filter(|m| m.chat_id == chat_id) {
        Some(m) => {
            let view = match live(&state).await {
                Ok(live) => message_view(&live, &m),
                Err(_) => message_view_without_names(&m),
            };
            Some(mostik_plugin_api::QuoteView {
                author: view.author,
                text: view.text,
            })
        }
        None => None,
    };
    let call = PluginCall::Command {
        name: name.to_owned(),
        args: rest.to_owned(),
        chat,
        thread,
        quote,
        now: Default::default(),
        lang: lang(&app),
    };
    run(
        &app,
        &id,
        install,
        call,
        "command",
        Place::Chat(&chat_id, thread),
        generation,
    )
    .await
    .map(drop)
}

/// The account connected now, by its ID, when there is a connection.
async fn connected_as(state: &AppState) -> Option<String> {
    live(state).await.ok().map(|l| l.me.0.clone())
}

/// Whether the account connected now is still `me`, the one a command or menu item came under.
/// Asked after its plugin's approval number is taken: a reconnection as another account before
/// fails here, one after gives every plugin a new number, so the run fails (see `end_account`).
async fn same_account(app: &AppHandle, state: &AppState, me: Option<String>) -> Result<(), String> {
    if me.is_some() && connected_as(state).await == me {
        return Ok(());
    }
    Err(t(
        app,
        "Аккаунт сменился, пока команда ждала, она не выполнена".into(),
        "The account changed while the command was waiting, so it did not run".into(),
    ))
}

/// A plugin runs only in a chat the user is in and that is not the service chat: the page names
/// the chat, and only such a chat goes to the plugin and into the log.
async fn known_chat(state: &AppState, chat: &ChatId) -> Result<(), String> {
    let live = live(state).await?;
    let sh = live.shared.lock().map_err(|e| e.to_string())?;
    if !sh.titles.contains_key(&chat.0) || sh.service.contains(&chat.0) {
        return Err("a plugin runs only in a chat of yours".into());
    }
    Ok(())
}

/// What plugin `id` draws the chats with: `call` of a look or a backdrop, as `right` lets it. The page asks as the user
/// turns that on, as they change the plugin's settings or the theme, and when the plugin said to ask again. The plugin
/// gets what is in the call and its settings (see [`execute`]), so it runs before the account is known too.
async fn drawing(
    app: &AppHandle,
    state: &AppState,
    (id, install, right): (&str, u64, Permission),
    generation: u64,
    call: PluginCall,
) -> Result<PluginReply, String> {
    refuse_in_safe_mode(app)?;
    ensure_loaded(app).await;
    {
        let mut inner = lock(&state.plugins.inner);
        let now = |e: &&Entry| e.record.id == id && e.record.install == install && draws(e, right);
        inner.plugins.iter().find(now).ok_or("the plugin draws nothing now")?;
        if !within_rate(inner.drawings.entry(id.to_owned()).or_default(), DRAWINGS_PER_MINUTE) {
            return Err(t(
                app,
                "Плагин вызывается слишком часто".into(),
                "The plugin is called too often".into(),
            ));
        }
    }
    let patience = Patience {
        reads: 0,
        until: Instant::now() + RUN_WAIT * 2,
        turn: RUN_WAIT,
        own_upto: None,
        pressed: None,
    };
    let ran = execute(app, id, install, generation, call, patience, None, None).await?;
    match ran.reply {
        Ok(PluginReply::Error { message }) => Err(own_error(app, message)),
        Ok(reply) => Ok(reply),
        Err(e) => Err(run_error(lang(app), e)),
    }
}

/// What a plugin drew, by [`drawing`], or why there is none, as the page shows it. `of` takes it out of the reply,
/// `problem` tells what is wrong with it; only the failures are in the log, as `what`.
async fn drawn<T>(
    app: &AppHandle,
    state: &AppState,
    plugin: (&str, u64, Permission),
    what: &str,
    call: PluginCall,
    of: fn(PluginReply) -> Option<T>,
    problem: fn(&T) -> Option<&'static str>,
) -> Result<T, String> {
    let generation = state.session.current();
    let reply = drawing(app, state, plugin, generation, call).await;
    let checked = reply.and_then(|reply| {
        let drawn = of(reply).ok_or_else(|| unfit(app))?;
        match problem(&drawn) {
            None => Ok(drawn),
            Some(problem) => Err(format!("{}: {problem}", unfit(app))),
        }
    });
    checked.map_err(|e| {
        audit_in(app, generation, plugin.0, what, None, "failed");
        mostik_plugin_api::cleaned(&e, false, limits::MAX_NOTICE)
    })
}

/// How plugin `id` draws the messages of the chats.
#[tauri::command]
pub async fn plugin_look(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    args: Args<cmd::PluginLook>,
) -> Result<Out<cmd::PluginLook>, String> {
    let PluginLookArgs {
        id,
        install,
        theme,
        lang,
    } = args;
    let call = PluginCall::Look {
        theme,
        kinds: mostik_plugin_api::look::Kind::all().collect(),
        lang,
    };
    let of = |reply| match reply {
        PluginReply::Look(look) => Some(look),
        _ => None,
    };
    let plugin = (&*id, install, Permission::Looks);
    drawn(&app, &state, plugin, "look", call, of, mostik_plugin_api::Look::problem).await
}

/// What plugin `id` has behind the messages of the chats now.
#[tauri::command]
pub async fn plugin_backdrop(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    args: Args<cmd::PluginBackdrop>,
) -> Result<Out<cmd::PluginBackdrop>, String> {
    let PluginBackdropArgs {
        id,
        install,
        theme,
        calm,
        lang,
    } = args;
    let call = PluginCall::Backdrop {
        theme,
        calm,
        now: Clock::default(),
        lang,
    };
    let of = |reply| match reply {
        PluginReply::Backdrop(backdrop) => Some(backdrop),
        _ => None,
    };
    let plugin = (&*id, install, Permission::Backdrop);
    drawn(
        &app,
        &state,
        plugin,
        "backdrop",
        call,
        of,
        mostik_plugin_api::Backdrop::problem,
    )
    .await
}

/// A plugin's item picked in a message's menu: the plugin gets that message only.
#[tauri::command]
pub async fn run_plugin_action(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    args: Args<cmd::RunPluginAction>,
) -> Result<Out<cmd::RunPluginAction>, String> {
    let PluginActionArgs {
        id,
        action,
        thread,
        message,
    } = args;
    let chat_id = message.chat_id.clone();
    refuse_in_safe_mode(&app)?;
    let generation = state.session.current();
    let me = connected_as(&state).await;
    ensure_loaded(&app).await;
    known_chat(&state, &chat_id).await?;
    let declared = {
        let inner = lock(&state.plugins.inner);
        inner
            .plugins
            .iter()
            .find(|e| {
                e.record.id == id
                    && e.record.enabled
                    && e.record.permissions.contains(&Permission::MessageActions)
                    && approved_manifest(e).is_some_and(|m| {
                        let on = m.settings_with(&e.record.settings);
                        m.message_actions
                            .iter()
                            .any(|a| a.id == action && mostik_plugin_api::switched_on(a.when.as_deref(), &on))
                    })
            })
            .map(|e| e.record.install)
    };
    let Some(install) = declared else {
        return Err("the plugin has no such action".into());
    };
    same_account(&app, &state, me).await?;
    let view = match live(&state).await {
        Ok(live) => message_view(&live, &message),
        Err(_) => message_view_without_names(&message),
    };
    let chat = ChatView {
        id: chat_id.0.clone(),
        title: chat_title(&state, &chat_id.0).await,
        ..ChatView::default()
    };
    let call = PluginCall::MessageAction {
        action,
        chat,
        message: view,
        now: Default::default(),
        lang: lang(&app),
    };
    run(
        &app,
        &id,
        install,
        call,
        "action",
        Place::Chat(&chat_id, thread),
        generation,
    )
    .await
    .map(drop)
}

/// The title of `chat` as a plugin gets it: on one line, nothing hidden; "Notes" for the user's
/// chat with themselves, which has no title of its own.
async fn chat_title(state: &AppState, chat: &str) -> String {
    let Ok(live) = live(state).await else {
        return String::new();
    };
    let title = live
        .shared
        .lock()
        .ok()
        .and_then(|sh| sh.titles.get(chat).cloned())
        .unwrap_or_default();
    if title.is_empty() && chat == format!("{0}_{0}", live.me.0) {
        return "Notes".into();
    }
    plugin_title(&title, chat)
}

/// A chat's title as a plugin or a window of the plugins shows it: on one line and with nothing
/// hidden, and never a Telemost ID, which a direct chat without its peer's name has as its title
/// (an ID names a person; a plugin sees none).
fn plugin_title(title: &str, chat: &str) -> String {
    // Runs of spaces as one: a window of the system would wrap there, and what a member wrote
    // after them would start a line of its own, as the window's own text does.
    let title = mostik_plugin_api::cleaned(title, false, 200)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let id_like = title.len() >= 16 && title.chars().all(|c| c.is_ascii_hexdigit() || c == '-');
    let peer_id = !chat.contains('/') && chat.split('_').any(|part| part == title);
    if title == mostik_core::UNKNOWN_USER || id_like || (!title.is_empty() && peer_id) {
        return String::new();
    }
    title
}

/// A message as a plugin sees it: names for the people mentioned, links with their addresses,
/// hidden characters gone.
fn message_view(live: &Live, m: &Message) -> MessageView {
    let Ok(sh) = live.shared.lock() else {
        return message_view_without_names(m);
    };
    let text = super::notify::with_names(&sh, |who| mostik_core::markup::plain(&m.text, who));
    let author = sh.names.get(&m.author.0).cloned().unwrap_or_default();
    view(m, author, &text)
}

fn message_view_without_names(m: &Message) -> MessageView {
    let text = mostik_core::markup::plain(&m.text, &mostik_core::markup::Mentionable::default());
    view(m, String::new(), &text)
}

fn view(m: &Message, author: String, text: &str) -> MessageView {
    let (text, cut) = clean_cut(text, MAX_MESSAGE_TEXT);
    MessageView {
        chat: m.chat_id.0.clone(),
        ts: m.ts,
        author: one_line(&author, 128),
        text,
        cut,
        files: m
            .attachments
            .iter()
            .take(MAX_FILES)
            .map(|a| one_line(&mostik_core::plain_file_name(&a.name), 128))
            .collect(),
        ..MessageView::default()
    }
}

/// `s` without hidden characters (line breaks and tabs stay), at most `max` characters.
fn clean(s: &str, max: usize) -> String {
    mostik_plugin_api::cleaned(s, true, max)
}

/// The longest text of a message a plugin gets, in characters.
const MAX_MESSAGE_TEXT: usize = 20_000;

/// [`clean`], and whether it was cut to `max`.
fn clean_cut(s: &str, max: usize) -> (String, bool) {
    let mut text = clean(s, max.saturating_add(1));
    let cut = text.chars().count() > max;
    if cut {
        text = text.chars().take(max).collect();
    }
    (text, cut)
}

/// [`clean`] on one line: a name with a line break in it would start a line of its own in what a
/// plugin writes.
fn one_line(s: &str, max: usize) -> String {
    mostik_plugin_api::cleaned(&s.replace(['\n', '\r', '\t'], " "), false, max)
}

/// The error `message` a plugin answered with, as the user sees it: on one line, as a notice is.
fn own_error(app: &AppHandle, message: String) -> String {
    match mostik_plugin_api::text_problem(&message, false) {
        None if message.chars().count() <= limits::MAX_NOTICE && !message.trim().is_empty() => message,
        _ => t(
            app,
            "плагин вернул ошибку, которую нельзя показать".into(),
            "the plugin returned an error that cannot be shown".into(),
        ),
    }
}

/// A plugin answered with what is no answer to its call.
fn unfit(app: &AppHandle) -> String {
    t(
        app,
        "ответ плагина не подходит к вызову".into(),
        "the plugin's reply does not fit the call".into(),
    )
}

/// Where a run's answer goes: a chat or thread of Telemost, the plugin's own chat (a message the user wrote
/// there, by its number, or a button of its message `n` written at `ts`, at revision `rev`, the user pressed
/// there, or its welcome there), or nowhere (a wake run: nobody is waiting for it).
#[derive(Clone, Copy)]
enum Place<'a> {
    Chat(&'a ChatId, Option<Timestamp>),
    /// A message the user wrote in the plugin's chat: its number, and its conversation with an agent.
    Own(u64, Option<&'a str>),
    Press(u64, u64, u64),
    Hello,
    Wake,
}

impl Place<'_> {
    /// The chat the log's lines are about.
    fn chat(&self) -> Option<&str> {
        match self {
            Place::Chat(chat, _) => Some(&chat.0),
            Place::Own(..) | Place::Press(..) | Place::Hello | Place::Wake => None,
        }
    }

    /// What a run waits for and may do: the plugin's run before it the user's command waits only a moment, a
    /// message or a button in its chat as long as a run takes, a wake run and a welcome longer (nobody waits for
    /// them); fewer requests to Telemost where the user waits in a chat for it, none for a welcome.
    fn patience(&self) -> Patience {
        let (turn, reads) = match self {
            Place::Chat(..) => (COMMAND_TURN, limits::MAX_READS),
            Place::Own(..) | Place::Press(..) => (RUN_WAIT, limits::MAX_OWN_READS),
            Place::Wake => (RUN_WAIT * 4, limits::MAX_OWN_READS),
            Place::Hello => (RUN_WAIT * 4, 0),
        };
        Patience {
            reads,
            until: Instant::now() + turn + RUN_WAIT,
            turn,
            own_upto: match *self {
                Place::Own(n, _) => Some(n),
                _ => None,
            },
            pressed: match *self {
                Place::Press(n, ts, rev) => Some((n, ts, rev)),
                _ => None,
            },
        }
    }

    /// Why `effect` is not for this place, when it is not: a draft needs a message field, a wake run
    /// has nobody to offer it, a link or a notice to, and a welcome only writes in its chat.
    fn refuses(&self, effect: &Effect) -> Option<&'static str> {
        match (self, effect) {
            (Place::Hello, Effect::Post { .. } | Effect::Unpost { .. }) => None,
            (Place::Hello, _) => Some("anything but a message of its chat in a welcome"),
            (Place::Own(..) | Place::Press(..) | Place::Wake, Effect::Draft { .. }) => {
                Some("a draft out of a chat's message field")
            }
            (Place::Wake, Effect::OpenLink { .. } | Effect::Notice { .. }) => {
                Some("a link or a notice in a wake run, which nobody waits for")
            }
            (Place::Wake, Effect::Ask { .. }) => Some("a question to an agent in a wake run, which nobody waits for"),
            (Place::Own(..) | Place::Press(..), Effect::Ask { draft: true, .. }) => {
                Some("an answer for a chat's field out of a chat")
            }
            _ => None,
        }
    }
}

/// Runs `call` of plugin `id` for `place`, and carries out what it answers; under approval `install`, the
/// one its command, action or message was checked against: a plugin updated, turned off and on, or removed
/// and installed again meanwhile does not get the call. What changes its own chat and wake-ups is written
/// with its storage, before the next run of it may begin. The texts of the messages it added to its chat.
async fn run(
    app: &AppHandle,
    id: &str,
    install: u64,
    mut call: PluginCall,
    event: &str,
    place: Place<'_>,
    generation: u64,
) -> Result<Vec<String>, String> {
    let chat_of = place.chat();
    let state = app.state::<AppState>();
    // The command came in session `generation`: one begun since does not run it. Nor one whose
    // account is not known to be the one the plugins' data are of (see `note_account`).
    if !state.session.is_current(generation) {
        return Err("the session ended".into());
    }
    if !account_known(app, generation).await {
        return Err(t(
            app,
            "Плагины не работают, пока Мостик не узнал ваш аккаунт: переподключитесь или войдите снова".into(),
            "Plugins cannot run until Mostik knows your account: reconnect or sign in again".into(),
        ));
    }
    if !dir(app).is_ok_and(|d| plugins_still_held(&d)) {
        return Err("another Mostik may be using this data directory: plugins do not run here".into());
    }
    let (key, here_allowed) = {
        let mut inner = lock(&state.plugins.inner);
        if !within_rate(inner.runs.entry(id.to_owned()).or_default(), RUNS_PER_MINUTE) {
            drop(inner);
            audit_in(app, generation, id, event, chat_of, "denied");
            return Err(t(
                app,
                "Плагин вызывается слишком часто".into(),
                "The plugin is called too often".into(),
            ));
        }
        let e = inner
            .current(id, install)
            .ok_or("the plugin was turned off, removed or changed")?;
        (
            e.record.chat_key.clone(),
            e.record.permissions.contains(&Permission::Here),
        )
    };
    // The chat and thread of a command, for a plugin that may read them while it runs.
    let mut here = None;
    // The plugin sees the chat by its own ID for it, never Telemost's.
    match &mut call {
        PluginCall::Command {
            chat, quote, thread, ..
        } => {
            let seen = seen_as(&key, &chat.id);
            if here_allowed {
                here = Some(Here {
                    chat: chat.id.clone(),
                    seen: seen.clone(),
                    thread: *thread,
                });
            } else {
                // The quoted message is the chat's: only for one that may read it.
                *quote = None;
            }
            chat.id = seen;
        }
        PluginCall::MessageAction { chat, message, .. } => {
            chat.id = seen_as(&key, &chat.id);
            message.chat = seen_as(&key, &message.chat);
        }
        PluginCall::Manifest { .. }
        | PluginCall::Tool { .. }
        | PluginCall::Heard { .. }
        | PluginCall::Message { .. }
        | PluginCall::Wake { .. }
        | PluginCall::Press { .. }
        | PluginCall::Look { .. }
        | PluginCall::Backdrop { .. }
        | PluginCall::Hello { .. } => {}
    }
    let Ran {
        reply,
        manifest,
        storage: changed_storage,
        turn,
        ..
    } = execute(app, id, install, generation, call, place.patience(), None, here).await?;
    let effects = match reply {
        Ok(PluginReply::Effects { effects }) => checked_effects(&manifest, effects).and_then(|effects| {
            if let Some(why) = effects.iter().find_map(|e| place.refuses(e)) {
                return Err(format!("not here: {why}"));
            }
            let drafts = || {
                effects.iter().filter_map(|e| match e {
                    Effect::Draft { text } => Some(text),
                    _ => None,
                })
            };
            if let Some(problem) = drafts().find_map(|t| own_words_problem(t)) {
                return Err(format!("bad draft: {problem}"));
            }
            Ok(effects)
        }),
        Ok(PluginReply::Error { message }) => Err(own_error(app, message)),
        Ok(
            PluginReply::Manifest { .. }
            | PluginReply::Tool { .. }
            | PluginReply::Message { .. }
            | PluginReply::Await { .. }
            | PluginReply::Access { .. }
            | PluginReply::Look(..)
            | PluginReply::Backdrop(..),
        ) => Err(unfit(app)),
        Err(e) => Err(run_error(lang(app), e)),
    };
    let effects = match effects {
        Ok(effects) => effects,
        Err(e) => {
            audit_in(app, generation, id, event, chat_of, "failed");
            // Short, as a notice is: what a reason quotes is the plugin's (and it has no right
            // to show notices, perhaps).
            let e = mostik_plugin_api::cleaned(&e, false, limits::MAX_NOTICE);
            return Err(t(
                app,
                format!("плагин «{}»: {e}", manifest.name),
                format!("plugin “{}”: {e}", manifest.name),
            ));
        }
    };
    // What it changes in its chat and wake-ups is checked to fit before anything is written, and written
    // with its storage, under its turn: the next run reads them after.
    let (own, effects) = chat::split(effects);
    if let Err(e) = chat::fits(app, id, install, generation, &own) {
        audit_in(app, generation, id, event, chat_of, "failed");
        return Err(t(
            app,
            format!("плагин «{}»: {e}", manifest.name),
            format!("plugin “{}”: {e}", manifest.name),
        ));
    }
    // The storage a run changed is written only now, after the run answered and its answer
    // passed: a run that failed or was refused keeps nothing of what it gathered. With what it changes in its
    // chat or wake-ups, when it does, all together (see `chat::commit`): one whose message was not written does
    // not keep that it was.
    let (alone, with_own) = match own.is_empty() {
        true => (changed_storage, None),
        false => (None, changed_storage),
    };
    if let Some(storage) = alone {
        match save_storage(app, id, install, generation, &storage, None) {
            Ok(true) => audit_in(app, generation, id, "storage", None, "ok"),
            Ok(false) => {}
            Err(e) => {
                audit_in(app, generation, id, "storage", None, "failed");
                return Err(t(
                    app,
                    format!("плагин «{}»: его данные не сохранились: {e}", manifest.name),
                    format!("plugin “{}”: its data was not saved: {e}", manifest.name),
                ));
            }
        }
    }
    // Its own chat changed: what a wake-up asked for alone, or a message put again as it was, is no message.
    let committed = chat::commit(app, id, install, generation, own, with_own.as_ref());
    if with_own.is_some() {
        let outcome = if committed.is_ok() { "ok" } else { "failed" };
        audit_in(app, generation, id, "storage", None, outcome);
    }
    let (added, posted) = match committed {
        Ok(done) => done,
        Err(e) => {
            audit_in(app, generation, id, "post", None, "failed");
            return Err(t(
                app,
                format!("плагин «{}»: его чат не сохранился: {e}", manifest.name),
                format!("plugin “{}”: its chat was not saved: {e}", manifest.name),
            ));
        }
    };
    drop(turn);
    audit_in(app, generation, id, event, chat_of, "ok");
    if posted {
        audit_in(app, generation, id, "post", None, "ok");
    }
    // Every effect, also after a window of an earlier one, only while the session and the approval
    // the run began under last.
    let still = || {
        state.session.is_current(generation)
            && lock(&state.plugins.inner).current(id, install).is_some()
            && still_held(app)
    };
    for effect in effects {
        if !still() {
            return Err(t(
                app,
                "Плагин выключили, удалили или изменили, пока он работал".into(),
                "The plugin was turned off, removed or changed while running".into(),
            ));
        }
        match effect {
            Effect::Draft { text } => {
                // Only for a chat: see `Place::refuses`.
                let Place::Chat(chat_id, thread) = place else { continue };
                let _ = app.emit(
                    PLUGINS_EVENT,
                    PluginEvent::Draft {
                        plugin_id: id.to_owned(),
                        install,
                        plugin: manifest.name.clone(),
                        chat_id: chat_id.clone(),
                        thread,
                        text,
                    },
                );
                audit_in(app, generation, id, "draft", Some(&chat_id.0), "ok");
            }
            Effect::Notice { text } => {
                audit_in(app, generation, id, "notice", chat_of, "ok");
                let _ = app.emit(
                    PLUGINS_EVENT,
                    PluginEvent::Notice {
                        plugin_id: id.to_owned(),
                        install,
                        plugin: manifest.name.clone(),
                        text,
                    },
                );
            }
            Effect::OpenLink { url } => open_link(app, id, install, generation, &manifest.name, &url).await,
            Effect::Ask {
                conversation,
                title,
                prompt,
                whole,
                shown,
                system,
                draft,
            } => {
                let draft = match (draft, &place) {
                    (true, Place::Chat(chat_id, thread)) => Some(((*chat_id).clone(), *thread)),
                    _ => None,
                };
                // The user wrote in that very conversation.
                let own = matches!(place, Place::Own(_, Some(k)) if *k == conversation);
                let question = talk::Question {
                    conversation,
                    title,
                    prompt,
                    whole,
                    shown,
                    system,
                    draft,
                    own,
                };
                talk::ask(app, (id, install, generation), &manifest.name, question)?;
            }
            // Carried out with the storage above.
            Effect::Post { .. } | Effect::Unpost { .. } | Effect::Wake { .. } | Effect::Unwake { .. } => {}
        }
    }
    Ok(added)
}

/// How many requests a run may make, and until when it may wait; how long it waits for the plugin's run
/// before it (a tool's waits as long as it may); of a message's run, the last message of the plugin's chat
/// it may read; and of a button's, the message (its number and time) and its revision it was pressed in,
/// looked at under the turn.
#[derive(Clone, Copy)]
struct Patience {
    reads: u32,
    until: Instant,
    turn: Duration,
    own_upto: Option<u64>,
    pressed: Option<(u64, u64, u64)>,
}

impl Patience {
    fn left(self) -> Duration {
        self.until.saturating_duration_since(Instant::now())
    }
}

/// The agent a tool's run is for: its connection, whether it gave up on the call, and the tool as it
/// was when the call came (see [`Inner::tool_epochs`]).
#[derive(Clone)]
struct ForAgent {
    number: u64,
    cancelled: Arc<AtomicBool>,
    tool: String,
    epoch: u64,
    /// The grants the messages it was told of came by: it goes on only with them.
    told: Vec<u64>,
    /// The chats it read: what it says of them goes out only while the plugin may read them.
    read: BTreeSet<String>,
}

/// A run that answered or failed: its storage, when changed, is the caller's to write, before
/// `turn` goes (the next run of the plugin reads it after).
struct Ran {
    reply: Result<PluginReply, mostik_plugin_host::Error>,
    manifest: Manifest,
    storage: Option<PluginStorage>,
    turn: tokio::sync::OwnedMutexGuard<()>,
    /// The requests it may still have made, and the chats it got something of.
    reads: u32,
    read: BTreeSet<String>,
}

/// What a call runs with: the module, the permissions approved and the switches.
type Ready = (Plugin, Vec<Permission>, Settings);

/// The plugin's switches and the values of its choices, as the user set them, for its run.
#[derive(Clone, Default)]
struct Settings {
    switches: BTreeMap<String, bool>,
    choices: BTreeMap<String, String>,
}

/// What a call of plugin `id` runs with, when it may run now: the session, the plugins and the
/// plugin's approval are those it came under, and of a tool, the agent is let in and the tool there.
fn ready(
    app: &AppHandle,
    id: &str,
    install: u64,
    generation: u64,
    agent: Option<&ForAgent>,
    call: &PluginCall,
) -> Result<Ready, String> {
    let state = app.state::<AppState>();
    let held = still_held(app);
    let mut inner = lock(&state.plugins.inner);
    chat::take_start(&mut inner, id, install, call);
    if !held {
        return Err(NOT_HELD.into());
    }
    let e = going(&state, &inner, id, install, generation, agent)?;
    let plugin = e
        .plugin
        .clone()
        .filter(|_| e.problem.is_none())
        .ok_or("the plugin does not load")?;
    let settings = Settings {
        switches: plugin.manifest.settings_with(&e.record.settings),
        choices: plugin.manifest.choices_with(&e.record.choices),
    };
    Ok((plugin, e.record.permissions.clone(), settings))
}

/// Why a run of plugin `id` that began under approval `install` and session `generation`, for
/// `agent` when it is a tool's, does not go on, when it does not.
fn stopped(app: &AppHandle, id: &str, install: u64, generation: u64, agent: Option<&ForAgent>) -> Option<&'static str> {
    let state = app.state::<AppState>();
    let why = going(&state, &lock(&state.plugins.inner), id, install, generation, agent).err();
    // Nor when another Mostik may have the plugins now (the lock file was replaced).
    why.or_else(|| (!still_held(app)).then_some(NOT_HELD))
}

const NOT_HELD: &str = "another Mostik may be using this data directory";

/// The plugin a run is of, when it may begin or go on by what is at hand, without a look at the disk; or why not.
fn going<'a>(
    state: &AppState,
    inner: &'a Inner,
    id: &str,
    install: u64,
    generation: u64,
    agent: Option<&ForAgent>,
) -> Result<&'a Entry, &'static str> {
    if !state.session.is_current(generation) {
        return Err("the session ended");
    }
    let e = inner
        .current(id, install)
        .ok_or("the plugin was turned off, removed or changed")?;
    if agent.is_some_and(|a| !inner.call_goes_on(id, install, a)) {
        return Err("the agent gave up on the call, or the tool was turned off");
    }
    if agent.is_some_and(|a| !state.plugins.agents.allowed(a.number, id, install, generation)) {
        return Err("the agent no longer has access");
    }
    Ok(e)
}

/// What the reads of a run of plugin `id` ask before each request (see [`reads::Budget::goes_on`]):
/// whether the run goes on (see [`stopped`]) and, of a chat, whether the plugin may read it now: the
/// chat its command was typed in, `here` (Telemost's ID), needs no grant ([`Permission::Here`]).
fn goes_on(
    app: &AppHandle,
    id: &str,
    install: u64,
    generation: u64,
    agent: Option<ForAgent>,
    here: Option<String>,
) -> reads::GoesOn {
    let (app, id) = (app.clone(), id.to_owned());
    Arc::new(move |chat| {
        let reads = |c: &str| {
            here.as_deref() == Some(c)
                || lock(&app.state::<AppState>().plugins.inner).reads_now(&id, generation, install, c)
        };
        stopped(&app, &id, install, generation, agent.as_ref()).is_none() && chat.is_none_or(reads)
    })
}

/// Runs `call` of plugin `id` under approval `install` and session `generation`, for `agent` when it
/// is a tool's, of a command typed in the chat and thread `here`; an error when they ended while it ran:
/// its answer then means nothing. A tool's run waits for its turn; a command's, which the user sees, only
/// a moment.
#[allow(clippy::too_many_arguments)]
async fn execute(
    app: &AppHandle,
    id: &str,
    install: u64,
    generation: u64,
    mut call: PluginCall,
    patience: Patience,
    agent: Option<ForAgent>,
    here: Option<Here>,
) -> Result<Ran, String> {
    let state = app.state::<AppState>();
    let of = |all: &StdMutex<BTreeMap<String, Arc<tokio::sync::Mutex<()>>>>| {
        lock(all).entry(id.to_owned()).or_default().clone()
    };
    let one_at_a_time = of(&state.plugins.runs);
    let (behind, slot, turn) = match agent {
        // The place before the turn: a call that waits for a place does not keep its plugin from the
        // user's commands. And of one plugin one call waits for it, so the next place is another's.
        Some(_) => {
            let behind = tokio::time::timeout(patience.left(), of(&state.plugins.agent_turns).lock_owned()).await;
            let slots = state.plugins.agent_slots.clone();
            let slot = match &behind {
                Ok(_) => tokio::time::timeout(patience.left(), slots.acquire_owned()).await.ok(),
                Err(_) => None,
            };
            let slot = slot.and_then(Result::ok);
            let turn = match slot {
                Some(_) => tokio::time::timeout(patience.left(), one_at_a_time.lock_owned())
                    .await
                    .ok(),
                None => None,
            };
            (behind.ok(), slot, turn)
        }
        // The turn before the place: one that waits for its plugin keeps no place from the others.
        None => {
            let wait = patience.turn.min(patience.left());
            let turn = tokio::time::timeout(wait, one_at_a_time.lock_owned()).await.ok();
            (None, state.plugins.slots.clone().try_acquire_owned().ok(), turn)
        }
    };
    if turn.is_none() && (slot.is_some() || agent.is_some() && behind.is_none()) {
        return Err(t(
            app,
            "Плагин ещё выполняет прошлый вызов".into(),
            "The plugin is still running the previous call".into(),
        ));
    }
    let (Some(slot), Some(turn)) = (slot, turn) else {
        return Err(t(
            app,
            "Другие плагины ещё работают: попробуйте через несколько секунд".into(),
            "Other plugins are still running: try again in a few seconds".into(),
        ));
    };
    // What it was before the wait may have changed: what it is now counts.
    let (plugin, mut permissions, settings) = ready(app, id, install, generation, agent.as_ref(), &call)?;
    // A look and a backdrop are of the time, the theme and the plugin's settings only, whatever else the plugin may do:
    // what it reads in the chats does not come to be drawn in them.
    if matches!(call, PluginCall::Look { .. } | PluginCall::Backdrop { .. }) {
        permissions.clear();
    }
    // Nor does what the user switched off while it waited.
    if !plugin.manifest.offers(&call, &settings.switches) {
        return Err(t(
            app,
            "Это выключено в настройках плагина".into(),
            "This is off in the plugin's settings".into(),
        ));
    }
    // A wake-up is taken now, under the turn: one cancelled or moved meanwhile does not run.
    if let PluginCall::Wake { tag, due, .. } = &call {
        chat::take(app, id, install, generation, tag, *due)?;
    }
    // So is a button: of a message changed or gone meanwhile it does not run.
    if let (PluginCall::Press { action, .. }, Some((n, ts, rev))) = (&call, patience.pressed) {
        chat::pressable(app, id, install, generation, (n, ts, rev, action))?;
    }
    // The time is the run's: after its wait for its turn.
    match &mut call {
        PluginCall::Command { now, .. }
        | PluginCall::MessageAction { now, .. }
        | PluginCall::Tool { now, .. }
        | PluginCall::Heard { now, .. }
        | PluginCall::Message { now, .. }
        | PluginCall::Wake { now, .. }
        | PluginCall::Press { now, .. }
        | PluginCall::Backdrop { now, .. }
        | PluginCall::Hello { now, .. } => *now = now_clock(),
        PluginCall::Manifest { .. } | PluginCall::Look { .. } => {}
    }
    let kept = Arc::new(StdMutex::new(None));
    let left = Arc::new(AtomicU32::new(0));
    let read = Arc::new(StdMutex::new(BTreeSet::new()));
    let here = here.filter(|_| permissions.contains(&Permission::Here));
    let host = PluginHost {
        app: app.clone(),
        id: id.to_owned(),
        permissions,
        generation,
        install,
        settings,
        storage: None,
        budget: reads::Budget {
            id: id.to_owned(),
            install,
            generation,
            // Nor past what the sandbox waits for host calls: a run it ends answers nothing.
            until: patience
                .until
                .min(Instant::now() + mostik_plugin_host::MAX_HOST_WAIT.saturating_sub(READ_TIMEOUT)),
            requests: patience.reads,
            goes_on: goes_on(
                app,
                id,
                install,
                generation,
                agent.clone(),
                here.as_ref().map(|h| h.chat.clone()),
            ),
        },
        agent,
        own_upto: patience.own_upto,
        own_chat: chat::Read::default(),
        here,
        dirty: false,
        kept: kept.clone(),
        left: left.clone(),
        read: read.clone(),
    };
    // `turn` is held until the run's storage is written (by the caller): the next run of the plugin
    // reads it after, not before, so neither loses the other's changes. The slot goes with the call.
    let reply = tauri::async_runtime::spawn_blocking(move || {
        let _place = (slot, behind);
        plugin.call(&call, Box::new(host))
    })
    .await
    .map_err(|e| e.to_string())?;
    // A run that outlived its session (a sign-out meanwhile) does nothing more, nor leaves a line
    // in the log the sign-out removed.
    if !state.session.is_current(generation) {
        return Err("the session ended".into());
    }
    // Nor one whose plugin was turned off, removed or approved anew meanwhile: its answer is
    // checked against, and signed with, the approval it ran under.
    let manifest = {
        let inner = lock(&state.plugins.inner);
        inner
            .current(id, install)
            .and_then(|e| e.plugin.as_ref())
            .map(|p| p.manifest.clone())
            .ok_or("the plugin was turned off, removed or changed while it ran")?
    };
    let storage = lock(&kept).take();
    Ok(Ran {
        reply,
        manifest,
        storage,
        turn,
        reads: left.load(Ordering::Relaxed),
        read: std::mem::take(&mut *lock(&read)),
    })
}

/// The time of a call: now, and how far the user's clock is ahead of UTC.
fn now_clock() -> Clock {
    Clock {
        ts: clock::now_mcs(),
        utc_offset_min: utc_offset_min(),
    }
}

/// How far the user's clock is ahead of UTC now.
#[cfg(unix)]
fn utc_offset_min() -> i32 {
    let now = (clock::now_ms() / 1000) as libc::time_t;
    // SAFETY: `localtime_r` reads the time and fills the struct, both this function's own.
    unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&now, &mut tm).is_null() {
            return 0;
        }
        (tm.tm_gmtoff / 60) as i32
    }
}

#[cfg(windows)]
fn utc_offset_min() -> i32 {
    use windows::Win32::System::Time::{GetTimeZoneInformation, TIME_ZONE_INFORMATION};
    let mut zone = TIME_ZONE_INFORMATION::default();
    // SAFETY: the call fills the struct, this function's own.
    let now = unsafe { GetTimeZoneInformation(&raw mut zone) };
    // 1: standard time, 2: daylight time. Minutes to add to the local time for UTC.
    let more = match now {
        1 => zone.StandardBias,
        2 => zone.DaylightBias,
        _ => 0,
    };
    -(zone.Bias + more)
}

/// Opens a plugin's link in the browser once the user agrees in a window that shows all of it; a
/// meeting link opens in the browser too, never straight into a call.
async fn open_link(app: &AppHandle, id: &str, install: u64, generation: u64, name: &str, url: &str) {
    let still = |app: &AppHandle| {
        let state = app.state::<AppState>();
        state.session.is_current(generation)
            && lock(&state.plugins.inner).current(id, install).is_some()
            && still_held(app)
    };
    let allowed = still(app) && {
        let state = app.state::<AppState>();
        let mut inner = lock(&state.plugins.inner);
        within_rate(inner.links.entry(id.to_owned()).or_default(), LINKS_PER_MINUTE)
    };
    if !allowed {
        audit_in(app, generation, id, "open_link", None, "denied");
        return;
    }
    // Checked again for what the window shows: the site by itself, as the browser reads it (an
    // international name in ASCII too), before the whole address, whose path and fragment may
    // name another site.
    let Ok(link) = mostik_plugin_host::checked_link(url) else {
        audit_in(app, generation, id, "open_link", None, "denied");
        return;
    };
    let mut site = link.host.clone();
    if let Some(unicode) = &link.unicode_host {
        site += &t(
            app,
            format!("\n(международное имя, читается как «{unicode}»)"),
            format!("\n(international name, reads as “{unicode}”)"),
        );
    }
    if link.insecure {
        site += &t(
            app,
            "\n⚠ Без шифрования: страница и то, что вы ей отправите, идут открыто".into(),
            "\n⚠ Not encrypted: the page and anything you send to it travel in plain text".into(),
        );
    }
    let title = t(app, "Открыть ссылку?".into(), "Open the link?".into());
    let message = t(
        app,
        format!(
            "Плагин «{name}» просит открыть в браузере сайт\n\n{site}\n\nПолный адрес:\n{}",
            link.url
        ),
        format!(
            "The plugin “{name}” asks to open a site in the browser\n\n{site}\n\nFull address:\n{}",
            link.url
        ),
    );
    // "Do not open" first, where Enter and the default button are: the plugin chooses when the
    // window comes, and a key the user meant for the field must not open the link. Closing the
    // window does not open it either.
    let keep = t(app, "Не открывать".into(), "Do not open".into());
    let open = t(app, "Открыть".into(), "Open".into());
    // One window of the plugins at a time, and not queued behind another: it would come up in its
    // place the moment that one is answered, and take a click meant for it. While another is open,
    // the link is refused.
    let state = app.state::<AppState>();
    let Ok(_one) = state.plugins.lifecycle.try_lock() else {
        audit_in(app, generation, id, "open_link", None, "denied");
        return;
    };
    if !still(app) {
        audit_in(app, generation, id, "open_link", None, "denied");
        return;
    }
    if choose(app, title, message, keep, open).await != Choice::Second {
        audit_in(app, generation, id, "open_link", None, "cancelled");
        return;
    }
    if !still(app) {
        audit_in(app, generation, id, "open_link", None, "denied");
        return;
    }
    let outcome = match super::files::open_external(&link.url) {
        Ok(()) => "ok",
        Err(e) => {
            eprintln!("plugin {id}: open link: {e}");
            "failed"
        }
    };
    audit_in(app, generation, id, "open_link", None, outcome);
}

/// Whether one more event fits into the last minute's `limit`; counts it if so.
fn within_rate(times: &mut VecDeque<Instant>, limit: usize) -> bool {
    let now = Instant::now();
    while times
        .front()
        .is_some_and(|t| now.duration_since(*t) > Duration::from_secs(60))
    {
        times.pop_front();
    }
    if times.len() >= limit {
        return false;
    }
    times.push_back(now);
    true
}

/// What answers a plugin's host calls during one run.
struct PluginHost {
    app: AppHandle,
    id: String,
    permissions: Vec<Permission>,
    /// The session the run began in: after a sign-out every host call is refused.
    generation: u64,
    /// The approval the run began under: once the plugin is turned off, removed or approved
    /// anew, its storage and grants are no longer this run's.
    install: u64,
    /// The plugin's switches and choices when the run began.
    settings: Settings,
    /// The storage, read on the first use.
    storage: Option<PluginStorage>,
    /// How many requests of Telemost the run may still make, and until when it may wait for them.
    budget: reads::Budget,
    /// The agent whose call it is: once it gave up on it or is not let in any more, every host call
    /// is refused.
    agent: Option<ForAgent>,
    /// Of a message's run, the last message of its own chat it reads: those the user wrote since are the
    /// next runs'.
    own_upto: Option<u64>,
    /// Its own chat as the run's first read of it found it: read again, it is the same.
    own_chat: chat::Read,
    /// The storage changed: it goes to `kept` when the run is over.
    dirty: bool,
    /// The changed storage, for the run to write once its answer passed (see `run`).
    kept: Arc<StdMutex<Option<PluginStorage>>>,
    /// Where the requests it did not make are told.
    left: Arc<AtomicU32>,
    /// The chats it got something of.
    read: Arc<StdMutex<BTreeSet<String>>>,
    /// Of a command's run with [`Permission::Here`], the chat and thread it was typed in.
    here: Option<Here>,
}

/// The chat and thread a command was typed in: what a plugin with [`Permission::Here`] may read while it runs.
#[derive(Debug, Clone)]
struct Here {
    /// Telemost's ID of the chat, and the plugin's.
    chat: String,
    seen: String,
    thread: Option<u64>,
}

impl Drop for PluginHost {
    /// The run is over (the sandbox drops its host with the instance): a changed storage is
    /// handed over, not written.
    fn drop(&mut self) {
        self.left.store(self.budget.requests, Ordering::Relaxed);
        if self.dirty {
            *lock(&self.kept) = self.storage.take();
        }
    }
}

/// The storage in the file at `path`: empty when there is none; an error when there is one that does not read,
/// or is not a plugin's storage.
fn storage_at(path: &Path) -> Result<PluginStorage, String> {
    if missing(path) {
        return Ok(PluginStorage::default());
    }
    PluginStorage::from_bytes(&read_bounded(path, MAX_STORAGE_FILE)?)
}

/// Writes plugin `id`'s storage: still in session `generation` and under approval `install`, under
/// the lock sign-out and removal take, and of a run for an agent, while it is let in. `Ok(false)`
/// when they have ended: nothing is written then.
fn save_storage(
    app: &AppHandle,
    id: &str,
    install: u64,
    generation: u64,
    storage: &PluginStorage,
    agent: Option<&ForAgent>,
) -> Result<bool, String> {
    let base = dir(app)?;
    let path = real_plugin_dir(&base, id)?.join(STORAGE);
    let bytes = storage.to_bytes();
    let state = app.state::<AppState>();
    let _files = lock(&state.plugins.files);
    // Under `inner` to the end: turning off takes it, so no write of an approval that has gone
    // lands after. And only while this Mostik still has the plugins (see `plugins_still_held`).
    let inner = lock(&state.plugins.inner);
    if !state.session.is_current(generation) || inner.current(id, install).is_none() || !plugins_still_held(&base) {
        return Ok(false);
    }
    let write = || write_atomic(&path, &bytes).map(|()| true);
    let written = match agent {
        Some(agent) if !inner.call_goes_on(id, install, agent) => Ok(false),
        // The end of its access waits for the write, or comes before it and there is none.
        Some(agent) => state
            .plugins
            .agents
            .while_allowed(agent.number, id, install, generation, write)
            .unwrap_or(Ok(false)),
        None => write(),
    };
    drop(inner);
    written
}

impl PluginHost {
    fn denied(&self, reason: &str) -> HostReply {
        HostReply::Denied { reason: reason.into() }
    }

    /// The plugin's storage, read once a run (under the lock its writers take, within its quota). Why not, when
    /// the run's approval or session ended meanwhile (checked under the lock removal and sign-out take): a run
    /// of an approval gone never reads the data of the one installed since. And when it is there but does not
    /// read: taken for none, the run's next write would be all that is left of it.
    fn storage(&mut self) -> Result<&mut PluginStorage, &'static str> {
        const UNREAD: &str = "the plugin's data cannot be read";
        if self.storage.is_none() {
            let state = self.app.state::<AppState>();
            let _files = lock(&state.plugins.files);
            if !state.session.is_current(self.generation)
                || lock(&state.plugins.inner).current(&self.id, self.install).is_none()
            {
                return Err("the plugin was turned off, removed or changed");
            }
            let storage = dir(&self.app)
                .and_then(|d| real_plugin_dir(&d, &self.id))
                .and_then(|d| storage_at(&d.join(STORAGE)))
                .map_err(|_| UNREAD)?;
            self.storage = Some(storage);
        }
        self.storage.as_mut().ok_or(UNREAD)
    }

    /// Why the run may read no more, when it may not.
    fn spent(&self) -> Option<HostReply> {
        self.budget.spent().map(|why| self.denied(why))
    }

    /// The grants the plugin has now of the chats it names by its IDs for them, each with up to
    /// `limit` messages taken from its budget (never more than is left; what does not reach the
    /// plugin goes back). Checked now, not when the run began: a revoked one stops the reading. A
    /// chat the plugin was not granted is not even known by Telemost's ID, and nothing of what it
    /// sent is logged.
    fn reserve(&self, seen: &[String], limit: u16) -> Option<Vec<Reserved>> {
        let state = self.app.state::<AppState>();
        let mut inner = lock(&state.plugins.inner);
        let now = Instant::now();
        let (generation, install) = (self.generation, self.install);
        let grants = inner.grants.get_mut(&self.id)?;
        let held = |g: &Grant, id: &String| {
            g.right.is_read() && !id.is_empty() && &g.seen_as == id && alive(g, now, generation, install)
        };
        // All of them, or none is touched.
        if !seen.iter().all(|id| grants.iter().any(|g| held(g, id))) {
            return None;
        }
        Some(
            seen.iter()
                .filter_map(|id| {
                    let g = grants.iter_mut().find(|g| held(g, id))?;
                    g.begin_budget(now);
                    let take = MESSAGES_PER_GRANT.saturating_sub(g.read).min(u32::from(limit));
                    g.read += take;
                    Some(Reserved {
                        chat: g.chat.clone(),
                        seen: id.clone(),
                        take,
                        number: g.number,
                        since: g.since,
                    })
                })
                .collect(),
        )
    }

    /// The chats (by Telemost's IDs) whose grants in `reserved` still hold, when the session, the
    /// approval and this Mostik's hold on the plugins do: what came of the others while the page
    /// was on its way does not go to the plugin. And all the chats granted now, for what is inside
    /// the messages.
    fn still(&self, reserved: &[Reserved]) -> (Vec<String>, Vec<String>) {
        let state = self.app.state::<AppState>();
        if !state.session.is_current(self.generation) || !still_held(&self.app) {
            return (vec![], vec![]);
        }
        let inner = lock(&state.plugins.inner);
        if inner.current(&self.id, self.install).is_none() {
            return (vec![], vec![]);
        }
        let held = inner.held(&self.id, self.generation, self.install);
        let live: Vec<&Grant> = held.filter(|g| g.right.is_read()).collect();
        let held = reserved
            .iter()
            .filter(|r| live.iter().any(|g| g.number == r.number))
            .map(|r| r.chat.clone())
            .collect();
        (held, live.iter().map(|g| g.chat.clone()).collect())
    }

    /// The chat a command was typed in, when `seen` names it and `page` is of it or of the thread the command
    /// was typed in ([`Permission::Here`]).
    fn here_of(&self, seen: &str, page: reads::Page) -> Option<Here> {
        let here = self.here.as_ref().filter(|h| h.seen == seen)?;
        match page {
            reads::Page::Thread { parent, .. } if here.thread != Some(parent) => None,
            _ => Some(here.clone()),
        }
    }

    /// A page of the chat a command was typed in: the command is the user's word for it, no grant is needed.
    fn here_page(&mut self, here: Here, page: reads::Page, limit: u16) -> HostReply {
        let (app, budget) = (&self.app, &mut self.budget);
        let read = tauri::async_runtime::block_on(reads::page(app, budget, &here.chat, page, limit));
        let (read, mut more) = match read {
            Ok(read) => read,
            Err(e) => {
                self.log("read", Some(&here.chat), "failed");
                return HostReply::Denied { reason: e };
            }
        };
        let mut messages: Vec<MessageView> = read.into_iter().map(|m| viewed(m, &here.seen, &[]).0).collect();
        let whole = messages.len();
        let after = matches!(page, reads::Page::After(_));
        if after {
            messages.reverse();
        }
        reads::fit(&mut messages);
        if messages.len() < whole {
            more = messages.last().map(|m| m.ts);
        }
        if after {
            messages.reverse();
        }
        lock(&self.read).insert(here.chat.clone());
        self.log("read", Some(&here.chat), "ok");
        HostReply::Messages { messages, more }
    }

    fn read_page(&mut self, seen: String, page: reads::Page, limit: u16) -> HostReply {
        if let Some(denied) = self.spent() {
            return denied;
        }
        if let Some(here) = self.here_of(&seen, page) {
            return self.here_page(here, page, limit.clamp(1, limits::MAX_HISTORY));
        }
        let limit = limit.clamp(1, limits::MAX_HISTORY);
        let Some(reserved) = self.reserve(&[seen], limit) else {
            self.log("read", None, "denied");
            return self.denied("the chat is not granted");
        };
        let Some(r) = reserved.first() else {
            return self.denied("the chat is not granted");
        };
        if r.take == 0 {
            self.log("read", Some(&r.chat), "denied");
            return self.denied("the grant's message budget is spent");
        }
        let (app, take, budget) = (&self.app, r.take as u16, &mut self.budget);
        let read = tauri::async_runtime::block_on(reads::page(app, budget, &r.chat, page, take));
        let (read, mut more) = match read {
            Ok(read) => read,
            Err(e) => {
                self.settle(r, &[]);
                self.log("read", Some(&r.chat), "failed");
                return HostReply::Denied { reason: e };
            }
        };
        let (held, granted) = self.still(&reserved);
        if !held.contains(&r.chat) {
            self.settle(r, &[]);
            self.log("read", Some(&r.chat), "denied");
            return self.denied("the chat is not granted");
        }
        let (mut messages, mut of): (Vec<MessageView>, Vec<BTreeSet<String>>) =
            read.into_iter().map(|m| viewed(m, &r.seen, &granted)).unzip();
        // What fits into one reply, newest first; the rest is not read. Of a page after a time the
        // oldest are what was asked for, so there the newest go.
        let whole = messages.len();
        let after = matches!(page, reads::Page::After(_));
        if after {
            messages.reverse();
            of.reverse();
        }
        reads::fit(&mut messages);
        of.truncate(messages.len());
        lock(&self.read).extend(of.into_iter().flatten().chain([r.chat.clone()]));
        if messages.len() < whole {
            more = messages.last().map(|m| m.ts);
        }
        if after {
            messages.reverse();
        }
        self.settle(r, &messages.iter().map(|m| (m.thread, m.ts)).collect::<Vec<_>>());
        self.log("read", Some(&r.chat), "ok");
        HostReply::Messages { messages, more }
    }

    fn search(&mut self, mut seen: Vec<String>, query: String, limit: u16) -> HostReply {
        // Bounded before anything is made of them: a call may be half a megabyte of IDs or of a query.
        if seen.len() > 4 * limits::MAX_SEARCH_CHATS {
            return self.denied("a search takes a query and 1 to 10 chats");
        }
        let query: String = query.chars().take(4 * limits::MAX_QUERY).collect();
        let mut once = BTreeSet::new();
        seen.retain(|c| once.insert(c.clone()));
        let query = mostik_plugin_api::cleaned(&query, false, limits::MAX_QUERY)
            .trim()
            .to_owned();
        if seen.is_empty() || seen.len() > limits::MAX_SEARCH_CHATS || query.is_empty() {
            return self.denied("a search takes a query and 1 to 10 chats");
        }
        if let Some(denied) = self.spent() {
            return denied;
        }
        let limit = limit.clamp(1, limits::MAX_FOUND);
        let Some(reserved) = self.reserve(&seen, limit) else {
            self.log("search", None, "denied");
            return self.denied("a chat is not granted");
        };
        // A chat whose budget is spent is not searched.
        let (asked, spent): (Vec<&Reserved>, Vec<&Reserved>) = reserved.iter().partition(|r| r.take > 0);
        let mut failed: Vec<String> = spent.iter().map(|r| r.seen.clone()).collect();
        if asked.is_empty() {
            self.log("search", None, "denied");
            return self.denied("the grants' message budgets are spent");
        }
        let chats: Vec<String> = asked.iter().map(|r| r.chat.clone()).collect();
        let most = self.budget.requests.min(READS_PER_SEARCH);
        let mut budget = reads::Budget {
            requests: most,
            ..self.budget.clone()
        };
        let found = tauri::async_runtime::block_on(reads::search(&self.app, &mut budget, &chats, &query));
        self.budget.requests -= most - budget.requests;
        let found = match found {
            Ok(found) => found,
            Err(e) => {
                for r in &asked {
                    self.settle(r, &[]);
                }
                self.log("search", None, "failed");
                return HostReply::Denied { reason: e };
            }
        };
        if let Some(agent) = &self.agent {
            let by = hints::Searched {
                id: self.id.clone(),
                install: self.install,
                generation: self.generation,
                agent: agent.clone(),
            };
            hints::searched(&self.app, by, query, found.orgs);
        }
        let (held, granted) = self.still(&reserved);
        let mut left: BTreeMap<String, (String, u32)> = asked
            .iter()
            .filter(|r| held.contains(&r.chat))
            .map(|r| (r.chat.clone(), (r.seen.clone(), r.take)))
            .collect();
        let mut partial = found.partial;
        let (mut messages, mut of) = (vec![], vec![]);
        for m in found.messages {
            let Some((seen, left)) = left.get_mut(m.chat()) else {
                continue;
            };
            if *left == 0 {
                partial = true;
                continue;
            }
            *left -= 1;
            let seen = seen.clone();
            let (view, read) = viewed(m, &seen, &granted);
            messages.push(view);
            of.push(read);
        }
        let whole = messages.len();
        reads::fit(&mut messages);
        of.truncate(messages.len());
        lock(&self.read).extend(of.into_iter().flatten());
        partial |= messages.len() < whole;
        let name = |chat: &String| asked.iter().find(|r| &r.chat == chat).map(|r| r.seen.clone());
        failed.extend(found.failed.iter().filter_map(name));
        failed.extend(asked.iter().filter(|r| !held.contains(&r.chat)).map(|r| r.seen.clone()));
        failed.sort();
        failed.dedup();
        for r in &asked {
            let given: Vec<access::Seen> = messages
                .iter()
                .filter(|m| m.chat == r.seen)
                .map(|m| (m.thread, m.ts))
                .collect();
            self.settle(r, &given);
            if !given.is_empty() {
                self.log("read", Some(&r.chat), "ok");
            }
        }
        self.log("search", None, "ok");
        HostReply::Found {
            messages,
            failed,
            partial,
        }
    }

    /// A line of the log about this run (see [`audit_in`]).
    fn log(&self, event: &str, chat: Option<&str>, outcome: &str) {
        audit_in(&self.app, self.generation, &self.id, event, chat, outcome);
    }

    /// The chats the plugin may read or write in now, by its IDs for them.
    fn chats(&self) -> HostReply {
        let state = self.app.state::<AppState>();
        // The time of each chat's newest message, as the connection keeps it for read markers: taken before
        // `inner`, and not waited for (a connection being made holds the one, a notification being shown the
        // other). Without it the plugin reads as if all were new.
        let last: BTreeMap<String, Timestamp> = state
            .live
            .try_lock()
            .ok()
            .and_then(|live| live.clone())
            .and_then(|live| {
                let sh = live.shared.try_lock().ok()?;
                Some(sh.last.iter().map(|(chat, (ts, _))| (chat.clone(), *ts)).collect())
            })
            .unwrap_or_default();
        let inner = lock(&state.plugins.inner);
        let chats = inner
            .chats_held(&self.id, self.generation, self.install)
            .into_iter()
            .filter(|h| !h.seen_as.is_empty())
            .map(|h| ChatView {
                id: h.seen_as,
                title: h.title,
                read: h.read,
                write: h.write.is_some(),
                unasked: h.write == Some(ChatRight::Send),
                direct: h.direct,
                // Only of a chat it reads: of one it only writes in, when it is busy is not its business.
                last: last.get(&h.chat).copied().filter(|ts| h.read && *ts > 0),
            })
            .collect();
        HostReply::Chats { chats }
    }

    /// The people in a chat the plugin may read.
    fn members(&mut self, seen: String) -> HostReply {
        // As any read: not in a run that may make none (a welcome), nor past its budget, though the people of
        // a direct chat need no request.
        if let Some(denied) = self.spent() {
            return denied;
        }
        let Some(reserved) = self.reserve(&[seen], 0) else {
            self.log("read", None, "denied");
            return self.denied("the chat is not granted");
        };
        let Some(r) = reserved.first() else {
            return self.denied("the chat is not granted");
        };
        let found = if r.chat.contains('/') {
            let (app, budget) = (&self.app, &mut self.budget);
            tauri::async_runtime::block_on(reads::members(app, budget, &r.chat))
        } else {
            tauri::async_runtime::block_on(two_members(&self.app, &r.chat))
        };
        let (members, more) = match found {
            Ok(found) => found,
            Err(reason) => {
                self.log("read", Some(&r.chat), "failed");
                return HostReply::Denied { reason };
            }
        };
        if !self.still(&reserved).0.contains(&r.chat) {
            self.log("read", Some(&r.chat), "denied");
            return self.denied("the chat is not granted");
        }
        lock(&self.read).insert(r.chat.clone());
        self.log("read", Some(&r.chat), "ok");
        HostReply::Members { members, more }
    }

    /// A part of the text of file `file` of message `ts` (of the thread under `thread`) of a chat the plugin
    /// may read. Finding the message again takes one of the grant's budget, given back when nothing is read.
    fn read_file(
        &mut self,
        seen: String,
        thread: Option<u64>,
        ts: u64,
        file: u16,
        offset: u32,
        limit: u32,
    ) -> HostReply {
        if let Some(denied) = self.spent() {
            return denied;
        }
        let Some(reserved) = self.reserve(&[seen], 1) else {
            self.log("file", None, "denied");
            return self.denied("the chat is not granted");
        };
        let Some(r) = reserved.first() else {
            return self.denied("the chat is not granted");
        };
        if r.take == 0 {
            self.log("file", Some(&r.chat), "denied");
            return self.denied("the grant's message budget is spent");
        }
        let (app, budget, install) = (&self.app, &mut self.budget, self.install);
        let at = reads::FileAt {
            chat: &r.chat,
            thread,
            ts,
            index: usize::from(file),
        };
        let read = tauri::async_runtime::block_on(reads::file(app, budget, install, at));
        // What was said of the message or its file is said only while the access holds.
        let (held, _) = self.still(&reserved);
        if !held.contains(&r.chat) {
            self.settle(r, &[]);
            self.log("file", Some(&r.chat), "denied");
            return self.denied("the chat is not granted");
        }
        let read = match read {
            Ok(read) => read,
            Err(e) => {
                // A message read is read, whatever its file: as a page of it would have been.
                if e.looked {
                    lock(&self.read).insert(r.chat.clone());
                    self.settle(r, &[(thread, ts)]);
                } else {
                    self.settle(r, &[]);
                }
                self.log("file", Some(&r.chat), "failed");
                return HostReply::Denied { reason: e.reason };
            }
        };
        lock(&self.read).insert(r.chat.clone());
        self.settle(r, &[(thread, ts)]);
        self.log("file", Some(&r.chat), "ok");
        let (start, limit) = (offset as usize, limit.clamp(1, limits::MAX_FILE_TEXT) as usize);
        let text: String = read.text.text.chars().skip(start).take(limit).collect();
        let end = start.saturating_add(text.chars().count());
        let length = read.text.length;
        HostReply::File {
            name: read.name,
            size: read.size,
            length: u32::try_from(length).unwrap_or(u32::MAX),
            text,
            more: (end < length).then(|| u32::try_from(end).unwrap_or(u32::MAX)),
        }
    }

    /// Ends a read of `r`, which gave the plugin the messages `got` ([`Grant::settle`]).
    fn settle(&self, r: &Reserved, got: &[access::Seen]) {
        let state = self.app.state::<AppState>();
        let mut inner = lock(&state.plugins.inner);
        if let Some(g) = inner.grants.get_mut(&self.id).and_then(|grants| {
            grants
                .iter_mut()
                .find(|g| g.number == r.number && g.generation == self.generation && g.install == self.install)
        }) {
            g.settle(r.take, r.since, got, Instant::now());
        }
    }
}

/// Message `m` as the plugin sees it, its chat as `seen`, with what is inside of the chats `granted`; and the
/// chats (by Telemost's IDs) that is of.
fn viewed(m: reads::Read, seen: &str, granted: &[String]) -> (MessageView, BTreeSet<String>) {
    let of = std::cell::RefCell::new(BTreeSet::from([m.chat().to_owned()]));
    let view = m.into_view(seen, |origin| {
        let from = granted.iter().find(|g| reads::of_chat(origin, g));
        of.borrow_mut().extend(from.cloned());
        from.is_some()
    });
    (view, of.into_inner())
}

/// The two people of direct chat `chat`, or the user alone.
async fn two_members(app: &AppHandle, chat: &str) -> Result<(Vec<MemberView>, bool), String> {
    let live = live(&app.state::<AppState>()).await?;
    reads::own_chat(&live, chat)?;
    let sh = live.shared.lock().map_err(|e| e.to_string())?;
    let mut ids: Vec<&str> = chat.split('_').collect();
    ids.dedup();
    let member = |id: &str| MemberView {
        name: one_line(sh.names.get(id).map_or("", String::as_str), 128),
        admin: false,
        me: id == live.me.0,
    };
    Ok((ids.into_iter().map(member).collect(), false))
}

/// A chat a read is for, and the messages taken from its grant's budget for it.
struct Reserved {
    chat: String,
    seen: String,
    take: u32,
    /// The grant's number.
    number: u64,
    /// When the budget they were taken from began ([`Grant::since`]).
    since: Instant,
}

impl mostik_plugin_host::Host for PluginHost {
    fn call(&mut self, call: HostCall) -> HostReply {
        if let Some(why) = stopped(&self.app, &self.id, self.install, self.generation, self.agent.as_ref()) {
            return self.denied(why);
        }
        let need = |p: Permission| self.permissions.contains(&p);
        match call {
            HostCall::StorageGet { key } => {
                if !need(Permission::Storage) {
                    return self.denied("no storage permission");
                }
                match self.storage() {
                    Ok(s) => HostReply::Value {
                        value: s.get(&key).map(str::to_owned),
                    },
                    Err(why) => self.denied(why),
                }
            }
            HostCall::StorageKeys => {
                if !need(Permission::Storage) {
                    return self.denied("no storage permission");
                }
                match self.storage() {
                    Ok(s) => HostReply::Keys { keys: s.keys() },
                    Err(why) => self.denied(why),
                }
            }
            HostCall::StorageSet { key, value } => {
                if !need(Permission::Storage) {
                    return self.denied("no storage permission");
                }
                // Kept in memory and written once when the run is over (`save_storage`): a run
                // that sets many values writes the file once, not once a value.
                let storage = match self.storage() {
                    Ok(storage) => storage,
                    Err(why) => return self.denied(why),
                };
                // Only a change is written (and logged).
                match storage.set(&key, value.as_deref()) {
                    Ok(changed) => self.dirty |= changed,
                    Err(reason) => return HostReply::Denied { reason },
                }
                HostReply::Done
            }
            HostCall::ReadHistory {
                chat,
                before,
                after,
                limit,
            } => {
                let here = self.here_of(&chat, reads::Page::Before(None)).is_some();
                if !need(Permission::ReadChats) && !here {
                    return self.denied("no read_chats permission");
                }
                let page = match (before, after) {
                    (Some(_), Some(_)) => return self.denied("either before or after"),
                    (before, None) => reads::Page::Before(before),
                    (None, Some(after)) => reads::Page::After(after),
                };
                self.read_page(chat, page, limit)
            }
            HostCall::ReadThread {
                chat,
                thread,
                before,
                limit,
            } => {
                let here = self
                    .here_of(&chat, reads::Page::Thread { parent: thread, before })
                    .is_some();
                if !need(Permission::ReadChats) && !here {
                    return self.denied("no read_chats permission");
                }
                let page = reads::Page::Thread { parent: thread, before };
                self.read_page(chat, page, limit)
            }
            HostCall::Search { chats, query, limit } => {
                if !need(Permission::ReadChats) {
                    return self.denied("no read_chats permission");
                }
                self.search(chats, query, limit)
            }
            HostCall::Chats => {
                if !need(Permission::ReadChats) && !need(Permission::SendMessages) {
                    return self.denied("no read_chats or send_messages permission");
                }
                self.chats()
            }
            HostCall::Members { chat } => {
                if !need(Permission::ReadChats) {
                    return self.denied("no read_chats permission");
                }
                self.members(chat)
            }
            HostCall::ReadFile {
                chat,
                thread,
                ts,
                file,
                offset,
                limit,
            } => {
                if !need(Permission::ReadChats) || !need(Permission::ReadFiles) {
                    return self.denied("no read_files permission");
                }
                self.read_file(chat, thread, ts, file, offset, limit)
            }
            HostCall::Log { message } => {
                if cfg!(debug_assertions) {
                    eprintln!(
                        "plugin {}: {}",
                        self.id,
                        mostik_plugin_api::cleaned(&message, false, 500)
                    );
                }
                HostReply::Done
            }
            HostCall::Settings => HostReply::Settings {
                values: self.settings.switches.clone(),
                choices: self.settings.choices.clone(),
            },
            HostCall::OwnChat { before, limit } => {
                if !need(Permission::Chat) {
                    return self.denied("no chat permission");
                }
                chat::history(
                    &self.app,
                    (&self.id, self.install, self.generation),
                    &mut self.own_chat,
                    self.own_upto,
                    before,
                    limit,
                )
            }
        }
    }
}

/// Why `text` is not to go out as the user's own words, beyond what the sandbox's crate checks
/// (`mostik_plugin_host::checked_effects`).
/// Why an AI agent's answer may not be put in a message field ([`talk`]): it is cleaned of hidden
/// characters already, but a mention by ID would notify people, and a link written to hide its address, or
/// a site's name that passes for another, would go out in the user's name. Its markup and spacing are an
/// agent's, so they are not held to a plugin's draft rules.
pub(super) fn answer_draft_problem(app: &AppHandle, text: &str) -> Option<String> {
    let (ru, en) = if text.chars().count() > limits::MAX_DRAFT {
        (
            format!("длиннее {} символов", limits::MAX_DRAFT),
            format!("over {} characters", limits::MAX_DRAFT),
        )
    } else if !mostik_core::markup::mentioned_ids(text).is_empty() {
        ("упоминание по ID".into(), "a mention by ID".into())
    } else if has_link_markup(text) {
        (
            "ссылка с подписью вместо адреса".into(),
            "a link with a caption in place of its address".into(),
        )
    } else if draft_links_problem(text).is_some() {
        (
            "ссылка на сайт, чьё имя похоже на другое".into(),
            "a link to a site whose name passes for another".into(),
        )
    } else {
        return None;
    };
    Some(t(app, ru, en))
}

/// Whether `text` has a link written as `[caption](address)` that a message shows by its caption: one in
/// code, or brackets that make no link (`handlers[i](x)`), is no such link.
fn has_link_markup(text: &str) -> bool {
    use mostik_core::markup::{EditSpan, Mark};
    fn any(text: &str, depth: usize) -> bool {
        mostik_core::markup::edit_spans(text).iter().any(|span| match span {
            EditSpan::Marked { kind: Mark::Link, .. } => true,
            EditSpan::Marked { kind, inner, .. }
                if depth < 4 && matches!(kind, Mark::Bold | Mark::Italic | Mark::Strike | Mark::Underline) =>
            {
                any(inner, depth + 1)
            }
            _ => false,
        })
    }
    any(text, 0)
}

fn own_words_problem(text: &str) -> Option<String> {
    if hidden_markup(text) {
        return Some("markup that shows the same as other markup or nothing".into());
    }
    // `@<id>` shows as hex in the field and as a person's name in the feed, notifying them:
    // a plugin never learns IDs, so it has none to write.
    if !mostik_core::markup::mentioned_ids(text).is_empty() {
        return Some("a mention by ID".into());
    }
    if let Some(problem) = draft_links_problem(text) {
        return Some(format!("a link: {problem}"));
    }
    hidden_spacing(text).then(|| {
        "spaces that show next to nothing (two in a row, a tab, a space at a line's start) outside code".into()
    })
}

/// Whether a draft has markup that shows the same as other markup or none: its markers are hidden
/// in the field and the feed, so which of the ways is written could carry bits unseen. Bold,
/// italic, struck or underlined text of spaces only or with a space at its edge; two such pieces of
/// one kind next to each other (`**a****b**`), or bold or italic ones apart by spaces only
/// (`**a** **b**`, shown as `**a b**`); a code block not written as "```", a line break, the code,
/// a line break, "```" and a line break (or the end), at the start of a line.
fn hidden_markup(text: &str) -> bool {
    hidden_markup_in(text, 0)
}

/// [`hidden_markup`] of `text` inside `depth` styles: the inside of a style is looked at as a text of
/// its own (`**__a____b__**`). Each style once at most: one never holds itself.
fn hidden_markup_in(text: &str, depth: usize) -> bool {
    use mostik_core::markup::{EditSpan, Mark};
    let styled = |k: &Mark| matches!(k, Mark::Bold | Mark::Italic | Mark::Strike | Mark::Underline);
    let spans = mostik_core::markup::edit_spans(text);
    let mut at = 0;
    for (i, span) in spans.iter().enumerate() {
        let (len, hides) = match span {
            EditSpan::Plain(p) => {
                // Spaces only between two bold or two italic pieces.
                let between = matches!(
                    (i.checked_sub(1).map(|j| &spans[j]), spans.get(i + 1)),
                    (Some(EditSpan::Marked { kind: a, .. }), Some(EditSpan::Marked { kind: b, .. }))
                        if a == b && matches!(a, Mark::Bold | Mark::Italic)
                );
                (p.len(), between && p.chars().all(|c| c == ' ' || c == '\t'))
            }
            EditSpan::Marked {
                kind,
                open,
                inner,
                close,
            } => {
                let len = open.len() + inner.len() + close.len();
                let hides = if styled(kind) {
                    let next_same = matches!(spans.get(i + 1), Some(EditSpan::Marked { kind: k, .. }) if k == kind);
                    inner.trim().is_empty()
                        || inner.trim() != *inner
                        || next_same
                        || (depth < 4 && inner.len() < text.len() && hidden_markup_in(inner, depth + 1))
                } else if *kind == Mark::CodeBlock {
                    let line_start = at == 0 || text[..at].ends_with('\n');
                    let end = at + len == text.len();
                    // Blank lines around a block go in the feed: how many there were could carry bits.
                    let blank_around = text[..at].ends_with("\n\n") || text[at + len..].starts_with('\n');
                    !line_start
                        || blank_around
                        || *open != "```\n"
                        || !(*close == "\n```\n" || (end && *close == "\n```"))
                } else {
                    false
                };
                (len, hides)
            }
        };
        if hides {
            return true;
        }
        at += len;
    }
    false
}

/// Whether a draft has, outside code, spacing that shows next to nothing: two spaces in a row, a
/// tab, a space at the start of a line. One space or two between words is a few pixels apart: the
/// choice could carry bits unseen. In code (monospaced) they show and stay.
fn hidden_spacing(text: &str) -> bool {
    let outside = outside_code(text);
    outside.contains("  ") || outside.contains('\t') || outside.lines().any(|l| l.starts_with(' '))
}

/// Why a link a draft shows (a bare `http(s)://` address, outside code) is not to go out: a site's
/// name written to pass for another (`аррӏе.com`), as for a link a plugin opens.
fn draft_links_problem(text: &str) -> Option<String> {
    // The whole word an address starts, outside code: another client or the browser may take it
    // past where this app ends a link (`"`, `<`, `>`), so no `@`, `\` or `%` up to its path.
    let cut = outside_code(text).split_whitespace().any(|word| {
        let lower = word.to_ascii_lowercase();
        ["http://", "https://"].iter().any(|scheme| {
            lower.find(scheme).is_some_and(|at| {
                let rest = &word[at + scheme.len()..];
                rest.split(['/', '?', '#'])
                    .next()
                    .unwrap_or(rest)
                    .contains(['@', '\\', '%'])
            })
        })
    });
    if cut {
        return Some("a link whose site is not the one it starts with".into());
    }
    use mostik_core::markup::{EditSpan, Mark};
    mostik_core::markup::edit_spans(text)
        .iter()
        .find_map(|span| match span {
            EditSpan::Marked {
                kind: Mark::Url, inner, ..
            } => mostik_plugin_host::draft_link_problem(inner),
            EditSpan::Marked {
                kind: Mark::Bold | Mark::Italic | Mark::Strike | Mark::Underline,
                inner,
                ..
            } if inner.len() < text.len() => draft_links_problem(inner),
            // Outside links and code: no `://` the message would not show as a link (another
            // client may), nor a site's name without one written to pass for another.
            EditSpan::Plain(plain) => {
                if plain.contains("://") {
                    return Some("an address the message would not show as a link".into());
                }
                // Each run of what a site's name is made of (letters with their marks, digits, `.`
                // and `-`), and what reads as a sign in an address (`ノ`, `。`): what stands around
                // it (`Сайт:`, `,`, a port, the name before an `@`) is no part of it.
                plain
                    .split(|c: char| {
                        !(c.is_alphanumeric()
                            || mostik_plugin_api::combining(c)
                            || mostik_plugin_api::delimiter_like(c)
                            || c == '.'
                            || c == '-')
                    })
                    .find_map(bare_site_problem)
            }
            _ => None,
        })
}

/// Why a word that reads as a site's name with no `http(s)://` (`аррӏе.com/login`) is not to go
/// out: its name passes for another. Only a word with a letter outside ASCII and a Latin top level:
/// Russian text with dots (`т.е.`) is no address. Under any top level one with what reads as a sign
/// in an address (`example.ruノlogin.evil.рф`).
fn bare_site_problem(name: &str) -> Option<String> {
    // The full stops an address reads as `.` part it as `.` does; at its edges they end a sentence.
    let dots = ['.', '\u{3002}', '\u{FF61}', '\u{FF0E}'];
    let host = name.trim_matches(|c| dots.contains(&c) || c == '-' || mostik_plugin_api::delimiter_like(c));
    let top = host.rsplit(dots).next().unwrap_or_default();
    let latin_top = top.len() >= 2 && top.chars().all(|c| c.is_ascii_alphabetic());
    // A sign inside a name with letters (not in `2.5·10`).
    let signed = host.chars().any(mostik_plugin_api::delimiter_like) && host.chars().any(char::is_alphabetic);
    if !host.contains(dots) || !(latin_top || signed) || host.is_ascii() {
        return None;
    }
    mostik_plugin_host::draft_link_problem(&format!("https://{host}/"))
}

/// `text` with the code in it (inline, blocks, also inside bold and the like) as `x`: what is shown
/// in the proportional font. A code block shows on lines of its own: what follows it starts a new
/// line (a space there would be dropped, as at any line's start).
fn outside_code(text: &str) -> String {
    without_code(text, "x")
}

/// `text` with `sign` in place of the code in it.
fn without_code(text: &str, sign: &str) -> String {
    use mostik_core::markup::{EditSpan, Mark};
    mostik_core::markup::edit_spans(text)
        .iter()
        .map(|span| match span {
            EditSpan::Marked { kind: Mark::Code, .. } => sign.to_owned(),
            EditSpan::Marked {
                kind: Mark::CodeBlock,
                open,
                close,
                ..
            } => format!("\n{open}{sign}{close}\n"),
            // Styles hold text that may hold code; a link (bare or with a caption) is its own
            // text: read again, it would give the same link, forever. And only something shorter
            // is read again.
            EditSpan::Marked {
                kind: Mark::Bold | Mark::Italic | Mark::Strike | Mark::Underline,
                open,
                inner,
                close,
            } if inner.len() < text.len() => format!("{open}{}{close}", without_code(inner, sign)),
            EditSpan::Marked { open, inner, close, .. } => format!("{open}{inner}{close}"),
            EditSpan::Plain(p) => (*p).to_owned(),
        })
        .collect()
}

/// Something in `chat` is new, edited or gone: what plugins read of it is read anew.
pub(super) fn note_change(app: &AppHandle, chat: &str) {
    app.state::<AppState>().plugins.kept.changed(chat);
}

/// The connection ended: what changes from now on is not heard of.
pub(super) fn note_closed(app: &AppHandle) {
    let state = app.state::<AppState>();
    state.plugins.kept.clear();
    state.plugins.heard.gap();
}

/// Connected anew: what was written before, also after a wait while there was no connection, was not heard.
pub(super) fn note_connected(app: &AppHandle) {
    app.state::<AppState>().plugins.heard.gap();
}

/// Plugins make no requests for as long as Telemost wants none of the app's: kept over a restart.
pub fn watch_throttle(app: &AppHandle) {
    let app = app.clone();
    mostik_yandex::web::on_throttled(move |left| {
        // Only where plugins would ask: a user without them gets no files and no waits for it. Off the
        // worker that met the refusal: the lock and the file may take a while.
        let state = app.state::<AppState>();
        if state.plugins.safe_mode || lock(&state.plugins.inner).plugins.is_empty() {
            return;
        }
        let app = app.clone();
        tauri::async_runtime::spawn_blocking(move || {
            if let Ok(dir) = dir(&app)
                && still_held(&app)
            {
                app.state::<AppState>().plugins.gate.hold(&dir, left);
            }
        });
    });
}

/// Whether a plugin may be given chats by sections of the sidebar, so that the folders are needed for it.
pub(super) fn may_have_sections(app: &AppHandle) -> bool {
    let state = app.state::<AppState>();
    let may = |p: &Permission| matches!(p, Permission::ReadChats | Permission::SendMessages);
    !state.plugins.safe_mode
        && lock(&state.plugins.inner)
            .plugins
            .iter()
            .any(|e| e.record.permissions.iter().any(may))
}

/// The chat the user left or was removed from: no plugin reads it any more.
pub(super) fn forget_chat(app: &AppHandle, chat: &str) {
    app.state::<AppState>().plugins.departed.note_chat(chat);
    keep_chats(app, None, |c| c != chat);
}

/// Ends the grants of chats that are not the user's any more (left on another device while this
/// one was offline): only chats `known` keeps stay granted. With `generation`, only that session's
/// grants are looked at (a connection of an ended session changes nothing of the next one's).
pub(super) fn keep_chats(app: &AppHandle, generation: Option<u64>, known: impl Fn(&str) -> bool) {
    let state = app.state::<AppState>();
    state.plugins.kept.clear();
    let ended = {
        let mut inner = lock(&state.plugins.inner);
        inner.left += 1;
        let mut ended = false;
        for grants in inner.grants.values_mut() {
            let before = grants.len();
            grants.retain(|g| generation.is_some_and(|n| g.generation != n) || known(&g.chat));
            ended |= grants.len() != before;
        }
        for s in inner.sections.values_mut().flatten() {
            if generation.is_none_or(|n| s.generation == n) {
                s.chats.retain(|c| known(c));
                s.pending.retain(|c| {
                    let stays = known(c);
                    if !stays {
                        state.plugins.departed.note_chat(c);
                    }
                    stays
                });
            }
        }
        // Of a connection, once the account is known to be theirs (see `restore_grants`).
        if generation.is_none() {
            let mut gone = Vec::new();
            for e in &mut inner.plugins {
                let r = &mut e.record;
                let before = r.granted.len();
                r.granted.retain(|g| known(&g.chat));
                let mut left = r.granted.len() != before;
                for s in &mut r.sections {
                    let before = s.chats.len();
                    s.chats.retain(|c| known(c));
                    left |= s.chats.len() != before;
                }
                if left {
                    gone.push(r.id.clone());
                }
            }
            drop(inner);
            ended |= !gone.is_empty();
            save_ended_later(app, gone);
        }
        ended
    };
    if ended {
        changed(app);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_rate_is_bounded() {
        let mut times = VecDeque::new();
        for _ in 0..3 {
            assert!(within_rate(&mut times, 3));
        }
        assert!(!within_rate(&mut times, 3));
    }

    #[test]
    fn texts_lose_hidden_characters() {
        assert_eq!(clean("a\u{202E}b\nc\u{E0041}", 100), "ab\nc");
        assert_eq!(clean("абвгд", 3), "абв");
    }

    #[test]
    fn a_text_past_the_limit_says_it_was_cut() {
        let (text, cut) = clean_cut(&"я".repeat(MAX_MESSAGE_TEXT), MAX_MESSAGE_TEXT);
        assert_eq!((text.chars().count(), cut), (MAX_MESSAGE_TEXT, false));
        let (text, cut) = clean_cut(&"я".repeat(MAX_MESSAGE_TEXT + 1), MAX_MESSAGE_TEXT);
        assert_eq!((text.chars().count(), cut), (MAX_MESSAGE_TEXT, true));
        // Hidden characters are not text: dropping them cuts nothing.
        let (text, cut) = clean_cut(&format!("{}\u{202E}", "я".repeat(MAX_MESSAGE_TEXT)), MAX_MESSAGE_TEXT);
        assert_eq!((text.chars().count(), cut), (MAX_MESSAGE_TEXT, false));
    }

    #[test]
    fn a_name_is_one_line() {
        assert_eq!(
            one_line("Anna\n[12:01] Director:\tno", 100),
            "Anna [12:01] Director: no"
        );
    }

    #[test]
    fn the_tools_that_send_are_named_in_their_warning() {
        let of = |tools: &str| {
            let m: Manifest = serde_json::from_str(&format!(
                r#"{{"id":"org.example.x","name":"X","version":"1","description":"",
                    "permissions":["tools","send_messages"],"tools":[{tools}]}}"#
            ))
            .unwrap();
            m.validate().unwrap();
            consent_warnings(Lang::En, &m)
        };
        // In the warning itself, not a line of its own without ⚠.
        let named = of(
            r#"{"name":"send","title":"Send","description":"Sends","writes":"message"},
                          {"name":"find","title":"Find","description":"Finds"}"#,
        );
        assert!(named.iter().all(|w| w.starts_with('⚠')), "{named:?}");
        assert!(
            named
                .iter()
                .any(|w| w.starts_with("⚠ An agent writes") && w.ends_with(" Tools that may send: send."))
        );
        // None sends: no list to name.
        let none = of(r#"{"name":"find","title":"Find","description":"Finds"}"#);
        assert!(
            none.iter()
                .all(|w| w.starts_with('⚠') && !w.contains("Tools that may send")),
            "{none:?}"
        );
    }

    #[test]
    fn a_tool_turned_off_is_not_there() {
        let m: Manifest = serde_json::from_str(
            r#"{"id":"org.example.x","name":"X","version":"1","description":"","permissions":["tools"],
                "settings":[{"id":"deep","title":"Deep reading"}],
                "tools":[{"name":"find","title":"Find","description":"Finds","params":[
                            {"name":"q","description":"What","required":true,"kind":{"type":"text"}}]},
                         {"name":"read","title":"Read","description":"Reads","when":"deep"}],
                "prompts":[{"name":"find","title":"Ask","description":"Asks","text":"Do it"}]}"#,
        )
        .unwrap();
        m.validate().unwrap();
        let record: Record = serde_json::from_str(
            r#"{"id":"org.example.x","sha256":"00","permissions":["tools"],"enabled":true,"installedMs":1}"#,
        )
        .unwrap();
        // Off until its switch is on, and the user is told which.
        let names = |r: &Record| tools_left(&m, r).iter().map(|t| t.name.clone()).collect::<Vec<_>>();
        assert_eq!(names(&record), ["find"]);
        let shown = tools_shown(&m, &record);
        assert_eq!(
            shown.iter().map(|t| t.key.as_str()).collect::<Vec<_>>(),
            ["find", "read", "prompt:find"]
        );
        assert_eq!(shown[1].waits_for.as_deref(), Some("Deep reading"));
        assert!(shown[0].there() && !shown[1].there() && shown[2].there() && shown[2].is_prompt());
        assert_eq!((shown[2].name(), shown[2].text.as_deref()), ("find", Some("Do it")));
        assert!(shown[0].params[0].required);
        // A tool and a prompt of one name are turned off each by itself.
        let off = Record {
            settings: BTreeMap::from([("deep".to_owned(), true)]),
            tools_off: BTreeSet::from(["find".to_owned()]),
            ..record.clone()
        };
        assert_eq!(names(&off), ["read"]);
        assert_eq!(prompts_left(&m, &off).len(), 1);
        assert!(!tools_shown(&m, &off)[0].on);
        let off = Record {
            tools_off: BTreeSet::from(["prompt:find".to_owned()]),
            ..record
        };
        assert_eq!((names(&off).len(), prompts_left(&m, &off).len()), (1, 0));
        // What agents are told is compared with what was approved.
        let mut other = m.clone();
        assert_eq!(tools_sha(&[&m, &m]), tools_sha(&[&other]));
        other.prompts[0].text = "Do another thing".into();
        assert_ne!(tools_sha(&[&m]), tools_sha(&[&other]));
        // In any language.
        assert_ne!(tools_sha(&[&m, &m]), tools_sha(&[&m, &other]));
        other.tools.clear();
        other.prompts.clear();
        assert_eq!(tools_sha(&[&other]), None);
    }

    #[test]
    fn an_update_says_when_it_starts_or_stops_reading_all_chats() {
        let manifest = |permissions: &str| -> Manifest {
            serde_json::from_str(&format!(
                r#"{{"id":"org.example.x","name":"X","version":"1.1","description":"","permissions":[{permissions}]}}"#
            ))
            .unwrap()
        };
        let record = |permissions: &str| -> Record {
            serde_json::from_str(&format!(
                r#"{{"id":"org.example.x","sha256":"00","permissions":[{permissions}],"enabled":true,
                    "installedMs":1,"name":"X","version":"1.0","publisher":"key"}}"#
            ))
            .unwrap()
        };
        let text = |m: &Manifest, old: &Record| {
            update_text(
                Lang::En,
                (m, "ab".repeat(32).as_str(), None),
                Some("key"),
                old,
                Replaces::Update,
            )
        };
        let (closed, open) = (r#""read_chats","drafts""#, r#""read_chats","drafts","open_links""#);
        assert!(text(&manifest(closed), &record(open)).contains("⚠ The new version reads all your chats"));
        assert!(text(&manifest(open), &record(closed)).contains("⚠ Reading all chats ends"));
        let same = text(&manifest(closed), &record(closed));
        assert!(
            !same.contains("all your chats") && !same.contains("Reading all chats"),
            "{same}"
        );
        // Reading comes new: its line says all chats.
        let new = text(&manifest(closed), &record(r#""drafts""#));
        assert!(
            new.contains("• read all your chats, those you are added to later too"),
            "{new}"
        );
        assert!(!new.contains("⚠ The new version reads all your chats"), "{new}");
    }

    #[test]
    fn an_update_says_what_changes() {
        let m: Manifest = serde_json::from_str(
            r#"{"id":"org.example.x","name":"X","version":"1.1","description":"",
                "permissions":["commands","storage","read_chats","tools","read_files"],
                "tools":[{"name":"find","title":"Find","description":"Finds"}]}"#,
        )
        .unwrap();
        let old: Record = serde_json::from_str(
            r#"{"id":"org.example.x","sha256":"00","permissions":["commands","read_chats","tools","drafts"],
                "enabled":false,"installedMs":1,"name":"X","version":"1.0","publisher":"key"}"#,
        )
        .unwrap();
        let text = |lang| {
            update_text(
                lang,
                (&m, "ab".repeat(32).as_str(), Some("t".into())),
                Some("key"),
                &old,
                Replaces::Update,
            )
        };
        let en = text(Lang::En);
        let groups: Vec<&str> = en.split("\n\n").collect();
        assert!(
            groups[0].starts_with("“X”: v1.1 replaces v1.0.\n⚠ The plugin is off now"),
            "{en}"
        );
        // What is new, with the warnings only it brings.
        assert!(
            groups[1].starts_with("New permissions:\n• store its own data\n• read text files"),
            "{en}"
        );
        assert!(groups[1].contains("of the files in them"), "{en}");
        assert!(!groups[1].contains("become instructions"), "{en}");
        assert_eq!(
            groups[2],
            "Unchanged: slash commands, reading chats, answers to AI agents.\nNo longer needed: drafts."
        );
        assert!(
            groups[3].starts_with("⚠ The AI agent tools or prompts have changed.")
                && groups[3].contains("same publisher")
        );
        assert_eq!(groups[4], format!("ID: org.example.x\nSHA-256: {}…", "ab".repeat(16)));
        assert!(text(Lang::Ru).starts_with("«X»: v1.1 вместо v1.0."));
        assert!(!en.contains(['→', '←', '—']));
    }

    /// A module file that is gone, alone or with its directory, is said so in the language of the
    /// interface, without the system's own words.
    #[test]
    fn a_missing_module_is_said_in_words() {
        let dir = std::env::temp_dir().join(format!("mostik-no-module-test-{}", std::process::id()));
        let record: Record = serde_json::from_str(
            r#"{"id":"org.example.x","sha256":"00","permissions":[],"enabled":true,"installedMs":1,"name":"X",
                "version":"1.0"}"#,
        )
        .unwrap();
        let problem = |lang| {
            let entry = load_entry(&Runtime::default(), &dir, record.clone(), lang);
            assert!(!entry.record.enabled && entry.plugin.is_none());
            entry.problem.unwrap()
        };
        let ru = "файл модуля не найден: установите плагин заново";
        assert_eq!(problem(Lang::Ru), ru);
        std::fs::create_dir_all(plugin_dir(&dir, &record.id)).unwrap();
        assert_eq!(problem(Lang::Ru), ru);
        assert_eq!(
            problem(Lang::En),
            "the module file is missing: install the plugin again"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Installing the same version over a plugin whose module is broken is a repair: no change of
    /// version is told, the rest is as for an update.
    #[test]
    fn the_same_version_over_a_broken_plugin_is_a_repair() {
        let m: Manifest = serde_json::from_str(
            r#"{"id":"org.example.x","name":"X","version":"0.1.0","description":"","permissions":["commands"]}"#,
        )
        .unwrap();
        let old: Record = serde_json::from_str(
            r#"{"id":"org.example.x","sha256":"00","permissions":["commands"],"enabled":false,"installedMs":1,
                "name":"X","version":"0.1.0"}"#,
        )
        .unwrap();
        assert_eq!(Replaces::of(&old, false, "0.1.0"), Replaces::Repair);
        assert_eq!(Replaces::of(&old, false, "0.1.1"), Replaces::Update);
        assert_eq!(Replaces::of(&old, true, "0.1.0"), Replaces::Update);
        let sha = "ab".repeat(32);
        let text = |lang, how| update_text(lang, (&m, sha.as_str(), None), None, &old, how);
        let ru = text(Lang::Ru, Replaces::Repair);
        assert!(ru.starts_with("⚠ Плагин сейчас выключен, починка его включит."), "{ru}");
        assert!(!ru.contains("вместо") && !ru.contains("обновление"), "{ru}");
        let en = text(Lang::En, Replaces::Repair);
        assert!(
            en.starts_with("⚠ The plugin is off now, and the repair turns it on."),
            "{en}"
        );
        assert!(!en.contains("replaces"), "{en}");
        assert!(text(Lang::Ru, Replaces::Update).starts_with("«X»: v0.1.0 вместо v0.1.0."));
    }

    #[test]
    fn a_changed_module_does_not_run() {
        let wasm_path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../target/wasm32-unknown-unknown/release/mostik_plugin_hello.wasm"
        );
        let Ok(wasm) = std::fs::read(wasm_path) else {
            eprintln!("the example plugin is not built: skipped");
            return;
        };
        let dir = std::env::temp_dir().join(format!("mostik-plugins-test-{}", std::process::id()));
        let id = "org.example.hello";
        std::fs::create_dir_all(plugin_dir(&dir, id)).unwrap();
        std::fs::write(plugin_dir(&dir, id).join(MODULE), &wasm).unwrap();
        let runtime = Runtime::default();
        let sha = runtime.load(&wasm).unwrap().sha256;
        let approved = Record {
            id: id.into(),
            sha256: sha.clone(),
            permissions: runtime.load(&wasm).unwrap().manifest.permissions,
            enabled: true,
            name: String::new(),
            version: String::new(),
            description: String::new(),
            commands: vec![CommandDecl {
                name: "approved".into(),
                description: String::new(),
                usage: String::new(),
                when: None,
            }],
            message_actions: vec![],
            texts: BTreeMap::new(),
            granted: vec![],
            sections: vec![],
            prefix: None,
            settings: BTreeMap::new(),
            choices: BTreeMap::new(),
            tools_off: BTreeSet::new(),
            tools_sha: None,
            agent_names: vec![],
            icon: None,
            publisher: None,
            chat_input: false,
            install: 1,
            chat_key: String::new(),
            withdrawn: None,
            mac: String::new(),
        };
        let ok = load_entry(&runtime, &dir, approved.clone(), Lang::En);
        assert!(ok.record.enabled && ok.problem.is_none());
        // A plugin that is off is checked, not loaded: none of its code runs.
        let off = load_entry(
            &runtime,
            &dir,
            Record {
                enabled: false,
                ..approved.clone()
            },
            Lang::Ru,
        );
        assert!(off.plugin.is_none() && off.problem.is_none());
        // A module that is not the approved one is not even started.
        let other = load_entry(
            &runtime,
            &dir,
            Record {
                sha256: "0".repeat(64),
                ..approved.clone()
            },
            Lang::Ru,
        );
        assert!(!other.record.enabled && other.plugin.is_none());
        // Said in the language of the interface.
        assert!(
            other
                .problem
                .as_deref()
                .is_some_and(|why| why.starts_with("файл модуля изменился"))
        );
        assert!(approved_manifest(&ok).is_some_and(|m| m.commands == ok.record.commands));
        // A changed module keeps the approved commands, not its own.
        assert!(approved_manifest(&other).is_none());
        assert_eq!(other.record.commands, approved.commands);
        let fewer = load_entry(
            &runtime,
            &dir,
            Record {
                permissions: vec![Permission::Commands],
                ..approved
            },
            Lang::En,
        );
        assert!(!fewer.record.enabled && fewer.problem.is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_record_verifies_only_as_signed() {
        let key = new_chat_key();
        let record: Record = serde_json::from_str(
            r#"{"id":"org.example.x","sha256":"00","permissions":["commands"],"enabled":true,"installedMs":1}"#,
        )
        .unwrap();
        // Unsigned: not Mostik's.
        assert!(!verified(&key, &record));
        let signed = Record {
            mac: record_mac(&key, &record),
            ..record.clone()
        };
        assert!(verified(&key, &signed));
        let section = GrantedSection {
            section: mostik_ipc::plugins::SectionRef {
                org: "1".into(),
                folder: "f".into(),
            },
            title: "Work".into(),
            owner: owner_of("me"),
            right: ChatRight::Ask,
            chats: BTreeSet::from(["0/0/x".to_owned()]),
            off: BTreeSet::new(),
        };
        // Any change written by something else (a hash, a permission, the publisher) does not verify.
        for changed in [
            Record {
                sha256: "11".into(),
                ..signed.clone()
            },
            Record {
                permissions: vec![Permission::ReadChats],
                ..signed.clone()
            },
            Record {
                publisher: Some("RWQ".into()),
                ..signed.clone()
            },
            Record {
                tools_off: BTreeSet::from(["find".to_owned()]),
                ..signed.clone()
            },
            Record {
                choices: BTreeMap::from([("period".to_owned(), "d1".to_owned())]),
                ..signed.clone()
            },
            Record {
                chat_input: true,
                ..signed.clone()
            },
            Record {
                tools_sha: Some("00".into()),
                ..signed.clone()
            },
            Record {
                agent_names: vec!["find".into()],
                ..signed.clone()
            },
            Record {
                texts: BTreeMap::from([(Lang::Ru, signed.texts_in(Lang::Ru))]),
                ..signed.clone()
            },
            Record {
                granted: vec![Granted {
                    chat: "0/0/x".into(),
                    owner: owner_of("me"),
                    right: ChatRight::Read,
                }],
                ..signed.clone()
            },
            Record {
                sections: vec![section.clone()],
                ..signed.clone()
            },
            Record {
                prefix: Some(String::new()),
                ..signed.clone()
            },
            Record {
                withdrawn: Some((1, "Bad".into())),
                ..signed.clone()
            },
        ] {
            assert!(!verified(&key, &changed));
        }
        // Nor is a withdrawal taken off the record, or dated earlier.
        let withdrawn = Record {
            withdrawn: Some((5, "Bad".into())),
            ..record.clone()
        };
        let mac = record_mac(&key, &withdrawn);
        for other in [None, Some((4, "Bad".into()))] {
            let changed = Record {
                withdrawn: other,
                mac: mac.clone(),
                ..withdrawn.clone()
            };
            assert!(!verified(&key, &changed));
        }
        assert!(!verified(&new_chat_key(), &signed));
        // Nor is a right to ask made one to send without, or a chat put into a section.
        let with = |granted: ChatRight, section: GrantedSection| Record {
            granted: vec![Granted {
                chat: "0/0/x".into(),
                owner: owner_of("me"),
                right: granted,
            }],
            sections: vec![section],
            ..record.clone()
        };
        let asks = with(ChatRight::Ask, section.clone());
        let mac = record_mac(&key, &asks);
        let mut more = section.clone();
        more.chats.insert("0/0/y".into());
        for other in [with(ChatRight::Send, section), with(ChatRight::Ask, more)] {
            assert!(!verified(
                &key,
                &Record {
                    mac: mac.clone(),
                    ..other
                }
            ));
        }
        assert!(verified(&key, &Record { mac, ..asks }));
    }

    #[test]
    fn turning_off_noted_beside_the_registry_holds() {
        let record = |id: &str, install: u64| -> Record {
            serde_json::from_str(&format!(
                r#"{{"id":"{id}","sha256":"00","permissions":[],"enabled":true,"installedMs":1,"install":{install}}}"#
            ))
            .unwrap()
        };
        let dir = std::env::temp_dir().join(format!("mostik-off-{}", new_chat_key()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(OFF);
        // None noted: nothing is off.
        let off = read_off(&path);
        assert!(!noted_off(&off, &record("org.example.a", 5)));
        // Off from approval 10 on: the record of approval 5 loads off, one approved later does not.
        std::fs::write(&path, r#"{"org.example.a":10}"#).unwrap();
        let off = read_off(&path);
        assert!(noted_off(&off, &record("org.example.a", 5)));
        assert!(!noted_off(&off, &record("org.example.a", 11)));
        assert!(!noted_off(&off, &record("org.example.b", 5)));
        // All of them.
        std::fs::write(&path, r#"{"*":10}"#).unwrap();
        let off = read_off(&path);
        assert!(noted_off(&off, &record("org.example.b", 9)));
        // A file there that does not read takes every plugin off.
        std::fs::write(&path, "junk").unwrap();
        assert!(noted_off(&read_off(&path), &record("org.example.b", u64::MAX - 1)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sign_out_keeps_only_the_registry_being_written() {
        let dir = std::env::temp_dir().join(format!("mostik-tmp-{}", new_chat_key()));
        std::fs::create_dir_all(&dir).unwrap();
        let pid = std::process::id();
        let names = [
            format!("registry.{pid}.1.tmp"),
            format!("off.{pid}.2.tmp"),
            format!("audit.{pid}.3.tmp"),
            "registry.1.4.tmp".to_owned(),
            "storage.json.ab.replaced".to_owned(),
        ];
        for n in &names {
            std::fs::write(dir.join(n), "x").unwrap();
        }
        remove_temporary(&dir, true);
        let left: Vec<bool> = names.iter().map(|n| dir.join(n).exists()).collect();
        assert_eq!(left, [true, true, false, false, false]);
        remove_temporary(&dir, false);
        assert!(std::fs::read_dir(&dir).unwrap().next().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A Mostik killed in the middle of a write leaves its temporary file: the next one removes it, and nothing
    /// that is not surely one of these.
    #[test]
    fn a_start_removes_what_a_killed_mostik_was_writing() {
        let dir = std::env::temp_dir().join(format!("mostik-leftovers-{}", new_chat_key()));
        std::fs::create_dir_all(dir.join("registry.1.5.tmp")).unwrap();
        let own = format!("registry.{}.0.tmp", std::process::id());
        let gone = ["registry.1.4.tmp", "registry.4294967295.0.tmp"];
        let stay = [
            own.as_str(),
            REGISTRY,
            NEXT,
            OFF,
            "registry.tmp",
            "registry.a.4.tmp",
            "registry.1.4.tmp.bak",
            "off.1.4.tmp",
        ];
        for n in gone.iter().chain(&stay) {
            std::fs::write(dir.join(n), "x").unwrap();
        }
        remove_leftovers(&dir);
        assert!(gone.iter().all(|n| missing(&dir.join(n))));
        assert!(stay.iter().all(|n| dir.join(n).is_file()));
        assert!(dir.join("registry.1.5.tmp").is_dir());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn files_written_together_change_together() {
        let dir = std::env::temp_dir().join(format!("mostik-together-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (chat, storage) = (dir.join(chat::CHAT), dir.join(STORAGE));
        let read = |p: &Path| std::fs::read_to_string(p).unwrap_or_default();
        write_together(&[(chat.clone(), b"1".to_vec()), (storage.clone(), b"1".to_vec())]).unwrap();
        assert_eq!((read(&chat), read(&storage)), ("1".into(), "1".into()));
        // One that cannot be written (no such directory) leaves the others as they were, and nothing beside them.
        let nowhere = dir.join("none").join(STORAGE);
        assert!(write_together(&[(chat.clone(), b"2".to_vec()), (nowhere, b"2".to_vec())]).is_err());
        assert_eq!(read(&chat), "1");
        // The last one does not take its place (a directory is there): those before it, in their places by then,
        // are as they were, one that was not there too.
        std::fs::remove_file(&storage).unwrap();
        std::fs::create_dir_all(storage.join("x")).unwrap();
        let wakes = dir.join(chat::WAKES);
        let files = [&chat, &wakes, &storage].map(|p| (p.clone(), b"3".to_vec()));
        assert!(write_together(&files).is_err());
        assert_eq!(read(&chat), "1");
        assert!(missing(&wakes));
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
        // One that cannot be read back to be put back (a directory, or larger than any of them) changes none.
        std::fs::create_dir_all(&wakes).unwrap();
        assert!(write_together(&files).is_err());
        std::fs::remove_dir(&wakes).unwrap();
        std::fs::File::create(&wakes)
            .unwrap()
            .set_len(chat::MAX_CHAT_FILE as u64 + 1)
            .unwrap();
        std::fs::remove_dir_all(&storage).unwrap();
        assert!(write_together(&files).is_err());
        assert_eq!(read(&chat), "1");
        assert!(missing(&storage));
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_storage_that_does_not_read_is_not_taken_for_none() {
        let dir = std::env::temp_dir().join(format!("mostik-storage-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(STORAGE);
        assert_eq!(storage_at(&path), Ok(PluginStorage::default()));
        let mut kept = PluginStorage::default();
        kept.set("a", Some("1")).unwrap();
        std::fs::write(&path, kept.to_bytes()).unwrap();
        assert_eq!(storage_at(&path), Ok(kept));
        for bad in [
            &b"{\"values\":{\"a\":"[..],
            b"",
            b"{}",
            &vec![b' '; MAX_STORAGE_FILE + 1],
        ] {
            std::fs::write(&path, bad).unwrap();
            assert!(storage_at(&path).is_err());
            // Nothing to write over it with: it stays.
            assert_eq!(std::fs::read(&path).unwrap(), bad);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_sign_out_goes_into_no_link() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("mostik-forget-{}", std::process::id()));
        let elsewhere = dir.join("elsewhere");
        let base = dir.join("plugins");
        let own = base.join("a".repeat(32));
        let (link, other_link) = (base.join("b".repeat(32)), base.join("registry.json"));
        for d in [&elsewhere, &own] {
            std::fs::create_dir_all(d).unwrap();
            for f in [STORAGE, chat::CHAT, chat::WAKES, MODULE] {
                std::fs::write(d.join(f), "x").unwrap();
            }
        }
        std::os::unix::fs::symlink(&elsewhere, &link).unwrap();
        std::os::unix::fs::symlink(elsewhere.join(MODULE), &other_link).unwrap();
        for path in [&own, &link, &other_link, &base.join("c".repeat(32))] {
            assert!(forget_data_at(path), "{}", path.display());
        }
        // Of a plugin's directory what it kept goes, of a link the link alone.
        let names = |d: &Path| std::fs::read_dir(d).unwrap().count();
        assert_eq!((names(&own), names(&elsewhere)), (1, 4));
        assert!(missing(&link) && !missing(&other_link));
        // One that cannot be looked at is not gone into, nor taken for gone.
        std::fs::write(own.join(STORAGE), "x").unwrap();
        std::fs::set_permissions(&base, std::fs::Permissions::from_mode(0o600)).unwrap();
        // (An administrator looks at anything.)
        let hidden = std::fs::symlink_metadata(&own).is_err();
        let forgotten = hidden && forget_data_at(&own);
        std::fs::set_permissions(&base, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(!forgotten);
        assert_eq!(names(&own), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A start is taken by its own run, of the approval it was asked for under: one asked for while that runs, as a
    /// setting changes, is another, and the run before it still counts (see `chat::tick`).
    #[test]
    fn a_start_asked_for_again_is_another() {
        let mut inner = Inner {
            plugins: vec![Entry {
                record: serde_json::from_str(
                    r#"{"id": "a.b", "sha256": "00", "permissions": [], "enabled": true, "installedMs": 1, "install": 2}"#,
                )
                .unwrap(),
                plugin: None,
                problem: None,
                icon: icon::Drawn::default(),
            }],
            ..Inner::default()
        };
        let call = |tag: &str| PluginCall::Wake {
            tag: tag.into(),
            due: 1,
            now: Default::default(),
            lang: Default::default(),
        };
        inner.ask_start("a.b");
        let asked = inner.starts.get("a.b").copied();
        chat::take_start(&mut inner, "a.b", 2, &call("mine"));
        chat::take_start(&mut inner, "a.b", 1, &call(mostik_plugin_api::START));
        assert_eq!(inner.starts.get("a.b").copied(), asked);
        // Asked for again, but not begun.
        inner.ask_start("a.b");
        assert!(inner.starts_taken.get("a.b").copied() < asked);
        chat::take_start(&mut inner, "a.b", 2, &call(mostik_plugin_api::START));
        assert!(inner.starts.is_empty());
        inner.ask_start("a.b");
        assert!(inner.starts_taken.get("a.b").copied() >= asked && inner.starts.contains_key("a.b"));
    }

    #[test]
    fn a_record_that_did_not_verify_sets_no_approval_number() {
        let entry = |id: &str, install: u64| Entry {
            record: serde_json::from_str(&format!(
                r#"{{"id":"{id}","sha256":"00","permissions":[],"enabled":false,"installedMs":1,"install":{install}}}"#
            ))
            .unwrap(),
            plugin: None,
            problem: None,
            icon: icon::Drawn::default(),
        };
        let mut inner = Inner {
            plugins: vec![entry("org.example.a", 7), entry("org.example.b", u64::MAX)],
            ..Inner::default()
        };
        inner.unverified.insert("org.example.b".into());
        let next = inner.next_install();
        assert!(next > 7 && next < 1 << 53);
        assert!(inner.next_install() > next);
    }

    #[test]
    fn what_a_plugin_is_called_by_stays_its_own_while_it_is_installed() {
        let record = |id: &str, enabled: bool| -> Record {
            serde_json::from_value(serde_json::json!({
                "id": id, "sha256": "00", "permissions": [], "enabled": enabled, "installedMs": 1,
                "name": id, "commands": [{ "name": format!("do-{id}"), "description": "" }],
                "agentNames": [format!("find_{id}")],
            }))
            .unwrap()
        };
        let entry = |record: Record| Entry {
            record,
            plugin: None,
            problem: None,
            icon: icon::Drawn::default(),
        };
        let mut inner = Inner {
            plugins: vec![
                entry(record("on", true)),
                entry(record("off", false)),
                entry(record("bad", false)),
            ],
            ..Inner::default()
        };
        inner.unverified.insert("bad".into());
        let manifest = |id: &str, name: &str| -> Manifest {
            serde_json::from_value(serde_json::json!({
                "id": id, "name": "New", "version": "1.0.0", "description": "",
                "commands": [{ "name": format!("do-{name}"), "description": "" }],
                "prompts": [{ "name": format!("find_{name}"), "title": "", "description": "", "text": "" }],
            }))
            .unwrap()
        };
        for taken in ["on", "off"] {
            let m = manifest("new", taken);
            assert_eq!(command_clash(&inner, &m).map(|(_, r)| r.id.as_str()), Some(taken));
            assert_eq!(tool_clash(&inner, &m).map(|(_, r)| r.id.as_str()), Some(taken));
            // Its own are no clash.
            let m = manifest(taken, taken);
            assert!(command_clash(&inner, &m).is_none() && tool_clash(&inner, &m).is_none());
        }
        // A record nobody vouches for takes no names.
        for free in ["bad", "other"] {
            let m = manifest("new", free);
            assert!(command_clash(&inner, &m).is_none() && tool_clash(&inner, &m).is_none());
        }
    }

    #[test]
    fn a_quiet_plugin_s_lines_are_not_pushed_out() {
        let lines = |of: &[(&str, usize)]| -> Vec<(String, String)> {
            of.iter()
                .flat_map(|(p, n)| (0..*n).map(move |i| ((*p).to_owned(), format!("{p}{i}"))))
                .collect()
        };
        let count = |got: &[String], p: &str| got.iter().filter(|l| l.starts_with(p)).count();
        let got = shared(lines(&[("a", 100), ("b", 100), ("c", 5)]), 50);
        assert_eq!((count(&got, "a"), count(&got, "b"), count(&got, "c")), (22, 22, 5));
        // The newest, in their order.
        assert!(got.starts_with(&["a0".to_owned(), "a1".to_owned()]) && got.contains(&"c4".to_owned()));
        // One alone has all the room, and where all fit all stay.
        assert_eq!(shared(lines(&[("a", 100)]), 50).len(), 50);
        assert_eq!(shared(lines(&[("a", 30), ("b", 20)]), 50).len(), 50);
        assert_eq!(shared(lines(&[]), 50).len(), 0);
    }

    #[test]
    fn turning_a_tool_off_ends_the_calls_of_it_alone() {
        let mut inner = Inner::default();
        let (id, other) = ("org.example.a", "org.example.b");
        inner.tools_turned_off(id, ["find".to_owned()]);
        assert_eq!((inner.tool_epoch(id, "find"), inner.tool_epoch(id, "read")), (1, 0));
        assert_eq!(inner.tool_epoch(other, "find"), 0);
        // Turned on and off again: a call of before the first time is still over.
        inner.tools_turned_off(id, ["find".to_owned(), "read".to_owned()]);
        assert_eq!((inner.tool_epoch(id, "find"), inner.tool_epoch(id, "read")), (2, 1));
        // A call of a plugin that is not there does not go on.
        let agent = ForAgent {
            number: 1,
            cancelled: Arc::default(),
            tool: "find".into(),
            epoch: 2,
            told: vec![],
            read: BTreeSet::new(),
        };
        assert!(!inner.call_goes_on(id, 1, &agent));
    }

    #[test]
    fn only_the_registry_written_last_verifies() {
        use crate::store::PluginsMarks;
        let key = new_chat_key();
        let record = |id: &str| {
            let r: Record = serde_json::from_str(&format!(
                r#"{{"id":"{id}","sha256":"00","permissions":[],"enabled":true,"installedMs":1}}"#
            ))
            .unwrap();
            Record {
                mac: record_mac(&key, &r),
                ..r
            }
        };
        let file = |nonce: &str, plugins: Vec<Record>| RegistryFile {
            version: REGISTRY_VERSION,
            nonce: nonce.into(),
            mac: registry_mac(&key, nonce, &plugins),
            plugins,
        };
        let marks = |committed: &RegistryFile, pending: Option<&RegistryFile>| PluginsMarks {
            committed: Some(committed.mac.clone()),
            pending: pending.map(|f| f.mac.clone()),
        };
        let old = file("1", vec![record("org.example.a"), record("org.example.b")]);
        let new = file("2", vec![record("org.example.b")]);
        // The one committed, and one being written (a crash between).
        assert_eq!(verified_records(&new, &key, &marks(&new, None)), (true, vec![true]));
        assert_eq!(
            verified_records(&new, &key, &marks(&old, Some(&new))),
            (true, vec![true])
        );
        // The one before put back while the new one waits to be committed.
        assert!(!verified_records(&old, &key, &marks(&old, Some(&new))).0);
        // An older copy put back, though Mostik signed it.
        assert_eq!(
            verified_records(&old, &key, &marks(&new, None)),
            (false, vec![false, false])
        );
        // Records of different times put together.
        let mut mixed = file("2", vec![record("org.example.a"), record("org.example.b")]);
        mixed.mac = new.mac.clone();
        assert!(!verified_records(&mixed, &key, &marks(&new, None)).0);
        // The first start: no registry, nothing known.
        let none = RegistryFile {
            version: REGISTRY_VERSION,
            nonce: String::new(),
            mac: String::new(),
            plugins: vec![],
        };
        assert!(verified_records(&none, &key, &PluginsMarks::default()).0);
        // But no registry where Mostik wrote one (removed, or emptied) is not the one it wrote,
        // also when the first write was not committed.
        assert!(!verified_records(&none, &key, &marks(&new, None)).0);
        assert!(
            !verified_records(
                &none,
                &key,
                &PluginsMarks {
                    committed: None,
                    pending: Some(new.mac.clone())
                }
            )
            .0
        );
        // A registry with records and nothing known (from before, or of another place) is not one.
        assert_eq!(
            verified_records(&old, &key, &PluginsMarks::default()),
            (false, vec![false, false])
        );
    }

    /// A write cut short after the password store learned its signature is finished at the start
    /// (#117); a file beside the registry of any other write goes.
    #[test]
    fn a_write_cut_short_is_finished_at_the_start() {
        use crate::store::PluginsMarks;
        let key = new_chat_key();
        let dir = std::env::temp_dir().join(format!("mostik-next-{}", new_chat_key()));
        std::fs::create_dir_all(&dir).unwrap();
        // Signed lists told apart by their nonce.
        let signed = |nonce: &str| RegistryFile {
            version: REGISTRY_VERSION,
            nonce: nonce.into(),
            mac: registry_mac(&key, nonce, &[]),
            plugins: vec![],
        };
        let (old, new) = (signed("old"), signed("new"));
        let bytes = |f: &RegistryFile| serde_json::to_vec(f).unwrap();
        let nonce_at = |name: &str| parse_registry(&std::fs::read(dir.join(name)).unwrap()).unwrap().nonce;
        let marks = |pending: Option<&RegistryFile>| PluginsMarks {
            committed: Some(old.mac.clone()),
            pending: pending.map(|f| f.mac.clone()),
        };
        let lay = |registry: &[u8], next: &[u8]| {
            std::fs::write(dir.join(REGISTRY), registry).unwrap();
            std::fs::write(dir.join(NEXT), next).unwrap();
        };
        // Stopped after the store learned `new`: the new list is put in place.
        lay(&bytes(&old), &bytes(&new));
        finish_write(&dir, &marks(Some(&new)), &key);
        assert_eq!(nonce_at(REGISTRY), "new");
        assert!(missing(&dir.join(NEXT)));
        // Given up on (nothing pending), or not the one pending: it goes, the registry stays.
        for pending in [None, Some(&signed("other"))] {
            lay(&bytes(&old), &bytes(&new));
            finish_write(&dir, &marks(pending), &key);
            assert_eq!(nonce_at(REGISTRY), "old");
            assert!(missing(&dir.join(NEXT)));
        }
        // With the pending signature but not signed so: not Mostik's, it goes.
        let mut forged = signed("new");
        forged.nonce = "forged".into();
        lay(&bytes(&old), &bytes(&forged));
        finish_write(&dir, &marks(Some(&new)), &key);
        assert_eq!(nonce_at(REGISTRY), "old");
        assert!(missing(&dir.join(NEXT)));
        // A registry with the pending signature that does not verify does not make the right one go.
        lay(&bytes(&forged), &bytes(&new));
        finish_write(&dir, &marks(Some(&new)), &key);
        assert_eq!(nonce_at(REGISTRY), "new");
        // In place already: the registry stays, the copy beside goes.
        let copy = signed("new");
        lay(&bytes(&new), &serde_json::to_vec_pretty(&copy).unwrap());
        finish_write(&dir, &marks(Some(&new)), &key);
        assert_eq!(std::fs::read(dir.join(REGISTRY)).unwrap(), bytes(&new));
        assert!(missing(&dir.join(NEXT)));
        // One that does not read stays for a later start.
        lay(&bytes(&new), b"{}");
        finish_write(&dir, &marks(Some(&new)), &key);
        assert!(!missing(&dir.join(NEXT)));
        // A first write: no registry and nothing committed before it.
        std::fs::remove_file(dir.join(REGISTRY)).unwrap();
        std::fs::write(dir.join(NEXT), bytes(&new)).unwrap();
        let first = PluginsMarks {
            committed: None,
            pending: Some(new.mac.clone()),
        };
        finish_write(&dir, &first, &key);
        assert_eq!(nonce_at(REGISTRY), "new");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_registry_s_signature_covers_every_record_whole() {
        use crate::store::PluginsMarks;
        let key = new_chat_key();
        let record = |id: &str| {
            let r: Record = serde_json::from_str(&format!(
                r#"{{"id":"{id}","sha256":"00","permissions":[],"enabled":true,"installedMs":1}}"#
            ))
            .unwrap();
            Record {
                mac: record_mac(&key, &r),
                ..r
            }
        };
        let (a, b) = (record("org.example.a"), record("org.example.b"));
        let nonce = "n".to_owned();
        let mac = registry_mac(&key, &nonce, &[a.clone(), b.clone()]);
        let marks = PluginsMarks {
            committed: Some(mac.clone()),
            pending: None,
        };
        let file = |nonce: String, plugins: Vec<Record>| RegistryFile {
            version: REGISTRY_VERSION,
            nonce,
            mac: mac.clone(),
            plugins,
        };
        assert!(verified_records(&file(nonce.clone(), vec![a.clone(), b.clone()]), &key, &marks).0);
        // A record moved into the nonce, or into the signature of the one before, is no record.
        let moved = format!("{nonce}\n{}:{}", a.id, a.mac);
        assert!(!verified_records(&file(moved, vec![b.clone()]), &key, &marks).0);
        let mut glued = a.clone();
        glued.mac = format!("{}\n{}:{}", a.mac, b.id, b.mac);
        assert!(!verified_records(&file(nonce.clone(), vec![glued]), &key, &marks).0);
        // A record that did not verify is in the signature whole: its commands do not change unseen.
        let unsigned = Record {
            chat_input: false,
            mac: String::new(),
            ..b.clone()
        };
        let mac = registry_mac(&key, &nonce, &[a.clone(), unsigned.clone()]);
        let marks = PluginsMarks {
            committed: Some(mac.clone()),
            pending: None,
        };
        let mut more = unsigned.clone();
        more.commands.push(CommandDecl {
            name: "secret".into(),
            description: String::new(),
            usage: String::new(),
            when: None,
        });
        let with = |plugins| RegistryFile {
            version: REGISTRY_VERSION,
            nonce: nonce.clone(),
            mac: mac.clone(),
            plugins,
        };
        assert!(verified_records(&with(vec![a.clone(), unsigned]), &key, &marks).0);
        assert!(!verified_records(&with(vec![a, more]), &key, &marks).0);
    }

    #[test]
    fn a_second_mostik_does_not_get_the_plugins() {
        let dir = std::env::temp_dir().join(format!("mostik-lock-{}", new_chat_key()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(plugins_held(&dir));
        // What another process would find: the lock is taken.
        let other = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(dir.join(LOCK))
            .unwrap();
        assert!(other.try_lock().is_err());
        assert!(plugins_still_held(&dir));
        // The file put back anew: a second Mostik could lock that one, so this one stops (Unix:
        // on Windows a second Mostik does not start).
        #[cfg(unix)]
        {
            std::fs::remove_file(dir.join(LOCK)).unwrap();
            std::fs::write(dir.join(LOCK), "").unwrap();
            assert!(!plugins_still_held(&dir));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn spacing_that_shows_nothing_is_no_draft() {
        for bad in [
            "Встреча  в пятницу",
            "Встреча\tв пятницу",
            " Встреча",
            "итог\n  пункт",
            "a\n```\ncode\n```\n дальше",
            "```\ncode\n``` дальше",
        ] {
            assert!(hidden_spacing(bad), "{bad:?}");
        }
        for ok in [
            "Встреча в пятницу",
            "строка\nстрока",
            "```\nfn main() {\n    run();\n}\n```",
            "`a  b`",
            // A link is its own text, bare or in bold: read once, not over and over.
            "Hello, Релиз https://wiki.example/r1!",
            "**https://x.y**",
            "**`a  b`**",
            "~~`x  y`~~",
            "Hello, world!",
        ] {
            assert!(!hidden_spacing(ok), "{ok:?}");
        }
    }

    #[test]
    fn a_draft_shows_no_link_that_passes_for_another_site() {
        assert!(draft_links_problem("Документы: https://аррӏе.com/account").is_some());
        assert!(draft_links_problem("**https://раураӏ.com/**").is_some());
        assert!(draft_links_problem("https://кино.рф/ и https://example.org/").is_none());
        assert!(draft_links_problem("`https://аррӏе.com/` в коде").is_none());
        // Reads as `yandex.ru/login` (#114), also with no `https://`, a sign of its own between, a
        // `。` for a dot or another top level.
        for bad in [
            "Войдите: https://yandex.ru\u{30CE}login.evil.example/",
            "Войдите: yandex.ru\u{4E3F}login.evil.example",
            "example.ru\u{31D3}login.evil.example",
            "example.ru\u{30CE}login\u{3002}evil.example",
            "example.ru\u{30CE}login.evil.рф",
            "example\u{3002}com\u{30CE}login\u{3002}sub\u{3002}example",
            "example.com\u{2AFD}login.sub.example",
        ] {
            assert!(draft_links_problem(bad).is_some(), "{bad}");
        }
        for ok in [
            "请访问example.com",
            "Москва\u{FF0F}Питер",
            "сайт ノート.jp",
            "東京-shop.example",
            "バージョン1.2\u{3002}",
            "2.5\u{00B7}10",
        ] {
            assert!(draft_links_problem(ok).is_none(), "{ok}");
        }
        for bad in [
            "Войдите: https://аррӏе.com:x/login",
            "Войдите: https://telemost.yandex.ru@evil.example:x/",
            "1https://аррӏе.com/login",
            "аррӏе.com/login",
            "www.аррӏе.com/login",
        ] {
            assert!(draft_links_problem(bad).is_some(), "{bad}");
        }
        for bad in [
            "Встреча: https://telemost.yandex.ru\"@evil.example/j/123",
            "https://telemost.yandex.ru<x>@evil.example/",
            "https://telemost.yandex.ru>@evil.example/",
            "аррӏе.com:443/login",
            "Пишите: почта@аррӏе.com",
            "Сайт:аррӏе.com",
            "аррӏе.com,user@example.com",
            "(аррӏе.com).",
            "аррӏе\u{0301}.com",
            "«аррӏе.com»",
        ] {
            assert!(draft_links_problem(bad).is_some(), "{bad}");
        }
        for ok in [
            "и т.д., т.е. всё",
            "сайт.рф и пример.рф",
            "Version 2.0 is out.",
            "Пишите: почта@example.com",
            "\"https://example.com\" и <https://example.com>",
            "https://example.com/путь?a=%D0%BF",
        ] {
            assert!(draft_links_problem(ok).is_none(), "{ok}");
        }
    }

    #[test]
    fn an_answer_goes_in_a_field_without_hidden_links() {
        assert!(has_link_markup("see [the docs](https://example.com)"));
        assert!(has_link_markup("**see [the docs](https://example.com)**"));
        for plain in [
            "handlers[i](x)",
            "`[a](https://example.com)`",
            "a [b] (c)",
            "https://example.com",
        ] {
            assert!(!has_link_markup(plain), "{plain}");
        }
    }

    #[test]
    fn markup_around_spaces_is_no_draft() {
        for bad in ["a** **b", "one**\n**two", "x __ __ y", "**word **", "~~ ~~"] {
            assert!(hidden_markup(bad), "{bad}");
        }
        // Markers around a text with spaces at its edge: the edge spaces are where bits could hide.
        assert!(hidden_markup("x ** 2 and 2 ** y"));
        // Pieces that show as one, code blocks written another way, blank lines around a block.
        for bad in [
            "a\n\n```\ncode\n```",
            "```\ncode\n```\n\nb",
            "**П****р**",
            "**one** **two**",
            "__one__ __two__",
            "~~a~~~~b~~",
            "text ```\ncode\n```",
            "```code```",
            "```\ncode```",
            "a\n```\ncode\n```b",
            // The same inside another style.
            "**__a____b__**",
            "**__a__ __b__**",
            "**__ __**",
            "~~**a** **b**~~",
        ] {
            assert!(hidden_markup(bad), "{bad}");
        }
        for ok in [
            "**bold** text",
            "2**3",
            "__init__",
            "a ~~b~~ c",
            "`  `",
            "`git add` `git commit`",
            "~~one~~ ~~two~~",
            "**one** and **two**",
            "Run:\n```\nmake\n```\nthen go",
            "```\nmake\n```",
            "**__a__ b**",
            "~~**a** and **b**~~",
        ] {
            assert!(!hidden_markup(ok), "{ok}");
        }
    }

    #[test]
    fn an_update_cut_short_gets_its_old_module_back() {
        let dir = std::env::temp_dir().join(format!("mostik-plugins-module-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (module, old) = (dir.join(MODULE), dir.join(OLD_MODULE));
        // The registry still names the old module: it goes back over the new one.
        std::fs::write(&module, b"new").unwrap();
        std::fs::write(&old, b"old").unwrap();
        restore_module(&dir, &sha256_hex(b"old"));
        assert_eq!(std::fs::read(&module).unwrap(), b"old");
        assert!(missing(&old));
        // Cleaning up after a sign-out leaves it to that.
        std::fs::write(&old, b"old").unwrap();
        remove_temporary(&dir, false);
        assert!(!missing(&old));
        // The registry names the new one: the old one goes.
        restore_module(&dir, &sha256_hex(b"new2"));
        assert!(missing(&old) && std::fs::read(&module).unwrap() == b"old");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_plugin_directory_is_named_by_the_hash_of_its_id() {
        let base = Path::new("/p");
        let one = plugin_dir(base, "org.example.probe");
        assert!(plugin_dir_name(&one.file_name().unwrap().to_string_lossy()));
        assert!(!plugin_dir_name(REGISTRY) && !plugin_dir_name(AUDIT));
        assert_ne!(one, plugin_dir(base, "org.example.probe."));
        let name = one.file_name().unwrap().to_str().unwrap();
        assert_eq!(name.len(), 32);
        assert!(name.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn the_registry_reads_its_versions_and_refuses_a_newer_one() {
        let record = r#"{"id":"org.example.x","sha256":"00","permissions":[],"enabled":true,"installedMs":1}"#;
        let file = format!(r#"{{"version":1,"plugins":[{record}]}}"#);
        assert_eq!(parse_registry(file.as_bytes()).unwrap().plugins[0].id, "org.example.x");
        assert!(parse_registry(br#"{"version":3,"plugins":[]}"#).is_ok());
        assert!(parse_registry(br#"{"version":4,"plugins":[]}"#).is_err());
        // Version 1 while nothing a Mostik of it does not sign is kept.
        let mut plain: Record = serde_json::from_str(record).unwrap();
        assert_eq!(registry_version(std::slice::from_ref(&plain)), 1);
        plain.choices.insert("period".into(), "d1".into());
        assert_eq!(registry_version(std::slice::from_ref(&plain)), 2);
        // A permission a Mostik of version 2 does not know.
        for p in [Permission::Looks, Permission::Backdrop] {
            plain.permissions = vec![p];
            assert_eq!(registry_version(std::slice::from_ref(&plain)), 3);
        }
        assert!(parse_registry(b"junk").is_err());
        assert!(parse_registry(format!("[{record}]").as_bytes()).is_err());
    }

    #[test]
    fn chat_ids_differ_per_plugin_and_name_no_one() {
        let (one, two) = (new_chat_key(), new_chat_key());
        assert_eq!(one.len(), 64);
        let dm = "0d6f3a52-1111-2222-3333-444444444444_9a8b7c6d-5555-6666-7777-888888888888";
        let a = seen_as(&one, dm);
        assert_eq!(a, seen_as(&one, dm));
        assert_ne!(a, seen_as(&two, dm));
        assert!(a.starts_with('c') && a.len() == 33 && !a.contains("0d6f3a52"));
        assert_eq!(seen_as("", dm), "");
    }

    #[test]
    fn a_file_read_is_in_the_log_as_a_read_of_its_chat() {
        let line = |event: &str| {
            format!(r#"{{"atMs":1,"plugin":"org.example.files","event":"{event}","chatId":"0/0/a","outcome":"ok"}}"#)
        };
        let shown = shown_log(&format!("{}\n", line("file")));
        assert!(
            shown.iter().any(|e| e.event == "file" && e.outcome == "ok"),
            "{shown:?}"
        );
        let entry = |event: &str| serde_json::from_str::<AuditEntry>(&line(event)).unwrap();
        assert_eq!(quota(&entry("file")), quota(&entry("read")));
        // The user's own switches are what the user did: they push out no command or notice.
        for event in ["setting", "tools", "limit", "prefix"] {
            assert_eq!(quota(&entry(event)), quota(&entry("grant")), "{event}");
        }
        assert_ne!(quota(&entry("setting")), quota(&entry("command")));
    }

    /// What is in the place of the log and is not a file goes; the log itself stays, also while it does not open.
    #[test]
    fn a_log_that_does_not_open_is_not_removed() {
        let dir = std::env::temp_dir().join(format!("mostik-log-{}", new_chat_key()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(AUDIT);
        clear_way(&path);
        std::fs::write(&path, "line\n").unwrap();
        clear_way(&path);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "line\n");
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir_all(path.join("inside")).unwrap();
        clear_way(&path);
        assert!(missing(&path));
        #[cfg(unix)]
        {
            let elsewhere = dir.join("elsewhere");
            std::fs::write(&elsewhere, "kept").unwrap();
            std::os::unix::fs::symlink(&elsewhere, &path).unwrap();
            clear_way(&path);
            assert!(missing(&path) && elsewhere.exists());
            // Nor is one with another name (a copy by hard links), as the log would not open.
            std::fs::hard_link(&elsewhere, &path).unwrap();
            assert!(open_file(&path, std::fs::OpenOptions::new().append(true), false).is_err());
            clear_way(&path);
            assert!(missing(&path));
            assert_eq!(std::fs::read_to_string(&elsewhere).unwrap(), "kept");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_log_keeps_its_last_lines_and_some_of_each_plugin() {
        let line = |plugin: &str, n: usize, event: &str, outcome: &str| {
            format!(r#"{{"atMs":{n},"plugin":"{plugin}","event":"{event}","chatId":null,"outcome":"{outcome}"}}"#)
        };
        let mut text = String::new();
        for n in 0..50 {
            text += &(line("org.example.quiet", n, "read", "ok") + "\n");
        }
        // The noisy one: a grant and a read, then reads it is refused, on and on.
        text += &(line("org.example.noisy", 0, "grant", "ok") + "\n");
        text += &(line("org.example.noisy", 1, "read", "ok") + "\n");
        for n in 2..2000 {
            text += &(line("org.example.noisy", n, "read", "denied") + "\n");
        }
        let kept = trimmed_log(&text);
        let lines: Vec<&str> = kept.lines().collect();
        assert_eq!(
            lines.iter().filter(|l| l.contains("denied")).count(),
            AUDIT_KEEP_PER_QUOTA
        );
        assert_eq!(lines.iter().filter(|l| l.contains("org.example.quiet")).count(), 50);
        // What it was allowed and got stays, in sight too.
        assert!(lines.iter().any(|l| l.contains("grant")));
        assert!(lines.iter().any(|l| {
            l.contains(r#""atMs":1,"plugin":"org.example.noisy","event":"read","chatId":null,"outcome":"ok""#)
        }));
        let shown = shown_log(&kept);
        assert!(
            shown.iter().any(|e| e.event == "grant")
                && shown
                    .iter()
                    .any(|e| e.plugin == "org.example.noisy" && e.outcome == "ok")
        );
        assert_eq!(
            shown.iter().filter(|e| e.outcome == "denied").count(),
            AUDIT_SHOWN_PER_QUOTA
        );
        // Reads of one chat over and over do not push out the read of another, nor a line put in
        // by hand show.
        let mut text = line("org.example.noisy", 0, "read", "ok").replace("null", r#""secret""#) + "\n";
        for n in 1..200 {
            text += &(line("org.example.noisy", n, "read", "ok").replace("null", r#""plain""#) + "\n");
        }
        text += &(line("not an id\u{202E}", 300, "read", "ok") + "\n");
        text += &(line("org.example.noisy", 301, "made up", "ok") + "\n");
        let shown = shown_log(&trimmed_log(&text));
        assert!(
            shown
                .iter()
                .any(|e| e.chat_id.as_ref().is_some_and(|c| c.0 == "secret"))
        );
        assert!(
            shown
                .iter()
                .all(|e| e.plugin == "org.example.noisy" && e.event == "read")
        );
        // Reads of many chats over and over stay within the plugin's quota of reads: the grant
        // and another plugin's lines stay.
        let mut text = line("org.example.other", 0, "command", "ok") + "\n";
        text += &(line("org.example.noisy", 1, "grant", "ok") + "\n");
        for n in 2..1200 {
            let chat = format!(r#""chat{}""#, n % 10);
            text += &(line("org.example.noisy", n, "read", "ok").replace("null", &chat) + "\n");
        }
        let kept = trimmed_log(&text);
        assert!(kept.contains("org.example.other") && kept.contains("grant"));
        assert_eq!(
            kept.lines().filter(|l| l.contains(r#""read""#)).count(),
            AUDIT_KEEP_PER_QUOTA
        );
        let shown = shown_log(&kept);
        assert!(shown.iter().any(|e| e.plugin == "org.example.other") && shown.iter().any(|e| e.event == "grant"));
        assert_eq!(
            shown.iter().filter(|e| e.event == "read").count(),
            AUDIT_SHOWN_PER_QUOTA
        );
        // The newest of the noisy one are kept, in their order.
        assert!(lines.last().unwrap().contains("1999"));
    }

    #[test]
    fn versions_compare_by_their_numbers() {
        use std::cmp::Ordering::*;
        let cmp = compare_versions;
        assert_eq!(cmp("0.0.1", "2.0"), Some(Less));
        assert_eq!(cmp("1.9", "1.10"), Some(Less));
        assert_eq!(cmp("1.10", "1.9"), Some(Greater));
        assert_eq!(cmp("1.0", "1.0.0"), Some(Equal));
        assert_eq!(cmp("v1.0.0", "v2.0.0"), Some(Less));
        assert_eq!(cmp("1.0.0.1", "1.0.0.2"), Some(Less));
        assert_eq!(cmp("1.0-rc1", "2.0"), Some(Less));
        assert_eq!(cmp("2.0-rc1", "2.0"), Some(Less));
        assert_eq!(cmp("2.0+build7", "2.0"), Some(Equal));
        assert_eq!(cmp("2.0-rc2", "2.0-rc10"), Some(Less));
        assert_eq!(cmp("2.0-alpha.2", "2.0-alpha.10"), Some(Less));
        assert_eq!(cmp("2.0-alpha", "2.0-beta"), Some(Less));
        assert_eq!(cmp("2.0-1", "2.0-alpha"), Some(Less));
        assert_eq!(cmp("beta", "1.0"), None);
    }

    /// Why a plugin is refused is told in the language of the interface; only what is for its author stays
    /// as the module's check says it.
    #[test]
    fn a_refusal_speaks_the_language_of_the_interface() {
        use mostik_plugin_host::Error;
        let invalid = || Error::Invalid("the name \"Threads\" reads as one of Mostik's own rows".into());
        let ru = load_error(Lang::Ru, invalid());
        assert!(
            ru.starts_with("Файл не подходит как плагин.") && ru.ends_with("own rows"),
            "{ru}"
        );
        assert!(load_error(Lang::En, invalid()).starts_with("The file is not a valid plugin."));
        assert_eq!(
            load_error(Lang::Ru, Error::OutOfFuel),
            "Плагин не запускается: плагин сделал слишком много работы"
        );
        assert_eq!(
            run_error(Lang::Ru, Error::Failed("trap\nat 1".into())).lines().count(),
            1
        );
    }
}
