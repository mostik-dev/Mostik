//! Connection to Telemost: signing in and out, connecting, reconnecting after a close, and the
//! snapshot a connection starts with.
//!
//! Connection diagnostics, in a debug build or with [`PROBE_ENV`] set: every connection writes
//! `probe.json`, and the first socket events go to `probe-events.jsonl` (in the app data dir).
//! They hold only structure (keys and types) and identifier patterns: no message text, names
//! or tokens.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use mostik_core::{ChatId, ChatKind, Presence, Snapshot, User, UserId};
use mostik_ipc::cmd::{self, Out};
use mostik_yandex::convert::{self, LiveEvent};
use mostik_yandex::diag::{id_pattern, shape};
use mostik_yandex::identity;
use mostik_yandex::passport;
use mostik_yandex::session::CookieJar;
use mostik_yandex::web::{WebClient, WebError};
use mostik_yandex::wire::{self, request_id};
use mostik_yandex::xiva_client::{XivaClient, XivaError};
use serde_json::{Value, json};
use tauri::{AppHandle, Emitter, Manager};

use super::events::handle_incoming;
use super::presence::start_heartbeat;
use super::{
    AppState, Boot, Live, SIGNED_OUT_EVENT, SNAPSHOT_EVENT, Shared, emit_live, fill_profiles_cached, notify, service,
    text,
};
use crate::{call, login, store};

/// Turns on the connection diagnostics (`probe*.json`, `probe-events.jsonl`) in a release build.
const PROBE_ENV: &str = "MOSTIK_PROBE";

/// How many connections this run has begun: the number of the last one.
static CONNECTIONS: AtomicU64 = AtomicU64::new(0);

fn number_of(shared: &StdMutex<Shared>) -> u64 {
    shared.lock().map_or(0, |sh| sh.connection)
}

/// Which sign-in the backend works for. Signing in and out starts a new generation, and work
/// begun for an older one (a reconnect, a cookie refresh, a push of its connection) is dropped
/// instead of signing the user back in or writing the old cookies back.
#[derive(Default)]
pub(super) struct Session {
    generation: AtomicU64,
    /// Held while the password store is written or cleared, so that a save checked against the
    /// generation cannot land after the sign-out has deleted the session.
    store: StdMutex<()>,
}

impl Session {
    pub(super) fn current(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    pub(super) fn is_current(&self, generation: u64) -> bool {
        self.current() == generation
    }

    fn lock_store(&self) -> std::sync::MutexGuard<'_, ()> {
        self.store.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Starts a new generation (a sign-in or a sign-out) and returns it.
    pub(super) fn renew(&self) -> u64 {
        let _store = self.lock_store();
        self.generation.fetch_add(1, Ordering::SeqCst) + 1
    }

    /// Ends session `generation`; whether it was the current one.
    fn end(&self, generation: u64) -> bool {
        let _store = self.lock_store();
        self.generation
            .compare_exchange(generation, generation + 1, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
    }

    /// Saves the cookies of session `generation`, unless it has ended.
    fn save(&self, generation: u64, jar: &CookieJar) -> Result<(), String> {
        let _store = self.lock_store();
        if !self.is_current(generation) {
            return Err("the session has ended".into());
        }
        store::save(jar)
    }

    /// Deletes the saved session, unless a newer one than `generation` has replaced it.
    fn delete(&self, generation: u64) -> Result<(), String> {
        let _store = self.lock_store();
        if !self.is_current(generation) {
            return Ok(());
        }
        store::delete()
    }
}

/// The password store can wait for an unlock prompt. Keep both its calls and any wait for its
/// session lock off the async workers.
async fn store_job<T: Send + 'static, E: From<String> + Send + 'static>(
    job: impl FnOnce() -> Result<T, E> + Send + 'static,
) -> Result<T, E> {
    tauri::async_runtime::spawn_blocking(job)
        .await
        .map_err(|e| E::from(e.to_string()))?
}

async fn session_job<T: Send + 'static>(
    app: &AppHandle,
    job: impl FnOnce(&Session) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let app = app.clone();
    store_job(move || job(&app.state::<AppState>().session)).await
}

fn store_unavailable(error: String) -> String {
    eprintln!("{error}");
    cmd::SESSION_STORE_UNAVAILABLE.to_owned()
}

/// The ID of the user when Telemost has not named them (no `whoami`, no GUID in the chat IDs): one
/// that matches nobody.
pub(crate) const UNKNOWN_ME: &str = "me";

/// Whether `id` names an account: a Telemost user id (as the text of a mention has one), not the
/// stand-in [`UNKNOWN_ME`], an empty or nil one, or anything else Telemost may send in its place.
pub(crate) fn known_account(id: &str) -> bool {
    mostik_core::markup::is_guid(id) && id.bytes().any(|b| b != b'0' && b != b'-')
}

/// Who the user is by `who`, the answer to `whoami`, known to the pushes from now on: a read marker from another
/// device or the user's own message may come before the chat list does. An empty or strange ID names nobody:
/// then the history says who it is, if it can.
pub(super) fn note_me(shared: &StdMutex<Shared>, who: &Value) -> Option<UserId> {
    let guid = who.pointer("/UserInfo/Guid").and_then(Value::as_str)?;
    let me = known_account(guid).then(|| UserId(guid.to_owned()))?;
    if let Ok(mut sh) = shared.lock() {
        sh.me = Some(me.clone());
    }
    Some(me)
}

/// What became of a connection made ([`install`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Installed {
    /// It is the connection now.
    Yes,
    /// A newer connection of the session is there: this one closed while it was being prepared, and
    /// [`reconnect_loop`] was faster.
    Overtaken,
    /// The session has ended meanwhile.
    Ended,
}

/// What becomes of connection `number`: the session is still the `current` one or not, and `there`
/// is the number of the connection it has already.
fn place(current: bool, there: Option<u64>, number: u64) -> Installed {
    match there {
        _ if !current => Installed::Ended,
        Some(there) if there > number => Installed::Overtaken,
        _ => Installed::Yes,
    }
}

