//! A plugin's own chat in Mostik ([`Permission::Chat`]), and the times it asked to run at
//! ([`Permission::Wake`]).
//!
//! The chat is kept beside the plugin's storage ([`CHAT`]) and is of its data: it goes with them at
//! sign-out, at removal, and with an update or a turning on that does not keep them. Nothing of it goes to
//! Telemost. Each message the user writes there is a run of the plugin ([`PluginCall::Message`]); the
//! plugin's own come as effects of any of its runs ([`Effect::Post`]). A link in one is to a message of a
//! chat the plugin may read when it is written, and stays one.
//!
//! Wake-ups ([`WAKES`]) are one-shot: the plugin asks for the next one each time. They wait while Mostik
//! is closed and come once at the next start, the earliest first, one run of a plugin at a time; they end
//! when the plugin is turned off or updated. A plugin turned on, updated, or in a session that begins gets a
//! start ([`START`]) first, at most [`STARTS_PER_HOUR`] an hour. A wake run is nobody's: it may write in
//! its chat and ask for wake-ups, not offer drafts, open links or show notices. What it writes notifies,
//! once a run, as a message does.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use mostik_core::ChatId;
use mostik_ipc::cmd::{self, Args, Out, PluginChatMuteArgs, PluginChatReadArgs, PluginChatSendArgs, PluginIdArgs};
use mostik_ipc::plugins::{PluginChat, PluginChatInfo, PluginEvent, PluginPost, PostPart};
use mostik_plugin_api::{Effect, HostReply, Permission, PluginCall, PostAuthor, PostView, START, limits};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager};

use super::{
    AppState, PLUGINS_EVENT, Place, account_known, changed, dir, lang, live, lock, plugins_still_held, read_bounded,
    real_plugin_dir, refuse_in_safe_mode, run, t, write_atomic,
};

/// The files of a plugin's chat and of its wake-ups, in its directory.
pub(super) const CHAT: &str = "chat.json";
pub(super) const WAKES: &str = "wakes.json";
/// The largest a chat is written (its oldest messages go first) and read: a chat written is always read.
const MAX_CHAT_WRITTEN: usize = 8 * 1024 * 1024;
const MAX_CHAT_FILE: usize = 2 * MAX_CHAT_WRITTEN;
const MAX_WAKES_FILE: usize = 64 * 1024;
/// How often the wake-ups due are looked for.
const TICK: Duration = Duration::from_secs(30);
/// How many starts a plugin gets in an hour: turning it on and off does not run it more often.
const STARTS_PER_HOUR: usize = 12;
/// The most bytes of texts one page of its history gives a plugin: a call has a size too.
const PAGE_BYTES: usize = 128 * 1024;
/// How many links of a message are shown as such.
const MAX_LINKS: usize = limits::MAX_POST_LINKS;

/// A plugin's chat as it is kept.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ChatFile {
    /// The number the next message gets: numbers are never given twice, also after one is removed.
    #[serde(default)]
    next: u64,
    /// The last message the user saw.
    #[serde(default)]
    read: u64,
    #[serde(default)]
    muted: bool,
    #[serde(default)]
    posts: Vec<Post>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Post {
    n: u64,
    /// Microseconds since the epoch, as messages are timed.
    ts: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    edited: Option<u64>,
    author: PostAuthor,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    key: Option<String>,
    /// Its text, its links resolved when it was written.
    pieces: Vec<Piece>,
}

/// A piece of a message as kept: text, or a link with the mark the plugin wrote for it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum Piece {
    Text {
        text: String,
    },
    Link {
        mark: String,
        chat: String,
        ts: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        thread: Option<u64>,
    },
}

impl Post {
    /// As written: what the plugin reads back.
    fn text(&self) -> String {
        self.pieces
            .iter()
            .map(|p| match p {
                Piece::Text { text } => text.as_str(),
                Piece::Link { mark, .. } => mark.as_str(),
            })
            .collect()
    }

    /// As shown.
    fn parts(&self) -> Vec<PostPart> {
        self.pieces
            .iter()
            .map(|p| match p {
                Piece::Text { text } => PostPart::Text { text: text.clone() },
                Piece::Link { chat, ts, thread, .. } => PostPart::Link {
                    chat_id: ChatId(chat.clone()),
                    ts: *ts,
                    thread: *thread,
                },
            })
            .collect()
    }
}

