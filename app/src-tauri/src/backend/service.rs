//! The Mostik service chat of an organization and its custom emoji (see
//! [`mostik_core::custom_emoji`]).
//!
//! The chat is found in the chat list (by name, confirmed by the marker in its description) or by
//! its alias, [`ce::service_alias`] of the organization, which Mostik then joins: Telemost search
//! finds only the chats the user is in. When there is none, the first emoji added creates it. It never reaches the UI: [`hide`] takes it out of the snapshot and [`swallows`] out of the
//! live events. Mostik mutes it in Telemost and keeps it read, so the official client does not
//! bother anyone with it either.
//!
//! The sets and the emoji images are cached on disk: a start shows them at once and reads the chat
//! again only when its last message or edit has changed.

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use mostik_core::custom_emoji::{
    self as ce, EmojiSet, MAX_UPLOAD, SERVICE_CHAT_NAME, SERVICE_DESCRIPTION, SERVICE_MARKER, UPLOAD_SIDE,
};
use mostik_core::{Chat, ChatId, NotifyLevel, Snapshot, Timestamp, UserId};
use mostik_ipc::cmd::{self, Args, DeleteEmojiArgs, Out};
use mostik_yandex::clock;
use mostik_yandex::convert::{self, LiveEvent};
use mostik_yandex::diag::id_pattern;
use mostik_yandex::web::{WebClient, WebError};
use mostik_yandex::wire::{self, request_id};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tauri::{AppHandle, Emitter, Manager};
use tokio::sync::Mutex;

use super::chats::{chat_info_raw, put_notify_level};
use super::files::pick;
use super::messages::{Span, history_page};
use super::{AppState, Live, Shared, live, live_again, push, rpc, rpc_ok, text};

/// The custom emoji sets changed: the payload is the new list.
pub const EMOJI_EVENT: &str = "mostik://emoji";

/// A service chat the user is in, with what tells whether its cached set is still current.
#[derive(Clone, Debug)]
pub struct ServiceChat {
    pub id: String,
    pub organizations: Vec<u64>,
    last_ts: u64,
    last_edit_ts: u64,
    last_seq: u64,
    seen_seq: u64,
    muted: bool,
    /// In the chat list. A known chat missing from it is read again in any case: the user may
    /// have left it.
    listed: bool,
}

/// A set on disk with the chat state it was read at.
#[derive(Clone, Serialize, Deserialize)]
struct Cached {
    set: EmojiSet,
    last_ts: u64,
    last_edit_ts: u64,
}

/// Fields missing on disk (written by an older version) take their defaults.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Disk {
    /// The service chat scheme the cache is for ([`SERVICE_MARKER`]): a cache of an older one
    /// (another chat name and alias) is dropped.
    marker: String,
    /// Whose sets these are: another account starts afresh.
    me: String,
    sets: Vec<Cached>,
    /// When the aliases were last looked up (ms since the epoch).
    looked_ms: u64,
    /// Service chats that hold the alias of their organization: of several service chats of one
    /// organization every client uses that one.
    aliased: BTreeSet<String>,
    /// The organization a chat was found for by its alias: once joined, the chat must belong to
    /// it, or it is someone's look-alike that took the alias first.
    expected: BTreeMap<String, u64>,
    /// Chats with the service name and marker that turned out not to be trusted (see
    /// [`vouched`]): never joined, hidden or read again.
    foreign: BTreeSet<String>,
}

impl Disk {
    /// An empty cache of the current scheme.
    fn fresh() -> Self {
        Self {
            marker: SERVICE_MARKER.to_owned(),
            ..Self::default()
        }
    }

    /// The cache from its file; an unreadable one or one of an older scheme starts afresh.
    fn load(bytes: &[u8]) -> Self {
        serde_json::from_slice::<Self>(bytes)
            .ok()
            .filter(|d| d.marker == SERVICE_MARKER)
            .unwrap_or_else(Self::fresh)
    }
}

/// Service chat state that outlives a connection.
#[derive(Default)]
pub struct State {
    disk: StdMutex<Option<Disk>>,
    /// Chats whose re-read is already scheduled: a burst of pushes reads a chat once.
    scheduled: StdMutex<BTreeSet<String>>,
    /// The last message number marked read per chat.
    marked: StdMutex<BTreeMap<String, u64>>,
    /// One read or write of the service chat at a time.
    busy: Mutex<()>,
    /// Bytes of the emoji images on disk, counted at every [`download`].
    cached_bytes: AtomicU64,
}

/// How often the alias of an organization is looked up while its service chat is unknown.
const LOOK_EVERY_MS: u64 = 3600 * 1000;
/// History page for reading the service chat, and the most pages read.
const PAGE: u32 = 50;
const MAX_PAGES: usize = 100;
/// Emoji images downloaded at the same time.
const DOWNLOADS: usize = 4;
/// The most bytes the emoji images take on disk. Past it a new image is not kept: it still shows,
/// fetched when needed.
const CACHE_LIMIT: u64 = 64 * 1024 * 1024;

fn dir(app: &AppHandle) -> Option<PathBuf> {
    app.path().app_cache_dir().ok().map(|d| d.join("emoji"))
}

/// Runs `f` on the disk cache, loading it first.
fn with_disk<R>(app: &AppHandle, f: impl FnOnce(&mut Disk) -> R) -> R {
    let state = app.state::<AppState>();
    let mut guard = state.service.disk.lock().unwrap_or_else(|e| e.into_inner());
    let disk = guard.get_or_insert_with(|| {
        dir(app)
            .and_then(|d| std::fs::read(d.join("sets.json")).ok())
            .map_or_else(Disk::fresh, |b| Disk::load(&b))
    });
    f(disk)
}

/// Takes the lock of the service chat work for connection `live`: `None` once that connection is
/// no longer the app's (a sign-out came first), so nothing of a signed-out account is written
/// to disk again.
async fn hold<'a>(state: &'a AppState, live: &Arc<Live>) -> Option<tokio::sync::MutexGuard<'a, ()>> {
    let busy = state.service.busy.lock().await;
    let current = super::live(state).await.is_ok_and(|l| Arc::ptr_eq(&l, live));
    current.then_some(busy)
}

/// Forgets the custom emoji of a signed-out account: the disk cache and what is known of it in
/// memory. Work on the service chat in progress finishes first.
pub async fn forget_account(app: &AppHandle) {
    let state = app.state::<AppState>();
    let _busy = state.service.busy.lock().await;
    *state.service.disk.lock().unwrap_or_else(|e| e.into_inner()) = None;
    state
        .service
        .scheduled
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    state.service.marked.lock().unwrap_or_else(|e| e.into_inner()).clear();
    if let Some(dir) = dir(app) {
        let _ = std::fs::remove_dir_all(dir);
    }
}

fn save(app: &AppHandle) {
    let Some(dir) = dir(app) else { return };
    let json = with_disk(app, |d| serde_json::to_vec(d).ok());
    if let Some(json) = json
        && crate::folders::make(&dir).is_ok()
    {
        let tmp = dir.join("sets.json.tmp");
        if std::fs::write(&tmp, json).is_ok() {
            let _ = std::fs::rename(tmp, dir.join("sets.json"));
        }
    }
}

/// The sets to use, one per organization: of several service chats of one organization (two
/// people created one at the same time), every client takes the same one, the one with the alias.
pub fn sets(app: &AppHandle) -> Vec<EmojiSet> {
    let mut all: Vec<(bool, EmojiSet)> = with_disk(app, |d| {
        d.sets
            .iter()
            .map(|c| (!d.aliased.contains(&c.set.chat_id.0), c.set.clone()))
            .collect()
    });
    all.sort_by(|a, b| (a.0, &a.1.chat_id.0).cmp(&(b.0, &b.1.chat_id.0)));
    let mut out: Vec<EmojiSet> = Vec::new();
    for (_, set) in all {
        let covered = out.iter().any(|o| {
            o.organizations.iter().any(|x| set.organizations.contains(x))
                || (o.organizations.is_empty() && set.organizations.is_empty())
        });
        if !covered {
            out.push(set);
        }
    }
    out
}

fn emit(app: &AppHandle) {
    let _ = app.emit(EMOJI_EVENT, sets(app));
}

/// Whether a chat is a service chat: its name and the marker in its description.
pub fn is_service_chat(chat: &Chat) -> bool {
    chat.name == SERVICE_CHAT_NAME && chat.description.as_deref().is_some_and(|d| d.contains(SERVICE_MARKER))
}

fn u64_list(v: Option<&Value>) -> Vec<u64> {
    v.and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(convert::uint)
        .collect()
}

