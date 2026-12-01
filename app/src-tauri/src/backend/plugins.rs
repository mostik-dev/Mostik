//! Plugins: WebAssembly modules the user installs in Preferences → Plugins (see `docs/plugins.md`,
//! `mostik-plugin-api` for their contract and `mostik-plugin-host` for the sandbox they run in).
//!
//! A plugin runs only when the user asks: a slash command typed in a chat or an item of a message's
//! menu. What it may do is what its manifest lists and the user approved in a window of the system
//! when installing or turning it on; the page cannot approve anything for the user. Its answers
//! are checked here before anything happens: a draft is only offered above the message field, a
//! link opens only once the user agrees in another such window. Chats are readable only after the
//! user grants them: for a few hours, in memory, or without an end, in the registry (see [`Granted`]).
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
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};

mod agents;
mod gate;
mod icon;
#[cfg(unix)]
mod peer;
mod reads;

use mostik_core::{ChatId, Message, Timestamp};
use mostik_ipc::cmd::{
    self, Args, Out, PluginActionArgs, PluginCommandArgs, PluginGrantArgs, PluginIdArgs, PluginRevokeArgs,
    PluginSettingArgs, PluginToggleArgs, PluginToolsArgs, RequestsLimitArgs,
};
use mostik_ipc::plugins::{
    AuditEntry, ChatGrant, PluginEvent, PluginInfo, PluginSetting, PluginTool, PluginToolParam, PluginsState,
};
use mostik_plugin_api::{
    ChatView, CommandDecl, Effect, HostCall, HostReply, Lang, Manifest, MessageView, Permission, PluginCall,
    PluginReply, limits,
};
use mostik_plugin_host::{Plugin, PluginStorage, Runtime, checked_effects};
use mostik_yandex::clock;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tauri::{AppHandle, Emitter, Manager};

use super::{AppState, Live, english, live};

/// Event with a [`PluginEvent`].
pub const PLUGINS_EVENT: &str = "mostik://plugins";

const DIR: &str = "plugins";
const REGISTRY: &str = "registry.json";
/// The version of the registry's format this Mostik writes and reads: a newer one is not taken for
/// an empty registry (that would drop every plugin and the next write would make it so).
const REGISTRY_VERSION: u32 = 1;
const MODULE: &str = "plugin.wasm";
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
/// Where the first builds noted whose the plugins' data are; the password store keeps it now
/// (`store::plugins_owner`), and the file goes.
const OWNER: &str = "account";
/// Plugins turned off while the registry could not be written (see [`note_off`]).
const OFF: &str = "off.json";
/// `*` in [`OFF`]: every plugin.
const ALL_OFF: &str = "*";
/// The largest signature file read next to a module.
const MAX_SIGNATURE_BYTES: u64 = 4096;

/// How many plugin runs may go at once, of all plugins together; one more for an AI agent.
const MAX_RUNNING: usize = 2;
/// How often one plugin may run, and open links.
const RUNS_PER_MINUTE: usize = 20;
const LINKS_PER_MINUTE: usize = 3;
/// How often a plugin's switches may change.
const SWITCHES_PER_MINUTE: usize = 30;
/// How often agents may call the tools of one plugin.
const TOOLS_PER_MINUTE: usize = 30;
/// History reads one run may make, a tool call may make, and messages one grant may give in all.
const READS_PER_RUN: u32 = 5;
const READS_PER_TOOL: u32 = 14;
const MESSAGES_PER_GRANT: u32 = 1000;
/// The most chats and hours one grant may have.
const MAX_GRANT_CHATS: usize = 50;
/// How many chats a plugin may read at once, over all windows.
const MAX_GRANTS: usize = 200;
/// How many chats of one window have a line each in the log; more have one together, or they would
/// push the plugin's other lines out.
const GRANT_LOGGED: usize = 5;
/// How many chats a window names each on its own line; more go in a few lines, by their kind.
const GRANT_LINES: usize = 10;
const MAX_GRANT_HOURS: u8 = 8;
/// How long a grant without an end has its budget of messages for; then it begins anew.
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
const AUDIT_EVENTS: [&str; 22] = [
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
    installed_ms: u64,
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
    /// The chats the user let it read without an end.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    granted: Vec<Granted>,
    /// The switches of the plugin's section of Preferences the user changed.
    #[serde(default)]
    settings: BTreeMap<String, bool>,
    /// The tools and prompts for AI agents the user turned off, by their keys (see
    /// `mostik_ipc::plugins::PluginTool`). Kept through updates: it only takes away.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    tools_off: BTreeSet<String>,
    /// The hash of the tools and prompts approved, when there are any: an update that changes what
    /// agents are told says so.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tools_sha: Option<String>,
    /// The plugin's picture, as its manifest has it: shown while the module is not loaded too.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    icon: Option<String>,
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
    /// HMAC of the record with the key in the password store (`store::plugins_key`): a record
    /// written by anything but Mostik does not verify, and its plugin stays off until the user
    /// approves it again.
    #[serde(default)]
    mac: String,
}

/// A chat a plugin may read without an end: until the user revokes it, leaves the chat, signs out,
/// removes the plugin or turns all plugins off, or an update comes that is not its publisher's. Only
/// while the plugin is on and the account is the one that gave it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Granted {
    chat: String,
    /// Whose it is (see [`owner_of`]).
    owner: String,
}