/// The wake-ups a plugin waits for.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct Wakes {
    #[serde(default)]
    wakes: Vec<WakeAt>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct WakeAt {
    tag: String,
    /// Microseconds since the epoch.
    at: u64,
}

/// What the sidebar shows of a plugin's chat, kept in memory (see `Inner::chats`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Meta {
    unread: u32,
    muted: bool,
}

impl ChatFile {
    fn meta(&self) -> Meta {
        let unread = self
            .posts
            .iter()
            .filter(|p| p.n > self.read && p.author != PostAuthor::User)
            .count();
        Meta {
            unread: u32::try_from(unread).unwrap_or(u32::MAX),
            muted: self.muted,
        }
    }

    /// Adds a message, the oldest going past [`limits::MAX_CHAT_KEPT`]; its number.
    fn push(&mut self, ts: u64, author: PostAuthor, key: Option<String>, pieces: Vec<Piece>) -> u64 {
        let n = self
            .next
            .max(self.posts.last().map_or(0, |p| p.n.saturating_add(1)))
            .max(1);
        self.next = n.saturating_add(1);
        self.posts.push(Post {
            n,
            ts,
            edited: None,
            author,
            key,
            pieces,
        });
        let over = self.posts.len().saturating_sub(limits::MAX_CHAT_KEPT);
        self.posts.drain(..over);
        n
    }
}

fn now_us() -> u64 {
    mostik_yandex::clock::now_ms().saturating_mul(1000)
}

fn paths(app: &AppHandle, id: &str) -> Result<(PathBuf, PathBuf), String> {
    let d = real_plugin_dir(&dir(app)?, id)?;
    Ok((d.join(CHAT), d.join(WAKES)))
}

fn read<T: Default + serde::de::DeserializeOwned>(path: &std::path::Path, max: usize) -> T {
    read_kept(path, max).unwrap_or_default()
}

/// What `path` keeps: none when there is no file; an error when there is one that does not read, which is
/// then not written over.
fn read_kept<T: Default + serde::de::DeserializeOwned>(path: &std::path::Path, max: usize) -> Result<T, String> {
    if super::missing(path) {
        return Ok(T::default());
    }
    let bytes = read_bounded(path, max)?;
    serde_json::from_slice(&bytes).map_err(|e| format!("{} does not read: {e}", path.display()))
}

/// `chat` as written: within [`MAX_CHAT_WRITTEN`], its oldest messages going first.
fn chat_bytes(chat: &mut ChatFile) -> Result<Vec<u8>, String> {
    loop {
        let bytes = serde_json::to_vec(chat).map_err(|e| e.to_string())?;
        if bytes.len() <= MAX_CHAT_WRITTEN || chat.posts.is_empty() {
            return Ok(bytes);
        }
        let over = (bytes.len() - MAX_CHAT_WRITTEN)
            .div_ceil(bytes.len() / chat.posts.len())
            .max(1);
        chat.posts.drain(..over.min(chat.posts.len()));
    }
}

/// Whose a change is: the run of an approval, which has to be the plugin's still, or the user's, of any
/// approval.
#[derive(Clone, Copy)]
enum By {
    Run(u64),
    User,
}

/// A plugin's chat in a [`change`]: read when first needed, so that one that does not read stops no change of
/// the wake-ups alone.
struct Lazy<'p> {
    path: &'p Path,
    /// As read, and as changed.
    chat: Option<(ChatFile, ChatFile)>,
}

impl Lazy<'_> {
    fn get(&mut self) -> Result<&mut ChatFile, String> {
        if self.chat.is_none() {
            // A chat that does not read is not written over: the user's messages are in it.
            let chat: ChatFile = read_kept(self.path, MAX_CHAT_FILE)?;
            self.chat = Some((chat.clone(), chat));
        }
        self.chat
            .as_mut()
            .map(|(_, chat)| chat)
            .ok_or_else(|| "the chat does not read".into())
    }
}

