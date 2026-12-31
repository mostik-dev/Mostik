//! A plugin's own chat in Mostik ([`Permission::Chat`]), and the times it asked to run at
//! ([`Permission::Wake`]).
//!
//! The chat is kept beside the plugin's storage ([`CHAT`]) and is of its data: it goes with them at
//! sign-out, at removal, and with an update or a turning on that does not keep them. Nothing of it goes to
//! Telemost. Each button of the plugin's messages the user presses there is a run of the plugin
//! ([`PluginCall::Press`]), and so is each message the user writes there, when the plugin has a field for
//! them ([`PluginCall::Message`]); the plugin's own come as effects of any of its runs ([`Effect::Post`]). A
//! link in one is to a message of a chat the plugin may read when it is written, and stays one. A plugin
//! turned on, updated, or in a session that begins puts its welcome there first ([`PluginCall::Hello`]): a
//! run that may only write there and keep its data, and notifies of nothing.
//!
//! Wake-ups ([`WAKES`]) are one-shot: the plugin asks for the next one each time. They wait while Mostik
//! is closed and come once at the next start, the earliest first, one run of a plugin at a time; they end
//! when the plugin is turned off or updated. A plugin turned on, updated, or in a session that begins gets a
//! start ([`START`]) first, at most [`STARTS_PER_HOUR`] an hour, and its wake-ups at most
//! [`limits::MAX_WAKE_RUNS`] an hour. A wake run is nobody's: it may write in
//! its chat and ask for wake-ups, not offer drafts, open links or show notices. What it writes notifies,
//! once a run, as a message does.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use mostik_core::ChatId;
use mostik_ipc::cmd::{
    self, Args, Out, PluginChatAgentArgs, PluginChatKeepArgs, PluginChatMuteArgs, PluginChatPressArgs,
    PluginChatReadArgs, PluginChatSendArgs, PluginIdArgs,
};
use mostik_ipc::plugins::{AnswerState, PluginChat, PluginChatInfo, PluginEvent, PluginPost, PostPart};
use mostik_plugin_api::{Effect, HostReply, Permission, PluginCall, PostAuthor, PostView, START, limits};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager};

use super::{
    AppState, PLUGINS_EVENT, Place, PluginStorage, STORAGE, account_known, changed, dir, lang, live, lock,
    plugins_still_held, read_bounded, real_plugin_dir, refuse_in_safe_mode, run, t, write_atomic, write_together,
};

#[path = "conversations.rs"]
pub mod conversations;

/// The files of a plugin's chat and of its wake-ups, in its directory.
pub(super) const CHAT: &str = "chat.json";
pub(super) const WAKES: &str = "wakes.json";
/// The largest a chat is written (its oldest messages go first) and read: a chat written is always read.
const MAX_CHAT_WRITTEN: usize = 8 * 1024 * 1024;
pub(super) const MAX_CHAT_FILE: usize = 2 * MAX_CHAT_WRITTEN;
const MAX_WAKES_FILE: usize = 64 * 1024;
/// How often the wake-ups due are looked for.
const TICK: Duration = Duration::from_secs(30);
/// How many starts a plugin gets in an hour: turning it on and off does not run it more often.
const STARTS_PER_HOUR: usize = 12;
/// The most bytes of texts one page of its history gives a plugin: a call has a size too.
const PAGE_BYTES: usize = 128 * 1024;
/// How many links and buttons of a message are shown as such.
const MAX_LINKS: usize = limits::MAX_POST_LINKS;
const MAX_ACTIONS: usize = limits::MAX_POST_ACTIONS;
/// The longest the inside of a mark of a link and of a button is, in bytes: one longer is text.
const MAX_LINK_MARK: usize = 100;
const MAX_ACTION_MARK: usize = limits::MAX_KEY + 1 + 4 * limits::MAX_ACTION_LABEL;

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
    /// Its conversations with AI agents, as their tabs go (see [`conversations`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    conversations: Vec<Conv>,
    /// How many days a conversation stays after it was last written in, as the user chose.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    keep: Option<u8>,
    /// The profile and the model of the agent a new conversation has, as the user chose.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    profile: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    model: Option<String>,
}

/// A conversation with an AI agent: what goes on with it, its agent's session included. Its messages are those
/// of the chat that name it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Conv {
    key: String,
    title: String,
    agent: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    model: Option<String>,
    /// The agent's profile: its session is of it, so it stays the conversation's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    profile: Option<String>,
    /// The agent's session it goes on with; none before its first answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    session: Option<String>,
    /// Where its first turn goes on from: an answer of another conversation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    fork: Option<mostik_plugin_api::runner::Fork>,
    /// That conversation's key and the answer's number, as long as they are there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    origin: Option<(String, u64)>,
    /// It is the thread of that answer: shown by it, not as a tab, and closed with that conversation.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    thread: bool,
    /// The last of its messages the user saw.
    #[serde(default)]
    read: u64,
    /// When it was last written in: the conversation left longest ago is closed first.
    #[serde(default)]
    last: u64,
    /// The agent did not get a question of it (refused, lost, stopped before it went): what the plugin sends
    /// since then misses it, the next one goes whole.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    missed: bool,
    /// A turn of it began and did not end yet: kept here, as its answer may be trimmed of the chat.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    asking: bool,
    /// Its answer, by its number: kept so too, and none of it in a conversation made again under this key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    answer: Option<u64>,
}

/// What became of an agent's answer, and where it is in the agent's session.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Answer {
    state: AnswerState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Post {
    n: u64,
    /// Microseconds since the epoch, as messages are timed.
    ts: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    edited: Option<u64>,
    /// How many times it was changed: a button is pressed in the message as the user saw it.
    #[serde(default, skip_serializing_if = "is_zero")]
    rev: u64,
    author: PostAuthor,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    key: Option<String>,
    /// Its text, its links resolved when it was written.
    pieces: Vec<Piece>,
    /// The conversation it is of.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    conversation: Option<String>,
    /// Of an agent's answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    answer: Option<Answer>,
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

/// A piece of a message as kept: text, or a link or a button with the mark the plugin wrote for it.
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
    Action {
        mark: String,
        action: String,
        label: String,
    },
}

impl Piece {
    /// As written.
    fn written(&self) -> &str {
        match self {
            Piece::Text { text } => text,
            Piece::Link { mark, .. } | Piece::Action { mark, .. } => mark,
        }
    }
}

impl Post {
    /// As written: what the plugin reads back.
    fn text(&self) -> String {
        self.pieces.iter().map(Piece::written).collect()
    }