/// Whether an update of `old` to a module with manifest `m` keeps its lasting grants.
fn keeps_granted(old: &Record, m: &Manifest) -> bool {
    old.publisher.is_some() && old.publisher == m.publisher && m.has(Permission::ReadChats)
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

/// A chat a plugin may read.
#[derive(Debug, Clone)]
struct Grant {
    chat: String,
    /// Its ID for the plugin.
    seen_as: String,
    title: String,
    /// Until when, by both clocks; none for one without an end (see [`Granted`]).
    until: Option<(Instant, u64)>,
    /// The session it was given in: a sign-out or an expired session ends it.
    generation: u64,
    /// The approval of the plugin it was given to: a new one ends it.
    install: u64,
    /// Messages read so far, of a grant without an end since `since`.
    read: u32,
    since: Instant,
    /// Its own number: a read counts against, and a page goes out under, the grant it began
    /// under only, not one given to the same chat again since.
    number: u64,
}

/// The number of a new grant (see [`Grant::number`]).
fn next_grant() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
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
    runs: BTreeMap<String, VecDeque<Instant>>,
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
    /// approval and the tool as they were when it came.
    fn call_goes_on(&self, id: &str, install: u64, agent: &ForAgent) -> bool {
        !agent.cancelled.load(Ordering::Relaxed)
            && self.tool_epoch(id, &agent.tool) == agent.epoch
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
    /// One run of a plugin at a time: a run reads its storage once and writes it back whole. A
    /// second run while one goes is refused, not queued: waiting runs would hold threads.
    runs: StdMutex<BTreeMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// Runs of all plugins at once: each holds a thread and up to 32 MB. Runs for AI agents have a
    /// place of their own, so however many of them wait, the user's commands find theirs.
    slots: Arc<tokio::sync::Semaphore>,
    agent_slots: Arc<tokio::sync::Semaphore>,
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
            runs: StdMutex::default(),
            slots: Arc::new(tokio::sync::Semaphore::new(MAX_RUNNING)),
            agent_slots: Arc::new(tokio::sync::Semaphore::new(1)),
            lifecycle: tokio::sync::Mutex::default(),
            noting: tokio::sync::Mutex::default(),
            gate: gate::Gate::default(),
            kept: reads::Cache::default(),
            agents: agents::Agents::default(),
            loading: tokio::sync::Mutex::default(),
            safe_mode,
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
    if !follow && std::fs::symlink_metadata(path).is_ok_and(|m| link_like(&m)) {
        return Err(std::io::Error::other("a link where a file of the plugins should be"));
    }
    let file = options.open(path)?;
    let meta = file.metadata()?;
    if !follow && link_like(&meta) {
        return Err(std::io::Error::other("a link where a file of the plugins should be"));
    }
    // Nor a hard link to a file elsewhere (Unix): writing to it would write there.
    #[cfg(unix)]
    if !follow && std::os::unix::fs::MetadataExt::nlink(&meta) > 1 {
        return Err(std::io::Error::other("a link where a file of the plugins should be"));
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
    use std::io::Write;
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_extension(format!("{}.{n}.tmp", std::process::id()));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let written = options
        .open(&tmp)
        .and_then(|mut f| {
            f.write_all(bytes)?;
            if sync { f.sync_all() } else { Ok(()) }
        })
        .and_then(|()| std::fs::rename(&tmp, path));
    if let Err(e) = written {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.to_string());
    }
    Ok(())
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
    if !record.texts.is_empty() {
        fields["texts"] = serde_json::json!(record.texts);
    }
    if !record.granted.is_empty() {
        fields["granted"] = serde_json::json!(record.granted);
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
        version: REGISTRY_VERSION,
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
    // before is made now), then learns the new signature before the file has it (a crash between
    // leaves the old file, which it knows), and keeps it as the only one once the file is written:
    // then no older copy of the registry verifies. If it will not learn them, nothing is written.
    // Not when another Mostik may have the plugins now (the lock file was replaced): checked
    // before the password store is asked, and again after its answer, which may take long.
    let held = || dir(app).is_ok_and(|d| plugins_still_held(&d));
    if !held() {
        return Err("another Mostik may run with this data directory: the plugins do not change here".into());
    }
    if let Some(current) = inner.current.as_ref().filter(|_| !inner.current_committed) {
        crate::store::set_plugins_mark(&inner.place, false, Some(current))?;
    }

    // A pending signature of a write given up on is forgotten (once the store gets to it): with
    // no registry yet, it would make the next start take the missing file for one removed.
    let given_up = |e: String| {
        crate::store::forget_pending_mark(&inner.place, &mac);
        e
    };
    crate::store::set_plugins_mark(&inner.place, true, Some(&mac)).map_err(given_up)?;
    let base = dir(app).map_err(given_up)?;
    if !held() {
        return Err(given_up(
            "another Mostik may run with this data directory: the plugins do not change here".into(),
        ));
    }
    write_atomic(&base.join(REGISTRY), &json).map_err(given_up)?;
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

/// The records of the registry file `bytes`: the versioned file, or the plain list the first
/// builds wrote. `Err` for anything else, a newer version included.
fn parse_registry(bytes: &[u8]) -> Result<RegistryFile, String> {
    // Never the parser's own words: they quote what the file has, and whatever wrote the file
    // would have its text in the banner and every error. Where it broke, at most.
    let at = |e: serde_json::Error| match e.line() {
        0 => "not a list of plugins".to_owned(),
        line => format!("not a list of plugins (line {line}, column {})", e.column()),
    };
    let value: serde_json::Value = serde_json::from_slice(bytes).map_err(at)?;
    if value.is_array() {
        let plugins = serde_json::from_value(value).map_err(at)?;
        return Ok(RegistryFile {
            version: 0,
            nonce: String::new(),
            mac: String::new(),
            plugins,
        });
    }
    let file: RegistryFile = serde_json::from_value(value).map_err(at)?;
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
    // (A crash between noting the pending signature and the file leaves it pending too: taken for
    // a list changed outside Mostik, the user accepts it; rarer than the copy put back.)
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
            );
        }
        let (file, mut problem) = match read_bounded(&path, MAX_REGISTRY_BYTES) {
            Err(_) if missing(&path) => (empty(), None),
            Err(e) => (empty(), Some(format!("{}: {e}", path.display()))),
            Ok(bytes) => match parse_registry(&bytes) {
                Ok(file) => (file, None),
                Err(e) => (empty(), Some(format!("{}: {e}", path.display()))),
            },
        };
        // The key and the signatures from the password store, once: without them nothing of the
        // registry can be told to be Mostik's, so no plugin loads and nothing is written.
        let place = place(&dir);
        let mut current = None;
        let mut changed_outside = false;
        let wait = crate::store::LOAD_WAIT;
        let (key, fine) = match (
            crate::store::plugins_key(&place, wait),
            crate::store::plugins_marks(&place, wait),
        ) {
            (Some(key), Some(marks)) => {
                let (whole, fine) = verified_records(&file, &key, &marks);
                if !whole && problem.is_none() {
                    changed_outside = true;
                    problem = Some(
                        "the list of plugins is not the one Mostik wrote last: it was removed, emptied or \
                         replaced outside Mostik"
                            .into(),
                    );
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
        let entries = file
            .plugins
            .into_iter()
            .zip(fine)
            .filter(|(record, fine)| (*fine || mostik_plugin_api::id_ok(&record.id)) && seen.insert(record.id.clone()))
            .map(|(mut record, fine)| {
                migrate_dir(&dir, &record.id);
                if noted_off(&off, &record) {
                    record.enabled = false;
                    record.granted.clear();
                }
                // Data an update set aside go back or go (under the lock sign-out cleans under).
                if fine && let Ok(plugin_dir) = real_plugin_dir(&dir, &record.id) {
                    let state = handle.state::<AppState>();
                    let _files = lock(&state.plugins.files);
                    restore_aside(&plugin_dir, &record.sha256);
                }
                if !fine {
                    record.enabled = false;
                    return Entry {
                        record,
                        plugin: None,
                        problem: Some(
                            "the record of this plugin was changed outside Mostik: turn it on to approve it again"
                                .into(),
                        ),
                        icon: icon::Drawn::default(),
                    };
                }
                if safe_mode {
                    Entry {
                        record,
                        plugin: None,
                        problem: None,
                        icon: icon::Drawn::default(),
                    }
                } else {
                    load_entry(&runtime, &dir, record)
                }
            })
            .collect::<Vec<_>>();
        (entries, problem, key, place, current, changed_outside)
    })
    .await;
    let (entries, problem, key, place, current, changed_outside) =
        loaded.unwrap_or_else(|e| (vec![], Some(e.to_string()), None, String::new(), None, false));
    let mut inner = lock(&plugins.inner);
    if !inner.loaded {
        inner.unverified = entries
            .iter()
            .filter(|e| {
                e.problem
                    .as_deref()
                    .is_some_and(|p| p.starts_with("the record of this plugin was changed"))
            })
            .map(|e| e.record.id.clone())
            .collect();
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
                e.problem = Some("another plugin has one of its commands or tools".into());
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
                e.problem = Some("another plugin has a name that reads as its".into());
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
        if (keyed || noted) && inner.problem.is_none() {
            let _ = save_registry(app, &mut inner);
        }
    }
    true
}

/// Gives the plugins back the chats the user let them read without an end, once the plugins are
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

/// [`restore_grants`] itself; `false` when the list of chats changed while it was at it.
async fn restore_grants_once(app: &AppHandle) -> bool {
    let state = app.state::<AppState>();
    let left = lock(&state.plugins.inner).left;
    let Some(live) = state.live.lock().await.clone() else {
        return true;
    };
    let generation = state.session.current();
    let owner = owner_of(&live.me.0);
    let Ok(titles) = live.shared.lock().map(|sh| {
        let own = sh.titles.iter().filter(|(c, _)| !sh.service.contains(*c));
        own.map(|(c, t)| (c.clone(), t.clone())).collect::<BTreeMap<_, _>>()
    }) else {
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
        let mut gone = Vec::new();
        let mut back: Vec<(String, Grant)> = Vec::new();
        let Inner {
            plugins,
            unverified,
            grants,
            ..
        } = &mut *inner;
        for e in plugins.iter_mut().filter(|e| !unverified.contains(&e.record.id)) {
            let before = e.record.granted.len();
            e.record
                .granted
                .retain(|g| g.owner == owner && titles.contains_key(&g.chat));
            if e.record.granted.len() != before {
                gone.push(e.record.id.clone());
                if let Some(all) = grants.get_mut(&e.record.id) {
                    all.retain(|h| h.until.is_some() || e.record.granted.iter().any(|g| g.chat == h.chat));
                }
            }
            if !e.record.enabled || e.plugin.is_none() || !e.record.permissions.contains(&Permission::ReadChats) {
                continue;
            }
            let now = Instant::now();
            let has = grants.get(&e.record.id);
            for g in &e.record.granted {
                let held = |h: &Grant| h.chat == g.chat && alive(h, now, generation, e.record.install);
                if has.is_some_and(|all| all.iter().any(held)) {
                    continue;
                }
                let title = grant_title(app, &live.me.0, &g.chat, &titles[&g.chat]);
                back.push((
                    e.record.id.clone(),
                    Grant {
                        seen_as: seen_as(&e.record.chat_key, &g.chat),
                        chat: g.chat.clone(),
                        title,
                        until: None,
                        generation,
                        install: e.record.install,
                        read: 0,
                        since: now,
                        number: next_grant(),
                    },
                ));
            }
        }
        for (id, g) in back {
            different = true;
            let all = inner.grants.entry(id).or_default();
            all.retain(|h| h.chat != g.chat);
            all.push(g);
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
        for e in inner.plugins.iter_mut().filter(|e| !e.record.granted.is_empty()) {
            e.record.granted.clear();
            ended.push(e.record.id.clone());
        }
    }
    save_ended_later(app, ended);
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

/// Chats `titled` (with their titles) for a window: a line for each of a few, and more of them by
/// kind in a few lines, every one named. In quotes: a title is the members' text, not a line of the
/// window (`⚠ Мостик: …`). Short: a long one would push the rest down.
fn chats_listed(app: &AppHandle, titled: &[(String, String)]) -> String {
    let quoted = |title: &str, most: usize| {
        let title = short(title, most);
        t(app, format!("«{title}»"), format!("“{title}”"))
    };
    if titled.len() <= GRANT_LINES {
        let lines: Vec<String> = titled
            .iter()
            .map(|(_, title)| format!("• {}", quoted(title, 64)))
            .collect();
        return lines.join("\n");
    }
    // A group's ID has a slash, a direct chat's names its two people.
    let (groups, direct): (Vec<_>, Vec<_>) = titled.iter().partition(|(chat, _)| chat.contains('/'));
    let part = |ru: &str, en: &str, all: Vec<&(String, String)>| {
        let names: Vec<String> = all.iter().map(|(_, title)| quoted(title, 24)).collect();
        (!all.is_empty()).then(|| {
            let (n, names) = (all.len(), names.join(", "));
            t(app, format!("• {ru} ({n}): {names}"), format!("• {en} ({n}): {names}"))
        })
    };
    let parts = [
        part("группы", "groups", groups),
        part("личные чаты", "direct chats", direct),
    ];
    parts.into_iter().flatten().collect::<Vec<_>>().join("\n")
}

/// The first builds kept a plugin in `plugins/<id>/`: moved to its hashed directory when its ID
/// is still a valid one (another stays where it is until the plugin is removed).
fn migrate_dir(base: &Path, id: &str) {
    let new = plugin_dir(base, id);
    if let Some(old) = legacy_dir(base, id)
        && mostik_plugin_api::id_ok(id)
        && !new.exists()
    {
        let _ = std::fs::rename(old, new);
    }
}

/// The directory the first builds kept plugin `id` in, when there is one: by their rule for IDs
/// (3 to 64 lowercase letters, digits, `.` and `-`, starting with a letter), which never names a
/// path outside `base`.
fn legacy_dir(base: &Path, id: &str) -> Option<PathBuf> {
    // Never the directory of another plugin (see `plugin_dir`).
    let ok = !plugin_dir_name(id)
        && (3..=limits::MAX_ID).contains(&id.len())
        && id.starts_with(|c: char| c.is_ascii_lowercase())
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.' || c == '-');
    let dir = base.join(id);
    let real = std::fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir());
    (ok && real).then_some(dir)
}

/// A record's module, loaded only when it is the approved one: the file's hash is checked before
/// any of its code runs.
fn load_entry(runtime: &Runtime, dir: &Path, mut record: Record) -> Entry {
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
        return problem(record, "a bad plugin id in the registry".into());
    }
    let path = match real_plugin_dir(dir, &record.id) {
        Ok(d) => d.join(MODULE),
        Err(e) => return problem(record, format!("the module file: {e}")),
    };
    let wasm = match read_bounded(&path, limits::MAX_MODULE_BYTES) {
        Ok(wasm) => wasm,
        Err(e) => return problem(record, format!("the module file: {e}")),
    };
    if sha256_hex(&wasm) != record.sha256 {
        return problem(
            record,
            "the module file changed since it was approved: install the plugin again".into(),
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
        Err(e) => (None, Some(mostik_plugin_api::cleaned(&e.to_string(), false, 300))),
        Ok(p) if p.manifest.id != record.id => (None, Some("the module is another plugin".into())),
        Ok(p) if p.manifest.publisher != record.publisher => (None, Some("the module names another publisher".into())),
        Ok(p) if sorted(&p.manifest.permissions) != sorted(&record.permissions) => (
            Some(p),
            Some("the module asks for other permissions than were approved".into()),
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
        let Some(hash) = name
            .strip_prefix(&format!("{STORAGE}."))
            .and_then(|n| n.strip_suffix(".replaced"))
        else {
            continue;
        };
        let storage = dir.join(STORAGE);
        if sha256.starts_with(hash) || !missing(&storage) {
            let _ = std::fs::remove_file(e.path());
        } else {
            let _ = std::fs::rename(e.path(), storage);
        }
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
    record.texts = other_texts(plugin);
    record.tools_sha = plugin_tools_sha(plugin);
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
    let state = app.state::<AppState>();
    let generation = state.session.current();
    let agents = state.plugins.agents.shown(generation);
    let refused = state.plugins.agents.refused_until();
    let agent_problem = state.plugins.agents.problem();
    let lang = lang(app);
    let mut inner = lock(&state.plugins.inner);
    for e in &mut inner.plugins {
        e.icon.draw(e.record.icon.as_deref());
    }
    let now = Instant::now();
    PluginsState {
        requests: dir(app).map(|d| state.plugins.gate.info(&d)).unwrap_or_default(),
        agent_command: agents::command(),
        agent_problem,
        safe_mode: state.plugins.safe_mode,
        problem: inner.problem.clone(),
        changed_outside: inner.changed_outside,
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
                        problem: e.problem.clone(),
                        settings: vec![],
                        tools: vec![],
                        agents: vec![],
                        agents_refused_until_ms: None,
                        icon: None,
                        icon_plain: false,
                    };
                }
                let m = e.plugin.as_ref().map(|p| &p.manifest);
                let approved = approved_manifest(e);
                let kept = e.record.texts_in(lang);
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
                    grants: if e.plugin.is_none() && inner.account == Some(generation) {
                        // Those it has again once it is on, for the page to count and to end.
                        e.record
                            .granted
                            .iter()
                            .map(|g| ChatGrant {
                                chat_id: ChatId(g.chat.clone()),
                                title: String::new(),
                                until_ms: None,
                            })
                            .collect()
                    } else {
                        inner
                            .grants
                            .get(&e.record.id)
                            .into_iter()
                            .flatten()
                            .filter(|g| alive(g, now, generation, e.record.install))
                            .map(|g| ChatGrant {
                                chat_id: ChatId(g.chat.clone()),
                                title: g.title.clone(),
                                until_ms: g.until.map(|(_, ms)| ms),
                            })
                            .collect()
                    },
                    problem: e.problem.clone(),
                    settings: approved
                        .map(|m| {
                            let on = m.settings_with(&e.record.settings);
                            m.settings
                                .iter()
                                .map(|s| PluginSetting {
                                    id: s.id.clone(),
                                    title: s.title.clone(),
                                    description: s.description.clone(),
                                    on: on.get(&s.id).copied().unwrap_or(s.default),
                                })
                                .collect()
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
                }
            })
            .collect(),
    }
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
        waits_for: waits_for(&p.when),
    });
    tools.chain(prompts).collect()
}

/// The manifest of the module when it is the approved one. A module that is not does not name the
/// plugin or its commands: the approved commands (kept in the record) stay commands, not texts to send.
fn approved_manifest(e: &Entry) -> Option<&Manifest> {
    e.plugin.as_ref().map(|p| &p.manifest).filter(|_| e.problem.is_none())
}

/// A grant is alive until its time, within the session and the plugin's approval it was given in.
/// Whether grant `g` still holds: by the monotonic clock and the wall clock both, whichever ends
/// it first (the monotonic one stops while the computer sleeps; the card shows the wall time).
fn alive(g: &Grant, now: Instant, generation: u64, install: u64) -> bool {
    let holds = g.until.is_none_or(|(until, ms)| until > now && clock::now_ms() < ms);
    holds && g.generation == generation && g.install == install
}

fn changed(app: &AppHandle) -> PluginsState {
    agents::sync(app);
    let state = snapshot(app);
    let _ = app.emit(PLUGINS_EVENT, PluginEvent::Changed { state: state.clone() });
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
    let file = match open_file(&path, &mut options, false) {
        Ok(f) if f.metadata().is_ok_and(|m| m.is_file()) => Ok(f),
        // Not the log's file (a link, a pipe, a directory put in its place): it goes, and the log
        // starts anew.
        _ => {
            if std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir()) {
                let _ = std::fs::remove_dir_all(&path);
            } else {
                let _ = std::fs::remove_file(&path);
            }
            open_file(&path, &mut options, false)
        }
    };
    let Ok(mut file) = file else { return };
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
        // this line rather than empty.
        let trimmed = match read_bounded(&path, MAX_AUDIT_BYTES) {
            Ok(text) => trimmed_log(&String::from_utf8_lossy(&text)),
            Err(_) => format!("{line}\n"),
        };
        let _ = write_atomic(&path, trimmed.as_bytes());
    }
}

/// The log `text` cut to its last [`AUDIT_KEEP`] lines, of one plugin at most
/// [`AUDIT_KEEP_PER_QUOTA`] of each [`quota`].
fn trimmed_log(text: &str) -> String {
    let mut quotas = Quotas::new(AUDIT_KEEP_PER_QUOTA, AUDIT_KEEP_PER_CHAT);
    let mut kept: Vec<&str> = text
        .lines()
        .rev()
        .filter(|line| {
            let key = serde_json::from_str::<AuditEntry>(line).map_or_else(|_| (String::new(), 3, None), |e| quota(&e));
            quotas.fits(key)
        })
        .take(AUDIT_KEEP)
        .collect();
    kept.reverse();
    kept.iter().map(|l| format!("{l}\n")).collect()
}

/// The session ended (a sign-out or an expired session): no grant outlives it, and no plugin runs
/// until the next account is known.
pub(super) fn end_session(state: &AppState) {
    state.plugins.kept.clear();
    state.plugins.agents.end_approvals(None);
    let mut inner = lock(&state.plugins.inner);
    inner.grants.clear();
    inner.account = None;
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
    if !tauri::async_runtime::spawn_blocking(move || plugins_held(&base) && plugins_still_held(&base))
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
                    let Ok(e) = e else {
                        gone = false;
                        continue;
                    };
                    // What leads elsewhere (a link, a junction) is never gone into.
                    let leads_away = std::fs::symlink_metadata(e.path()).is_ok_and(|m| link_like(&m));
                    match e.file_type() {
                        Ok(t) if t.is_dir() && !leads_away => {
                            gone &= removed(&e.path().join(STORAGE));
                            gone &= remove_temporary(&e.path(), false);
                        }
                        // A link where a plugin's directory should be leads elsewhere: the link
                        // goes, not what it leads to. Only such a name: the registry and the other
                        // files of the plugins stay as they are, links or not.
                        Ok(t)
                            if (t.is_symlink() || leads_away) && plugin_dir_name(&e.file_name().to_string_lossy()) =>
                        {
                            gone &= removed_link(&e.path());
                        }
                        Ok(_) => {}
                        Err(_) => gone = false,
                    }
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
            for e in &mut inner.plugins {
                e.record.chat_key = new_chat_key();
                e.record.granted.clear();
            }
            return gone && save_registry(app, &mut inner).is_ok();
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
                r.granted.clear();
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
    // Whole, one at a time: the check, the removal of another's data and the note. One that
    // waited finds it done.
    let _noting = state.plugins.noting.lock().await;
    if !state.session.is_current(generation) || lock(&state.plugins.inner).account == Some(generation) {
        return;
    }
    let Ok(dir) = dir(app) else { return };
    let owner = owner_of(me);
    // The note of the first builds, in a file anyone who writes the directory could write, means
    // nothing now.
    let _ = std::fs::remove_file(dir.join(OWNER));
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
    // The data are this account's: plugins may run in this session, while it is the account
    // connected (checked under the lock a connection of another account is put in place under:
    // a note of the account before that comes late notes nothing).
    {
        let slot = state.live.lock().await;
        let _files = lock(&state.plugins.files);
        if state.session.is_current(generation) && slot.as_ref().is_some_and(|l| l.me.0 == me) {
            lock(&state.plugins.inner).account = Some(generation);
        }
    }
    restore_grants(app).await;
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
    ];
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if keep_own && name.ends_with(".tmp") && own.iter().any(|o| name.starts_with(o.as_str())) {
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
        format!("Плагины выключены до закрытия Мостика: выключение не записалось ({e})"),
        format!("The plugins are off until Mostik is closed: turning them off was not written ({e})"),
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

/// Asks the user in a window of the system, over the main window: `true` only for `ok`. The answer
/// that gives nothing, `keep`, is first, where Enter and the default button are (Windows, macOS):
/// the page asks for the window when it likes, and a key the user meant for the message field must
/// not approve. Closing the window gives nothing either.
async fn confirm(app: &AppHandle, title: String, message: String, keep: String, ok: String) -> bool {
    choose(app, title, message, keep, ok).await == Choice::Second
}

/// What the user picked in a window of [`choose`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Choice {
    First,
    Second,
    Cancel,
}

