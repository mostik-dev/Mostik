//! Live events from the socket: diagnostics, `Shared` updates, events for the UI, calls ringing,
//! chats that arrive with their first message, and the names of the people mentioned.

use std::collections::BTreeMap;
use std::io::Write as _;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use mostik_core::event::Alert;
use mostik_core::{CallNote, Chat, ChatId, ChatKind, Message, User, UserId};
use mostik_yandex::convert::{self, LiveEvent};
use mostik_yandex::diag::shape;
use mostik_yandex::xiva_client::Incoming;
use serde_json::json;
use tauri::{AppHandle, Manager};

use super::calls::{note_calls, note_calls_missed, note_meeting};
use super::chats::chat_info_raw;
use super::connection::{probing, reconnect_loop};
use super::notify::{Gap, may_ring, note_last, notify};
use super::threads::{refresh_threads, reply_notifies_now};
use super::{AppState, EarlyPush, Live, Shared, emit_live, fill_profiles, live, service};

/// Socket events written to `probe-events.jsonl` per run.
const MAX_DIAG_EVENTS: usize = 300;

/// With `MOSTIK_PUSH_LOG=<file>` every push goes to the traffic log as is, with `parsed`:
/// whether the app understood it.
fn log_push(incoming: &Incoming, me: Option<&UserId>) {
    if !mostik_yandex::diag::traffic_logging() {
        return;
    }
    mostik_yandex::diag::traffic_log(match incoming {
        Incoming::Push { event, body } => {
            json!({ "event": event, "parsed": convert::from_push(body, me).is_some(), "body": body })
        }
        Incoming::Text(_) => return,
        Incoming::Closed => json!({ "closed": true }),
    });
}

/// Socket event of a connection of session `generation`: diagnostics, `Shared` update, UI event,
/// notification.
pub(super) fn handle_incoming(
    app: &AppHandle,
    shared: &Arc<StdMutex<Shared>>,
    diag: &AtomicUsize,
    generation: u64,
    incoming: Incoming,
) {
    log_push(&incoming, shared.lock().ok().and_then(|sh| sh.me.clone()).as_ref());
    match incoming {
        Incoming::Push { event, body } => {
            if probing()
                && diag.fetch_add(1, Ordering::SeqCst) < MAX_DIAG_EVENTS
                && let Ok(dir) = app.path().app_data_dir()
                && let Ok(mut f) = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(dir.join("probe-events.jsonl"))
            {
                let _ = writeln!(f, "{}", json!({ "event": event, "shape": shape(&body) }));
            }
            let ringing = convert::ringing(&body);
            if let Some(convert::Ringing::Ended { id }) = &ringing {
                crate::ring::stop(app, id);
                return;
            }
            let (me, connection) = shared.lock().map_or((None, 0), |sh| (sh.me.clone(), sh.connection));
            let Some(ev) = convert::from_push(&body, me.as_ref()) else {
                if let Some(chat) = convert::unnamed_change(&body)
                    && shared.lock().is_ok_and(|mut sh| {
                        note_pin_change(&mut sh, chat);
                        sh.ready && sh.titles.contains_key(chat) && sh.asking_pinned.insert(chat.to_owned())
                    })
                {
                    tauri::async_runtime::spawn(ask_pinned(app.clone(), shared.clone(), chat.to_owned()));
                }
                return;
            };
            if let LiveEvent::Upsert { message, .. } = &ev {
                super::plugins::note_change(app, &message.chat_id.0);
            } else if let LiveEvent::Deleted { chat_id, .. } | LiveEvent::Reactions { chat_id, .. } = &ev {
                super::plugins::note_change(app, &chat_id.0);
            }
            if let LiveEvent::Pinned { chat_id, .. } = &ev
                && let Ok(mut sh) = shared.lock()
            {
                note_pin_change(&mut sh, &chat_id.0);
            }
            if service::swallows(app, shared, &ev) {
                return;
            }
            // Its files may be saved and played: also of a user not named yet, and of a message that
            // comes while the connection is made.
            if let LiveEvent::Upsert { message, .. } = &ev {
                let state = app.state::<AppState>();
                super::files::note_pushed(&state, shared, generation, message);
            }
            let early = note_early(shared, &ev, body);
            note_early_settings(shared, &ev);
            let forward = match (&ev, &me) {
                (LiveEvent::Upsert { message, .. }, Some(me)) => {
                    note_calls(&app.state::<AppState>(), generation, me, [message.as_ref()], true);
                    true
                }
                (LiveEvent::Meeting(meeting), Some(me)) => {
                    note_meeting(&app.state::<AppState>(), generation, me, meeting)
                }
                _ => true,
            };
            if !forward || !sync_shared(app, shared, &ev) {
                return;
            }
            if let LiveEvent::ChatRemoved { chat_id } = &ev {
                super::plugins::forget_chat(app, &chat_id.0);
            }
            if let LiveEvent::Upsert {
                message,
                author,
                changed,
                ..
            } = &ev
            {
                super::plugins::note_message(app, shared, generation, message, author.as_ref(), *changed);
            } else if let LiveEvent::Deleted {
                chat_id,
                ts,
                thread_parent,
            } = &ev
            {
                super::plugins::note_deleted(app, &chat_id.0, *ts, *thread_parent);
            }
            // A call rings with a dialog in the main window and a ringtone instead of a notification.
            if let LiveEvent::Upsert { message, author, .. } = &ev {
                match (&message.call, &ringing) {
                    (Some(CallNote::Ringing { url }), Some(convert::Ringing::Incoming { id, meeting_id }))
                        if may_ring(app, shared, message) =>
                    {
                        // The dialog gets a name the push did not bring from the directory.
                        let caller = author.clone().unwrap_or_else(|| stand_in(message.author.clone()));
                        let ring = crate::ring::Ring {
                            id: id.clone(),
                            chat_id: message.chat_id.0.clone(),
                            url: url.clone(),
                            meeting_id: meeting_id.clone(),
                            caller,
                        };
                        crate::ring::incoming(app, ring);
                    }
                    (Some(CallNote::Ended { url, .. }), _) => {
                        crate::ring::call_ended(app, url);
                        crate::call::ended_elsewhere(app, url);
                    }
                    _ => {}
                }
            }
            // Learnt as it comes, also for a message held for its chat: a later one may bring newer.
            if let LiveEvent::Upsert { author, .. } = &ev {
                learn_author(shared, author.as_ref());
            }
            if !early && waits_for_chat(app, shared, &ev) {
                return;
            }
            if let LiveEvent::Upsert { message, mentioned, .. } = &ev {
                learn_mentions(app, shared, message, mentioned);
            }
            if let LiveEvent::Upsert {
                message,
                author,
                alert,
                changed,
                ..
            } = &ev
            {
                if !early {
                    notify_pushed(app, shared, message, author.as_ref(), *alert, *changed);
                } else if let Ok(mut sh) = shared.lock() {
                    note_last(&mut sh, message);
                }
            }
            emit_live(app, connection, ev);
        }
        Incoming::Text(_) => {}
        Incoming::Closed => {
            // What changes from now on is not heard of.
            super::plugins::note_closed(app);
            note_calls_missed(&app.state::<AppState>(), generation);
            // What this connection saw, for the next one to notify of what came meanwhile. The
            // first drop of the session and account counts: the connections of a storm that never
            // got ready saw nothing.
            if let Ok(sh) = shared.lock()
                && sh.ready
                && let Ok(mut gap) = app.state::<AppState>().gap.lock()
                && gap.as_ref().is_none_or(|g| !g.carries_to(generation, sh.me.as_ref()))
            {
                *gap = Some(Gap {
                    generation,
                    me: sh.me.clone(),
                    since: mostik_yandex::clock::now_mcs(),
                    last: sh.last.clone(),
                    received: sh.received.clone(),
                    followed: sh.followed.clone(),
                    not_followed: sh.not_followed.clone(),
                });
            }
            let connection = shared.lock().map_or(0, |sh| sh.connection);
            emit_live(app, connection, LiveEvent::Connection { online: false });
            let app = app.clone();
            tauri::async_runtime::spawn(async move { reconnect_loop(app, generation, connection).await });
        }
    }
}

