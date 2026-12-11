//! Plugins: WebAssembly modules the user installs in Preferences → Plugins (see `docs/plugins.md`,
//! `mostik-plugin-api` for their contract and `mostik-plugin-host` for the sandbox they run in).
//!
//! A plugin runs only when the user asks: a slash command typed in a chat or an item of a message's
//! menu. What it may do is what its manifest lists and the user approved in a window of the system
//! when installing or turning it on; the page cannot approve anything for the user. Its answers
//! are checked here before anything happens: a draft is only offered above the message field, a
//! link opens only once the user agrees in another such window. Of the permissions of the contract,
//! this Mostik gives plugins those in [`SUPPORTED`]: a plugin that asks for another is not installed.
//!
//! Every approval has a number ([`Record::install`]): a run and what a run brings back count only
//! while the plugin still has the approval they began under, so a plugin replaced, turned off and
//! on, or removed meanwhile gets nothing of the old one's. Operations that change plugins go one at
//! a time.
//!
//! On disk, in the app data dir: `plugins/registry.json` (what is installed and approved, by the
//! module's SHA-256), a directory per plugin named by the hash of its ID with `plugin.wasm` and
//! `storage.json`, and `plugins/audit.jsonl`, a log of what plugins did, never a text of a message.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};

mod icon;
mod window;

use mostik_core::{ChatId, Message, Timestamp};
use mostik_ipc::cmd::{
    self, Args, Out, PluginActionArgs, PluginChoiceArgs, PluginCommandArgs, PluginIdArgs, PluginSettingArgs,
    PluginToggleArgs,
};
use mostik_ipc::plugins::{
    AuditEntry, PluginChoice, PluginEvent, PluginInfo, PluginSetting, PluginsState, Slash, slash,
};
use mostik_plugin_api::{
    ChatView, Clock, CommandDecl, Effect, HostCall, HostReply, Lang, Manifest, MessageView, Permission, PluginCall,
    PluginReply, limits,
};
use mostik_plugin_host::{Plugin, PluginStorage, Runtime, checked_effects};
use mostik_yandex::clock;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tauri::{AppHandle, Emitter, Manager};

use window::{Ask, Choice, Part, choose, confirm};

use super::{AppState, Live, english, live};

/// Event with a [`PluginEvent`].
pub const PLUGINS_EVENT: &str = "mostik://plugins";

const DIR: &str = "plugins";
const REGISTRY: &str = "registry.json";
/// The newest version of the registry's format this Mostik reads: a newer one is not taken for an empty
/// registry (that would drop every plugin and the next write would make it so). It writes the oldest one that
/// holds its records (see [`registry_version`]).
const REGISTRY_VERSION: u32 = 2;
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

