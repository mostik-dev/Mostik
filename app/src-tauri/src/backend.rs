//! Commands for the UI: connection, history, writes and live events.
//!
//! This file holds what the submodules share: the events for the UI, the state of the app and of
//! its connection, and the helpers for requests to Telemost. The commands are in the submodules,
//! one per subject.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, AtomicUsize};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use mostik_core::{Chat, ChatId, ChatKind, Message, NotifyLevel, Timestamp, User, UserId};
pub use mostik_ipc::{Boot, Dropped, OpenTarget, PendingFile, Pushed};
use mostik_yandex::convert::{self, LiveEvent};
use mostik_yandex::diag::shape;
use mostik_yandex::web::{WebClient, WebError};
use mostik_yandex::wire::PushRequest;
use mostik_yandex::xiva_client::XivaClient;
use serde_json::{Value, json};
use tauri::{AppHandle, Emitter, Manager};
use tokio::sync::Mutex;

use connection::Session;
use files::{FileCache, note_files};

pub mod avatars;
pub mod calls;
pub mod chats;
pub mod connection;
pub mod events;
pub mod files;
pub mod messages;
pub mod notify;
pub mod plugins;
pub mod prefs;
pub mod presence;
pub mod report;
pub mod scheduled;
pub mod service;
pub mod speller;
pub mod threads;
pub mod video;
pub mod voice;

pub(crate) use calls::open_call;
pub(crate) use connection::{probing, write_probe};
pub(crate) use files::open_external;
pub use files::{allow_files, serve_file, served_type};
pub use presence::{clear_meeting_status_later, window_focused};

/// Live event for the UI.
pub const EVENT: &str = "mostik://event";

/// Sends live event `event` of connection `connection` to the UI.
fn emit_live(app: &AppHandle, connection: u64, event: LiveEvent) {
    let _ = app.emit(EVENT, Pushed { connection, event });
}
/// Open a message: the user clicked its notification.
pub const OPEN_EVENT: &str = "mostik://open";

/// The message a clicked notification was about, from the `extra` data [`notify`] gives the
/// notification.
pub fn open_target(extra: &serde_json::Map<String, Value>) -> Option<OpenTarget> {
    Some(OpenTarget {
        chat_id: ChatId(extra.get("chat")?.as_str()?.to_owned()),
        ts: extra.get("ts")?.as_u64()?,
        thread_parent: extra.get("thread").and_then(Value::as_u64),
    })
}
/// Fresh snapshot after a reconnect, as [`Boot::Ready`], or why the last attempt failed, as
/// [`Boot::Connecting`].
pub const SNAPSHOT_EVENT: &str = "mostik://snapshot";
/// The session is no longer valid: the UI shows the login screen with this reason.
pub const SIGNED_OUT_EVENT: &str = "mostik://signed_out";