/// The service chats in the chat list: by name or by an ID seen before; a new one is confirmed
/// by the marker in its description (`get_chats_info`, which the list does not carry).
pub async fn detect(app: &AppHandle, web: &mut WebClient, list: &Value, me: &UserId) -> Vec<ServiceChat> {
    let known: BTreeSet<String> = with_disk(app, |d| {
        if d.me != me.0 {
            *d = Disk {
                me: me.0.clone(),
                ..Disk::fresh()
            };
        }
        d.sets.iter().map(|c| c.set.chat_id.0.clone()).collect()
    });
    let mut found: Vec<ServiceChat> = list
        .get("Chats")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|c| {
            let id = c.get("ChatId")?.as_str()?;
            let named = c.pointer("/ChatInfo/Name").and_then(Value::as_str) == Some(SERVICE_CHAT_NAME);
            (named || known.contains(id)).then(|| ServiceChat {
                id: id.to_owned(),
                organizations: u64_list(c.pointer("/ChatInfo/OrganizationIds")),
                last_ts: c.get("LastTsMcs").and_then(Value::as_u64).unwrap_or(0),
                last_edit_ts: c.get("LastEditTsMcs").and_then(Value::as_u64).unwrap_or(0),
                last_seq: c.get("LastSeqNo").and_then(Value::as_u64).unwrap_or(0),
                seen_seq: c.get("LastSeenByMeSeqNo").and_then(Value::as_u64).unwrap_or(0),
                muted: false,
                listed: true,
            })
        })
        .collect();
    let unconfirmed: Vec<String> = found
        .iter()
        .filter(|s| !known.contains(&s.id))
        .map(|s| s.id.clone())
        .collect();
    if !unconfirmed.is_empty() {
        let marked = match web.rpc("get_chats_info", json!({ "chat_ids": unconfirmed })).await {
            Ok(v) => marked_chats(&v),
            Err(e) => {
                eprintln!("service chat: {e}");
                vec![]
            }
        };
        let mut confirmed = BTreeSet::new();
        for (id, orgs, admin) in marked {
            if vouched(app, web, &id, &orgs, admin).await {
                confirmed.insert(id);
            }
        }
        found.retain(|s| known.contains(&s.id) || confirmed.contains(&s.id));
    }
    eprintln!(
        "service chats in the list: {} of {} chats ({} known before)",
        found.len(),
        list.get("Chats").and_then(Value::as_array).map_or(0, Vec::len),
        known.len()
    );
    // Right after a change Telemost may leave a chat out of the list: a known one stays a
    // service chat, keeps its set and is read again.
    let missing: Vec<ServiceChat> = with_disk(app, |d| {
        d.sets
            .iter()
            .filter(|c| !found.iter().any(|f| f.id == c.set.chat_id.0))
            .map(|c| ServiceChat {
                id: c.set.chat_id.0.clone(),
                organizations: c.set.organizations.clone(),
                last_ts: 0,
                last_edit_ts: 0,
                last_seq: 0,
                seen_seq: 0,
                muted: true,
                listed: false,
            })
            .collect()
    });
    found.extend(missing);
    found
}

/// Service chats in a `get_chats_info` answer: `(chat_id, organization_ids, admin)`, where `admin`
/// says the user may change the chat (its creator is its admin).
fn marked_chats(v: &Value) -> Vec<(String, Vec<u64>, bool)> {
    v.pointer("/data/chats")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|c| c.get("name").and_then(Value::as_str) == Some(SERVICE_CHAT_NAME))
        .filter(|c| {
            c.get("description")
                .and_then(Value::as_str)
                .is_some_and(|d| d.contains(SERVICE_MARKER))
        })
        .filter_map(|c| {
            Some((
                c.get("chat_id")?.as_str()?.to_owned(),
                u64_list(c.get("organization_ids")),
                may_change(c),
            ))
        })
        .collect()
}

/// The organizations of `chat` in a `get_chats_info` answer, when it has the chat and tells them.
fn organizations_in(v: &Value, chat: &str) -> Option<Vec<u64>> {
    let chats = v.pointer("/data/chats")?.as_array()?;
    let of = chats
        .iter()
        .find(|c| c.get("chat_id").and_then(Value::as_str) == Some(chat))?;
    of.get("organization_ids")?.as_array()?;
    Some(u64_list(of.get("organization_ids")))
}

/// The organizations a history's chat (`Chats[0]`) tells, when it tells them: a `ChatInfo` without
/// `OrganizationIds` says nothing of whose the chat is.
fn history_organizations(chat: &Value) -> Option<Vec<u64>> {
    let ids = chat.pointer("/ChatInfo/OrganizationIds")?;
    ids.is_array().then(|| u64_list(Some(ids)))
}

/// Whether a `get_chats_info` chat gives the user the `change` right: they are its admin.
fn may_change(c: &Value) -> bool {
    c.get("rights")
        .and_then(Value::as_array)
        .is_some_and(|r| r.iter().any(|x| x == "change"))
}

/// Whether a chat with the service name and marker that the cache does not know may be used as a
/// service chat: the user is its admin (they created it), or the alias of one of its
/// organizations leads to it. Anyone can make a chat with that name and marker and add the user
/// to it: such a chat stays an ordinary chat the user sees and can leave, and its emoji are not
/// used.
pub(super) async fn vouched(app: &AppHandle, web: &mut WebClient, id: &str, orgs: &[u64], admin: bool) -> bool {
    let (known, foreign) = with_disk(app, |d| {
        (
            d.sets.iter().any(|c| c.set.chat_id.0 == id) || d.aliased.contains(id),
            d.foreign.contains(id),
        )
    });
    if foreign {
        return false;
    }
    if known || admin {
        return true;
    }
    for &org in orgs {
        let Some(alias) = ce::service_alias(org) else { continue };
        if let Ok(v) = web.rpc("get_chats_info", json!({ "alias": alias })).await
            && aliased_chat(&v, org).is_some_and(|a| a.id == id)
        {
            with_disk(app, |d| {
                d.aliased.insert(id.to_owned());
                d.expected.insert(id.to_owned(), org);
            });
            save(app);
            return true;
        }
    }
    eprintln!(
        "service chat {}: not vouched for, left as an ordinary chat",
        id_pattern(id)
    );
    false
}

/// Whether a chat that turned up in the list after the start (the user joined it elsewhere or
/// was added to it) is a service chat to use: see [`vouched`].
pub(super) async fn vouched_new(app: &AppHandle, live: &Live, chat: &Chat) -> bool {
    let mut web = live.web.clone_light();
    let admin = match web.rpc("get_chats_info", json!({ "chat_ids": [chat.id.0] })).await {
        Ok(v) => v.pointer("/data/chats/0").is_some_and(may_change),
        Err(e) => {
            eprintln!("service chat {}: {e}", id_pattern(&chat.id.0));
            false
        }
    };
    vouched(app, &mut web, &chat.id.0, &chat.organizations, admin).await
}

/// Takes the service chats out of the snapshot; returns them with their mute state from it.
pub fn hide(snapshot: &mut Snapshot, mut chats: Vec<ServiceChat>) -> Vec<ServiceChat> {
    for sc in &mut chats {
        if let Some(c) = snapshot.chats.iter().find(|c| c.id.0 == sc.id) {
            sc.muted = c.notify_level() == NotifyLevel::Nothing;
        }
    }
    let ids: BTreeSet<&str> = chats.iter().map(|s| s.id.as_str()).collect();
    snapshot.chats.retain(|c| !ids.contains(c.id.0.as_str()));
    snapshot.messages.retain(|m| !ids.contains(m.chat_id.0.as_str()));
    for sec in &mut snapshot.sections {
        sec.chats.retain(|c| !ids.contains(c.0.as_str()));
    }
    chats
}

/// The chat a live event is about.
fn event_chat(ev: &LiveEvent) -> Option<(&str, bool)> {
    Some(match ev {
        // Joins and leaves of colleagues define no emoji.
        LiveEvent::Upsert { message, .. } => (
            message.chat_id.0.as_str(),
            message.thread_parent.is_none() && message.system.is_none(),
        ),
        LiveEvent::Deleted {
            chat_id, thread_parent, ..
        } => (chat_id.0.as_str(), thread_parent.is_none()),
        LiveEvent::Typing { chat_id, .. }
        | LiveEvent::Reactions { chat_id, .. }
        | LiveEvent::Seen { chat_id, .. }
        | LiveEvent::PeerSeen { chat_id, .. }
        | LiveEvent::ThreadSeen { chat_id, .. }
        | LiveEvent::Pinned { chat_id, .. }
        | LiveEvent::Joined { chat_id }
        | LiveEvent::ChatRemoved { chat_id }
        | LiveEvent::ChatChanged { chat_id, .. }
        | LiveEvent::RoleChanged { chat_id, .. }
        | LiveEvent::ThreadJoined { chat_id, .. }
        | LiveEvent::ThreadLeft { chat_id, .. } => (chat_id.0.as_str(), false),
        LiveEvent::ChatAdded { chat, .. } => (chat.id.0.as_str(), false),
        LiveEvent::Meeting(m) => (m.chat_id.0.as_str(), false),
        _ => return None,
    })
}