/// Runs `f` on plugin `id`'s chat and wake-ups as they are on disk, and writes what it changed: in session
/// `generation` while the plugins' data are its account's, under the lock sign-out and removal take, the
/// plugin installed (of a run, under the approval it ran under). Every change of them goes through here, so
/// none is lost to another.
fn change<R>(
    app: &AppHandle,
    id: &str,
    generation: u64,
    by: By,
    f: impl FnOnce(&mut Lazy, &mut Wakes) -> Result<R, String>,
) -> Result<R, String> {
    let state = app.state::<AppState>();
    let base = dir(app)?;
    let (chat_path, wakes_path) = paths(app, id)?;
    let _files = lock(&state.plugins.files);
    let mut inner = lock(&state.plugins.inner);
    let there = match by {
        By::Run(install) => inner.current(id, install).is_some(),
        By::User => inner.entry(id).is_some(),
    };
    if !state.session.is_current(generation)
        || inner.account != Some(generation)
        || !there
        || !plugins_still_held(&base)
    {
        return Err("the plugin was turned off, removed or changed, or the session ended".into());
    }
    let mut chat = Lazy {
        path: &chat_path,
        chat: None,
    };
    let mut wakes: Wakes = read(&wakes_path, MAX_WAKES_FILE);
    let wakes_before = wakes.clone();
    let out = f(&mut chat, &mut wakes)?;
    if wakes != wakes_before {
        write_atomic(&wakes_path, &serde_json::to_vec(&wakes).map_err(|e| e.to_string())?)?;
    }
    if let Some((before, mut chat)) = chat.chat
        && chat != before
    {
        write_atomic(&chat_path, &chat_bytes(&mut chat)?)?;
        inner.chats.insert(id.to_owned(), chat.meta());
    }
    Ok(out)
}

/// Plugin `id`'s chat for the sidebar, from memory or read once.
pub(super) fn info(app: &AppHandle, id: &str, generation: Option<u64>) -> PluginChatInfo {
    let state = app.state::<AppState>();
    let cached = lock(&state.plugins.inner).chats.get(id).copied();
    let meta = match cached {
        Some(meta) => meta,
        None => {
            let Ok((path, _)) = paths(app, id) else {
                return PluginChatInfo::default();
            };
            // Read and kept under the files' lock, of the account whose data they are: a sign-out takes it
            // too, and a change written meanwhile is kept rather than this.
            let _files = lock(&state.plugins.files);
            if generation.is_none() || lock(&state.plugins.inner).account != generation {
                return PluginChatInfo::default();
            }
            let meta = read::<ChatFile>(&path, MAX_CHAT_FILE).meta();
            let mut inner = lock(&state.plugins.inner);
            if inner.account != generation {
                return PluginChatInfo::default();
            }
            *inner.chats.entry(id.to_owned()).or_insert(meta)
        }
    };
    PluginChatInfo {
        unread: meta.unread,
        muted: meta.muted,
    }
}

/// Removes plugin `id`'s wake-ups, and with `chat` its chat too: the plugin was turned off or updated, or its
/// data go. The caller holds the lock of the files. Whether they are gone.
pub(super) fn forget(app: &AppHandle, base: &std::path::Path, id: &str, chat: bool) -> bool {
    let Ok(d) = real_plugin_dir(base, id) else { return true };
    let mut gone = super::removed(&d.join(WAKES));
    if chat {
        gone &= super::removed(&d.join(CHAT));
        lock(&app.state::<AppState>().plugins.inner).chats.remove(id);
    }
    gone
}

/// `text` as kept: its marks `{link:<chat>:<ts>}` and `{link:<chat>:<ts>:<thread>}` of chats `seen` knows (by
/// the plugin's IDs for them) as links, the rest as it is written.
fn pieces_of(text: &str, seen: &BTreeMap<String, String>) -> Vec<Piece> {
    const MARK: &str = "{link:";
    let mut parts = vec![];
    let mut plain = String::new();
    let mut rest = text;
    let mut links = 0;
    while let Some(at) = rest.find(MARK) {
        plain.push_str(&rest[..at]);
        let tail = &rest[at + MARK.len()..];
        let parsed = tail.find('}').filter(|end| *end <= 100).and_then(|end| {
            let mut it = tail[..end].split(':');
            let chat = seen.get(it.next()?)?;
            let ts = it.next()?.parse::<u64>().ok()?;
            let thread = match it.next() {
                Some(t) => Some(t.parse::<u64>().ok()?),
                None => None,
            };
            it.next().is_none().then(|| (chat.clone(), ts, thread, end))
        });
        match parsed {
            Some((chat, ts, thread, end)) if links < MAX_LINKS => {
                links += 1;
                if !plain.is_empty() {
                    parts.push(Piece::Text {
                        text: std::mem::take(&mut plain),
                    });
                }
                parts.push(Piece::Link {
                    mark: format!("{MARK}{}}}", &tail[..end]),
                    chat,
                    ts,
                    thread,
                });
                rest = &tail[end + 1..];
            }
            _ => {
                plain.push_str(MARK);
                rest = tail;
            }
        }
    }
    plain.push_str(rest);
    if !plain.is_empty() {
        parts.push(Piece::Text { text: plain });
    }
    parts
}