/// State updated from live events.
#[derive(Default)]
struct Shared {
    /// The number of the connection.
    connection: u64,
    /// The session (see [`connection::Session`]) the connection was made for.
    session: u64,
    me: Option<UserId>,
    /// The attachments of messages pushed before the connection is installed: the files known
    /// (see [`files::KnownFiles`]) take them on with it. `None` once it is installed.
    early_files: Option<Vec<mostik_core::Attachment>>,
    /// Notifications paused on every device ("Do not disturb"): none are shown meanwhile.
    paused: Option<mostik_core::Pause>,
    /// The last `(Timestamp, SeqNo)` per chat, for read markers.
    last: BTreeMap<String, (Timestamp, u64)>,
    /// The time of the latest message per chat received so far, with a number or without (see
    /// [`notify::missed`]).
    received: BTreeMap<String, Timestamp>,
    /// The read marker last sent per chat: the same one is not sent again (an own message is
    /// marked both by the send reply and by its echo).
    seen_sent: BTreeMap<String, (Timestamp, u64)>,
    /// What muted chats still notify about; chats not here notify about everything.
    muted: BTreeMap<String, NotifyLevel>,
    /// Threads marked Muted by history, before the next complete chat_mutings update.
    muted_threads: BTreeSet<ChatId>,
    titles: BTreeMap<String, String>,
    names: BTreeMap<String, String>,
    /// Avatar ids of people seen in this connection, for notifications whose author is not sent
    /// again on every push.
    avatars: BTreeMap<String, String>,
    /// Public group chats the user is in: `@<name>` is the chat, not a person called so.
    channels: Vec<String>,
    /// Set once the snapshot is built: until then `muted`, `titles` and `names` are incomplete,
    /// so no notifications are shown.
    ready: bool,
    /// The new messages and chats pushed before that: they notify once the connection is in place (see
    /// `events::take_early`).
    early: Vec<EarlyPush>,
    /// The settings of all chats pushed before the UI has its snapshot, the latest of each kind, and the user's
    /// read markers from other devices, the last of each chat: the snapshot may be from before them (see
    /// `events::take_early_settings`).
    early_settings: Vec<LiveEvent>,
    /// The UI has its snapshot, and what came before it is handled.
    in_place: bool,
    /// The chats about to be asked what is pinned in them (see `events::ask_pinned`).
    asking_pinned: BTreeSet<String>,
    /// How many changes of what is pinned came for each chat: an answer asked for before the last one is late.
    pin_changes: BTreeMap<String, u64>,
    /// Events of chats that are not in the list yet, held until the chat itself is fetched, so
    /// the UI gets the chat first and then its messages in order.
    pending: BTreeMap<String, Vec<LiveEvent>>,
    /// How far the user read, on another device, chats (and their threads) whose messages are held in
    /// [`Shared::pending`]: those messages come to the UI, but notify no one.
    read_while_pending: BTreeMap<(String, Option<Timestamp>), Mark>,
    /// How many times the user left each chat over this connection: a fetch of a chat begun before
    /// that does not bring it back.
    departures: BTreeMap<String, u64>,
    /// Threads the user follows, as `(chat, parent)`: Telemost's list plus the ones the user
    /// has replied in since. Only replies in them notify, as in Telemost and Slack.
    followed: BTreeSet<(String, Timestamp)>,
    /// Threads the list did not have when it was last fetched: their replies need no new fetch.
    not_followed: BTreeSet<(String, Timestamp)>,
    /// Threads Telemost says the user follows now (`you_added_to_thread`, for a mention, say)
    /// that the fetched list did not have yet: their replies notify as followed ones. A list that
    /// has one takes it over into `followed`.
    joined: BTreeSet<(String, Timestamp)>,
    /// Threads Telemost said the user stopped following (`you_removed_from_thread`) on this
    /// connection. No fetched list brings them back, since it may have gone out before; only
    /// Telemost's word does: the user's own reply or a mention there, or `you_added_to_thread`.
    left: BTreeSet<(String, Timestamp)>,
    /// Replies in threads of unknown standing that wait for the list to be fetched again, to
    /// notify about the ones the user turns out to follow.
    thread_fetch: threads::ThreadFetch,
    /// Mostik service chats (see [`service`]): their events never reach the UI.
    service: BTreeSet<String>,
    /// The service chats of the chat list, for the sync after the connection.
    service_chats: Vec<service::ServiceChat>,
    /// The user's organizations.
    orgs: Vec<u64>,
    /// The organizations of the group chats, as far as known.
    chat_orgs: BTreeMap<String, Vec<u64>>,
    /// The user's sidebar sections (Telemost folders), once they are known.
    folders: Option<Vec<mostik_core::ChatFolder>>,
    /// Messages that came while the connection before this one was down (see
    /// [`notify::missed`]): they notify once this connection is in place.
    missed: Vec<(Message, mostik_core::event::Alert)>,
    /// The latest `ReactionsVersion` per message, `(chat, ts)`: a push with the reactions of an
    /// older one, come late, does not undo the newer ones (see `events::sync_shared`).
    reactions_seen: BTreeMap<(String, Timestamp), u64>,
}

/// A new message or chat pushed before the snapshot was built (`Shared::early`).
struct EarlyPush {
    chat: ChatId,
    /// The parent of the thread a reply is in.
    thread: Option<Timestamp>,
    /// The time of the message; none for a chat joined.
    ts: Option<Timestamp>,
    /// Its number, 0 if the push had none.
    seq: u64,
    /// The push as it came.
    body: Value,
    /// The push of its last edit.
    edited: Option<Value>,
}

/// Time and number of a message, 0 where not known.
type Mark = (Timestamp, u64);

/// Whether a read marker at message `seq` of time `ts` reads message `own` of time `at`. One that does not say how far
/// reads all there was.
fn reaches((ts, seq): Mark, (at, own): Mark) -> bool {
    match (own, seq) {
        (_, 0) if ts == 0 => true,
        (0, _) | (_, 0) => at <= ts,
        (own, seq) => own <= seq,
    }
}

impl EarlyPush {
    /// Whether it is a message of `chat`, or of its thread `thread`, that a marker at message `seq` of time
    /// `ts` reads.
    fn read(&self, chat: &ChatId, thread: Option<Timestamp>, seq: u64, ts: Timestamp) -> bool {
        self.chat == *chat && self.thread == thread && self.ts.is_some_and(|at| reaches((ts, seq), (at, self.seq)))
    }
}

impl Shared {
    /// The latest message of `chat` known so far is at `ts`, numbered `seq`: the read marker goes
    /// there. It only moves forward, its time and number together, so a history page that was on its
    /// way while a newer message came does not take it back. A record without a number does not move
    /// it: the marker would pair the time of one message with the number of another.
    fn advance_last(&mut self, chat: String, (ts, seq): (Timestamp, u64)) {
        let received = self.received.entry(chat.clone()).or_default();
        *received = (*received).max(ts);
        let entry = self.last.entry(chat).or_default();
        if ts > entry.0 && seq >= entry.1 && seq > 0 {
            *entry = (ts, seq);
        }
    }

    /// The user is no longer in chat `id`: a fetch of it on its way has nothing to bring
    /// ([`Shared::take_pending`]).
    fn forget_chat(&mut self, id: &str) {
        *self.departures.entry(id.to_owned()).or_default() += 1;
        self.forget_title(id);
        self.last.remove(id);
        self.received.remove(id);
        self.muted.remove(id);
        self.pending.remove(id);
        self.early.retain(|e| e.chat.0 != id);
    }

    /// How many times the user has left chat `id`: taken when a fetch of it begins.
    fn departures(&self, id: &str) -> u64 {
        self.departures.get(id).copied().unwrap_or(0)
    }