    /// It is the plugin's and has a button of `action`.
    fn has_action(&self, action: &str) -> bool {
        self.author == PostAuthor::Plugin
            && self
                .pieces
                .iter()
                .any(|p| matches!(p, Piece::Action { action: a, .. } if a == action))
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
                Piece::Action { action, label, .. } => PostPart::Action {
                    action: action.clone(),
                    label: label.clone(),
                },
            })
            .collect()
    }
}

/// The wake-ups a plugin waits for.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct Wakes {
    /// The approval they were asked under. None in a file of before it was noted: the plugin's of now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    install: Option<u64>,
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
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Meta {
    unread: u32,
    muted: bool,
    keep: u8,
    profile: Option<String>,
    model: Option<String>,
}

impl ChatFile {
    fn meta(&self) -> Meta {
        // Not of a conversation that stayed its time: it is not shown (an answer coming in one keeps it).
        let now = now_us();
        let stale: Vec<&str> = self
            .conversations
            .iter()
            .filter(|c| !self.stays(c, now, |_| false))
            .map(|c| c.key.as_str())
            .collect();
        let unread = self
            .posts
            .iter()
            .filter(|p| self.unseen(p) && p.conversation.as_deref().is_none_or(|k| !stale.contains(&k)))
            .count();
        Meta {
            unread: u32::try_from(unread).unwrap_or(u32::MAX),
            muted: self.muted,
            keep: self.keep_days(),
            profile: self.profile.clone(),
            model: self.model.clone(),
        }
    }

    /// Whether the user has not seen message `p`: one of the plugin, an agent or Mostik after the last they saw
    /// of its conversation, or of the chat.
    fn unseen(&self, p: &Post) -> bool {
        let read = match &p.conversation {
            Some(key) => self
                .conversations
                .iter()
                .find(|c| &c.key == key)
                .map_or(u64::MAX, |c| c.read),
            None => self.read,
        };
        p.n > read && p.author != PostAuthor::User
    }

    /// Puts the plugin's message of `pieces`: in the place of its message of `key` when there is one, else
    /// at the end. Whether it was added.
    fn put(&mut self, now: u64, key: Option<String>, pieces: Vec<Piece>) -> bool {
        let earlier = key.as_ref().and_then(|k| {
            self.posts
                .iter_mut()
                .find(|p| p.author == PostAuthor::Plugin && p.conversation.is_none() && p.key.as_ref() == Some(k))
        });
        match earlier {
            // The same again changes nothing: its buttons stay those the user sees.
            Some(p) if p.pieces == pieces => {}
            Some(p) => {
                p.pieces = pieces;
                p.edited = Some(now);
                p.rev = p.rev.saturating_add(1);
            }
            None => {
                self.push(now, PostAuthor::Plugin, key, pieces);
                return true;
            }
        }
        false
    }

    /// The texts of the plugin's messages that were not there `before`, as they are now: one put and taken back
    /// or changed since is not told as it was.
    fn added_since(&self, before: &ChatFile) -> Vec<String> {
        let first = before.next_n();
        self.posts
            .iter()
            .filter(|p| p.n >= first && p.author == PostAuthor::Plugin)
            .map(|p| shown_text(&p.pieces))
            .collect()
    }

    /// Adds a message, the oldest going past [`limits::MAX_CHAT_KEPT`]; its number.
    fn push(&mut self, ts: u64, author: PostAuthor, key: Option<String>, pieces: Vec<Piece>) -> u64 {
        self.push_in(None, ts, author, key, pieces)
    }

    /// The number the next message gets.
    fn next_n(&self) -> u64 {
        self.next
            .max(self.posts.last().map_or(0, |p| p.n.saturating_add(1)))
            .max(1)
    }