/// How many pushes [`note_early`] keeps: far more than come while a connection is prepared.
const EARLY_MAX: usize = 500;

/// Keeps push `body`, of event `ev`, for [`take_early`] if it is a new message or chat and the snapshot is
/// not built yet. Returns whether it did. Those kept go again once deleted or read, here or on another
/// device: there is nothing to tell of.
fn note_early(shared: &StdMutex<Shared>, ev: &LiveEvent, body: serde_json::Value) -> bool {
    let Ok(mut sh) = shared.lock() else { return false };
    let kept = match ev {
        LiveEvent::Upsert {
            message: m,
            changed: false,
            ..
        } => {
            if sh.me.as_ref() == Some(&m.author) {
                sh.early
                    .retain(|e| !e.read(&m.chat_id, m.thread_parent, m.seq_no, m.ts));
            }
            EarlyPush {
                chat: m.chat_id.clone(),
                thread: m.thread_parent,
                ts: Some(m.ts),
                seq: m.seq_no,
                body,
                edited: None,
            }
        }
        LiveEvent::Upsert { message: m, .. } => {
            if let Some(e) = sh.early.iter_mut().find(|e| e.chat == m.chat_id && e.ts == Some(m.ts)) {
                e.edited = Some(body);
            }
            return false;
        }
        LiveEvent::Joined { chat_id } => EarlyPush {
            chat: chat_id.clone(),
            thread: None,
            ts: None,
            seq: 0,
            body,
            edited: None,
        },
        LiveEvent::Deleted { chat_id, ts, .. } => {
            sh.early.retain(|e| e.chat != *chat_id || e.ts != Some(*ts));
            // Nor is one told of that waits for its chat to be fetched (`waits_for_chat`).
            if let Some(held) = sh.pending.get_mut(&chat_id.0) {
                held.retain(|e| !matches!(e, LiveEvent::Upsert { message, .. } if message.ts == *ts));
            }
            // Or for the list of threads.
            sh.thread_fetch.forget(chat_id, *ts);
            return false;
        }
        LiveEvent::Seen { chat_id, seq_no, ts } => {
            sh.early.retain(|e| !e.read(chat_id, None, *seq_no, *ts));
            sh.read_held(chat_id, None, (*ts, *seq_no));
            return false;
        }
        LiveEvent::ThreadSeen {
            chat_id,
            parent,
            seq_no,
            ts,
        } => {
            sh.early.retain(|e| !e.read(chat_id, Some(*parent), *seq_no, *ts));
            sh.read_held(chat_id, Some(*parent), (*ts, *seq_no));
            return false;
        }
        _ => return false,
    };
    if sh.ready || sh.early.len() >= EARLY_MAX {
        return false;
    }
    sh.early.push(kept);
    true
}