/// `text` as a window of the system takes it. The GTK one (Linux) gets the message as a printf
/// format (`gtk_message_dialog_format_secondary_text` in rfd): a `%` there would read and write
/// memory as the format says (a link's `%D0%BF`, a group's title, a plugin's name), so each is
/// doubled. A NUL ends the text short in every system's dialog, and makes rfd panic on GTK: none
/// stays (no text of the plugins has one, this is in case).
fn dialog_text(text: &str, format: bool) -> String {
    let text = text.replace('\0', "");
    if format && cfg!(all(unix, not(target_os = "macos"))) {
        return text.replace('%', "%%");
    }
    text
}

/// Asks the user in a window of the system with two answers and "Cancel"; closing it cancels.
async fn choose(app: &AppHandle, title: String, message: String, first: String, second: String) -> Choice {
    use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind, MessageDialogResult};
    let cancel = t(app, "Отмена".into(), "Cancel".into());
    let (title, message) = (dialog_text(&title, false), dialog_text(&message, true));
    let (first, second) = (dialog_text(&first, false), dialog_text(&second, false));
    let (tx, rx) = tokio::sync::oneshot::channel();
    let mut dialog = app
        .dialog()
        .message(message)
        .title(title)
        .kind(MessageDialogKind::Warning)
        .buttons(MessageDialogButtons::YesNoCancelCustom(
            first.clone(),
            second.clone(),
            cancel,
        ));
    if let Some(main) = app.get_webview_window("main") {
        dialog = dialog.parent(&main);
    }
    dialog.show_with_result(move |result| {
        let choice = match result {
            MessageDialogResult::Yes => Choice::First,
            MessageDialogResult::No => Choice::Second,
            MessageDialogResult::Custom(label) if label == first => Choice::First,
            MessageDialogResult::Custom(label) if label == second => Choice::Second,
            _ => Choice::Cancel,
        };
        let _ = tx.send(choice);
    });
    rx.await.unwrap_or(Choice::Cancel)
}

fn permission_text(app: &AppHandle, p: Permission) -> String {
    let (ru, en) = match p {
        Permission::Commands => (
            "выполнять свои слэш-команды и видеть их аргументы и название чата",
            "run its slash commands and see their arguments and the chat's title",
        ),
        Permission::MessageActions => (
            "добавлять пункты в меню сообщения и получать выбранное сообщение",
            "add items to a message's menu and get the message picked",
        ),
        Permission::Drafts => (
            "предлагать текст над полем ввода (вставляете его вы)",
            "offer text above the message field (you insert it)",
        ),
        Permission::Notices => ("показывать короткие уведомления", "show short notices"),
        Permission::Storage => ("хранить свои данные", "keep data of its own"),
        Permission::ReadChats => (
            "читать историю чатов, которые вы разрешите, на срок или без срока",
            "read the history of chats you allow, for a while or without an end",
        ),
        Permission::OpenLinks => (
            "просить открыть ссылку (каждую вы подтверждаете)",
            "ask to open links (you confirm each one)",
        ),
        Permission::Tools => (
            "отвечать ИИ-агентам, которых вы пустите (MCP): его ответы уходят агенту",
            "answer AI agents you let in (MCP): what it answers goes to the agent",
        ),
    };
    t(app, ru.into(), en.into())
}

/// The consent text for installing or turning on `m`, a module with hash `sha256`, signed by the
/// key with fingerprint `signed` if it is, replacing `old` if it does. What Mostik vouches for comes
/// first: what the plugin will be able to do and the warnings about it, the sandbox, the publisher
/// and what an update changes; then the plugin's own words (its commands and menu items, a few of
/// each, its name, version and description), each on one line and the description cut short, so
/// they cannot push the rest out of sight.
fn consent_text(app: &AppHandle, plugin: &Plugin, signed: Option<&str>, old: Option<&Record>) -> String {
    let (m, sha256) = (&plugin.manifest, &plugin.sha256);
    let mut lines = vec![t(app, "Плагин сможет:".into(), "The plugin will be able to:".into())];
    for p in &m.permissions {
        lines.push(format!("• {}", permission_text(app, *p)));
    }
    lines.extend(consent_warnings(app, m));
    lines.push(String::new());
    lines.push(t(
        app,
        "Он работает в песочнице: без доступа к файлам, сети, вашей сессии и чатам, которые вы не разрешили. \
         Сам он ничего не отправляет."
            .into(),
        "It runs in a sandbox: no access to files, the network, your session or chats you did not allow. \
         It sends nothing by itself."
            .into(),
    ));
    lines.push(match signed {
        Some(key) => t(
            app,
            format!("Подписан ключом издателя с отпечатком {key}."),
            format!("Signed by the publisher's key with the fingerprint {key}."),
        ),
        None => t(
            app,
            "Не подписан: кто его выпустил, Мостик проверить не может.".into(),
            "Not signed: Mostik cannot tell who made it.".into(),
        ),
    });
    if let Some(old) = old {
        lines.push(String::new());
        lines.extend(replacement_text(app, old, plugin));
    }
    lines.push(String::new());
    let few = |all: Vec<String>, more: fn(usize) -> (String, String)| {
        let n = all.len();
        let mut shown: Vec<String> = all.into_iter().take(CONSENT_LIST).collect();
        if n > CONSENT_LIST {
            let (ru, en) = more(n - CONSENT_LIST);
            shown.push(t(app, ru, en));
        }
        shown
    };
    if !m.commands.is_empty() {
        lines.push(t(app, "Команды:".into(), "Commands:".into()));
        let all = m
            .commands
            .iter()
            .map(|c| format!("  /{} {}", c.name, c.usage))
            .collect();
        lines.extend(few(all, |n| (format!("  и ещё {n}"), format!("  and {n} more"))));
    }
    if !m.message_actions.is_empty() {
        lines.push(t(app, "В меню сообщения:".into(), "In a message's menu:".into()));
        let all = m.message_actions.iter().map(|a| format!("  «{}»", a.title)).collect();
        lines.extend(few(all, |n| (format!("  и ещё {n}"), format!("  and {n} more"))));
    }
    if !m.tools.is_empty() || !m.prompts.is_empty() {
        lines.push(t(app, "Для ИИ-агентов:".into(), "For AI agents:".into()));
        let tools = m.tools.iter().map(|t| format!("  {} («{}»)", t.name, t.title));
        let prompts = m.prompts.iter().map(|p| {
            t(
                app,
                format!("  сценарий {} («{}»)", p.name, p.title),
                format!("  the prompt {} («{}»)", p.name, p.title),
            )
        });
        lines.extend(few(tools.chain(prompts).collect(), |n| {
            (format!("  и ещё {n}"), format!("  and {n} more"))
        }));
    }
    lines.push(t(
        app,
        format!("Плагин: {} {}", m.name, m.version),
        format!("Plugin: {} {}", m.name, m.version),
    ));
    lines.push(format!("ID: {}", m.id));
    lines.push(format!("SHA-256: {}…", &sha256[..32.min(sha256.len())]));
    if !m.description.is_empty() {
        lines.push(t(
            app,
            format!("Описание: {}", short(&m.description, 200)),
            format!("Description: {}", short(&m.description, 200)),
        ));
    }
    lines.join("\n")
}

/// How many commands and menu items the consent window lists; the rest are counted.
const CONSENT_LIST: usize = 5;

