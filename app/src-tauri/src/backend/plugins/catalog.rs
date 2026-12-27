//! Mostik's catalog of reviewed plugins (`mostik-dev/mostik-catalog`): a list signed with the
//! catalog's key, of plugins, their publishers' keys and their versions, each module pinned by its
//! hash. Mostik installs and updates a plugin from it as from a file, the same windows of the system
//! included, after checking that the module is the one the catalog names; and turns off what the
//! catalog withdraws.
//!
//! The catalog is read from the network only when the user asks for it, or in the background while
//! the checks for updates of Mostik are on and plugins are installed. The last one that verified is
//! kept beside the plugins: what it withdraws stays off without the network.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex as StdMutex, OnceLock};
use std::time::Duration;

use mostik_ipc::plugins::{CatalogInfo, CatalogPlugin};
use mostik_plugin_api::{API_VERSION, Lang, MIN_API_VERSION, Permission, limits};
use mostik_yandex::clock;
use serde::Deserialize;
use tauri::{AppHandle, Manager};

use super::{
    AppState, Inner, MAX_SIGNATURE_BYTES, Record, audit, changed, compare_versions, dir, lock, read_bounded, sorted, t,
    write_atomic,
};

/// Where the catalog is published, and its signature beside it.
const URL: &str = "https://mostik-dev.github.io/mostik-catalog/catalog.json";
/// The catalog's public keys (the second line of `catalog.pub` in mostik-catalog): the one that signs
/// it now, and, when the key changes, the one it will be signed with next, so that a Mostik that
/// knows only the old one is not left without a catalog.
const KEYS: &[&str] = &["RWShRiE+6Kpf9p7sWR1LFZxv1bQMhAgT9idl39g4nkmoFFSZ69BKw4rw"];
/// The format this Mostik reads.
const FORMAT: u32 = 1;
const MAX_CATALOG_BYTES: usize = 4 * 1024 * 1024;
const MAX_PLUGINS: usize = 1000;
const MAX_RELEASES: usize = 100;
/// The pictures of the catalog's plugins read in one go, at most.
const MAX_ICONS: usize = 200;
/// The file the last catalog that verified is kept in, in the plugins' directory: the length of its
/// signature, a line break, the signature and the catalog, in one file so that they change together.
const CACHE: &str = "catalog.signed";
/// This Mostik's version, against the one a release of the catalog needs.
const MOSTIK: &str = env!("CARGO_PKG_VERSION");
/// The background check: first a while after the start, then every few hours.
const FIRST_CHECK: Duration = Duration::from_secs(30);
const CHECK_EVERY: Duration = Duration::from_secs(6 * 60 * 60);
/// While the plugins are not read yet, the background check looks again this soon.
const NOT_YET: Duration = Duration::from_secs(60);
/// Opening the plugins' page reads the catalog again no oftener.
const FRESH_FOR_MS: u64 = 10 * 60 * 1000;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const TIMEOUT: Duration = Duration::from_secs(60);

/// The catalog as it is written.
#[derive(Debug, Deserialize)]
struct File {
    sequence: i64,
    expires: String,
    #[serde(default)]
    plugins: Vec<Entry>,
    #[serde(default)]
    revoked: Vec<Revocation>,
}

#[derive(Debug, Clone, Deserialize)]
pub(super) struct Entry {
    id: String,
    #[serde(default)]
    name: Texts,
    #[serde(default)]
    summary: Texts,
    publisher: String,
    #[serde(default)]
    official: bool,
    #[serde(default)]
    repo: String,
    /// The picture of its manifest, beside the catalog.
    #[serde(default)]
    icon: Option<Icon>,
    #[serde(default)]
    releases: Vec<Release>,
    /// Why the catalog withdraws its newest version, when it withdraws all of them (see [`parse`]).
    #[serde(skip)]
    withdrawn: Option<String>,
}

/// A picture of the catalog: a PNG file at `path`, relative to `catalog.json`, of hash `sha256`.
#[derive(Debug, Clone, Deserialize)]
struct Icon {
    path: String,
    sha256: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct Texts {
    #[serde(default)]
    ru: String,
    #[serde(default)]
    en: String,
}

impl Texts {
    fn of(&self, lang: Lang, max: usize) -> String {
        let text = match lang {
            Lang::Ru if !self.ru.is_empty() => &self.ru,
            _ => &self.en,
        };
        mostik_plugin_api::cleaned(text, false, max)
    }
}

/// A version of a plugin; from the newest to the oldest.
#[derive(Debug, Clone, Deserialize)]
struct Release {
    version: String,
    api: u32,
    #[serde(default)]
    mostik: Option<String>,
    #[serde(deserialize_with = "hash")]
    sha256: String,
    size: u64,
    url: String,
    minisig: String,
    /// As names: one this Mostik does not know is of a version it cannot run.
    #[serde(default)]
    permissions: Vec<String>,
}

/// A module or a publisher's key the catalog withdraws.
#[derive(Debug, Clone, Deserialize)]
struct Revocation {
    #[serde(default, deserialize_with = "some_hash")]
    sha256: Option<String>,
    /// Read as the fingerprint of the key: the same Ed25519 key under another key ID is the same
    /// publisher.
    #[serde(default, deserialize_with = "fingerprint")]
    publisher: Option<String>,
    #[serde(default)]
    reason: String,
}

impl Revocation {
    /// Why, as it may be shown.
    fn why(&self) -> String {
        mostik_plugin_api::cleaned(&self.reason, false, 300)
    }
}

/// A SHA-256 as Mostik writes them, however the catalog has it. One that is none is an error, of the whole
/// catalog: it would match nothing, so withdraw nothing, and nobody would know.
fn hash<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let hash = String::deserialize(d)?.trim().to_ascii_lowercase();
    match hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()) {
        true => Ok(hash),
        false => Err(serde::de::Error::custom("not a SHA-256")),
    }
}

fn some_hash<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    #[derive(Deserialize)]
    struct Hash(#[serde(deserialize_with = "hash")] String);
    Ok(Option::<Hash>::deserialize(d)?.map(|h| h.0))
}

fn fingerprint<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    let key = Option::<String>::deserialize(d)?;
    Ok(key.as_deref().and_then(mostik_plugin_host::publisher_id))
}

/// The fingerprint of publisher key `key`, as revocations hold it.
fn key_id(key: Option<&str>) -> Option<String> {
    key.and_then(mostik_plugin_host::publisher_id)
}

/// A catalog whose signature verified, and what it is.
#[derive(Debug)]
pub(super) struct Verified {
    sequence: i64,
    /// Seconds since the epoch.
    expires: i64,
    plugins: Vec<Entry>,
    revoked: Vec<Revocation>,
}