/// Keeps `ev`, a pushed setting of all chats (the mutes, the pause, the folders, the starred) or the user's
/// read marker of a chat, for [`take_early_settings`] while the UI has no snapshot: that one may be from before
/// it. Not a marker that does not say how far: it would read what came after it.
fn note_early_settings(shared: &StdMutex<Shared>, ev: &LiveEvent) {
    let same: &dyn Fn(&LiveEvent) -> bool = match ev {
        // The last one, not the furthest: "Mark unread" on another device takes it back.
        LiveEvent::Seen { chat_id, seq_no, .. } if *seq_no > 0 => {
            &move |e| matches!(e, LiveEvent::Seen { chat_id: chat, .. } if chat == chat_id)
        }
        LiveEvent::Mutings { .. }
        | LiveEvent::Paused { .. }
        | LiveEvent::StickerPacks { .. }
        | LiveEvent::Folders { .. }
        | LiveEvent::Starred { .. } => &|e| std::mem::discriminant(e) == std::mem::discriminant(ev),
        _ => return,
    };
    if let Ok(mut sh) = shared.lock()
        && !sh.in_place
    {
        if let LiveEvent::StickerPacks { list } = ev
            && sh
                .early_settings
                .iter()
                .any(|e| matches!(e, LiveEvent::StickerPacks { list: old } if old.version >= list.version))
        {
            return;
        }
        sh.early_settings.retain(|e| !same(e));
        sh.early_settings.push(ev.clone());
    }
}

/// The UI has its snapshot: the settings pushed while it was prepared go over it. Before any message
/// notifies, so that a chat muted meanwhile does not.
pub(super) fn take_early_settings(app: &AppHandle, shared: &Arc<StdMutex<Shared>>) {
    loop {
        let (ev, connection) = match shared.lock() {
            Ok(mut sh) if sh.early_settings.is_empty() => {
                sh.in_place = true;
                return;
            }
            // One pushed right now is kept too, and goes after this one.
            Ok(mut sh) => (sh.early_settings.remove(0), sh.connection),
            Err(_) => return,
        };
        if sync_shared(app, shared, &ev) {
            emit_live(app, connection, ev);
        }
    }
}

/// Message `m`, kept from before, as its edit `edited` has it: it may mention the user no more.
fn take_edit(m: &mut Message, edited: LiveEvent) {
    if let LiveEvent::Upsert { message, .. } = edited {
        m.text = message.text;
        m.personal_mention = message.personal_mention;
    }
}

/// The connection is in place and the UI has its snapshot: what was pushed while it was prepared is
/// handled as if it came now, but for what the UI has got already. Its messages notify after a
/// reconnection, those aside that `seen` says the user knows of; after a start (`None`) the UI begins with
/// them, and only chats it does not have are fetched: their messages notify as those of any new chat.
pub(super) fn take_early(app: &AppHandle, shared: &Arc<StdMutex<Shared>>, seen: Option<&dyn Fn(&Message) -> bool>) {
    let (early, me) = match shared.lock() {
        Ok(mut sh) => (std::mem::take(&mut sh.early), sh.me.clone()),
        Err(_) => return,
    };
    for EarlyPush { body, edited, .. } in early {
        // Read again: whose the messages and mentions are may not have been known then.
        let Some(mut ev) = convert::from_push(&body, me.as_ref()) else {
            continue;
        };
        let edited = edited.and_then(|body| convert::from_push(&body, me.as_ref()));
        if let (LiveEvent::Upsert { message, .. }, Some(edited)) = (&mut ev, edited) {
            take_edit(message, edited);
        }
        if service::swallows(app, shared, &ev) {
            continue;
        }
        match &ev {
            LiveEvent::Joined { .. } => {
                sync_shared(app, shared, &ev);
            }
            LiveEvent::Upsert {
                message,
                author,
                alert,
                changed,
                ..
            } => {
                let waits = waits_for_chat(app, shared, &ev);
                if !waits && seen.is_some_and(|seen| !seen(message)) {
                    notify_pushed(app, shared, message, author.as_ref(), *alert, *changed);
                }
            }
            _ => {}
        }
    }
}

/// A message from a chat the list does not have (someone started a direct chat or added the user to a
/// group): the chat is fetched, then the message shows. Returns whether `ev` is one, and so is not to be
/// handled now.
fn waits_for_chat(app: &AppHandle, shared: &Arc<StdMutex<Shared>>, ev: &LiveEvent) -> bool {
    let LiveEvent::Upsert { message, .. } = ev else {
        return false;
    };
    let Ok(mut sh) = shared.lock() else { return false };
    if message.thread_parent.is_some() || !sh.ready || sh.titles.contains_key(&message.chat_id.0) {
        return false;
    }
    let chat = message.chat_id.0.clone();
    let first = !sh.pending.contains_key(&chat);
    // A note about members brings no chat: it may say the user was just removed.
    if first && message.system.is_some() {
        return true;
    }
    sh.pending.entry(chat.clone()).or_default().push(ev.clone());
    if first {
        let departures = sh.departures(&chat);
        let (app, shared) = (app.clone(), shared.clone());
        tauri::async_runtime::spawn(async move { add_chat(app, shared, chat, departures).await });
    }
    true
}