/// Whether a live event belongs to a service chat: then the UI does not get it, and a new,
/// changed or deleted message there reads the chat again.
pub(super) fn swallows(app: &AppHandle, shared: &StdMutex<Shared>, ev: &LiveEvent) -> bool {
    let Some((chat, message)) = event_chat(ev) else {
        return false;
    };
    if !shared.lock().is_ok_and(|sh| sh.service.contains(chat)) {
        return false;
    }
    if message {
        schedule(app, chat.to_owned());
    }
    true
}

/// A chat the list did not have turned out to be a service chat (the user joined it elsewhere):
/// it is hidden from now on and read.
pub(super) fn adopt(app: &AppHandle, shared: &StdMutex<Shared>, chat: &Chat) {
    if let Ok(mut sh) = shared.lock() {
        sh.service.insert(chat.id.0.clone());
    }
    schedule(app, chat.id.0.clone());
}

/// Reads a service chat again a moment later.
fn schedule(app: &AppHandle, chat: String) {
    let state = app.state::<AppState>();
    if !state.service.scheduled.lock().is_ok_and(|mut s| s.insert(chat.clone())) {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_millis(1200)).await;
        let state = app.state::<AppState>();
        if let Ok(mut s) = state.service.scheduled.lock() {
            s.remove(&chat);
        }
        let Ok(live) = live(&state).await else { return };
        let Some(_busy) = hold(&state, &live).await else { return };
        let orgs = organizations_of(&app, &chat);
        if let Err(e) = refresh(&app, &live, &chat, orgs).await {
            eprintln!("service chat {}: {e}", id_pattern(&chat));
        }
        emit(&app);
    });
}

/// Whether the message `ts` of service chat `chat` is a custom emoji the user `me` posted, taken
/// names included.
fn own_emoji(app: &AppHandle, chat: &str, ts: Timestamp, me: &UserId) -> bool {
    with_disk(app, |d| {
        d.sets
            .iter()
            .filter(|c| c.set.chat_id.0 == chat)
            .flat_map(|c| c.set.emoji.iter().chain(&c.set.taken))
            .any(|e| e.ts == ts && &e.owner == me)
    })
}

fn organizations_of(app: &AppHandle, chat: &str) -> Vec<u64> {
    with_disk(app, |d| {
        d.sets
            .iter()
            .find(|c| c.set.chat_id.0 == chat)
            .map(|c| c.set.organizations.clone())
            .unwrap_or_default()
    })
}

/// After a connection: reads the service chats that changed, mutes them, keeps them read, looks
/// for one in organizations that have none and fetches the missing images.
pub fn start(app: AppHandle, live: Arc<Live>) {
    tauri::async_runtime::spawn(async move {
        let state = app.state::<AppState>();
        let Some(_busy) = hold(&state, &live).await else { return };
        let chats = live
            .shared
            .lock()
            .map(|sh| sh.service_chats.clone())
            .unwrap_or_default();
        if let Ok(mut marked) = state.service.marked.lock() {
            for sc in &chats {
                marked.insert(sc.id.clone(), sc.seen_seq);
            }
        }
        for sc in &chats {
            if !sc.organizations.is_empty() {
                with_disk(&app, |d| {
                    for c in d.sets.iter_mut().filter(|c| c.set.chat_id.0 == sc.id) {
                        c.set.organizations.clone_from(&sc.organizations);
                    }
                });
            }
            if !sc.muted {
                mute(&live, &sc.id).await;
            }
            let current = sc.listed
                && with_disk(&app, |d| {
                    d.sets.iter().any(|c| {
                        c.set.chat_id.0 == sc.id && c.last_ts == sc.last_ts && c.last_edit_ts == sc.last_edit_ts
                    })
                });
            if current {
                if sc.seen_seq < sc.last_seq {
                    mark_read(&app, &live, &sc.id, sc.last_ts, sc.last_seq).await;
                }
            } else if let Err(e) = refresh(&app, &live, &sc.id, sc.organizations.clone()).await {
                eprintln!("service chat {}: {e}", id_pattern(&sc.id));
            }
        }
        let orgs = live.shared.lock().map(|sh| sh.orgs.clone()).unwrap_or_default();
        let unknown = orgs.iter().any(|o| !has_aliased(&app, *o));
        let due = with_disk(&app, |d| clock::now_ms().saturating_sub(d.looked_ms) > LOOK_EVERY_MS);
        if unknown && due {
            for (id, orgs) in discover(&app, &live, None).await.unwrap_or_default() {
                let _ = refresh(&app, &live, &id, orgs).await;
            }
        }
        download(&app, &live).await;
        save(&app);
        emit(&app);
    });
}

/// Whether the user is in the service chat that holds the alias of organization `org`.
fn has_aliased(app: &AppHandle, org: u64) -> bool {
    with_disk(app, |d| {
        d.sets
            .iter()
            .any(|c| c.set.organizations.contains(&org) && d.aliased.contains(&c.set.chat_id.0))
    })
}

/// Looks up the service chats of the user's organizations by their aliases and joins the ones the
/// user is not in yet. An organization whose alias is free gets it on the user's own service chat
/// there, if the user may change that chat.
async fn discover(app: &AppHandle, live: &Live, only: Option<u64>) -> Result<Vec<(String, Vec<u64>)>, String> {
    with_disk(app, |d| d.looked_ms = clock::now_ms());
    let orgs = live.shared.lock().map(|sh| sh.orgs.clone()).unwrap_or_default();
    let mut web = live.web.clone_light();
    let mut joined = vec![];
    for org in orgs.into_iter().filter(|org| only.is_none_or(|only| only == *org)) {
        if only.is_none() && has_aliased(app, org) {
            continue;
        }
        let Some(alias) = ce::service_alias(org) else { continue };
        let reply = web.rpc("get_chats_info", json!({ "alias": alias })).await;
        let found = match chat_lookup(reply, |v| aliased_chat(v, org)) {
            Ok(found) => found,
            Err(e) if only.is_some() => return Err(e.to_string()),
            Err(e) => {
                eprintln!("service chat alias: {e}");
                continue;
            }
        };
        let Some(AliasedChat {
            id,
            organizations: orgs,
            invite,
            joinable,
        }) = found
        else {
            match name_own(app, &mut web, org, &alias).await {
                Ok(Some(chat)) if only.is_some() => joined.push(chat),
                Ok(_) => {}
                Err(e) if only.is_some() => return Err(e.to_string()),
                Err(e) => eprintln!("service chat lookup: {e}"),
            }
            continue;
        };
        if with_disk(app, |d| d.foreign.contains(&id)) {
            continue;
        }
        // Whether the user is in the chat is Telemost's word, not the disk's: a chat they left or
        // were removed from may still be cached.
        let (cached, was_expected) = with_disk(app, |d| {
            d.aliased.insert(id.clone());
            let was_expected = d.expected.insert(id.clone(), org);
            (d.sets.iter().any(|c| c.set.chat_id.0 == id), was_expected)
        });
        eprintln!(
            "service chat by alias: {}, joinable: {joinable}, cached: {cached}",
            id_pattern(&id)
        );
        if !joinable && cached && only.is_none() {
            continue;
        }
        let was_service = live
            .shared
            .lock()
            .map(|mut sh| !sh.service.insert(id.clone()))
            .unwrap_or(true);
        if joinable {
            // A public chat is joined by its invite, as by a link: `activate_chat` answers a
            // non-member with `no_permissions_for_this_chat_operation`.
            let join = match &invite {
                Some(hash) => web.rpc("invite", json!({ "invite": hash })).await,
                None => web.rpc("activate_chat", json!({ "chat_id": id })).await,
            };
            if let Err(e) = join.as_ref().map_err(ToString::to_string).and_then(rpc_ok) {
                // Not joined: what this found is taken back, the chat's events go to the user as
                // any chat's (unless it was a service chat before).
                with_disk(app, |d| {
                    d.aliased.remove(&id);
                    match was_expected {
                        Some(before) => d.expected.insert(id.clone(), before),
                        None => d.expected.remove(&id),
                    };
                });
                if !was_service && let Ok(mut sh) = live.shared.lock() {
                    sh.service.remove(&id);
                }
                eprintln!("service chat join {}: {e}", id_pattern(&id));
                if only.is_some() {
                    return Err(e);
                }
                continue;
            }
            eprintln!("service chat {}: joined", id_pattern(&id));
        }
        mute(live, &id).await;
        joined.push((id, orgs));
    }
    save(app);
    Ok(joined)
}