/// What the catalog is known to be in this run.
#[derive(Default)]
struct Known {
    verified: Option<Arc<Verified>>,
    /// A read from the network goes on: the page begins no second one.
    checking: bool,
    checked_ms: Option<u64>,
    problem: Option<String>,
    /// The pictures of the catalog's plugins, drawn, by the hashes of their files.
    icons: BTreeMap<String, (String, bool)>,
}

/// The catalog's state of the plugins' [`super::State`].
#[derive(Default)]
pub(super) struct Catalog {
    known: StdMutex<Known>,
    /// Held by a read from the network: one at a time.
    reading: tokio::sync::Mutex<()>,
}

/// The version of the catalog to install, as the catalog names it.
#[derive(Debug, Clone)]
pub(super) struct Pick {
    pub id: String,
    pub version: String,
    pub publisher: String,
    pub permissions: Vec<Permission>,
    pub sha256: String,
    size: u64,
    url: String,
    pub minisig: String,
    pub official: bool,
}

fn keys() -> Vec<String> {
    // A build to try a catalog of one's own with (the release checklist's): never a release.
    if cfg!(debug_assertions)
        && let Ok(key) = std::env::var("MOSTIK_CATALOG_KEY")
    {
        return vec![key];
    }
    KEYS.iter().map(|k| (*k).to_owned()).collect()
}

fn url() -> String {
    if cfg!(debug_assertions)
        && let Ok(url) = std::env::var("MOSTIK_CATALOG_URL")
    {
        return url;
    }
    URL.into()
}

/// Why a catalog is not taken.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Refused {
    /// It is not signed by a key of the catalog: another key, other bytes, not a minisign signature
    /// of the whole file (the legacy kind, which signs the bytes themselves, is not taken).
    Signature,
    /// A newer format than this Mostik reads.
    Format(u32),
    /// It does not read as a catalog.
    Unreadable(String),
    /// It was signed before the one known.
    Older,
}

impl Refused {
    fn text(&self, app: &AppHandle) -> String {
        match self {
            Self::Signature => t(
                app,
                "Подпись каталога плагинов неверна: каталог не принят".into(),
                "The plugin catalog signature is invalid: the catalog was rejected".into(),
            ),
            Self::Format(format) => t(
                app,
                format!("Каталог плагинов в формате {format}, этот Мостик читает {FORMAT}: обновите Мостик"),
                format!("The plugin catalog has format {format}, but this Mostik reads {FORMAT}: update Mostik"),
            ),
            Self::Unreadable(why) => t(
                app,
                format!("Каталог плагинов не прочитан: {why}"),
                format!("The plugin catalog cannot be read: {why}"),
            ),
            Self::Older => t(
                app,
                "Пришёл каталог старше уже загруженного: он не принят".into(),
                "The received catalog is older than the loaded one: it was rejected".into(),
            ),
        }
    }
}

/// Checks `bytes` against `signature` by one of `keys` before anything of them is read, then reads
/// them.
fn verify(bytes: &[u8], signature: &str, keys: &[String]) -> Result<Verified, Refused> {
    let signature = minisign_verify::Signature::decode(signature).map_err(|_| Refused::Signature)?;
    // `false`: the prehashed kind alone, as for the modules of plugins.
    let signed = keys
        .iter()
        .filter_map(|key| minisign_verify::PublicKey::from_base64(key).ok())
        .any(|key| key.verify(bytes, &signature, false).is_ok());
    if !signed {
        return Err(Refused::Signature);
    }
    parse(bytes)
}

/// Reads a catalog whose signature verified.
fn parse(bytes: &[u8]) -> Result<Verified, Refused> {
    // The format first, alone: a catalog of another one is not read further.
    #[derive(Deserialize)]
    struct Head {
        format: u32,
    }
    let unreadable = |e: serde_json::Error| Refused::Unreadable(mostik_plugin_api::cleaned(&e.to_string(), false, 200));
    let head: Head = serde_json::from_slice(bytes).map_err(unreadable)?;
    if head.format > FORMAT {
        return Err(Refused::Format(head.format));
    }
    if head.format < FORMAT {
        return Err(Refused::Unreadable(format!("format {}", head.format)));
    }
    let file: File = serde_json::from_slice(bytes).map_err(unreadable)?;
    let expires = seconds_of(&file.expires).ok_or_else(|| Refused::Unreadable("no time it expires".into()))?;
    let revoked = file.revoked;
    let gone = |sha256: Option<&str>, publisher: Option<&str>| {
        revoked.iter().any(|r| {
            (sha256.is_some() && r.sha256.as_deref() == sha256)
                || (publisher.is_some() && r.publisher.as_deref() == publisher)
        })
    };
    let mut plugins = file.plugins;
    plugins.truncate(MAX_PLUGINS);
    // A plugin of an ID that does not read as one, or twice in it, is left out; and what the
    // catalog withdraws, should it list it still.
    let mut seen = std::collections::BTreeSet::new();
    plugins.retain(|p| {
        mostik_plugin_api::id_ok(&p.id)
            && !gone(None, key_id(Some(&p.publisher)).as_deref())
            && seen.insert(p.id.clone())
    });
    for p in &mut plugins {
        p.releases.truncate(MAX_RELEASES);
        // Only versions that compare, from the newest to the oldest.
        p.releases
            .retain(|r| compare_versions(&r.version, &r.version).is_some());
        p.releases
            .sort_by(|a, b| compare_versions(&b.version, &a.version).unwrap_or(std::cmp::Ordering::Equal));
        let newest = p.releases.first().map(|r| r.sha256.clone());
        p.releases.retain(|r| !gone(Some(&r.sha256), None));
        // With none left that is why there is nothing to install, not this Mostik.
        if p.releases.is_empty() {
            p.withdrawn = revoked
                .iter()
                .find(|r| newest.is_some() && r.sha256 == newest)
                .map(Revocation::why);
        }
    }
    Ok(Verified {
        sequence: file.sequence,
        expires,
        plugins,
        revoked,
    })
}

/// `YYYY-MM-DDTHH:MM:SSZ` as seconds since the epoch.
fn seconds_of(time: &str) -> Option<i64> {
    let b = time.as_bytes();
    let shape = b.len() == 20
        && b[4] == b'-'
        && b[7] == b'-'
        && b[10] == b'T'
        && b[13] == b':'
        && b[16] == b':'
        && b[19] == b'Z';
    if !shape {
        return None;
    }
    let n = |from: usize, to: usize| time.get(from..to)?.parse::<i64>().ok();
    let (y, m, d) = (n(0, 4)?, n(5, 7)?, n(8, 10)?);
    let (hh, mm, ss) = (n(11, 13)?, n(14, 16)?, n(17, 19)?);
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) || hh > 23 || mm > 59 || ss > 60 {
        return None;
    }
    // Days from the civil date (Howard Hinnant's algorithm).
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days * 86_400 + hh * 3600 + mm * 60 + ss)
}