/// Applies a chat or settings change from a `StateSync` push to `Shared`. Returns whether the UI
/// gets the event: a new chat reaches it later, as `ChatAdded`.
fn sync_shared(app: &AppHandle, shared: &Arc<StdMutex<Shared>>, ev: &LiveEvent) -> bool {
    let Ok(mut sh) = shared.lock() else { return true };
    match ev {
        LiveEvent::Joined { chat_id } => {
            if sh.ready {
                // Counted now: a removal in the moment before the fetch makes its answer old.
                let departures = sh.departures(&chat_id.0);
                let (app, shared, chat) = (app.clone(), shared.clone(), chat_id.0.clone());
                tauri::async_runtime::spawn(async move { join_later(app, shared, chat, departures).await });
            }
            false
        }
        LiveEvent::ChatRemoved { chat_id } => {
            sh.forget_chat(&chat_id.0);
            true
        }
        LiveEvent::ChatChanged {
            chat_id,
            name: Some(name),
            ..
        } => {
            // Direct chats are titled by the person, not by the chat name.
            if !chat_id.is_personal()
                && let Some(title) = sh.titles.get_mut(&chat_id.0)
            {
                // Only the new name is at hand, no `Chat`: its title is the group label.
                let old = std::mem::replace(title, mostik_core::group_label(name));
                if let Some(c) = sh.channels.iter_mut().find(|c| mostik_core::group_label(c) == old) {
                    *c = name.clone();
                }
            }
            true
        }
        LiveEvent::Mutings { chats } => {
            sh.muted_threads.clear();
            sh.muted = chats.iter().map(|(id, level)| (id.0.clone(), *level)).collect();
            true
        }
        LiveEvent::Reactions {
            chat_id, ts, version, ..
        } if *version > 0 => newer_reactions(&mut sh.reactions_seen, (chat_id.0.clone(), *ts), *version),
        // Its replies notify from now on, with no fetch of the thread list first; the UI gets
        // the list fetched again, as after a reply in a thread it did not have.
        LiveEvent::ThreadJoined { chat_id, parent } => {
            let key = (chat_id.0.clone(), *parent);
            sh.not_followed.remove(&key);
            sh.left.remove(&key);
            if !sh.followed.contains(&key) && sh.joined.insert(key) && sh.ready && sh.thread_fetch.want() {
                let (app, shared) = (app.clone(), shared.clone());
                tauri::async_runtime::spawn(async move { refresh_threads(app, shared).await });
            }
            // The UI lets the thread back into its list (it may have left it).
            true
        }
        // Its replies stop notifying (unless they mention the user), and the UI drops it from
        // the thread list.
        LiveEvent::ThreadLeft { chat_id, parent } => {
            let key = (chat_id.0.clone(), *parent);
            sh.followed.remove(&key);
            sh.joined.remove(&key);
            sh.not_followed.insert(key.clone());
            sh.left.insert(key);
            true
        }
        // Read on another device (or echoed from here): the chat's notification is no longer news.
        LiveEvent::Seen { chat_id, ts, seq_no } => {
            super::notify::dismiss_read_chat(&chat_id.0, *ts, *seq_no);
            true
        }
        LiveEvent::ThreadSeen {
            chat_id,
            parent,
            ts,
            seq_no,
        } => {
            super::notify::dismiss_read_thread(&chat_id.0, *parent, *ts, *seq_no);
            true
        }
        LiveEvent::Paused { pause } => {
            sh.paused = *pause;
            true
        }
        LiveEvent::Folders { folders } => {
            let before = sh.folders.replace(folders.clone());
            super::plugins::note_folders(app, before.as_deref(), folders);
            true
        }
        _ => true,
    }
}

/// How many messages [`newer_reactions`] remembers the versions of; then it starts afresh.
const REACTIONS_SEEN: usize = 2000;

/// Whether reactions of `version` to message `key` are newer than any seen before (or as new:
/// the same push twice changes nothing), and records them.
fn newer_reactions(
    seen: &mut BTreeMap<(String, mostik_core::Timestamp), u64>,
    key: (String, mostik_core::Timestamp),
    version: u64,
) -> bool {
    if seen.get(&key).is_some_and(|v| *v > version) {
        eprintln!("reactions: a late push of an older version is skipped");
        return false;
    }
    if seen.len() >= REACTIONS_SEEN && !seen.contains_key(&key) {
        seen.clear();
    }
    seen.insert(key, version);
    true
}

/// A `StateSync` says the user is in a new chat. When the user created or joined it here, the
/// command that did it records the chat a moment later: only a chat still unknown is fetched.
/// Not one the user has left since the push, `departures` times by then.
async fn join_later(app: AppHandle, shared: Arc<StdMutex<Shared>>, chat_id: String, departures: u64) {
    tokio::time::sleep(Duration::from_secs(2)).await;
    {
        let Ok(mut sh) = shared.lock() else { return };
        if sh.titles.contains_key(&chat_id)
            || sh.pending.contains_key(&chat_id)
            || sh.departures(&chat_id) != departures
        {
            return;
        }
        sh.pending.insert(chat_id.clone(), vec![]);
    }
    add_chat(app, shared, chat_id, departures).await;
}

/// What is pinned in chat `chat` has changed, or may have.
fn note_pin_change(sh: &mut Shared, chat: &str) {
    *sh.pin_changes.entry(chat.to_owned()).or_default() += 1;
}

/// How long after such a change [`ask_pinned`] asks.
const PINNED_AFTER: Duration = Duration::from_millis(700);