/// The chats plugin `id` may read now, by its IDs for them: what its links may lead to. Not those it may only
/// write in.
fn seen_chats(app: &AppHandle, id: &str, install: u64, generation: u64) -> BTreeMap<String, String> {
    let state = app.state::<AppState>();
    let inner = lock(&state.plugins.inner);
    inner
        .held(id, generation, install)
        .filter(|g| !g.seen_as.is_empty() && !g.right.writes())
        .map(|g| (g.seen_as.clone(), g.chat.clone()))
        .collect()
}

/// The effects of a reply that change the plugin's chat or wake-ups, and the rest.
pub(super) fn split(effects: Vec<Effect>) -> (Vec<Effect>, Vec<Effect>) {
    effects.into_iter().partition(|e| {
        matches!(
            e,
            Effect::Post { .. } | Effect::Unpost { .. } | Effect::Wake { .. } | Effect::Unwake { .. }
        )
    })
}

/// Why `own` effects of a run of plugin `id` (see [`split`]) cannot all be carried out, if they cannot: too
/// many wake-ups would wait. Checked before anything of the run is written; [`commit`] checks it again.
pub(super) fn fits(app: &AppHandle, id: &str, generation: u64, own: &[Effect]) -> Result<(), String> {
    if !own.iter().any(|e| matches!(e, Effect::Wake { .. })) {
        return Ok(());
    }
    let state = app.state::<AppState>();
    let (_, path) = paths(app, id)?;
    let mut tags: BTreeSet<String> = {
        let _files = lock(&state.plugins.files);
        if lock(&state.plugins.inner).account != Some(generation) {
            return Err("the session ended".into());
        }
        read::<Wakes>(&path, MAX_WAKES_FILE)
            .wakes
            .into_iter()
            .map(|w| w.tag)
            .collect()
    };
    for e in own {
        match e {
            Effect::Wake { tag, .. } => tags.insert(tag.clone()),
            Effect::Unwake { tag } => tags.remove(tag),
            _ => false,
        };
    }
    match tags.len() > limits::MAX_WAKES {
        true => Err(format!("more than {} wake-ups waiting", limits::MAX_WAKES)),
        false => Ok(()),
    }
}

/// Carries out `own` effects of a run of plugin `id` under approval `install` (see [`split`]): all of them
/// or, when one cannot be (too many wake-ups), none. The texts of the messages it added.
pub(super) fn commit(
    app: &AppHandle,
    id: &str,
    install: u64,
    generation: u64,
    own: Vec<Effect>,
) -> Result<Vec<String>, String> {
    if own.is_empty() {
        return Ok(vec![]);
    }
    let seen = seen_chats(app, id, install, generation);
    let now = now_us();
    let added = change(app, id, generation, By::Run(install), |chat, wakes| {
        let mut added = vec![];
        for effect in own {
            match effect {
                Effect::Post { key, text } => {
                    let chat = chat.get()?;
                    let pieces = pieces_of(&text, &seen);
                    let earlier = key.as_ref().and_then(|k| {
                        chat.posts
                            .iter_mut()
                            .find(|p| p.author == PostAuthor::Plugin && p.key.as_ref() == Some(k))
                    });
                    match earlier {
                        Some(p) => {
                            p.pieces = pieces;
                            p.edited = Some(now);
                        }
                        None => {
                            added.push(shown_text(&pieces));
                            chat.push(now, PostAuthor::Plugin, key, pieces);
                        }
                    }
                }
                Effect::Unpost { key } => chat
                    .get()?
                    .posts
                    .retain(|p| !(p.author == PostAuthor::Plugin && p.key.as_deref() == Some(key.as_str()))),
                Effect::Wake { tag, at } => {
                    wakes.wakes.retain(|w| w.tag != tag);
                    let at = at.max(now.saturating_add(limits::MIN_WAKE_US));
                    wakes.wakes.push(WakeAt { tag, at });
                }
                Effect::Unwake { tag } => wakes.wakes.retain(|w| w.tag != tag),
                Effect::Draft { .. } | Effect::Notice { .. } | Effect::OpenLink { .. } => {}
            }
        }
        if wakes.wakes.len() > limits::MAX_WAKES {
            return Err(format!("more than {} wake-ups waiting", limits::MAX_WAKES));
        }
        Ok(added)
    })?;
    let _ = app.emit(
        PLUGINS_EVENT,
        PluginEvent::Chat {
            plugin_id: id.to_owned(),
        },
    );
    // Its count in the sidebar, also of a chat that is not open.
    changed(app);
    Ok(added)
}