/// A service chat found by its alias.
#[derive(Debug, PartialEq, Eq)]
struct AliasedChat {
    id: String,
    organizations: Vec<u64>,
    /// The invite hash to join it by, when the answer has one.
    invite: Option<String>,
    /// Telemost offers the user to join it (the `join` right): they are not in it.
    joinable: bool,
}

/// The service chat in a `get_chats_info {alias}` answer, if it is one of organization `org`.
/// An alias is global in Telemost, so the name, the marker and the organization are checked; the
/// preview of a chat the user is not in may lack the description or the organizations.
fn aliased_chat(v: &Value, org: u64) -> Option<AliasedChat> {
    let c = v.pointer("/data/chats/0")?;
    if c.get("name").and_then(Value::as_str) != Some(SERVICE_CHAT_NAME) {
        return None;
    }
    if let Some(d) = c.get("description").and_then(Value::as_str)
        && !d.contains(SERVICE_MARKER)
    {
        return None;
    }
    let orgs = u64_list(c.get("organization_ids"));
    if !orgs.is_empty() && !orgs.contains(&org) {
        return None;
    }
    Some(AliasedChat {
        id: c.get("chat_id")?.as_str()?.to_owned(),
        organizations: if orgs.is_empty() { vec![org] } else { orgs },
        invite: c.get("invite_hash").and_then(Value::as_str).map(str::to_owned),
        joinable: c
            .get("rights")
            .and_then(Value::as_array)
            .is_some_and(|r| r.iter().any(|x| x == "join")),
    })
}

/// Gives the alias of organization `org` to the user's service chat there (the first by ID, as
/// [`sets`] picks), when the user may change it.
async fn name_own(
    app: &AppHandle,
    web: &mut WebClient,
    org: u64,
    alias: &str,
) -> Result<Option<(String, Vec<u64>)>, WebError> {
    let Some(id) = with_disk(app, |d| {
        d.sets
            .iter()
            .filter(|c| c.set.organizations.contains(&org))
            .map(|c| c.set.chat_id.0.clone())
            .min()
    }) else {
        return Ok(None);
    };
    let reply = web.rpc("get_chats_info", json!({ "chat_ids": [id] })).await;
    let Some((orgs, version)) = chat_lookup(reply, |v| {
        let (info, orgs) = matching_emoji_chat(v, &id, Some(org))?;
        let may_change = info
            .get("rights")
            .and_then(Value::as_array)
            .is_some_and(|r| r.iter().any(|x| x == "change"));
        let version = info.get("version").and_then(Value::as_u64).filter(|_| may_change);
        Some((orgs, version))
    })?
    else {
        return Ok(None);
    };
    if let Some(version) = version
        && set_alias(web, &id, version, alias).await
    {
        with_disk(app, |d| d.aliased.insert(id.clone()));
    }
    Ok(Some((id, orgs)))
}

/// Sets the alias of a service chat, with its name, description and publicity, so nothing else
/// changes.
async fn set_alias(web: &mut WebClient, id: &str, version: u64, alias: &str) -> bool {
    let r = web
        .rpc(
            "set_chat_info",
            json!({ "chat_id": id, "version": version, "name": SERVICE_CHAT_NAME,
                "description": SERVICE_DESCRIPTION, "public": true, "alias": alias }),
        )
        .await;
    match r.as_ref().map_err(ToString::to_string).and_then(rpc_ok) {
        Ok(()) => {
            eprintln!("service chat {}: alias set", id_pattern(id));
            true
        }
        Err(e) => {
            eprintln!("service chat {} alias: {e}", id_pattern(id));
            false
        }
    }
}

/// Mutes a service chat in Telemost, so no client notifies about it.
async fn mute(live: &Live, chat: &str) {
    if let Err(e) = put_notify_level(live, chat, NotifyLevel::Nothing).await {
        eprintln!("service chat mute: {e}");
    }
}

async fn mark_read(app: &AppHandle, live: &Live, chat: &str, ts: Timestamp, seq: u64) {
    let state = app.state::<AppState>();
    let done = state
        .service
        .marked
        .lock()
        .is_ok_and(|m| m.get(chat).is_some_and(|s| *s >= seq));
    if done || ts == 0 || seq == 0 {
        return;
    }
    if push(live, wire::seen_marker(chat, ts, seq)).await.is_ok()
        && let Ok(mut m) = state.service.marked.lock()
    {
        m.insert(chat.to_owned(), seq);
    }
}

/// Whether a `history` answer says the user is not in the chat (they left it or were removed).
fn not_member(v: &Value) -> bool {
    v.get("ErrorInfos")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|e| e.get("Message").and_then(Value::as_str))
        .any(|m| m.contains("not in chat members"))
}

/// Whether a history answer is one with an error: it says nothing of the chat.
pub(super) fn failed(v: &Value) -> bool {
    v.get("ErrorInfos")
        .and_then(Value::as_array)
        .is_some_and(|e| !e.is_empty())
}

/// Drops a service chat the user is no longer in: its set and its alias mark go, and the alias is
/// looked up again at once, so the client joins the chat anew instead of keeping an empty set.
fn forget(app: &AppHandle, chat: &str) {
    with_disk(app, |d| {
        d.sets.retain(|c| c.set.chat_id.0 != chat);
        d.aliased.remove(chat);
        d.expected.remove(chat);
        d.looked_ms = 0;
    });
    save(app);
    eprintln!("service chat {}: not a member, forgotten", id_pattern(chat));
}

/// Stops using a chat that is not a service chat of its organization after all: its set and marks
/// go, it is never used again, it shows in the list from the next start, and the client leaves it,
/// as it joined it by itself.
async fn distrust(app: &AppHandle, live: &Live, chat: &str) {
    with_disk(app, |d| {
        d.sets.retain(|c| c.set.chat_id.0 != chat);
        d.aliased.remove(chat);
        d.expected.remove(chat);
        d.foreign.insert(chat.to_owned());
    });
    save(app);
    if let Ok(mut sh) = live.shared.lock() {
        sh.service.remove(chat);
    }
    let mut web = live.web.clone_light();
    let version = web
        .rpc("get_chats_info", json!({ "chat_ids": [chat] }))
        .await
        .ok()
        .and_then(|v| v.pointer("/data/chats/0/version").and_then(Value::as_u64));
    if let Some(version) = version {
        let left = web.rpc("leave", json!({ "chat_id": chat, "version": version })).await;
        if let Err(e) = left.as_ref().map_err(ToString::to_string).and_then(rpc_ok) {
            eprintln!("service chat {} leave: {e}", id_pattern(chat));
        }
    }
    eprintln!("service chat {}: not of its organization, left", id_pattern(chat));
}

