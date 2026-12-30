//! Notifications: which messages notify, mentions of the user, the notification itself with its
//! icon and sound.

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::sync::{Mutex as StdMutex, OnceLock};
use std::time::Duration;

use mostik_core::event::Alert;
use mostik_core::{Chat, ChatId, Message, NotifyLevel, Timestamp, User, UserId};
use mostik_ipc::cmd::{self, Args, Out, SoundArgs};
use mostik_yandex::clock;
use tauri::{AppHandle, Manager};

use super::{AppState, NotifyMode, Shared, text};

#[cfg(target_os = "linux")]
mod linux;

struct PendingNotice {
    title: String,
    body: String,
    /// App icon path, used as the fallback source icon.
    app_icon: Option<String>,
    /// `AvatarId` of the sender, downloaded and passed as the notification's image.
    avatar: Option<String>,
    /// Sound `id` of the preferences, or `none` for a quiet notification.
    sound: String,
    /// Data delivered back on notification activation (`chat`, `ts`, `thread`, `plugin`).
    extra: serde_json::Map<String, serde_json::Value>,
    /// Grouping key of the conversation on Linux (`chat:…`, `thread:…`, `plugin:…`, `test`).
    key: String,
    /// Message time and number shown, for closing the notification once read.
    marker: Option<(Timestamp, u64)>,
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

type NoticeJob = (AppHandle, PendingNotice);

static QUEUE: OnceLock<tokio::sync::mpsc::UnboundedSender<NoticeJob>> = OnceLock::new();

fn show_notice(app: &AppHandle, notice: PendingNotice) -> Result<(), String> {
    // One worker drains notifications in the order they arrived: while one waits for its photo,
    // the next does not overtake it.
    let sender = QUEUE.get_or_init(|| {
        let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel::<NoticeJob>();
        tauri::async_runtime::spawn(async move {
            while let Some((app, notice)) = receiver.recv().await {
                deliver_notice(&app, notice).await;
            }
        });
        sender
    });
    sender
        .send((app.clone(), notice))
        .map_err(|_| "notification queue closed".to_owned())
}

async fn deliver_notice(app: &AppHandle, notice: PendingNotice) {
    let image_path = if let Some(avatar) = notice.avatar.clone() {
        let cached = crate::backend::avatars::cached_path(app, &avatar);
        pick_photo(cached, crate::backend::avatars::path(app, &avatar), FETCH_WAIT).await
    } else {
        None
    };
    if still_wanted(app, &notice) {
        send_notice(app, notice, image_path);
    }
}

/// Chooses the cached photo, or waits for the download at most `wait`. A slow download leaves the
/// notification to go out without a photo.
async fn pick_photo(
    cached: Option<String>,
    fetch: impl Future<Output = Option<String>>,
    wait: Duration,
) -> Option<String> {
    if cached.is_some() {
        return cached;
    }
    tokio::time::timeout(wait, fetch).await.ok().flatten()
}

/// Before showing a message or plugin notification, checks that it is still wanted after waiting
/// for its photo: notifications remain off and the window has not come to the front meanwhile.
fn still_wanted(app: &AppHandle, notice: &PendingNotice) -> bool {
    let timely = notice.extra.contains_key("chat") || notice.extra.contains_key("plugin");
    if !timely {
        return true;
    }
    let prefs = app
        .state::<AppState>()
        .prefs
        .lock()
        .map(|p| p.clone())
        .unwrap_or_default();
    if prefs.notify == NotifyMode::Nothing {
        return false;
    }
    !app.get_webview_window("main")
        .and_then(|window| window.is_focused().ok())
        .unwrap_or(false)
}

/// Applies the sound `id` of the preferences to a notification; returns whether Mostik plays it itself.
#[cfg(not(target_os = "linux"))]
fn apply_sound(notification: &mut notify_rust::Notification, id: &str) -> bool {
    let named = system_plays(id);
    let own = named.is_none();
    if let Some(name) = named.filter(|_| crate::sound::due()) {
        notification.sound_name(&name);
    }
    own
}

#[cfg(target_os = "linux")]
fn send_notice(app: &AppHandle, notice: PendingNotice, image_path: Option<String>) {
    linux::show(app, notice, image_path);
}

#[cfg(not(target_os = "linux"))]
fn send_notice(app: &AppHandle, notice: PendingNotice, image_path: Option<String>) {
    #[cfg(target_os = "macos")]
    let _ = notify_rust::set_application(if tauri::is_dev() {
        "com.apple.Terminal"
    } else {
        &app.config().identifier
    });
    let PendingNotice {
        title,
        body,
        app_icon,
        avatar: _,
        sound,
        extra,
        key,
        marker,
    } = notice;
    let _ = (&key, marker);
    let app = app.clone();
    let spawned = std::thread::Builder::new()
        .name("mostik-notification".into())
        .spawn(move || {
            let mut notification = notify_rust::Notification::new();
            notification.summary(&title).body(&body);
            if let Some(icon) = app_icon {
                notification.icon(&icon);
            } else {
                notification.auto_icon();
            }
            if let Some(path) = image_path {
                notification.image_path(&path);
            }
            let own_sound = apply_sound(&mut notification, &sound);
            #[cfg(target_os = "windows")]
            {
                let exe_dir = tauri::utils::platform::current_exe()
                    .ok()
                    .and_then(|path| path.parent().map(|parent| parent.display().to_string()));
                let from_target = exe_dir.is_some_and(|dir| {
                    let sep = std::path::MAIN_SEPARATOR;
                    dir.ends_with(&format!("{sep}target{sep}debug"))
                        || dir.ends_with(&format!("{sep}target{sep}release"))
                });
                // Like the Tauri notification plugin: only an installed app gets its own AppUserModelID.
                if !from_target {
                    notification.app_id(&app.config().identifier);
                }
            }
            #[cfg(target_os = "macos")]
            show_in_front();
            let shown = notification.show();
            if own_sound {
                crate::sound::play(&sound);
            }
            match shown {
                Ok(handle) => {
                    let _ = handle.wait_for_response(|response: &notify_rust::NotificationResponse| {
                        let default = match response {
                            notify_rust::NotificationResponse::Default => true,
                            notify_rust::NotificationResponse::Action(action) => action == "default",
                            _ => false,
                        };
                        if default {
                            crate::notification_tapped(&app, &extra);
                        }
                    });
                }
                Err(e) => eprintln!("notification not shown: {e}"),
            }
        });
    if let Err(e) = spawned {
        eprintln!("notification: {e}");
    }
}

/// Closes the Linux notification of chat `chat_id` if it is not newer than the read marker
/// `(ts, seq)` (the user read the chat here or on another device).
pub(super) fn dismiss_read_chat(app: &AppHandle, chat_id: &str, ts: Timestamp, seq: u64) {
    #[cfg(target_os = "linux")]
    {
        let _ = app;
        linux::dismiss(format!("chat:{chat_id}"), ts, seq);
    }
    #[cfg(not(target_os = "linux"))]
    let _ = (app, chat_id, ts, seq);
}

/// Closes the Linux notification of the thread of `parent` in `chat_id` if it is not newer than
/// the read marker `(ts, seq)`.
pub(super) fn dismiss_read_thread(app: &AppHandle, chat_id: &str, parent: Timestamp, ts: Timestamp, seq: u64) {
    #[cfg(target_os = "linux")]
    {
        let _ = app;
        linux::dismiss(format!("thread:{chat_id}:{parent}"), ts, seq);
    }
    #[cfg(not(target_os = "linux"))]
    let _ = (app, chat_id, parent, ts, seq);
}

/// After a snapshot comes in, closes notifications of chats already read there (they may have
/// been read on another device while the connection was down).
pub(super) fn sync_read_chats(app: &AppHandle, chats: &[Chat]) {
    #[cfg(target_os = "linux")]
    for chat in chats {
        let marker = if chat.unread == 0 {
            (chat.last_ts, chat.last_seq)
        } else if let Some(seq) = chat.seen_seq.filter(|&seq| seq > 0) {
            (chat.seen_ts, seq)
        } else {
            continue;
        };
        if marker.0 > 0 || marker.1 > 0 {
            dismiss_read_chat(app, &chat.id.0, marker.0, marker.1);
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = (app, chats);
}

/// After the followed threads list comes in, closes notifications of threads already read there.
pub(super) fn sync_read_threads(app: &AppHandle, threads: &[mostik_core::FollowedThread]) {
    #[cfg(target_os = "linux")]
    for thread in threads {
        let marker = if let Some(seq) = thread.seen_seq.filter(|&seq| seq > 0 || thread.seen_ts > 0) {
            (thread.seen_ts, seq)
        } else if thread.unread == 0 {
            (thread.last_ts, thread.last_seq)
        } else {
            continue;
        };
        if marker.0 > 0 || marker.1 > 0 {
            dismiss_read_thread(app, &thread.parent.chat_id.0, thread.parent.ts, marker.0, marker.1);
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = (app, threads);
}

/// macOS keeps back the notifications of the app in front, unless its delegate says to show them. The one of
/// `mac-notification-sys` says nothing: it gets the answer here. Mostik itself sends none while its window is in
/// focus, only the example of the preferences.
#[cfg(target_os = "macos")]
fn show_in_front() {
    use objc2::runtime::{AnyClass, AnyObject, Bool, Imp, Sel};

    extern "C-unwind" fn yes(_: &AnyObject, _: Sel, _center: &AnyObject, _notification: &AnyObject) -> Bool {
        Bool::YES
    }
    type Answer = extern "C-unwind" fn(&AnyObject, Sel, &AnyObject, &AnyObject) -> Bool;

    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let Some(class) = AnyClass::get(c"NotificationCenterDelegate") else {
            return eprintln!("notifications: no delegate, none shown while Mostik is in front");
        };
        // SAFETY: `yes` takes what the selector passes, two objects after the receiver, and gives a BOOL, as the
        // types say. A class that already has the method keeps its own.
        unsafe {
            objc2::ffi::class_addMethod(
                std::ptr::from_ref(class).cast_mut(),
                objc2::sel!(userNotificationCenter:shouldPresentNotification:),
                std::mem::transmute::<Answer, Imp>(yes),
                c"B@:@@".as_ptr(),
            );
        }
    });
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
    sh.me.as_ref().is_some_and(|me| {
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
    let focused = app
        .get_webview_window("main")
        .and_then(|w| w.is_focused().ok())
        .unwrap_or(false);
    if focused {
        return;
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
    let avatar = sender_avatar(&sh, author, &m.author);
    let sound = if alert == Alert::Quiet {
        "none".to_owned()
    } else {
        prefs.sound.clone()
    };
    let key = match m.thread_parent {
        Some(parent) => format!("thread:{}:{parent}", m.chat_id.0),
        None => format!("chat:{}", m.chat_id.0),
    };
    let notice = PendingNotice {
        title,
        body: as_text(body),
        app_icon: notification_icon(app),
        avatar,
        sound,
        extra,
        key,
        marker: Some((m.ts, m.seq_no)),
    };
    drop(sh);
    if let Err(e) = show_notice(app, notice) {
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
    let focused = app
        .get_webview_window("main")
        .and_then(|w| w.is_focused().ok())
        .unwrap_or(false);
    if focused {
        return;
    }
    let body: String = match prefs.preview {
        true => said.chars().take(200).collect(),
        false => text(app, "Новое сообщение", "New message").to_owned(),
    };
    let mut extra = serde_json::Map::new();
    extra.insert("plugin".into(), serde_json::Value::from(plugin));
    let notice = PendingNotice {
        title: name.to_owned(),
        body: as_text(body),
        app_icon: notification_icon(app),
        avatar: None,
        sound: prefs.sound.clone(),
        extra,
        key: format!("plugin:{plugin}"),
        marker: None,
    };
    let Some(held) = still() else { return };
    if let Err(e) = show_notice(app, notice) {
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
fn notification_icon(app: &AppHandle) -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        static PATH: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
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
    #[cfg(not(target_os = "linux"))]
    {
        let _ = app;
        None
    }
}

/// Shows an example of a notification with the sound just chosen in the preferences.
#[tauri::command]
pub fn test_notification(
    app: AppHandle,
    args: Args<cmd::TestNotification>,
) -> Result<Out<cmd::TestNotification>, String> {
    let SoundArgs { id } = args;
    crate::sound::let_next();
    let notice = PendingNotice {
        title: text(&app, "Мостик", "Mostik").to_owned(),
        body: text(
            &app,
            "Так выглядит уведомление о новом сообщении.",
            "This is what a new message notification looks like.",
        )
        .to_owned(),
        app_icon: notification_icon(&app),
        avatar: None,
        sound: id,
        extra: serde_json::Map::new(),
        key: "test".to_owned(),
        marker: None,
    };
    show_notice(&app, notice).map_err(|e| {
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

    /// A photo download slower than the wait leaves the notification without a photo.
    #[tokio::test(start_paused = true)]
    async fn a_slow_photo_leaves_the_notification_without_one() {
        let slow = pick_photo(
            None,
            std::future::pending::<Option<String>>(),
            Duration::from_millis(1200),
        );
        assert_eq!(slow.await, None);
        let cached = pick_photo(
            Some("cached".into()),
            std::future::pending::<Option<String>>(),
            Duration::from_millis(1200),
        );
        assert_eq!(cached.await.as_deref(), Some("cached"));
        let ready = pick_photo(None, async { Some("photo".into()) }, Duration::from_millis(1200));
        assert_eq!(ready.await.as_deref(), Some("photo"));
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