/// A message's text for a notification: its links as a word.
fn shown_text(pieces: &[Piece]) -> String {
    pieces
        .iter()
        .map(|p| match p {
            Piece::Text { text } => text.as_str(),
            Piece::Link { .. } => "…",
        })
        .collect()
}

/// What [`mostik_plugin_api::HostCall::OwnChat`] answers: a page of plugin `id`'s chat, newest first,
/// before message `before`, up to message `upto` (the one its run answers, of a message's run).
pub(super) fn history(
    app: &AppHandle,
    id: &str,
    install: u64,
    generation: u64,
    upto: Option<u64>,
    before: Option<u64>,
    limit: u16,
) -> HostReply {
    let state = app.state::<AppState>();
    let Ok((path, _)) = paths(app, id) else {
        return HostReply::Denied {
            reason: "no chat".into(),
        };
    };
    let chat: ChatFile = {
        let _files = lock(&state.plugins.files);
        let inner = lock(&state.plugins.inner);
        if !state.session.is_current(generation)
            || inner.account != Some(generation)
            || inner.current(id, install).is_none()
        {
            return HostReply::Denied {
                reason: "the plugin was turned off, removed or changed".into(),
            };
        }
        drop(inner);
        read(&path, MAX_CHAT_FILE)
    };
    let limit = usize::from(limit.clamp(1, limits::MAX_OWN_HISTORY));
    let mut fits = chat
        .posts
        .iter()
        .rev()
        .filter(|p| upto.is_none_or(|u| p.n <= u) && before.is_none_or(|b| p.n < b))
        .peekable();
    let (mut posts, mut bytes) = (vec![], 0);
    while let Some(p) = fits.peek() {
        bytes += p
            .pieces
            .iter()
            .map(|p| match p {
                Piece::Text { text } => text.len(),
                Piece::Link { mark, .. } => mark.len(),
            })
            .sum::<usize>();
        if posts.len() == limit || (bytes > PAGE_BYTES && !posts.is_empty()) {
            break;
        }
        posts.push(PostView {
            n: p.n,
            ts: p.ts,
            edited: p.edited,
            author: p.author,
            key: p.key.clone(),
            text: p.text(),
        });
        fits.next();
    }
    let more = fits.peek().and(posts.last()).map(|p: &PostView| p.n);
    HostReply::Posts { posts, more }
}

/// The session the account of the plugins' data is noted for, when it is the current one.
fn ours(app: &AppHandle) -> Option<u64> {
    let state = app.state::<AppState>();
    let generation = state.session.current();
    (lock(&state.plugins.inner).account == Some(generation)).then_some(generation)
}

fn shown(chat: &ChatFile) -> PluginChat {
    PluginChat {
        posts: chat
            .posts
            .iter()
            .map(|p| PluginPost {
                n: p.n,
                ts: p.ts,
                edited: p.edited,
                author: p.author,
                parts: p.parts(),
            })
            .collect(),
        read: chat.read,
    }
}

/// The plugin of `id` that has its own chat, by its approval.
fn with_chat(app: &AppHandle, id: &str) -> Result<(u64, bool), String> {
    let state = app.state::<AppState>();
    let inner = lock(&state.plugins.inner);
    let e = inner.entry(id).ok_or("no such plugin")?;
    if !e.record.permissions.contains(&Permission::Chat) {
        return Err("the plugin has no chat".into());
    }
    Ok((e.record.install, e.record.enabled))
}

/// A plugin's own chat, of the account whose the plugins' data are.
#[tauri::command]
pub async fn plugin_chat(app: AppHandle, args: Args<cmd::PluginChat>) -> Result<Out<cmd::PluginChat>, String> {
    let PluginIdArgs { id } = args;
    with_chat(&app, &id)?;
    let state = app.state::<AppState>();
    let generation = state.session.current();
    if !account_known(&app, generation).await {
        return Ok(PluginChat::default());
    }
    let (path, _) = paths(&app, &id)?;
    let _files = lock(&state.plugins.files);
    if lock(&state.plugins.inner).account != Some(generation) {
        return Ok(PluginChat::default());
    }
    Ok(shown(&read(&path, MAX_CHAT_FILE)))
}