/// Why this Mostik cannot run `release`, if it cannot: the version of Mostik it needs, or none
/// when only a newer contract or permissions would tell.
fn runs(release: &Release, mostik: &str) -> Result<Vec<Permission>, Option<String>> {
    if !(MIN_API_VERSION..=API_VERSION).contains(&release.api) {
        return Err(None);
    }
    if let Some(needed) = &release.mostik
        && compare_versions(mostik, needed) != Some(std::cmp::Ordering::Greater)
        && compare_versions(mostik, needed) != Some(std::cmp::Ordering::Equal)
    {
        return Err(Some(needed.clone()));
    }
    // The permissions, if this Mostik knows all of them.
    release
        .permissions
        .iter()
        .map(|p| serde_json::from_value(serde_json::Value::String(p.clone())).ok())
        .collect::<Option<Vec<Permission>>>()
        .ok_or(None)
}

/// The newest version of `entry` this Mostik runs; or the version of Mostik the newest needs.
fn newest<'a>(entry: &'a Entry, mostik: &str) -> Result<(&'a Release, Vec<Permission>), Option<String>> {
    let mut needs = None;
    for (i, release) in entry.releases.iter().enumerate() {
        match runs(release, mostik) {
            Ok(permissions) => return Ok((release, permissions)),
            Err(needed) if i == 0 => needs = needed,
            Err(_) => {}
        }
    }
    Err(needs)
}

impl Verified {
    fn entry(&self, id: &str) -> Option<&Entry> {
        self.plugins.iter().find(|p| p.id == id)
    }

    /// Why the catalog withdraws a module of hash `sha256` by `publisher`, if it does.
    fn withdrawn(&self, sha256: &str, publisher: Option<&str>) -> Option<String> {
        let publisher = key_id(publisher);
        self.revoked
            .iter()
            .find(|r| r.sha256.as_deref() == Some(sha256) || (publisher.is_some() && r.publisher == publisher))
            .map(Revocation::why)
    }

    /// Whether a version of the catalog is the module of hash `sha256`.
    fn has_module(&self, sha256: &str) -> bool {
        self.plugins
            .iter()
            .any(|p| p.releases.iter().any(|r| r.sha256 == sha256))
    }

    fn expired(&self, now_ms: u64) -> bool {
        (now_ms / 1000) as i64 >= self.expires
    }
}

fn verified(app: &AppHandle) -> Option<Arc<Verified>> {
    let state = app.state::<AppState>();
    lock(&state.plugins.catalog.known).verified.clone()
}

/// Why the catalog withdraws a module of hash `sha256` by `publisher`, if it does.
pub(super) fn withdrawn(app: &AppHandle, sha256: &str, publisher: Option<&str>) -> Option<String> {
    verified(app)?.withdrawn(sha256, publisher)
}

/// The publisher's key the catalog holds plugin `id` by, with the plugin's name, if it lists it.
pub(super) fn holder(app: &AppHandle, id: &str) -> Option<(String, String)> {
    let catalog = verified(app)?;
    let entry = catalog.entry(id)?;
    Some((entry.publisher.clone(), entry.name.of(super::lang(app), 64)))
}

/// Whether the module of hash `sha256` is that of a version in the catalog, when one is known and
/// not out of date: an old catalog may list what a later one withdrew.
pub(super) fn reviewed(app: &AppHandle, sha256: &str) -> Option<bool> {
    verified(app)
        .filter(|c| !c.expired(clock::now_ms()))
        .map(|c| c.has_module(sha256))
}

/// What the catalog says of an installed plugin, for its card.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Standing {
    /// Its module is a version of the catalog.
    pub reviewed: bool,
    /// And of a plugin of Mostik's developers.
    pub official: bool,
    /// The newer version of the same publisher this Mostik runs, with the permissions it adds.
    pub update: Option<(String, Vec<Permission>)>,
}

/// What `catalog` says of `record` at `now_ms`: nothing when it is out of date (it may list what a
/// later one withdrew).
pub(super) fn of_record(catalog: Option<&Verified>, record: &Record, now_ms: u64) -> Standing {
    let Some(catalog) = catalog.filter(|c| !c.expired(now_ms)) else {
        return Standing::default();
    };
    // The same publisher's alone: another's module of the ID is another plugin.
    let entry = catalog
        .entry(&record.id)
        .filter(|e| record.publisher.as_deref() == Some(e.publisher.as_str()));
    let reviewed = catalog.has_module(&record.sha256);
    let official = entry.is_some_and(|e| e.official && e.releases.iter().any(|r| r.sha256 == record.sha256));
    let update = entry
        .and_then(|e| newest(e, MOSTIK).ok())
        .filter(|(r, _)| compare_versions(&r.version, &record.version) == Some(std::cmp::Ordering::Greater))
        .map(|(r, permissions)| {
            let adds = sorted(&permissions)
                .into_iter()
                .filter(|p| !record.permissions.contains(p))
                .collect();
            (mostik_plugin_api::cleaned(&r.version, false, 64), adds)
        });
    Standing {
        reviewed,
        official,
        update,
    }
}

/// The catalog for the plugins' snapshot, in `lang`, with what goes into each plugin's info.
pub(super) fn info(app: &AppHandle, lang: Lang) -> (CatalogInfo, Option<Arc<Verified>>) {
    let state = app.state::<AppState>();
    let known = lock(&state.plugins.catalog.known);
    let catalog = known.verified.clone();
    let expired = catalog.as_ref().is_some_and(|c| c.expired(clock::now_ms()));
    let info = CatalogInfo {
        checking: known.checking,
        signed_ms: catalog
            .as_ref()
            .and_then(|c| u64::try_from(c.sequence).ok())
            .map(|s| s.saturating_mul(1000)),
        checked_ms: known.checked_ms,
        problem: known.problem.clone(),
        expired,
        plugins: catalog
            .as_ref()
            .map(|c| {
                c.plugins
                    .iter()
                    .map(|e| {
                        let newest = newest(e, MOSTIK);
                        let (version, permissions) = match &newest {
                            Ok((r, p)) => (Some(mostik_plugin_api::cleaned(&r.version, false, 64)), p.clone()),
                            Err(_) => (None, vec![]),
                        };
                        let icon = e.icon.as_ref().and_then(|i| known.icons.get(&i.sha256));
                        CatalogPlugin {
                            id: e.id.clone(),
                            icon: icon.map(|(shown, _)| shown.clone()),
                            icon_plain: icon.is_some_and(|(_, plain)| *plain),
                            name: e.name.of(lang, 64),
                            summary: e.summary.of(lang, 300),
                            // As on the card of the plugin installed (see [`of_record`]).
                            official: e.official && !expired,
                            publisher: mostik_plugin_host::publisher_id(&e.publisher).unwrap_or_default(),
                            version,
                            permissions,
                            withdrawn: e.withdrawn.as_deref().map(|why| withdrawn_in(lang, why)),
                            needs_mostik: newest
                                .err()
                                .flatten()
                                .map(|v| mostik_plugin_api::cleaned(&v, false, 64)),
                            repo: Some(&e.repo)
                                .filter(|r| r.starts_with("https://github.com/"))
                                .map(|r| mostik_plugin_api::cleaned(r, false, 200))
                                .unwrap_or_default(),
                        }
                    })
                    .collect()
            })
            .unwrap_or_default(),
    };
    (info, catalog)
}