/// Makes `live` the connection and starts its work: the heartbeat (once per run) and the service
/// chats, which also catches up on their changes made while offline. Not in place of a newer one, nor
/// when session `generation` has ended meanwhile. The files the UI may save and play are those of its account
/// from then on: of `messages` (its snapshot), and of the messages pushed while it connected.
async fn install(
    app: &AppHandle,
    state: &AppState,
    generation: u64,
    live: Live,
    messages: &[mostik_core::Message],
) -> Installed {
    // Chats left while offline (on another device): the grants of them end (see below).
    let known: Option<std::collections::BTreeSet<String>> =
        live.shared.lock().ok().map(|sh| sh.titles.keys().cloned().collect());
    let me = live.me.0.clone();
    let live = Arc::new(live);
    {
        let mut slot = state.live.lock().await;
        let there = slot.as_ref().map(|l| number_of(&l.shared));
        let placed = place(state.session.is_current(generation), there, number_of(&live.shared));
        if placed != Installed::Yes {
            return placed;
        }
        // A reconnection that came back as another account (the saved session changed meanwhile,
        // by another Mostik on macOS, say): what the plugins were given for the one before ends,
        // and they wait until the new one is known to be the data's. Under the lock the session's
        // connection is replaced under, after its check: a connection of an ended session
        // changes nothing of the next one's.
        if slot.as_ref().is_some_and(|l| l.me.0 != me) {
            super::files::end_session(state);
            super::plugins::end_account(app);
        }
        // The videos of the account before stop, and their addresses go: also when neither account
        // was named, for then the two connections may be two people (see `files::Owner`).
        super::video::switch(slot.as_ref().map(|l| l.owner()).as_ref(), &live.owner());
        if let Some(known) = &known {
            super::plugins::keep_chats(app, Some(generation), |c| known.contains(c));
        }
        // Only a connection that is made changes whose the files are: one that closed at once has
        // no say over those of the account before.
        // The files known first, the connection's list after, as everywhere: a push that finds the
        // list gone waits for the files to be this connection's.
        super::files::install_files(&state.known_files, &live.shared, &live.owner(), messages);
        // A call opened under another account is not this one's to show or invite to.
        crate::call::note_account(app, super::call_owner(&live));
        *slot = Some(live.clone());
    }
    super::plugins::note_connected(app);
    super::chats::learn_folders(app, generation, &live);
    // Another account than the one the plugins' data are of: they go first, as at a sign-out (an
    // expired session keeps them for the same account signing in again). Apart from connecting:
    // the password store this may need can take its time (an unlock prompt), and no plugin runs
    // until it is done (see `plugins::account_known`, which tries again).
    {
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            super::plugins::note_account(&app, &me, generation).await;
            // Also when the account was known already: a chat left meanwhile on another device ends
            // the lasting grants of it.
            super::plugins::restore_grants(&app).await;
        });
    }
    start_heartbeat(app);
    service::start(app.clone(), live);
    Installed::Yes
}

/// The login screen's reason when Telemost no longer accepts the saved session.
fn session_expired(app: &AppHandle) -> &'static str {
    text(
        app,
        "Сессия Яндекс ID недействительна, войдите снова.",
        "Your Yandex ID session has expired. Please sign in again.",
    )
}

#[tauri::command]
pub async fn bootstrap(app: AppHandle, state: tauri::State<'_, AppState>) -> Result<Out<cmd::Bootstrap>, String> {
    let generation = state.session.current();
    match store_job(store::load).await {
        Ok(None) => Ok(Boot::NeedLogin { reason: None }),
        Ok(Some(jar)) => connect(&app, &state, jar, false, generation).await,
        Err(store::LoadError::Corrupt) => Ok(Boot::NeedLogin {
            reason: Some(cmd::SAVED_SESSION_CORRUPT.into()),
        }),
        Err(store::LoadError::Unavailable(e)) => Err(store_unavailable(e)),
    }
}

/// The user does not wait for the next attempt of [`reconnect`]. One under way is not disturbed.
#[tauri::command]
pub async fn connect_now(state: tauri::State<'_, AppState>) -> Result<Out<cmd::ConnectNow>, String> {
    state.connect_now.notify_waiters();
    Ok(())
}

#[tauri::command]
pub async fn login(app: AppHandle, state: tauri::State<'_, AppState>) -> Result<Out<cmd::Login>, String> {
    let rx = login::open(&app)?;
    let jar = rx.await.map_err(|_| {
        text(
            &app,
            "Вход отменён: окно Яндекс ID закрыто.",
            "Sign-in cancelled: the Yandex ID window was closed.",
        )
        .to_owned()
    })?;
    let saved = jar.clone();
    let generation = session_job(&app, move |session| {
        let generation = session.renew();
        session.save(generation, &saved)?;
        Ok(generation)
    })
    .await
    .map_err(store_unavailable)?;
    connect(&app, &state, jar, true, generation).await
}