/// The user saw a plugin's chat up to message `n`.
#[tauri::command]
pub async fn plugin_chat_read(
    app: AppHandle,
    args: Args<cmd::PluginChatRead>,
) -> Result<Out<cmd::PluginChatRead>, String> {
    let PluginChatReadArgs { id, n } = args;
    with_chat(&app, &id)?;
    if let Some(generation) = ours(&app) {
        change(&app, &id, generation, By::User, |chat, _| {
            let chat = chat.get()?;
            let last = chat.posts.last().map_or(0, |p| p.n);
            chat.read = chat.read.max(n.min(last));
            Ok(())
        })?;
    }
    Ok(changed(&app))
}

/// Whether the new messages of a plugin's chat notify.
#[tauri::command]
pub async fn plugin_chat_mute(
    app: AppHandle,
    args: Args<cmd::PluginChatMute>,
) -> Result<Out<cmd::PluginChatMute>, String> {
    let PluginChatMuteArgs { id, muted } = args;
    with_chat(&app, &id)?;
    let generation = ours(&app).ok_or("plugins do not run until Mostik knows your account")?;
    change(&app, &id, generation, By::User, |chat, _| {
        chat.get()?.muted = muted;
        Ok(())
    })?;
    Ok(changed(&app))
}

/// The user writes `text` in a plugin's chat: it is put there, and the plugin runs with it
/// ([`PluginCall::Message`]). What became of a run that failed is a line of Mostik's there. The chat after.
#[tauri::command]
pub async fn plugin_chat_send(
    app: AppHandle,
    args: Args<cmd::PluginChatSend>,
) -> Result<Out<cmd::PluginChatSend>, String> {
    let PluginChatSendArgs { id, text } = args;
    refuse_in_safe_mode(&app)?;
    let (install, enabled) = with_chat(&app, &id)?;
    if !enabled {
        return Err(t(
            &app,
            "Плагин выключен: включите его в настройках".into(),
            "The plugin is off: turn it on in Preferences".into(),
        ));
    }
    let text = mostik_plugin_api::cleaned(text.trim_end(), true, limits::MAX_POST);
    if text.trim().is_empty() {
        return Err("an empty message".into());
    }
    let state = app.state::<AppState>();
    let generation = state.session.current();
    if !account_known(&app, generation).await {
        return Err(t(
            &app,
            "Плагины не работают, пока Мостик не узнал ваш аккаунт: переподключитесь или войдите снова".into(),
            "Plugins cannot run until Mostik knows your account: reconnect or sign in again".into(),
        ));
    }
    let pieces = vec![Piece::Text { text: text.clone() }];
    let n = change(&app, &id, generation, By::Run(install), |chat, _| {
        let chat = chat.get()?;
        let n = chat.push(now_us(), PostAuthor::User, None, pieces);
        // What the user wrote they saw, and what came before it.
        chat.read = n;
        Ok(n)
    })?;
    let _ = app.emit(PLUGINS_EVENT, PluginEvent::Chat { plugin_id: id.clone() });
    let call = PluginCall::Message {
        n,
        text,
        now: Default::default(),
        lang: lang(&app),
    };
    if let Err(e) = run(&app, &id, install, call, "message", Place::Own(n), generation).await {
        let line = mostik_plugin_api::cleaned(&e, false, limits::MAX_NOTICE);
        let pieces = vec![Piece::Text { text: line }];
        let _ = change(&app, &id, generation, By::User, |chat, _| {
            chat.get()?.push(now_us(), PostAuthor::Mostik, None, pieces);
            Ok(())
        });
        let _ = app.emit(PLUGINS_EVENT, PluginEvent::Chat { plugin_id: id.clone() });
    }
    changed(&app);
    let (path, _) = paths(&app, &id)?;
    let _files = lock(&state.plugins.files);
    Ok(shown(&read(&path, MAX_CHAT_FILE)))
}