/// Reads the whole service chat, rebuilds its set, keeps it on disk and marks the chat read.
async fn refresh(app: &AppHandle, live: &Arc<Live>, chat: &str, mut orgs: Vec<u64>) -> Result<(), String> {
    let state = app.state::<AppState>();
    let mut messages = Vec::new();
    let mut before = None;
    let (mut last_ts, mut last_edit_ts, mut last_seq) = (0, 0, 0);
    for page in 0..MAX_PAGES {
        let (_, body) = history_page(&state, live.clone(), chat, PAGE, Span::Before(before)).await?;
        if not_member(&body) {
            forget(app, chat);
            return Err("the user is not in the chat any more".to_owned());
        }
        let c = &body["Chats"][0];
        if page == 0 {
            last_ts = c.get("LastTsMcs").and_then(Value::as_u64).unwrap_or(0);
            last_edit_ts = c.get("LastEditTsMcs").and_then(Value::as_u64).unwrap_or(0);
            last_seq = c.get("LastSeqNo").and_then(Value::as_u64).unwrap_or(0);
            if failed(&body) {
                return Err("Telemost did not return the service chat".to_owned());
            }
            let history_orgs = history_organizations(c);
            let mut told = history_orgs.is_some();
            let mut o = history_orgs.unwrap_or_default();
            // The alias is global in Telemost and its preview may lack the organizations: only a
            // member sees them. A chat found for an organization it does not belong to is a
            // look-alike: the client leaves it and never uses it.
            let (expected, known) = with_disk(app, |d| {
                let known = d.sets.iter().any(|s| s.set.chat_id.0 == chat);
                (d.expected.get(chat).copied(), known)
            });
            // Not used before that is known, nor when the list of chats names other organizations
            // than the expected one: asked for where the history does not tell.
            let listed_other = expected.is_some_and(|org| !orgs.is_empty() && !orgs.contains(&org));
            if expected.is_some() && (!known || listed_other) && !told {
                let mut web = live.web.clone_light();
                let info = web.rpc("get_chats_info", json!({ "chat_ids": [chat] })).await;
                let orgs = info.map_err(|e| e.to_string()).map(|v| organizations_in(&v, chat))?;
                o = orgs.ok_or("Telemost did not say whose the service chat is")?;
                told = true;
            }
            if let Some(org) = expected
                && told
                && !o.contains(&org)
            {
                distrust(app, live, chat).await;
                return Err("the chat behind the alias is not one of the organization".to_owned());
            }
            if !o.is_empty() {
                orgs = o;
            }
        }
        let raw: Vec<u64> = c
            .get("Messages")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|m| {
                m.get("ServerMessage")
                    .unwrap_or(m)
                    .pointer("/ServerMessageInfo/Timestamp")
                    .and_then(Value::as_u64)
            })
            .collect();
        messages.extend(convert::from_history(&body, Some(&live.me)).messages);
        match raw.iter().min() {
            Some(oldest) if raw.len() >= PAGE as usize => before = Some(*oldest),
            _ => break,
        }
    }
    let set = ce::build(&ChatId(chat.to_owned()), &orgs, &messages);
    eprintln!(
        "service chat {}: {} messages, {} emoji, {} taken names",
        id_pattern(chat),
        messages.len(),
        set.emoji.len(),
        set.taken.len()
    );
    with_disk(app, |d| {
        d.sets.retain(|c| c.set.chat_id.0 != chat);
        d.sets.push(Cached {
            set,
            last_ts,
            last_edit_ts,
        });
    });
    save(app);
    let last = messages.iter().max_by_key(|m| m.seq_no);
    let (ts, seq) = match last {
        _ if last_ts > 0 && last_seq > 0 => (last_ts, last_seq),
        Some(m) => (m.ts, m.seq_no),
        None => (0, 0),
    };
    mark_read(app, live, chat, ts, seq).await;
    download(app, live).await;
    Ok(())
}

/// File of an emoji image on disk: the file ID made a plain file name, as an attachment's name is.
fn file_path(app: &AppHandle, file_id: &str) -> Option<PathBuf> {
    dir(app).map(|d| d.join("files").join(crate::downloads::safe_name(file_id)))
}

/// Downloads the images of the emoji that are not on disk yet, after deleting the ones of emoji
/// that are gone.
async fn download(app: &AppHandle, live: &Live) {
    use futures_util::StreamExt;
    let ids: BTreeSet<String> = sets(app)
        .iter()
        .flat_map(|s| s.emoji.iter().chain(&s.taken))
        .map(|e| e.file_id.clone())
        .collect();
    if let Some(files) = dir(app).map(|d| d.join("files")) {
        let keep: BTreeSet<std::ffi::OsString> = ids
            .iter()
            .filter_map(|id| file_path(app, id)?.file_name().map(ToOwned::to_owned))
            .collect();
        let kept = prune(&files, &keep);
        app.state::<AppState>()
            .service
            .cached_bytes
            .store(kept, Ordering::SeqCst);
    }
    let missing: Vec<String> = ids
        .into_iter()
        .filter(|id| file_path(app, id).is_some_and(|p| !p.exists()))
        .collect();
    let jobs = missing.into_iter().map(|id| async move { fetch(app, live, &id).await });
    futures_util::stream::iter(jobs)
        .buffer_unordered(DOWNLOADS)
        .for_each(|_| async {})
        .await;
}

async fn fetch(app: &AppHandle, live: &Live, file_id: &str) -> Result<Vec<u8>, String> {
    let (bytes, _) = live
        .web
        .fetch_file(file_id, None, ce::MAX_BYTES)
        .await
        .map_err(|e| e.to_string())?;
    let cached = &app.state::<AppState>().service.cached_bytes;
    let len = bytes.len() as u64;
    if cached.fetch_add(len, Ordering::SeqCst) + len > CACHE_LIMIT {
        cached.fetch_sub(len, Ordering::SeqCst);
        return Ok(bytes);
    }
    if file_path(app, file_id).is_none_or(|path| cache_image(&path, &bytes).is_err()) {
        cached.fetch_sub(len, Ordering::SeqCst);
    }
    Ok(bytes)
}

fn cache_image(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let parent = path.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
    crate::folders::make(parent)?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    tmp.write_all(bytes)?;
    tmp.persist_noclobber(path)?;
    Ok(())
}

/// Deletes the files in `dir` whose names are not in `keep` (images of deleted emoji, leftovers
/// of an interrupted write). Returns the bytes of the files kept.
fn prune(dir: &std::path::Path, keep: &BTreeSet<std::ffi::OsString>) -> u64 {
    let Ok(entries) = std::fs::read_dir(dir) else { return 0 };
    let mut kept = 0;
    for entry in entries.flatten() {
        if keep.contains(&entry.file_name()) {
            kept += entry.metadata().map_or(0, |m| m.len());
        } else {
            let _ = std::fs::remove_file(entry.path());
        }
    }
    kept
}

/// The image type by its first bytes: the storage does not always say.
fn sniff(bytes: &[u8]) -> &'static str {
    match bytes {
        [0x89, b'P', b'N', b'G', ..] => "image/png",
        [b'G', b'I', b'F', b'8', ..] => "image/gif",
        [0xFF, 0xD8, ..] => "image/jpeg",
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => "image/webp",
        _ => "application/octet-stream",
    }
}

/// Serves an emoji image for `mostikfile://localhost/emoji/<file id>`: from disk, so it shows
/// even before the connection is up, else from the storage.
pub async fn serve(app: &AppHandle, file_id: &str) -> Result<(Vec<u8>, String), String> {
    if let Some(bytes) = file_path(app, file_id).and_then(|p| std::fs::read(p).ok()) {
        let kind = sniff(&bytes).to_owned();
        return Ok((bytes, kind));
    }
    let live = live(&app.state::<AppState>()).await?;
    let bytes = fetch(app, &live, file_id).await?;
    let kind = sniff(&bytes).to_owned();
    Ok((bytes, kind))
}

/// The custom emoji sets, from disk until the connection reads the chats.
#[tauri::command]
pub fn custom_emoji(app: AppHandle) -> Out<cmd::CustomEmoji> {
    sets(&app)
}

/// Picks an image for a new emoji.
#[tauri::command]
pub async fn pick_emoji_image(app: AppHandle) -> Result<Out<cmd::PickEmojiImage>, String> {
    use tauri_plugin_dialog::DialogExt;
    let dialog = app
        .dialog()
        .file()
        .add_filter("Images", &["png", "gif", "jpg", "jpeg", "webp"]);
    pick(&app, dialog, false).await
}

/// An image ready to post: bytes, file extension and MIME type, size.
struct Prepared {
    bytes: Vec<u8>,
    ext: &'static str,
    mime: &'static str,
    width: u32,
    height: u32,
}

#[derive(Debug)]
enum PrepareError {
    Unsupported,
    BigGif,
    Big,
}

/// A GIF goes as is when it is small enough (animations are not re-encoded); a still image is
/// scaled down into [`UPLOAD_SIDE`] and posted as PNG.
fn prepare(bytes: Vec<u8>) -> Result<Prepared, PrepareError> {
    use image::ImageFormat;
    let format = image::guess_format(&bytes).map_err(|_| PrepareError::Unsupported)?;
    if format == ImageFormat::Gif {
        if bytes.len() > MAX_UPLOAD {
            return Err(PrepareError::BigGif);
        }
        let size = imagesize::blob_size(&bytes).map_err(|_| PrepareError::Unsupported)?;
        return Ok(Prepared {
            bytes,
            ext: "gif",
            mime: "image/gif",
            width: size.width as u32,
            height: size.height as u32,
        });
    }
    if !matches!(format, ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP) {
        return Err(PrepareError::Unsupported);
    }
    let img = image::load_from_memory_with_format(&bytes, format).map_err(|_| PrepareError::Unsupported)?;
    let img = if img.width() > UPLOAD_SIDE || img.height() > UPLOAD_SIDE {
        img.resize(UPLOAD_SIDE, UPLOAD_SIDE, image::imageops::FilterType::Lanczos3)
    } else {
        img
    };
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, ImageFormat::Png)
        .map_err(|_| PrepareError::Unsupported)?;
    let bytes = out.into_inner();
    if bytes.len() > MAX_UPLOAD {
        return Err(PrepareError::Big);
    }
    Ok(Prepared {
        bytes,
        ext: "png",
        mime: "image/png",
        width: img.width(),
        height: img.height(),
    })
}

