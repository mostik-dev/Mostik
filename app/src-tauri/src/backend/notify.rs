//! Notifications: which messages notify, mentions of the user, the notification itself with its
//! icon and sound.

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::sync::{LazyLock, Mutex as StdMutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use mostik_core::event::Alert;
use mostik_core::{Chat, ChatId, FollowedThread, Message, NotifyLevel, Timestamp, User, UserId};
use mostik_ipc::cmd::{self, Args, Out, SoundArgs};
use mostik_yandex::clock;
use tauri::async_runtime::JoinHandle;
use tauri::{AppHandle, Manager};
use tokio::sync::mpsc::UnboundedSender;
use tokio::time::Instant;

use super::{AppState, Mark, NotifyMode, Shared, text};

use board::Board;

mod board;
mod worker;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;

/// A notification as it shows.
struct Notice {
    title: String,
    body: String,
    /// Sound `id` of the preferences, or `none` for a quiet notification.
    sound: String,
    /// Data delivered back on notification activation (`chat`, `ts`, `thread`, `plugin`).
    extra: serde_json::Map<String, serde_json::Value>,
    /// What it is of ([`conversation`], a plugin's chat, the example): the next one of the same takes its place.
    conversation: String,
}

/// The sound of a new message in the system, by the name its notifications know it by.
const SYSTEM_SOUND_NAME: &str = if cfg!(target_os = "windows") {
    "Default"
} else if cfg!(target_os = "macos") {
    "NSUserNotificationDefaultSoundName"
} else {
    // Of the freedesktop sound naming specification: each sound theme has its own.
    "message-new-instant"
};

/// Sound `id` of the preferences by the name the system knows it by, if the system is the one to play it, or not
/// to, as in "Do not disturb": its own sound, and on macOS Mostik's too, from the app's bundle.
fn system_plays(id: &str) -> Option<String> {
    match id {
        mostik_core::SYSTEM_SOUND => Some(SYSTEM_SOUND_NAME.to_owned()),
        _ if cfg!(target_os = "macos") => crate::sound::bundled(id),
        _ => None,
    }
}

/// How long a notification waits for its sender photo before showing with the app icon instead.
const FETCH_WAIT: Duration = Duration::from_millis(1200);

/// A notification of a message in its turn to show.
struct Queued {
    app: AppHandle,
    notice: Notice,
    /// The message.
    at: Mark,
    /// The sender's photo on its way, and how long the notification waits for it.
    photo: Option<(JoinHandle<Option<String>>, Instant)>,
    /// The session the message came in (`Shared::session`).
    session: u64,
}

static QUEUE: OnceLock<UnboundedSender<Queued>> = OnceLock::new();

static BOARD: LazyLock<StdMutex<Board>> = LazyLock::new(StdMutex::default);

fn board() -> MutexGuard<'static, Board> {
    BOARD.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Shows the notification of message `at` that came in `session`, with the photo `avatar` of its sender. They show
/// in the order they came: while one waits for its photo, the next does not overtake it. The photos are fetched
/// at once and each waits from its own message on, so that many together take no longer than one.
fn show_message(app: &AppHandle, notice: Notice, at: Mark, avatar: Option<String>, session: u64) -> Result<(), String> {
    let queue = QUEUE.get_or_init(|| {
        let (queue, mut waiting) = tokio::sync::mpsc::unbounded_channel::<Queued>();
        tauri::async_runtime::spawn(async move {
            while let Some(queued) = waiting.recv().await {
                deliver(queued).await;
            }
        });
        queue
    });
    let photo = avatar.map(|id| {
        let app = app.clone();
        // On its own: a photo too late for this notification is there for the next one.
        let fetch = tauri::async_runtime::spawn(async move { super::avatars::path(&app, &id, session).await });
        (fetch, Instant::now() + FETCH_WAIT)
    });
    board().wait(&notice.conversation, at);
    let queued = Queued {
        app: app.clone(),
        notice,
        at,
        photo,
        session,
    };
    queue.send(queued).map_err(|_| "the queue is closed".to_owned())
}

async fn deliver(queued: Queued) {
    let Queued {
        app,
        notice,
        at,
        photo,
        session,
    } = queued;
    let image_path = match photo {
        Some((fetch, until)) => photo_in_time(async { fetch.await.ok().flatten() }, until).await,
        None => None,
    };
    let wanted = still_wanted(&app, session);
    // Held until the worker has it: a read that comes meanwhile closes it after that.
    let mut board = board();
    if !board.take(&notice.conversation, at) || !wanted {
        return;
    }
    let conversation = notice.conversation.clone();
    match worker::show(&app, notice, image_path) {
        Ok(()) => board.show(conversation, at),
        Err(e) => eprintln!("notification not shown: {e}"),
    }
}

/// The photo `fetch` gives by `until`: one that is there already is taken even later than that.
async fn photo_in_time(fetch: impl Future<Output = Option<String>>, until: Instant) -> Option<String> {
    tokio::time::timeout_at(until, fetch).await.ok().flatten()
}

/// Whether a message of `session` still notifies after the wait for its photo: the user has not signed out, turned
/// notifications off or come back to the window meanwhile.
fn still_wanted(app: &AppHandle, session: u64) -> bool {
    let on = app
        .state::<AppState>()
        .prefs
        .lock()
        .is_ok_and(|p| p.notify != NotifyMode::Nothing);
    on && super::session_goes_on(app, session) && !in_focus(app)
}

/// Whether the user is in the main window.
fn in_focus(app: &AppHandle) -> bool {
    app.get_webview_window("main")
        .and_then(|w| w.is_focused().ok())
        .unwrap_or(false)
}

/// A conversation whose notifications take each other's place: chat `chat`, or the thread of its message `thread`.
fn conversation(chat: &str, thread: Option<Timestamp>) -> String {
    match thread {
        Some(parent) => format!("thread:{chat}:{parent}"),
        None => format!("chat:{chat}"),
    }
}

/// The user has read `conversation` up to `mark`: its notification closes if its message is among those.
fn read(conversation: String, mark: Mark) {
    let mut board = board();
    if board.read(&conversation, mark) {
        worker::close(conversation);
    }
}

/// The user has read chat `chat_id` up to message `seq` of time `ts`, here or on another device.
pub(super) fn dismiss_read_chat(chat_id: &str, ts: Timestamp, seq: u64) {
    read(conversation(chat_id, None), (ts, seq));
}

/// The user has read the thread of message `parent` of chat `chat_id` up to reply `seq` of time `ts`.
pub(super) fn dismiss_read_thread(chat_id: &str, parent: Timestamp, ts: Timestamp, seq: u64) {
    read(conversation(chat_id, Some(parent)), (ts, seq));
}

/// The chats came afresh: some may have been read on another device while there was no connection.
pub(super) fn sync_read_chats(chats: &[Chat]) {
    for chat in chats {
        let last = (chat.last_ts, chat.last_seq);
        if let Some((ts, seq)) = read_to(chat.unread, last, (chat.seen_ts, chat.seen_seq)) {
            dismiss_read_chat(&chat.id.0, ts, seq);
        }
    }
}

/// The same of the followed threads.
pub(super) fn sync_read_threads(threads: &[FollowedThread]) {
    for thread in threads {
        let last = (thread.last_ts, thread.last_seq);
        if let Some((ts, seq)) = read_to(thread.unread, last, (thread.seen_ts, thread.seen_seq)) {
            dismiss_read_thread(&thread.parent.chat_id.0, thread.parent.ts, ts, seq);
        }
    }
}

/// How far a chat or thread of a list is read: to its `last` message if none is unread, else to where the list says it
/// was `seen`. None if nothing of it is: a marker that says nothing would read it all.
fn read_to(unread: u32, last: Mark, (seen_ts, seen_seq): (Timestamp, Option<u64>)) -> Option<Mark> {
    let mark = match unread {
        0 => last,
        _ => (seen_ts, seen_seq.unwrap_or(0)),
    };
    (mark != (0, 0)).then_some(mark)
}

/// Runs `f` with the people, public chats and ids `@` can point at.
pub(super) fn with_names<R>(sh: &Shared, f: impl FnOnce(&mostik_core::markup::Mentionable) -> R) -> R {
    let people: Vec<&str> = sh.names.values().map(String::as_str).collect();
    let channels: Vec<&str> = sh.channels.iter().map(String::as_str).collect();
    let ids: Vec<(&str, &str)> = sh.names.iter().map(|(i, n)| (i.as_str(), n.as_str())).collect();
    f(&mostik_core::markup::Mentionable {
        people: &people,
        channels: &channels,
        ids: &ids,
    })
}

/// Whether message `m` mentions the user: by id, by name or with `@all`.
pub(super) fn mentions_me(sh: &Shared, m: &Message) -> bool {
    m.text.contains('@')
        && sh.me.as_ref().is_some_and(|me| {
            let me = mostik_core::markup::Me {
                id: &me.0,
                name: sh.names.get(&me.0).map_or("", String::as_str),
            };
            with_names(sh, |names| mostik_core::markup::mentions_me(&m.text, names, me))
        })
}

/// How long a connection may have been dead before Mostik noticed it: Xiva pings once a minute,
/// a connection silent for one and a half of that is dropped, checked every 10 s; a reset
/// comes with the next heartbeat, half a minute apart.
const NOTICED_LATE_MCS: Timestamp = 3 * 60 * 1_000_000;

/// What a connection that went down had seen: the last message of each chat (`Shared::last`)
/// and when it was found closed. Pushes are lost while a connection is dead and until the next
/// one is up, and their messages come with its chat list instead, which notifies of nothing:
/// [`missed`] finds them there. Telemost drops the connection now and then, in storms on a
/// shaky network.
///
/// It also hands the next connection what it knew of the threads (`Shared::followed` and
/// `Shared::not_followed`): without that, the first reply after each reconnection in a thread
/// the user does not follow fetched the thread list again, a few times an hour.
#[derive(Default)]
pub(super) struct Gap {
    pub generation: u64,
    /// The account the connection was of (`Shared::me`): what it saw says nothing of another.
    pub me: Option<UserId>,
    pub since: Timestamp,
    pub last: BTreeMap<String, (Timestamp, u64)>,
    /// `Shared::received`: what came without a number was seen too.
    pub received: BTreeMap<String, Timestamp>,
    pub followed: BTreeSet<(String, Timestamp)>,
    pub not_followed: BTreeSet<(String, Timestamp)>,
}

impl Gap {
    /// Whether what the connection before saw carries over to a connection of account `me` in
    /// session `generation`: the same session and the same account, known to be.
    pub(super) fn carries_to(&self, generation: u64, me: Option<&UserId>) -> bool {
        self.generation == generation && self.me.is_some() && self.me.as_ref() == me
    }

    /// Whether the connection before saw a message of chat `chat` as late as `ts`.
    pub(super) fn saw(&self, chat: &ChatId, ts: Timestamp) -> bool {
        let numbered = self.last.get(&chat.0).map_or(0, |l| l.0);
        ts <= self.received.get(&chat.0).copied().unwrap_or(0).max(numbered)
    }
}

/// The messages to notify of after a reconnection: the last message of each chat in the new chat
/// list (`messages`, one per chat) that the connection before had not seen, sent by someone else
/// at most a few minutes before the drop was noticed, in a chat still unread (not read
/// meanwhile on another device). "Seen" counts the messages without a number too
/// (`Gap::received`): one of them changed later (edited, marked important or not) is no news,
/// while a message sent during the drop is news even if edited since. Thread replies and notes
/// about the chat are left out, as in [`notify`]; whether each notifies is up to it.
pub(super) fn missed(
    gap: &Gap,
    chats: &[Chat],
    messages: &[Message],
    alerts: &BTreeMap<(String, Timestamp), Alert>,
    me: Option<&UserId>,
) -> Vec<(Message, Alert)> {
    let unread = |chat: &ChatId| chats.iter().any(|c| &c.id == chat && c.unread > 0);
    let mut out: Vec<(Message, Alert)> = Vec::new();
    for m in messages {
        if gap.saw(&m.chat_id, m.ts)
            || m.ts.saturating_add(NOTICED_LATE_MCS) < gap.since
            || m.thread_parent.is_some()
            || m.is_note()
            || me == Some(&m.author)
            || !unread(&m.chat_id)
        {
            continue;
        }
        let alert = alerts.get(&(m.chat_id.0.clone(), m.ts)).copied().unwrap_or_default();
        match out.iter_mut().find(|(o, _)| o.chat_id == m.chat_id) {
            Some(o) if o.0.ts < m.ts => *o = (m.clone(), alert),
            Some(_) => {}
            None => out.push((m.clone(), alert)),
        }
    }
    out.sort_by_key(|(m, _)| m.ts);
    out
}

/// Whether notifications are paused now.
fn paused(sh: &Shared) -> bool {
    sh.paused.is_some_and(|p| p.active_at(clock::now_mcs()))
}

/// Whether a call ringing in `m`'s chat may ring: not in "Do not disturb", not in a chat that
/// notifies about nothing, not with notifications off. Unlike messages, a call rings even when
/// the window is in focus, as in Slack.
pub(super) fn may_ring(app: &AppHandle, shared: &StdMutex<Shared>, m: &Message) -> bool {
    let Ok(sh) = shared.lock() else { return false };
    if !sh.ready
        || sh.me.as_ref() == Some(&m.author)
        || paused(&sh)
        || sh.muted.get(&m.chat_id.0) == Some(&NotifyLevel::Nothing)
    {
        return false;
    }
    let state = app.state::<AppState>();
    state.prefs.lock().is_ok_and(|p| p.notify != NotifyMode::Nothing)
}

/// A reply must pass the mute settings of both the thread and its parent. What mentions the user, `@all`
/// too, gets through a mentions-only mute of the chat, as it counts there ([`Chat::counted_mentions`]);
/// through that of a thread only a personal mention confirmed by Telemost, as in the count of "Threads".
///
/// [`Chat::counted_mentions`]: mostik_core::Chat::counted_mentions
fn mute_allows(sh: &Shared, m: &Message) -> bool {
    let level = |id: &ChatId| sh.muted.get(&id.0).copied().unwrap_or(NotifyLevel::All);
    let chat = match level(&m.chat_id) {
        NotifyLevel::Mentions => m.personal_mention || mentions_me(sh, m),
        level => level.allows(m.personal_mention),
    };
    chat && m.thread_parent.and_then(|ts| m.chat_id.thread_id(ts)).is_none_or(|id| {
        level(&id).allows(m.personal_mention) && (m.personal_mention || !sh.muted_threads.contains(&id))
    })
}

/// Message `m` came, as a new one or a change: the read marker may go to it. A thread reply lives
/// in the thread chat: its time and number mean nothing in the parent chat. A ringing call is not
/// a message in the chat: the read marker cannot point at it.
pub(super) fn note_last(sh: &mut Shared, m: &Message) {
    if m.thread_parent.is_none() && !m.is_ringing() {
        sh.advance_last(m.chat_id.0.clone(), (m.ts, m.seq_no));
    }
}

/// Whether message `m` notifies of nothing whatever the preferences and the window: before the
/// connection is ready, the user's own, the end of a call, a note about the chat, sent silently,
/// muted or paused. An edit of a message is no news, but [`notify`] is not told of edits: a pushed
/// change stops at `notify_pushed`, and one found after a reconnection is news by [`missed`].
fn quiet(sh: &Shared, m: &Message, alert: Alert) -> bool {
    // Only the start of a call notifies; "the call ended" and changes of the chat are just lines in it.
    let ended = matches!(m.call, Some(mostik_core::CallNote::Ended { .. }));
    !sh.ready
        || sh.me.as_ref() == Some(&m.author)
        || ended
        || m.system.is_some()
        || alert == Alert::Silent
        || !mute_allows(sh, m)
        || paused(sh)
}

/// The sender's photo: from the message's author when pushed with one, else the one remembered
/// for that person on this connection.
fn sender_avatar(shared: &Shared, author: Option<&User>, author_id: &UserId) -> Option<String> {
    author
        .and_then(|a| a.avatar.clone())
        .or_else(|| shared.avatars.get(&author_id.0).cloned())
}

/// Notifies of message `m`, unless something says not to; with a sound unless its sender asked for
/// none (`alert`).
pub(super) fn notify(app: &AppHandle, shared: &StdMutex<Shared>, m: &Message, author: Option<&User>, alert: Alert) {
    let Ok(mut sh) = shared.lock() else { return };
    note_last(&mut sh, m);
    if quiet(&sh, m, alert) {
        return;
    }
    let prefs = app
        .state::<AppState>()
        .prefs
        .lock()
        .map(|p| p.clone())
        .unwrap_or_default();
    let direct = m.chat_id.is_personal();
    // Only "direct and mentions" needs to know about mentions.
    let mentioned = || m.personal_mention || mentions_me(&sh, m);
    match prefs.notify {
        NotifyMode::Nothing => return,
        NotifyMode::Direct if !direct && !mentioned() => return,
        _ => {}
    }
    let who = author
        .map(|a| a.display_name.clone())
        .or_else(|| sh.names.get(&m.author.0).cloned())
        .unwrap_or_else(|| text(app, "Новое сообщение", "New message").into());
    let title = match sh.titles.get(&m.chat_id.0) {
        Some(chat) if chat != &who => format!("{who} · {chat}"),
        _ => who,
    };
    let voice = m.media.as_ref().and_then(mostik_core::Media::voice);
    let body: String = if m.call.is_some() {
        text(app, "📞 Начался созвон", "📞 A call started").to_owned()
    } else if matches!(m.media, Some(mostik_core::Media::Sticker(_))) {
        text(app, "Стикер", "Sticker").to_owned()
    } else if let Some(v) = voice.filter(|_| m.text.is_empty()) {
        match prefs.preview && v.recognized && !v.text.is_empty() {
            true => format!("🎤 {}", v.text.chars().take(200).collect::<String>()),
            false => text(app, "🎤 Голосовое сообщение", "🎤 Voice message").to_owned(),
        }
    } else if prefs.preview {
        with_names(&sh, |names| mostik_core::markup::plain(&m.text, names))
            .chars()
            .take(200)
            .collect()
    } else {
        text(app, "Новое сообщение", "New message").to_owned()
    };
    let avatar = sender_avatar(&sh, author, &m.author);
    let session = sh.session;
    // What is asked of the window and the system may take a while: the other pushes do not wait for it.
    drop(sh);
    if in_focus(app) {
        return;
    }
    let body = if body.is_empty() && !m.attachments.is_empty() {
        text(app, "📎 Вложение", "📎 Attachment").to_owned()
    } else {
        body
    };
    // A click on the notification opens this message (see `notification_tapped`).
    let mut extra = serde_json::Map::new();
    extra.insert("chat".into(), serde_json::Value::from(m.chat_id.0.clone()));
    extra.insert("ts".into(), serde_json::Value::from(m.ts));
    if let Some(parent) = m.thread_parent {
        extra.insert("thread".into(), serde_json::Value::from(parent));
    }
    let sound = if alert == Alert::Quiet {
        "none".to_owned()
    } else {
        prefs.sound.clone()
    };
    let notice = Notice {
        title,
        body: as_text(body),
        sound,
        extra,
        conversation: conversation(&m.chat_id.0, m.thread_parent),
    };
    if let Err(e) = show_message(app, notice, (m.ts, m.seq_no), avatar, session) {
        eprintln!("notification not shown: {e}");
    }
}

/// Notifies of a new message `said` of plugin `plugin`'s own chat (the plugin named `name`), unless
/// notifications are off or paused, or the window is in focus, or `still` gives nothing as it is shown: what it
/// gives holds the account while the notification shows (it may have changed while this waited). A click opens
/// that chat.
pub(super) fn notify_plugin<Held>(
    app: &AppHandle,
    shared: &StdMutex<Shared>,
    (plugin, name, said): (&str, &str, &str),
    still: impl FnOnce() -> Option<Held>,
) {
    let Ok(sh) = shared.lock() else { return };
    if !sh.ready || paused(&sh) {
        return;
    }
    drop(sh);
    let prefs = app
        .state::<AppState>()
        .prefs
        .lock()
        .map(|p| p.clone())
        .unwrap_or_default();
    if prefs.notify == NotifyMode::Nothing {
        return;
    }
    if in_focus(app) {
        return;
    }
    let body: String = match prefs.preview {
        true => said.chars().take(200).collect(),
        false => text(app, "Новое сообщение", "New message").to_owned(),
    };
    let mut extra = serde_json::Map::new();
    extra.insert("plugin".into(), serde_json::Value::from(plugin));
    let notice = Notice {
        title: name.to_owned(),
        body: as_text(body),
        sound: prefs.sound.clone(),
        extra,
        conversation: format!("plugin:{plugin}"),
    };
    let Some(held) = still() else { return };
    // Past the queue of the messages: what `still` holds is held until it shows.
    if let Err(e) = worker::show(app, notice, None) {
        eprintln!("notification not shown: {e}");
    }
    drop(held);
}

/// `body` shown as written. A Linux notification server reads a body as markup: KDE draws `<a href>` in a message as
/// a link that opens the browser at once, past the address shown and past a plugin's right to open links.
fn as_text(body: String) -> String {
    if cfg!(target_os = "linux") {
        body.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
    } else {
        body
    }
}

/// Icon of the notifications, as a file path. Without one notify-rust gives the name of the
/// executable as the icon, which no icon theme has, and Plasma draws a broken image next to the
/// text. The app icon is written to the cache once per run.
#[cfg(target_os = "linux")]
fn notification_icon(app: &AppHandle) -> Option<String> {
    static PATH: OnceLock<Option<String>> = OnceLock::new();
    PATH.get_or_init(|| {
        const ICON: &[u8] = include_bytes!("../../icons/128x128@2x.png");
        let dir = app.path().app_cache_dir().ok()?;
        let path = dir.join("notification-icon.png");
        if std::fs::read(&path).ok().as_deref() != Some(ICON) {
            crate::folders::make(&dir).ok()?;
            std::fs::write(&path, ICON).ok()?;
        }
        path.to_str().map(str::to_owned)
    })
    .clone()
}

/// Shows an example of a notification with the sound just chosen in the preferences.
#[tauri::command]
pub async fn test_notification(
    app: AppHandle,
    args: Args<cmd::TestNotification>,
) -> Result<Out<cmd::TestNotification>, String> {
    let SoundArgs { id } = args;
    crate::sound::let_next();
    let notice = Notice {
        title: text(&app, "Мостик", "Mostik").to_owned(),
        body: text(
            &app,
            "Так выглядит уведомление о новом сообщении.",
            "This is what a new message notification looks like.",
        )
        .to_owned(),
        sound: id,
        extra: serde_json::Map::new(),
        conversation: "example".to_owned(),
    };
    worker::show_and_wait(&app, notice).await.map_err(|e| {
        format!(
            "{}: {e}",
            text(
                &app,
                "система не показала уведомление",
                "the system didn't show the notification"
            )
        )
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use mostik_core::ChatKind;

    const MIN: Timestamp = 60 * 1_000_000;

    #[cfg(target_os = "linux")]
    #[test]
    fn a_body_is_no_markup() {
        assert_eq!(
            as_text("<a href=\"https://x\">a & b</a>".into()),
            "&lt;a href=\"https://x\"&gt;a &amp; b&lt;/a&gt;"
        );
    }

    /// The author's fresh photo wins, then the one remembered for them on this connection.
    #[test]
    fn the_author_photo_wins_over_the_remembered_one() {
        let mut sh = Shared::default();
        sh.avatars.insert("anna".into(), "remembered".into());
        let mut fresh = User::named(UserId("anna".into()), "Anna");
        fresh.avatar = Some("fresh".into());
        assert_eq!(sender_avatar(&sh, Some(&fresh), &fresh.id).as_deref(), Some("fresh"));
        let without = User::named(UserId("anna".into()), "Anna");
        assert_eq!(
            sender_avatar(&sh, Some(&without), &without.id).as_deref(),
            Some("remembered")
        );
        assert_eq!(sender_avatar(&sh, None, &without.id).as_deref(), Some("remembered"));
        let stranger = UserId("boris".into());
        assert_eq!(sender_avatar(&sh, None, &stranger), None);
    }

    /// A photo slower than the wait leaves its notification without one, and comes for the next one all the same.
    #[tokio::test(start_paused = true)]
    async fn a_slow_photo_is_not_waited_for_but_is_kept() {
        let begun = Instant::now();
        let until = begun + FETCH_WAIT;
        let (came, mut kept) = tokio::sync::oneshot::channel();
        let slow = tokio::spawn(async move {
            tokio::time::sleep(FETCH_WAIT * 2).await;
            let _ = came.send(());
            Some("slow".to_owned())
        });
        assert_eq!(photo_in_time(async { slow.await.ok().flatten() }, until).await, None);
        assert_eq!(begun.elapsed(), FETCH_WAIT);
        assert!(kept.try_recv().is_err());
        assert!(kept.await.is_ok());
    }

    /// Notifications that came together wait for their photos together, not one after another; a photo that came
    /// while the ones before it waited is shown.
    #[tokio::test(start_paused = true)]
    async fn many_slow_photos_hold_notifications_no_longer_than_one() {
        let begun = Instant::now();
        let until = begun + FETCH_WAIT;
        for _ in 0..10 {
            assert_eq!(photo_in_time(std::future::pending(), until).await, None);
        }
        assert_eq!(begun.elapsed(), FETCH_WAIT);
        tokio::time::advance(FETCH_WAIT).await;
        let ready = photo_in_time(async { Some("photo".to_owned()) }, until).await;
        assert_eq!(ready.as_deref(), Some("photo"));
    }

    #[test]
    fn a_list_tells_how_far_a_chat_or_thread_is_read() {
        let last = (90, 9);
        assert_eq!(read_to(0, last, (0, None)), Some(last));
        assert_eq!(read_to(2, last, (70, Some(7))), Some((70, 7)));
        // Never read: not a marker that reads it all.
        assert_eq!(read_to(9, last, (0, Some(0))), None);
        assert_eq!(read_to(9, last, (0, None)), None);
        assert_eq!(read_to(0, (0, 0), (0, None)), None);
    }

    #[test]
    fn a_thread_is_a_conversation_of_its_own() {
        assert_eq!(conversation("a", None), "chat:a");
        assert_eq!(conversation("a", Some(5)), "thread:a:5");
    }

    fn chat(id: &str, unread: u32) -> Chat {
        Chat {
            unread,
            ..Chat::new(ChatId(id.into()), ChatKind::Group { public: false })
        }
    }

    pub(crate) fn msg(chat: &str, ts: Timestamp, author: &str) -> Message {
        Message {
            chat_id: ChatId(chat.into()),
            ts,
            author: UserId(author.into()),
            text: "hi".into(),
            thread_parent: None,
            edited: false,
            important: false,
            reactions: vec![],
            thread: None,
            seq_no: 0,
            attachments: vec![],
            forwarded: vec![],
            call: None,
            system: None,
            media: None,
            personal_mention: false,
            reads: None,
        }
    }

    #[test]
    fn muted_chats_notify_of_mentions_and_muted_threads_of_personal_ones() {
        let mut sh = Shared {
            me: Some(UserId("me".into())),
            channels: vec!["team".into()],
            ..Shared::default()
        };
        let mut m = msg("0/0/c", 42, "anna");
        m.text = "@team hi".into();
        assert!(mute_allows(&sh, &m));
        sh.muted.insert(m.chat_id.0.clone(), NotifyLevel::Mentions);
        assert!(!mute_allows(&sh, &m));
        m.personal_mention = true;
        assert!(mute_allows(&sh, &m));
        // Everyone is the user too, not in code; a reply as well, unless its thread is muted.
        m.personal_mention = false;
        m.text = "`@all`".into();
        assert!(!mute_allows(&sh, &m));
        m.text = "@all hi".into();
        assert!(mute_allows(&sh, &m));
        sh.muted.insert(m.chat_id.0.clone(), NotifyLevel::Nothing);
        assert!(!mute_allows(&sh, &m));
        sh.muted.insert(m.chat_id.0.clone(), NotifyLevel::Mentions);
        m.thread_parent = Some(5);
        assert!(mute_allows(&sh, &m));
        m.personal_mention = true;
        m.thread_parent = Some(5);
        let thread = ChatId("100/0/c_5".into());
        sh.muted.insert(thread.0.clone(), NotifyLevel::Nothing);
        assert!(!mute_allows(&sh, &m));
        sh.muted.clear();
        sh.muted_threads.insert(thread.clone());
        assert!(mute_allows(&sh, &m));
        m.personal_mention = false;
        assert!(!mute_allows(&sh, &m));
        sh.muted_threads.clear();
        sh.muted.insert(thread.0, NotifyLevel::Mentions);
        assert!(!mute_allows(&sh, &m));
        m.personal_mention = true;
        sh.muted.insert(m.chat_id.0.clone(), NotifyLevel::Nothing);
        assert!(!mute_allows(&sh, &m));
    }

    /// After a reconnection, the last message of each chat the dropped connection had not seen
    /// notifies, as its sender wanted; old ones, own ones and ones read meanwhile do not.
    #[test]
    fn messages_missed_while_the_connection_was_down() {
        let since = 100 * MIN;
        let gap = Gap {
            generation: 1,
            since,
            last: BTreeMap::from([("a".into(), (since - 5 * MIN, 1)), ("b".into(), (since - MIN, 1))]),
            // Came without a number: the read marker could not go to them.
            received: BTreeMap::from([("g".into(), since - 2 * MIN), ("h".into(), since - 9 * MIN)]),
            ..Gap::default()
        };
        let me = UserId("me".into());
        let chats = [
            chat("a", 1),
            chat("b", 1),
            chat("c", 1),
            chat("d", 0),
            chat("e", 2),
            chat("f", 1),
        ];
        let messages = [
            // Came while the connection was down.
            msg("a", since - 2 * MIN, "anna"),
            // Seen by the connection before.
            msg("b", since - MIN, "boris"),
            // A chat new to the list, long before the drop.
            msg("c", since - 60 * MIN, "anna"),
            // Read meanwhile on another device.
            msg("d", since + MIN, "anna"),
            // Sent by the user from another device.
            msg("e", since + MIN, "me"),
            // Sent without any notification.
            msg("f", since + 2 * MIN, "vera"),
            // Came without a number, so the read marker stayed before it, and was marked important
            // since: seen all the same, no news.
            msg("g", since - 2 * MIN, "anna"),
            // Sent while the connection was down and edited meanwhile (`Version: 2`): news.
            Message {
                edited: true,
                ..msg("h", since + MIN, "anna")
            },
        ];
        let chats = [chats.as_slice(), &[chat("g", 1), chat("h", 1)]].concat();
        let alerts = BTreeMap::from([(("f".to_owned(), since + 2 * MIN), Alert::Silent)]);
        let found = missed(&gap, &chats, &messages, &alerts, Some(&me));
        let names: Vec<_> = found.iter().map(|(m, a)| (m.chat_id.0.as_str(), *a)).collect();
        assert_eq!(
            names,
            [("a", Alert::Default), ("h", Alert::Default), ("f", Alert::Silent)]
        );
        // What `notify` decides of them before the preferences and the window: the edited one
        // notifies as the first does, the one sent silently does not.
        let sh = Shared {
            ready: true,
            me: Some(me),
            ..Shared::default()
        };
        let quiet: Vec<_> = found.iter().map(|(m, a)| quiet(&sh, m, *a)).collect();
        assert_eq!(quiet, [false, false, true]);
    }

    /// What a connection saw carries over only to the next connection of the same session and
    /// the same account.
    #[test]
    fn a_gap_carries_over_to_the_same_account_only() {
        let (me, other) = (UserId("me".into()), UserId("other".into()));
        let gap = Gap {
            generation: 1,
            me: Some(me.clone()),
            ..Gap::default()
        };
        assert!(gap.carries_to(1, Some(&me)));
        assert!(!gap.carries_to(2, Some(&me)));
        assert!(!gap.carries_to(1, Some(&other)));
        assert!(!gap.carries_to(1, None));
        let unknown = Gap {
            generation: 1,
            ..Gap::default()
        };
        assert!(!unknown.carries_to(1, None));
    }
}