/// "Sign out": ends the Yandex ID session on the server, as the Telemost web client does, then
/// forgets it here: the password store entry, the connection, the call and what the account
/// left on disk. The app is signed out in any case; an error says what did not work out, and
/// the UI shows it on the login screen.
#[tauri::command]
pub async fn logout(app: AppHandle, state: tauri::State<'_, AppState>) -> Result<Out<cmd::Logout>, String> {
    // The plugins' grants first, before anything is waited for.
    super::plugins::end_session(&state);
    // A call with a person ends for them while there is a session to end it in; Telemost not answering holds
    // the sign-out only for a moment (#146).
    call::shutdown_session(&app).await;
    // From here on nothing of the old session is saved again or reconnected.
    let generation = session_job(&app, |session| Ok(session.renew())).await.map_err(|e| {
        eprintln!("{e}");
        cmd::SESSION_DELETE_FAILED.to_owned()
    })?;
    let live = end_session(&app, &state).await;
    super::plugins::end_lasting(&app);
    let jar = match live {
        Some(live) => Ok(Some(live.web.jar().clone())),
        None => match store_job(store::load).await {
            Ok(jar) => Ok(jar),
            Err(store::LoadError::Corrupt) => Ok(None),
            Err(store::LoadError::Unavailable(e)) => Err(store_unavailable(e)),
        },
    };
    let revoked = match jar {
        Ok(Some(jar)) => passport::logout(&jar, &identity::user_agent(identity::BROWSER_UA))
            .await
            .map_err(|e| {
                format!(
                    "{}: {e}",
                    text(
                        &app,
                        "Яндекс ID не завершил сессию, она может оставаться действующей",
                        "Yandex ID did not end the session, it may still be valid"
                    )
                )
            }),
        Ok(None) => Ok(()),
        Err(e) => Err(e),
    };
    let deleted = session_job(&app, move |session| session.delete(generation))
        .await
        .map_err(|e| {
            eprintln!("{e}");
            cmd::SESSION_DELETE_FAILED.to_owned()
        });
    forget_local_data(&app, generation).await;
    // A session left in the password store comes back at the next start: that one matters most.
    deleted.and(revoked)
}

/// Ends the session in this app, the same way for a sign-out and for a session Telemost no longer
/// accepts; the caller has started a new generation already, so the work of the old one stops.
/// What the session holds in memory goes: the connection (returned, for a sign-out to reach
/// Yandex ID with its cookies), the call and its browser profile with the cookies, the voice
/// player, the addresses videos play from, the incoming ring, the files the user allowed for
/// sending and saving, the people fetched and the chats plugins were allowed to read.
async fn end_session(app: &AppHandle, state: &AppState) -> Option<Arc<Live>> {
    // The plugins' grants first, before anything is waited for.
    super::plugins::end_session(state);
    super::voice::forget();
    super::video::forget();
    let live = state.live.lock().await.take();
    super::files::end_session(state);
    call::shutdown_session(app).await;
    crate::ring::forget(app);
    if let Ok(mut known) = state.known_files.lock() {
        known.clear();
    }
    if let Ok(mut known) = state.known_calls.lock() {
        known.clear();
    }
    if let Ok(mut profiles) = state.profiles.lock() {
        *profiles = super::ProfileCache::default();
    }
    live
}