/// The version of plugin `id` to install from the catalog: its newest one this Mostik runs.
pub(super) fn pick(app: &AppHandle, id: &str) -> Result<Pick, String> {
    let Some(catalog) = verified(app) else {
        return Err(t(
            app,
            "Каталог плагинов ещё не загружен: нажмите «Проверить»".into(),
            "The plugin catalog is not loaded yet: press Check".into(),
        ));
    };
    if catalog.expired(clock::now_ms()) {
        return Err(t(
            app,
            "Каталог плагинов устарел: нажмите «Проверить», чтобы загрузить новый".into(),
            "The plugin catalog is out of date: press Check to load a new one".into(),
        ));
    }
    let entry = catalog.entry(id).ok_or_else(|| {
        t(
            app,
            "Этого плагина нет в каталоге".into(),
            "This plugin is not in the catalog".into(),
        )
    })?;
    if let Some(why) = &entry.withdrawn {
        return Err(withdrawn_text(app, why));
    }
    let (release, permissions) = newest(entry, MOSTIK).map_err(|needs| match needs {
        Some(version) => t(
            app,
            format!("Этому плагину нужен Мостик {version} или новее"),
            format!("This plugin needs Mostik {version} or newer"),
        ),
        None => t(
            app,
            "Ни одна версия этого плагина не подходит этому Мостику: обновите Мостик".into(),
            "No version of this plugin works with this Mostik: update Mostik".into(),
        ),
    })?;
    // Over plain HTTP only in a build to try a catalog of one's own with (see `keys`).
    let secure = release.url.starts_with("https://") || (cfg!(debug_assertions) && release.url.starts_with("http://"));
    if !secure || release.size == 0 || release.size > limits::MAX_MODULE_BYTES as u64 {
        return Err(t(
            app,
            "Запись плагина в каталоге неверна".into(),
            "The plugin's catalog entry is invalid".into(),
        ));
    }
    Ok(Pick {
        id: entry.id.clone(),
        version: release.version.clone(),
        publisher: entry.publisher.clone(),
        permissions,
        sha256: release.sha256.clone(),
        size: release.size,
        url: release.url.clone(),
        minisig: release.minisig.clone(),
        official: entry.official,
    })
}

/// The module of `pick`, as the catalog pins it: its size and its hash.
pub(super) async fn download(app: &AppHandle, pick: &Pick) -> Result<Vec<u8>, String> {
    let wasm = get(&pick.url, pick.size as usize, super::lang(app))
        .await
        .map_err(|e| {
            t(
                app,
                format!("Плагин не скачался: {e}"),
                format!("The plugin failed to download: {e}"),
            )
        })?;
    if !pinned(pick, &wasm) {
        return Err(t(
            app,
            "Скачанный файл не совпадает с каталогом: плагин не установлен".into(),
            "The downloaded file does not match the catalog: the plugin was not installed".into(),
        ));
    }
    Ok(wasm)
}

/// Whether `wasm` is the module the catalog pins for `pick`: its size and its hash.
fn pinned(pick: &Pick, wasm: &[u8]) -> bool {
    wasm.len() as u64 == pick.size && super::sha256_hex(wasm) == pick.sha256
}

/// The module `m` installed from the catalog is the version `pick` names: the same plugin,
/// version, publisher and permissions.
pub(super) fn matches(pick: &Pick, m: &mostik_plugin_api::Manifest) -> bool {
    m.id == pick.id
        && m.version == pick.version
        && m.publisher.as_deref() == Some(pick.publisher.as_str())
        && sorted(&m.permissions) == sorted(&pick.permissions)
}

fn client() -> Result<reqwest::Client, String> {
    static CLIENT: OnceLock<Result<reqwest::Client, String>> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            let tls = mostik_yandex::net::http_tls().map_err(|e| e.to_string())?;
            reqwest::Client::builder()
                .tls_backend_preconfigured(tls)
                .https_only(!cfg!(debug_assertions))
                .redirect(reqwest::redirect::Policy::limited(5))
                .connect_timeout(CONNECT_TIMEOUT)
                .timeout(TIMEOUT)
                .user_agent(format!("Mostik/{}", MOSTIK))
                .build()
                .map_err(|e| e.to_string())
        })
        .clone()
}

/// The body at `url`, of `max` bytes at most; why not in `lang`.
async fn get(url: &str, max: usize, lang: Lang) -> Result<Vec<u8>, String> {
    let mut response = client()?
        .get(url)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|e| e.without_url().to_string())?;
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|e| e.without_url().to_string())? {
        if body.len() + chunk.len() > max {
            return Err(super::tl(
                lang,
                format!("файл больше {max} байт"),
                format!("the file is over {max} bytes"),
            ));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// Takes `catalog`, unless the one known is newer: a catalog signed earlier could hide what a later
/// one withdrew. The one kept beside the plugins holds the greatest sequence seen.
fn take(app: &AppHandle, catalog: Verified) -> Result<(), Refused> {
    let state = app.state::<AppState>();
    let mut known = lock(&state.plugins.catalog.known);
    if known.verified.as_ref().is_some_and(|k| catalog.sequence < k.sequence) {
        return Err(Refused::Older);
    }
    known.verified = Some(Arc::new(catalog));
    Ok(())
}

/// The catalog kept beside the plugins, as the plugins are read: what it withdraws stays off without
/// the network. Blocks on the disk for a moment.
pub(super) fn read_kept(app: &AppHandle) {
    let Ok(dir) = dir(app) else { return };
    let max = MAX_SIGNATURE_BYTES as usize + MAX_CATALOG_BYTES + 8;
    let Ok(file) = read_bounded(&dir.join(CACHE), max) else {
        return;
    };
    // One that does not verify (another key, written by something else) is not taken.
    if let Some((signature, bytes)) = unkept(&file)
        && let Ok(catalog) = verify(bytes, signature, &keys())
    {
        let _ = take(app, catalog);
    }
}

/// The file a catalog and its signature are kept in.
fn kept(signature: &str, bytes: &[u8]) -> Vec<u8> {
    let mut file = format!("{}\n{signature}", signature.len()).into_bytes();
    file.extend_from_slice(bytes);
    file
}

/// The signature and the catalog of a file [`kept`] wrote.
fn unkept(file: &[u8]) -> Option<(&str, &[u8])> {
    let line = file.iter().position(|&b| b == b'\n')?;
    let len: usize = std::str::from_utf8(&file[..line]).ok()?.parse().ok()?;
    let rest = &file[line + 1..];
    let signature = std::str::from_utf8(rest.get(..len)?).ok()?;
    Some((signature, &rest[len..]))
}

/// Marks a read from the network begun, unless one goes on.
fn begin(app: &AppHandle) -> bool {
    let state = app.state::<AppState>();
    let mut known = lock(&state.plugins.catalog.known);
    !std::mem::replace(&mut known.checking, true)
}

/// Reads the catalog from the network, once the read that goes on is over, keeps it if it verifies and is not
/// older than the one known, and turns off what it withdraws; then the pictures, in a task of their own (an
/// install that reads the catalog first does not wait for them). Why not, when it could not be read: the one
/// known may miss what was withdrawn since.
pub(super) async fn refresh(app: &AppHandle) -> Result<(), String> {
    let state = app.state::<AppState>();
    let _one = state.plugins.catalog.reading.lock().await;
    begin(app);
    changed(app);
    let got = fetch(app).await;
    {
        let mut known = lock(&state.plugins.catalog.known);
        known.checking = false;
        known.checked_ms = Some(clock::now_ms());
        known.problem = got.as_ref().err().cloned();
    }
    turn_off_withdrawn(app);
    changed(app);
    if got.is_ok() {
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            if fetch_icons(&app).await {
                changed(&app);
            }
        });
    }
    got
}