/// Chat `chat` has changed in something its push does not name ([`convert::unnamed_change`]), as when its
/// message is unpinned: the UI gets what is pinned there now, if Telemost tells. Asked once for the changes
/// that come together.
async fn ask_pinned(app: AppHandle, shared: Arc<StdMutex<Shared>>, chat: String) {
    tokio::time::sleep(PINNED_AFTER).await;
    // A change from now on asks again: this answer may be from before it.
    let Ok(changes) = shared.lock().map(|mut sh| {
        sh.asking_pinned.remove(&chat);
        sh.pin_changes.get(&chat).copied()
    }) else {
        return;
    };
    let state = app.state::<AppState>();
    let mut found = None;
    // Right after a (re)connection the new `Live` may not be stored yet, as in `add_chat`.
    for _ in 0..10 {
        match live(&state).await {
            Ok(live) if Arc::ptr_eq(&live.shared, &shared) => {
                found = Some(live);
                break;
            }
            _ => tokio::time::sleep(Duration::from_millis(500)).await,
        }
    }
    let Some(live) = found else { return };
    match super::messages::pinned_now(&live, &chat).await {
        Ok(Some(ts)) => {
            if let Ok(sh) = shared.lock()
                && sh.pin_changes.get(&chat).copied() == changes
            {
                let chat_id = ChatId(chat);
                emit_live(&app, sh.connection, LiveEvent::Pinned { chat_id, ts });
            }
        }
        Ok(None) => {}
        Err(e) => eprintln!("pinned message: {e}"),
    }
}

/// Fetches a chat that is not in the list yet (`get_chats_info`, plus the profile of a direct
/// chat's peer the app does not know) and hands it to the UI together with the events held for it.
/// Not if the user has left it meanwhile: `departures` is how many times they had by the start.
async fn add_chat(app: AppHandle, shared: Arc<StdMutex<Shared>>, chat_id: String, departures: u64) {
    let state = app.state::<AppState>();
    // Of the session asked in: an answer that comes after it ended is not remembered.
    let generation = state.session.current();
    let mut fetched = None;
    let mut me = None;
    // Right after a (re)connection the new `Live` may not be stored yet.
    for _ in 0..10 {
        match live(&state).await {
            Ok(live) if Arc::ptr_eq(&live.shared, &shared) => {
                fetched = fetch_chat(&live, &chat_id).await;
                me = Some(live.me.clone());
                break;
            }
            _ => tokio::time::sleep(Duration::from_millis(500)).await,
        }
    }
    if let Some((chat, ..)) = &fetched
        && service::is_service_chat(chat)
    {
        // Only a service chat the user made or the organization's alias leads to: a look-alike
        // someone added the user to shows as an ordinary chat.
        // Asked over the connection the chat came on: not a newer one's, which may be another
        // account's.
        let vouched = match live(&state).await {
            Ok(live) if Arc::ptr_eq(&live.shared, &shared) => service::vouched_new(&app, &live, chat).await,
            _ => false,
        };
        if vouched {
            let waited = shared
                .lock()
                .is_ok_and(|mut sh| sh.take_pending(&chat_id, departures).is_some());
            if !waited {
                return;
            }
            service::adopt(&app, &shared, chat);
            return;
        }
    }
    let held = {
        let Ok(mut sh) = shared.lock() else { return };
        let told = fetched.as_mut().and_then(|(.., told)| told.take());
        let current = || in_place(&state, &shared);
        let Some(held) = take_fetched(
            &state,
            &mut sh,
            (generation, me.as_ref()),
            (&chat_id, departures),
            told,
            current,
        ) else {
            return;
        };
        match fetched {
            Some((chat, users, _)) => {
                let peer_name = match &chat.kind {
                    ChatKind::Direct { peer } => users
                        .iter()
                        .find(|u| &u.id == peer)
                        .map(|u| u.display_name.clone())
                        .or_else(|| sh.names.get(&peer.0).cloned()),
                    _ => None,
                };
                let title = mostik_core::notification_title(&chat, peer_name.as_deref());
                sh.note_chat(&chat, title);
                sh.learn_names(&users);
                let section = chat.home_section().to_owned();
                emit_live(&app, sh.connection, LiveEvent::ChatAdded { chat, section, users });
            }
            // Known from now on even if the fetch failed: its messages are not held again.
            None => {
                sh.titles.entry(chat_id.clone()).or_default();
            }
        }
        // Emitted under the lock: events that arrive meanwhile wait and come after these.
        for ev in &held {
            emit_live(&app, sh.connection, ev.clone());
        }
        let reads: Vec<_> = sh
            .read_while_pending
            .extract_if(.., |(chat, _), _| *chat == chat_id)
            .map(|((_, thread), mark)| (thread, mark))
            .collect();
        (held, reads)
    };
    let (held, reads) = held;
    // It may be in a section a plugin has access to.
    super::plugins::note_chat(&app);
    for ev in held {
        if let LiveEvent::Upsert {
            message,
            author,
            mentioned,
            alert,
            changed,
            ..
        } = &ev
        {
            learn_mentions(&app, &shared, message, mentioned);
            // Read on another device while its chat was being fetched.
            let read = reads.iter().any(|(thread, mark)| {
                *thread == message.thread_parent && super::reaches(*mark, (message.ts, message.seq_no))
            });
            if !read {
                notify_pushed(&app, &shared, message, author.as_ref(), *alert, *changed);
            }
        }
    }
}

/// The name and photo a pushed message brings of its author: the next notification of theirs shows them,
/// also one pushed without them.
fn learn_author(shared: &StdMutex<Shared>, author: Option<&User>) {
    if let (Some(author), Ok(mut sh)) = (author, shared.lock()) {
        sh.learn_names(std::iter::once(author));
    }
}