    /// Chat `id` is fetched: the events held for it, if it is still waited for. Not when the user has
    /// left it since the fetch began, `departures` times by then; those held now are for another one.
    fn take_pending(&mut self, id: &str, departures: u64) -> Option<Vec<LiveEvent>> {
        if self.departures(id) != departures {
            return None;
        }
        self.pending.remove(id)
    }

    /// The user read chat `chat` (or its thread of `thread`) up to `mark` on another device: messages held
    /// for it while it is fetched come without a notification. Marks of chats no longer waited for go.
    fn read_held(&mut self, chat: &ChatId, thread: Option<Timestamp>, mark: Mark) {
        let pending = &self.pending;
        self.read_while_pending.retain(|(c, _), _| pending.contains_key(c));
        // A mark that says not how far would take every message held, also ones that come after it.
        if !self.pending.contains_key(&chat.0) || mark == (0, 0) {
            return;
        }
        let kept = self.read_while_pending.entry((chat.0.clone(), thread)).or_insert(mark);
        if reaches(mark, *kept) {
            *kept = mark;
        }
    }

    /// Records the names of `users`; a stand-in name is no name.
    fn learn_names<'a>(&mut self, users: impl IntoIterator<Item = &'a User>) {
        for u in users {
            if u.has_name() {
                self.names.insert(u.id.0.clone(), u.display_name.clone());
            }
            if let Some(avatar) = &u.avatar {
                self.avatars.insert(u.id.0.clone(), avatar.clone());
            }
        }
    }

    /// A chat the user is in from now on: `title` for its notifications, and its name for
    /// `@channel` mentions if it is public. A stand-in title (none, or an unknown person's) does
    /// not replace a real one: two fetches of a new chat may end in any order.
    fn note_chat(&mut self, chat: &Chat, title: String) {
        let stand_in = title.is_empty() || title == mostik_core::UNKNOWN_USER;
        let known = self
            .titles
            .get(&chat.id.0)
            .is_some_and(|t| !t.is_empty() && t != mostik_core::UNKNOWN_USER);
        if !(stand_in && known) {
            self.titles.insert(chat.id.0.clone(), title);
        }
        if !chat.organizations.is_empty() {
            self.chat_orgs.insert(chat.id.0.clone(), chat.organizations.clone());
        }
        let public = chat.kind == ChatKind::Group { public: true };
        if public && !chat.name.is_empty() && !self.channels.contains(&chat.name) {
            self.channels.push(chat.name.clone());
        }
    }

    /// A chat the user has joined, as [`Shared::note_chat`]: not if they have left it since they asked
    /// to join it, `departures` times by then. Returns whether it is noted.
    fn note_joined(&mut self, chat: &Chat, title: String, departures: u64) -> bool {
        let still = self.departures(&chat.id.0) == departures;
        if still {
            self.note_chat(chat, title);
        }
        still
    }

    /// Whether the user follows thread `key`: by the list, or by Telemost's word since it was fetched.
    fn follows(&self, key: &(String, Timestamp)) -> bool {
        self.followed.contains(key) || self.joined.contains(key)
    }

    /// Forgets the title of a chat the user has left, and its name among the `@channel` mentions.
    fn forget_title(&mut self, chat_id: &str) {
        self.chat_orgs.remove(chat_id);
        if let Some(name) = self.titles.remove(chat_id) {
            // Titles keep a group's emoji as `⚠️ Test`, the channel list its raw name `⚠️|Test`.
            self.channels.retain(|c| mostik_core::group_label(c) != name);
        }
    }
}

/// Live connection: HTTP client, Xiva socket and shared state.
pub struct Live {
    files: StdMutex<FileCache>,
    /// Per-file locks of downloads in progress, so the same file is not fetched twice at once.
    downloads: StdMutex<std::collections::HashMap<String, Arc<Mutex<()>>>>,
    web: WebClient,
    xiva: XivaClient,
    me: UserId,
    /// The session (see [`connection::Session`]) the connection was made for: once it has ended,
    /// nothing is given out over it, also before the connection is taken down.
    session: u64,
    user_agent: String,
    service_id: Option<String>,
    /// The organization's flag for scheduled messages, as the page has it.
    scheduling: Option<bool>,
    shared: Arc<StdMutex<Shared>>,
}

impl Live {
    /// Whose the files of this connection are (see [`files::Owner`]).
    fn owner(&self) -> files::Owner {
        files::Owner::new(&self.me, self.shared.lock().map_or(0, |sh| sh.connection))
    }
}

pub use mostik_ipc::cmd::{NotifyMode, TrayIcon};

/// UI settings the backend needs (from "Preferences" in the UI).
#[derive(Clone)]
pub struct Prefs {
    pub notify: NotifyMode,
    pub preview: bool,
    pub english: bool,
    /// Notification sound, one of [`mostik_core::NOTIFICATION_SOUNDS`].
    pub sound: String,
    /// The tray icon on Linux and Windows (see [`crate::badge`]).
    pub tray_icon: TrayIcon,
    /// Closing the main window hides it to the tray (Linux and Windows).
    pub close_to_tray: bool,
}