/// What the user should know about a set of permissions together: what a plugin reads may leave
/// through a draft the user sends or a link they open, and stays in its storage after the grant.
fn consent_warnings(app: &AppHandle, m: &Manifest) -> Vec<String> {
    let mut lines = vec![];
    if m.has(Permission::ReadChats) && m.has(Permission::Tools) {
        lines.push(t(
            app,
            "⚠ Тексты чатов, которые вы ему разрешите, уйдут ИИ-агентам, которых вы к нему пустите, и тем, кто \
             держит их модели."
                .into(),
            "⚠ The texts of chats you allow it go to the AI agents you let in to it and to those who run their \
             models."
                .into(),
        ));
    }
    if m.has(Permission::Tools) {
        lines.push(t(
            app,
            "⚠ Описания его инструментов и сценарии станут указаниями вашему агенту: их можно прочитать в \
             настройках плагина."
                .into(),
            "⚠ The descriptions of its tools and its prompts become instructions to your agent: read them in the \
             plugin's settings."
                .into(),
        ));
    }
    if m.has(Permission::Tools) && m.has(Permission::Storage) {
        lines.push(t(
            app,
            "⚠ Всё, что он хранит, он может отдать агенту.".into(),
            "⚠ Anything it keeps it can give to an agent.".into(),
        ));
    }
    if m.has(Permission::ReadChats) && (m.has(Permission::Drafts) || m.has(Permission::OpenLinks)) {
        lines.push(t(
            app,
            "⚠ Прочитанное в чатах плагин может вставить в предложенный текст или ссылку: проверяйте, что \
             отправляете и открываете."
                .into(),
            "⚠ What it reads in chats it can put into a text it offers or a link: check what you send and open.".into(),
        ));
    }
    if m.has(Permission::ReadChats) && m.has(Permission::Storage) {
        lines.push(t(
            app,
            "⚠ Прочитанное может остаться в его данных и после того, как разрешение на чтение кончится.".into(),
            "⚠ What it reads may stay in its data after the permission to read ends.".into(),
        ));
    }
    // What the user gives it themselves (a command's text, a message picked in the menu) goes the
    // same ways, and so does what their agent passes to its tools.
    let given = m.has(Permission::Commands) || m.has(Permission::MessageActions);
    if m.has(Permission::Tools) && (m.has(Permission::Drafts) || m.has(Permission::OpenLinks)) {
        lines.push(t(
            app,
            "⚠ То, что агент передаст его инструментам, плагин может вставить в предложенный текст или ссылку.".into(),
            "⚠ What the agent passes to its tools it can put into a text it offers or a link.".into(),
        ));
    }
    if !m.has(Permission::ReadChats)
        && given
        && (m.has(Permission::Drafts) || m.has(Permission::OpenLinks) || m.has(Permission::Storage))
    {
        lines.push(t(
            app,
            "⚠ То, что вы ему даёте (текст команды, выбранное сообщение), плагин может сохранить и вставить в \
             предложенный текст или ссылку, в том числе для другого чата."
                .into(),
            "⚠ What you give it (a command's text, a message you pick) it can keep and put into a text it offers \
             or a link, also for another chat."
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
fn name_clash(inner: &Inner, plugin: &Plugin, lang: Lang) -> Option<String> {
    let names = || Lang::ALL.into_iter().map(|l| plugin.manifest_in(l).name.as_str());
    inner
        .plugins
        .iter()
        .filter(|e| e.record.id != plugin.manifest.id && !inner.unverified.contains(&e.record.id))
        .find(|e| alike(e.record.names(), names))
        .map(|e| e.record.name_in(lang).to_owned())
}

/// The command name of another enabled plugin that `m` would take over, if any.
fn command_clash(inner: &Inner, m: &Manifest) -> Option<String> {
    inner
        .plugins
        .iter()
        .filter(|e| e.record.enabled && e.record.id != m.id)
        .filter_map(|e| e.plugin.as_ref())
        .flat_map(|p| p.manifest.commands.iter())
        .find(|c| m.commands.iter().any(|mine| mine.name == c.name))
        .map(|c| c.name.clone())
}

/// The tool or prompt of another enabled plugin that `m` would take the name of, if any: agents see
/// the tools of all plugins together.
fn tool_clash(inner: &Inner, m: &Manifest) -> Option<String> {
    inner
        .plugins
        .iter()
        .filter(|e| e.record.enabled && e.record.id != m.id)
        .filter_map(|e| e.plugin.as_ref())
        .flat_map(|p| agent_names(&p.manifest))
        .find(|n| agent_names(m).any(|mine| mine == *n))
        .map(str::to_owned)
}

/// The names of `m`'s tools and prompts, as agents see them.
fn agent_names(m: &Manifest) -> impl Iterator<Item = &str> {
    let tools = m.tools.iter().map(|t| t.name.as_str());
    tools.chain(m.prompts.iter().map(|p| p.name.as_str()))
}

/// Why a file is not a plugin, in the words of the interface when it is the contract's version.
fn load_error(app: &AppHandle, e: mostik_plugin_host::Error) -> String {
    match e {
        mostik_plugin_host::Error::Version(v) if v > mostik_plugin_api::API_VERSION => t(
            app,
            "Плагину нужна более новая версия Мостика".into(),
            "The plugin needs a newer version of Mostik".into(),
        ),
        mostik_plugin_host::Error::Version(_) => t(
            app,
            "Плагин собран для старой версии Мостика: его нужно пересобрать".into(),
            "The plugin is built for an older version of Mostik and needs a rebuild".into(),
        ),
        // The words of an error may come from the module (an import's name): on one line, short.
        e => mostik_plugin_api::cleaned(&e.to_string(), false, 300),
    }
}

/// Why a run failed, in the words of the interface when it was the time or the work.
fn run_error(app: &AppHandle, e: mostik_plugin_host::Error) -> String {
    match e {
        mostik_plugin_host::Error::TimedOut => t(
            app,
            "плагин работал слишком долго".into(),
            "the plugin took too long".into(),
        ),
        mostik_plugin_host::Error::OutOfFuel => t(
            app,
            "плагин сделал слишком много работы".into(),
            "the plugin did too much work".into(),
        ),
        // The words of an error may come from the module (an import's name): on one line, short.
        e => mostik_plugin_api::cleaned(&e.to_string(), false, 300),
    }
}

fn refuse_in_safe_mode(app: &AppHandle) -> Result<(), String> {
    if app.state::<AppState>().plugins.safe_mode {
        return Err(t(
            app,
            "Мостик запущен в безопасном режиме: плагины выключены".into(),
            "Mostik runs in safe mode: plugins are off".into(),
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
            "Прежние файлы ещё читаются: попробуйте позже".into(),
            "Files picked before are still being read: try again later".into(),
        ));
    }
    READING.fetch_add(1, Ordering::Relaxed);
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
    .map_err(|_| t(&app, "Файл не читается".into(), "The file does not read".into()))?
    .map_err(|e| e.to_string())?;
    let (wasm, signature) = read;
    let signature = signature.map_err(|e| {
        t(
            &app,
            format!("Подпись рядом с файлом не читается: {e}"),
            format!("The signature next to the file does not read: {e}"),
        )
    })?;
    let wasm = wasm.map_err(|e| {
        t(
            &app,
            format!("Файл не годится для плагина: {e}"),
            format!("The file does not do for a plugin: {e}"),
        )
    })?;
    // The module runs here only for its manifest, in the sandbox with nothing to ask for.
    let runtime = state.plugins.runtime.clone();
    let bytes = wasm.clone();
    let mut plugin = tauri::async_runtime::spawn_blocking(move || runtime.load(&bytes))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| load_error(&app, e))?;
    plugin.speak(lang(&app));
    let m = plugin.manifest.clone();
    let signed = match &m.publisher {
        // A signature the module names no key for: whoever expects a signed plugin gets another.
        None if signature.is_some() => {
            return Err(t(
                &app,
                format!(
                    "Рядом с файлом лежит подпись {}.minisig, но модуль не называет ключ издателя: это не тот плагин, \
                     что подписан",
                    file_name(&path)
                ),
                format!(
                    "A signature {}.minisig lies next to the file, but the module names no publisher's key: it is \
                     not the plugin that was signed",
                    file_name(&path)
                ),
            ));
        }
        None => None,
        Some(key) => {
            let Some(signature) = &signature else {
                return Err(t(
                    &app,
                    format!(
                        "Плагин подписан, но рядом с файлом нет подписи {}.minisig",
                        file_name(&path)
                    ),
                    format!(
                        "The plugin is signed, but there is no signature {}.minisig next to the file",
                        file_name(&path)
                    ),
                ));
            };
            let id = mostik_plugin_host::verify_publisher(&wasm, key, signature).map_err(|e| {
                t(
                    &app,
                    format!("Подпись плагина не подтверждается: {e}"),
                    format!("The plugin's signature does not verify: {e}"),
                )
            })?;
            Some(id)
        }
    };
    let installed = {
        let inner = lock(&state.plugins.inner);
        inner.problem_refuses(&app)?;
        if let Some(clash) = command_clash(&inner, &m) {
            return Err(t(
                &app,
                format!("Команду /{clash} уже выполняет другой плагин"),
                format!("Another plugin already runs /{clash}"),
            ));
        }
        if let Some(clash) = tool_clash(&inner, &m) {
            return Err(t(
                &app,
                format!("Инструмент {clash} для ИИ-агентов уже даёт другой плагин"),
                format!("Another plugin already gives agents the tool {clash}"),
            ));
        }
        if let Some(other) = name_clash(&inner, &plugin, lang(&app)) {
            return Err(t(
                &app,
                format!("Уже установлен плагин с таким же именем: «{other}»"),
                format!("A plugin of the same name is installed: “{other}”"),
            ));
        }
        let installed = inner.entry(&m.id).map(|e| e.record.clone());
        (installed, inner.unverified.contains(&m.id))
    };
    let (installed, untrusted) = installed;
    // What is installed as far as Mostik can vouch for it: a record that did not verify counts as
    // none (its name, version, permissions and publisher are whatever wrote it), and its data do
    // not go over.
    let trusted = installed.as_ref().filter(|_| !untrusted);
    // A signed plugin is replaced only by its publisher.
    if let Some(key) = trusted.and_then(|r| r.publisher.as_ref())
        && m.publisher.as_ref() != Some(key)
    {
        return Err(t(
            &app,
            format!(
                "Плагин {} уже установлен от другого издателя: этот файл подписан не его ключом. Чтобы \
                 поставить этот файл, сначала удалите установленный плагин (его данные удалятся).",
                m.id
            ),
            format!(
                "Plugin {} is installed from another publisher: this file is not signed by its key. To \
                 install this file, remove the installed plugin first (its data will be removed).",
                m.id
            ),
        ));
    }
    let mut text = consent_text(&app, &plugin, signed.as_deref(), trusted);
    if untrusted {
        text = format!(
            "{}\n\n{text}",
            t(
                &app,
                "⚠ Запись установленного плагина с этим ID изменена не Мостиком: его данные и настройки будут удалены."
                    .into(),
                "⚠ The record of the installed plugin of this ID was changed by something other than Mostik: its data \
                 and settings will be removed."
                    .into(),
            )
        );
    }
    let keep_data = match trusted {
        None => {
            let title = t(&app, "Установить плагин?".into(), "Install the plugin?".into());
            let ok = t(&app, "Установить".into(), "Install".into());
            let keep = t(&app, "Не устанавливать".into(), "Do not install".into());
            if !confirm(&app, title, text, keep, ok).await {
                audit(&app, &m.id, "install", None, "cancelled");
                return Ok(snapshot(&app));
            }
            false
        }
        Some(old) => {
            let title = t(&app, "Обновить плагин?".into(), "Update the plugin?".into());
            if old.publisher.is_some() {
                // The same publisher signed both: its data go over, as an app's do on update (the
                // window says so in its part on the update, see `replacement_text`).
                let ok = t(&app, "Обновить".into(), "Update".into());
                let keep = t(&app, "Не обновлять".into(), "Do not update".into());
                if !confirm(&app, title, text, keep, ok).await {
                    audit(&app, &m.id, "install", None, "cancelled");
                    return Ok(snapshot(&app));
                }
                true
            } else {
                // Two windows, each with the answer that gives nothing first, where Enter and the
                // default button are: whether to update at all, then, if the plugin has data,
                // whether the new module gets them.
                let ok = t(&app, "Обновить".into(), "Update".into());
                let keep = t(&app, "Не обновлять".into(), "Do not update".into());
                if !confirm(&app, title, text, keep, ok).await {
                    audit(&app, &m.id, "install", None, "cancelled");
                    return Ok(snapshot(&app));
                }
                let has_data = real_plugin_dir(&dir(&app)?, &m.id).is_ok_and(|d| !missing(&d.join(STORAGE)));
                if has_data {
                    let title = t(
                        &app,
                        "Оставить данные плагина?".into(),
                        "Keep the plugin's data?".into(),
                    );
                    let message = t(
                        &app,
                        format!(
                            "«{}» не подписан: Мостик не может проверить, что новый файл от того же автора. Если \
                             оставить данные, новый модуль получит всё, что накопил прежний.",
                            m.name
                        ),
                        format!(
                            "“{}” is not signed: Mostik cannot tell the new file comes from the same author. If its \
                             data stay, the new module gets everything the old one kept.",
                            m.name
                        ),
                    );
                    let erase = t(&app, "Удалить данные".into(), "Remove its data".into());
                    let stay = t(&app, "Оставить данные".into(), "Keep its data".into());
                    match choose(&app, title, message, erase, stay).await {
                        Choice::First => false,
                        Choice::Second => true,
                        Choice::Cancel => {
                            audit(&app, &m.id, "install", None, "cancelled");
                            return Ok(snapshot(&app));
                        }
                    }
                } else {
                    false
                }
            }
        }
    };
    let base = dir(&app)?;
    let plugin_dir = plugin_dir(&base, &m.id);
    // `files` before `inner`, as everywhere (a storage write holds `files` and checks `inner`).
    let files = lock(&state.plugins.files);
    let mut inner = lock(&state.plugins.inner);
    // What the window showed is still what is installed (operations go one at a time; this is
    // what a sign-out meanwhile would change).
    if inner.entry(&m.id).map(|e| &e.record) != installed.as_ref() {
        return Err(t(
            &app,
            "Плагины изменились, пока было открыто окно: попробуйте ещё раз".into(),
            "The plugins changed while the window was open: try again".into(),
        ));
    }
    private_dir(&plugin_dir)?;
    // An update goes in steps that can each be undone: the old data are moved aside (not removed)
    // when they are not to stay, the new module is written beside the old one, the registry
    // names it, and only then does it take the old one's place and the old data go. If a step
    // fails, the plugin stays as it was, its data included. If the old data cannot be moved
    // (a file held open on Windows), nothing is installed, rather than the new module getting
    // them against the choice.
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
            &app,
            "Прежние данные плагина не удалились, обновление не установлено".into(),
            "The plugin's former data could not be removed, so the update is not installed".into(),
        ));
    }
    let mut moved = false;
    if !keep_data {
        match std::fs::rename(&storage, &aside) {
            Ok(()) => moved = true,
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                return Err(t(
                    &app,
                    format!("Данные плагина не удалились, обновление не установлено: {e}"),
                    format!("The plugin's data could not be removed, so the update is not installed: {e}"),
                ));
            }
            Err(_) => {}
        }
    }
    // Only what this attempt moved goes back.
    let put_back = || {
        if moved {
            let _ = std::fs::rename(&aside, &storage);
        }
    };
    let staged = plugin_dir.join("plugin.wasm.new.tmp");
    if let Err(e) = write_atomic(&staged, &wasm) {
        put_back();
        return Err(e);
    }
    let mut record = Record {
        id: m.id.clone(),
        sha256: plugin.sha256.clone(),
        permissions: vec![],
        enabled: true,
        installed_ms: clock::now_ms(),
        name: String::new(),
        version: String::new(),
        description: String::new(),
        commands: vec![],
        message_actions: vec![],
        texts: BTreeMap::new(),
        // As its data do, and only from the same publisher: an unsigned file may be anyone's.
        granted: trusted
            .filter(|r| keeps_granted(r, &m))
            .map(|r| r.granted.clone())
            .unwrap_or_default(),
        // The user's own switches stay with a new build.
        settings: trusted.map(|r| r.settings.clone()).unwrap_or_default(),
        tools_off: trusted.map(|r| r.tools_off.clone()).unwrap_or_default(),
        tools_sha: None,
        icon: None,
        publisher: m.publisher.clone(),
        install: inner.next_install(),
        // Chat IDs it kept in its data still mean the same chats when the data stay.
        chat_key: match &installed {
            Some(old) if keep_data && !old.chat_key.is_empty() => old.chat_key.clone(),
            _ => new_chat_key(),
        },
        mac: String::new(),
    };
    approve(&mut record, &plugin);
    let records = records_with(&inner, &m.id, record.clone());
    if let Err(e) = save_records(&app, &mut inner, records, Some(&m.id)) {
        let _ = std::fs::remove_file(&staged);
        put_back();
        return Err(e);
    }
    // The registry names the new module now: should this last step fail (the old file held open
    // on Windows, say), the old file no longer matches it, and the plugin is off, here as at the
    // next start, until it is installed again; its old data are kept.
    if let Err(e) = std::fs::rename(&staged, plugin_dir.join(MODULE)) {
        let _ = std::fs::remove_file(&staged);
        // The data let go stay gone: the registry is the new record's now, and data set aside
        // back in place would go to whatever is approved for it next.
        if moved {
            let _ = std::fs::remove_file(&aside);
        }
        inner.plugins.retain(|e| e.record.id != m.id);
        inner.grants.remove(&m.id);
        inner.unverified.remove(&m.id);
        inner.plugins.push(Entry {
            record: Record {
                enabled: false,
                ..record
            },
            plugin: None,
            problem: Some("the module could not be put in place: install the plugin again".into()),
            icon: icon::Drawn::default(),
        });
        drop(inner);
        drop(files);
        changed(&app);
        return Err(e.to_string());
    }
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
    inner.plugins.retain(|e| e.record.id != m.id);
    inner.grants.remove(&m.id);
    inner.unverified.remove(&m.id);
    // The language may be another since the window opened.
    plugin.speak(lang(&app));
    inner.plugins.push(Entry {
        record,
        plugin: Some(plugin),
        problem: None,
        icon: icon::Drawn::default(),
    });
    drop(inner);
    drop(files);
    audit(&app, &m.id, "install", None, "ok");
    restore_later(&app);
    Ok(changed(&app))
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