/// A pushed message may notify. A change of one sent before (`changed`: edited, marked important
/// or not) is no new message: it notifies no one and subscribes no one to a thread, but it tells
/// how far its chat goes, as a new one does. A ringing call has its dialog and ringtone.
fn notify_pushed(
    app: &AppHandle,
    shared: &Arc<StdMutex<Shared>>,
    m: &Message,
    author: Option<&User>,
    alert: Alert,
    changed: bool,
) {
    if m.is_ringing() {
        return;
    }
    if changed {
        if let Ok(mut sh) = shared.lock() {
            note_last(&mut sh, m);
        }
    } else if reply_notifies_now(app, shared, m, author, alert) {
        notify(app, shared, m, author, alert);
    }
}

/// People mentioned as `@<guid>` in `messages` who are not among `known`: stand-ins for the
/// directory to name.
pub(super) fn unnamed_mentions(messages: &[Message], known: &[User]) -> Vec<User> {
    let mut out: Vec<User> = Vec::new();
    for id in messages
        .iter()
        .flat_map(|m| mostik_core::markup::mentioned_ids(&m.text))
    {
        if !known.iter().chain(&out).any(|u| u.id.0 == id) {
            out.push(stand_in(UserId(id)));
        }
    }
    out
}

/// A person known only by id, until the directory names them.
fn stand_in(id: UserId) -> User {
    User::named(id, "")
}

/// Names of the people a new message mentions: the ones Telemost sent with it are recorded,
/// the rest are asked from the directory and handed to the UI as [`LiveEvent::Users`].
fn learn_mentions(app: &AppHandle, shared: &Arc<StdMutex<Shared>>, m: &Message, mentioned: &[User]) {
    let unknown: Vec<User> = {
        let Ok(mut sh) = shared.lock() else { return };
        sh.learn_names(mentioned);
        let mut unknown = unnamed_mentions(std::slice::from_ref(m), mentioned);
        unknown.retain(|u| !sh.names.contains_key(&u.id.0));
        unknown
    };
    if unknown.is_empty() {
        return;
    }
    let (app, shared) = (app.clone(), shared.clone());
    tauri::async_runtime::spawn(async move {
        let Ok(live) = live(&app.state::<AppState>()).await else {
            return;
        };
        let mut users = unknown;
        fill_profiles(&live.web, &mut users).await;
        users.retain(User::has_name);
        if users.is_empty() {
            return;
        }
        let Ok(mut sh) = shared.lock() else { return };
        sh.learn_names(&users);
        emit_live(&app, sh.connection, LiveEvent::Users { users });
    });
}

/// A chat not in the list yet, with the profile of a direct chat's peer the app does not know,
/// and whether Telemost told the group is open (see [`take_fetched`]).
type Fetched = (Chat, Vec<User>, Option<(ChatId, bool)>);

async fn fetch_chat(live: &Live, chat_id: &str) -> Option<Fetched> {
    let info = chat_info_raw(live, chat_id)
        .await
        .map_err(|e| eprintln!("new chat {chat_id}: {e}"))
        .ok()?;
    let chat = convert::chat_from_info(&info, Some(&live.me))?;
    let told = match (&chat.kind, convert::info_public(&info)) {
        (ChatKind::Group { .. }, Some(open)) => Some((chat.id.clone(), open)),
        _ => None,
    };
    let users = peer_of(live, &chat).await;
    Some((chat, users, told))
}

/// The peer of direct chat `chat`, if the app does not know them yet: from the directory.
pub(super) async fn peer_of(live: &Live, chat: &Chat) -> Vec<User> {
    let ChatKind::Direct { peer } = &chat.kind else {
        return vec![];
    };
    if live.shared.lock().is_ok_and(|sh| sh.names.contains_key(&peer.0)) {
        return vec![];
    }
    let mut peer = vec![stand_in(peer.clone())];
    fill_profiles(&live.web, &mut peer).await;
    for u in &mut peer {
        if !u.has_name() {
            u.display_name = mostik_core::UNKNOWN_USER.into();
        }
    }
    peer
}

/// Chat `chat_id` is fetched by a fetch begun after `departures` departures, in session
/// `generation` over a connection `sh` of account `me`: the events held for it, if it is still
/// waited for (see [`Shared::take_pending`]). Only then, and only while that connection is the
/// `current` one, is whether Telemost `told` it is open remembered for the chat lists of later
/// connections, which may not tell it: a fetch from before the user left the chat, or from before
/// a reconnection, may bring what is no longer so.
fn take_fetched(
    state: &AppState,
    sh: &mut Shared,
    (generation, me): (u64, Option<&UserId>),
    (chat_id, departures): (&str, u64),
    told: Option<(ChatId, bool)>,
    current: impl FnOnce() -> bool,
) -> Option<Vec<LiveEvent>> {
    let held = sh.take_pending(chat_id, departures)?;
    if let Some(me) = me
        && current()
    {
        super::chats::remember_visibility(state, generation, me, told);
    }
    Some(held)
}