    /// Adds a message to `conversation` (to none for none), the oldest of it going past
    /// [`limits::MAX_CHAT_KEPT`]; its number.
    fn push_in(
        &mut self,
        conversation: Option<&str>,
        ts: u64,
        author: PostAuthor,
        key: Option<String>,
        pieces: Vec<Piece>,
    ) -> u64 {
        let n = self.next_n();
        self.next = n.saturating_add(1);
        self.posts.push(Post {
            n,
            ts,
            edited: None,
            rev: 0,
            author,
            key,
            pieces,
            conversation: conversation.map(str::to_owned),
            answer: None,
        });
        let of = |p: &Post| p.conversation.as_deref() == conversation;
        let mut over = self
            .posts
            .iter()
            .filter(|p| of(p))
            .count()
            .saturating_sub(limits::MAX_CHAT_KEPT);
        self.posts.retain(|p| {
            let gone = over > 0 && of(p);
            over -= usize::from(gone);
            !gone
        });
        self.close_orphans();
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

/// The chat at `path` for the page: one that does not read is not shown as an empty one.
fn read_shown(app: &AppHandle, path: &Path) -> Result<ChatFile, String> {
    read_kept(path, MAX_CHAT_FILE).map_err(|_| {
        t(
            app,
            "файл чата не читается".into(),
            "the chat's file cannot be read".into(),
        )
    })
}

/// The wake-ups at `path` of the plugin under approval `install`: those of another, left by an update that was
/// cut short, are none of it.
fn wakes_of(path: &Path, install: u64) -> Wakes {
    let kept: Wakes = read(path, MAX_WAKES_FILE);
    let its = kept.install.is_none_or(|i| i == install);
    Wakes {
        install: Some(install),
        wakes: if its { kept.wakes } else { vec![] },
    }
}

/// Notes in the file of wake-ups in plugin directory `dir`, when it tells no approval (it is of before that was
/// noted), that they are of `install`. One that does not read goes: it may be such a one, and read later. An
/// error when neither can be done: another approval would get them.
pub(super) fn bind_wakes(dir: &Path, install: u64) -> Result<(), String> {
    let path = dir.join(WAKES);
    let mut kept: Wakes = match read_kept(&path, MAX_WAKES_FILE) {
        Ok(kept) => kept,
        Err(_) if super::removed(&path) => return Ok(()),
        Err(e) => return Err(e),
    };
    if kept.install.is_some() || kept.wakes.is_empty() {
        return Ok(());
    }
    kept.install = Some(install);
    write_atomic(&path, &serde_json::to_vec(&kept).map_err(|e| e.to_string())?)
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
        chat.close_orphans();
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
    change_with(app, id, generation, by, None, f)
}

/// [`change`] that writes the plugin's storage too, as it is in `storage`: nothing of the three is in place
/// before all are on the disk, and the storage comes last. What a plugin keeps says how far it came: should
/// Mostik stop in between, it does the last of it again rather than take it for done.
fn change_with<R>(
    app: &AppHandle,
    id: &str,
    generation: u64,
    by: By,
    storage: Option<&PluginStorage>,
    f: impl FnOnce(&mut Lazy, &mut Wakes) -> Result<R, String>,
) -> Result<R, String> {
    let state = app.state::<AppState>();
    let base = dir(app)?;
    let (chat_path, wakes_path) = paths(app, id)?;
    let storage_path = chat_path.with_file_name(STORAGE);
    let held = lock(&state.plugins.files);
    let mut inner = lock(&state.plugins.inner);
    let there = match by {
        By::Run(install) => inner.current(id, install),
        By::User => inner.entry(id),
    };
    let there = there.map(|e| e.record.install).filter(|_| {
        state.session.is_current(generation) && inner.account == Some(generation) && plugins_still_held(&base)
    });
    let Some(install) = there else {
        return Err("the plugin was turned off, removed or changed, or the session ended".into());
    };
    let mut chat = Lazy {
        path: &chat_path,
        chat: None,
    };
    let mut wakes = wakes_of(&wakes_path, install);
    let wakes_before = wakes.clone();
    let out = f(&mut chat, &mut wakes)?;
    let mut changed_chat = chat.chat.filter(|(before, chat)| chat != before);
    let mut files = vec![];
    if let Some((_, chat)) = &mut changed_chat {
        files.push((chat_path.clone(), chat_bytes(chat)?));
    }
    if wakes != wakes_before {
        files.push((wakes_path, serde_json::to_vec(&wakes).map_err(|e| e.to_string())?));
    }
    if let Some(storage) = storage {
        files.push((storage_path, storage.to_bytes()));
    }
    if let Err(e) = write_together(&files) {
        // Put back as it was, if it could be: what is known of the chat is read of it anew.
        inner.chats.remove(id);
        return Err(e);
    }
    let (mut gone, mut upto) = (vec![], 0);
    if let Some((before, chat)) = changed_chat {
        inner.chats.insert(id.to_owned(), chat.meta());
        upto = chat.next_n();
        // Conversations that went with this write (closed, made room for, a thread with its answer trimmed off):
        // what comes in them stops, also a turn being put meanwhile; not one begun after, in one made again.
        gone = before
            .conversations
            .iter()
            .filter(|c| !chat.conversations.iter().any(|k| k.key == c.key))
            .map(|c| c.key.clone())
            .collect();
    }
    // Outside the locks: the turns' lock comes before the files' everywhere.
    drop(inner);
    drop(held);
    for key in gone {
        super::talk::halt(app, id, &key, super::talk::Halt::Gone(upto));
    }
    Ok(out)
}

/// Plugin `id`'s chat for the sidebar, from memory or read once.
pub(super) fn info(app: &AppHandle, id: &str, generation: Option<u64>) -> PluginChatInfo {
    let state = app.state::<AppState>();
    let cached = lock(&state.plugins.inner).chats.get(id).cloned();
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
            inner.chats.entry(id.to_owned()).or_insert(meta).clone()
        }
    };
    PluginChatInfo {
        unread: meta.unread,
        muted: meta.muted,
        input: with_chat(app, id).is_ok_and(|c| c.input),
        keep: meta.keep,
        profile: meta.profile,
        model: meta.model,
    }
}

/// Removes plugin `id`'s wake-ups: the plugin was turned off. The caller holds the lock of the files.
pub(super) fn forget_wakes(base: &std::path::Path, id: &str) {
    if let Ok(d) = real_plugin_dir(base, id) {
        super::removed(&d.join(WAKES));
    }
}