async fn fetch(app: &AppHandle) -> Result<(), String> {
    let keys = keys();
    let url = url();
    let failed = |e: String| {
        t(
            app,
            format!("Каталог плагинов не загрузился: {e}"),
            format!("The plugin catalog failed to load: {e}"),
        )
    };
    let bytes = get(&url, MAX_CATALOG_BYTES, super::lang(app)).await.map_err(failed)?;
    let signature = get(
        &format!("{url}.minisig"),
        MAX_SIGNATURE_BYTES as usize,
        super::lang(app),
    )
    .await
    .map_err(failed)?;
    let signature = String::from_utf8(signature).map_err(|_| Refused::Signature.text(app))?;
    let catalog = verify(&bytes, &signature, &keys).map_err(|e| e.text(app))?;
    take(app, catalog).map_err(|e| e.text(app))?;
    // Kept as it came, signature and all: it is checked again when read.
    if let Ok(dir) = dir(app) {
        let _ = write_atomic(&dir.join(CACHE), &kept(&signature, &bytes));
    }
    Ok(())
}

/// The address of the picture at `path` of the catalog at `catalog`: beside it, never elsewhere.
fn icon_url(catalog: &str, path: &str) -> Option<String> {
    let plain = path.len() <= 200
        && path
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '/'))
        && path
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..");
    let base = &catalog[..=catalog.rfind('/')?];
    plain.then(|| format!("{base}{path}"))
}

/// The pictures of the catalog's plugins not drawn yet, each checked against its hash and drawn anew
/// as a plugin's own is; one that does not come or does not match is left out. Whether any came.
async fn fetch_icons(app: &AppHandle) -> bool {
    let url = url();
    let Some(catalog) = verified(app) else { return false };
    let wanted: Vec<(String, String)> = {
        let state = app.state::<AppState>();
        let known = lock(&state.plugins.catalog.known);
        catalog
            .plugins
            .iter()
            .filter_map(|p| p.icon.as_ref())
            .filter(|i| i.sha256.len() == 64 && !known.icons.contains_key(&i.sha256))
            .filter_map(|i| Some((icon_url(&url, &i.path)?, i.sha256.clone())))
            .take(MAX_ICONS)
            .collect()
    };
    let mut any = false;
    for (address, sha256) in wanted {
        let Ok(png) = get(&address, limits::MAX_ICON_BYTES, super::lang(app)).await else {
            continue;
        };
        if super::sha256_hex(&png) != sha256 {
            continue;
        }
        let drawn = tauri::async_runtime::spawn_blocking(move || super::icon::of_png(&png)).await;
        if let Ok(Some(drawn)) = drawn {
            let state = app.state::<AppState>();
            lock(&state.plugins.catalog.known).icons.insert(sha256, drawn);
            any = true;
        }
    }
    any
}

/// For the plugins' page: reads the catalog again in the background when `refresh`, or when the
/// checks for updates are on and it was not read in the last minutes. What comes shows by
/// [`changed`].
pub(super) fn on_page(app: &AppHandle, refresh: bool) {
    let stale = {
        let state = app.state::<AppState>();
        let known = lock(&state.plugins.catalog.known);
        known
            .checked_ms
            .is_none_or(|at| clock::now_ms().saturating_sub(at) > FRESH_FOR_MS)
    };
    let safe_mode = app.state::<AppState>().plugins.safe_mode;
    if (refresh || (stale && !safe_mode && crate::update::auto_checks(app))) && begin(app) {
        let app = app.clone();
        tauri::async_runtime::spawn(async move { self::refresh(&app).await });
    }
}

/// The problem shown on the card of a plugin the catalog withdraws.
pub(super) fn withdrawn_text(app: &AppHandle, why: &str) -> String {
    withdrawn_in(super::lang(app), why)
}

/// [`withdrawn_text`] in `lang`.
fn withdrawn_in(lang: Lang, why: &str) -> String {
    super::tl(
        lang,
        format!("Отозван каталогом Мостика: {why}"),
        format!("Withdrawn by Mostik's catalog: {why}"),
    )
}

/// The problem of `record` when it is withdrawn: by its record, or by `catalog`.
pub(super) fn withdrawn_problem(app: &AppHandle, catalog: Option<&Verified>, record: &Record) -> Option<String> {
    let why = match &record.withdrawn {
        Some((_, why)) => why.clone(),
        None => catalog?.withdrawn(&record.sha256, record.publisher.as_deref())?,
    };
    Some(withdrawn_text(app, &why))
}