fn name_error(app: &AppHandle, name: &str) -> Option<String> {
    if ce::valid_name(name) {
        return None;
    }
    let standard = ce::is_standard_name(name);
    Some(
        if standard {
            text(
                app,
                "Так называется стандартный emoji, выберите другое имя.",
                "A standard emoji has this name, pick another one.",
            )
        } else {
            text(
                app,
                "Имя: латинские строчные буквы, цифры, «_» и «-», до 40 символов.",
                "Name: lowercase Latin letters, digits, “_” and “-”, up to 40 characters.",
            )
        }
        .to_owned(),
    )
}

fn taken_error(app: &AppHandle) -> String {
    text(app, "Это имя уже занято.", "This name is already taken.").to_owned()
}

/// The service chat for organization `org` to post to: a known one, one found among the public
/// chats, or a new one.
async fn chat_for(app: &AppHandle, live: &Arc<Live>, org: Option<u64>) -> Result<(String, Vec<u64>), String> {
    let orgs = live.shared.lock().map_err(|e| e.to_string())?.orgs.clone();
    let org = emoji_write_org(org, &orgs).ok_or(cmd::EMOJI_ORG_UNVERIFIED)?;
    let matching = |orgs: &[u64]| emoji_org_matches(org, orgs);
    for set in sets(app).into_iter().filter(|s| matching(&s.organizations)) {
        if let Some(orgs) = confirmed_emoji_chat(live, &set.chat_id.0, org).await? {
            return Ok((set.chat_id.0, orgs));
        }
    }
    // A discovery preview can infer the organization from the alias. Check the joined chat itself.
    if let Some(org_id) = org {
        for (id, _) in discover(app, live, Some(org_id)).await.map_err(emoji_lookup_failed)? {
            if let Some(orgs) = confirmed_emoji_chat(live, &id, org).await? {
                let orgs =
                    refresh_and_recheck_emoji_chat(refresh(app, live, &id, orgs), confirmed_emoji_chat(live, &id, org))
                        .await?;
                return Ok((id, orgs));
            }
        }
    }
    create(app, live, org).await
}

/// Once discovery found the organization's chat, a failed recheck stops this attempt.
async fn refresh_and_recheck_emoji_chat(
    refresh: impl Future<Output = Result<(), String>>,
    confirm: impl Future<Output = Result<Option<Vec<u64>>, String>>,
) -> Result<Vec<u64>, String> {
    refresh.await?;
    confirm.await?.ok_or_else(|| cmd::EMOJI_ORG_UNVERIFIED.to_owned())
}

fn emoji_write_org(requested: Option<u64>, available: &[u64]) -> Option<Option<u64>> {
    match (requested, available) {
        (Some(org), orgs) if orgs.contains(&org) => Some(Some(org)),
        (None, [org]) => Some(Some(*org)),
        (None, []) => Some(None),
        _ => None,
    }
}

fn emoji_org_matches(org: Option<u64>, organizations: &[u64]) -> bool {
    org.map_or_else(|| organizations.is_empty(), |org| organizations.contains(&org))
}

fn verified_emoji_orgs(info: &Value, id: &str, org: Option<u64>) -> Option<Vec<u64>> {
    if info.get("chat_id").and_then(Value::as_str) != Some(id)
        || info.get("name").and_then(Value::as_str) != Some(SERVICE_CHAT_NAME)
        || !info
            .get("description")
            .and_then(Value::as_str)
            .is_some_and(|d| d.contains(SERVICE_MARKER))
    {
        return None;
    }
    let orgs = info
        .get("organization_ids")?
        .as_array()?
        .iter()
        .map(convert::uint)
        .collect::<Option<Vec<_>>>()?;
    emoji_org_matches(org, &orgs).then_some(orgs)
}

/// A completed lookup without a matching chat lets the caller try the next destination.
fn chat_lookup<T>(
    reply: Result<Value, WebError>,
    matching: impl FnOnce(&Value) -> Option<T>,
) -> Result<Option<T>, WebError> {
    match reply {
        Ok(v) => Ok(matching(&v)),
        Err(WebError::NotFound { method } | WebError::InvalidRpcBody { method, .. }) if method == "get_chats_info" => {
            Ok(None)
        }
        Err(e) => Err(e),
    }
}

fn matching_emoji_chat<'a>(v: &'a Value, id: &str, org: Option<u64>) -> Option<(&'a Value, Vec<u64>)> {
    v.pointer("/data/chats")?
        .as_array()?
        .iter()
        .find_map(|info| verified_emoji_orgs(info, id, org).map(|orgs| (info, orgs)))
}

async fn confirmed_emoji_chat(live: &Live, id: &str, org: Option<u64>) -> Result<Option<Vec<u64>>, String> {
    let reply = live
        .web
        .clone_light()
        .rpc("get_chats_info", json!({ "chat_ids": [id] }))
        .await;
    chat_lookup(reply, |v| matching_emoji_chat(v, id, org).map(|(_, orgs)| orgs)).map_err(emoji_lookup_failed)
}

fn emoji_lookup_failed(e: impl std::fmt::Display) -> String {
    eprintln!("service chat lookup: {e}");
    cmd::EMOJI_ORG_UNVERIFIED.to_owned()
}

/// Creates the service chat: a public group of organization `org` with the marker in its
/// description, muted. Telemost puts a new group in no organization until it is given one.
async fn create(app: &AppHandle, live: &Live, org: Option<u64>) -> Result<(String, Vec<u64>), String> {
    let v = rpc(
        live,
        "create_chat",
        json!({ "name": SERVICE_CHAT_NAME, "members": [live.me.0], "channel": false, "public": false }),
    )
    .await?;
    let id = v
        .pointer("/data/chat_id")
        .and_then(Value::as_str)
        .ok_or("Telemost did not return the chat ID")?
        .to_owned();
    // Hidden before any of its events arrive.
    if let Ok(mut sh) = live.shared.lock() {
        sh.service.insert(id.clone());
    }
    let version = v.pointer("/data/version").and_then(Value::as_u64).unwrap_or(0);
    let (info, orgs) = match setup_emoji_chat(live, &id, org).await {
        Ok(chat) => chat,
        Err(e) => {
            let version = chat_info_raw(live, &id)
                .await
                .ok()
                .and_then(|info| info.get("version").and_then(Value::as_u64))
                .unwrap_or(version);
            match rpc(live, "leave", json!({ "chat_id": id, "version": version })).await {
                Ok(_) => {
                    if let Ok(mut sh) = live.shared.lock() {
                        sh.service.remove(&id);
                    }
                }
                Err(cleanup) => eprintln!("could not leave incomplete service chat: {cleanup}"),
            }
            return Err(e);
        }
    };
    mute(live, &id).await;
    let mut web = live.web.clone_light();
    // The alias lets colleagues find the chat; when another one took it a moment ago, every
    // client turns to that one.
    let version = info.get("version").and_then(Value::as_u64).unwrap_or(0);
    let alias = org.filter(|o| orgs.contains(o)).and_then(ce::service_alias);
    let aliased = match alias {
        Some(alias) => set_alias(&mut web, &id, version, &alias).await,
        None => false,
    };
    with_disk(app, |d| {
        if aliased {
            d.aliased.insert(id.clone());
        }
        d.sets.push(Cached {
            set: EmojiSet::empty(ChatId(id.clone()), orgs.clone()),
            last_ts: 0,
            last_edit_ts: 0,
        })
    });
    save(app);
    eprintln!("service chat created: {}", id_pattern(&id));
    Ok((id, orgs))
}