impl Default for Prefs {
    fn default() -> Self {
        let english = std::env::var("LANG")
            .map(|l| !l.to_lowercase().starts_with("ru"))
            .unwrap_or(false);
        Self {
            notify: NotifyMode::All,
            preview: true,
            sound: "marimba".into(),
            english,
            tray_icon: if cfg!(target_os = "linux") {
                TrayIcon::White
            } else {
                TrayIcon::App
            },
            close_to_tray: false,
        }
    }
}

/// String in the UI language.
pub fn text(app: &AppHandle, ru: &'static str, en: &'static str) -> &'static str {
    if english(app) { en } else { ru }
}

/// Whether the UI is in English rather than Russian.
pub fn english(app: &AppHandle) -> bool {
    app.try_state::<AppState>()
        .and_then(|s| s.prefs.lock().ok().map(|p| p.english))
        .unwrap_or(false)
}

/// Tray menu items, kept to rename them when the language changes.
pub struct TrayItems {
    pub open: tauri::menu::MenuItem<tauri::Wry>,
    pub quit: tauri::menu::MenuItem<tauri::Wry>,
}

/// Files dropped onto the window: the [`PendingFile`]s to attach.
pub const FILES_EVENT: &str = "mostik://files";
/// Files are dragged over the chat window: where, in logical pixels of the window; `None` when
/// the drag leaves or ends.
pub const DRAG_EVENT: &str = "mostik://drag";

#[derive(Default)]
pub struct AppState {
    pub prefs: StdMutex<Prefs>,
    /// The unread mark on the tray icon, kept to draw it again in another colour.
    pub tray_badge: StdMutex<mostik_core::UnreadBadge>,
    /// Open files or pasted bytes, by the approval returned for each selection.
    selected_files: StdMutex<BTreeMap<String, files::SelectedFile>>,
    /// The attachments the UI may save (see [`files::KnownFiles`]): kept across reconnections, as
    /// the UI keeps the messages it has loaded.
    known_files: StdMutex<files::KnownFiles>,
    /// The calls the UI may join (see [`calls::KnownCalls`]), kept across reconnections as well.
    known_calls: StdMutex<calls::KnownCalls>,
    /// How many attachments are being saved now.
    saving: AtomicUsize,
    /// The saves going on, to stop them.
    saves: StdMutex<files::Saves>,
    /// The uploads of the sendings going on.
    uploads: StdMutex<files::Uploads>,
    live: Mutex<Option<Arc<Live>>>,
    session: Session,
    reconnecting: AtomicBool,
    /// The user does not wait for the pause between the attempts to connect.
    connect_now: tokio::sync::Notify,
    heartbeat_running: AtomicBool,
    /// The main window got the focus (see [`presence::window_focused`]).
    window_focused: tokio::sync::Notify,
    diag_events: Arc<AtomicUsize>,
    pub service: service::State,
    /// What the connection that went down had seen, until a new one is up (see [`notify::Gap`]).
    gap: StdMutex<Option<notify::Gap>>,
    /// The people the snapshots fetched lately (see [`fill_profiles_cached`]).
    profiles: StdMutex<ProfileCache>,
    /// Whether groups are open, as Telemost told (see [`chats::KnownVisibility`]).
    visibility: StdMutex<chats::KnownVisibility>,
    /// Installed plugins, their grants and limits (see [`plugins`]).
    pub plugins: plugins::State,
}

/// Whom a call opened over `live` is of: its account or, for a user Telemost has not named, that
/// connection alone (see [`crate::call::Owner`]).
pub(crate) fn call_owner(live: &Arc<Live>) -> crate::call::Owner {
    if live.me.0 == connection::UNKNOWN_ME {
        let any: Arc<dyn std::any::Any + Send + Sync> = live.clone();
        return crate::call::Owner::Connection(Arc::downgrade(&any));
    }
    crate::call::Owner::Account(live.me.clone())
}

/// The number of the session the backend works for (see [`connection::Session`]) is still `session`.
pub(crate) fn session_goes_on(app: &AppHandle, session: u64) -> bool {
    app.state::<AppState>().session.is_current(session)
}

async fn live(state: &AppState) -> Result<Arc<Live>, String> {
    state
        .live
        .lock()
        .await
        .clone()
        .filter(|l| !l.xiva.is_closed())
        .ok_or_else(|| mostik_ipc::cmd::RECONNECTING.to_owned())
}

/// How long work begun before the connection closed waits for the next one: the first try to connect comes
/// 4 to 6 s after, another one 8 to 12 s after that failed (see `connection::reconnect_pause`).
const RECONNECTION: Duration = Duration::from_secs(30);

/// The connection to finish over what session `session` began over `begun`, which may have closed meanwhile,
/// as during a long upload: the one there is now, waited for a while when there is none.
async fn live_again(state: &AppState, session: u64, begun: &Live) -> Result<Arc<Live>, String> {
    let owner = begun.owner();
    once_connected(|| async {
        let there = state.live.lock().await.clone();
        // The one of a session that has ended is there till it is taken down.
        let of_it = there.as_ref().is_none_or(|l| l.session == session);
        let there = there.map(|l| (l.owner(), l.xiva.is_closed(), l));
        to_finish_over(of_it && state.session.is_current(session), &owner, there)
    })
    .await
}