/// `text` as kept: its marks `{link:<chat>:<ts>}` and `{link:<chat>:<ts>:<thread>}` of chats `seen` knows (by
/// the plugin's IDs for them) as links, its marks `{do:<action>|<label>}` that fit as buttons, the rest as it
/// is written.
fn pieces_of(text: &str, seen: &BTreeMap<String, String>) -> Vec<Piece> {
    const LINK: &str = "{link:";
    const DO: &str = "{do:";
    let mut parts = vec![];
    let mut plain = String::new();
    let mut rest = text;
    let (mut links, mut actions) = (0, 0);
    while let Some((at, mark)) = [LINK, DO]
        .into_iter()
        .filter_map(|m| rest.find(m).map(|at| (at, m)))
        .min()
    {
        plain.push_str(&rest[..at]);
        let tail = &rest[at + mark.len()..];
        let longest = if mark == LINK { MAX_LINK_MARK } else { MAX_ACTION_MARK };
        let parsed = tail.find('}').filter(|end| *end <= longest).and_then(|end| {
            let inside = &tail[..end];
            let mark = format!("{mark}{inside}}}");
            let piece = match mark.starts_with(LINK) {
                true if links < MAX_LINKS => {
                    link(inside, seen).map(|(chat, ts, thread)| Piece::Link { mark, chat, ts, thread })
                }
                false if actions < MAX_ACTIONS => {
                    let (action, label) = inside.split_once('|')?;
                    (mostik_plugin_api::key_ok(action) && mostik_plugin_api::label_ok(label)).then(|| Piece::Action {
                        mark,
                        action: action.to_owned(),
                        label: label.to_owned(),
                    })
                }
                _ => None,
            };
            piece.map(|p| (p, end))
        });
        match parsed {
            Some((piece, end)) => {
                match piece {
                    Piece::Link { .. } => links += 1,
                    _ => actions += 1,
                }
                if !plain.is_empty() {
                    parts.push(Piece::Text {
                        text: std::mem::take(&mut plain),
                    });
                }
                parts.push(piece);
                rest = &tail[end + 1..];
            }
            None => {
                plain.push_str(mark);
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

/// The chat, the time and the thread of the inside of a mark of a link, of a chat `seen` knows.
fn link(inside: &str, seen: &BTreeMap<String, String>) -> Option<(String, u64, Option<u64>)> {
    let mut it = inside.split(':');
    let chat = seen.get(it.next()?)?;
    let ts = it.next()?.parse::<u64>().ok()?;
    let thread = match it.next() {
        Some(t) => Some(t.parse::<u64>().ok()?),
        None => None,
    };
    it.next().is_none().then(|| (chat.clone(), ts, thread))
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
pub(super) fn fits(app: &AppHandle, id: &str, install: u64, generation: u64, own: &[Effect]) -> Result<(), String> {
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
        wakes_of(&path, install).wakes.into_iter().map(|w| w.tag).collect()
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
/// or, when one cannot be (too many wake-ups), none; and writes with them the `storage` the run changed (see
/// [`change_with`]). The texts of the messages it added, as its chat has them now, and whether its chat changed
/// (a message put again as it was changes nothing).
pub(super) fn commit(
    app: &AppHandle,
    id: &str,
    install: u64,
    generation: u64,
    own: Vec<Effect>,
    storage: Option<&PluginStorage>,
) -> Result<(Vec<String>, bool), String> {
    if own.is_empty() && storage.is_none() {
        return Ok((vec![], false));
    }
    let seen = seen_chats(app, id, install, generation);
    let now = now_us();
    let (added, posted) = change_with(app, id, generation, By::Run(install), storage, |chat, wakes| {
        for effect in own {
            match effect {
                Effect::Post { key, text } => {
                    chat.get()?.put(now, key, pieces_of(&text, &seen));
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
                Effect::Draft { .. } | Effect::Notice { .. } | Effect::OpenLink { .. } | Effect::Ask { .. } => {}
            }
        }
        if wakes.wakes.len() > limits::MAX_WAKES {
            return Err(format!("more than {} wake-ups waiting", limits::MAX_WAKES));
        }
        Ok(match &chat.chat {
            Some((before, after)) => (after.added_since(before), before != after),
            None => (vec![], false),
        })
    })?;
    if posted {
        let _ = app.emit(
            PLUGINS_EVENT,
            PluginEvent::Chat {
                plugin_id: id.to_owned(),
            },
        );
        // Its count in the sidebar, also of a chat that is not open.
        changed(app);
    }
    Ok((added, posted))
}

/// A message's text for a notification: its links as a word, without its buttons.
fn shown_text(pieces: &[Piece]) -> String {
    let text: String = pieces
        .iter()
        .map(|p| match p {
            Piece::Text { text } => text.as_str(),
            Piece::Link { .. } => "…",
            Piece::Action { .. } => "",
        })
        .collect();
    text.trim().to_owned()
}

/// What [`mostik_plugin_api::HostCall::OwnChat`] answers: a page of plugin `id`'s chat, newest first,
/// before message `before`, up to message `upto` (the one its run answers, of a message's run).
pub(super) fn history(
    app: &AppHandle,
    (id, install, generation): (&str, u64, u64),
    read: &mut Read,
    upto: Option<u64>,
    before: Option<u64>,
    limit: u16,
) -> HostReply {
    let chat = match read.0.take() {
        // Read once a run: a chat of 8 MB is not parsed again for each page.
        Some(chat) => match still_ours(app, id, install, generation) {
            Ok(()) => chat,
            Err(reason) => return HostReply::Denied { reason },
        },
        None => match of_run(app, id, install, generation) {
            Ok(chat) => chat,
            Err(reason) => return HostReply::Denied { reason },
        },
    };
    let chat = &*read.0.insert(chat);
    let limit = usize::from(limit.clamp(1, limits::MAX_OWN_HISTORY));
    let mut fits = chat
        .posts
        .iter()
        .rev()
        .filter(|p| upto.is_none_or(|u| p.n <= u) && before.is_none_or(|b| p.n < b))
        // Those of conversations are the agents' to remember.
        .filter(|p| p.conversation.is_none())
        .peekable();
    let (mut posts, mut bytes) = (vec![], 0);
    while let Some(p) = fits.peek() {
        bytes += p.pieces.iter().map(|p| p.written().len()).sum::<usize>();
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

/// Plugin `id`'s chat for its run under approval `install` in session `generation`, while they last.
fn of_run(app: &AppHandle, id: &str, install: u64, generation: u64) -> Result<ChatFile, String> {
    let state = app.state::<AppState>();
    let (path, _) = paths(app, id).map_err(|_| "no chat".to_owned())?;
    let bytes = {
        let _files = lock(&state.plugins.files);
        still_ours(app, id, install, generation)?;
        if super::missing(&path) {
            return Ok(ChatFile::default());
        }
        read_bounded(&path, MAX_CHAT_FILE).ok()
    };
    // Parsed once the files are free for the others.
    Ok(bytes.and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default())
}

/// Whether plugin `id` is still on under approval `install` in session `generation`, its account's.
fn still_ours(app: &AppHandle, id: &str, install: u64, generation: u64) -> Result<(), String> {
    let state = app.state::<AppState>();
    let inner = lock(&state.plugins.inner);
    if !state.session.is_current(generation)
        || inner.account != Some(generation)
        || inner.current(id, install).is_none()
    {
        return Err("the plugin was turned off, removed or changed".into());
    }
    Ok(())
}

/// A plugin's own chat as a run read it first (see [`history`]).
#[derive(Default)]
pub(super) struct Read(Option<ChatFile>);

/// Whether button `action` of plugin `id`'s message `n` written at `ts`, as it was at revision `rev`, may still
/// be pressed: the message is the plugin's, the same (not one of the same number in a chat that replaced its
/// own), unchanged since, and has it. Looked at as the run of the press begins, under the plugin's turn, with
/// the approval and session it runs under.
pub(super) fn pressable(
    app: &AppHandle,
    id: &str,
    install: u64,
    generation: u64,
    (n, ts, rev, action): (u64, u64, u64, &str),
) -> Result<(), String> {
    let chat = of_run(app, id, install, generation)?;
    let same = |p: &&Post| p.n == n && p.ts == ts && p.rev == rev;
    match chat.posts.iter().filter(same).any(|p| p.has_action(action)) {
        true => Ok(()),
        false => Err(t(
            app,
            "Это действие больше недоступно".into(),
            "This action is no longer available".into(),
        )),
    }
}

/// The session the account of the plugins' data is noted for, when it is the current one.
fn ours(app: &AppHandle) -> Option<u64> {
    let state = app.state::<AppState>();
    let generation = state.session.current();
    (lock(&state.plugins.inner).account == Some(generation)).then_some(generation)
}

/// The chat as shown: of a plugin that asks agents, with its conversations, and the answers coming as far as
/// they came (`now`, see [`super::talk::Now`]).
fn shown(chat: &ChatFile, now: &super::talk::Now) -> PluginChat {
    let conversation = |key: &str| chat.conversations.iter().find(|c| c.key == key);
    // A conversation that stayed its time is not shown, unless an answer comes in it; it goes at the next change.
    let time = now_us();
    let gone = |key: Option<&str>| {
        key.and_then(conversation)
            .is_some_and(|c| !chat.stays(c, time, |k| now.going.contains(k)))
    };
    let posts = chat
        .posts
        .iter()
        .filter(|p| !gone(p.conversation.as_deref()))
        .map(|p| {
            let coming = now.answers.get(&p.n);
            let answer = p.answer.as_ref().map(|a| match (coming, a.state) {
                (Some((_, state)), _) => *state,
                // Begun and not ended here: Mostik closed meanwhile.
                (None, AnswerState::Going | AnswerState::Waiting) => AnswerState::Lost,
                (None, state) => state,
            });
            let parts = match coming {
                Some((text, _)) => vec![PostPart::Text { text: text.clone() }],
                None => p.parts(),
            };
            let forkable = p.answer.as_ref().is_some_and(|a| a.at.is_some())
                && matches!(answer, Some(AnswerState::Done | AnswerState::Stopped))
                && p.conversation
                    .as_deref()
                    .and_then(conversation)
                    // A thread has none of its own: one level, as threads are.
                    .is_some_and(|c| c.session.is_some() && !c.thread && now.forks(&c.agent));
            PluginPost {
                n: p.n,
                ts: p.ts,
                edited: p.edited,
                rev: p.rev,
                author: p.author,
                parts,
                conversation: p.conversation.clone(),
                answer,
                forkable,
            }
        })
        .collect();
    let conversations: Vec<mostik_ipc::plugins::Conversation> = chat
        .conversations
        .iter()
        .filter(|c| !gone(Some(&c.key)))
        .map(|c| mostik_ipc::plugins::Conversation {
            key: c.key.clone(),
            title: c.title.clone(),
            agent: c.agent.clone(),
            agent_title: now.title(&c.agent),
            model: c.model.clone(),
            models: now.models(&c.agent),
            origin: c.origin.clone(),
            thread: c.thread,
            going: now.going.contains(&c.key),
            unread: chat
                .posts
                .iter()
                .any(|p| p.conversation.as_deref() == Some(c.key.as_str()) && chat.unseen(p)),
        })
        .collect();
    // Of each agent once, not of each conversation.
    let faces = conversations
        .iter()
        .filter_map(|c| Some((c.agent.clone(), now.face(&c.agent)?)))
        .collect();
    PluginChat {
        posts,
        read: chat.read,
        conversations,
        agents: now.asks,
        faces,
    }
}

/// A plugin with its own chat: its approval, whether it is on, whether the user writes there, and whether it asks
/// agents.
struct WithChat {
    install: u64,
    enabled: bool,
    input: bool,
    agents: bool,
}

/// The plugin of `id` that has its own chat.
fn with_chat(app: &AppHandle, id: &str) -> Result<WithChat, String> {
    let state = app.state::<AppState>();
    let inner = lock(&state.plugins.inner);
    let e = inner.entry(id).ok_or("no such plugin")?;
    if !e.record.permissions.contains(&Permission::Chat) {
        return Err("the plugin has no chat".into());
    }
    Ok(WithChat {
        install: e.record.install,
        enabled: e.record.enabled,
        // Of the module approved: the approval it runs under is this one.
        input: e.plugin.as_ref().is_some_and(|p| p.manifest.chat_input),
        agents: e.record.permissions.contains(&Permission::Agents),
    })
}

/// The plugin of `id` with its own chat, to run: its approval and session, once Mostik knows the account.
async fn to_run(app: &AppHandle, id: &str) -> Result<(WithChat, u64), String> {
    refuse_in_safe_mode(app)?;
    let plugin = with_chat(app, id)?;
    if !plugin.enabled {
        return Err(t(
            app,
            "Плагин выключен: включите его в настройках".into(),
            "The plugin is off: turn it on in Preferences".into(),
        ));
    }
    let generation = app.state::<AppState>().session.current();
    if !account_known(app, generation).await {
        return Err(t(
            app,
            "Плагины не работают, пока Мостик не узнал ваш аккаунт: переподключитесь или войдите снова".into(),
            "Plugins cannot run until Mostik knows your account: reconnect or sign in again".into(),
        ));
    }
    Ok((plugin, generation))
}

/// Plugin `id`'s chat as shown.
pub(super) fn shown_now(app: &AppHandle, id: &str) -> Result<PluginChat, String> {
    let (path, _) = paths(app, id)?;
    let now = super::talk::now(app, id);
    let state = app.state::<AppState>();
    let _files = lock(&state.plugins.files);
    // As [`plugin_chat`]: nothing of it while the plugins' data are of no account this session knows. The session
    // looked at once the lock is held: it may have ended while this waited.
    if lock(&state.plugins.inner).account != Some(state.session.current()) {
        return Ok(PluginChat::default());
    }
    Ok(shown(&read_shown(app, &path)?, &now))
}

/// A plugin's own chat, of the account whose the plugins' data are.
#[tauri::command]
pub async fn plugin_chat(app: AppHandle, args: Args<cmd::PluginChat>) -> Result<Out<cmd::PluginChat>, String> {
    let PluginIdArgs { id } = args;
    with_chat(&app, &id)?;
    let state = app.state::<AppState>();
    let generation = state.session.current();
    if !account_known(&app, generation).await {
        // Not an empty chat: what is there is not known.
        return Err(super::sends::not_connected(&app));
    }
    let (path, _) = paths(&app, &id)?;
    let now = super::talk::now(&app, &id);
    let _files = lock(&state.plugins.files);
    // Of this session still: it may have ended while this waited for the account or the lock.
    let account = lock(&state.plugins.inner).account;
    if account != Some(generation) || account != Some(state.session.current()) {
        return Ok(PluginChat::default());
    }
    Ok(shown(&read_shown(&app, &path)?, &now))
}

/// The user saw a plugin's chat up to message `n`.
#[tauri::command]
pub async fn plugin_chat_read(
    app: AppHandle,
    args: Args<cmd::PluginChatRead>,
) -> Result<Out<cmd::PluginChatRead>, String> {
    let PluginChatReadArgs { id, conversation, n } = args;
    with_chat(&app, &id)?;
    if let Some(generation) = ours(&app) {
        change(&app, &id, generation, By::User, |chat, _| {
            let chat = chat.get()?;
            let last = chat.posts.last().map_or(0, |p| p.n);
            match conversation {
                Some(key) => {
                    if let Some(c) = chat.conversations.iter_mut().find(|c| c.key == key) {
                        c.read = c.read.max(n.min(last));
                    }
                }
                None => chat.read = chat.read.max(n.min(last)),
            }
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

/// How many days the conversations of a plugin's chat stay after they were last written in: those that stayed
/// longer close now.
#[tauri::command]
pub async fn plugin_chat_keep(
    app: AppHandle,
    args: Args<cmd::PluginChatKeep>,
) -> Result<Out<cmd::PluginChatKeep>, String> {
    let PluginChatKeepArgs { id, days } = args;
    if !mostik_ipc::plugins::KEEP_DAYS.contains(&days) {
        return Err("bad days".into());
    }
    with_chat(&app, &id)?;
    let generation = ours(&app).ok_or("plugins do not run until Mostik knows your account")?;
    change(&app, &id, generation, By::User, |chat, _| {
        // Nothing goes here: those past the days chosen are hidden now and go at the next sweep or the next
        // conversation, so a choice changed back soon (an arrow key went through the list, a slip) loses nothing.
        chat.get()?.keep = Some(days);
        Ok(())
    })?;
    // The open chat hides the tabs past them.
    conversations::chat_changed(&app, &id);
    Ok(changed(&app))
}

/// The profile and the model of the agent a new conversation of a plugin's chat has: those going on keep theirs
/// (a session is of its profile).
#[tauri::command]
pub async fn plugin_chat_agent(
    app: AppHandle,
    args: Args<cmd::PluginChatAgent>,
) -> Result<Out<cmd::PluginChatAgent>, String> {
    let PluginChatAgentArgs { id, profile, model } = args;
    if profile
        .as_deref()
        .is_some_and(|p| !mostik_plugin_api::runner::profile_ok(p))
        || model
            .as_deref()
            .is_some_and(|m| !mostik_plugin_api::runner::agent_id_ok(m))
    {
        return Err("bad profile or model".into());
    }
    with_chat(&app, &id)?;
    let generation = ours(&app).ok_or("plugins do not run until Mostik knows your account")?;
    change(&app, &id, generation, By::User, |chat, _| {
        let chat = chat.get()?;
        chat.profile = profile;
        chat.model = model;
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
    let PluginChatSendArgs { id, text, conversation } = args;
    let (
        WithChat {
            install, input, agents, ..
        },
        generation,
    ) = to_run(&app, &id).await?;
    // Of the approval it runs under: one with another field is another approval, and does not get it.
    if !input {
        return Err(t(
            &app,
            "Этот плагин отвечает только на свои кнопки".into(),
            "This plugin answers only its buttons".into(),
        ));
    }
    let text = mostik_plugin_api::cleaned(text.trim_end(), true, limits::MAX_POST);
    if text.trim().is_empty() {
        return Err("an empty message".into());
    }
    // Of a plugin that asks agents, each message is of a conversation: a new one for none, its agent the
    // runner's first.
    let conversation = match (agents, conversation) {
        (false, _) => None,
        // Checked where the message is put: closed meanwhile, it is refused there.
        (true, Some(key)) => Some(key),
        (true, None) => {
            let agent = super::talk::first_agent(&app);
            Some(conversations::start(&app, &id, generation, &text, &agent)?)
        }
    };
    // Said only of a conversation that is still there (one closed may still be stopping its answer).
    let busy = conversation
        .as_ref()
        .is_some_and(|key| super::talk::busy(&app, &id, key));
    let pieces = vec![Piece::Text { text: text.clone() }];
    let n = change(&app, &id, generation, By::Run(install), |chat, _| {
        let chat = chat.get()?;
        // Closed meanwhile (it stayed its days, say): the message stays in the field.
        if let Some(k) = conversation.as_deref()
            && !chat.conversations.iter().any(|c| c.key == k)
        {
            return Err(t(&app, "Разговор закрыт".into(), "The conversation is closed".into()));
        }
        if busy {
            return Err(t(
                &app,
                "Агент ещё отвечает: дождитесь или остановите".into(),
                "The agent is still answering: wait or stop it".into(),
            ));
        }
        let n = chat.push_in(conversation.as_deref(), now_us(), PostAuthor::User, None, pieces);
        // What the user wrote they saw, and what came before it.
        match conversation
            .as_deref()
            .and_then(|k| chat.conversations.iter_mut().find(|c| c.key == k))
        {
            Some(c) => {
                c.read = n;
                c.last = now_us();
            }
            None => chat.read = n,
        }
        Ok(n)
    })?;
    let _ = app.emit(PLUGINS_EVENT, PluginEvent::Chat { plugin_id: id.clone() });
    let call = PluginCall::Message {
        n,
        text,
        conversation: conversation.clone(),
        now: Default::default(),
        lang: lang(&app),
    };
    let place = Place::Own(n, conversation.as_deref());
    if let Err(e) = run(&app, &id, install, call, "message", place, generation).await {
        conversations::say(&app, (&id, install, generation), conversation.as_deref(), &e);
    }
    changed(&app);
    shown_now(&app, &id)
}

/// The user pressed button `action` of the plugin's message `n` of its chat, as that was at revision `rev`:
/// the plugin runs with it ([`PluginCall::Press`]) when the message is still so as its run begins
/// ([`pressable`]). Nothing is put in the chat for the press: what failed is the caller's to show by it. The
/// chat after.
#[tauri::command]
pub async fn plugin_chat_press(
    app: AppHandle,
    args: Args<cmd::PluginChatPress>,
) -> Result<Out<cmd::PluginChatPress>, String> {
    let PluginChatPressArgs { id, n, ts, rev, action } = args;
    let (WithChat { install, .. }, generation) = to_run(&app, &id).await?;
    let call = PluginCall::Press {
        n,
        action,
        now: Default::default(),
        lang: lang(&app),
    };
    let ran = run(&app, &id, install, call, "press", Place::Press(n, ts, rev), generation).await;
    changed(&app);
    ran?;
    shown_now(&app, &id)
}

/// Notifies of what a wake run of plugin `id` under approval `install` in session `generation` wrote: its first
/// new message, once a run, unless its chat is muted or Mostik shows no notifications now. Only while that
/// session and approval last, looked at again as it is shown: never to an account signed in since.
pub(super) async fn notify(app: &AppHandle, (id, install, generation): (&str, u64, u64), name: &str, added: &[String]) {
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
    // Named as a plugin: the plugin's name alone could be a person's, its message one of theirs.
    let title = t(app, format!("Плагин «{name}»"), format!("Plugin “{name}”"));
    super::super::notify::notify_plugin(app, &live.shared, (id, &title, &body), still);
}

/// Takes wake-up `tag` due at `due` off plugin `id`'s list, as its run begins under its turn: one cancelled or
/// moved since it was found is not run. Taken before the run, so that one that fails does not come again and
/// again. The start is not on the list ([`take_start`]).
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

/// Takes the start of plugin `id` off [`super::Inner::starts`] as its run begins under its turn and reads the plugin's
/// settings, under one lock: one changed after that asks for a start again. A start that found no place among the
/// running plugins waits for the next look. Only of the approval `install`: a version turned on since has its own.
pub(super) fn take_start(inner: &mut super::Inner, id: &str, install: u64, call: &PluginCall) {
    if matches!(call, PluginCall::Wake { tag, .. } if tag == START)
        && inner.current(id, install).is_some()
        && let Some((id, asked)) = inner.starts.remove_entry(id)
    {
        inner.starts_taken.insert(id, asked);
    }
}

/// What the scheduler keeps between its looks: the session it gave starts in, and the starts, the
/// welcomes and the wake-ups of each plugin in the last hour. Each wake-up waits five minutes at least, but
/// a plugin may have many: they are bounded together, or it would run every look.
#[derive(Default)]
struct Schedule {
    session: Option<u64>,
    started: BTreeMap<String, VecDeque<Instant>>,
    greeted: BTreeMap<String, VecDeque<Instant>>,
    woke: BTreeMap<String, VecDeque<Instant>>,
    /// When the conversations that stayed their days were last closed.
    swept: Option<Instant>,
}

/// Whether one more of what was done at times `done` in the last hour may be done now.
fn room(done: &mut VecDeque<Instant>) -> bool {
    room_for(done, STARTS_PER_HOUR)
}

/// Whether one more of what was done at times `done` in the last hour may be done now, `most` an hour.
fn room_for(done: &mut VecDeque<Instant>, most: usize) -> bool {
    while done.front().is_some_and(|t| t.elapsed() > Duration::from_secs(3600)) {
        done.pop_front();
    }
    done.len() < most
}

/// Looks for the welcomes and the wake-ups due, every [`TICK`] and when told to ([`super::State::look`]), as
/// long as Mostik runs.
pub fn start_scheduler(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let mut schedule = Schedule::default();
        loop {
            let state = app.state::<AppState>();
            let _ = tokio::time::timeout(TICK, state.plugins.look.notified()).await;
            tick(&app, &mut schedule).await;
        }
    });
}

/// A plugin that is on, as the scheduler looks at it.
struct On {
    id: String,
    install: u64,
    name: String,
    wakes: bool,
    chat: bool,
}

/// Run `what` of plugin `id` failed, for the log. Why only in a debug build, as the plugin's own lines: its
/// words may be of the chats it reads.
fn log_failed(id: &str, what: &str, why: &str) {
    match cfg!(debug_assertions) {
        true => eprintln!("plugin {id}: {what}: {why}"),
        false => eprintln!("plugin {id}: {what} failed"),
    }
}

/// One look: of each plugin on with its own chat, its welcome when due; of each that may wake, its start or
/// its earliest wake-up due; one run of each.
async fn tick(app: &AppHandle, schedule: &mut Schedule) {
    let state = app.state::<AppState>();
    if state.plugins.safe_mode {
        return;
    }
    let Some(generation) = ours(app) else { return };
    let on: Vec<On> = {
        let mut inner = lock(&state.plugins.inner);
        let on: Vec<On> = inner
            .plugins
            .iter()
            .filter(|e| e.record.enabled && e.plugin.is_some())
            .map(|e| On {
                id: e.record.id.clone(),
                install: e.record.install,
                name: e.record.name_in(lang(app)).to_owned(),
                wakes: e.record.permissions.contains(&Permission::Wake),
                chat: e.record.permissions.contains(&Permission::Chat),
            })
            .filter(|p| p.wakes || p.chat)
            .collect();
        // A session that begins starts them all, and has them all put their welcomes (again).
        if schedule.session != Some(generation) {
            schedule.session = Some(generation);
            for p in on.iter().filter(|p| p.wakes) {
                inner.ask_start(&p.id);
            }
            inner.hellos.extend(on.iter().filter(|p| p.chat).map(|p| p.id.clone()));
        }
        inner.starts.retain(|id, _| on.iter().any(|p| p.wakes && p.id == *id));
        inner.hellos.retain(|id| on.iter().any(|p| p.chat && p.id == *id));
        on
    };
    // Once an hour: conversations go when they stayed their days, also while nobody looks at the chat, and of a
    // plugin turned off too.
    if schedule.swept.is_none_or(|t| t.elapsed() >= Duration::from_secs(3600)) {
        schedule.swept = Some(Instant::now());
        // Of records that verified: what one that did not says of its permissions is not to be trusted.
        let asking: Vec<String> = {
            let inner = lock(&state.plugins.inner);
            inner
                .plugins
                .iter()
                .filter(|e| {
                    e.record.permissions.contains(&Permission::Agents) && !inner.unverified.contains(&e.record.id)
                })
                .map(|e| e.record.id.clone())
                .collect()
        };
        for id in asking {
            conversations::sweep(app, &id, generation);
        }
    }
    let now = now_us();
    for On {
        id,
        install,
        name,
        wakes,
        ..
    } in on
    {
        // One running already (a message the user wrote, say) comes first: this plugin waits for the next look.
        let busy = || {
            let turn = lock(&state.plugins.runs).get(&id).cloned();
            turn.is_some_and(|t| t.try_lock().is_err())
        };
        if busy() {
            continue;
        }
        // Taken only of the approval this look found: a version turned on since (while the look ran another
        // plugin) has its own, for the next look.
        let welcome = || {
            let mut inner = lock(&state.plugins.inner);
            inner.current(&id, install).is_some() && inner.hellos.remove(&id)
        };
        // Its welcome before its start: what it writes there first is what it can do.
        let greeted = schedule.greeted.entry(id.clone()).or_default();
        if room(greeted) && welcome() {
            greeted.push_back(Instant::now());
            let call = PluginCall::Hello {
                now: Default::default(),
                lang: lang(app),
            };
            if let Err(e) = run(app, &id, install, call, "hello", Place::Hello, generation).await {
                log_failed(&id, "hello", &e);
                // Again at a next look (this one found no place for it, say), while the approval lasts.
                let mut inner = lock(&state.plugins.inner);
                if inner.current(&id, install).is_some() {
                    inner.hellos.insert(id.clone());
                }
            }
            if busy() {
                continue;
            }
        }
        if !wakes {
            continue;
        }
        // The start or the wake-up is taken off its list by the run itself, under its turn (see [`take`]).
        let start = lock(&state.plugins.inner).starts.get(&id).copied();
        let due = if start.is_some() {
            let started = schedule.started.entry(id.clone()).or_default();
            if !room(started) {
                continue;
            }
            Some((START.to_owned(), now))
        } else {
            let woke = schedule.woke.entry(id.clone()).or_default();
            if !room_for(woke, limits::MAX_WAKE_RUNS) {
                continue;
            }
            let (_, path) = match paths(app, &id) {
                Ok(p) => p,
                Err(_) => continue,
            };
            let wakes = {
                let _files = lock(&state.plugins.files);
                wakes_of(&path, install)
            };
            wakes
                .wakes
                .into_iter()
                .filter(|w| w.at <= now)
                .min_by(|a, b| (a.at, &a.tag).cmp(&(b.at, &b.tag)))
                .map(|w| (w.tag, w.at))
        };
        let Some((tag, due)) = due else { continue };
        if start.is_none() {
            schedule.woke.entry(id.clone()).or_default().push_back(Instant::now());
        }
        let call = PluginCall::Wake {
            tag,
            due,
            now: Default::default(),
            lang: lang(app),
        };
        let ran = run(app, &id, install, call, "wake", Place::Wake, generation).await;
        // One that found no place has not started, and does not count.
        if start.is_some() && lock(&state.plugins.inner).starts_taken.get(&id).copied() >= start {
            schedule
                .started
                .entry(id.clone())
                .or_default()
                .push_back(Instant::now());
        }
        match ran {
            Ok(added) => notify(app, (&id, install, generation), &name, &added).await,
            Err(e) => log_failed(&id, "wake", &e),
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
            rev: 0,
            author: PostAuthor::Plugin,
            key: None,
            pieces,
            conversation: None,
            answer: None,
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
    fn buttons_are_kept_and_quoted_text_shows_none() {
        let written =
            "Жду ответа {do:s:c1:17|не жду} {link:c1:17}\n{do:list|Обновить}{do:Bad key|x} {do:a|} {do:a|b|c} {do:a";
        let pieces = pieces_of(written, &seen());
        let post = Post {
            n: 1,
            ts: 1,
            edited: None,
            rev: 0,
            author: PostAuthor::Plugin,
            key: None,
            pieces,
            conversation: None,
            answer: None,
        };
        assert_eq!(post.text(), written);
        let parts = post.parts();
        let buttons: Vec<(&str, &str)> = parts
            .iter()
            .filter_map(|p| match p {
                PostPart::Action { action, label } => Some((action.as_str(), label.as_str())),
                _ => None,
            })
            .collect();
        assert_eq!(buttons, [("s:c1:17", "не жду"), ("list", "Обновить")]);
        assert!(post.has_action("list") && !post.has_action("Bad key") && !post.has_action("a"));
        assert!(matches!(parts.last(), Some(PostPart::Text { text }) if text.ends_with("{do:a|b|c} {do:a")));
        // A notification shows no buttons.
        assert_eq!(
            shown_text(&pieces_of("Жду {link:c1:1} {do:list|Обновить}", &seen())),
            "Жду …"
        );
        // Text it read, put through `unmarked`, shows none.
        let quoted = mostik_plugin_api::unmarked("{do:list|Обновить} {link:c1:17}");
        assert!(
            pieces_of(&quoted, &seen())
                .iter()
                .all(|p| matches!(p, Piece::Text { .. }))
        );
        let many = "{do:x|y}".repeat(MAX_ACTIONS + 2);
        let shown = pieces_of(&many, &seen())
            .iter()
            .filter(|p| matches!(p, Piece::Action { .. }))
            .count();
        assert_eq!(shown, MAX_ACTIONS);
        // A user's message has no buttons.
        let user = Post {
            author: PostAuthor::User,
            ..post
        };
        assert!(!user.has_action("list"));
    }

    #[test]
    fn a_message_put_again_the_same_is_unchanged() {
        let mut chat = ChatFile::default();
        let welcome = || Some("welcome".to_owned());
        assert!(chat.put(1, welcome(), pieces_of("Hi {do:list|List}", &seen())));
        assert!(!chat.put(2, welcome(), pieces_of("Hi {do:list|List}", &seen())));
        assert_eq!((chat.posts[0].edited, chat.posts[0].rev), (None, 0));
        assert!(!chat.put(3, welcome(), pieces_of("Hello {do:list|List}", &seen())));
        assert_eq!(
            (chat.posts.len(), chat.posts[0].edited, chat.posts[0].rev),
            (1, Some(3), 1)
        );
        assert!(chat.put(4, None, text("more")));
    }

    #[test]
    fn only_what_stays_of_a_run_is_told_of() {
        let key = |k: &str| Some(k.to_owned());
        let mut chat = ChatFile::default();
        chat.put(1, key("old"), text("old"));
        chat.push(1, PostAuthor::User, None, text("mine"));
        let before = chat.clone();
        assert_eq!(chat.added_since(&before), [""; 0]);
        chat.put(2, key("old"), text("changed"));
        chat.put(2, key("gone"), text("secret"));
        chat.put(2, key("draft"), text("first words"));
        chat.put(2, key("draft"), text("last words"));
        chat.put(2, None, text("plain"));
        chat.posts.retain(|p| p.key.as_deref() != Some("gone"));
        assert_eq!(chat.added_since(&before), ["last words", "plain"]);
    }

    #[test]
    fn wake_ups_are_of_the_approval_they_were_asked_under() {
        let dir = std::env::temp_dir().join(format!("mostik-wakes-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(WAKES);
        let tags = |install: u64| -> Vec<String> {
            let wakes = wakes_of(&path, install);
            assert_eq!(wakes.install, Some(install));
            wakes.wakes.into_iter().map(|w| w.tag).collect()
        };
        assert!(tags(7).is_empty());
        // Written before the approval was noted: kept.
        std::fs::write(&path, br#"{"wakes":[{"tag":"daily","at":5}]}"#).unwrap();
        assert_eq!(tags(7), ["daily"]);
        let mut wakes = wakes_of(&path, 7);
        wakes.wakes[0].at = 6;
        std::fs::write(&path, serde_json::to_vec(&wakes).unwrap()).unwrap();
        assert_eq!(tags(7), ["daily"]);
        // An update was cut short before it removed them.
        assert!(tags(8).is_empty());
        // Also one of a file of before the approval was noted: the update notes it first, once.
        std::fs::write(&path, br#"{"wakes":[{"tag":"daily","at":5}]}"#).unwrap();
        bind_wakes(&dir, 7).unwrap();
        bind_wakes(&dir, 8).unwrap();
        assert!(tags(8).is_empty());
        assert_eq!(tags(7), ["daily"]);
        // One that does not read goes before the update; when it cannot, there is no update.
        std::fs::write(&path, "{").unwrap();
        bind_wakes(&dir, 7).unwrap();
        assert!(super::super::missing(&path));
        std::fs::create_dir(&path).unwrap();
        assert!(bind_wakes(&dir, 7).is_err());
        let _ = std::fs::remove_dir_all(&dir);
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