/// How many plugin runs may go at once, of all plugins together: of one plugin one at a time.
const MAX_RUNNING: usize = 2;
/// How often one plugin may run, and open links.
const RUNS_PER_MINUTE: usize = 20;
const LINKS_PER_MINUTE: usize = 3;
/// How often a plugin's switches may change.
const SWITCHES_PER_MINUTE: usize = 30;
/// How long a command waits for the plugin's run before it.
const COMMAND_TURN: Duration = Duration::from_millis(1500);
/// The most files of a message a plugin sees the names of.
const MAX_FILES: usize = 30;
/// The longest arguments of a command.
const MAX_ARGS: usize = 2000;
/// How many lines of the log are kept, of one plugin at most per quota (see [`quota`]), and how large the log may grow between two trims (it is appended to, and trimmed when it
/// passes that).
const AUDIT_KEEP: usize = 1000;
const AUDIT_KEEP_PER_QUOTA: usize = 100;
const AUDIT_TRIM_BYTES: u64 = 512 * 1024;
/// How many lines Preferences shows, of one plugin at most per quota.
const AUDIT_SHOWN: usize = 200;
/// The events and outcomes of the log's lines (see [`audit`]).
const AUDIT_EVENTS: [&str; 13] = [
    "install",
    "enable",
    "disable",
    "disable_all",
    "remove",
    "accept_list",
    "command",
    "action",
    "draft",
    "setting",
    "open_link",
    "notice",
    "storage",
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
    /// The switches of the plugin's section of Preferences the user changed, and the values of its choices
    /// the user picked.
    #[serde(default)]
    settings: BTreeMap<String, bool>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    choices: BTreeMap<String, String>,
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
    plugins: Vec<Entry>,
    runs: BTreeMap<String, VecDeque<Instant>>,
    links: BTreeMap<String, VecDeque<Instant>>,
    switches: BTreeMap<String, VecDeque<Instant>>,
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

    /// The approval a run or an answer began under is still the plugin's: it is enabled and has
    /// not been approved anew since.
    fn current(&self, id: &str, install: u64) -> Option<&Entry> {
        self.entry(id)
            .filter(|e| e.record.enabled && e.record.install == install)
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
    /// Runs of all plugins at once: each holds a thread and up to 64 MB.
    slots: Arc<tokio::sync::Semaphore>,
    /// Held by an operation that changes plugins (install, turning on, removal), windows
    /// of the system included: they go one at a time.
    lifecycle: tokio::sync::Mutex<()>,
    /// Held while the registry is read the first time, and by sign-out meanwhile.
    loading: tokio::sync::Mutex<()>,
    /// Held while whose the plugins' data are is checked and settled (`note_account`): one at a
    /// time, so one never notes an account while another still removes data.
    noting: tokio::sync::Mutex<()>,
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
            lifecycle: tokio::sync::Mutex::default(),
            noting: tokio::sync::Mutex::default(),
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
    // The name too: what is told of the file elsewhere (its signature) is not to outlive it.
    #[cfg(unix)]
    if sync && let Some(dir) = path.parent().and_then(|p| std::fs::File::open(p).ok()) {
        let _ = dir.sync_all();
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
    // Only when there are any: records signed before there were pictures verify as they are.
    if let Some(icon) = &record.icon {
        fields["icon"] = serde_json::json!(icon);
    }
    if !record.texts.is_empty() {
        fields["texts"] = serde_json::json!(record.texts);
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
    // before is made now), then learns the new signature before the file has it (a crash between
    // leaves the old file, which it knows), and keeps it as the only one once the file is written:
    // then no older copy of the registry verifies. If it will not learn them, nothing is written.
    // Not when another Mostik may have the plugins now (the lock file was replaced): checked
    // before the password store is asked, and again after its answer, which may take long.
    let held = || dir(app).is_ok_and(|d| plugins_still_held(&d));
    if !held() {
        return Err("another Mostik may be using this data directory: the plugins do not change here".into());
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
            "another Mostik may be using this data directory: the plugins do not change here".into(),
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
/// does not sign or read (the values of a plugin's choices, the permissions of API 6),
/// so that such a Mostik stops at the file as a newer one's rather than take the records for changed outside it
/// and turn them all off.
fn registry_version(records: &[Record]) -> u32 {
    let of_6 = |r: &Record| {
        r.permissions
            .iter()
            .any(|p| matches!(p, Permission::Agents | Permission::Here))
    };
    match records.iter().any(|r| !r.choices.is_empty() || of_6(r)) {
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
    let kept = [REGISTRY, OFF, FORGET, AUDIT];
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
    let state = app.state::<AppState>();
    let plugins = &state.plugins;
    if lock(&plugins.inner).loaded {
        return;
    }
    // One load at a time, and none while sign-out changes the registry on disk.
    let _loading = plugins.loading.lock().await;
    if lock(&plugins.inner).loaded {
        return;
    }
    // Without the directory the plugins are not known: named in Preferences, and asked again.
    let dir = match dir(app) {
        Ok(dir) => dir,
        Err(e) => {
            lock(&plugins.inner).problem = Some(format!("the plugins' directory: {e}"));
            return;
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
                BTreeSet::new(),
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
        let marks = crate::store::plugins_marks(&place, wait);
        // Where nobody has plugins there is nothing to tell: no list, and none Mostik wrote. What is typed is no
        // plugin's command, and the key is made with the first one installed (see `ensure_key`).
        let none = problem.is_none() && untouched(&dir) && !marks.as_ref().is_some_and(wrote_list);
        let key = if none {
            None
        } else {
            crate::store::plugins_key(&place, wait)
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
                        problem: Some(
                            "the record of this plugin was changed outside Mostik: turn it on to approve it again"
                                .into(),
                        ),
                        icon: icon::Drawn::default(),
                    };
                }
                // Nothing is loaded in safe mode.
                if safe_mode {
                    Entry {
                        record,
                        plugin: None,
                        problem: None,
                        icon: icon::Drawn::default(),
                    }
                } else {
                    // One whose loading panics keeps the others from nothing.
                    let load = std::panic::AssertUnwindSafe(|| load_entry(&runtime, &dir, record.clone()));
                    std::panic::catch_unwind(load).unwrap_or_else(|_| Entry {
                        record: Record {
                            enabled: false,
                            ..record.clone()
                        },
                        plugin: None,
                        problem: Some("the module cannot be loaded".into()),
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
        // Two enabled plugins with the same command (a registry written outside Mostik): the later
        // one stays off, so a command always goes to the plugin approved for it.
        for i in 1..inner.plugins.len() {
            let clash = inner.plugins[i].plugin.as_ref().is_some_and(|p| {
                inner.plugins[..i]
                    .iter()
                    .filter(|e| e.record.enabled)
                    .filter_map(|e| e.plugin.as_ref())
                    .any(|q| {
                        let (q, p) = (&q.manifest, &p.manifest);
                        q.commands.iter().any(|c| p.commands.iter().any(|d| d.name == c.name))
                    })
            });
            if clash {
                let e = &mut inner.plugins[i];
                e.record.enabled = false;
                e.plugin = None;
                e.problem = Some("another plugin has one of its commands".into());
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
                e.problem = Some("another plugin has a name that looks like its name".into());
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
        Ok(p) if p.manifest.permissions.iter().any(|p| !SUPPORTED.contains(p)) => (
            None,
            Some("the module asks for permissions this Mostik does not give plugins yet".into()),
        ),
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
        // The storage, its data.
        let Some((file, hash)) = [STORAGE].into_iter().find_map(|file| {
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
    record.texts = other_texts(plugin);
}

/// The texts of `plugin`'s manifest in the languages other than English, where they differ.
fn other_texts(plugin: &Plugin) -> BTreeMap<Lang, RecordTexts> {
    let english = RecordTexts::of(plugin.manifest_in(Lang::default()));
    let all = Lang::ALL.into_iter().filter(|l| *l != Lang::default());
    all.map(|l| (l, RecordTexts::of(plugin.manifest_in(l))))
        .filter(|(_, t)| *t != english)
        .collect()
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
    let lang = lang(app);
    let mut inner = lock(&state.plugins.inner);
    for e in &mut inner.plugins {
        e.icon.draw(e.record.icon.as_deref());
    }
    PluginsState {
        revision,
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
                        problem: e.problem.clone(),
                        settings: vec![],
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
                    problem: e.problem.clone(),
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
                    icon: e.icon.shown(),
                    icon_plain: e.icon.plain(),
                }
            })
            .collect(),
    }
}

/// The manifest of the module when it is the approved one. A module that is not does not name the
/// plugin or its commands: the approved commands (kept in the record) stay commands, not texts to send.
fn approved_manifest(e: &Entry) -> Option<&Manifest> {
    e.plugin.as_ref().map(|p| &p.manifest).filter(|_| e.problem.is_none())
}

fn changed(app: &AppHandle) -> PluginsState {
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
/// one Mostik knows (Telemost's ID of a chat a command ran in), never a string a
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
/// [`AUDIT_KEEP_PER_QUOTA`] of each [`quota`] and its [`shared`] part of them all.
fn trimmed_log(text: &str) -> String {
    let mut quotas = Quotas::new(AUDIT_KEEP_PER_QUOTA);
    let kept: Vec<(String, &str)> = text
        .lines()
        .rev()
        .filter_map(|line| {
            let key = serde_json::from_str::<AuditEntry>(line).map_or_else(|_| (String::new(), 3), |e| quota(&e));
            let plugin = key.0.clone();
            quotas.fits(key).then_some((plugin, line))
        })
        .collect();
    let mut kept = shared(kept, AUDIT_KEEP);
    kept.reverse();
    kept.iter().map(|l| format!("{l}\n")).collect()
}

/// The session ended (a sign-out or an expired session): no plugin runs until the next account is
/// known.
pub(super) fn end_session(state: &AppState) {
    lock(&state.plugins.inner).account = None;
}

/// A connection came back as another account than the one before, in the same session: what the
/// plugins are doing for the one before ends. The account's check goes, and every plugin gets a new approval number (in memory), so no run, window or write that began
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
            // No plugins and no list of them: none is begun by a sign-out.
            if inner.plugins.is_empty() && inner.current.is_none() && missing(&dir.join(REGISTRY)) {
                return gone;
            }
            for e in &mut inner.plugins {
                e.record.chat_key = new_chat_key();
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
    // Known first: whether there is anything of anyone's is asked of them too (see `nothing_here`).
    ensure_loaded(app).await;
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

/// The same of one switch.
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

/// The interface is in another language: the plugins give their texts in it.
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

/// What permission `p` lets the plugin of manifest `m` do.
fn permission_text(lang: Lang, p: Permission, m: &Manifest) -> String {
    let (ru, en) = match p {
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
    };
    tl(lang, ru.into(), en.into())
}

/// What the consent window for installing or turning on `plugin` shows, signed by the key with fingerprint
/// `signed` if it is, replacing `old` if it does (see [`update_parts`]). What Mostik vouches for comes first:
/// what the plugin will be able to do (folded, its permissions named in a word or two beside the title), the
/// warnings about it, which never fold, the sandbox and the publisher; then the plugin's own words, folded:
/// its commands and menu items, a few of each, and its description, cut short, ID and hash. Its name and
/// version are at the top of the window ([`consent_about`]).
fn consent_parts(app: &AppHandle, plugin: &Plugin, signed: Option<&str>, old: Option<&Record>) -> Vec<Part> {
    if let Some(old) = old {
        return update_parts(lang(app), (&plugin.manifest, &plugin.sha256), signed, old);
    }
    let (m, sha256) = (&plugin.manifest, &plugin.sha256);
    let mut parts = vec![Part::Fold {
        title: t(app, "Плагин сможет".into(), "The plugin will be able to".into()),
        summary: m
            .permissions
            .iter()
            .map(|p| permission_name(lang(app), *p))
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
    parts.push(Part::Line(t(
        app,
        "Он работает в песочнице, без доступа к файлам, сети и вашему сеансу.".into(),
        "It runs in a sandbox, with no access to files, the network or your session.".into(),
    )));
    parts.push(Part::Line(t(
        app,
        "Сам он ничего не отправляет.".into(),
        "It sends nothing by itself.".into(),
    )));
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

/// What the user should know about a set of permissions together: what the user gives a plugin may
/// leave through a draft they send or a link they open, and stay in its storage.
fn consent_warnings(lang: Lang, m: &Manifest) -> Vec<String> {
    let mut lines = vec![];
    // What the user gives it themselves (a command's text, a message picked in the menu).
    let given = m.has(Permission::Commands) || m.has(Permission::MessageActions);
    if given && (m.has(Permission::Drafts) || m.has(Permission::OpenLinks) || m.has(Permission::Storage)) {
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
fn name_clash(inner: &Inner, plugin: &Plugin, lang: Lang) -> Option<String> {
    let names = || Lang::ALL.into_iter().map(|l| plugin.manifest_in(l).name.as_str());
    inner
        .plugins
        .iter()
        .filter(|e| e.record.id != plugin.manifest.id && !inner.unverified.contains(&e.record.id))
        .find(|e| alike(e.record.names(), names))
        .map(|e| e.record.name_in(lang).to_owned())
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
    name_clash(inner, plugin, lang).map(|other| {
        t(
            app,
            format!("Уже установлен плагин с таким же именем: «{other}»"),
            format!("A plugin with the same name is already installed: “{other}”"),
        )
    })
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
            "The plugin was built for an older version of Mostik and needs a rebuild".into(),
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
            "Mostik is in safe mode: plugins are off".into(),
        ));
    }
    Ok(())
}

/// The permissions this Mostik gives plugins: a plugin that asks for another is not installed, and
/// does not load.
const SUPPORTED: [Permission; 6] = [
    Permission::Commands,
    Permission::MessageActions,
    Permission::Drafts,
    Permission::Notices,
    Permission::Storage,
    Permission::OpenLinks,
];

/// Why the plugin of manifest `m` cannot be installed here, when it asks for permissions this Mostik
/// does not give plugins yet.
fn unsupported(app: &AppHandle, m: &Manifest) -> Option<String> {
    let lang = lang(app);
    let names: Vec<String> = m
        .permissions
        .iter()
        .filter(|p| !SUPPORTED.contains(p))
        .map(|p| permission_name(lang, *p))
        .collect();
    (!names.is_empty()).then(|| {
        let names = names.join(", ");
        t(
            app,
            format!("Плагину нужно то, чего этот Мостик плагинам пока не даёт: {names}"),
            format!("The plugin needs what this Mostik does not give plugins yet: {names}"),
        )
    })
}

#[tauri::command]
pub async fn plugins(app: AppHandle) -> Result<Out<cmd::Plugins>, String> {
    ensure_loaded(&app).await;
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
    let wasm = wasm.map_err(|e| {
        t(
            &app,
            format!("Файл не подходит как плагин: {e}"),
            format!("The file is not a valid plugin: {e}"),
        )
    })?;
    install_module(&app, wasm, signature, &path).await
}

/// Installs module `wasm`, with `signature` beside it, from the file at `path`, after the user approves
/// its permissions: the part of [`install_plugin`] after the module is read. The caller holds
/// [`one_at_a_time`].
async fn install_module(
    app: &AppHandle,
    wasm: Vec<u8>,
    signature: Option<String>,
    path: &Path,
) -> Result<PluginsState, String> {
    let state = app.state::<AppState>();
    // The module runs here only for its manifest, in the sandbox with nothing to ask for.
    let runtime = state.plugins.runtime.clone();
    let bytes = wasm.clone();
    let mut plugin = tauri::async_runtime::spawn_blocking(move || runtime.load(&bytes))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| load_error(app, e))?;
    plugin.speak(lang(app));
    let m = plugin.manifest.clone();
    if let Some(why) = unsupported(app, &m) {
        return Err(why);
    }
    let file = file_name(path);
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
    let installed = {
        let inner = lock(&state.plugins.inner);
        inner.problem_refuses(app)?;
        if let Some(why) = clash(app, &inner, &plugin) {
            return Err(why);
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
    parts.extend(consent_parts(app, &plugin, signed.as_deref(), trusted));
    let (title, ok, keep) = if trusted.is_some() {
        (
            ("Обновить плагин?", "Update the plugin?"),
            ("Обновить", "Update"),
            ("Не обновлять", "Do not update"),
        )
    } else {
        (
            ("Установить плагин?", "Install the plugin?"),
            ("Установить", "Install"),
            ("Не устанавливать", "Do not install"),
        )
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
        Some(old) if old.publisher.is_some() => true,
        // Data are its storage: without one there is nothing to ask about.
        Some(_) if !real_plugin_dir(&dir(app)?, &m.id).is_ok_and(|d| !missing(&d.join(STORAGE))) => false,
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
    let mut moved = false;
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
    }
    // Only what this attempt moved goes back.
    let put_back = || {
        if moved {
            let _ = std::fs::rename(&aside, &storage);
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
        // The user's own switches stay with a new build.
        settings: trusted.map(|r| r.settings.clone()).unwrap_or_default(),
        choices: trusted.map(|r| r.choices.clone()).unwrap_or_default(),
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
    if let Err(e) = save_records(app, &mut inner, records, Some(&m.id)) {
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
    inner.plugins.retain(|e| e.record.id != m.id);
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

/// [`update_parts`] as text.
#[cfg(test)]
fn update_text(lang: Lang, (m, sha256): (&Manifest, &str), signed: Option<&str>, old: &Record) -> String {
    window::plain(&update_parts(lang, (m, sha256), signed, old))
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
/// each the permissions that stay and those no longer asked for, what goes over (data), and who made
/// the file.
fn update_parts(lang: Lang, (m, sha256): (&Manifest, &str), signed: Option<&str>, old: &Record) -> Vec<Part> {
    let mut groups: Vec<Vec<Part>> = vec![];
    let mut head = vec![tl(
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
    )];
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
            "⚠ Плагин сейчас выключен, обновление его включит.".into(),
            "⚠ The plugin is off now, and the update turns it on.".into(),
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
    let new: Vec<&Permission> = m.permissions.iter().filter(|p| !old.permissions.contains(p)).collect();
    let added: Vec<String> = new
        .iter()
        .map(|p| format!("• {}", permission_text(lang, **p, m)))
        .collect();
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
    let over = [if old.publisher.is_some() {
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
    }];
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
        let mut inner = lock(&state.plugins.inner);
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
    // On already, and running: no window, no new approval.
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
    approve(&mut record, &plugin);
    record.enabled = true;
    record.install = install;
    if fresh {
        record.settings.clear();
        record.choices.clear();
        record.chat_key = new_chat_key();
        let plugin_dir = real_plugin_dir(&dir(&app)?, &id)?;
        // Data an update set aside go too: they would come back at the next start.
        let storage = plugin_dir.join(STORAGE);
        if !remove_temporary(&plugin_dir, false) | !removed(&storage) {
            return Err(t(
                &app,
                "Данные плагина не удалились, плагин не включён".into(),
                "The plugin's data could not be removed, so it was not turned on".into(),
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
        // Taking away takes effect now, whatever the disk says.
        set(&mut inner, record.clone());
    }
    let records = records_with(&inner, &id, record.clone());
    let saved = save_records(&app, &mut inner, records, None);
    if saved.is_ok() {
        set(&mut inner, record);
    }
    drop(inner);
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
    if saved.is_ok()
        && let Some(e) = inner.plugins.iter_mut().find(|e| e.record.id == id)
    {
        e.record = record;
    }
    drop(inner);
    if before.as_ref() != Some(&choice) {
        audit(&app, &id, "setting", None, if saved.is_ok() { "ok" } else { "failed" });
    }
    let state = changed(&app);
    saved.map(|()| state)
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
        inner.runs.remove(&id);
        inner.links.remove(&id);
        inner.switches.remove(&id);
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

/// Turns every plugin off at once: waits for no window, and works even when the registry did not
/// read (it then only ends what runs now).
#[tauri::command]
pub async fn disable_all_plugins(app: AppHandle) -> Result<Out<cmd::DisableAllPlugins>, String> {
    ensure_loaded(&app).await;
    let (any, kept) = {
        let state = app.state::<AppState>();
        let mut inner = lock(&state.plugins.inner);
        // New numbers too, so no window open now turns one on again (see `set_plugin_enabled`).
        let first = inner.next_install();
        let mut any = false;
        for (n, e) in (first..).zip(inner.plugins.iter_mut()) {
            any |= e.record.enabled;
            e.record.enabled = false;
            e.record.install = n;
            e.plugin = None;
        }
        let last = inner.plugins.iter().map(|e| e.record.install).max().unwrap_or(0);
        inner.last_install = inner.last_install.max(last);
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
        Err(e) => return Err(format!("the log cannot be read: {e}")),
    };
    Ok(shown_log(&String::from_utf8_lossy(&text)))
}

/// Which quota of the log a line counts against, with its plugin: what the user did (installs,
/// turning on and off, the switches of the plugin), the links it opened, and the rest (its commands,
/// offers, notices, storage, and everything it was refused). A plugin that runs on and on, or asks
/// for what it is refused, pushes out only lines of that kind, never the lines that say what else it
/// was allowed or got.
fn quota(e: &AuditEntry) -> (String, u8) {
    let kind = match (e.event.as_str(), e.outcome.as_str()) {
        ("install" | "enable" | "disable" | "disable_all" | "remove" | "accept_list" | "setting", _) => 0,
        ("open_link", "ok") => 2,
        _ => 3,
    };
    (e.plugin.clone(), kind)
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
    let mut quotas = Quotas::new(AUDIT_SHOWN_PER_QUOTA);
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
/// while its quota has room.
struct Quotas {
    per_quota: usize,
    counted: BTreeMap<(String, u8), usize>,
}

impl Quotas {
    fn new(per_quota: usize) -> Self {
        Self {
            per_quota,
            counted: BTreeMap::new(),
        }
    }

    fn fits(&mut self, key: (String, u8)) -> bool {
        let n = self.counted.entry(key).or_default();
        if *n >= self.per_quota {
            return false;
        }
        *n += 1;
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
    let Slash::Command(name, rest) = slash(&text) else {
        return Err("not a command".into());
    };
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
            format!("/{name} is off in the plugin's settings"),
        ));
    }
    let chat = ChatView {
        id: chat_id.0.clone(),
        title: chat_title(&state, &chat_id.0).await,
        ..ChatView::default()
    };
    let call = PluginCall::Command {
        name: name.to_owned(),
        args: rest.to_owned(),
        chat,
        thread,
        quote: None,
        now: Default::default(),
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

/// Runs `call` of plugin `id` for the chat `chat_id` (in the thread under `thread`), and carries out
/// what it answers; under approval `install`, the one its command or action was checked against: a
/// plugin updated, turned off and on, or removed and installed again meanwhile does not get the call.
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
    let chat_of = Some(chat_id.0.as_str());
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
    let key = {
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
        e.record.chat_key.clone()
    };
    // The plugin sees the chat by its own ID for it, never Telemost's.
    match &mut call {
        PluginCall::Command { chat, .. } => chat.id = seen_as(&key, &chat.id),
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
        | PluginCall::Hello { .. } => {}
    }
    let Ran {
        reply,
        manifest,
        storage: changed_storage,
        turn,
    } = execute(app, id, install, generation, call).await?;
    let effects = match reply {
        Ok(PluginReply::Effects { effects }) => checked_effects(&manifest, effects).and_then(|effects| {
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
        // Shown as an error of the plugin: on one line, as a notice is.
        Ok(PluginReply::Error { message }) => Err(match mostik_plugin_api::text_problem(&message, false) {
            None if message.chars().count() <= limits::MAX_NOTICE && !message.trim().is_empty() => message,
            _ => t(
                app,
                "плагин вернул ошибку, которую нельзя показать".into(),
                "the plugin returned an error that cannot be shown".into(),
            ),
        }),
        Ok(
            PluginReply::Manifest { .. }
            | PluginReply::Tool { .. }
            | PluginReply::Message { .. }
            | PluginReply::Await { .. }
            | PluginReply::Access { .. },
        ) => Err("not an answer to the call".into()),
        Err(e) => Err(run_error(app, e)),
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
    // The storage a run changed is written only now, after the run answered and its answer
    // passed: a run that failed or was refused keeps nothing of what it gathered.
    if let Some(storage) = changed_storage {
        match save_storage(app, id, install, generation, &storage) {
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
    drop(turn);
    audit_in(app, generation, id, event, chat_of, "ok");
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
            // Of permissions this Mostik does not give: `checked_effects` lets none of them through.
            Effect::Post { .. }
            | Effect::Unpost { .. }
            | Effect::Wake { .. }
            | Effect::Unwake { .. }
            | Effect::Ask { .. } => {}
        }
    }
    Ok(())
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
type Ready = (Plugin, Vec<Permission>, Settings);

/// The plugin's switches and the values of its choices, as the user set them, for its run.
#[derive(Clone, Default)]
struct Settings {
    switches: BTreeMap<String, bool>,
    choices: BTreeMap<String, String>,
}

/// What a call of plugin `id` runs with, when it may run now: the session, the plugins and the
/// plugin's approval are those it came under.
fn ready(app: &AppHandle, id: &str, install: u64, generation: u64) -> Result<Ready, String> {
    let state = app.state::<AppState>();
    if !state.session.is_current(generation) || !still_held(app) {
        return Err("the session ended".into());
    }
    let inner = lock(&state.plugins.inner);
    let e = inner
        .current(id, install)
        .ok_or("the plugin was turned off, removed or changed")?;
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

/// Why a run of plugin `id` that began under approval `install` and session `generation` does not
/// go on, when it does not.
fn stopped(app: &AppHandle, id: &str, install: u64, generation: u64) -> Option<&'static str> {
    let state = app.state::<AppState>();
    if !state.session.is_current(generation) {
        return Some("the session ended");
    }
    if lock(&state.plugins.inner).current(id, install).is_none() {
        return Some("the plugin was turned off, removed or changed");
    }
    // Nor when another Mostik may have the plugins now (the lock file was replaced).
    (!still_held(app)).then_some("another Mostik may be using this data directory")
}

/// Runs `call` of plugin `id` under approval `install` and session `generation`; an error when they
/// ended while it ran: its answer then means nothing. A command's run, which the user sees, waits for
/// the plugin's run before it only a moment.
async fn execute(
    app: &AppHandle,
    id: &str,
    install: u64,
    generation: u64,
    mut call: PluginCall,
) -> Result<Ran, String> {
    let state = app.state::<AppState>();
    let one_at_a_time = lock(&state.plugins.runs).entry(id.to_owned()).or_default().clone();
    // The turn before the place: one that waits for its plugin keeps no place from the others.
    let turn = tokio::time::timeout(COMMAND_TURN, one_at_a_time.lock_owned())
        .await
        .ok();
    let slot = state.plugins.slots.clone().try_acquire_owned().ok();
    if turn.is_none() && slot.is_some() {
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
    let (plugin, permissions, settings) = ready(app, id, install, generation)?;
    // The time is the run's: after its wait for its turn.
    match &mut call {
        PluginCall::Command { now, .. }
        | PluginCall::MessageAction { now, .. }
        | PluginCall::Tool { now, .. }
        | PluginCall::Heard { now, .. }
        | PluginCall::Message { now, .. }
        | PluginCall::Wake { now, .. }
        | PluginCall::Press { now, .. }
        | PluginCall::Hello { now, .. } => *now = now_clock(),
        PluginCall::Manifest { .. } => {}
    }
    let kept = Arc::new(StdMutex::new(None));
    let host = PluginHost {
        app: app.clone(),
        id: id.to_owned(),
        permissions,
        generation,
        install,
        settings,
        storage: None,
        dirty: false,
        kept: kept.clone(),
    };
    // `turn` is held until the run's storage is written (by the caller): the next run of the plugin
    // reads it after, not before, so neither loses the other's changes. The slot goes with the call.
    let reply = tauri::async_runtime::spawn_blocking(move || {
        let _place = slot;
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
    /// anew, its storage is no longer this run's.
    install: u64,
    /// The plugin's switches and choices when the run began.
    settings: Settings,
    /// The storage, read on the first use.
    storage: Option<PluginStorage>,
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
/// the lock sign-out and removal take. `Ok(false)` when they have ended: nothing is written then.
fn save_storage(
    app: &AppHandle,
    id: &str,
    install: u64,
    generation: u64,
    storage: &PluginStorage,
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
    let written = write_atomic(&path, &bytes).map(|()| true);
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
}

impl mostik_plugin_host::Host for PluginHost {
    fn call(&mut self, call: HostCall) -> HostReply {
        if let Some(why) = stopped(&self.app, &self.id, self.install, self.generation) {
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
            // Of permissions this Mostik does not give plugins yet.
            HostCall::ReadHistory { .. }
            | HostCall::ReadThread { .. }
            | HostCall::Search { .. }
            | HostCall::Members { .. }
            | HostCall::ReadFile { .. } => self.denied("no read_chats permission"),
            HostCall::Chats => self.denied("no read_chats or send_messages permission"),
            HostCall::OwnChat { .. } => self.denied("no chat permission"),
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
        }
    }
}

/// Why `text` is not to go out as the user's own words, beyond what the sandbox's crate checks
/// (`mostik_plugin_host::checked_effects`).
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
    fn an_update_says_what_changes() {
        let m: Manifest = serde_json::from_str(
            r#"{"id":"org.example.x","name":"X","version":"1.1","description":"",
                "permissions":["commands","storage","open_links"]}"#,
        )
        .unwrap();
        let old: Record = serde_json::from_str(
            r#"{"id":"org.example.x","sha256":"00","permissions":["commands","notices"],
                "enabled":false,"installedMs":1,"name":"X","version":"1.0","publisher":"key"}"#,
        )
        .unwrap();
        let text = |lang| update_text(lang, (&m, "ab".repeat(32).as_str()), Some("key"), &old);
        let en = text(Lang::En);
        let groups: Vec<&str> = en.split("\n\n").collect();
        assert!(
            groups[0].starts_with("“X”: v1.1 replaces v1.0.\n⚠ The plugin is off now"),
            "{en}"
        );
        // What is new, with the warnings only it brings.
        assert!(
            groups[1].starts_with("New permissions:\n• store its own data\n• ask to open links"),
            "{en}"
        );
        assert!(groups[1].contains("⚠ It can store what you give it"), "{en}");
        assert_eq!(groups[2], "Unchanged: slash commands.\nNo longer needed: notices.");
        assert!(groups[3].contains("same publisher"), "{en}");
        assert_eq!(groups[4], format!("ID: org.example.x\nSHA-256: {}…", "ab".repeat(16)));
        assert!(text(Lang::Ru).starts_with("«X»: v1.1 вместо v1.0."));
        assert!(!en.contains(['→', '←', '—']));
        // A warning the old version had is not told again.
        let had: Record = serde_json::from_str(
            r#"{"id":"org.example.x","sha256":"00","permissions":["commands","drafts"],
                "enabled":true,"installedMs":1,"name":"X","version":"1.0","publisher":"key"}"#,
        )
        .unwrap();
        let again = update_text(Lang::En, (&m, "ab".repeat(32).as_str()), Some("key"), &had);
        assert!(!again.contains("⚠ It can store what you give it"), "{again}");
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
            settings: BTreeMap::new(),
            choices: BTreeMap::new(),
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
                choices: BTreeMap::from([("period".to_owned(), "d1".to_owned())]),
                ..signed.clone()
            },
            Record {
                texts: BTreeMap::from([(Lang::Ru, signed.texts_in(Lang::Ru))]),
                ..signed.clone()
            },
        ] {
            assert!(!verified(&key, &changed));
        }
        assert!(!verified(&new_chat_key(), &signed));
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
    fn what_a_plugin_is_called_by_stays_its_own_while_it_is_installed() {
        let record = |id: &str, enabled: bool| -> Record {
            serde_json::from_value(serde_json::json!({
                "id": id, "sha256": "00", "permissions": [], "enabled": enabled, "installedMs": 1,
                "name": id, "commands": [{ "name": format!("do-{id}"), "description": "" }],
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
            }))
            .unwrap()
        };
        for taken in ["on", "off"] {
            let m = manifest("new", taken);
            assert_eq!(command_clash(&inner, &m).map(|(_, r)| r.id.as_str()), Some(taken));
            // Its own are no clash.
            let m = manifest(taken, taken);
            assert!(command_clash(&inner, &m).is_none());
        }
        // A record nobody vouches for takes no names.
        for free in ["bad", "other"] {
            let m = manifest("new", free);
            assert!(command_clash(&inner, &m).is_none());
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
        assert!(parse_registry(br#"{"version":2,"plugins":[]}"#).is_ok());
        assert!(parse_registry(br#"{"version":3,"plugins":[]}"#).is_err());
        // Version 1 while nothing a Mostik of it does not sign is kept.
        let mut plain: Record = serde_json::from_str(record).unwrap();
        assert_eq!(registry_version(std::slice::from_ref(&plain)), 1);
        plain.choices.insert("period".into(), "d1".into());
        assert_eq!(registry_version(&[plain]), 2);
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
    fn the_user_s_switches_are_what_the_user_did() {
        let entry = |event: &str| {
            let line =
                format!(r#"{{"atMs":1,"plugin":"org.example.x","event":"{event}","chatId":null,"outcome":"ok"}}"#);
            serde_json::from_str::<AuditEntry>(&line).unwrap()
        };
        // They push out no command or notice.
        assert_eq!(quota(&entry("setting")), quota(&entry("install")));
        assert_ne!(quota(&entry("setting")), quota(&entry("command")));
    }

    #[test]
    fn the_log_keeps_its_last_lines_and_some_of_each_plugin() {
        let line = |plugin: &str, n: usize, event: &str, outcome: &str| {
            format!(r#"{{"atMs":{n},"plugin":"{plugin}","event":"{event}","chatId":null,"outcome":"{outcome}"}}"#)
        };
        let mut text = String::new();
        for n in 0..50 {
            text += &(line("org.example.quiet", n, "command", "ok") + "\n");
        }
        // The noisy one: turned on, a link opened, then commands it is refused, on and on.
        text += &(line("org.example.noisy", 0, "enable", "ok") + "\n");
        text += &(line("org.example.noisy", 1, "open_link", "ok") + "\n");
        for n in 2..2000 {
            text += &(line("org.example.noisy", n, "command", "denied") + "\n");
        }
        let kept = trimmed_log(&text);
        let lines: Vec<&str> = kept.lines().collect();
        assert_eq!(
            lines.iter().filter(|l| l.contains("denied")).count(),
            AUDIT_KEEP_PER_QUOTA
        );
        assert_eq!(lines.iter().filter(|l| l.contains("org.example.quiet")).count(), 50);
        // What it was allowed and got stays, in sight too.
        assert!(lines.iter().any(|l| l.contains("enable")));
        assert!(lines.iter().any(|l| l.contains("open_link")));
        let shown = shown_log(&kept);
        assert!(
            shown.iter().any(|e| e.event == "enable")
                && shown
                    .iter()
                    .any(|e| e.plugin == "org.example.noisy" && e.outcome == "ok")
        );
        assert_eq!(
            shown.iter().filter(|e| e.outcome == "denied").count(),
            AUDIT_SHOWN_PER_QUOTA
        );
        // A line put in by hand does not show.
        let mut text = line("org.example.noisy", 0, "command", "ok") + "\n";
        text += &(line("not an id\u{202E}", 300, "command", "ok") + "\n");
        text += &(line("org.example.noisy", 301, "made up", "ok") + "\n");
        let shown = shown_log(&trimmed_log(&text));
        assert_eq!(shown.len(), 1);
        assert!(
            shown
                .iter()
                .all(|e| e.plugin == "org.example.noisy" && e.event == "command")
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