/// The connection of [`live_again`] out of the one `there` is, with whose it is and whether it has closed.
/// `None`: not yet. An error: never, the session has ended (not `current`) or came back as another account
/// than `owner`.
fn to_finish_over<T>(
    current: bool,
    owner: &files::Owner,
    there: Option<(files::Owner, bool, T)>,
) -> Result<Option<T>, String> {
    match there {
        Some((of, _, _)) if of != *owner => Err(mostik_ipc::cmd::RECONNECTING.to_owned()),
        _ if !current => Err(mostik_ipc::cmd::RECONNECTING.to_owned()),
        Some((_, false, live)) => Ok(Some(live)),
        _ => Ok(None),
    }
}

/// What `look` finds, asked again and again for [`RECONNECTION`] while it finds nothing.
async fn once_connected<T, F: Future<Output = Result<Option<T>, String>>>(look: impl Fn() -> F) -> Result<T, String> {
    let until = tokio::time::Instant::now() + RECONNECTION;
    loop {
        if let Some(found) = look().await? {
            return Ok(found);
        }
        if tokio::time::Instant::now() >= until {
            return Err(mostik_ipc::cmd::RECONNECTING.to_owned());
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// How a message of a sending goes, as the web client sends them: the first as the user chose
/// (without a sound, important), the later ones (the rest of a long text, more files) with no
/// notification and not marked, so one sending does not ring many times.
fn sending_options(options: mostik_ipc::cmd::SendOptions, first: bool) -> (mostik_yandex::wire::Notify, bool) {
    use mostik_yandex::wire;
    match (first, options.silent) {
        (false, _) => (wire::Notify::Silent, false),
        (true, true) => (wire::Notify::Muted, options.important),
        (true, false) => (wire::Notify::Default, options.important),
    }
}

/// Chat the request goes to: the chat itself or the thread chat of message `thread`.
fn target_chat(chat_id: &str, thread: Option<Timestamp>) -> Result<String, String> {
    match thread {
        None => Ok(chat_id.to_owned()),
        Some(ts) => {
            convert::thread_chat_id(chat_id, ts).ok_or_else(|| "Threads are not supported in this chat".to_owned())
        }
    }
}

async fn push(live: &Live, client_message: Value) -> Result<Value, String> {
    push_as(live, &live.user_agent, client_message).await
}

/// [`push`] with `user_agent` in the body of the request.
async fn push_as(live: &Live, user_agent: &str, client_message: Value) -> Result<Value, String> {
    let sub = live
        .xiva
        .wait_subscription(Duration::from_secs(5))
        .await
        .ok_or("Telemost has not issued a subscription yet, try again in a couple of seconds")?;
    let req = PushRequest::new(&sub, user_agent, client_message).with_origin(live.service_id.as_deref());
    let resp = live.xiva.call("push", &req, 20).await.map_err(|e| e.to_string())?;
    rejection(&resp).map_or(Ok(resp), Err)
}

/// Why Telemost refused a push, from its answer: an error status with no message info, or with an
/// empty one, as for a text too big (`{"Status":13,"Details":"message too big: …","MessageInfo":{}}`).
fn rejection(resp: &Value) -> Option<String> {
    let status = resp.get("Status").and_then(Value::as_u64).unwrap_or(0);
    let info = resp.get("MessageInfo");
    let empty = info.and_then(Value::as_object).is_some_and(serde_json::Map::is_empty);
    let refused = (info.is_none() && status != 0) || (empty && status > 1);
    if !refused {
        return None;
    }
    let details = resp.get("Details").and_then(Value::as_str).unwrap_or_default();
    if details.starts_with("message too big") {
        return Some(mostik_ipc::cmd::MESSAGE_TOO_LONG.to_owned());
    }
    let rejected = mostik_ipc::cmd::REQUEST_REJECTED;
    if details.is_empty() {
        eprintln!("{rejected}: {}", shape(resp));
        return Some(rejected.to_owned());
    }
    Some(format!("{rejected}: {details}"))
}

/// The error of an answer `body` of Telemost without `what` was asked for. How the answer looks goes
/// to the log: it says nothing to the user.
fn not_returned(what: &str, body: &Value) -> String {
    let why = format!("{}{what}", mostik_ipc::cmd::NOT_RETURNED);
    eprintln!("{why}: {}", shape(body));
    why
}

/// Sends a client message over the current connection.
pub(crate) async fn push_now(app: &AppHandle, client_message: Value) -> Result<(), String> {
    let live = live(&app.state::<AppState>()).await?;
    push(&live, client_message).await.map(|_| ())
}

/// The person with their photo and name from the directory, when the connection is up.
pub(crate) async fn with_profile(app: &AppHandle, user: User) -> User {
    let mut users = [user];
    if let Ok(live) = live(&app.state::<AppState>()).await {
        fill_profiles(&live.web, &mut users).await;
    }
    let [user] = users;
    user
}

/// Photos, job titles and names from the directory: the history does not always carry
/// `AvatarId`, and `From` may hold only the GUID. Returns how many photos were filled in.
async fn fill_profiles(web: &WebClient, users: &mut [User]) -> usize {
    let guids: Vec<String> = users.iter().map(|u| u.id.0.clone()).collect();
    apply_profiles(users, &fetch_profiles(web, &guids).await.0)
}

/// [`fill_profiles`] for the snapshot of a connection of session `generation`: the people the
/// session's connections fetched in the last [`PROFILE_TTL`] are not fetched again. Telemost
/// drops the connection a few times an hour, and each new one would fetch the same people.
async fn fill_profiles_cached(state: &AppState, generation: u64, web: &WebClient, users: &mut [User]) -> usize {
    let now = std::time::Instant::now();
    let mut known = Vec::new();
    let mut missing = Vec::new();
    if let Ok(mut cache) = state.profiles.lock() {
        if cache.generation != generation {
            *cache = ProfileCache {
                generation,
                ..ProfileCache::default()
            };
        }
        cache.fetched.retain(|_, (at, _)| now.duration_since(*at) < PROFILE_TTL);
        cache.absent.retain(|_, at| now.duration_since(*at) < PROFILE_TTL);
        for u in users.iter() {
            match cache.fetched.get(&u.id.0) {
                Some((_, p)) => known.push(p.clone()),
                None if cache.absent.contains_key(&u.id.0) => {}
                None => missing.push(u.id.0.clone()),
            }
        }
    }
    let (fetched, answered) = fetch_profiles(web, &missing).await;
    if let Ok(mut cache) = state.profiles.lock()
        && cache.generation == generation
    {
        for p in &fetched {
            cache.fetched.insert(p.id.0.clone(), (now, p.clone()));
        }
        for guid in answered.into_iter().filter(|g| !fetched.iter().any(|p| &p.id.0 == g)) {
            cache.absent.insert(guid, now);
        }
    }
    known.extend(fetched);
    apply_profiles(users, &known)
}

/// How long a person's directory record serves the snapshots of later connections.
const PROFILE_TTL: Duration = Duration::from_secs(30 * 60);

/// The directory records the snapshots of session `generation` fetched, with when (see
/// [`fill_profiles_cached`]).
#[derive(Default)]
struct ProfileCache {
    generation: u64,
    fetched: std::collections::HashMap<String, (std::time::Instant, mostik_core::UserProfile)>,
    /// People the directory answered about without a record (a lone one gets a 404): asked
    /// again only after [`PROFILE_TTL`], not at every reconnection.
    absent: std::collections::HashMap<String, std::time::Instant>,
}

/// The directory records of `guids`, a few requests at once, and the GUIDs the directory
/// answered about, with a record or without: a reply with `"status": "ok"`, or the 404 a request
/// for unknown people only gets. Any other failure answers nothing.
async fn fetch_profiles(web: &WebClient, guids: &[String]) -> (Vec<mostik_core::UserProfile>, Vec<String>) {
    let jobs = guids.chunks(convert::PROFILES_PER_REQUEST).map(|chunk| {
        let mut web = web.clone_light();
        async move { (chunk, web.rpc("get_users_data", json!({ "guids": chunk })).await) }
    });
    let mut profiles = Vec::new();
    let mut answered = Vec::new();
    for (chunk, result) in futures_util::future::join_all(jobs).await {
        match result {
            Ok(v) if v.get("status").and_then(Value::as_str) == Some("ok") => profiles.extend(convert::profiles(&v)),
            Ok(v) => {
                profiles.extend(convert::profiles(&v));
                continue;
            }
            Err(WebError::NotFound { .. }) => {}
            Err(_) => continue,
        }
        answered.extend(chunk.iter().cloned());
    }
    (profiles, answered)
}

/// Fills in what `users` lack from their directory records. Returns how many photos were filled in.
fn apply_profiles(users: &mut [User], profiles: &[mostik_core::UserProfile]) -> usize {
    let mut filled = 0;
    for p in profiles {
        if let Some(u) = users.iter_mut().find(|u| u.id == p.id) {
            if u.avatar.is_none() && p.avatar.is_some() {
                u.avatar = p.avatar.clone();
                filled += 1;
            }
            if u.title.is_none() {
                u.title = p.position.clone();
            }
            if !p.display_name.is_empty() && !u.has_name() {
                u.display_name = p.display_name.clone();
            }
        }
    }
    filled
}

/// An API error for the UI: a busy or unreachable Telemost gets a plain explanation.
fn web_error(app: &AppHandle, e: WebError) -> String {
    if e.is_transient() {
        text(
            app,
            "Телемост не отвечает, попробуйте ещё раз чуть позже",
            "Telemost isn't responding, try again in a moment",
        )
        .to_owned()
    } else {
        e.to_string()
    }
}

/// HTTP RPC call `method` that must succeed: a network error and a refusal are both errors.
async fn rpc(live: &Live, method: &str, params: Value) -> Result<Value, String> {
    let v = live
        .web
        .clone_light()
        .rpc(method, params)
        .await
        .map_err(|e| e.to_string())?;
    rpc_ok(&v)?;
    Ok(v)
}

fn rpc_ok(v: &Value) -> Result<(), String> {
    if v.get("status").and_then(Value::as_str) == Some("ok") {
        Ok(())
    } else {
        let code = v.pointer("/data/code").and_then(Value::as_str).unwrap_or("?");
        let text = v.pointer("/data/text").and_then(Value::as_str).unwrap_or("");
        // Said in the interface's words as a refusal, Telemost's own after it.
        Err(format!("{}: {code} {text}", mostik_ipc::cmd::REQUEST_REJECTED)
            .trim()
            .to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A chat read on another device while its messages wait for it to be fetched: the latest mark is kept,
    /// and only for a chat that is waited for.
    #[test]
    fn marks_read_while_a_chat_is_fetched() {
        let mut sh = Shared::default();
        let a = ChatId("a".into());
        sh.read_held(&a, None, (20, 2));
        assert!(sh.read_while_pending.is_empty());
        sh.pending.insert("a".into(), vec![]);
        sh.read_held(&a, None, (20, 2));
        sh.read_held(&a, None, (10, 1));
        sh.read_held(&a, Some(5), (30, 3));
        assert_eq!(sh.read_while_pending.get(&("a".into(), None)), Some(&(20, 2)));
        assert_eq!(sh.read_while_pending.get(&("a".into(), Some(5))), Some(&(30, 3)));
        sh.pending.clear();
        sh.read_held(&ChatId("b".into()), None, (1, 1));
        assert!(sh.read_while_pending.is_empty());
    }

    #[test]
    fn a_read_marker_reads_what_is_not_after_it() {
        assert!(reaches((100, 5), (100, 5)));
        assert!(!reaches((90, 4), (100, 5)));
        // By the numbers where both have one.
        assert!(!reaches((0, 4), (100, 5)));
        assert!(reaches((0, 5), (100, 5)));
        // By the times where one has none.
        assert!(!reaches((90, 0), (100, 5)));
        assert!(reaches((100, 5), (100, 0)));
        // One that does not say how far.
        assert!(reaches((0, 0), (100, 5)));
    }

    /// A message without a number does not move the read marker, but counts as received.
    #[test]
    fn a_message_without_a_number_is_received_all_the_same() {
        let mut sh = Shared::default();
        sh.advance_last("c".into(), (10, 1));
        sh.advance_last("c".into(), (20, 0));
        assert_eq!((sh.last["c"], sh.received["c"]), ((10, 1), 20));
        sh.advance_last("c".into(), (15, 2));
        assert_eq!((sh.last["c"], sh.received["c"]), ((15, 2), 20));
        sh.forget_chat("c");
        assert!(!sh.received.contains_key("c"));
    }

    /// A chat left while it was being fetched does not come back; added again meanwhile, it comes with
    /// its own fetch and the events held for that one.
    #[test]
    fn a_fetch_from_before_the_user_left_brings_no_chat() {
        let mut sh = Shared::default();
        sh.pending.insert("c".into(), vec![]);
        let first = sh.departures("c");
        sh.forget_chat("c");
        assert_eq!(sh.take_pending("c", first), None);
        let online = LiveEvent::Connection { online: true };
        sh.pending.insert("c".into(), vec![online.clone()]);
        let second = sh.departures("c");
        assert_eq!(sh.take_pending("c", first), None);
        assert_eq!(sh.take_pending("c", second), Some(vec![online]));
        assert_eq!(sh.take_pending("c", second), None);
    }

    /// A chat joined is not noted when the user has left it while joining: the answer is old.
    #[test]
    fn a_chat_left_while_joining_is_not_noted() {
        let mut sh = Shared::default();
        let chat = Chat::new(ChatId("0/0/c".into()), ChatKind::Group { public: true });
        let asked = sh.departures("0/0/c");
        sh.forget_chat("0/0/c");
        assert!(!sh.note_joined(&chat, "c".into(), asked));
        assert!(!sh.titles.contains_key("0/0/c"));
        assert!(sh.note_joined(&chat, "c".into(), sh.departures("0/0/c")));
        assert_eq!(sh.titles.get("0/0/c").map(String::as_str), Some("c"));
    }

    /// A late history page does not take the read marker back from a message that came meanwhile,
    /// and the marker's time and number stay those of one message.
    #[test]
    fn the_read_marker_position_only_moves_forward() {
        let mut sh = Shared::default();
        let at = |sh: &Shared| sh.last.get("c").copied();
        sh.advance_last("c".into(), (200, 20));
        // History through an earlier message, asked for before it came.
        sh.advance_last("c".into(), (100, 10));
        assert_eq!(at(&sh), Some((200, 20)));
        // A record without a number, or one numbered lower, leaves it.
        sh.advance_last("c".into(), (300, 0));
        sh.advance_last("c".into(), (300, 19));
        assert_eq!(at(&sh), Some((200, 20)));
        sh.advance_last("c".into(), (300, 21));
        assert_eq!(at(&sh), Some((300, 21)));
    }

    /// The first message of a sending goes as the user chose, the rest quietly and unmarked.
    #[test]
    fn only_the_first_message_of_a_sending_carries_its_options() {
        use mostik_ipc::cmd::SendOptions;
        use mostik_yandex::wire::Notify;
        let both = SendOptions {
            silent: true,
            important: true,
            follows: false,
        };
        assert_eq!(sending_options(both, true), (Notify::Muted, true));
        assert_eq!(sending_options(both, false), (Notify::Silent, false));
        assert_eq!(sending_options(SendOptions::default(), true), (Notify::Default, false));
        assert_eq!(sending_options(SendOptions::default(), false), (Notify::Silent, false));
    }

    /// A text too big comes back with an error status and an empty message info: the send fails
    /// with the known phrase, not with a missing message time. A sent message passes.
    #[test]
    fn a_push_refused_as_too_big_fails() {
        let too_big = json!({"Status": 13, "Details": "message too big: 100476", "MessageInfo": {}});
        assert_eq!(rejection(&too_big).as_deref(), Some(mostik_ipc::cmd::MESSAGE_TOO_LONG));
        let other = json!({"Status": 13, "Details": "no rights", "MessageInfo": {}});
        assert_eq!(
            rejection(&other).as_deref(),
            Some("Telemost rejected the request: no rights")
        );
        let sent = json!({"Status": 1, "MessageInfo": {"TimestampMcs": 1, "SeqNo": 2}});
        assert_eq!(rejection(&sent), None);
        // Without Telemost's own words: not how its answer looks.
        assert_eq!(
            rejection(&json!({"Status": 13})).as_deref(),
            Some(mostik_ipc::cmd::REQUEST_REJECTED)
        );
    }

    /// A long upload is finished over the connection there is after it, not over the one it began over; never
    /// over one of another session or account.
    #[test]
    fn work_goes_on_over_the_next_connection_of_the_same_account() {
        let owner = |n: u8, connection| {
            files::Owner::new(&UserId(format!("00000000-0000-4000-8000-00000000000{n}")), connection)
        };
        let (me, other) = (owner(1, 1), owner(2, 2));
        let open = |of: files::Owner| Some((of, false, "next"));
        assert_eq!(to_finish_over(true, &me, open(owner(1, 2))), Ok(Some("next")));
        // Closed and not made again yet.
        assert_eq!(to_finish_over(true, &me, Some((me.clone(), true, "closed"))), Ok(None));
        assert_eq!(to_finish_over::<()>(true, &me, None), Ok(None));
        assert!(to_finish_over(true, &me, open(other)).is_err());
        assert!(to_finish_over(false, &me, open(me.clone())).is_err());
        assert!(to_finish_over::<()>(false, &me, None).is_err());
        // Two connections of a user Telemost has not named may be two people.
        let unnamed = |n| files::Owner::new(&UserId(connection::UNKNOWN_ME.into()), n);
        assert!(to_finish_over(true, &unnamed(1), open(unnamed(2))).is_err());
        assert_eq!(to_finish_over(true, &unnamed(1), open(unnamed(1))), Ok(Some("next")));
    }

    #[tokio::test(start_paused = true)]
    async fn a_reconnection_is_waited_for_a_while() {
        let started = tokio::time::Instant::now();
        let back = || async { Ok((started.elapsed() > Duration::from_secs(8)).then_some("live")) };
        assert_eq!(once_connected(back).await, Ok("live"));
        assert!(started.elapsed() < Duration::from_secs(9));

        let started = tokio::time::Instant::now();
        let never = || async { Ok(None::<()>) };
        assert_eq!(
            once_connected(never).await,
            Err(mostik_ipc::cmd::RECONNECTING.to_owned())
        );
        assert!(started.elapsed() >= RECONNECTION);

        let started = tokio::time::Instant::now();
        let ended = || async { Err::<Option<()>, _>("ended".to_owned()) };
        assert_eq!(once_connected(ended).await, Err("ended".to_owned()));
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    /// The UI knows these errors by their words (see `mostik_ipc::cmd`).
    #[test]
    fn errors_of_the_connection_read_as_the_ui_expects() {
        use mostik_ipc::cmd;
        use mostik_yandex::web::WebError;
        use mostik_yandex::xiva_client::XivaError;
        assert_eq!(XivaError::Closed.to_string(), cmd::CONNECTION_CLOSED);
        let timeout = XivaError::Timeout("push".into(), 20).to_string();
        assert!(timeout.starts_with(cmd::NO_ANSWER), "{timeout}");
        let down = WebError::Unavailable {
            method: "get_chats_info".into(),
            status: 500,
        };
        assert_eq!(down.to_string(), format!("get_chats_info: {}500)", cmd::NOT_RESPONDING));
        assert_eq!(WebError::Stalled.to_string(), cmd::DOWNLOAD_STALLED);
        assert_eq!(WebError::Unauthorized.to_string(), cmd::SESSION_EXPIRED);
        let refused = WebError::BadResponse("file: HTTP 404 Not Found".into());
        assert_eq!(
            refused.to_string(),
            format!("{}file: HTTP 404 Not Found", cmd::BAD_RESPONSE)
        );
        let network = WebError::from(reqwest::Proxy::all("http://").unwrap_err()).to_string();
        assert!(network.starts_with(cmd::NETWORK), "{network}");
        let body = json!({"Details": "secret"});
        assert_eq!(
            not_returned("the history", &body),
            "Telemost did not return the history"
        );
    }

    /// Two fetches of a new direct chat may end in any order: a later one that did not learn the
    /// name leaves the name the other one recorded.
    #[test]
    fn a_stand_in_title_does_not_replace_a_name() {
        let chat = Chat::new(
            ChatId("u0_u1".into()),
            ChatKind::Direct {
                peer: UserId("u1".into()),
            },
        );
        let mut sh = Shared::default();
        sh.note_chat(&chat, String::new());
        assert_eq!(sh.titles["u0_u1"], "");
        sh.note_chat(&chat, "Ann".into());
        sh.note_chat(&chat, mostik_core::UNKNOWN_USER.into());
        sh.note_chat(&chat, String::new());
        assert_eq!(sh.titles["u0_u1"], "Ann");
        sh.note_chat(&chat, "Anna".into());
        assert_eq!(sh.titles["u0_u1"], "Anna");
    }
}