/// Removes what the signed-out account left on this computer: the diagnostic probes (they name
/// its cookies and chats), the custom emoji cache, the list of where its attachments were saved,
/// the plugins' storage and log, and the cookies and caches of the main window. The UI clears its own `localStorage` keys.
async fn forget_local_data(app: &AppHandle, generation: u64) {
    if let Ok(dir) = app.path().app_data_dir()
        && let Ok(entries) = std::fs::read_dir(dir)
    {
        // The session is renewed already: a download ending now does not write the list again.
        let _saved = super::files::lock_saved_files();
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with("probe") || name.starts_with(super::files::SAVED_FILES) {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
    // The page's cookies and caches first: nothing below (the password store, say) holds them.
    if let Some(main) = app.get_webview_window("main") {
        crate::webview::forget_site_data(&main, crate::webview::SiteData::CookiesAndCaches);
    }
    service::forget_account(app).await;
    // Only while the sign-out's session is the current one: an account that signed in meanwhile
    // keeps its plugins' data.
    super::plugins::forget_account(app, Some(generation)).await;
    super::avatars::forget(app);
}

fn err_json(e: impl ToString) -> Value {
    json!({ "error": e.to_string() })
}

/// Whether the connection diagnostics are on: in a debug build, or with `MOSTIK_PROBE=1`.
pub(crate) fn probing() -> bool {
    static ON: std::sync::LazyLock<bool> =
        std::sync::LazyLock::new(|| cfg!(debug_assertions) || std::env::var(PROBE_ENV).is_ok_and(|v| v == "1"));
    *ON
}

/// Writes diagnostics file `name` into the app data dir, when they are on ([`probing`]).
pub(crate) fn write_probe(app: &AppHandle, name: &str, probe: &Value) {
    if !probing() {
        return;
    }
    if let Ok(dir) = app.path().app_data_dir() {
        let _ = crate::folders::make(&dir);
        let _ = std::fs::write(dir.join(name), serde_json::to_string_pretty(probe).unwrap_or_default());
    }
}

/// `signed_in`: the session has just come from the login window, so a rejection means the
/// sign-in did not go through rather than an expired session. `generation`: see [`Session`].
async fn connect(
    app: &AppHandle,
    state: &AppState,
    jar: CookieJar,
    signed_in: bool,
    generation: u64,
) -> Result<Boot, String> {
    let before = state.live.lock().await.as_ref().map_or(0, |l| number_of(&l.shared));
    match connect_probed(app, state, jar, generation).await {
        Ok((snapshot, live)) => {
            let connection = number_of(&live.shared);
            let shared = live.shared.clone();
            match install(app, state, generation, live, &snapshot.messages).await {
                // The UI starts afresh with this chat list: nothing in it is news to notify of.
                Installed::Yes => {
                    super::notify::sync_read_chats(app, &snapshot.chats);
                    if let Ok(mut gap) = state.gap.lock() {
                        *gap = None;
                    }
                    super::events::take_early_settings(app, &shared);
                    super::events::take_early(app, &shared, None);
                    // Its close may have gone to the loop of the session before, which has ended since.
                    if !connected(state, generation, 0).await {
                        tauri::async_runtime::spawn(go_on_connecting(app.clone(), generation, connection));
                    }
                }
                // The UI has, or is about to get, the snapshot of the newer one.
                Installed::Overtaken => {}
                Installed::Ended => return Ok(Boot::NeedLogin { reason: None }),
            }
            Ok(Boot::Ready {
                connection,
                snapshot: Box::new(snapshot),
            })
        }
        Err(ConnectError::Unauthorized) => {
            if let Err(e) = session_job(app, move |session| session.delete(generation)).await {
                eprintln!("{e}");
            }
            let reason = if signed_in {
                text(
                    app,
                    "Телемост не принял вход через Яндекс ID. Попробуйте войти ещё раз.",
                    "Telemost did not accept the Yandex ID sign-in. Please try again.",
                )
            } else {
                session_expired(app)
            };
            Ok(Boot::NeedLogin {
                reason: Some(reason.into()),
            })
        }
        Err(ConnectError::Other(e)) => {
            tauri::async_runtime::spawn(go_on_connecting(app.clone(), generation, before));
            Ok(Boot::Connecting { reason: e })
        }
    }
}

/// A start or a sign-in did not connect, though Telemost has not refused session `generation`: no network
/// yet, say. Connects it like one that lost its connection, once [`reconnect_loop`] is free: it may still be
/// at work for the session before, or for this one. `after`: see [`reconnect`].
async fn go_on_connecting(app: AppHandle, generation: u64, after: u64) {
    let state = app.state::<AppState>();
    while state.reconnecting.load(Ordering::SeqCst) {
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    reconnect_loop(app.clone(), generation, after).await;
}

/// Whether session `generation` has a connection that is up, a later one than number `after`.
async fn connected(state: &AppState, generation: u64, after: u64) -> bool {
    let live = state.live.lock().await;
    live.as_ref()
        .is_some_and(|l| l.session == generation && number_of(&l.shared) > after && !l.xiva.is_closed())
}

enum ConnectError {
    Unauthorized,
    Other(String),
}

impl From<WebError> for ConnectError {
    fn from(e: WebError) -> Self {
        match e {
            WebError::Unauthorized => ConnectError::Unauthorized,
            other => ConnectError::Other(page_failure(&other)),
        }
    }
}

/// Why the page of Telemost did not load, as the UI knows it (see `mostik_ipc::cmd`).
fn page_failure(e: &WebError) -> String {
    match e {
        // Not the page there should be: what it lacks says nothing to the user.
        WebError::MissingParam(name) => format!("{}the page with {name}", cmd::NOT_RETURNED),
        WebError::BadResponse(why) => format!("{}the page: {why}", cmd::NOT_RETURNED),
        WebError::Net(_) => format!("{}{e}", cmd::NETWORK),
        _ => e.to_string(),
    }
}

/// Why the socket did not open, as the UI knows it (see `mostik_ipc::cmd`).
fn socket_failure(e: &XivaError) -> String {
    match (e, e.refused_with()) {
        (_, Some(status)) if status >= 500 => format!("WebSocket: {}{status})", cmd::NOT_RESPONDING),
        (_, Some(status)) => format!("{}: HTTP {status}", cmd::REQUEST_REJECTED),
        (XivaError::ConnectTimeout(seconds), _) => format!("{}the connection within {seconds} s", cmd::NO_ANSWER),
        _ => format!("{}{e}", cmd::NETWORK),
    }
}

/// Reconnects session `generation` after its connection closed. One loop at a time: the closes
/// that come while it runs are its own business. `after`: see [`reconnect`].
pub(super) async fn reconnect_loop(app: AppHandle, mut generation: u64, mut after: u64) {
    let state = app.state::<AppState>();
    loop {
        if state.reconnecting.swap(true, Ordering::SeqCst) {
            return;
        }
        let reconnected = reconnect(&app, &state, generation, after).await;
        state.reconnecting.store(false, Ordering::SeqCst);
        // A connection that closed while the flag turned its own reconnection away would
        // otherwise stay dead: the new one closing at once, or that of a sign-in that came
        // while this loop still worked for the session before.
        let dead = {
            let live = state.live.lock().await;
            live.as_ref()
                .filter(|l| l.xiva.is_closed())
                .map(|l| number_of(&l.shared))
        };
        let ended = !state.session.is_current(generation);
        let Some(connection) = dead.filter(|_| reconnected || ended) else {
            return;
        };
        generation = state.session.current();
        after = connection;
        eprintln!("reconnect: the connection closed while reconnecting");
        emit_live(&app, connection, LiveEvent::Connection { online: false });
    }
}

/// Connects session `generation` again and again, with growing pauses, until a connection is
/// up (`true`), there is no session to connect with or it has ended (`false`). `after` is the number of the
/// connection there was: a later one has given the page its chats, this one may not have.
async fn reconnect(app: &AppHandle, state: &AppState, generation: u64, after: u64) -> bool {
    let mut attempt = 0;
    // A start that has not connected waits for the chats on the screen: it is told why there are none yet.
    // Not of a session another one has taken the place of meanwhile.
    let failed = |reason: String| {
        if state.session.is_current(generation) {
            let _ = app.emit(SNAPSHOT_EVENT, &Boot::Connecting { reason });
        }
    };
    loop {
        tokio::select! {
            () = tokio::time::sleep(reconnect_pause(attempt, random())) => attempt = attempt.saturating_add(1),
            () = state.connect_now.notified() => attempt = 0,
        }
        // Signed out meanwhile: nothing to restore.
        if !state.session.is_current(generation) {
            return false;
        }
        // The page has asked for one meanwhile: another would open the chats again and notify twice.
        if connected(state, generation, after).await {
            return true;
        }
        let saved = store_job(store::load).await;
        if !state.session.is_current(generation) {
            return false;
        }
        let jar = match reconnect_with(saved) {
            ReconnectWith::Session(jar) => jar,
            ReconnectWith::SignOut(reason) => {
                reconnect_ended(app, state, generation, reason).await;
                return false;
            }
            ReconnectWith::Retry => {
                failed(cmd::SESSION_STORE_UNAVAILABLE.into());
                continue;
            }
        };
        match connect_probed(app, state, jar, generation).await {
            // Its close went to a reconnection that this loop turned away: try again.
            Ok((_, live)) if live.xiva.is_closed() => {
                eprintln!("reconnect: the new connection closed at once");
                failed(cmd::CONNECTION_CLOSED.into());
            }
            Ok((snapshot, live)) => {
                let shared = live.shared.clone();
                match install(app, state, generation, live, &snapshot.messages).await {
                    Installed::Yes => {}
                    // A sign-in made one meanwhile: it is the session's.
                    Installed::Overtaken => return true,
                    Installed::Ended => return false,
                }
                super::notify::sync_read_chats(app, &snapshot.chats);
                let connection = number_of(&shared);
                emit_live(app, connection, LiveEvent::Connection { online: true });
                let read = read_up_to(&snapshot);
                let snapshot = Box::new(snapshot);
                let _ = app.emit(SNAPSHOT_EVENT, &Boot::Ready { connection, snapshot });
                notify_missed(app, &shared, &read);
                return true;
            }
            Err(ConnectError::Unauthorized) => {
                if !state.session.is_current(generation) {
                    return false;
                }
                if let Err(e) = session_job(app, move |session| session.delete(generation)).await {
                    eprintln!("{e}");
                }
                reconnect_ended(app, state, generation, session_expired(app)).await;
                return false;
            }
            Err(ConnectError::Other(e)) => {
                eprintln!("reconnect failed: {e}");
                failed(e);
            }
        }
    }
}

enum ReconnectWith {
    Session(CookieJar),
    SignOut(&'static str),
    Retry,
}

fn reconnect_with(saved: Result<Option<CookieJar>, store::LoadError>) -> ReconnectWith {
    match saved {
        Ok(Some(jar)) => ReconnectWith::Session(jar),
        Ok(None) => ReconnectWith::SignOut(cmd::SAVED_SESSION_MISSING),
        Err(store::LoadError::Corrupt) => ReconnectWith::SignOut(cmd::SAVED_SESSION_CORRUPT),
        Err(store::LoadError::Unavailable(e)) => {
            eprintln!("reconnect: {e}");
            ReconnectWith::Retry
        }
    }
}

/// A lost session ends like a sign-out. Local data stays for the same account to sign in again.
async fn reconnect_ended(app: &AppHandle, state: &AppState, generation: u64, reason: &str) {
    match session_job(app, move |session| Ok(session.end(generation))).await {
        Ok(true) => {
            drop(end_session(app, state).await);
            if state.session.is_current(generation + 1) {
                let _ = app.emit(SIGNED_OUT_EVENT, reason);
            }
        }
        Ok(false) => {}
        Err(e) => eprintln!("{e}"),
    }
}

/// Notifies of the messages that came while the connection was down (`Shared::missed`), after the
/// UI has the chat list they are in, then of those that came while this one was prepared. The gap is
/// closed: the next drop starts one of its own. `read` is how far the chats are read ([`read_up_to`]).
fn notify_missed(app: &AppHandle, shared: &Arc<StdMutex<Shared>>, read: &BTreeMap<ChatId, u64>) {
    let gap = app.state::<AppState>().gap.lock().ok().and_then(|mut gap| gap.take());
    let missed = shared
        .lock()
        .map(|mut sh| std::mem::take(&mut sh.missed))
        .unwrap_or_default();
    if !missed.is_empty() {
        eprintln!(
            "reconnect: {} chats got messages while the connection was down",
            missed.len()
        );
    }
    super::events::take_early_settings(app, shared);
    for (m, alert) in &missed {
        notify::notify(app, shared, m, None, *alert);
    }
    let seen = |m: &mostik_core::Message| {
        // A reply lives in the chat of its thread, its time says nothing of this one.
        let before = m.thread_parent.is_none() && gap.as_ref().is_some_and(|gap| gap.saw(&m.chat_id, m.ts));
        let read = m.thread_parent.is_none() && m.seq_no > 0 && read.get(&m.chat_id).is_some_and(|n| m.seq_no <= *n);
        before
            || read
            || missed
                .iter()
                .any(|(told, _)| (&told.chat_id, told.ts) == (&m.chat_id, m.ts))
    };
    super::events::take_early(app, shared, Some(&seen));
}

/// The number of the last message read in each chat of `snapshot`, where it says.
fn read_up_to(snapshot: &Snapshot) -> BTreeMap<ChatId, u64> {
    let read = |ch: &mostik_core::Chat| if ch.unread == 0 { Some(ch.last_seq) } else { ch.seen_seq };
    snapshot
        .chats
        .iter()
        .filter_map(|ch| Some((ch.id.clone(), read(ch)?)))
        .collect()
}

/// The pause before reconnection attempt `attempt` (from 0): 4, 8, 16 … 60 s, each stretched by
/// up to a half at random (`random` is any number), so that clients cut off together (a
/// Telemost restart, a network change at an office) do not come back all at once. Not less than
/// 4 s at first: after Telemost drops the connection, the network to it often stays broken for
/// 2–3 s more, and an attempt that early failed one time in four.
fn reconnect_pause(attempt: u32, random: u64) -> Duration {
    let base = 4_000u64.saturating_mul(1 << attempt.min(4)).min(60_000);
    Duration::from_millis(base + random % (base / 2 + 1))
}

/// A random number, for the jitter of [`reconnect_pause`]: std's hasher keys are random.
fn random() -> u64 {
    use std::hash::BuildHasher;
    std::collections::hash_map::RandomState::new().hash_one(std::time::Instant::now())
}

/// Chat count and chat ID patterns of a `history` response, for the probe.
pub(super) fn id_patterns(v: &Value) -> Value {
    let chats = v.get("Chats").and_then(Value::as_array);
    let patterns: BTreeSet<String> = chats
        .into_iter()
        .flatten()
        .filter_map(|c| c.get("ChatId").and_then(Value::as_str))
        .map(id_pattern)
        .collect();
    json!({ "chats": chats.map_or(0, Vec::len), "id_patterns": patterns })
}

/// `whoami` over the socket, tried a few times: an answer without `UserInfo` counts as a failure.
/// Every attempt goes to the probe; `Null` if none succeeded.
async fn whoami(xiva: &XivaClient, probe: &mut Value) -> Value {
    let mut attempts = Vec::new();
    for _ in 0..3 {
        let who = xiva.call("whoami", &json!({ "RequestId": request_id() }), 10).await;
        attempts.push(who.as_ref().map(shape).unwrap_or_else(err_json));
        match who {
            Ok(v)
                if v.pointer("/UserInfo/Guid")
                    .and_then(Value::as_str)
                    .is_some_and(known_account) =>
            {
                probe["ws_whoami"] = json!(attempts);
                return v;
            }
            Err(XivaError::Closed) => break,
            _ => tokio::time::sleep(Duration::from_millis(500)).await,
        }
    }
    probe["ws_whoami"] = json!(attempts);
    Value::Null
}

/// [`connect_inner`], with what it found out written to `probe.json` (see [`probing`]).
async fn connect_probed(
    app: &AppHandle,
    state: &AppState,
    jar: CookieJar,
    generation: u64,
) -> Result<(Snapshot, Live), ConnectError> {
    let mut probe = json!({ "client": identity::ua_suffix() });
    let result = connect_inner(app, state, jar, generation, &mut probe).await;
    write_probe(app, "probe.json", &probe);
    if let Ok((snapshot, _)) = &result {
        super::calls::with_calls(state, generation, |known| known.adopt(&snapshot.me));
        super::calls::note_calls(state, generation, &snapshot.me, &snapshot.messages, false);
    }
    result
}

/// The chat list from Telemost's answer `list`. An error answer (`{"Status": 13, "Details": …}`) has no
/// chats: taken for the list, it would leave the sidebar empty, so the connection is tried again instead.
fn chat_list_answer(list: Value) -> Result<Value, String> {
    let chats = list.get("Chats").and_then(Value::as_array);
    let status = list.get("Status").and_then(Value::as_u64).is_some_and(|s| s > 1);
    let errors = list
        .get("ErrorInfos")
        .and_then(Value::as_array)
        .is_some_and(|errors| !errors.is_empty());
    if (status || errors) && chats.is_none_or(Vec::is_empty) {
        return Err(shape(&list).to_string());
    }
    Ok(list)
}

fn check_session(jar: &CookieJar) -> Result<(), ConnectError> {
    jar.has_session().then_some(()).ok_or(ConnectError::Unauthorized)
}

async fn connect_inner(
    app: &AppHandle,
    state: &AppState,
    jar: CookieJar,
    generation: u64,
    probe: &mut Value,
) -> Result<(Snapshot, Live), ConnectError> {
    check_session(&jar)?;
    let ua = identity::user_agent(identity::BROWSER_UA);
    probe["cookies"] = json!(
        jar.cookies
            .iter()
            .map(|c| format!("{}@{}", c.name, c.domain))
            .collect::<Vec<_>>()
    );
    let saved = jar.clone();
    let mut web = WebClient::new(jar, ua.clone())?;

    let page = web.load_page().await;
    probe["page"] = match &page {
        Ok(p) => json!({ "puid_len": p.puid.len(), "service_id": p.service_id.is_some(), "logged_in": p.logged_in }),
        Err(e) => err_json(e),
    };
    probe["page"]["hops"] = json!(web.page_hops);
    let page = page?;
    // The page refreshed some cookies on its redirects: keep them for the next start.
    if web.jar() != &saved {
        let jar = web.jar().clone();
        let saved = session_job(app, move |session| session.save(generation, &jar)).await;
        probe["page"]["jar_saved"] = json!(saved.is_ok());
    }

    let shared = Arc::new(StdMutex::new(Shared {
        connection: CONNECTIONS.fetch_add(1, Ordering::SeqCst) + 1,
        early_files: Some(Vec::new()),
        ..Shared::default()
    }));
    let (handler_app, handler_shared, diag) = (app.clone(), shared.clone(), state.diag_events.clone());
    let xiva = XivaClient::connect(web.jar(), &ua, &page.puid, move |incoming| {
        // The connection of a session that has ended (signed out) has nothing more to say.
        if handler_app.state::<AppState>().session.is_current(generation) {
            handle_incoming(&handler_app, &handler_shared, &diag, generation, incoming)
        }
    })
    .await
    .map_err(|e| {
        probe["xiva"] = err_json(&e);
        ConnectError::Other(socket_failure(&e))
    })?;
    probe["xiva"] = json!({ "connected": true });

    // Xiva may ignore requests sent before it has subscribed the socket, so wait for that first.
    probe["subscription"] = json!(xiva.wait_subscription(Duration::from_secs(5)).await.is_some());
    let who = whoami(&xiva, probe).await;
    let guid = note_me(&shared, &who);

    let list = xiva.call("history", &wire::chat_list(0), 40).await;
    probe["history"] = list.as_ref().map(id_patterns).unwrap_or_else(err_json);
    let list = list
        .map_err(|e| e.to_string())
        .and_then(chat_list_answer)
        .map_err(|e| ConnectError::Other(format!("Telemost did not return the chat list: {e}")))?;

    // Without `whoami` every direct chat would show its first member, often yourself: take the
    // GUID from the chat IDs and the name, photo and organization from the directory instead.
    let (who, known_me) = match guid {
        Some(me) => (who, Some(me)),
        None => match convert::own_guid(&list).filter(|me| known_account(&me.0)) {
            Some(me) => {
                let profile = web.rpc("get_users_data", json!({ "guids": [me.0] })).await;
                probe["me_fallback"] = profile.as_ref().map(shape).unwrap_or_else(err_json);
                let profile = profile
                    .ok()
                    .and_then(|v| convert::profiles(&v).into_iter().find(|p| p.id == me));
                (convert::whoami_from_profile(&me, profile.as_ref()), Some(me))
            }
            None => {
                probe["me_fallback"] = json!("unknown");
                (Value::Null, None)
            }
        },
    };
    if let Some(me) = &known_me
        && let Ok(mut sh) = shared.lock()
    {
        // Known before the rest of the snapshot, so pushes arriving meanwhile recognise our own messages.
        sh.me = Some(me.clone());
    }
    let me_name = who
        .pointer("/UserInfo/DisplayName")
        .and_then(Value::as_str)
        .filter(|n| !n.is_empty())
        .map(str::to_owned);
    let organization = who
        .pointer("/UserInfo/OrganizationInfos/0/OrganizationName")
        .and_then(Value::as_str)
        .filter(|n| !n.is_empty())
        .unwrap_or("Telemost")
        .to_owned();

    let mut data = convert::from_history(&list, known_me.as_ref());
    let service_chats = match &known_me {
        Some(me) => service::detect(app, &mut web, &list, me).await,
        None => vec![],
    };
    probe["service_chats"] = json!(service_chats.len());
    // The groups the list does not tell whether they are open: asked about below.
    let service_ids: Vec<ChatId> = service_chats.iter().map(|s| ChatId(s.id.clone())).collect();
    let unknown = super::chats::listed_visibility(state, generation, known_me.as_ref(), &mut data, &service_ids);
    // The chat with oneself, as in Slack: create it if it does not exist yet (the call is idempotent).
    if let Some(me) = &known_me
        && !data.chats.iter().any(|c| c.id == convert::notes_chat_id(me))
    {
        match web.rpc("create_private_chat", json!({ "guid": me.0 })).await {
            Ok(v) if v.get("status").and_then(Value::as_str) == Some("ok") => {
                data.chats.push(convert::notes_chat(me));
                probe["notes"] = json!("created");
            }
            Ok(v) => probe["notes"] = json!({ "code": v.pointer("/data/code") }),
            Err(e) => probe["notes"] = err_json(e),
        }
    } else {
        probe["notes"] = json!("exists");
    }
    let last = std::mem::take(&mut data.last);
    let alerts = std::mem::take(&mut data.alerts);
    // The snapshot and the connection need an ID even for a user nothing named: one that
    // matches nobody.
    let me_id = known_me.clone().unwrap_or_else(|| UserId(UNKNOWN_ME.into()));
    let me = User {
        presence: Presence::Online,
        avatar: who
            .pointer("/UserInfo/AvatarId")
            .and_then(Value::as_str)
            .filter(|a| !a.is_empty())
            .map(str::to_owned),
        ..User::named(me_id.clone(), me_name.unwrap_or_else(|| "You".into()))
    };
    let mut snapshot = convert::snapshot(me, organization, data);
    snapshot.organization_avatar = who
        .pointer("/UserInfo/OrganizationInfos/0/AvatarId")
        .and_then(Value::as_str)
        .filter(|a| !a.is_empty())
        .map(str::to_owned);
    snapshot.organizations = who
        .pointer("/UserInfo/OrganizationInfos")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|o| {
            Some(mostik_core::Organization {
                id: o.get("OrganizationId").and_then(convert::uint)?,
                name: o
                    .get("OrganizationName")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                avatar: o
                    .get("AvatarId")
                    .and_then(Value::as_str)
                    .filter(|a| !a.is_empty())
                    .map(str::to_owned),
            })
        })
        .collect();
    // Whether those groups are open is asked meanwhile, not to keep the connection longer.
    let mut asking = web.clone_light();
    let (filled, told) = tokio::join!(
        fill_profiles_cached(state, generation, &web, &mut snapshot.users),
        super::chats::ask_visibility_briefly(&mut asking, &unknown),
    );
    probe["profiles_filled"] = json!(filled);
    probe["visibility"] = json!({ "asked": unknown.len(), "told": told.len() });
    super::chats::settle_visibility(
        state,
        generation,
        known_me.as_ref(),
        told,
        &unknown,
        &mut snapshot.chats,
    );
    match web.buckets().await {
        Ok(b) => {
            convert::apply_buckets(&mut snapshot, &b);
            // An answer without them says nothing of them.
            if convert::has_folders(&b)
                && let Ok(mut sh) = shared.lock()
                && sh.folders.is_none()
            {
                sh.folders = Some(snapshot.folders.clone());
            }
            probe["buckets"] = json!(b.get("status"));
        }
        Err(e) => probe["buckets"] = err_json(e),
    }
    let service_chats = service::hide(&mut snapshot, service_chats);
    if let Ok(mut sh) = shared.lock() {
        sh.me = known_me.clone();
        sh.paused = snapshot.paused;
        sh.service = service_chats.iter().map(|s| s.id.clone()).collect();
        sh.service_chats = service_chats;
        sh.orgs = snapshot.organizations.iter().map(|o| o.id).collect();
        // Pushes that arrived while connecting may already be newer than the history.
        for (chat, at) in last {
            sh.advance_last(chat, at);
        }
        sh.muted
            .extend(snapshot.thread_mutings.iter().map(|(id, level)| (id.0.clone(), *level)));
        for ch in &snapshot.chats {
            if ch.muted {
                sh.muted.insert(ch.id.0.clone(), ch.notify_level());
            }
            let peer_name = match &ch.kind {
                ChatKind::Direct { peer } => Some(
                    snapshot
                        .user(peer)
                        .map_or_else(|| ch.name.clone(), |u| u.display_name.clone()),
                ),
                _ => None,
            };
            let title = mostik_core::notification_title(ch, peer_name.as_deref());
            sh.titles.insert(ch.id.0.clone(), title);
            if !ch.organizations.is_empty() {
                sh.chat_orgs.insert(ch.id.0.clone(), ch.organizations.clone());
            }
        }
        sh.learn_names(&snapshot.users);
        sh.channels = snapshot.mention_channels();
        sh.ready = true;
        // What came while the connection before this one was down notifies once this one is in
        // place (see `notify_missed`). The gap stays until then: a connection that closes at once
        // leaves it to the next one. What it knew of the threads carries over too, until the UI
        // fetches their list again.
        if let Ok(gap) = state.gap.lock()
            && let Some(gap) = gap.as_ref().filter(|g| g.carries_to(generation, known_me.as_ref()))
        {
            // Not the threads left since this connection came up.
            let followed: Vec<_> = gap.followed.iter().filter(|k| !sh.left.contains(*k)).cloned().collect();
            sh.followed.extend(followed);
            sh.not_followed.extend(gap.not_followed.iter().cloned());
            sh.missed = notify::missed(gap, &snapshot.chats, &snapshot.messages, &alerts, known_me.as_ref());
            probe["missed"] = json!(sh.missed.len());
        }
    }
    probe["snapshot"] = json!({
        "chats": snapshot.chats.len(),
        "users": snapshot.users.len(),
        "messages": snapshot.messages.len(),
        "direct": snapshot.chats.iter().filter(|c| matches!(c.kind, ChatKind::Direct { .. })).count(),
        "me_known": known_me.is_some(),
        "with_avatar": snapshot.users.iter().filter(|u| u.avatar.is_some()).count(),
        "org_avatar": snapshot.organization_avatar.is_some(),
    });
    Ok((
        snapshot,
        Live {
            files: StdMutex::default(),
            downloads: StdMutex::default(),
            web,
            xiva,
            me: me_id,
            session: generation,
            user_agent: ua,
            service_id: page.service_id,
            scheduling: page.scheduling,
            shared,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::{Installed, page_failure, place, reconnect_pause, socket_failure};
    use serde_json::json;
    use std::time::Duration;

    /// Why there is no connection shows on the sign-in screen: the UI knows each of these by its words.
    #[test]
    fn a_failed_connection_reads_as_the_ui_expects() {
        use mostik_ipc::cmd;
        use mostik_yandex::net::NetError;
        use mostik_yandex::web::WebError;
        use mostik_yandex::xiva_client::XivaError;
        let slow = socket_failure(&XivaError::ConnectTimeout(20));
        assert!(slow.starts_with(cmd::NO_ANSWER), "{slow}");
        let reset = || NetError::Io(std::io::ErrorKind::ConnectionReset.into());
        for cut in [socket_failure(&reset().into()), page_failure(&reset().into())] {
            assert!(cut.starts_with(cmd::NETWORK), "{cut}");
        }
        for page in [
            WebError::MissingParam("puid"),
            WebError::BadResponse("page: HTTP 404".into()),
        ] {
            let page = page_failure(&page);
            assert!(page.starts_with(cmd::NOT_RETURNED), "{page}");
        }
        let down = WebError::Unavailable {
            method: "page".into(),
            status: 503,
        };
        assert_eq!(page_failure(&down), format!("page: {}503)", cmd::NOT_RESPONDING));
    }

    /// The first connection, closed while it was being prepared, does not take the place of the one
    /// made after it.
    #[test]
    fn a_newer_connection_keeps_its_place() {
        assert_eq!(place(true, None, 1), Installed::Yes);
        assert_eq!(place(true, Some(1), 2), Installed::Yes);
        assert_eq!(place(true, Some(2), 1), Installed::Overtaken);
        assert_eq!(place(false, Some(2), 1), Installed::Ended);
        assert_eq!(place(false, None, 1), Installed::Ended);
    }

    #[test]
    fn an_error_answer_is_no_chat_list() {
        let taken = |v| super::chat_list_answer(v).is_ok();
        assert!(taken(json!({"Chats": [{"ChatId": "0/0/a"}]})));
        assert!(taken(json!({"Chats": []})));
        assert!(taken(json!({})));
        assert!(taken(json!({"Status": 0, "Chats": [{"ChatId": "0/0/a"}]})));
        assert!(!taken(json!({"Status": 13, "Details": "injected_500"})));
        assert!(!taken(json!({"Status": 13, "Chats": []})));
        assert!(!taken(json!({"Chats": [], "ErrorInfos": [{"Code": 1}]})));
    }

    #[tokio::test]
    async fn password_store_jobs_use_a_blocking_thread_and_keep_errors() {
        let worker = std::thread::current().id();
        let store = super::store_job(|| Ok::<_, String>(std::thread::current().id()))
            .await
            .unwrap();
        assert_ne!(store, worker);
        assert_eq!(
            super::store_job(|| Err::<(), _>("store unavailable".to_owned()))
                .await
                .unwrap_err(),
            "store unavailable"
        );
    }

    #[test]
    fn reconnect_retries_unavailable_store_and_signs_out_without_a_usable_session() {
        use super::{ReconnectWith, cmd, reconnect_with, store::LoadError};

        assert!(matches!(
            reconnect_with(Ok(None)),
            ReconnectWith::SignOut(cmd::SAVED_SESSION_MISSING)
        ));
        assert!(matches!(
            reconnect_with(Err(LoadError::Corrupt)),
            ReconnectWith::SignOut(cmd::SAVED_SESSION_CORRUPT)
        ));
        assert!(matches!(
            reconnect_with(Err(LoadError::Unavailable("locked".into()))),
            ReconnectWith::Retry
        ));
    }

    #[test]
    fn expiry_before_reconnect_is_an_authentication_failure() {
        let mut jar = super::CookieJar::default();
        jar.set_cookie("yandex.ru", "/", "Session_id=s; Domain=yandex.ru; Secure; HttpOnly");
        assert!(super::check_session(&jar).is_ok());
        jar.cookies[0].expires = Some(1);
        assert!(matches!(
            super::check_session(&jar),
            Err(super::ConnectError::Unauthorized)
        ));
    }

    #[test]
    fn reconnect_pauses_grow_with_jitter() {
        let ms = |attempt, random| reconnect_pause(attempt, random).as_millis();
        assert_eq!(
            [0, 1, 2, 3, 4, 5, 40].map(|a| ms(a, 0)),
            [4000, 8000, 16000, 32000, 60000, 60000, 60000]
        );
        // Up to a half more, at random.
        assert_eq!(ms(0, 2000), 6000);
        assert_eq!(ms(0, 2001), 4000);
        assert_eq!(ms(5, u64::MAX), 60000 + u128::from(u64::MAX % 30001));
        assert!(reconnect_pause(40, u64::MAX) <= Duration::from_secs(90));
    }
}