/// Turns off in `inner` the plugins whose module or publisher the catalog withdraws, marks their
/// records with it and ends their lasting access; takes the mark off a record a newer catalog no
/// longer withdraws. Gives those that were on, with their new approval numbers, those that were
/// off and had lasting access, and whether a mark changed. A record that did not verify is not
/// looked at: it is off, and turning it on checks.
fn withdraw(app: &AppHandle, inner: &mut Inner) -> (Vec<(String, u64)>, Vec<String>, bool) {
    let Some(catalog) = verified(app) else {
        return (vec![], vec![], false);
    };
    let (mut withdrawn, mut marked) = (vec![], false);
    let unverified = &inner.unverified;
    for e in inner.plugins.iter_mut().filter(|e| !unverified.contains(&e.record.id)) {
        match catalog.withdrawn(&e.record.sha256, e.record.publisher.as_deref()) {
            // The newest catalog that withdraws it is the one kept: an older one put back takes off
            // nothing a newer one said.
            Some(why) => {
                if e.record
                    .withdrawn
                    .as_ref()
                    .is_none_or(|(seq, _)| catalog.sequence > *seq)
                {
                    e.record.withdrawn = Some((catalog.sequence, why));
                    marked = true;
                }
                withdrawn.push(e.record.id.clone());
            }
            None if e
                .record
                .withdrawn
                .as_ref()
                .is_some_and(|(seq, _)| catalog.sequence > *seq) =>
            {
                e.record.withdrawn = None;
                marked = true;
            }
            None => {}
        }
    }
    let (mut off, mut ended) = (vec![], vec![]);
    for id in withdrawn {
        let was_on = inner.entry(&id).is_some_and(|e| e.record.enabled);
        let install = was_on.then(|| inner.next_install());
        if was_on {
            inner.end_access(&id);
        }
        if let Some(e) = inner.plugins.iter_mut().find(|e| e.record.id == id) {
            e.plugin = None;
            // Also of one that is off: an update would take it over.
            let had = e.record.end_lasting();
            if let Some(install) = install {
                e.record.enabled = false;
                e.record.install = install;
                off.push((id, install));
            } else if had {
                ended.push(id);
            }
        }
    }
    (off, ended, marked)
}

/// [`withdraw`] written down: the IDs to log once `inner` is let go.
pub(super) fn withdraw_saved(app: &AppHandle, inner: &mut Inner) -> Vec<String> {
    let (off, ended, marked) = withdraw(app, inner);
    if marked && off.is_empty() && ended.is_empty() && inner.problem.is_none() {
        let _ = super::save_registry(app, inner);
    }
    super::save_off(app, inner, &off, &ended);
    off.into_iter().map(|(id, _)| id).chain(ended).collect()
}

/// [`withdraw_saved`] once the plugins are read, and logged.
fn turn_off_withdrawn(app: &AppHandle) {
    let state = app.state::<AppState>();
    let ids = {
        let mut inner = lock(&state.plugins.inner);
        if !inner.loaded {
            return;
        }
        withdraw_saved(app, &mut inner)
    };
    if ids.is_empty() {
        return;
    }
    // What they read in the last minute is not given again.
    state.plugins.kept.clear();
    for id in &ids {
        audit(app, id, "withdrawn", None, "ok");
    }
    changed(app);
}