/// Notifies of what a wake run of plugin `id` under approval `install` in session `generation` wrote: its first
/// new message, once a run, unless its chat is muted or Mostik shows no notifications now. Only while that
/// session and approval last, looked at again as it is shown: never to an account signed in since.
async fn notify(app: &AppHandle, (id, install, generation): (&str, u64, u64), name: &str, added: &[String]) {
    let Some(first) = added.first() else { return };
    let state = app.state::<AppState>();
    let ours = || {
        let inner = lock(&state.plugins.inner);
        state.session.is_current(generation)
            && inner.account == Some(generation)
            && inner.current(id, install).is_some()
            && !inner.chats.get(id).is_some_and(|m| m.muted)
    };
    if !ours() {
        return;
    }
    let Ok(live) = live(&state).await else { return };
    // The connection may be of another account by now.
    if !ours() {
        return;
    }
    let more = added.len() - 1;
    let body = match more {
        0 => first.clone(),
        _ => t(
            app,
            format!("{first}\nИ ещё сообщений: {more}"),
            format!("{first}\nAnd {more} more"),
        ),
    };
    // Checked once more as it shows, and the session does not end meanwhile ([`super::end_session`]).
    let still = || {
        let held = lock(&state.plugins.notifying);
        ours().then_some(held)
    };
    super::super::notify::notify_plugin(app, &live.shared, (id, name, &body), still);
}

/// Takes wake-up `tag` due at `due` off plugin `id`'s list, as its run begins under its turn: one cancelled or
/// moved since it was found is not run. Taken before the run, so that one that fails does not come again and
/// again. The start is not on the list.
pub(super) fn take(
    app: &AppHandle,
    id: &str,
    install: u64,
    generation: u64,
    tag: &str,
    due: u64,
) -> Result<(), String> {
    if tag == START {
        return Ok(());
    }
    change(app, id, generation, By::Run(install), |_, wakes| {
        let before = wakes.wakes.len();
        wakes.wakes.retain(|w| !(w.tag == tag && w.at == due));
        match wakes.wakes.len() < before {
            true => Ok(()),
            false => Err("the wake-up was cancelled or moved".into()),
        }
    })
}

/// What the scheduler keeps between its looks: the session it gave starts in, and the starts of each plugin
/// in the last hour.
#[derive(Default)]
struct Schedule {
    session: Option<u64>,
    started: BTreeMap<String, VecDeque<Instant>>,
}

/// Looks for the wake-ups due, every [`TICK`], as long as Mostik runs.
pub fn start_scheduler(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let mut schedule = Schedule::default();
        loop {
            tokio::time::sleep(TICK).await;
            tick(&app, &mut schedule).await;
        }
    });
}