/// What an update changes, for its window: the version (an older one or one that does not compare
/// with a warning) and the permissions it adds.
fn replacement_text(app: &AppHandle, old: &Record, plugin: &Plugin) -> Vec<String> {
    let m = &plugin.manifest;
    let old_name = old.name_in(lang(app));
    let mut lines = vec![t(
        app,
        format!(
            "Заменяет установленный «{}» {} версией {}.",
            old_name, old.version, m.version
        ),
        format!(
            "Replaces the installed “{}” {} with version {}.",
            old_name, old.version, m.version
        ),
    )];
    match compare_versions(&m.version, &old.version) {
        Some(std::cmp::Ordering::Less) => lines.push(t(
            app,
            "⚠ Это более старая версия, чем установлена.".into(),
            "⚠ This is an older version than the installed one.".into(),
        )),
        None if m.version != old.version => lines.push(t(
            app,
            "⚠ Версии не сравнить: может быть, это более старая.".into(),
            "⚠ The versions do not compare: this may be an older one.".into(),
        )),
        _ => {}
    }
    let new: Vec<String> = m
        .permissions
        .iter()
        .filter(|p| !old.permissions.contains(p))
        .map(|p| format!("• {}", permission_text(app, *p)))
        .collect();
    if !new.is_empty() {
        lines.push(t(app, "Новые права:".into(), "New permissions:".into()));
        lines.extend(new);
    }
    let kept = old.granted.len();
    if kept > 0 && keeps_granted(old, m) {
        lines.push(t(
            app,
            format!("⚠ Сохранит доступ к чатам, который вы дали без срока: {kept}."),
            format!("⚠ It keeps the access to chats you gave without an end: {kept}."),
        ));
    } else if kept > 0 {
        lines.push(t(
            app,
            "Доступ к чатам, который вы дали без срока, кончится: дайте его новой версии заново.".into(),
            "The access to chats you gave without an end ends: give it to the new version anew.".into(),
        ));
    }
    let sha = plugin_tools_sha(plugin);
    if old.tools_sha.is_some() && sha.is_some() && old.tools_sha != sha {
        lines.push(t(
            app,
            "⚠ Изменились инструменты или сценарии для ИИ-агентов.".into(),
            "⚠ The tools or prompts for AI agents are different.".into(),
        ));
    }
    lines.push(if old.publisher.is_some() {
        t(
            app,
            "Данные плагина сохранятся: новый файл подписан тем же издателем.".into(),
            "The plugin's data stay: the new file is signed by the same publisher.".into(),
        )
    } else {
        t(
            app,
            "⚠ Установленный плагин не подписан, поэтому Мостик не может проверить, что новый файл от того же \
             автора. Если оставить данные, новый модуль получит всё, что накопил прежний."
                .into(),
            "⚠ The installed plugin is not signed, so Mostik cannot tell the new file comes from the same \
             author. If its data stay, the new module gets everything the old one kept."
                .into(),
        )
    });
    lines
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
            "Сначала закончите с другим окном плагинов".into(),
            "Finish with the other window of the plugins first".into(),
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
                "Список плагинов изменён не Мостиком: сначала примите его в «Настройки → Плагины»".into(),
                "The list of plugins was changed outside Mostik: first accept it in Preferences → Plugins".into(),
            ));
        }
        match &self.problem {
            Some(problem) => Err(t(
                app,
                format!("Список плагинов не читается, менять его нельзя: {problem}"),
                format!("The list of plugins does not read, so it cannot change: {problem}"),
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
        inner.grants.remove(&id);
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
        if was_on {
            audit(&app, &id, "disable", None, "ok");
        }
        let state = changed(&app);
        return kept.map(|()| state).map_err(|e| off_unsaved(&app, &e));
    }
    refuse_in_safe_mode(&app)?;
    let _one = one_at_a_time(&app, &state)?;
    let (loaded, problem, before) = {
        let inner = lock(&state.plugins.inner);
        inner.problem_refuses(&app)?;
        let e = inner.entry(&id).ok_or("no such plugin")?;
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
            let entry = tauri::async_runtime::spawn_blocking(move || load_entry(&runtime, &dir, record))
                .await
                .map_err(|e| e.to_string())?;
            match (entry.plugin, entry.problem) {
                (Some(plugin), None) => plugin,
                (_, problem) => {
                    return Err(problem.unwrap_or_else(|| {
                        t(&app, "Плагин не загружается".into(), "The plugin does not load".into())
                    }));
                }
            }
        }
    };
    plugin.speak(lang(&app));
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
                format!("Подпись издателя не подтверждается ({e}): установите плагин заново из файла с подписью"),
                format!(
                    "The publisher's signature does not verify ({e}): install the plugin again from its signed file"
                ),
            ));
        }
    }
    let (clash, same_tool, same_name) = {
        let inner = lock(&state.plugins.inner);
        (
            command_clash(&inner, &plugin.manifest),
            tool_clash(&inner, &plugin.manifest),
            name_clash(&inner, &plugin, lang(&app)),
        )
    };
    if let Some(clash) = same_tool {
        return Err(t(
            &app,
            format!("Инструмент {clash} для ИИ-агентов уже даёт другой плагин"),
            format!("Another plugin already gives agents the tool {clash}"),
        ));
    }
    if let Some(other) = same_name {
        return Err(t(
            &app,
            format!("Уже установлен плагин с таким же именем: «{other}»"),
            format!("A plugin of the same name is installed: “{other}”"),
        ));
    }
    if let Some(clash) = clash {
        return Err(t(
            &app,
            format!("Команду /{clash} уже выполняет другой плагин"),
            format!("Another plugin already runs /{clash}"),
        ));
    }
    let signed = before.publisher.as_deref().and_then(mostik_plugin_host::publisher_id);
    // A record that did not verify and names no publisher: Mostik cannot tell this is the module
    // the user installed, so it gets nothing of the plugin's (data, chat IDs, switches).
    // (Signed or not: whoever wrote the record may have signed the module with a key of their own.)
    let fresh = unverified;
    let title = t(&app, "Включить плагин?".into(), "Turn the plugin on?".into());
    let ok = t(&app, "Включить".into(), "Turn on".into());
    let keep = t(&app, "Не включать".into(), "Do not turn on".into());
    let mut text = consent_text(&app, &plugin, signed.as_deref(), None);
    let granted = before.granted.len();
    if !fresh && granted > 0 {
        text = format!(
            "{text}\n\n{}",
            t(
                &app,
                format!("⚠ Снова сможет читать чаты, доступ к которым вы дали без срока: {granted}."),
                format!("⚠ It will again be able to read the chats you let it read without an end: {granted}."),
            )
        );
    }
    if fresh {
        text = format!(
            "{}\n\n{text}",
            t(
                &app,
                "⚠ Запись этого плагина изменена не Мостиком, и Мостик не может подтвердить, что это тот модуль, \
                 который вы ставили. Если включить, его данные и настройки будут удалены."
                    .into(),
                "⚠ The record of this plugin was changed by something other than Mostik, which cannot tell this \
                 is the module you installed. If you turn it on, its data and settings are removed."
                    .into(),
            )
        );
    }
    if !confirm(&app, title, text, keep, ok).await {
        audit(&app, &id, "enable", None, "cancelled");
        return Ok(snapshot(&app));
    }
    // `files` before `inner`, as everywhere: the data of a fresh plugin go under it.
    let files = lock(&state.plugins.files);
    let mut inner = lock(&state.plugins.inner);
    let install = inner.next_install();
    let clash = command_clash(&inner, &plugin.manifest).or_else(|| tool_clash(&inner, &plugin.manifest));
    let Some(e) = inner.plugins.iter_mut().find(|e| e.record.id == id) else {
        // Removed meanwhile (`snapshot` takes the lock itself).
        drop(inner);
        return Ok(snapshot(&app));
    };
    // The window approved this module: if the record changed meanwhile, nothing is turned on.
    if e.record != before || e.record.sha256 != plugin.sha256 || clash.is_some() {
        return Err(t(
            &app,
            "Плагины изменились, пока было открыто окно: попробуйте ещё раз".into(),
            "The plugins changed while the window was open: try again".into(),
        ));
    }
    let mut record = e.record.clone();
    approve(&mut record, &plugin);
    record.enabled = true;
    record.install = install;
    if fresh {
        record.granted.clear();
        record.settings.clear();
        record.tools_off.clear();
        record.chat_key = new_chat_key();
        let plugin_dir = real_plugin_dir(&dir(&app)?, &id)?;
        // Data an update set aside go too: they would come back at the next start.
        let storage = plugin_dir.join(STORAGE);
        if !remove_temporary(&plugin_dir, false) | !removed(&storage) {
            return Err(t(
                &app,
                "Данные плагина не удалились, плагин не включён".into(),
                "The plugin's data could not be removed, so it is not turned on".into(),
            ));
        }
    }
    let records = records_with(&inner, &id, record.clone());
    save_records(&app, &mut inner, records, Some(&id))?;
    inner.unverified.remove(&id);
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
    }
    let records = records_with(&inner, &id, record.clone());
    save_records(&app, &mut inner, records, None)?;
    if let Some(e) = inner.plugins.iter_mut().find(|e| e.record.id == id) {
        e.record = record;
    }
    drop(inner);
    if before != Some(on) {
        audit(&app, &id, "setting", None, "ok");
    }
    Ok(changed(&app))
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
    if record.tools_off == before {
        drop(inner);
        return Ok(snapshot(&app));
    }
    // Taking away takes effect now, whatever the disk says.
    let off = record.tools_off.len() > before.len();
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
    saved.map(|()| state)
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
        return Err("another Mostik may run with this data directory".into());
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
    app.state::<AppState>().plugins.agents.may_ask(&id);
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
        inner.grants.remove(&id);
        inner.runs.remove(&id);
        inner.links.remove(&id);
        inner.switches.remove(&id);
        inner.tools.remove(&id);
    }
    lock(&state.plugins.runs).remove(&id);
    // The directory is the hash of the installed ID; a plugin of the first builds may still be in
    // one named by its ID, which goes too.
    let base = dir(&app)?;
    let left = {
        let _files = lock(&state.plugins.files);
        let gone = |path: PathBuf| match std::fs::remove_dir_all(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Some(format!("{}: {e}", path.display())),
            _ => None,
        };
        let left: Vec<String> = [Some(plugin_dir(&base, &before.id)), legacy_dir(&base, &before.id)]
            .into_iter()
            .flatten()
            .filter_map(gone)
            .collect();
        (!left.is_empty()).then(|| left.join("; "))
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
            format!("The plugin is removed, but its files stay: {left}"),
        )),
    }
}