async fn setup_emoji_chat(live: &Live, id: &str, org: Option<u64>) -> Result<(Value, Vec<u64>), String> {
    if let Some(org) = org {
        rpc(
            live,
            "update_chat_organizations",
            json!({ "chat": id, "organization_id": org }),
        )
        .await
        .map_err(|e| {
            eprintln!("service chat organization: {e}");
            cmd::EMOJI_ORG_UNVERIFIED
        })?;
    }
    let info = chat_info_raw(live, id).await?;
    if info.get("chat_id").and_then(Value::as_str) != Some(id) {
        return Err(cmd::EMOJI_ORG_UNVERIFIED.into());
    }
    let orgs = info
        .get("organization_ids")
        .and_then(Value::as_array)
        .and_then(|ids| ids.iter().map(convert::uint).collect::<Option<Vec<_>>>())
        .filter(|ids| emoji_org_matches(org, ids))
        .ok_or(cmd::EMOJI_ORG_UNVERIFIED)?;
    let version = info
        .get("version")
        .and_then(Value::as_u64)
        .ok_or(cmd::EMOJI_ORG_UNVERIFIED)?;
    rpc(
        live,
        "set_chat_info",
        json!({
            "chat_id": id, "version": version, "name": SERVICE_CHAT_NAME,
            "description": SERVICE_DESCRIPTION, "public": true
        }),
    )
    .await?;
    let info = chat_info_raw(live, id).await?;
    verified_emoji_orgs(&info, id, org).ok_or(cmd::EMOJI_ORG_UNVERIFIED)?;
    Ok((info, orgs))
}

/// Adds a custom emoji: the picked image goes to the organization's service chat with the
/// caption `:name:`. Returns the new sets.
#[tauri::command]
pub async fn add_custom_emoji(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    args: Args<cmd::AddCustomEmoji>,
) -> Result<Out<cmd::AddCustomEmoji>, String> {
    let emoji = args;
    let generation = state.session.current();
    let file = super::files::selection(&state, &emoji.path)?;
    if let Some(e) = name_error(&app, &emoji.name) {
        return Err(e);
    }
    let bytes = file.read(super::files::PREVIEW_LIMIT).await.map_err(|e| match e {
        mostik_yandex::web::WebError::TooLarge(_) => cmd::EMOJI_IMAGE_TOO_LARGE.to_owned(),
        mostik_yandex::web::WebError::FileChanged => cmd::FILE_CHANGED.to_owned(),
        _ => e.to_string(),
    })?;
    let prepared = tokio::task::spawn_blocking(move || prepare(bytes.into()))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| {
            match e {
                PrepareError::Unsupported => text(
                    &app,
                    "Нужна картинка PNG, JPEG, WebP или GIF.",
                    "Pick a PNG, JPEG, WebP or GIF image.",
                ),
                PrepareError::BigGif => text(
                    &app,
                    "GIF больше 128 КБ: уменьшите его.",
                    "The GIF is over 128 KB: make it smaller.",
                ),
                PrepareError::Big => text(&app, "Картинка слишком большая.", "The image is too large."),
            }
            .to_owned()
        })?;
    let live = live(&state).await?;
    let _busy = hold(&state, &live).await.ok_or("signed out")?;
    if !state.session.is_current(generation) {
        return Err(cmd::FILE_NOT_SELECTED.into());
    }
    let (chat, orgs) = chat_for(&app, &live, emoji.org).await?;
    let taken = sets(&app)
        .iter()
        .any(|s| s.chat_id.0 == chat && s.by_name(&emoji.name).is_some());
    if taken {
        return Err(taken_error(&app));
    }
    if !state.session.is_current(generation) {
        return Err(cmd::FILE_NOT_SELECTED.into());
    }
    let payload = request_id();
    let file_name = format!("{}.{}", emoji.name, prepared.ext);
    let size = prepared.bytes.len();
    let file_id = live
        .web
        .clone_light()
        .upload_file(&chat, &payload, &file_name, prepared.mime, prepared.bytes.into())
        .await
        .map_err(|e| e.to_string())?;
    let info = wire::file_info(&file_id, &file_name, size);
    let item = wire::gallery_image(prepared.width.into(), prepared.height.into(), info);
    let msg = wire::gallery(&chat, &payload, vec![item], &ce::caption(&emoji.name));
    // The connection may have closed while the image was going.
    let live = live_again(&state, generation, &live).await?;
    push(&live, msg).await?;
    super::files::forget_selections(&state, [&emoji.path]);
    refresh(&app, &live, &chat, orgs).await?;
    emit(&app);
    Ok(sets(&app))
}