/// One look: of each plugin on that may wake, its start or its earliest wake-up due, one run each.
async fn tick(app: &AppHandle, schedule: &mut Schedule) {
    let state = app.state::<AppState>();
    if state.plugins.safe_mode || refuse_in_safe_mode(app).is_err() {
        return;
    }
    let Some(generation) = ours(app) else { return };
    let waking: Vec<(String, u64, String)> = {
        let mut inner = lock(&state.plugins.inner);
        let waking: Vec<(String, u64, String)> = inner
            .plugins
            .iter()
            .filter(|e| e.record.enabled && e.plugin.is_some() && e.record.permissions.contains(&Permission::Wake))
            .map(|e| {
                (
                    e.record.id.clone(),
                    e.record.install,
                    e.record.name_in(lang(app)).to_owned(),
                )
            })
            .collect();
        // A session that begins starts them all.
        if schedule.session != Some(generation) {
            schedule.session = Some(generation);
            inner.starts.extend(waking.iter().map(|(id, ..)| id.clone()));
        }
        let on: BTreeSet<&String> = waking.iter().map(|(id, ..)| id).collect();
        inner.starts.retain(|id| on.contains(id));
        waking
    };
    let now = now_us();
    for (id, install, name) in waking {
        // One running already (a message the user wrote, say) comes first: this plugin waits for the next look.
        let turn = lock(&state.plugins.runs).get(&id).cloned();
        if turn.is_some_and(|t| t.try_lock().is_err()) {
            continue;
        }
        let start = lock(&state.plugins.inner).starts.contains(&id);
        let due = if start {
            let started = schedule.started.entry(id.clone()).or_default();
            while started.front().is_some_and(|t| t.elapsed() > Duration::from_secs(3600)) {
                started.pop_front();
            }
            if started.len() >= STARTS_PER_HOUR {
                continue;
            }
            started.push_back(Instant::now());
            lock(&state.plugins.inner).starts.remove(&id);
            Some((START.to_owned(), now))
        } else {
            // Taken off the list by the run itself, under its turn (see `take`).
            let (_, path) = match paths(app, &id) {
                Ok(p) => p,
                Err(_) => continue,
            };
            let wakes: Wakes = {
                let _files = lock(&state.plugins.files);
                read(&path, MAX_WAKES_FILE)
            };
            wakes
                .wakes
                .into_iter()
                .filter(|w| w.at <= now)
                .min_by(|a, b| (a.at, &a.tag).cmp(&(b.at, &b.tag)))
                .map(|w| (w.tag, w.at))
        };
        let Some((tag, due)) = due else { continue };
        let call = PluginCall::Wake {
            tag,
            due,
            now: Default::default(),
            lang: lang(app),
        };
        match run(app, &id, install, call, "wake", Place::Wake, generation).await {
            Ok(added) => notify(app, (&id, install, generation), &name, &added).await,
            Err(e) => eprintln!("plugin {id}: wake: {e}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seen() -> BTreeMap<String, String> {
        BTreeMap::from([("c1".to_owned(), "org/dev".to_owned())])
    }

    fn text(s: &str) -> Vec<Piece> {
        vec![Piece::Text { text: s.into() }]
    }

    #[test]
    fn marks_of_chats_it_reads_are_links() {
        let written = "Жду: «Залил?» {link:c1:17} и {link:c1:5:3}. {link:c9:1} {link:c1:x} {link:";
        let pieces = pieces_of(written, &seen());
        let post = Post {
            n: 1,
            ts: 1,
            edited: None,
            author: PostAuthor::Plugin,
            key: None,
            pieces,
        };
        // What the plugin reads back is what it wrote.
        assert_eq!(post.text(), written);
        assert_eq!(
            post.parts(),
            vec![
                PostPart::Text {
                    text: "Жду: «Залил?» ".into()
                },
                PostPart::Link {
                    chat_id: ChatId("org/dev".into()),
                    ts: 17,
                    thread: None
                },
                PostPart::Text { text: " и ".into() },
                PostPart::Link {
                    chat_id: ChatId("org/dev".into()),
                    ts: 5,
                    thread: Some(3)
                },
                PostPart::Text {
                    text: ". {link:c9:1} {link:c1:x} {link:".into()
                },
            ]
        );
        let many = "{link:c1:1}".repeat(MAX_LINKS + 2);
        let links = pieces_of(&many, &seen())
            .iter()
            .filter(|p| matches!(p, Piece::Link { .. }))
            .count();
        assert_eq!(links, MAX_LINKS);
    }

    #[test]
    fn numbers_are_never_given_twice() {
        let mut chat = ChatFile::default();
        let first = chat.push(1, PostAuthor::User, None, text("a"));
        chat.posts.clear();
        let second = chat.push(2, PostAuthor::Plugin, None, text("b"));
        assert!(first >= 1 && second > first);
        for i in 0..limits::MAX_CHAT_KEPT + 3 {
            chat.push(3, PostAuthor::Plugin, None, text(&i.to_string()));
        }
        assert_eq!(chat.posts.len(), limits::MAX_CHAT_KEPT);
        assert_eq!(
            chat.posts.last().unwrap().text(),
            (limits::MAX_CHAT_KEPT + 2).to_string()
        );
        chat.read = chat.posts[chat.posts.len() - 2].n;
        assert_eq!(chat.meta().unread, 1);
    }

    #[test]
    fn a_chat_is_written_within_what_is_read() {
        let mut chat = ChatFile::default();
        // The longest messages, of letters of four bytes.
        let long = "😀".repeat(limits::MAX_POST);
        for _ in 0..limits::MAX_CHAT_KEPT {
            chat.push(1, PostAuthor::Plugin, None, text(&long));
        }
        let last = chat.posts.last().unwrap().n;
        let bytes = chat_bytes(&mut chat).unwrap();
        assert!(bytes.len() <= MAX_CHAT_WRITTEN && !chat.posts.is_empty());
        assert_eq!(chat.posts.last().unwrap().n, last, "the newest stay");
        let back: ChatFile = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(back, chat);
    }

    #[test]
    fn a_chat_that_does_not_read_is_not_taken_for_none() {
        let dir = std::env::temp_dir().join(format!("mostik-chat-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(CHAT);
        assert_eq!(read_kept::<ChatFile>(&path, MAX_CHAT_FILE), Ok(ChatFile::default()));
        std::fs::write(&path, b"{\"posts\": [").unwrap();
        assert!(read_kept::<ChatFile>(&path, MAX_CHAT_FILE).is_err());
        // A change that does not touch the chat does not read it: its wake-ups alone change.
        let mut lazy = Lazy {
            path: &path,
            chat: None,
        };
        assert!(lazy.get().is_err());
        assert!(lazy.chat.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