/// Lets a plugin read chats for some hours, once the user agrees; the titles shown are the
/// backend's own, not the page's. The grant is for the approval of the plugin and the session the
/// window was opened in.
#[tauri::command]
pub async fn grant_plugin_chats(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    args: Args<cmd::GrantPluginChats>,
) -> Result<Out<cmd::GrantPluginChats>, String> {
    let PluginGrantArgs { id, mut chats, hours } = args;
    refuse_in_safe_mode(&app)?;
    ensure_loaded(&app).await;
    // Each chat once, in the order asked.
    let mut seen = BTreeSet::new();
    chats.retain(|c| seen.insert(c.0.clone()));
    if chats.is_empty() || chats.len() > MAX_GRANT_CHATS || hours.is_some_and(|h| !(1..=MAX_GRANT_HOURS).contains(&h)) {
        return Err(format!("1 to {MAX_GRANT_CHATS} chats for 1 to {MAX_GRANT_HOURS} hours"));
    }
    let _one = one_at_a_time(&app, &state)?;
    let generation = state.session.current();
    account_known(&app, generation).await;
    let (name, install, storage, answers, key) = {
        let inner = lock(&state.plugins.inner);
        // As a run: only once the plugins' data are known to be this account's.
        if inner.account != Some(generation) {
            return Err(t(
                &app,
                "Плагины не работают, пока Мостик не узнал ваш аккаунт: переподключитесь или войдите снова".into(),
                "Plugins do not run until Mostik knows your account: reconnect or sign in again".into(),
            ));
        }
        let e = inner
            .plugins
            .iter()
            .find(|e| e.record.id == id && e.record.enabled && e.plugin.is_some())
            .ok_or("the plugin is off")?;
        if !e.record.permissions.contains(&Permission::ReadChats) {
            return Err("the plugin may not read chats".into());
        }
        let storage = e.record.permissions.contains(&Permission::Storage);
        let answers = e.record.permissions.contains(&Permission::Tools);
        (
            e.record.name_in(lang(&app)).to_owned(),
            e.record.install,
            storage,
            answers,
            e.record.chat_key.clone(),
        )
    };
    let live = live(&state).await?;
    let titled: Vec<(String, String)> = {
        let sh = live.shared.lock().map_err(|e| e.to_string())?;
        // One left since it was picked, or with nothing to name it by, is not given: the window
        // names those that are.
        chats
            .iter()
            .filter(|c| !sh.service.contains(&c.0))
            .filter_map(|c| {
                let title = sh.titles.get(&c.0)?;
                Some((c.0.clone(), grant_title(&app, &live.me.0, &c.0, title)))
            })
            .collect()
    };
    if titled.is_empty() {
        return Err(t(
            &app,
            "Этих чатов больше нет в списке: доступ не выдан".into(),
            "These chats are no longer in the list: no access was given".into(),
        ));
    }
    let list = chats_listed(&app, &titled);
    let term = match hours {
        Some(h) => t(
            &app,
            format!("{h} ч или до выхода из аккаунта"),
            format!("for {h} h or until you sign out"),
        ),
        None => t(
            &app,
            "без срока, и после перезапуска тоже, пока вы не отзовёте доступ, не выйдете из чата или аккаунта и не \
             удалите плагин"
                .into(),
            "without an end, also after a restart, until you revoke the access, leave the chat, sign out or remove \
             the plugin"
                .into(),
        ),
    };
    let title = t(&app, "Разрешить чтение чатов?".into(), "Allow reading chats?".into());
    let kept = if storage {
        t(
            &app,
            " и может остаться в его данных после того, как разрешение кончится".into(),
            " and may stay in its data after the permission ends".into(),
        )
    } else {
        String::new()
    };
    // Every chat of the plugin is read by the agents let in to it: those now, and any later.
    let to_agents = if answers {
        let now = state.plugins.agents.let_in(&id, install, generation);
        let who = if now.is_empty() {
            String::new()
        } else {
            let names = now.iter().map(|n| format!("«{n}»")).collect::<Vec<_>>().join(", ");
            t(&app, format!(" (сейчас: {names})"), format!(" (now: {names})"))
        };
        t(
            &app,
            format!(
                "⚠ Эти тексты уйдут ИИ-агентам, которых вы пустили или пустите к плагину{who}, и тем, кто держит \
                 их модели.\n\n"
            ),
            format!(
                "⚠ These texts go to the AI agents you let in to the plugin, now or later{who}, and to those who \
                 run their models.\n\n"
            ),
        )
    } else {
        String::new()
    };
    let message = t(
        &app,
        format!(
            "{to_agents}Прочитанное попадает в плагин{kept}.\n\n«{name}» сможет читать историю этих чатов {term}:\n{list}"
        ),
        format!(
            "{to_agents}What it reads goes into the plugin{kept}.\n\n“{name}” will be able to read the history of these chats {term}:\n{list}"
        ),
    );
    let ok = t(&app, "Разрешить".into(), "Allow".into());
    let keep = t(&app, "Не разрешать".into(), "Do not allow".into());
    if !confirm(&app, title, message, keep, ok).await {
        audit_in(&app, generation, &id, "grant", None, "cancelled");
        return Ok(snapshot(&app));
    }
    let duration = hours.map(|h| Duration::from_secs(u64::from(h) * 3600));
    // Only chats that are still the user's: one left while the window was open (on another
    // device) is not granted, to be read once they join it again.
    let left = lock(&state.plugins.inner).left;
    let titled: Vec<(String, String)> = {
        let now = super::live(&state).await?;
        let sh = now.shared.lock().map_err(|e| e.to_string())?;
        titled
            .into_iter()
            .filter(|(chat, _)| sh.titles.contains_key(chat) && !sh.service.contains(chat))
            .collect()
    };
    let granted: Vec<String> = titled.iter().map(|(chat, _)| chat.clone()).collect();
    if titled.is_empty() {
        return Err(t(
            &app,
            "Этих чатов больше нет в списке: доступ не выдан".into(),
            "These chats are no longer in the list: no access was given".into(),
        ));
    }
    {
        let mut inner = lock(&state.plugins.inner);
        // Given to the approval and the session the window was for, or not at all.
        if inner.current(&id, install).is_none()
            || !state.session.is_current(generation)
            || inner.account != Some(generation)
            || inner.left != left
        {
            return Err(t(
                &app,
                "Плагины или список чатов изменились, пока было открыто окно: попробуйте ещё раз".into(),
                "The plugins or the list of chats changed while the window was open: try again".into(),
            ));
        }
        let now = Instant::now();
        let others = inner.grants.get(&id).into_iter().flatten();
        let others = others.filter(|g| alive(g, now, generation, install) && !granted.contains(&g.chat));
        if others.count() + granted.len() > MAX_GRANTS {
            return Err(t(
                &app,
                format!("Плагин может читать не больше {MAX_GRANTS} чатов сразу: сначала отзовите лишние"),
                format!("A plugin may read {MAX_GRANTS} chats at most: revoke some first"),
            ));
        }
        // What has no end is written before it is given, and a grant with an end takes its place.
        let mut record = inner.entry(&id).map(|e| e.record.clone()).ok_or("the plugin is off")?;
        record.granted.retain(|g| !granted.contains(&g.chat));
        if duration.is_none() {
            let owner = owner_of(&live.me.0);
            record.granted.extend(granted.iter().map(|chat| Granted {
                chat: chat.clone(),
                owner: owner.clone(),
            }));
        }
        if inner.entry(&id).is_some_and(|e| e.record.granted != record.granted) {
            inner.problem_refuses(&app)?;
            let records = records_with(&inner, &id, record.clone());
            save_records(&app, &mut inner, records, None)?;
            if let Some(e) = inner.plugins.iter_mut().find(|e| e.record.id == id) {
                e.record.granted = record.granted;
            }
        }
        let grants = inner.grants.entry(id.clone()).or_default();
        for (chat, title) in titled {
            grants.retain(|g| g.chat != chat);
            grants.push(Grant {
                seen_as: seen_as(&key, &chat),
                chat,
                title,
                until: duration.map(|d| (now + d, clock::now_ms() + d.as_millis() as u64)),
                generation,
                install,
                read: 0,
                since: now,
                number: next_grant(),
            });
        }
    }
    if granted.len() > GRANT_LOGGED {
        audit_in(&app, generation, &id, "grant", None, "ok");
    } else {
        for chat in &granted {
            audit_in(&app, generation, &id, "grant", Some(chat), "ok");
        }
    }
    Ok(changed(&app))
}

#[tauri::command]
pub async fn revoke_plugin_chats(
    app: AppHandle,
    args: Args<cmd::RevokePluginChats>,
) -> Result<Out<cmd::RevokePluginChats>, String> {
    let PluginRevokeArgs { id, chats } = args;
    ensure_loaded(&app).await;
    let revoked = |chat: &str| chats.is_empty() || chats.iter().any(|c| c.0 == chat);
    let (ended, kept) = {
        let state = app.state::<AppState>();
        state.plugins.kept.clear();
        let mut inner = lock(&state.plugins.inner);
        let mut ended = inner.grants.get_mut(&id).is_some_and(|grants| {
            let before = grants.len();
            grants.retain(|g| !revoked(&g.chat));
            grants.len() != before
        });
        let mut written = vec![];
        if let Some(e) = inner.plugins.iter_mut().find(|e| e.record.id == id) {
            let before = e.record.granted.len();
            e.record.granted.retain(|g| !revoked(&g.chat));
            if e.record.granted.len() != before {
                ended = true;
                written.push(id.clone());
            }
        }
        // Taken away now, whatever the disk says.
        let kept = save_ended(&app, &mut inner, &written);
        (ended, kept)
    };
    let unsaved = |e: String| {
        t(
            &app,
            format!("Доступ закрыт до закрытия Мостика: отзыв не записался ({e})"),
            format!("The access is ended until Mostik is closed: that was not written ({e})"),
        )
    };
    // Only when grants of an installed plugin ended: never any string the page sent, nor a line
    // for nothing done, which would push the plugin's real lines out of the log.
    if !ended {
        kept.map_err(unsaved)?;
        return Ok(snapshot(&app));
    }
    // The chat when it is one: a list would push the plugin's other lines out of the log.
    let one = chats.first().filter(|_| chats.len() == 1).map(|c| c.0.as_str());
    audit(&app, &id, "revoke", one, "ok");
    let state = changed(&app);
    kept.map(|()| state).map_err(unsaved)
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

/// At exit: the agents' socket goes.
pub fn release_agents(app: &AppHandle) {
    agents::release(app);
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
        "Accept the list of plugins?".into(),
    );
    let message = t(
        &app,
        "Список установленных плагинов изменён не Мостиком: удалён, очищен или заменён старой копией или \
         чужой записью. Если принять его как есть, плагины из него останутся выключенными, пока вы не включите \
         каждый заново (его данные при этом удалятся), а пропавшие из него не вернутся: их придётся установить \
         снова."
            .into(),
        "The list of installed plugins was changed outside Mostik: removed, emptied, or replaced by an older copy \
         or by records of another. If you accept it as it is, its plugins stay off until you turn each on again \
         (which removes its data), and plugins missing from it do not come back: install them again."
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
        state.plugins.agents.end_approvals(None);
        let mut inner = lock(&state.plugins.inner);
        // New numbers too, so no window open now turns one on again (see `set_plugin_enabled`).
        let first = inner.next_install();
        let mut any = inner.grants.values().any(|g| !g.is_empty());
        for (n, e) in (first..).zip(inner.plugins.iter_mut()) {
            any |= e.record.enabled || !e.record.granted.is_empty();
            e.record.enabled = false;
            e.record.install = n;
            e.record.granted.clear();
            e.plugin = None;
        }
        let last = inner.plugins.iter().map(|e| e.record.install).max().unwrap_or(0);
        inner.last_install = inner.last_install.max(last);
        inner.grants.clear();
        let kept = if inner.problem.is_none() {
            save_registry(&app, &mut inner).or_else(|e| note_off(&app, &[(ALL_OFF, first)]).map_err(|_| e))
        } else {
            Ok(())
        };
        (any, kept)
    };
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
        Err(e) => return Err(format!("the log does not read: {e}")),
    };
    Ok(shown_log(&String::from_utf8_lossy(&text)))
}

/// Which quota of the log a line counts against, with its plugin: what the user did (installs,
/// turning on and off, grants, agents let in), each chat a plugin read, the links it opened, the
/// calls of its tools and its searches, the switches of its tools, and the rest (its commands, offers, notices, storage, and
/// everything it was refused). A plugin that calls on and on, asks for what it is refused, or reads
/// one chat over and over, and an agent that calls its tools, push out only lines of that kind,
/// never the lines that say what else it was allowed or got.
fn quota(e: &AuditEntry) -> (String, u8, Option<String>) {
    let (kind, chat) = match (e.event.as_str(), e.outcome.as_str()) {
        (
            "install" | "enable" | "disable" | "disable_all" | "remove" | "grant" | "revoke" | "accept_list" | "agent"
            | "agent_off",
            _,
        ) => (0, None),
        ("read", "ok") => (1, e.chat_id.as_ref().map(|c| c.0.clone())),
        ("open_link", "ok") => (2, None),
        ("tool" | "search", _) => (4, None),
        ("tools" | "limit", _) => (5, None),
        _ => (3, None),
    };
    (e.plugin.clone(), kind, chat)
}

/// What the log shows: its last [`AUDIT_SHOWN`] lines, newest first, of one plugin at most
/// [`AUDIT_SHOWN_PER_QUOTA`] of each [`quota`], so a busy plugin does not push the others' lines,
/// nor its own of another kind, out of sight.
fn shown_log(text: &str) -> Vec<AuditEntry> {
    let mut quotas = Quotas::new(AUDIT_SHOWN_PER_QUOTA, AUDIT_SHOWN_PER_CHAT);
    text.lines()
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
        .take(AUDIT_SHOWN)
        .collect()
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
    let PluginCommandArgs { chat_id, thread, text } = args;
    refuse_in_safe_mode(&app)?;
    let generation = state.session.current();
    // The account the command was typed under (see `same_account`).
    let me = connected_as(&state).await;
    ensure_loaded(&app).await;
    known_chat(&state, &chat_id).await?;
    let (name, rest) = parse_command(&text).ok_or("not a command")?;
    if rest.chars().count() > MAX_ARGS {
        return Err(format!("the arguments are over {MAX_ARGS} characters"));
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
            format!("/{name} is turned off in the plugin's settings"),
        ));
    }
    let chat = ChatView {
        id: chat_id.0.clone(),
        title: chat_title(&state, &chat_id.0).await,
    };
    let call = PluginCall::Command {
        name: name.to_owned(),
        args: rest.to_owned(),
        chat,
        lang: lang(&app),
    };
    run(&app, &id, install, call, "command", &chat_id, thread, generation).await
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
        "Аккаунт сменился, пока команда ждала: она не выполнена".into(),
        "The account changed while the command waited: it did not run".into(),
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