/// Deletes an own emoji: its message goes, and its reactions show as unknown.
#[tauri::command]
pub async fn delete_custom_emoji(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    args: Args<cmd::DeleteCustomEmoji>,
) -> Result<Out<cmd::DeleteCustomEmoji>, String> {
    let DeleteEmojiArgs {
        chat_id: ChatId(chat_id),
        ts,
    } = args;
    let live = live(&state).await?;
    let _busy = hold(&state, &live).await.ok_or("signed out")?;
    // Only an emoji of the user's own in a service chat: the command deletes nothing else.
    if !own_emoji(&app, &chat_id, ts, &live.me) {
        return Err("not an own custom emoji".into());
    }
    push(&live, wire::delete(&chat_id, ts)).await?;
    let orgs = organizations_of(&app, &chat_id);
    refresh(&app, &live, &chat_id, orgs).await?;
    emit(&app);
    Ok(sets(&app))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emoji_lookup_allows_other_candidates_after_an_answer_with_no_match() {
        for reply in [
            json!({"status": "error", "data": {"code": "unknown_alias"}}),
            json!({"status": "error", "data": {"code": "no_permissions_for_this_chat_operation"}}),
            json!({"status": "ok"}),
            json!({"status": "ok", "data": {"chats": []}}),
            json!({"status": "ok", "data": {"chats": [{"chat_id": "wrong-org", "organization_ids": [1]}]}}),
        ] {
            assert!(
                chat_lookup(Ok(reply.clone()), |v| aliased_chat(v, 2))
                    .unwrap()
                    .is_none()
            );
            assert!(
                chat_lookup(Ok(reply), |v| matching_emoji_chat(v, "known", Some(2))
                    .map(|(_, orgs)| orgs))
                .unwrap()
                .is_none()
            );
        }
        let missing = WebError::NotFound {
            method: "get_chats_info".into(),
        };
        assert!(chat_lookup(Err(missing), |v| aliased_chat(v, 2)).unwrap().is_none());
        let empty_body = WebError::InvalidRpcBody {
            method: "get_chats_info".into(),
            status: reqwest::StatusCode::FORBIDDEN,
        };
        assert!(chat_lookup(Err(empty_body), |v| aliased_chat(v, 2)).unwrap().is_none());
    }

    #[test]
    fn emoji_lookup_stops_after_an_outage_and_accepts_a_verified_match() {
        let unavailable = WebError::Unavailable {
            method: "get_chats_info".into(),
            status: 503,
        };
        assert!(matches!(
            chat_lookup(Err(unavailable), |v| aliased_chat(v, 2)),
            Err(WebError::Unavailable { .. })
        ));
        let reply = json!({"status": "ok", "data": {"chats": [{
            "chat_id": "known", "name": SERVICE_CHAT_NAME, "description": SERVICE_MARKER, "organization_ids": [2]
        }]}});
        assert!(
            chat_lookup(Ok(reply.clone()), |v| aliased_chat(v, 2))
                .unwrap()
                .is_some()
        );
        assert_eq!(
            chat_lookup(Ok(reply), |v| matching_emoji_chat(v, "known", Some(2))
                .map(|(_, orgs)| orgs))
            .unwrap(),
            Some(vec![2])
        );
    }

    #[tokio::test]
    async fn a_missing_emoji_recheck_stops_after_refresh() {
        let reply = Err(WebError::InvalidRpcBody {
            method: "get_chats_info".into(),
            status: reqwest::StatusCode::FORBIDDEN,
        });
        let confirmation = chat_lookup(reply, |v| {
            matching_emoji_chat(v, "known", Some(2)).map(|(_, orgs)| orgs)
        })
        .map_err(emoji_lookup_failed);
        assert!(matches!(confirmation, Ok(None)));
        let result = refresh_and_recheck_emoji_chat(std::future::ready(Ok(())), std::future::ready(confirmation)).await;
        assert_eq!(result, Err(cmd::EMOJI_ORG_UNVERIFIED.into()));
    }

    #[test]
    fn emoji_writes_require_a_confirmed_destination_in_the_requested_org() {
        let info = |id, orgs: Value| {
            json!({
                "chat_id": id, "name": SERVICE_CHAT_NAME, "description": SERVICE_MARKER, "organization_ids": orgs,
            })
        };
        assert_eq!(emoji_write_org(Some(2), &[1, 2]), Some(Some(2)));
        assert_eq!(emoji_write_org(Some(2), &[1]), None);
        assert_eq!(emoji_write_org(None, &[1, 2]), None);
        assert_eq!(emoji_write_org(None, &[1]), Some(Some(1)));
        assert_eq!(emoji_write_org(None, &[]), Some(None));
        assert_eq!(
            verified_emoji_orgs(&info("right", json!([2])), "right", Some(2)),
            Some(vec![2])
        );
        assert_eq!(verified_emoji_orgs(&info("other", json!([2])), "right", Some(2)), None);
        assert_eq!(verified_emoji_orgs(&info("right", json!([1])), "right", Some(2)), None);
        assert_eq!(verified_emoji_orgs(&info("right", json!(null)), "right", Some(2)), None);
        assert_eq!(
            verified_emoji_orgs(&info("right", json!(["invalid"])), "right", None),
            None
        );
        assert_eq!(
            verified_emoji_orgs(&info("right", json!([])), "right", None),
            Some(vec![])
        );
    }

    #[test]
    fn dotted_emoji_image_names_have_independent_staging_files() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("x.1");
        let second = dir.path().join("x.2");
        std::thread::scope(|s| {
            let first = s.spawn(|| cache_image(&first, b"first").unwrap());
            cache_image(&second, b"second").unwrap();
            first.join().unwrap();
        });
        assert_eq!(std::fs::read(first).unwrap(), b"first");
        assert_eq!(std::fs::read(second).unwrap(), b"second");
    }

    #[test]
    fn prune_keeps_only_current_images() {
        let dir = std::env::temp_dir().join(format!("mostik-prune-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (name, len) in [("disk_a", 3), ("disk_b", 5), ("disk_c.tmp", 7)] {
            std::fs::write(dir.join(name), vec![0; len]).unwrap();
        }
        let keep = BTreeSet::from(["disk_a".into(), "disk_x".into()]);
        assert_eq!(prune(&dir, &keep), 3);
        let left: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name())
            .collect();
        assert_eq!(left, ["disk_a"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn sniffs_images() {
        assert_eq!(sniff(b"\x89PNG\r\n"), "image/png");
        assert_eq!(sniff(b"GIF89a"), "image/gif");
        assert_eq!(sniff(b"RIFF\0\0\0\0WEBPVP8"), "image/webp");
        assert_eq!(sniff(b"<html>"), "application/octet-stream");
    }

    #[test]
    fn prepares_still_images_and_gifs() {
        let img = image::RgbaImage::from_pixel(300, 150, image::Rgba([10, 20, 30, 255]));
        let mut png = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let p = prepare(png.into_inner()).unwrap();
        assert_eq!((p.width, p.height, p.ext), (128, 64, "png"));
        assert!(matches!(
            prepare(b"not an image".to_vec()),
            Err(PrepareError::Unsupported)
        ));
        let mut gif = b"GIF89a".to_vec();
        gif.extend([1, 0, 1, 0, 0, 0, 0]);
        gif.resize(MAX_UPLOAD + 1, 0);
        assert!(matches!(prepare(gif), Err(PrepareError::BigGif)));
    }

    #[test]
    fn finds_marked_chats() {
        let v = json!({"data": {"chats": [
            {"chat_id": "0/0/a", "name": SERVICE_CHAT_NAME, "description": format!("x {SERVICE_MARKER}"), "organization_ids": [7]},
            {"chat_id": "0/0/b", "name": SERVICE_CHAT_NAME, "description": "someone's group"},
            {"chat_id": "0/0/c", "name": "other", "description": SERVICE_MARKER},
        ]}});
        assert_eq!(marked_chats(&v), vec![("0/0/a".to_owned(), vec![7], false)]);
    }

    #[test]
    fn drops_a_cache_of_the_old_scheme() {
        let old = json!({"me": "u", "looked_ms": 5, "aliased": ["0/0/a"], "sets": [{"set": {"chat_id": "0/0/a",
            "organizations": [7], "emoji": [], "taken": []}, "last_ts": 1, "last_edit_ts": 2}]});
        let d = Disk::load(&serde_json::to_vec(&old).unwrap());
        assert_eq!(
            (d.marker.as_str(), d.sets.len(), d.aliased.len()),
            (SERVICE_MARKER, 0, 0)
        );
        let mut current = old;
        current["marker"] = json!(SERVICE_MARKER);
        let d = Disk::load(&serde_json::to_vec(&current).unwrap());
        assert_eq!((d.me.as_str(), d.sets.len(), d.looked_ms), ("u", 1, 5));
        assert_eq!(Disk::load(b"not json").marker, SERVICE_MARKER);
    }

    #[test]
    fn reads_an_older_disk_cache() {
        let old = json!({"me": "u", "searched_ms": 5, "sets": [{"set": {"chat_id": "0/0/a",
            "organizations": [7], "emoji": [], "taken": []}, "last_ts": 1, "last_edit_ts": 2}]});
        let d: Disk = serde_json::from_value(old).unwrap();
        assert_eq!(
            (d.me.as_str(), d.sets.len(), d.looked_ms, d.aliased.len()),
            ("u", 1, 0, 0)
        );
    }

    #[test]
    fn tells_a_chat_the_user_left() {
        let left = json!({"Chats": [{"ChatId": "0/0/a", "Counters": {}, "Status": 2}],
            "ErrorInfos": [{"Message": "user not in chat members or it's a public chat and user/chat org ids don't match", "WorkerId": 76}],
            "Status": 2});
        assert!(not_member(&left));
        assert!(!not_member(&json!({"Chats": [{"ChatId": "0/0/a", "Messages": []}]})));
        let info = json!({"data": {"chats": [{"chat_id": "0/0/b"}, {"chat_id": "0/0/a", "organization_ids": [7]}]}});
        assert_eq!(organizations_in(&info, "0/0/a"), Some(vec![7]));
        // Not told, or no such chat: not the same as none.
        assert_eq!(organizations_in(&info, "0/0/b"), None);
        assert_eq!(organizations_in(&info, "0/0/c"), None);
        // A history's `ChatInfo` without the organizations says nothing of them either: the chat is
        // asked about, not taken for another organization's.
        assert_eq!(history_organizations(&json!({"ChatInfo": {"Name": "x"}})), None);
        assert_eq!(history_organizations(&json!({})), None);
        assert_eq!(
            history_organizations(&json!({"ChatInfo": {"OrganizationIds": []}})),
            Some(vec![])
        );
        assert_eq!(
            history_organizations(&json!({"ChatInfo": {"OrganizationIds": [7]}})),
            Some(vec![7])
        );
        // Nor does such an answer, or one with another error, say anything of the chat.
        assert!(failed(&left) && failed(&json!({"ErrorInfos": [{"Message": "busy"}]})));
        assert!(!failed(
            &json!({"Chats": [{"ChatId": "0/0/a", "Messages": []}], "ErrorInfos": []})
        ));
    }

    #[test]
    fn checks_the_aliased_chat() {
        let answer = |c: Value| json!({"status": "ok", "data": {"chats": [c]}});
        let found = |invite: Option<&str>, joinable| {
            Some(AliasedChat {
                id: "0/0/a".to_owned(),
                organizations: vec![7],
                invite: invite.map(str::to_owned),
                joinable,
            })
        };
        // What a non-member gets: no members, the right to join and the invite.
        let ours = answer(json!({"chat_id": "0/0/a", "name": SERVICE_CHAT_NAME,
            "description": format!("x {SERVICE_MARKER}"), "organization_ids": [7],
            "invite_hash": "h", "members": [], "rights": ["join", "read"]}));
        assert_eq!(aliased_chat(&ours, 7), found(Some("h"), true));
        assert_eq!(aliased_chat(&ours, 8), None);
        let preview = answer(json!({"chat_id": "0/0/a", "name": SERVICE_CHAT_NAME}));
        assert_eq!(aliased_chat(&preview, 7), found(None, false));
        let member = answer(
            json!({"chat_id": "0/0/a", "name": SERVICE_CHAT_NAME, "organization_ids": [7],
            "invite_hash": "h", "rights": ["read", "write", "change"]}),
        );
        assert_eq!(aliased_chat(&member, 7), found(Some("h"), false));
        let unmarked = answer(json!({"chat_id": "0/0/b", "name": SERVICE_CHAT_NAME, "description": "a group"}));
        assert_eq!(aliased_chat(&unmarked, 7), None);
        let other = answer(json!({"chat_id": "0/0/c", "name": "other", "description": SERVICE_MARKER}));
        assert_eq!(aliased_chat(&other, 7), None);
        assert_eq!(aliased_chat(&json!({"status": "ok", "data": {"chats": []}}), 7), None);
    }
}