/// Whether `shared` is of the connection in place. Not when it is being replaced right now, so
/// that the caller may hold the lock of `shared` meanwhile.
fn in_place(state: &AppState, shared: &Arc<StdMutex<Shared>>) -> bool {
    state
        .live
        .try_lock()
        .is_ok_and(|live| live.as_ref().is_some_and(|l| Arc::ptr_eq(&l.shared, shared)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whether a new chat is open is remembered only from the fetch still waited for, over the
    /// connection in place: one from before the user left the chat, or over a connection
    /// replaced since, which may have been made closed meanwhile, changes nothing.
    #[test]
    fn a_fetch_from_before_the_user_left_does_not_tell_whether_the_chat_is_open() {
        let state = AppState::default();
        let me = UserId("me".into());
        let generation = state.session.current();
        super::super::chats::begin_visibility(&state, generation, &me);
        let a = || ChatId("0/0/a".into());
        let mut sh = Shared::default();
        sh.pending.insert(a().0, vec![]);
        let first = sh.departures(&a().0);
        // Left and added again after the chat was made closed: fetched anew.
        sh.forget_chat(&a().0);
        sh.pending.insert(a().0, vec![]);
        let second = sh.departures(&a().0);
        let fetched = |sh: &mut Shared, departures, open, current| {
            take_fetched(
                &state,
                sh,
                (generation, Some(&me)),
                (&a().0, departures),
                Some((a(), open)),
                || current,
            )
            .is_some()
        };
        assert!(fetched(&mut sh, second, false, true));
        assert!(!fetched(&mut sh, first, true, true));
        assert_eq!(
            super::super::chats::known_visibility(&state, generation, &me, &a()),
            Some(false)
        );
        // Asked over a connection that dropped before the answer came; the chat was made closed
        // meanwhile and the new connection told so. The old one's events still come out (its UI
        // drops them), what it was told is not remembered.
        let mut old = Shared::default();
        old.pending.insert(a().0, vec![]);
        let departures = old.departures(&a().0);
        assert!(fetched(&mut old, departures, true, false));
        assert_eq!(
            super::super::chats::known_visibility(&state, generation, &me, &a()),
            Some(false)
        );
        // Without a connection in place no connection is the one in place.
        assert!(!in_place(&state, &Arc::new(StdMutex::new(Shared::default()))));
    }

    /// A late push with the reactions of an older version is skipped; the same one again, a
    /// newer one and one of another message are not.
    #[test]
    fn late_reactions_do_not_undo_newer_ones() {
        let mut seen = BTreeMap::new();
        let key = |ts| ("c".to_owned(), ts);
        assert!(newer_reactions(&mut seen, key(1), 5));
        assert!(!newer_reactions(&mut seen, key(1), 4));
        assert!(newer_reactions(&mut seen, key(1), 5));
        assert!(newer_reactions(&mut seen, key(1), 6));
        assert!(newer_reactions(&mut seen, key(2), 1));
        assert_eq!(seen[&key(1)], 6);
    }

    /// What is pushed before the snapshot is there waits for it, but for what is deleted or read by then: a
    /// marker of the user's, or an answer of theirs, reads what is before it in that chat or thread.
    #[test]
    fn what_is_read_or_deleted_before_the_snapshot_is_not_told_of() {
        let shared = StdMutex::new(Shared {
            me: Some(UserId("me".into())),
            ..Shared::default()
        });
        let push = |ev: LiveEvent| note_early(&shared, &ev, serde_json::Value::Null);
        let sent = |chat: &str, ts, seq_no, author: &str, thread_parent, changed| {
            push(LiveEvent::Upsert {
                message: Box::new(Message {
                    seq_no,
                    thread_parent,
                    ..crate::backend::notify::tests::msg(chat, ts, author)
                }),
                author: None,
                mentioned: vec![],
                alert: Default::default(),
                payload_id: None,
                changed,
            })
        };
        let came = |chat: &str, ts, seq_no, author: &str, parent| sent(chat, ts, seq_no, author, parent, false);
        let left = || {
            let sh = shared.lock().unwrap();
            sh.early.iter().filter_map(|e| e.ts).collect::<Vec<_>>()
        };
        let chat = || ChatId("a".into());
        for (ts, seq) in [(10, 1), (20, 2), (30, 3)] {
            assert!(came("a", ts, seq, "ann", None));
        }
        assert!(came("a", 15, 1, "ann", Some(5)));
        assert!(came("b", 16, 1, "ann", None));
        // Edited: told of as it is now, once.
        assert!(!sent("b", 16, 0, "ann", None, true));
        assert!(shared.lock().unwrap().early[4].edited.is_some());
        push(LiveEvent::Deleted {
            chat_id: chat(),
            ts: 20,
            thread_parent: None,
        });
        assert_eq!(left(), [10, 30, 15, 16]);
        push(LiveEvent::Seen {
            chat_id: chat(),
            seq_no: 2,
            ts: 20,
        });
        assert_eq!(left(), [30, 15, 16]);
        push(LiveEvent::ThreadSeen {
            chat_id: chat(),
            parent: 5,
            seq_no: 1,
            ts: 15,
        });
        assert_eq!(left(), [30, 16]);
        assert!(came("a", 40, 4, "me", None));
        assert_eq!(left(), [16, 40]);
        shared.lock().unwrap().ready = true;
        assert!(!came("a", 50, 5, "ann", None));
    }

    /// Nor is one deleted while it waits for its chat, or for the list of threads, to be fetched.
    #[test]
    fn a_message_deleted_while_it_waits_is_not_told_of() {
        let waiting = |ts| Message {
            thread_parent: Some(5),
            ..crate::backend::notify::tests::msg("a", ts, "ann")
        };
        let held = |ts| LiveEvent::Upsert {
            message: Box::new(waiting(ts)),
            author: None,
            mentioned: vec![],
            alert: Default::default(),
            payload_id: None,
            changed: false,
        };
        let shared = StdMutex::new(Shared {
            ready: true,
            pending: [("a".to_owned(), vec![held(10), held(20)])].into(),
            ..Shared::default()
        });
        for ts in [10, 20] {
            let reply = (waiting(ts), None, Default::default());
            shared.lock().unwrap().thread_fetch.wait(reply);
        }
        let deleted = LiveEvent::Deleted {
            chat_id: ChatId("a".into()),
            ts: 10,
            thread_parent: Some(5),
        };
        assert!(!note_early(&shared, &deleted, serde_json::Value::Null));
        let sh = shared.lock().unwrap();
        assert_eq!(sh.pending["a"].len(), 1);
        assert_eq!(sh.thread_fetch.times(), [20]);
    }

    /// A message edited before the snapshot is there is told of as edited: with no mention of the user left, it
    /// is not one that mentions them.
    #[test]
    fn an_edit_before_the_snapshot_takes_its_mention_back() {
        let mut m = crate::backend::notify::tests::msg("a", 10, "ann");
        m.personal_mention = true;
        let edit = Message {
            text: "never mind".into(),
            personal_mention: false,
            ..m.clone()
        };
        let edited = LiveEvent::Upsert {
            message: Box::new(edit),
            author: None,
            mentioned: vec![],
            alert: Default::default(),
            payload_id: None,
            changed: true,
        };
        take_edit(&mut m, edited);
        assert_eq!((m.text.as_str(), m.personal_mention), ("never mind", false));
    }

    #[test]
    fn early_sticker_lists_keep_the_highest_version() {
        let shared = StdMutex::new(Shared::default());
        let packs = |version| LiveEvent::StickerPacks {
            list: mostik_core::stickers::StickerList {
                version,
                ids: vec![version.to_string()],
            },
        };
        for version in [2, 8, 3] {
            note_early_settings(&shared, &packs(version));
        }
        assert_eq!(shared.lock().unwrap().early_settings, [packs(8)]);
    }

    /// A setting pushed before the UI has its snapshot is kept for after it, the latest of each kind.
    #[test]
    fn settings_pushed_before_the_snapshot_are_kept() {
        let shared = StdMutex::new(Shared::default());
        let paused = |until| LiveEvent::Paused {
            pause: Some(mostik_core::Pause { until }),
        };
        let starred = LiveEvent::Starred {
            chats: vec![ChatId("a".into())],
        };
        note_early_settings(&shared, &paused(Some(1)));
        note_early_settings(&shared, &starred);
        note_early_settings(&shared, &paused(Some(2)));
        note_early_settings(
            &shared,
            &LiveEvent::Joined {
                chat_id: ChatId("a".into()),
            },
        );
        assert_eq!(
            shared.lock().unwrap().early_settings,
            [starred.clone(), paused(Some(2))]
        );
        // The snapshot is built, but not with the UI yet.
        shared.lock().unwrap().ready = true;
        note_early_settings(&shared, &paused(None));
        assert_eq!(shared.lock().unwrap().early_settings, [starred.clone(), paused(None)]);
        shared.lock().unwrap().in_place = true;
        note_early_settings(&shared, &paused(Some(3)));
        assert_eq!(shared.lock().unwrap().early_settings, [starred, paused(None)]);
    }

    /// A chat read on another device while its list is on the way: the user is known since `whoami`, so the push
    /// of the marker is taken for theirs, and the message read does not notify.
    #[test]
    fn a_read_marker_that_comes_before_the_chat_list_is_the_users() {
        let me = "01234567-89ab-cdef-0123-456789abcdef";
        let shared = StdMutex::new(Shared::default());
        let who = |id: &str| json!({ "UserInfo": { "Guid": id } });
        assert_eq!(crate::backend::connection::note_me(&shared, &who("me")), None);
        assert!(crate::backend::connection::note_me(&shared, &who(me)).is_some());
        let push = |body: serde_json::Value| {
            let known = shared.lock().unwrap().me.clone();
            let ev = convert::from_push(&body, known.as_ref()).expect("a push that says something");
            note_early(&shared, &ev, body);
            note_early_settings(&shared, &ev);
        };
        // The chat, and a thread in it.
        for chat in ["0/0/a", "100/0/a_40"] {
            push(json!({
                "ClientMessage": { "Plain": { "ChatId": chat, "PayloadId": "p", "Text": { "MessageText": "hi" } } },
                "ServerMessageInfo": { "From": { "Guid": "ann" }, "Timestamp": 50, "SeqNo": 5 },
            }));
            assert_eq!(shared.lock().unwrap().early.len(), 1);
            push(json!({
                "ClientMessage": { "SeenMarker": { "ChatId": chat, "Timestamp": 50, "SeqNo": 5 } },
                "ServerMessageInfo": { "From": { "Guid": me } },
            }));
            assert!(shared.lock().unwrap().early.is_empty());
        }
        assert!(matches!(
            shared.lock().unwrap().early_settings[..],
            [LiveEvent::Seen { seq_no: 5, .. }]
        ));
    }

    /// A chat read on another device before the UI has its snapshot is read after it: its last marker.
    #[test]
    fn read_markers_pushed_before_the_snapshot_are_kept() {
        let shared = StdMutex::new(Shared::default());
        let seen = |chat: &str, seq_no| LiveEvent::Seen {
            chat_id: ChatId(chat.into()),
            seq_no,
            ts: seq_no * 10,
        };
        for ev in [seen("a", 5), seen("b", 2), seen("a", 7), seen("a", 6), seen("b", 0)] {
            note_early_settings(&shared, &ev);
        }
        assert_eq!(shared.lock().unwrap().early_settings, [seen("b", 2), seen("a", 6)]);
        shared.lock().unwrap().in_place = true;
        note_early_settings(&shared, &seen("a", 9));
        assert_eq!(shared.lock().unwrap().early_settings, [seen("b", 2), seen("a", 6)]);
    }
}