/// Reads the catalog in the background, while the checks for updates of Mostik are on and plugins
/// are installed: their updates show on their cards, and what the catalog withdraws goes off.
pub fn start(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(FIRST_CHECK).await;
        loop {
            let (loaded, any, safe) = {
                let state = app.state::<AppState>();
                let inner = lock(&state.plugins.inner);
                (inner.loaded, !inner.plugins.is_empty(), state.plugins.safe_mode)
            };
            if !loaded {
                tokio::time::sleep(NOT_YET).await;
                continue;
            }
            if any && !safe && crate::update::auto_checks(&app) {
                // Why not shows on the plugins' page.
                let _ = refresh(&app).await;
            }
            tokio::time::sleep(CHECK_EVERY).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(version: &str, api: u32, mostik: Option<&str>, permissions: &[&str]) -> Release {
        Release {
            version: version.into(),
            api,
            mostik: mostik.map(Into::into),
            sha256: format!("{:0>64}", version.replace('.', "")),
            size: 10,
            url: "https://example.org/m.wasm".into(),
            minisig: String::new(),
            permissions: permissions.iter().map(|p| (*p).to_owned()).collect(),
        }
    }

    fn entry(releases: Vec<Release>) -> Entry {
        Entry {
            id: "org.example.hello".into(),
            name: Texts {
                ru: "Привет".into(),
                en: "Hello".into(),
            },
            summary: Texts::default(),
            publisher: "RWQ".into(),
            official: false,
            repo: String::new(),
            icon: None,
            releases,
            withdrawn: None,
        }
    }

    #[test]
    fn times_read_as_the_catalog_writes_them() {
        assert_eq!(seconds_of("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(seconds_of("2026-11-30T00:53:20Z"), Some(1_796_000_000));
        assert_eq!(seconds_of("2000-03-01T00:00:00Z"), Some(951_868_800));
        for bad in [
            "2026-11-30 00:53:20Z",
            "2026-13-01T00:00:00Z",
            "2026-11-30T00:53:20",
            "x",
        ] {
            assert_eq!(seconds_of(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_newest_version_this_mostik_runs() {
        let e = entry(vec![
            release("3.0.0", API_VERSION + 1, None, &["commands"]),
            release("2.0.0", API_VERSION, Some("99.0.0"), &["commands"]),
            release("1.1.0", API_VERSION, None, &["commands", "time_travel"]),
            release("1.0.0", API_VERSION, Some("0.1.0"), &["commands", "drafts"]),
        ]);
        let (r, permissions) = newest(&e, "1.0.0").unwrap();
        assert_eq!(r.version, "1.0.0");
        assert_eq!(permissions, vec![Permission::Commands, Permission::Drafts]);
        // The newest needs a newer contract: no version of Mostik to name.
        assert_eq!(newest(&entry(vec![e.releases[0].clone()]), "1.0.0").unwrap_err(), None);
        assert_eq!(
            newest(&entry(vec![e.releases[1].clone()]), "1.0.0")
                .unwrap_err()
                .as_deref(),
            Some("99.0.0")
        );
        assert!(newest(&entry(vec![e.releases[1].clone()]), "99.0.0").is_ok());
        assert!(newest(&entry(vec![]), "1.0.0").is_err());
    }

    fn catalog(json: serde_json::Value) -> Result<Verified, Refused> {
        parse(json.to_string().as_bytes())
    }

    /// A minisign public key of Ed25519 key `n`, under key ID `id`.
    fn key(n: u8, id: u8) -> String {
        let mut bin = b"Ed".to_vec();
        bin.extend([id; 8]);
        bin.extend([n; 32]);
        base64::Engine::encode(&base64::engine::general_purpose::STANDARD, bin)
    }

    /// A hash of `pair` of digits, repeated.
    fn sha(pair: &str) -> String {
        pair.repeat(32)
    }

    fn sample() -> serde_json::Value {
        serde_json::json!({
            "format": 1,
            "sequence": 5,
            "expires": "2027-01-02T00:00:00Z",
            "plugins": [
                { "id": "org.example.hello", "publisher": key(1, 0), "official": true,
                  "icon": { "path": "icons/aa.png", "sha256": sha("cc") },
                  "releases": [
                    { "version": "1.0.1", "api": API_VERSION, "sha256": sha("bb"), "size": 3, "url": "https://x/m.wasm",
                      "minisig": "s", "permissions": ["commands"] },
                    { "version": "1.1.0", "api": API_VERSION, "sha256": sha("aa"), "size": 3, "url": "https://x/m.wasm",
                      "minisig": "s", "permissions": ["commands", "drafts"], "unknown": true },
                    { "version": "not one", "api": API_VERSION, "sha256": sha("dd"), "size": 3, "url": "https://x/m.wasm",
                      "minisig": "s", "permissions": [] }
                ] },
                { "id": "org.example.hello", "publisher": key(2, 0), "releases": [] },
                { "id": "Bad Id", "publisher": key(1, 0), "releases": [] },
                { "id": "org.example.leaked", "publisher": key(3, 0), "releases": [] }
            ],
            // The leaked key revoked under another key ID: the same Ed25519 key.
            "revoked": [{ "sha256": sha("bb"), "reason": "Reads too much" }, { "publisher": key(3, 9), "reason": "Leaked" }],
            "later": "fields"
        })
    }

    #[test]
    fn reads_a_catalog() {
        let c = catalog(sample()).unwrap();
        assert_eq!(c.sequence, 5);
        assert_eq!(c.expires, seconds_of("2027-01-02T00:00:00Z").unwrap());
        // One ID once, only IDs that read as such, and nothing withdrawn: neither the publisher's
        // plugins nor a module, should the catalog list them.
        assert_eq!(c.plugins.len(), 1);
        assert_eq!(c.plugins[0].publisher, key(1, 0));
        assert_eq!(
            c.plugins[0].icon.as_ref().map(|i| i.path.as_str()),
            Some("icons/aa.png")
        );
        // Versions that compare, the newest first.
        let versions: Vec<&str> = c.plugins[0].releases.iter().map(|r| r.version.as_str()).collect();
        assert_eq!(versions, ["1.1.0"]);
        assert!(c.has_module(&sha("aa")) && !c.has_module(&sha("bb")) && !c.has_module(&sha("dd")));
        // Withdrawn by the hash of a module and by a publisher's key; no publisher matches none.
        assert_eq!(c.withdrawn(&sha("bb"), None).as_deref(), Some("Reads too much"));
        assert_eq!(c.withdrawn(&sha("cc"), Some(&key(3, 0))).as_deref(), Some("Leaked"));
        assert_eq!(c.withdrawn(&sha("cc"), Some(&key(3, 7))).as_deref(), Some("Leaked"));
        assert_eq!(c.withdrawn(&sha("cc"), Some(&key(1, 0))), None);
        assert_eq!(c.withdrawn(&sha("cc"), None), None);
        assert!(!c.expired(1_000));
        assert!(c.expired((c.expires as u64) * 1000));

        // However the hashes are written.
        let mut upper = sample();
        upper["revoked"][0]["sha256"] = serde_json::json!(format!(" {}", sha("BB")));
        upper["plugins"][0]["releases"][1]["sha256"] = serde_json::json!(sha("AA"));
        let upper = catalog(upper).unwrap();
        assert_eq!(upper.withdrawn(&sha("bb"), None).as_deref(), Some("Reads too much"));
        assert!(upper.has_module(&sha("aa")) && !upper.has_module(&sha("bb")));
        // One that is none withdraws nothing: the catalog is not taken, rather than that kept quiet.
        for bad in ["bb", "", &sha("gg"), &sha("bb")[1..], &format!("{}0", sha("bb"))] {
            let (mut revoked, mut release) = (sample(), sample());
            revoked["revoked"][0]["sha256"] = serde_json::json!(bad);
            release["plugins"][0]["releases"][0]["sha256"] = serde_json::json!(bad);
            assert!(matches!(catalog(revoked), Err(Refused::Unreadable(_))), "{bad}");
            assert!(matches!(catalog(release), Err(Refused::Unreadable(_))), "{bad}");
        }

        // A newer format is not read further, whatever the rest is; an older one is no catalog.
        assert_eq!(
            catalog(serde_json::json!({ "format": 2, "sequence": "later", "plugins": 7 })).unwrap_err(),
            Refused::Format(2)
        );
        assert!(matches!(
            catalog(serde_json::json!({ "format": 0 })),
            Err(Refused::Unreadable(_))
        ));
        let mut no_time = sample();
        no_time["expires"] = serde_json::json!("soon");
        assert!(matches!(catalog(no_time), Err(Refused::Unreadable(_))));
    }

    /// A plugin with every version withdrawn stays listed, with why the newest was: it is not this
    /// Mostik that is too old. With one left, or with none listed at all, nothing is said.
    #[test]
    fn a_plugin_with_every_version_withdrawn_says_why() {
        assert_eq!(catalog(sample()).unwrap().plugins[0].withdrawn, None);
        let mut all = sample();
        all["revoked"] = serde_json::json!([
            { "sha256": sha("bb"), "reason": "Reads too much" },
            { "sha256": sha("aa"), "reason": "Leaks\nkeys" },
        ]);
        let all = catalog(all).unwrap();
        assert!(all.plugins[0].releases.is_empty());
        let why = all.plugins[0].withdrawn.as_deref().unwrap();
        assert!(why.starts_with("Leaks") && !why.contains('\n'), "{why}");
        assert_eq!(withdrawn_in(Lang::Ru, "Leaks"), "Отозван каталогом Мостика: Leaks");
        let mut none = sample();
        none["plugins"][0]["releases"] = serde_json::json!([]);
        assert_eq!(catalog(none).unwrap().plugins[0].withdrawn, None);
    }

    /// A key made here, and a signer of bytes by it with a trusted comment, as mostik-catalog signs.
    fn signer() -> (String, impl Fn(&[u8], &str) -> String) {
        let minisign::KeyPair { pk, sk } =
            minisign::KeyPair::generate_unencrypted_keypair(minisign::KeyAlgorithm::Ed25519).unwrap();
        let sign = move |bytes: &[u8], comment: &str| {
            minisign::sign(None, &sk, std::io::Cursor::new(bytes), Some(comment), None)
                .unwrap()
                .into_string()
        };
        (pk.to_base64(), sign)
    }

    #[test]
    fn only_a_key_of_the_catalog_signs_it() {
        let (key, sign) = signer();
        let (other, _) = signer();
        let bytes = br#"{"format":1,"sequence":7,"expires":"2027-01-02T00:00:00Z","plugins":[]}"#;
        let signature = sign(bytes, "catalog.json sequence:7");
        assert_eq!(
            verify(bytes, &signature, std::slice::from_ref(&key)).unwrap().sequence,
            7
        );
        // Changed after it was signed.
        let changed = String::from_utf8(bytes.to_vec()).unwrap().replace(":7,", ":8,");
        assert_eq!(
            verify(changed.as_bytes(), &signature, std::slice::from_ref(&key)).unwrap_err(),
            Refused::Signature
        );
        // Another key; and the next key of the catalog beside the one it is signed with.
        assert_eq!(
            verify(bytes, &signature, std::slice::from_ref(&other)).unwrap_err(),
            Refused::Signature
        );
        assert!(verify(bytes, &signature, &[other, key.clone()]).is_ok());
        assert_eq!(verify(bytes, &signature, &[]).unwrap_err(), Refused::Signature);
        assert_eq!(
            verify(bytes, "no signature", std::slice::from_ref(&key)).unwrap_err(),
            Refused::Signature
        );
        // The legacy kind, which signs the bytes themselves, is not taken.
        let mut lines: Vec<String> = signature.lines().map(Into::into).collect();
        let engine = base64::engine::general_purpose::STANDARD;
        let mut raw = base64::Engine::decode(&engine, &lines[1]).unwrap();
        raw[..2].copy_from_slice(b"Ed");
        lines[1] = base64::Engine::encode(&engine, &raw);
        assert_eq!(
            verify(bytes, &lines.join("\n"), std::slice::from_ref(&key)).unwrap_err(),
            Refused::Signature
        );
        // A newer format, signed as it should be, is not read.
        let newer = br#"{"format":2,"sequence":"later"}"#;
        let signature = sign(newer, "catalog.json sequence:9");
        assert_eq!(verify(newer, &signature, &[key]).unwrap_err(), Refused::Format(2));
    }

    #[test]
    fn the_module_is_the_one_the_catalog_names() {
        let pick = Pick {
            id: "org.example.hello".into(),
            version: "1.1.0".into(),
            publisher: "RWQ".into(),
            permissions: vec![Permission::Commands, Permission::Drafts],
            sha256: super::super::sha256_hex(b"wasm"),
            size: 4,
            url: "https://x/m.wasm".into(),
            minisig: String::new(),
            official: false,
        };
        assert!(pinned(&pick, b"wasm"));
        assert!(!pinned(&pick, b"wasn"));
        assert!(!pinned(&pick, b"wasm!"));
        let manifest = mostik_plugin_api::Manifest {
            id: pick.id.clone(),
            version: pick.version.clone(),
            publisher: Some(pick.publisher.clone()),
            permissions: vec![Permission::Drafts, Permission::Commands],
            ..mostik_plugin_api::Manifest::default()
        };
        assert!(matches(&pick, &manifest));
        type Change = fn(&mut mostik_plugin_api::Manifest);
        let changes: [Change; 6] = [
            |m| m.id = "org.example.other".into(),
            |m| m.version = "1.1.1".into(),
            |m| m.publisher = Some("RWO".into()),
            |m| m.publisher = None,
            |m| m.permissions.push(Permission::ReadChats),
            |m| m.permissions.truncate(1),
        ];
        for change in changes {
            let mut other = manifest.clone();
            change(&mut other);
            assert!(!matches(&pick, &other), "{other:?}");
        }
    }

    fn record(version: &str, sha: &str, publisher: Option<&str>) -> Record {
        Record {
            id: "org.example.hello".into(),
            sha256: sha.into(),
            permissions: vec![Permission::Commands],
            enabled: true,
            name: String::new(),
            version: version.into(),
            description: String::new(),
            commands: vec![],
            message_actions: vec![],
            texts: Default::default(),
            granted: vec![],
            sections: vec![],
            prefix: None,
            settings: Default::default(),
            choices: Default::default(),
            tools_off: Default::default(),
            tools_sha: None,
            agent_names: vec![],
            icon: None,
            chat_input: false,
            publisher: publisher.map(Into::into),
            install: 1,
            chat_key: String::new(),
            withdrawn: None,
            mac: String::new(),
        }
    }

    #[test]
    fn a_record_learns_what_the_catalog_says_of_it() {
        let mut c = catalog(sample()).unwrap();
        c.plugins[0]
            .releases
            .push(release("1.0.0", API_VERSION, None, &["commands"]));
        let now = 1_000;
        let old = record("1.0.0", &c.plugins[0].releases[1].sha256, Some(&*key(1, 0)));
        // An update with the permission it adds; the old version is of the catalog, and official.
        assert_eq!(
            of_record(Some(&c), &old, now),
            Standing {
                reviewed: true,
                official: true,
                update: Some(("1.1.0".into(), vec![Permission::Drafts])),
            }
        );
        assert_eq!(
            of_record(Some(&c), &record("1.1.0", &sha("aa"), Some(&*key(1, 0))), now),
            Standing {
                reviewed: true,
                official: true,
                update: None,
            }
        );
        // Nothing from an out-of-date catalog: it may list what a later one withdrew.
        let expired = (c.expires as u64) * 1000;
        assert_eq!(of_record(Some(&c), &old, expired), Standing::default());
        // Another publisher's plugin of the same ID, or an unsigned one, is not that plugin.
        for publisher in [Some("RWO"), None] {
            let other = of_record(Some(&c), &record("1.0.0", "x", publisher), now);
            assert_eq!(other, Standing::default());
        }
        assert_eq!(of_record(None, &old, now), Standing::default());
        // Of the catalog, not of Mostik's developers.
        c.plugins[0].official = false;
        assert!(!of_record(Some(&c), &old, now).official);
    }

    #[test]
    fn a_catalog_is_kept_with_its_signature() {
        let file = kept("sig\nnature\n", b"{\"a\":1}\n");
        assert_eq!(unkept(&file), Some(("sig\nnature\n", &b"{\"a\":1}\n"[..])));
        for bad in [&b""[..], b"x\nsig", b"99\nsig", b"3"] {
            assert_eq!(unkept(bad), None);
        }
    }

    #[test]
    fn pictures_come_from_beside_the_catalog() {
        let at = "https://mostik-dev.github.io/mostik-catalog/catalog.json";
        assert_eq!(
            icon_url(at, "icons/ab12.png").as_deref(),
            Some("https://mostik-dev.github.io/mostik-catalog/icons/ab12.png")
        );
        for path in [
            "/etc/x.png",
            "../x.png",
            "icons/../x.png",
            "./x.png",
            "https://elsewhere/x.png",
            "icons//x.png",
            "",
            "icons/a b.png",
            "icons/x.png?y",
        ] {
            assert_eq!(icon_url(at, path), None, "{path}");
        }
    }

    /// Serves `body` once on a port of its own, as HTTP/1.1; the address to ask.
    fn serve_once(body: &'static [u8]) -> String {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}/catalog.json", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0u8; 4096];
            let _ = stream.read(&mut request);
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(body);
        });
        address
    }

    #[tokio::test]
    async fn downloads_no_more_than_it_may() {
        let body: &[u8] = b"0123456789";
        assert_eq!(get(&serve_once(body), 10, Lang::En).await.unwrap(), body);
        for (lang, why) in [(Lang::Ru, "файл больше 9 байт"), (Lang::En, "the file is over 9 bytes")] {
            assert_eq!(get(&serve_once(body), 9, lang).await.unwrap_err(), why);
        }
    }
}