/// `/name args` with `name` a valid command name; `//text` is no command.
fn parse_command(text: &str) -> Option<(&str, &str)> {
    let rest = text.trim_start().strip_prefix('/')?;
    let (name, args) = match rest.find(char::is_whitespace) {
        Some(i) => (&rest[..i], rest[i..].trim()),
        None => (rest, ""),
    };
    mostik_plugin_api::slug_ok(name).then_some((name, args))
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
        chat_id,
        thread,
        message,
    } = args;
    refuse_in_safe_mode(&app)?;
    let generation = state.session.current();
    let me = connected_as(&state).await;
    ensure_loaded(&app).await;
    if message.chat_id != chat_id {
        return Err("the message is of another chat".into());
    }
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
    };
    let call = PluginCall::MessageAction {
        action,
        chat,
        message: view,
        lang: lang(&app),
    };
    run(&app, &id, install, call, "action", &chat_id, thread, generation).await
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
    MessageView {
        chat: m.chat_id.0.clone(),
        ts: m.ts,
        author: one_line(&author, 128),
        text: clean(text, 20_000),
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

/// [`clean`] on one line: a name with a line break in it would start a line of its own in what a
/// plugin writes.
fn one_line(s: &str, max: usize) -> String {
    mostik_plugin_api::cleaned(&s.replace(['\n', '\r', '\t'], " "), false, max)
}

/// Runs `call` of plugin `id` and carries out its effects for chat `chat_id` (and `thread`).
/// Runs plugin `id` under approval `install`, the one its command or action was checked against:
/// a plugin updated, turned off and on, or removed and installed again meanwhile does not get the
/// call.
#[allow(clippy::too_many_arguments)]
async fn run(
    app: &AppHandle,
    id: &str,
    install: u64,
    mut call: PluginCall,
    event: &str,
    chat_id: &ChatId,
    thread: Option<Timestamp>,
    generation: u64,
) -> Result<(), String> {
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
            "Plugins do not run until Mostik knows your account: reconnect or sign in again".into(),
        ));
    }
    if !dir(app).is_ok_and(|d| plugins_still_held(&d)) {
        return Err("another Mostik may run with this data directory: plugins do not run here".into());
    }
    let key = {
        let mut inner = lock(&state.plugins.inner);
        if !within_rate(inner.runs.entry(id.to_owned()).or_default(), RUNS_PER_MINUTE) {
            drop(inner);
            audit_in(app, generation, id, event, Some(&chat_id.0), "denied");
            return Err(t(
                app,
                "Плагин вызывается слишком часто".into(),
                "The plugin runs too often".into(),
            ));
        }
        let e = inner
            .current(id, install)
            .ok_or("the plugin was turned off, removed or changed")?;
        e.record.chat_key.clone()
    };
    // The plugin sees the chat by its own ID for it, never Telemost's.
    match &mut call {
        PluginCall::Command { chat, .. } => chat.id = seen_as(&key, &chat.id),
        PluginCall::MessageAction { chat, message, .. } => {
            chat.id = seen_as(&key, &chat.id);
            message.chat = seen_as(&key, &message.chat);
        }
        PluginCall::Manifest { .. } | PluginCall::Tool { .. } => {}
    }
    let Ran {
        reply,
        manifest,
        storage: changed_storage,
        turn,
    } = execute(
        app,
        id,
        install,
        generation,
        call,
        Patience {
            reads: READS_PER_RUN,
            until: Instant::now() + RUN_WAIT,
        },
        None,
    )
    .await?;
    let effects = match reply {
        Ok(PluginReply::Effects { effects }) => checked_effects(&manifest, effects).and_then(|effects| {
            let drafts = || {
                effects.iter().filter_map(|e| match e {
                    Effect::Draft { text } => Some(text),
                    _ => None,
                })
            };
            if drafts().any(|t| hidden_markup(t)) {
                return Err("bad draft: markup that shows the same as other markup or nothing".into());
            }
            // `@<id>` shows as hex in the field and as a person's name in the feed, notifying them:
            // a plugin never learns IDs, so it has none to write.
            if drafts().any(|t| !mostik_core::markup::mentioned_ids(t).is_empty()) {
                return Err("bad draft: a mention by ID".into());
            }
            if let Some(problem) = drafts().find_map(|t| draft_links_problem(t)) {
                return Err(format!("bad draft: a link: {problem}"));
            }
            if drafts().any(|t| hidden_spacing(t)) {
                return Err(
                    "bad draft: spaces that show next to nothing (two in a row, a tab, a space at a line's start) \
                     outside code"
                        .into(),
                );
            }
            Ok(effects)
        }),
        // Shown as an error of the plugin: on one line, as a notice is.
        Ok(PluginReply::Error { message }) => Err(match mostik_plugin_api::text_problem(&message, false) {
            None if message.chars().count() <= limits::MAX_NOTICE && !message.trim().is_empty() => message,
            _ => t(
                app,
                "плагин вернул ошибку, которую нельзя показать".into(),
                "the plugin returned an error that cannot be shown".into(),
            ),
        }),
        Ok(PluginReply::Manifest { .. } | PluginReply::Tool { .. }) => Err("not an answer to the call".into()),
        Err(e) => Err(run_error(app, e)),
    };
    let effects = match effects {
        Ok(effects) => effects,
        Err(e) => {
            audit_in(app, generation, id, event, Some(&chat_id.0), "failed");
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
    // The storage a run changed is written only now, after the run answered and its answer
    // passed: a run that failed or was refused keeps nothing of what it gathered.
    if let Some(storage) = changed_storage {
        match save_storage(app, id, install, generation, &storage, None) {
            Ok(true) => audit_in(app, generation, id, "storage", None, "ok"),
            Ok(false) => {}
            Err(e) => {
                audit_in(app, generation, id, "storage", None, "failed");
                return Err(t(
                    app,
                    format!("плагин «{}»: его данные не сохранились: {e}", manifest.name),
                    format!("plugin “{}”: its data were not saved: {e}", manifest.name),
                ));
            }
        }
    }
    drop(turn);
    audit_in(app, generation, id, event, Some(&chat_id.0), "ok");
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
                "The plugin was turned off, removed or changed while it ran".into(),
            ));
        }
        match effect {
            Effect::Draft { text } => {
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
                audit_in(app, generation, id, "notice", Some(&chat_id.0), "ok");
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
        }
    }
    Ok(())
}

/// How many requests a run may make, and until when it may wait.
#[derive(Clone, Copy)]
struct Patience {
    reads: u32,
    until: Instant,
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
}

/// A run that answered or failed: its storage, when changed, is the caller's to write, before
/// `turn` goes (the next run of the plugin reads it after).
struct Ran {
    reply: Result<PluginReply, mostik_plugin_host::Error>,
    manifest: Manifest,
    storage: Option<PluginStorage>,
    turn: tokio::sync::OwnedMutexGuard<()>,
}

/// What a call runs with: the module, the permissions approved and the switches.
type Ready = (Plugin, Vec<Permission>, BTreeMap<String, bool>);

/// What a call of plugin `id` runs with, when it may run now: the session, the plugins and the
/// plugin's approval are those it came under, and of a tool, the agent is let in and the tool there.
fn ready(app: &AppHandle, id: &str, install: u64, generation: u64, agent: Option<&ForAgent>) -> Result<Ready, String> {
    let state = app.state::<AppState>();
    if !state.session.is_current(generation) || !still_held(app) {
        return Err("the session ended".into());
    }
    let inner = lock(&state.plugins.inner);
    let e = inner
        .current(id, install)
        .ok_or("the plugin was turned off, removed or changed")?;
    if let Some(agent) = agent
        && !(inner.call_goes_on(id, install, agent)
            && state.plugins.agents.allowed(agent.number, id, install, generation))
    {
        return Err("the tool was turned off, or the agent is not let in any more".into());
    }
    let plugin = e
        .plugin
        .clone()
        .filter(|_| e.problem.is_none())
        .ok_or("the plugin does not load")?;
    let settings = plugin.manifest.settings_with(&e.record.settings);
    Ok((plugin, e.record.permissions.clone(), settings))
}

/// Why a run of plugin `id` that began under approval `install` and session `generation`, for
/// `agent` when it is a tool's, does not go on, when it does not.
fn stopped(app: &AppHandle, id: &str, install: u64, generation: u64, agent: Option<&ForAgent>) -> Option<&'static str> {
    let state = app.state::<AppState>();
    if !state.session.is_current(generation) {
        return Some("the session ended");
    }
    {
        let inner = lock(&state.plugins.inner);
        if inner.current(id, install).is_none() {
            return Some("the plugin was turned off, removed or changed");
        }
        if agent.is_some_and(|a| !inner.call_goes_on(id, install, a)) {
            return Some("the agent gave up on the call, or the tool was turned off");
        }
    }
    if agent.is_some_and(|a| !state.plugins.agents.allowed(a.number, id, install, generation)) {
        return Some("the agent is not let in any more");
    }
    // Nor when another Mostik may have the plugins now (the lock file was replaced).
    (!still_held(app)).then_some("another Mostik may run with this data directory")
}

/// Whether plugin `id` may read `chat` (by Telemost's ID) now.
fn reads_now(app: &AppHandle, id: &str, install: u64, generation: u64, chat: &str) -> bool {
    let state = app.state::<AppState>();
    let inner = lock(&state.plugins.inner);
    let now = Instant::now();
    let mut grants = inner.grants.get(id).into_iter().flatten();
    grants.any(|g| g.chat == chat && alive(g, now, generation, install))
}

/// Runs `call` of plugin `id` under approval `install` and session `generation`, for `agent` when it
/// is a tool's; an error when they ended while it ran: its answer then means nothing. A tool's run
/// waits for its turn; a command's, which the user sees, only a moment.
async fn execute(
    app: &AppHandle,
    id: &str,
    install: u64,
    generation: u64,
    call: PluginCall,
    patience: Patience,
    agent: Option<ForAgent>,
) -> Result<Ran, String> {
    let state = app.state::<AppState>();
    // The place before the turn: a call that waits for a place does not keep its plugin from the
    // user's commands.
    let slots = match agent {
        Some(_) => &state.plugins.agent_slots,
        None => &state.plugins.slots,
    };
    let (for_place, for_turn) = match agent {
        Some(_) => (patience.left(), patience.left()),
        None => (Duration::ZERO, COMMAND_TURN),
    };
    let slot = tokio::time::timeout(for_place, slots.clone().acquire_owned())
        .await
        .ok()
        .and_then(Result::ok);
    let one_at_a_time = lock(&state.plugins.runs).entry(id.to_owned()).or_default().clone();
    let turn = match slot {
        Some(_) => tokio::time::timeout(for_turn.min(patience.left()), one_at_a_time.lock_owned())
            .await
            .ok(),
        None => None,
    };
    if slot.is_some() && turn.is_none() {
        return Err(t(
            app,
            "Плагин ещё выполняет прошлый вызов".into(),
            "The plugin is still running the call before".into(),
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
    let (plugin, permissions, settings) = ready(app, id, install, generation, agent.as_ref())?;
    let kept = Arc::new(StdMutex::new(None));
    let host = PluginHost {
        app: app.clone(),
        id: id.to_owned(),
        permissions,
        generation,
        install,
        settings,
        storage: None,
        budget: reads::Budget {
            generation,
            // Nor past what the sandbox waits for host calls: a run it ends answers nothing.
            until: patience
                .until
                .min(Instant::now() + mostik_plugin_host::MAX_HOST_WAIT.saturating_sub(READ_TIMEOUT)),
            requests: patience.reads,
            goes_on: {
                let (app, id, agent) = (app.clone(), id.to_owned(), agent.clone());
                Arc::new(move |chat| {
                    stopped(&app, &id, install, generation, agent.as_ref()).is_none()
                        && chat.is_none_or(|c| reads_now(&app, &id, install, generation, c))
                })
            },
        },
        agent,
        dirty: false,
        kept: kept.clone(),
    };
    // `turn` is held until the run's storage is written (by the caller): the next run of the plugin
    // reads it after, not before, so neither loses the other's changes. The slot goes with the call.
    let reply = tauri::async_runtime::spawn_blocking(move || {
        let _slot = slot;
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
    })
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
            format!("\n(an international name, reads as “{unicode}”)"),
        );
    }
    if link.insecure {
        site += &t(
            app,
            "\n⚠ Без шифрования: страница и то, что вы ей отправите, идут открыто".into(),
            "\n⚠ Not encrypted: the page and what you send it go in the clear".into(),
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
            "The plugin “{name}” asks to open a site in the browser\n\n{site}\n\nThe whole address:\n{}",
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
    /// The plugin's switches when the run began.
    settings: BTreeMap<String, bool>,
    /// The storage, read on the first use.
    storage: Option<PluginStorage>,
    /// How many requests of Telemost the run may still make, and until when it may wait for them.
    budget: reads::Budget,
    /// The agent whose call it is: once it gave up on it or is not let in any more, every host call
    /// is refused.
    agent: Option<ForAgent>,
    /// The storage changed: it goes to `kept` when the run is over.
    dirty: bool,
    /// The changed storage, for the run to write once its answer passed (see `run`).
    kept: Arc<StdMutex<Option<PluginStorage>>>,
}

impl Drop for PluginHost {
    /// The run is over (the sandbox drops its host with the instance): a changed storage is
    /// handed over, not written.
    fn drop(&mut self) {
        if self.dirty {
            *lock(&self.kept) = self.storage.take();
        }
    }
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

    fn storage_path(&self) -> Option<PathBuf> {
        dir(&self.app)
            .ok()
            .and_then(|d| real_plugin_dir(&d, &self.id).ok())
            .map(|d| d.join(STORAGE))
    }

    /// The plugin's storage, read once a run (under the lock its writers take, within its quota); `None` when the run's approval or session ended
    /// meanwhile (checked under the lock removal and sign-out take): a run of an approval gone
    /// never reads the data of the one installed since.
    fn storage(&mut self) -> Option<&mut PluginStorage> {
        if self.storage.is_none() {
            let state = self.app.state::<AppState>();
            let bytes = {
                let _files = lock(&state.plugins.files);
                if !state.session.is_current(self.generation)
                    || lock(&state.plugins.inner).current(&self.id, self.install).is_none()
                {
                    return None;
                }
                self.storage_path()
                    .and_then(|p| read_bounded(&p, MAX_STORAGE_FILE).ok())
                    .unwrap_or_default()
            };
            self.storage = Some(PluginStorage::from_bytes(&bytes));
        }
        self.storage.as_mut()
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
        let held = |g: &Grant, id: &String| !id.is_empty() && &g.seen_as == id && alive(g, now, generation, install);
        // All of them, or none is touched.
        if !seen.iter().all(|id| grants.iter().any(|g| held(g, id))) {
            return None;
        }
        Some(
            seen.iter()
                .filter_map(|id| {
                    let g = grants.iter_mut().find(|g| held(g, id))?;
                    if g.until.is_none() && now.duration_since(g.since) >= GRANT_BUDGET_FOR {
                        (g.read, g.since) = (0, now);
                    }
                    let take = MESSAGES_PER_GRANT.saturating_sub(g.read).min(u32::from(limit));
                    g.read += take;
                    Some(Reserved {
                        chat: g.chat.clone(),
                        seen: id.clone(),
                        take,
                        number: g.number,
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
        let now = Instant::now();
        let live: Vec<&Grant> = inner
            .grants
            .get(&self.id)
            .into_iter()
            .flatten()
            .filter(|g| alive(g, now, self.generation, self.install))
            .collect();
        let held = reserved
            .iter()
            .filter(|r| live.iter().any(|g| g.number == r.number))
            .map(|r| r.chat.clone())
            .collect();
        (held, live.iter().map(|g| g.chat.clone()).collect())
    }

    fn read_page(&mut self, seen: String, page: reads::Page, limit: u16) -> HostReply {
        if let Some(denied) = self.spent() {
            return denied;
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
                self.give_back(r.number, r.take);
                self.log("read", Some(&r.chat), "failed");
                return HostReply::Denied { reason: e };
            }
        };
        let (held, granted) = self.still(&reserved);
        if !held.contains(&r.chat) {
            self.give_back(r.number, r.take);
            self.log("read", Some(&r.chat), "denied");
            return self.denied("the chat is not granted");
        }
        let may = |c: &str| granted.iter().any(|g| reads::of_chat(c, g));
        let mut messages: Vec<MessageView> = read.into_iter().map(|m| m.into_view(&r.seen, may)).collect();
        // What fits into one reply, newest first; the rest is not read. Of a page after a time the
        // oldest are what was asked for, so there the newest go.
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
        self.give_back(r.number, r.take.saturating_sub(messages.len() as u32));
        self.log("read", Some(&r.chat), "ok");
        HostReply::Messages { messages, more }
    }

    fn search(&mut self, mut seen: Vec<String>, query: String, limit: u16) -> HostReply {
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
                    self.give_back(r.number, r.take);
                }
                self.log("search", None, "failed");
                return HostReply::Denied { reason: e };
            }
        };
        let (held, granted) = self.still(&reserved);
        let may = |c: &str| granted.iter().any(|g| reads::of_chat(c, g));
        let mut left: BTreeMap<String, (String, u32)> = asked
            .iter()
            .filter(|r| held.contains(&r.chat))
            .map(|r| (r.chat.clone(), (r.seen.clone(), r.take)))
            .collect();
        let mut partial = found.partial;
        let mut messages = vec![];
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
            messages.push(m.into_view(&seen, may));
        }
        let whole = messages.len();
        reads::fit(&mut messages);
        partial |= messages.len() < whole;
        let name = |chat: &String| asked.iter().find(|r| &r.chat == chat).map(|r| r.seen.clone());
        failed.extend(found.failed.iter().filter_map(name));
        failed.extend(asked.iter().filter(|r| !held.contains(&r.chat)).map(|r| r.seen.clone()));
        failed.sort();
        failed.dedup();
        for r in &asked {
            let given = messages.iter().filter(|m| m.chat == r.seen).count() as u32;
            self.give_back(r.number, r.take.saturating_sub(given));
            if given > 0 {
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

    /// The chats the plugin may read now, by its IDs for them.
    fn chats(&self) -> HostReply {
        let state = self.app.state::<AppState>();
        let inner = lock(&state.plugins.inner);
        let now = Instant::now();
        let chats = inner
            .grants
            .get(&self.id)
            .into_iter()
            .flatten()
            .filter(|g| !g.seen_as.is_empty() && alive(g, now, self.generation, self.install))
            .map(|g| ChatView {
                id: g.seen_as.clone(),
                title: g.title.clone(),
            })
            .collect();
        HostReply::Chats { chats }
    }

    /// Returns `n` messages of the budget of grant `number`, which the plugin did not get.
    fn give_back(&self, number: u64, n: u32) {
        let state = self.app.state::<AppState>();
        let mut inner = lock(&state.plugins.inner);
        if let Some(g) = inner.grants.get_mut(&self.id).and_then(|grants| {
            grants
                .iter_mut()
                .find(|g| g.number == number && g.generation == self.generation && g.install == self.install)
        }) {
            g.read = g.read.saturating_sub(n);
        }
    }
}

/// A chat a read is for, and the messages taken from its grant's budget for it.
struct Reserved {
    chat: String,
    seen: String,
    take: u32,
    /// The grant's number.
    number: u64,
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
                    Some(s) => HostReply::Value {
                        value: s.get(&key).map(str::to_owned),
                    },
                    None => self.denied("the plugin was turned off, removed or changed"),
                }
            }
            HostCall::StorageKeys => {
                if !need(Permission::Storage) {
                    return self.denied("no storage permission");
                }
                match self.storage() {
                    Some(s) => HostReply::Keys { keys: s.keys() },
                    None => self.denied("the plugin was turned off, removed or changed"),
                }
            }
            HostCall::StorageSet { key, value } => {
                if !need(Permission::Storage) {
                    return self.denied("no storage permission");
                }
                // Kept in memory and written once when the run is over (`save_storage`): a run
                // that sets many values writes the file once, not once a value.
                let Some(storage) = self.storage() else {
                    return self.denied("the plugin was turned off, removed or changed");
                };
                let before = storage.get(&key).map(str::to_owned);
                if let Err(e) = storage.set(&key, value.as_deref()) {
                    return HostReply::Denied { reason: e };
                }
                // Only a change is written (and logged).
                self.dirty |= before.as_deref() != value.as_deref();
                HostReply::Done
            }
            HostCall::ReadHistory {
                chat,
                before,
                after,
                limit,
            } => {
                if !need(Permission::ReadChats) {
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
                if !need(Permission::ReadChats) {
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
                if !need(Permission::ReadChats) {
                    return self.denied("no read_chats permission");
                }
                self.chats()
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
                values: self.settings.clone(),
            },
        }
    }
}

/// Whether a draft has markup that shows the same as other markup or none: its markers are hidden
/// in the field and the feed, so which of the ways is written could carry bits unseen. Bold,
/// italic, struck or underlined text of spaces only or with a space at its edge; two such pieces of
/// one kind next to each other (`**a****b**`), or bold or italic ones apart by spaces only
/// (`**a** **b**`, shown as `**a b**`); a code block not written as "```", a line break, the code,
/// a line break, "```" and a line break (or the end), at the start of a line.
fn hidden_markup(text: &str) -> bool {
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
                    inner.trim().is_empty() || inner.trim() != *inner || next_same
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
                // and `-`): what stands around it (`Сайт:`, `,`, a port, the name before an `@`) is
                // no part of it.
                plain
                    .split(|c: char| !(c.is_alphanumeric() || mostik_plugin_api::combining(c) || c == '.' || c == '-'))
                    .find_map(bare_site_problem)
            }
            _ => None,
        })
}

/// Why a word that reads as a site's name with no `http(s)://` (`аррӏе.com/login`) is not to go
/// out: its name passes for another. Only a word with a letter outside ASCII and a Latin top level:
/// Russian text with dots (`т.е.`) is no address.
fn bare_site_problem(name: &str) -> Option<String> {
    let host = name.trim_matches(['.', '-']);
    let top = host.rsplit('.').next().unwrap_or_default();
    let latin_top = top.len() >= 2 && top.chars().all(|c| c.is_ascii_alphabetic());
    if !host.contains('.') || !latin_top || host.is_ascii() {
        return None;
    }
    mostik_plugin_host::draft_link_problem(&format!("https://{host}/"))
}

/// `text` with the code in it (inline, blocks, also inside bold and the like) as `x`: what is shown
/// in the proportional font. A code block shows on lines of its own: what follows it starts a new
/// line (a space there would be dropped, as at any line's start).
fn outside_code(text: &str) -> String {
    use mostik_core::markup::{EditSpan, Mark};
    mostik_core::markup::edit_spans(text)
        .iter()
        .map(|span| match span {
            EditSpan::Marked { kind: Mark::Code, .. } => "x".to_owned(),
            EditSpan::Marked {
                kind: Mark::CodeBlock,
                open,
                close,
                ..
            } => format!("\n{open}x{close}\n"),
            // Styles hold text that may hold code; a link (bare or with a caption) is its own
            // text: read again, it would give the same link, forever. And only something shorter
            // is read again.
            EditSpan::Marked {
                kind: Mark::Bold | Mark::Italic | Mark::Strike | Mark::Underline,
                open,
                inner,
                close,
            } if inner.len() < text.len() => format!("{open}{}{close}", outside_code(inner)),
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
    app.state::<AppState>().plugins.kept.clear();
}

/// Plugins make no requests for as long as Telemost wants none of the app's: kept over a restart.
pub fn watch_throttle(app: &AppHandle) {
    let app = app.clone();
    mostik_yandex::web::on_throttled(move |left| {
        if let Ok(dir) = dir(&app)
            && still_held(&app)
        {
            app.state::<AppState>().plugins.gate.hold(&dir, left);
        }
    });
}

/// The chat the user left or was removed from: no plugin reads it any more.
pub(super) fn forget_chat(app: &AppHandle, chat: &str) {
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
        // Of a connection, once the account is known to be theirs (see `restore_grants`).
        if generation.is_none() {
            let mut gone = Vec::new();
            for e in &mut inner.plugins {
                let before = e.record.granted.len();
                e.record.granted.retain(|g| known(&g.chat));
                if e.record.granted.len() != before {
                    gone.push(e.record.id.clone());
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
    fn commands_are_parsed() {
        assert_eq!(parse_command("/hello"), Some(("hello", "")));
        assert_eq!(
            parse_command("  /hello  Anna  Ivanova "),
            Some(("hello", "Anna  Ivanova"))
        );
        assert_eq!(parse_command("/hello\nsecond line"), Some(("hello", "second line")));
        assert_eq!(parse_command("//hello"), None);
        assert_eq!(parse_command("/Hello"), None);
        assert_eq!(parse_command("/"), None);
        assert_eq!(parse_command("hello"), None);
    }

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
    fn a_name_is_one_line() {
        assert_eq!(
            one_line("Anna\n[12:01] Director:\tno", 100),
            "Anna [12:01] Director: no"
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
    fn lasting_access_goes_over_only_to_the_same_publisher() {
        let record = |publisher: Option<&str>| -> Record {
            let mut r: Record = serde_json::from_str(
                r#"{"id":"org.example.x","sha256":"00","permissions":["read_chats"],"enabled":true,"installedMs":1}"#,
            )
            .unwrap();
            r.publisher = publisher.map(str::to_owned);
            r
        };
        let manifest = |publisher: Option<&str>, reads: bool| Manifest {
            publisher: publisher.map(str::to_owned),
            permissions: if reads { vec![Permission::ReadChats] } else { vec![] },
            ..Manifest::default()
        };
        assert!(keeps_granted(&record(Some("a")), &manifest(Some("a"), true)));
        assert!(!keeps_granted(&record(Some("a")), &manifest(Some("a"), false)));
        assert!(!keeps_granted(&record(Some("a")), &manifest(Some("b"), true)));
        assert!(!keeps_granted(&record(Some("a")), &manifest(None, true)));
        assert!(!keeps_granted(&record(None), &manifest(None, true)));
    }

    #[test]
    fn a_grant_without_an_end_holds_in_its_session_and_approval() {
        let now = Instant::now();
        let grant = |until| Grant {
            chat: "0/0/x".into(),
            seen_as: "s".into(),
            title: "x".into(),
            until,
            generation: 3,
            install: 7,
            read: 0,
            since: now,
            number: 1,
        };
        let lasting = grant(None);
        assert!(alive(&lasting, now + Duration::from_secs(1 << 30), 3, 7));
        assert!(!alive(&lasting, now, 4, 7) && !alive(&lasting, now, 3, 8));
        let timed = grant(Some((now + Duration::from_secs(60), clock::now_ms() + 60_000)));
        assert!(alive(&timed, now, 3, 7) && !alive(&timed, now + Duration::from_secs(61), 3, 7));
        // By the wall clock too.
        assert!(!alive(&grant(Some((now + Duration::from_secs(60), 1))), now, 3, 7));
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
        // Where the first builds kept it: moved to its hashed directory.
        std::fs::create_dir_all(dir.join(id)).unwrap();
        std::fs::write(dir.join(id).join(MODULE), &wasm).unwrap();
        migrate_dir(&dir, id);
        assert!(plugin_dir(&dir, id).join(MODULE).is_file() && !dir.join(id).exists());
        let runtime = Runtime::default();
        let sha = runtime.load(&wasm).unwrap().sha256;
        let approved = Record {
            id: id.into(),
            sha256: sha.clone(),
            permissions: runtime.load(&wasm).unwrap().manifest.permissions,
            enabled: true,
            installed_ms: 0,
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
            settings: BTreeMap::new(),
            tools_off: BTreeSet::new(),
            tools_sha: None,
            icon: None,
            publisher: None,
            install: 1,
            chat_key: String::new(),
            mac: String::new(),
        };
        let ok = load_entry(&runtime, &dir, approved.clone());
        assert!(ok.record.enabled && ok.problem.is_none());
        // A plugin that is off is checked, not loaded: none of its code runs.
        let off = load_entry(
            &runtime,
            &dir,
            Record {
                enabled: false,
                ..approved.clone()
            },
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
        );
        assert!(!other.record.enabled && other.problem.is_some() && other.plugin.is_none());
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
        );
        assert!(!fewer.record.enabled && fewer.problem.is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_plugin_of_the_first_builds_keeps_a_directory_that_removal_finds() {
        let base = std::env::temp_dir().join(format!("mostik-plugins-legacy-{}", std::process::id()));
        std::fs::create_dir_all(base.join("hello")).unwrap();
        // No longer a valid ID: not moved, but found for removal.
        migrate_dir(&base, "hello");
        assert_eq!(legacy_dir(&base, "hello"), Some(base.join("hello")));
        assert_eq!(legacy_dir(&base, "../x"), None);
        assert_eq!(legacy_dir(&base, "Hello"), None);
        let _ = std::fs::remove_dir_all(&base);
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
                tools_sha: Some("00".into()),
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
                }],
                ..signed.clone()
            },
        ] {
            assert!(!verified(&key, &changed));
        }
        assert!(!verified(&new_chat_key(), &signed));
        // A field the signature does not name changes nothing (installedMs).
        assert!(verified(
            &key,
            &Record {
                installed_ms: 99,
                ..signed.clone()
            }
        ));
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
    fn a_window_s_message_is_no_format() {
        let message = dialog_text("https://ya.ru/%D0%BF %s %n%x\0end", true);
        assert!(!message.contains('\0'));
        if cfg!(all(unix, not(target_os = "macos"))) {
            assert_eq!(message, "https://ya.ru/%%D0%%BF %%s %%n%%xend");
        }
        assert_eq!(dialog_text("50% «a»", false), "50% «a»");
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
        ] {
            assert!(!hidden_markup(ok), "{ok}");
        }
    }

    #[test]
    fn a_plugin_directory_is_named_by_the_hash_of_its_id() {
        let base = Path::new("/p");
        let one = plugin_dir(base, "org.example.probe");
        assert!(plugin_dir_name(&one.file_name().unwrap().to_string_lossy()));
        assert!(!plugin_dir_name(REGISTRY) && !plugin_dir_name(AUDIT) && !plugin_dir_name(OWNER));
        assert_ne!(one, plugin_dir(base, "org.example.probe."));
        let name = one.file_name().unwrap().to_str().unwrap();
        assert_eq!(name.len(), 32);
        assert!(name.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn the_registry_reads_its_versions_and_refuses_a_newer_one() {
        let record = r#"{"id":"org.example.x","sha256":"00","permissions":[],"enabled":true,"installedMs":1}"#;
        assert_eq!(
            parse_registry(format!("[{record}]").as_bytes()).unwrap().plugins.len(),
            1
        );
        let file = format!(r#"{{"version":1,"plugins":[{record}]}}"#);
        assert_eq!(parse_registry(file.as_bytes()).unwrap().plugins[0].id, "org.example.x");
        assert!(parse_registry(br#"{"version":2,"plugins":[]}"#).is_err());
        assert!(parse_registry(b"junk").is_err());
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
}
