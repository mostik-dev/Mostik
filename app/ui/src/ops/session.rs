//! The session: startup, backend subscriptions, reconnection, sign-out and the app update.

use leptos::prelude::*;
use leptos::task::spawn_local;
use mostik_core::*;
use mostik_ipc::Pushed;

use crate::app::{BootRetry, Ctx, Phase};
use crate::bridge;
use crate::i18n::tr;
use crate::storage::{self, SIGN_OUT_NOTE};

use super::call_activity::{check_calls, observe_notes};
use super::chats::{forget_fresh, jump_to_message, load_latest, open_chat};
use super::events::{forget_held, receive, replay_held};
use super::people::refresh_presence;
use super::snapshot::recount_loaded;
use super::threads::{load_thread, load_threads};

/// Startup retries the password store once after a pause. A click on either login action
/// changes the phase immediately and cancels that pending attempt.
pub fn bootstrap(c: Ctx, auto_retry: bool) {
    if !auto_retry && !matches!(c.phase.get_untracked(), Phase::Login { retry: Some(_), .. }) {
        return;
    }
    // After a sign-out that failed nothing opens by itself: the user decides, on the login screen.
    if auto_retry && let Some(problem) = sign_out_problem(true) {
        if !session_left(&problem) {
            sign_out_problem(false);
        }
        return c.phase.set(failed_sign_out(problem));
    }
    connecting(c, tr().connecting);
    spawn_local(async move {
        apply_bootstrap(c, bridge::bootstrap().await, auto_retry);
        if waiting_to_retry(&c.phase.get_untracked()) {
            set_timeout(
                move || {
                    if c.phase.try_with_untracked(waiting_to_retry) == Some(true) {
                        bootstrap(c, false);
                    }
                },
                std::time::Duration::from_secs(4),
            );
        }
    });
}

fn waiting_to_retry(phase: &Phase) -> bool {
    matches!(
        phase,
        Phase::Login {
            retry: Some(BootRetry::Automatic),
            ..
        }
    )
}

/// "Sign in": the Yandex ID window, then the account signed in to there.
pub fn login(c: Ctx) {
    OFFLINE.set(match c.phase.get_untracked() {
        Phase::Offline { reason } => Some(reason),
        _ => None,
    });
    connecting(c, tr().finish_login);
    SIGNING_IN.set(Some(false));
    MEANWHILE.set(None);
    spawn_local(async move { sign_in_ended(c, bridge::login().await) });
}

/// The sign-in ended with `boot`. If it did not work out and the backend has connected meanwhile by
/// the session saved, the chats open by asking for them again: whether that connection still counts
/// depends on how far the sign-in got.
fn sign_in_ended(c: Ctx, boot: Result<bridge::Boot, String>) {
    let connected = SIGNING_IN.take() == Some(true);
    let boot = match (boot, OFFLINE.take()) {
        // The session there was is still in force, and the backend goes on connecting by it. With the store
        // refused the new one had taken its place already.
        (Err(e), Some(reason)) if e != mostik_ipc::cmd::SESSION_STORE_UNAVAILABLE => {
            c.error.set(Some(session_note(e)));
            Ok(bridge::Boot::Connecting { reason })
        }
        (boot, _) => boot,
    };
    let failed = matches!(boot, Err(_) | Ok(bridge::Boot::Connecting { .. }));
    // The connection of the sign-in was lost before its answer came, and the backend has connected again.
    let boot = match (boot, MEANWHILE.take()) {
        (Ok(bridge::Boot::Ready { connection, .. }), Some(newer @ bridge::Boot::Ready { connection: since, .. }))
            if since > connection =>
        {
            Ok(newer)
        }
        (boot, _) => boot,
    };
    apply_boot_result(c, boot, false);
    if connected && failed {
        connecting(c, tr().connecting);
        spawn_local(async move { apply_bootstrap(c, bridge::bootstrap().await, false) });
    }
}

/// A connection begins, `text` on the splash meanwhile: what is held for a snapshot is of this one
/// only.
pub(super) fn connecting(c: Ctx, text: &'static str) {
    forget_held();
    c.phase.set(Phase::Loading(text));
}

thread_local! {
    /// The connection the snapshot on the page came over.
    static CONNECTED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    /// The page is about to load again (a sign-out, another account): no snapshot opens it.
    static LEAVING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// The user is signing in, in the Yandex ID window: whether the backend has connected meanwhile by
    /// the session saved. Its snapshot does not open the chats: the sign-in ends that connection.
    static SIGNING_IN: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
    /// The snapshot of that connection, the last one: it counts if it is newer than that of the sign-in.
    static MEANWHILE: std::cell::Cell<Option<bridge::Boot>> = const { std::cell::Cell::new(None) };
    /// The sign-in began with a session there that had not connected yet, for this reason: where the user is
    /// back if it does not work out ([`Phase::Offline`]).
    static OFFLINE: std::cell::Cell<Option<String>> = const { std::cell::Cell::new(None) };
}

/// "Try now" of a start with no connection: the backend is connecting, and makes its next attempt at once.
pub fn connect_now(c: Ctx) {
    spawn_local(async move {
        if let Err(e) = bridge::connect_now().await {
            c.error.set(Some(super::in_own_words(&e)));
        }
    });
}

/// The backend has connected again by itself, or has not this time (`boot` says why). Not only while the chats are shown: when a start does not
/// connect the backend goes on connecting, and the chats open once it has.
fn connected_again(c: Ctx, boot: bridge::Boot) {
    if LEAVING.get() {
        return;
    }
    if let bridge::Boot::Connecting { reason } = boot {
        // The chats have a banner of their own, and a sign-in goes on.
        if matches!(c.phase.get_untracked(), Phase::Offline { .. }) {
            c.phase.set(offline(reason));
        }
        return;
    }
    if SIGNING_IN.get().is_some() {
        MEANWHILE.set(Some(boot));
        return SIGNING_IN.set(Some(true));
    }
    let boot = Ok(boot);
    // Told late: the chats are open by a newer connection.
    if overtaken(c, &boot) {
        return;
    }
    let Ok(boot) = boot else { return };
    match boot {
        bridge::Boot::Ready { connection, snapshot } if c.phase.with_untracked(|p| *p == Phase::Ready) => {
            CONNECTED.set(connection);
            reconnected(c, *snapshot);
        }
        boot => apply_boot_result(c, Ok(boot), false),
    }
}

/// Whether an attempt to connect that ended with `boot` is too late: the backend has connected again
/// by itself meanwhile, and the chats are open.
fn overtaken(c: Ctx, boot: &Result<bridge::Boot, String>) -> bool {
    c.phase.with_untracked(|p| *p == Phase::Ready)
        && match boot {
            Ok(bridge::Boot::Ready { connection, .. }) => *connection <= CONNECTED.get(),
            Ok(bridge::Boot::NeedLogin { .. }) => false,
            Ok(bridge::Boot::Connecting { .. }) | Err(_) => true,
        }
}

/// [`apply_boot_result`] of a start with the session saved. One that has not connected is nothing new if that
/// session has ended meanwhile: the login screen says so.
fn apply_bootstrap(c: Ctx, boot: Result<bridge::Boot, String>, auto_retry: bool) {
    let waits = matches!(c.phase.get_untracked(), Phase::Loading(_));
    if waits || !matches!(boot, Ok(bridge::Boot::Connecting { .. })) {
        apply_boot_result(c, boot, auto_retry);
    }
}

fn apply_boot_result(c: Ctx, boot: Result<bridge::Boot, String>, auto_retry: bool) {
    // The page is going: what it leaves for the next one is not of this answer.
    if LEAVING.get() || overtaken(c, &boot) {
        return;
    }
    let boot = match boot {
        // Newer than the connection the chats are open by: for them it is a reconnection.
        Ok(bridge::Boot::Ready { connection, snapshot }) if c.phase.with_untracked(|p| *p == Phase::Ready) => {
            CONNECTED.set(connection);
            c.online.set(true);
            return reconnected(c, *snapshot);
        }
        boot => boot,
    };
    if !matches!(boot, Ok(bridge::Boot::Ready { .. })) {
        forget_held();
    }
    match boot {
        Ok(bridge::Boot::Ready {
            connection,
            mut snapshot,
        }) => {
            // The user has seen it on the login screen and has opened a session since.
            sign_out_problem(false);
            // Another account than the one before (a session expired and someone else signed in).
            if !goes_on(c, &snapshot.me.0) {
                return change_account(c, snapshot.me.0);
            }
            take_storage(c, &snapshot.me.0);
            super::events::apply_held_roles(&mut snapshot.chats);
            recount_loaded(&mut snapshot);
            forget_gone_chats(c, &snapshot);
            observe_notes(c, &snapshot.messages, false);
            c.snap.set(*snapshot);
            CONNECTED.set(connection);
            super::thread_faces::new_session(c);
            super::people::new_session(c);
            super::thread_faces::accepted(c);
            c.phase.set(Phase::Ready);
            c.online.set(true);
            replay_held(c, connection);
            // The chat open when Mostik closed, with its thread, if the user is still in it; else
            // the first one. Read before anything opens: opening saves what is open.
            let open = crate::opened::load_open().filter(|o| super::chats::in_sidebar(c, &o.chat));
            check_calls(c);
            refresh_presence(c);
            load_threads(c);
            super::plugins::load_plugins(c);
            super::scheduled::refresh(c);
            super::messages::check_unconfirmed(c);
            match open {
                Some(crate::opened::Open { chat, thread }) => {
                    crate::opened::set_restoring(thread.is_some());
                    open_chat(c, chat.clone());
                    if let Some(parent) = thread {
                        reopen_thread(c, chat, parent);
                    }
                }
                None => {
                    if let Some(id) = super::chats::first_chat(c) {
                        open_chat(c, id);
                    }
                }
            }
        }
        Ok(bridge::Boot::NeedLogin { reason }) => {
            sign_out_problem(false);
            // The backend may have opened the chats before this answer came.
            session_ended(c, reason);
        }
        Ok(bridge::Boot::Connecting { reason }) => c.phase.set(offline(reason)),
        Err(e) => {
            let store_unavailable = e == mostik_ipc::cmd::SESSION_STORE_UNAVAILABLE;
            c.phase.set(failed_boot(
                session_note(e),
                sign_out_problem(true).map(session_note),
                store_unavailable,
                auto_retry,
            ));
        }
    }
}

fn offline(reason: String) -> Phase {
    Phase::Offline {
        reason: session_note(reason),
    }
}

fn failed_boot(error: String, note: Option<String>, store_unavailable: bool, auto_retry: bool) -> Phase {
    // If signing out failed, let the user decide whether to reopen the saved session.
    let retry = store_unavailable.then_some(if auto_retry && note.is_none() {
        BootRetry::Automatic
    } else {
        BootRetry::Manual
    });
    let reason = match note {
        Some(note) if store_unavailable => format!("{note} {error}"),
        Some(note) => note,
        None => error,
    };
    Phase::Login {
        reason: Some(reason),
        retry,
    }
}

fn session_note(reason: String) -> String {
    match reason.as_str() {
        mostik_ipc::cmd::SESSION_STORE_UNAVAILABLE => tr().session_store_unavailable.into(),
        mostik_ipc::cmd::SESSION_DELETE_FAILED => tr().session_delete_failed.into(),
        mostik_ipc::cmd::SAVED_SESSION_CORRUPT => tr().saved_session_corrupt.into(),
        mostik_ipc::cmd::SAVED_SESSION_MISSING => tr().saved_session_missing.into(),
        _ => super::in_own_words(&reason),
    }
}

/// The thread open when Mostik closed opens again once the chat's history is in: from the feed,
/// or, with a parent older than the latest page, as from the "Threads" page, the parent asked for
/// alone. Not if the user has gone elsewhere meanwhile. What is open is saved again after it.
fn reopen_thread(c: Ctx, chat: ChatId, parent: Timestamp) {
    spawn_local(async move {
        if c.live {
            // Joins the load `open_chat` started.
            load_latest(c, &chat).await;
            super::threads::listed().await;
        }
        let still_here = {
            let chat = chat.clone();
            move || {
                c.current.with_untracked(|cur| cur == &chat)
                    && c.thread.with_untracked(Option::is_none)
                    && c.profile.with_untracked(Option::is_none)
                    && c.editing.with_untracked(Option::is_none)
                    && !c.view.get_untracked().is_home_page()
                    && c.phase.with_untracked(|p| *p == Phase::Ready)
            }
        };
        let in_feed = c.snap.with_untracked(|s| {
            s.messages
                .iter()
                .any(|m| m.chat_id == chat && m.ts == parent && m.thread_parent.is_none())
        });
        // A parent that could not be asked for (no connection) keeps the thread saved for the
        // next start.
        let mut failed = false;
        let restored = Some((chat.clone(), parent));
        if in_feed {
            if still_here() {
                super::threads::set_restored(restored);
                super::threads::open_thread(c, parent);
            }
        } else if c.live {
            match super::chats::pinned_message(c, &chat, parent).await {
                Ok(Some(m)) if still_here() => {
                    super::threads::set_restored(restored);
                    super::threads::open_followed_thread(c, m);
                }
                Ok(_) => {}
                Err(_) => failed = still_here(),
            }
        }
        super::threads::set_restored(None);
        crate::opened::set_restoring(false);
        // Not while signing out: the keys are being cleared.
        let (now, thread) = (c.current.get_untracked(), c.thread.get_untracked());
        if !failed && !now.0.is_empty() && c.phase.with_untracked(|p| *p == Phase::Ready) {
            crate::opened::save_open(&crate::opened::Open { chat: now, thread });
        }
    });
}

/// History can omit a newly opened personal chat until its first message arrives.
pub(super) fn gone_at_startup(id: &ChatId, known: &std::collections::HashSet<&ChatId>) -> bool {
    !id.is_personal() && !known.contains(id)
}

/// Drops drafts, outgoing messages and sidebar preferences for chats the user has left.
fn forget_gone_chats(c: Ctx, s: &Snapshot) {
    // An empty chat list is more likely a failure than an account without chats.
    if s.chats.is_empty() {
        return;
    }
    let known: std::collections::HashSet<&ChatId> = s.chats.iter().map(|ch| &ch.id).collect();
    crate::app::drafts::forget_chats(c, |id| gone_at_startup(id, &known));
    if c.hidden.with_untracked(|h| h.keys().any(|id| !known.contains(id))) {
        c.hidden.update(|h| h.retain(|id, _| known.contains(id)));
    }
    if c.kept.with_untracked(|k| k.iter().any(|id| !known.contains(id))) {
        c.kept.update(|k| k.retain(|id| known.contains(id)));
    }
    if c.chat_order
        .with_untracked(|o| o.values().flatten().any(|id| !known.contains(id)))
    {
        c.chat_order.update(|o| {
            o.retain(|_, ids| {
                ids.retain(|id| known.contains(id));
                !ids.is_empty()
            })
        });
    }
}

/// Which account the keys of `localStorage` are of.
const OWNER_KEY: &str = "mostik.owner";

/// Whether `id` is an account's, not the stand-in `me`.
fn known_account(id: &str) -> bool {
    id.len() >= 16
}

/// Whether the page goes on with a snapshot of account `me`. Not over what it has in memory or in
/// `localStorage` of another account, nor over what is in memory when `me` is not known: it may be
/// another one. The page loads again then ([`change_account`]).
fn goes_on(c: Ctx, me: &str) -> bool {
    let same = c
        .snap
        .with_untracked(|s| s.me.0.is_empty() || (known_account(me) && s.me.0 == me));
    let anothers = known_account(me) && storage::get(OWNER_KEY).is_some_and(|owner| owner != me);
    same && !anothers
}

/// The session is of account `me`: its keys of `localStorage` are used, those of another account go.
/// Data with no account noted (an older Mostik did not) is taken for the first known account's: it
/// is the one that used this profile before the update. For an account not known itself the keys are
/// withheld: whose drafts they are is not known either.
fn take_storage(c: Ctx, me: &str) {
    if !known_account(me) {
        return withhold(c);
    }
    match storage::get(OWNER_KEY) {
        Some(owner) if owner != me => {
            storage::forget_account();
            super::people::forget_sent();
        }
        Some(_) | None => {}
    }
    storage::set(OWNER_KEY, me);
}

/// Nothing the page has read of the account's keys shows, and they stay as they are until it loads
/// again.
fn withhold(c: Ctx) {
    storage::withhold_account();
    clear_account(c);
}

/// Nothing the page has read of the account's keys stays in memory.
fn clear_account(c: Ctx) {
    c.drafts.set(Default::default());
    c.outbox.set(vec![]);
    c.pending_files.set(Default::default());
    c.folder_edits.set(Default::default());
    c.hidden.set(Default::default());
    c.kept.set(Default::default());
    c.chat_order.set(Default::default());
    c.collapsed.set(Default::default());
    c.org.set(None);
    super::people::forget_sent();
    super::scheduled::forget_account(c);
}

/// The session is of another account than the page has, or it is not known of which: the page loads
/// again for `me`, with nothing in memory. Nothing of another account known stays in `localStorage`
/// either, as at a sign-out. The fields close first, or what is written in them would be saved again
/// after its keys are gone.
fn change_account(c: Ctx, me: String) {
    LEAVING.set(true);
    c.phase.set(Phase::Loading(tr().connecting));
    set_timeout(
        move || {
            take_storage(c, &me);
            withhold(c);
            if window().location().reload().is_err() {
                LEAVING.set(false);
                c.phase.set(Phase::Login {
                    reason: None,
                    retry: None,
                });
            }
        },
        std::time::Duration::ZERO,
    );
}

/// "Sign out": the backend ends the Yandex ID session and clears what it kept; then the
/// account's keys leave `localStorage` and the page loads again, so nothing of the account stays
/// in memory either. The login screen shows any problem on the way.
pub fn sign_out(c: Ctx) {
    begin_sign_out(c);
    spawn_local(async move {
        let problem = bridge::logout().await.err();
        end_sign_out(problem.as_deref());
        if window().location().reload().is_err() {
            LEAVING.set(false);
            c.phase.set(match problem {
                Some(problem) => failed_sign_out(problem),
                None => Phase::Login {
                    reason: None,
                    retry: None,
                },
            });
        }
    });
}

/// Telemost no longer accepts the session, for `reason` if it is known: the login screen says so. With chats
/// in memory the page loads again first, as after a sign-out: what it takes for loaded (histories, threads,
/// an open dialog) is not up to date for the next session, of the same account too. Its keys of
/// `localStorage` stay, for that account to sign in again.
fn session_ended(c: Ctx, reason: Option<String>) {
    // A sign-out of the user's own is on its way: it says what became of the session.
    if LEAVING.get() {
        return;
    }
    OFFLINE.set(None);
    let login = {
        let reason = reason.clone();
        move || {
            c.phase.set(Phase::Login {
                reason: reason.map(session_note),
                retry: None,
            });
        }
    };
    if !leaves_chats(c) {
        return login();
    }
    LEAVING.set(true);
    if let Some(reason) = &reason {
        storage::set(SIGN_OUT_NOTE, reason);
    }
    c.phase.set(Phase::Loading(tr().connecting));
    // The fields close first: what is written in them is saved as drafts, an edit for this once.
    let load_again = move || {
        c.drafts.with_untracked(crate::app::drafts::save_edits);
        c.outbox
            .with_untracked(|o| crate::app::drafts::save_outbox(&super::Outgoing::saved_texts(o)));
        if window().location().reload().is_err() {
            LEAVING.set(false);
            sign_out_problem(false);
            login();
        }
    };
    // Native tests have no page to load again.
    if cfg!(target_arch = "wasm32") {
        set_timeout(load_again, std::time::Duration::ZERO);
    }
}

/// Whether a session that ends leaves chats in memory. While the user signs in in the Yandex ID window the
/// page has to stay: it waits for the answer.
fn leaves_chats(c: Ctx) -> bool {
    SIGNING_IN.get().is_none() && c.snap.with_untracked(|s| !s.me.0.is_empty())
}

/// Until the backend says otherwise the saved session is there: if Mostik is closed meanwhile, it does
/// not open by itself at the next start.
fn begin_sign_out(c: Ctx) {
    LEAVING.set(true);
    storage::set(SIGN_OUT_NOTE, mostik_ipc::cmd::SESSION_DELETE_FAILED);
    c.phase.set(Phase::Loading(tr().signing_out));
    // The page loads again after it, but may fail to: these are of this account.
    c.plugin_drafts.set(Default::default());
}

/// The backend has signed out, or failed with `problem`: that is for the login screen.
fn end_sign_out(problem: Option<&str>) {
    storage::forget_account();
    super::people::forget_sent();
    match problem {
        Some(problem) => storage::set(SIGN_OUT_NOTE, problem),
        None => storage::remove(SIGN_OUT_NOTE),
    }
}

/// Whether the saved session may still be there after a sign-out that failed with `problem`.
fn session_left(problem: &str) -> bool {
    problem == mostik_ipc::cmd::SESSION_DELETE_FAILED
}

/// The login screen after a sign-out that failed with `problem`. A session still saved opens again
/// only with "Try again".
fn failed_sign_out(problem: String) -> Phase {
    Phase::Login {
        retry: session_left(&problem).then_some(BootRetry::Manual),
        reason: Some(session_note(problem)),
    }
}

/// What went wrong while signing out. Kept (`keep`) across failed attempts and restarts until there is
/// a definitive result: the user opened the session again or signed in, or there is none saved.
fn sign_out_problem(keep: bool) -> Option<String> {
    let problem = storage::get(SIGN_OUT_NOTE)?;
    if !keep {
        storage::remove(SIGN_OUT_NOTE);
    }
    Some(problem)
}

thread_local! {
    /// The session the interface is in: see [`count_sessions`].
    static SESSIONS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// The session the interface is in now ([`count_sessions`]): an answer asked for in one changes
/// nothing in another.
pub(super) fn session() -> u64 {
    SESSIONS.get()
}

/// Whether the interface is still in session `session`, with its chats shown.
pub(super) fn goes_on_in(c: Ctx, asked_in: u64) -> bool {
    c.phase.with_untracked(|p| *p == Phase::Ready) && session() == asked_in
}

/// Counts the sessions: one ends whenever the interface leaves `Phase::Ready` (signed out, the
/// session expired, opened anew), and the next begins as it comes back.
fn count_sessions(phase: RwSignal<Phase>) {
    let count = ImmediateEffect::new_isomorphic(move || {
        if phase.with(|p| *p != Phase::Ready) {
            SESSIONS.set(SESSIONS.get() + 1);
        }
    });
    on_cleanup(move || count.dispose());
}

/// Subscriptions to backend events.
pub fn subscribe(c: Ctx) {
    super::calls::count_moves(c.current, c.view, c.phase, c.panes, c.chat_tab);
    count_sessions(c.phase);
    let clear = ImmediateEffect::new_isomorphic(move || {
        if c.phase.with(|p| *p != Phase::Ready) {
            c.sticker_catalog.set(Default::default());
            c.sticker_preview.set(None);
        }
    });
    on_cleanup(move || clear.dispose());
    spawn_local(async move {
        bridge::listen(bridge::EVENT, move |pushed: Pushed| receive(c, pushed)).await;
        // Early: a command waits for it.
        bridge::listen(bridge::PLUGINS_EVENT, move |ev: bridge::PluginEvent| {
            super::plugins::plugin_event(c, ev)
        })
        .await;
        super::plugins::listening(c);
        bridge::listen(bridge::OPEN_EVENT, move |t: bridge::OpenTarget| {
            jump_to_message(c, t.chat_id, t.ts, t.thread_parent);
        })
        .await;
        bridge::listen(bridge::DRAG_EVENT, move |at: Option<(f64, f64)>| {
            let zone = at.and_then(|(x, y)| crate::compose::drop_zone_logical(c, x, y));
            crate::compose::highlight_drop(zone);
        })
        .await;
        bridge::listen(bridge::FILES_EVENT, move |d: bridge::Dropped| {
            crate::compose::highlight_drop(None);
            if let Some(zone) = crate::compose::drop_zone_logical(c, d.x, d.y) {
                super::attach_picked(c, c.current.get_untracked(), zone.thread(c), d.picked);
            } else {
                super::messages::forget_dropped(c, d.picked);
            }
        })
        .await;
        bridge::listen(bridge::CALL_ACTION_EVENT, move |r: bridge::CallRequest| {
            super::call_request(c, r)
        })
        .await;
        bridge::listen(bridge::CALL_EVENT, move |call: Option<bridge::CallInfo>| {
            super::calls::call_changed(c, call)
        })
        .await;
        if let Ok(call) = bridge::current_call().await {
            c.call.set(call);
        }
        let rang = std::rc::Rc::new(std::cell::Cell::new(false));
        let heard = rang.clone();
        bridge::listen(bridge::UPLOAD_EVENT, move |p: bridge::UploadProgress| {
            super::upload_progress(c, p)
        })
        .await;
        bridge::listen(bridge::DOWNLOAD_EVENT, move |p: bridge::DownloadProgress| {
            crate::app::download_progress(c, p)
        })
        .await;
        bridge::listen(bridge::VOICE_EVENT, move |v: bridge::VoiceEnded| {
            crate::app::voice_ended(c, &v.file_id)
        })
        .await;
        bridge::listen(bridge::RECORDING_EVENT, move |heard: mostik_ipc::RecordingLevel| {
            super::recording::level(c, heard)
        })
        .await;
        bridge::listen(bridge::RECORDING_LIMIT_EVENT, move |_: ()| super::recording::stop(c)).await;
        bridge::listen(bridge::RING_EVENT, move |ring: Option<bridge::Ring>| {
            heard.set(true);
            c.ring.set(ring)
        })
        .await;
        // A call may have started ringing before the subscription. An event that came meanwhile
        // is newer than the answer: the dialog it opened or closed stays so.
        if let Ok(ring) = bridge::ring_info().await
            && !rang.get()
        {
            c.ring.set(ring);
        }
        bridge::listen(bridge::SIGNED_OUT_EVENT, move |reason: String| {
            forget_held();
            // What plugins offered for the chats, a chat of a link offered to join and a notice of
            // the session's go with it.
            c.offers.set(vec![]);
            c.join_link.set(None);
            c.notice.set(None);
            super::scheduled::forget_account(c);
            session_ended(c, Some(reason));
        })
        .await;
        bridge::listen(bridge::SNAPSHOT_EVENT, move |boot: bridge::Boot| {
            connected_again(c, boot)
        })
        .await;
        bridge::listen(
            bridge::EMOJI_EVENT,
            move |sets: Vec<mostik_core::custom_emoji::EmojiSet>| c.custom.set(sets),
        )
        .await;
        if let Ok(sets) = bridge::custom_emoji().await {
            c.custom.set(sets);
        }
        bridge::listen(bridge::UPDATE_EVENT, move |status: bridge::UpdateStatus| {
            c.update.set(status)
        })
        .await;
        // The first check may have finished before the subscription.
        if let Ok(status) = bridge::update_status().await {
            c.update.set(status);
        }
    });
}

/// The fresh snapshot after a reconnection. The chat list, counters and presence come from it
/// (a chat whose unread messages are all loaded counts them itself, see [`recount_loaded`]),
/// but the messages already shown stay (the snapshot has only the last one of each chat), so the
/// open chat does not blank out; it then gets its latest page in place, keeping an edit in
/// progress. An open thread stays and gets the replies missed while offline.
fn reconnected(c: Ctx, fresh: Snapshot) {
    if !goes_on(c, &fresh.me.0) {
        return change_account(c, fresh.me.0);
    }
    take_storage(c, &fresh.me.0);
    forget_fresh(c);
    observe_notes(c, &fresh.messages, false);
    // Directory profiles may have changed meanwhile: they load again when opened, all but the
    // one on screen.
    let open = c.profile.get_untracked();
    c.profiles.update(|p| p.retain(|id, _| Some(id) == open.as_ref()));
    // A pause that ended while the computer slept: the fresh snapshot no longer tells of it.
    super::people::pause_over(c, super::now_mcs());
    remove_deleted(c, &fresh);
    let deleted = c.deleted.get_untracked();
    // Chats the user is no longer in: nothing kept of them (their place, a search found in them).
    let gone: Vec<ChatId> = c.snap.with_untracked(|s| {
        s.chats
            .iter()
            .filter(|ch| !fresh.chats.is_empty() && fresh.chat(&ch.id).is_none())
            .map(|ch| ch.id.clone())
            .collect()
    });
    c.kept_unread
        .with_untracked(|kept| c.snap.update(|s| merge_fresh(s, fresh, &deleted, kept)));
    drop_gone(c, &gone);
    super::sidebar::resume_folders(c);
    super::thread_faces::accepted(c);
    check_calls(c);
    refresh_presence(c);
    load_threads(c);
    super::scheduled::refresh(c);
    super::messages::check_unconfirmed(c);
    let current = c.current.get_untracked();
    if !current.0.is_empty() {
        if let Some(parent) = c.thread.get_untracked() {
            load_thread(c, current.clone(), parent, false);
        }
        spawn_local(async move { load_latest(c, &current).await });
    }
}

/// The last messages of chats that `fresh` tells were deleted while offline go as when the push of that comes:
/// search would find them still.
fn remove_deleted(c: Ctx, fresh: &Snapshot) {
    let loaded = |chat: &ChatId, ts: Timestamp| {
        c.snap
            .with_untracked(|s| s.messages.iter().any(|m| m.chat_id == *chat && m.ts == ts))
    };
    for (chat, _, ts) in &fresh.deleted {
        if loaded(chat, *ts) {
            super::snapshot::remove(c, chat, *ts, None);
        }
    }
}

/// The chats `gone` are not in the fresh snapshot: the user has left them, or was removed, while
/// offline. They go as when that comes live; the one open gives way to another chat. A personal chat
/// with no message yet is not in the list, and stays if it is open.
fn drop_gone(c: Ctx, gone: &[ChatId]) {
    for id in gone {
        if c.call_activity.with_untracked(|calls| calls.contains_key(id)) {
            c.call_activity.update(|calls| {
                calls.remove(id);
            });
        }
        if id.is_personal() {
            super::nav::forget(id);
            super::threads::forget_chat(c, id);
            super::scheduled::forget_chat(c, id);
        } else {
            super::chats::drop_chat(c, id);
        }
    }
}

/// The fresh snapshot `fresh` in place of `s` after a reconnection (see [`reconnected`]). `deleted`
/// are the messages deleted this session: the snapshot may have been taken before a deletion came,
/// and would bring the message back. A chat the user keeps unread (`kept`, see `Ctx::kept_unread`)
/// keeps its read position here, whatever was read elsewhere meanwhile, and Telemost's count is
/// taken from it.
fn merge_fresh(
    s: &mut Snapshot,
    mut fresh: Snapshot,
    deleted: &std::collections::VecDeque<(ChatId, Timestamp)>,
    kept: &super::KeptUnread,
) {
    if s.me == fresh.me
        && let Some(list) = s.stickers.list.take()
    {
        fresh.stickers.accept(list);
    }
    let old = std::mem::take(&mut s.messages);
    // The snapshot has no presence (everyone is offline in it): known people keep theirs
    // until the poll, otherwise every dot turns gray after each reconnection.
    for u in &mut fresh.users {
        if let Some(known) = s.users.iter().find(|x| x.id == u.id) {
            u.presence = known.presence;
            u.availability = known.availability;
            u.status = known.status.clone();
        }
    }
    fresh.learn_users(std::mem::take(&mut s.users));
    // A role change that came while the snapshot was on its way is newer than the snapshot's.
    super::events::apply_held_roles(&mut fresh.chats);
    for ch in &mut fresh.chats {
        if let Some(known) = s.chat(&ch.id).and_then(|k| k.role) {
            ch.keep_newer_role(known);
        }
        if kept.contains_key(&ch.id)
            && let Some((seen, at)) = s.chat(&ch.id).and_then(|k| Some((k.seen_seq?, k.seen_ts)))
        {
            (ch.seen_seq, ch.seen_ts) = (Some(seen), at);
            ch.unread = u32::try_from(ch.last_seq.saturating_sub(seen)).unwrap_or(u32::MAX);
        }
        // Telemost lists the personal mentions only: the others are those known here and not read since.
        if ch.unread > 0
            && let Some(known) = s.chat(&ch.id)
        {
            let after = |ts: &&Timestamp| **ts > ch.seen_ts;
            ch.other_mentions.extend(known.other_mentions.iter().filter(after));
        }
        let here = |ts: &Timestamp| !deleted.contains(&(ch.id.clone(), *ts));
        ch.personal_mentions.retain(here);
        ch.other_mentions.retain(here);
    }
    let mut messages: Vec<Message> = fresh
        .messages
        .into_iter()
        .filter(|m| !deleted.contains(&(m.chat_id.clone(), m.ts)))
        .map(|m| apply::keep_known(m, &old))
        .collect();
    // Not those of a chat the user is no longer in (left or removed while offline): search would
    // still find them. An empty chat list is more likely a failure than an account without chats.
    let known: std::collections::HashSet<ChatId> = fresh.chats.iter().map(|ch| ch.id.clone()).collect();
    let gone = |m: &Message| !known.is_empty() && !known.contains(&m.chat_id);
    let there: std::collections::HashSet<(ChatId, Timestamp)> =
        messages.iter().map(|m| (m.chat_id.clone(), m.ts)).collect();
    messages.extend(
        old.into_iter()
            .filter(|m| !gone(m) && !there.contains(&(m.chat_id.clone(), m.ts))),
    );
    fresh.messages = messages;
    count_newer(&mut fresh, s);
    *s = fresh;
    // Telemost's counts take in the messages deleted since they came.
    recount_loaded(s);
}

/// Messages came by push while the snapshot `fresh` was on its way: those newer than its chat list, kept
/// from `s`, go into the chats' counts and places in the sidebar, which are from before them. What was read
/// up to one of them is read, and what the user saw as it came is not counted. [`recount_loaded`] then
/// makes the counts exact where all that is unread is loaded.
fn count_newer(fresh: &mut Snapshot, s: &Snapshot) {
    let listed: std::collections::HashMap<&ChatId, u64> = fresh
        .chats
        .iter()
        .filter(|ch| ch.last_seq > 0)
        .map(|ch| (&ch.id, ch.last_seq))
        .collect();
    let mentions_me = fresh.mention_check();
    let mut newer: std::collections::HashMap<ChatId, Vec<(&Message, bool)>> = Default::default();
    for m in &fresh.messages {
        let after = |last: &u64| m.seq_no > *last;
        if m.thread_parent.is_none() && !m.is_ringing() && listed.get(&m.chat_id).is_some_and(after) {
            let mention = m.personal_mention || mentions_me(&m.text);
            newer.entry(m.chat_id.clone()).or_default().push((m, mention));
        }
    }
    drop(mentions_me);
    if newer.is_empty() {
        return;
    }
    for ch in &mut fresh.chats {
        let Some(messages) = newer.get(&ch.id) else { continue };
        let known = s.chat(&ch.id);
        let last = ch.last_seq;
        let read = known.and_then(|k| Some((k.seen_seq?, k.seen_ts)));
        if let Some((seen, at)) = read.filter(|(n, _)| *n > last) {
            (ch.seen_seq, ch.seen_ts) = (Some(seen), at);
            ch.unread = 0;
            ch.personal_mentions.clear();
            ch.other_mentions.clear();
        }
        let shown = known.map_or(&[][..], |k| &k.uncounted);
        ch.uncounted.extend(
            shown
                .iter()
                .copied()
                .filter(|n| *n > last && past_seen(ch.seen_seq, *n)),
        );
        for (m, mention) in messages {
            ch.last_seq = ch.last_seq.max(m.seq_no);
            ch.last_ts = ch.last_ts.max(m.ts);
            if m.author == fresh.me || !past_seen(ch.seen_seq, m.seq_no) || ch.uncounted.contains(&m.seq_no) {
                continue;
            }
            ch.unread = ch.unread.saturating_add(1);
            if m.personal_mention {
                ch.personal_mentions.insert(m.ts);
            } else if *mention {
                ch.other_mentions.insert(m.ts);
            }
        }
    }
    apply::sort_sections(fresh);
}

/// Installs the available update; the app restarts on success, so only an error comes back.
pub fn install_update(c: Ctx) {
    spawn_local(async move {
        if let Err(e) = bridge::install_update().await {
            let message = if e == mostik_ipc::cmd::UPDATE_FAILED {
                tr().update_failed.into()
            } else {
                e
            };
            c.error.set(Some(message));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::test_ctx;

    /// A session ends as the interface leaves "Ready" and stays the same while it is there.
    #[test]
    fn a_session_ends_when_the_interface_leaves_ready() {
        Owner::new().with(|| {
            let phase = RwSignal::new(Phase::Ready);
            count_sessions(phase);
            let first = session();
            phase.set(Phase::Ready);
            assert_eq!(session(), first);
            phase.set(Phase::Login {
                reason: None,
                retry: None,
            });
            phase.set(Phase::Ready);
            assert_ne!(session(), first);
        });
    }

    #[test]
    fn locked_store_shows_the_sign_out_warning_and_offers_retries() {
        let failed = |automatic| failed_boot("Store locked.".into(), Some("Sign-out failed.".into()), true, automatic);
        assert!(waiting_to_retry(&failed_boot("Store locked.".into(), None, true, true)));
        assert!(!waiting_to_retry(&failed(true)));
        assert!(!waiting_to_retry(&failed(false)));
        assert!(!waiting_to_retry(&Phase::Loading("Connecting")));
        assert!(matches!(failed(false), Phase::Login {
            reason: Some(text), retry: Some(BootRetry::Manual),
        } if text == "Sign-out failed. Store locked."));
    }

    #[test]
    fn other_boot_errors_keep_the_sign_out_warning_without_a_retry() {
        let phase = failed_boot("Network error.".into(), Some("Sign-out failed.".into()), false, true);
        assert!(matches!(phase, Phase::Login { reason: Some(text), retry: None } if text == "Sign-out failed."));
    }

    /// After a sign-out that left the session saved only "Try again" opens it; one that only Yandex
    /// ID did not confirm has nothing to open.
    #[test]
    fn a_failed_sign_out_waits_for_the_user() {
        let left = failed_sign_out(mostik_ipc::cmd::SESSION_DELETE_FAILED.into());
        assert!(!waiting_to_retry(&left));
        assert!(matches!(left, Phase::Login {
            reason: Some(text), retry: Some(BootRetry::Manual),
        } if text == tr().session_delete_failed));
        let revoked = failed_sign_out("Yandex ID did not end the session".into());
        assert!(matches!(
            revoked,
            Phase::Login {
                reason: Some(_),
                retry: None
            }
        ));
    }

    const ANNA: &str = "11111111-2222-3333";
    const BORIS: &str = "99999999-2222-3333";

    /// The page with Anna's draft in `localStorage`, as it loads.
    fn page() -> Ctx {
        storage::page_loads_again();
        test_ctx()
    }

    /// Drafts with no account noted yet, as an older Mostik left them.
    fn with_draft() -> Ctx {
        with_drafts(&["general", &format!("{ANNA}_{ANNA}")])
    }

    fn with_drafts(chats: &[&str]) -> Ctx {
        let c = page();
        let draft = crate::app::drafts::Draft {
            text: "for Anna's eyes".into(),
            ..Default::default()
        };
        c.drafts.update(|d| {
            for chat in chats {
                d.insert(
                    crate::app::drafts::DraftKey::Chat(ChatId((*chat).into())),
                    draft.clone(),
                );
            }
        });
        c.drafts.with_untracked(crate::app::drafts::save);
        page()
    }

    fn drafts(c: Ctx) -> usize {
        c.drafts.with_untracked(|d| d.len())
    }

    fn signed_in(c: Ctx, me: &str) {
        c.snap.update(|s| s.me = UserId(me.into()));
    }

    /// A start that does not learn whose session it is shows no drafts, and neither loses nor
    /// overwrites them; the next start of their account has them.
    #[test]
    fn drafts_wait_while_the_account_is_not_known() {
        let c = with_draft();
        assert!(goes_on(c, ANNA));
        take_storage(c, ANNA);
        assert_eq!(drafts(c), 2);

        let c = page();
        assert!(goes_on(c, "me"));
        take_storage(c, "me");
        assert_eq!(drafts(c), 0);
        c.drafts.with_untracked(crate::app::drafts::save);

        let c = page();
        assert!(goes_on(c, ANNA));
        take_storage(c, ANNA);
        assert_eq!(drafts(c), 2);
    }

    /// Drafts with no account noted (an older Mostik) stay with the first known account that starts,
    /// and from then on are of that account only.
    #[test]
    fn drafts_of_no_known_account_stay_with_the_first_account() {
        storage::forget_account();
        let c = with_drafts(&["general"]);
        c.drafts.with_untracked(crate::app::drafts::save);
        let c = page();
        assert!(goes_on(c, ANNA));
        take_storage(c, ANNA);
        assert_eq!(drafts(c), 1);
        let c = page();
        assert!(!goes_on(c, BORIS));
    }

    /// The chats with scheduled messages are read once the account is known: not at the start of
    /// the page, nor for a session whose account is not known.
    #[test]
    fn scheduled_chats_are_read_for_the_account_known_only() {
        let known = |c: Ctx| c.scheduled.with_untracked(|s| s.known.len());
        storage::forget_account();
        let c = page();
        take_storage(c, ANNA);
        storage::save(super::super::scheduled::KNOWN_KEY, &["general"]);
        let c = page();
        assert_eq!(known(c), 0);
        take_storage(c, ANNA);
        super::super::scheduled::refresh(c);
        assert_eq!(known(c), 1);
        let c = page();
        take_storage(c, "me");
        super::super::scheduled::refresh(c);
        assert_eq!(known(c), 0);
    }

    /// A sign-out of a session whose account is not known leaves nothing of the one before either.
    #[test]
    fn a_sign_out_clears_what_was_withheld() {
        take_storage(with_draft(), ANNA);
        let c = page();
        take_storage(c, "me");
        end_sign_out(None);
        let c = page();
        assert_eq!(drafts(c), 0);
        assert!(storage::account_data().is_empty());
    }

    /// Mostik closed while a sign-out is on its way: the session may be there still, and does not open
    /// by itself at the next start. Once it is known to be gone nothing holds the start.
    #[test]
    fn a_sign_out_cut_short_waits_for_the_user() {
        begin_sign_out(page());
        let c = page();
        bootstrap(c, true);
        assert!(matches!(
            c.phase.get_untracked(),
            Phase::Login {
                retry: Some(BootRetry::Manual),
                ..
            }
        ));
        end_sign_out(None);
        assert!(sign_out_problem(true).is_none());
    }

    /// Another account at the start finds nothing of the one before.
    #[test]
    fn a_start_as_another_account_clears_the_one_before() {
        take_storage(with_draft(), ANNA);
        let c = page();
        assert!(!goes_on(c, BORIS));
        take_storage(c, BORIS);
        withhold(c);
        assert_eq!(drafts(c), 0);
        let c = page();
        assert!(goes_on(c, BORIS));
        assert_eq!(drafts(c), 0);
    }

    /// A reconnection goes on over what is in memory only as the same account, known for sure, even
    /// with nothing in `localStorage` to tell by.
    #[test]
    fn only_the_same_account_reconnects_in_place() {
        let c = page();
        signed_in(c, ANNA);
        assert!(goes_on(c, ANNA));
        assert!(!goes_on(c, BORIS));
        assert!(!goes_on(c, "me"));
        signed_in(c, "me");
        assert!(!goes_on(c, ANNA));
        assert!(!goes_on(c, "me"));
    }

    /// A session the sign-out could not delete does not open by itself at this start or at a later
    /// one, until the user has opened it or there is none.
    #[test]
    fn a_session_left_by_a_sign_out_waits_at_every_start() {
        storage::set(SIGN_OUT_NOTE, mostik_ipc::cmd::SESSION_DELETE_FAILED);
        storage::forget_account();
        let waits = |c: Ctx| {
            matches!(
                c.phase.get_untracked(),
                Phase::Login {
                    retry: Some(BootRetry::Manual),
                    ..
                }
            )
        };
        // Without the note `bootstrap` would go to the backend, which the tests have none of.
        for _ in 0..2 {
            let c = page();
            bootstrap(c, true);
            assert!(waits(c));
        }
        // "Try again" without a connection decides nothing.
        let c = page();
        apply_boot_result(c, Ok(no_network()), false);
        assert!(sign_out_problem(true).is_some());
        // No saved session any more.
        apply_boot_result(c, Ok(bridge::Boot::NeedLogin { reason: None }), false);
        assert!(sign_out_problem(true).is_none());
        // One that only Yandex ID did not confirm is told of once.
        storage::set(SIGN_OUT_NOTE, "Yandex ID did not end the session");
        bootstrap(page(), true);
        assert!(sign_out_problem(true).is_none());
    }

    fn no_network() -> bridge::Boot {
        bridge::Boot::Connecting {
            reason: format!("{}no route", mostik_ipc::cmd::NETWORK),
        }
    }

    fn is_offline(c: Ctx) -> bool {
        matches!(c.phase.get_untracked(), Phase::Offline { reason } if reason == tr().network_failed)
    }

    /// A start with no network says so in the user's language, and is no sign-out (#182); the backend goes on
    /// trying, not the page.
    #[test]
    fn a_start_with_no_network_says_so() {
        storage::forget_account();
        sign_out_problem(false);
        let c = page();
        connecting(c, "Connecting");
        apply_bootstrap(c, Ok(no_network()), true);
        assert!(is_offline(c));
        assert!(!waiting_to_retry(&c.phase.get_untracked()));
        // The next attempt fails for a reason of its own.
        let locked = || bridge::Boot::Connecting {
            reason: mostik_ipc::cmd::SESSION_STORE_UNAVAILABLE.into(),
        };
        connected_again(c, locked());
        assert!(
            matches!(c.phase.get_untracked(), Phase::Offline { reason } if reason == tr().session_store_unavailable)
        );
        // The session turned out to be refused: what comes of the attempts later changes nothing.
        session_ended(c, Some("Session expired".into()));
        connected_again(c, no_network());
        apply_bootstrap(c, Ok(no_network()), false);
        assert!(matches!(c.phase.get_untracked(), Phase::Login { reason: Some(r), .. } if r == "Session expired"));
    }

    /// A sign-in called off with a session there that has not connected yet: that one goes on connecting. Not
    /// if it has ended meanwhile, or the new one took its place and was not saved.
    #[test]
    fn a_sign_in_called_off_offline_leaves_the_session_connecting() {
        storage::forget_account();
        let c = page();
        let sign_in = || {
            c.error.set(None);
            OFFLINE.set(Some(tr().network_failed.to_owned()));
            connecting(c, "Finish signing in");
            SIGNING_IN.set(Some(false));
        };
        sign_in();
        sign_in_ended(c, Err("Sign-in cancelled".into()));
        assert!(is_offline(c));
        assert_eq!(c.error.get_untracked().as_deref(), Some("Sign-in cancelled"));
        sign_in();
        session_ended(c, Some("Session expired".into()));
        sign_in_ended(c, Err("Sign-in cancelled".into()));
        assert!(matches!(c.phase.get_untracked(), Phase::Login { retry: None, .. }));
        sign_in();
        sign_in_ended(c, Err(mostik_ipc::cmd::SESSION_STORE_UNAVAILABLE.into()));
        assert!(matches!(c.phase.get_untracked(), Phase::Login { retry: Some(_), .. }));
    }

    /// A session that expires before the chats are there, or while the user signs in, only brings the login
    /// screen; else the page loads again, and says why on the login screen once.
    #[test]
    fn a_session_expired_says_so_on_the_login_screen() {
        let c = page();
        session_ended(c, Some("Session expired".into()));
        let told = |c: Ctx| matches!(c.phase.get_untracked(), Phase::Login { reason: Some(r), retry: None } if r == "Session expired");
        assert!(told(c));
        signed_in(c, ANNA);
        assert!(leaves_chats(c));
        SIGNING_IN.set(Some(false));
        assert!(!leaves_chats(c));
        SIGNING_IN.set(None);
        // What the page loaded again finds.
        storage::set(SIGN_OUT_NOTE, "Session expired");
        let c = page();
        bootstrap(c, true);
        assert!(told(c));
        assert!(sign_out_problem(true).is_none());
    }

    /// The answer to "Try again" that the session is refused comes after the backend has opened the chats by
    /// itself: they do not stay in memory under the login screen for the next sign-in (#144).
    #[test]
    fn a_session_refused_late_leaves_no_chats_in_memory() {
        storage::forget_account();
        let c = page();
        signed_in(c, ANNA);
        c.phase.set(Phase::Ready);
        let refused = bridge::Boot::NeedLogin {
            reason: Some("Session expired".into()),
        };
        apply_boot_result(c, Ok(refused), false);
        assert!(LEAVING.replace(false));
        assert!(matches!(c.phase.get_untracked(), Phase::Loading(_)));
        assert_eq!(sign_out_problem(false).as_deref(), Some("Session expired"));
    }

    /// An answer to a start or a retry that comes while the user signs out, or the page is about to load again,
    /// neither opens the chats nor touches the note for the login screen.
    #[test]
    fn an_answer_that_comes_as_the_page_leaves_changes_nothing() {
        storage::forget_account();
        let c = page();
        begin_sign_out(c);
        let need_login = |reason: Option<&str>| bridge::Boot::NeedLogin {
            reason: reason.map(Into::into),
        };
        for boot in [
            Ok(ready(CONNECTED.get() + 1)),
            Ok(need_login(None)),
            Ok(need_login(Some("Session expired"))),
            Err("connection to Telemost closed".into()),
        ] {
            apply_boot_result(c, boot, false);
            assert!(c.phase.get_untracked() == Phase::Loading(tr().signing_out));
            assert!(c.snap.with_untracked(|s| s.me.0 != ANNA));
            let note = sign_out_problem(true);
            assert_eq!(note.as_deref(), Some(mostik_ipc::cmd::SESSION_DELETE_FAILED));
        }
        LEAVING.set(false);
    }

    fn ready(connection: u64) -> bridge::Boot {
        let mut snapshot = Box::new(mostik_core::mock::demo(1_794_300_000_000_000));
        snapshot.me = UserId(ANNA.into());
        bridge::Boot::Ready { connection, snapshot }
    }

    /// The backend connects again before the start, or a sign-in the user began meanwhile, has ended:
    /// what comes of those later changes nothing, but a newer connection does. (That the chats open
    /// needs a page: it is not checked here.)
    #[test]
    fn an_attempt_the_backend_was_faster_than_changes_nothing() {
        storage::forget_account();
        let c = page();
        connecting(c, "Connecting");
        assert!(!overtaken(c, &Ok(ready(1))));
        assert!(!overtaken(c, &Err("connection to Telemost closed".into())));
        // The second connection's snapshot is in.
        CONNECTED.set(2);
        c.phase.set(Phase::Ready);
        assert!(overtaken(c, &Ok(ready(1))));
        assert!(overtaken(c, &Err("Sign-in cancelled".into())));
        assert!(overtaken(c, &Ok(no_network())));
        assert!(!overtaken(c, &Ok(ready(3))));
        assert!(!overtaken(c, &Ok(bridge::Boot::NeedLogin { reason: None })));
        apply_boot_result(c, Err("Sign-in cancelled".into()), false);
        assert!(c.phase.get_untracked() == Phase::Ready);
    }

    /// The backend connects by the session saved while the user signs in in the Yandex ID window: the
    /// chats wait for the sign-in, which ends that connection.
    #[test]
    fn a_snapshot_waits_for_the_sign_in() {
        storage::forget_account();
        let c = page();
        connecting(c, "Finish signing in");
        SIGNING_IN.set(Some(false));
        connected_again(c, ready(2));
        assert!(matches!(c.phase.get_untracked(), Phase::Loading(_)));
        assert_eq!(SIGNING_IN.take(), Some(true));
        let waits = MEANWHILE.take();
        assert!(matches!(waits, Some(bridge::Boot::Ready { connection: 2, .. })));
        // Nothing has connected meanwhile: the sign-in called off is told of.
        SIGNING_IN.set(Some(false));
        sign_in_ended(c, Err("Sign-in cancelled".into()));
        assert!(matches!(c.phase.get_untracked(), Phase::Login { .. }));
        assert_eq!(SIGNING_IN.get(), None);
    }

    /// A snapshot on its way as the user signs out does not open the chats again.
    #[test]
    fn a_snapshot_does_not_open_the_chats_during_a_sign_out() {
        storage::forget_account();
        let c = page();
        begin_sign_out(c);
        connected_again(c, ready(2));
        assert!(matches!(c.phase.get_untracked(), Phase::Loading(_)));
        LEAVING.set(false);
        end_sign_out(None);
    }

    fn message(ts: Timestamp, seq_no: u64, text: &str) -> Message {
        Message {
            chat_id: ChatId("general".into()),
            ts,
            author: UserId("anna".into()),
            text: text.into(),
            thread_parent: None,
            edited: false,
            important: false,
            reactions: vec![],
            thread: None,
            seq_no,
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
    fn unloaded_mentions_survive_startup_reconnect_and_partial_reads() {
        let id = ChatId("general".into());
        let mut s = mostik_core::mock::demo(1_794_300_000_000_000);
        s.chats.retain(|ch| ch.id == id);
        let ch = &mut s.chats[0];
        ch.set_notify_level(NotifyLevel::Mentions);
        (ch.unread, ch.last_seq, ch.seen_seq) = (20, 20, Some(0));
        ch.personal_mentions = [1600].into();
        s.messages = vec![message(2000, 20, "last")];
        recount_loaded(&mut s);
        assert_eq!(s.unread_badge(), (UnreadBadge::Mention, 1));
        assert!(s.chats[0].shows_unread());
        assert!(crate::hidden::came_back(&s.chats[0], 5));

        let mut fresh = s.clone();
        let ch = &mut fresh.chats[0];
        (ch.unread, ch.last_seq) = (30, 30);
        ch.personal_mentions.insert(2400);
        fresh.messages = vec![message(3000, 30, "@all")];
        merge_fresh(&mut s, fresh, &Default::default(), &Default::default());
        assert_eq!(s.unread_badge(), (UnreadBadge::Mention, 3));
        assert_eq!(s.chats[0].mentions(), 3);

        // A partial page overlaps one server entry. It contributes exactly once.
        let mut m = message(2400, 24, "@Ivan Petrov");
        m.personal_mention = true;
        s.messages.push(m);
        crate::ops::snapshot::recount_chat(&mut s, &id, &[]);
        assert_eq!(s.chats[0].counted_mentions(), 3);
        // The marker is for an unloaded message between the two mentions.
        assert!(s.read_chat_to(&id, 17, 1700, &[]));
        assert_eq!(s.chats[0].personal_mentions, [2400].into());
        s.read_chat(&id);
        assert_eq!(s.unread_badge(), (UnreadBadge::None, 0));
        assert!(s.chats[0].personal_mentions.is_empty());
    }

    /// A message that came while the snapshot was on its way, after its chat list, stays unread in a chat
    /// read till then; one the list counts already is not counted twice, nor one seen or answered.
    #[test]
    fn what_came_while_the_snapshot_was_made_stays_unread() {
        let id = ChatId("general".into());
        let snapshot = |unread, last_seq, seen, messages: Vec<Message>| {
            let mut s = mostik_core::mock::demo(1_794_300_000_000_000);
            s.chats.retain(|ch| ch.id == id);
            let ch = &mut s.chats[0];
            (ch.unread, ch.last_seq, ch.seen_seq) = (unread, last_seq, Some(seen));
            ch.personal_mentions.clear();
            ch.uncounted.clear();
            s.messages = messages;
            s
        };
        let merged = |mut s: Snapshot, fresh| {
            merge_fresh(&mut s, fresh, &Default::default(), &Default::default());
            (s.chats[0].unread, s.chats[0].last_seq)
        };
        let two = || vec![message(1100, 11, "one"), message(1200, 12, "two")];
        // The list is from before both, from between them, from after them.
        assert_eq!(merged(snapshot(2, 12, 10, two()), snapshot(0, 10, 10, vec![])), (2, 12));
        let listed = snapshot(1, 11, 10, vec![message(1100, 11, "one")]);
        assert_eq!(merged(snapshot(2, 12, 10, two()), listed), (2, 12));
        let listed = snapshot(2, 12, 10, vec![message(1200, 12, "two")]);
        assert_eq!(merged(snapshot(2, 12, 10, two()), listed), (2, 12));
        // Unread already, and not all of it is loaded.
        assert_eq!(merged(snapshot(7, 12, 5, two()), snapshot(5, 10, 5, vec![])), (7, 12));
        // Seen here as they came.
        assert_eq!(merged(snapshot(0, 12, 12, two()), snapshot(0, 10, 10, vec![])), (0, 12));
        // Answered from another device.
        let mut own = message(1300, 13, "mine");
        own.author = snapshot(0, 0, 0, vec![]).me;
        let all = two().into_iter().chain([own]).collect();
        assert_eq!(merged(snapshot(0, 13, 13, all), snapshot(0, 10, 10, vec![])), (0, 13));
    }

    /// An `@all` known here and not loaded any more is still a mention after a reconnection, till it is read:
    /// Telemost lists the personal ones only.
    #[test]
    fn an_unread_all_survives_a_reconnection() {
        let id = ChatId("general".into());
        let mut s = mostik_core::mock::demo(1_794_300_000_000_000);
        s.chats.retain(|ch| ch.id == id);
        s.messages = vec![message(2000, 20, "last")];
        let ch = &mut s.chats[0];
        (ch.unread, ch.last_seq, ch.seen_seq) = (10, 20, Some(10));
        ch.other_mentions = [1500].into();
        let merged = |seen: u64, unread| {
            let (mut s, mut fresh) = (s.clone(), s.clone());
            let ch = &mut fresh.chats[0];
            (ch.unread, ch.seen_seq, ch.seen_ts) = (unread, Some(seen), seen * 100);
            ch.other_mentions.clear();
            merge_fresh(&mut s, fresh, &Default::default(), &Default::default());
            (s.chats[0].unread, s.chats[0].mentions())
        };
        assert_eq!(merged(10, 10), (10, 1));
        // Read on another device while offline: past it, and to the end.
        assert_eq!(merged(16, 4), (4, 0));
        assert_eq!(merged(20, 0), (0, 0));
    }

    /// A personal mention deleted while the snapshot was on its way does not come back with it.
    #[test]
    fn a_deleted_mention_of_a_snapshot_does_not_count() {
        let id = ChatId("general".into());
        let mut s = mostik_core::mock::demo(1_794_300_000_000_000);
        s.chats.retain(|ch| ch.id == id);
        s.messages.clear();
        s.read_chat(&id);
        let mut fresh = s.clone();
        let ch = &mut fresh.chats[0];
        ch.set_notify_level(NotifyLevel::Mentions);
        (ch.unread, ch.last_seq, ch.seen_seq) = (20, 20, Some(0));
        ch.personal_mentions = [1600].into();
        fresh.messages = vec![message(2000, 20, "last")];
        merge_fresh(&mut s, fresh, &[(id, 1600)].into(), &Default::default());
        assert_eq!(s.unread_badge(), (UnreadBadge::None, 0));
    }

    /// A deleted unread message stays out of the count after a reconnection, whether the loaded
    /// feed has every unread message or not, and the snapshot does not bring it back.
    #[test]
    fn a_deleted_unread_message_stays_out_of_the_count_after_a_reconnection() {
        let general = ChatId("general".into());
        // Loaded: 7 (read), 8 (a mention); 9 came and was deleted.
        let mut s = mostik_core::mock::demo(1_794_300_000_000_000);
        s.messages = vec![message(700, 7, "read"), message(800, 8, "@all news")];
        crate::ops::snapshot::note_deleted(&general, 9);
        let deleted = std::collections::VecDeque::from([(general.clone(), 900)]);
        let fresh = |last_seq, unread, last: Message| {
            let mut fresh = mostik_core::mock::demo(1_794_300_000_000_000);
            let ch = fresh.chats.iter_mut().find(|ch| ch.id == general).unwrap();
            (ch.unread, ch.last_seq, ch.seen_seq) = (unread, last_seq, Some(7));
            fresh.messages = vec![last];
            fresh
        };
        let counts = |s: &Snapshot| s.chat(&general).map(|ch| (ch.unread, ch.mentions()));
        // The snapshot was taken before the deletion came: Telemost counts 8 and 9, and its last
        // message is 9. It does not come back, and only 8 counts, with its mention.
        let mut a = s.clone();
        merge_fresh(
            &mut a,
            fresh(9, 2, message(900, 9, "deleted")),
            &deleted,
            &Default::default(),
        );
        assert!(!a.messages.iter().any(|m| m.ts == 900));
        assert_eq!(counts(&a), Some((1, 1)));
        // 10 and 11 came while offline, the snapshot has only 11: Telemost's count of 4 less the
        // deletion known, the mention of what is loaded.
        merge_fresh(
            &mut s,
            fresh(11, 4, message(1100, 11, "last")),
            &deleted,
            &Default::default(),
        );
        assert_eq!(counts(&s), Some((3, 1)));
    }

    /// The chat list tells that its last message, unread, was deleted while offline: a copy loaded before does
    /// not bring it back into the counts, nor does its push, come late, take the one there out of them.
    #[test]
    fn a_last_message_deleted_while_offline_leaves_the_counts_once() {
        let general = ChatId("general".into());
        let counts = |s: &Snapshot| s.chat(&general).map(|ch| (ch.unread, ch.mentions()));
        let fresh = |deleted: &[(u64, Timestamp)]| {
            let mut fresh = mostik_core::mock::demo(1_794_300_000_000_000);
            let ch = fresh.chats.iter_mut().find(|ch| ch.id == general).unwrap();
            (ch.unread, ch.last_seq, ch.seen_seq) = (2, 9, Some(7));
            ch.personal_mentions = [900].into();
            fresh.messages = vec![];
            fresh.deleted = deleted.iter().map(|(n, ts)| (general.clone(), *n, *ts)).collect();
            fresh
        };
        // Both unread messages loaded before, or the deleted one alone.
        let both = vec![message(800, 8, "there"), message(900, 9, "deleted")];
        for loaded in [both.clone(), both[1..].to_vec()] {
            let c = crate::ops::test_ctx();
            let mut s = mostik_core::mock::demo(1_794_300_000_000_000);
            s.messages = loaded;
            merge_fresh(&mut s, fresh(&[(9, 900)]), &Default::default(), &Default::default());
            assert_eq!(counts(&s), Some((1, 0)));
            assert!(s.deleted.is_empty());
            c.snap.set(s);
            crate::ops::snapshot::remove(c, &general, 900, None);
            assert_eq!(c.snap.with_untracked(counts), Some((1, 0)));
        }
        // At a start there is nothing loaded: the only unread one deleted, none is left.
        let mut s = fresh(&[(9, 900)]);
        s.chats.iter_mut().for_each(|ch| ch.seen_seq = Some(8));
        s.chats.iter_mut().for_each(|ch| ch.unread = 1);
        recount_loaded(&mut s);
        assert_eq!(counts(&s), Some((0, 0)));
    }

    /// The last message of a chat deleted while offline goes with the reconnection, before the chat is opened:
    /// search finds what is loaded.
    #[test]
    fn a_message_deleted_while_offline_is_not_found_any_more() {
        let c = crate::ops::test_ctx();
        let general = ChatId("general".into());
        let mut s = mostik_core::mock::demo(1_794_300_000_000_000);
        s.messages = vec![message(800, 8, "there"), message(900, 9, "deleted")];
        let mut fresh = s.clone();
        c.snap.set(s);
        fresh.messages = vec![];
        fresh.deleted = vec![(general, 9, 900)];
        remove_deleted(c, &fresh);
        c.snap
            .update(|s| merge_fresh(s, fresh, &c.deleted.get_untracked(), &Default::default()));
        let texts = |s: &Snapshot| s.messages.iter().map(|m| m.text.clone()).collect::<Vec<_>>();
        assert_eq!(c.snap.with_untracked(texts), ["there"]);
    }

    /// A chat the user keeps unread here stays unread through a reconnection, though it was read
    /// on another device meanwhile; what came while offline counts too.
    #[test]
    fn a_chat_kept_unread_stays_unread_through_a_reconnection() {
        let general = ChatId("general".into());
        let mut s = mostik_core::mock::demo(1_794_300_000_000_000);
        s.messages = vec![message(700, 7, "read"), message(800, 8, "@all news")];
        if let Some(ch) = s.chats.iter_mut().find(|ch| ch.id == general) {
            (ch.unread, ch.last_seq, ch.seen_seq) = (1, 8, Some(7));
            ch.other_mentions = [800].into();
        }
        let mut kept = crate::ops::KeptUnread::new();
        crate::ops::messages::mark_unread_in(&mut s, &mut kept, &message(800, 8, "@all news"), 1);
        // Read to the end on another device; 9 came while offline.
        let mut fresh = mostik_core::mock::demo(1_794_300_000_000_000);
        let ch = fresh.chats.iter_mut().find(|ch| ch.id == general).unwrap();
        (ch.unread, ch.last_seq, ch.seen_seq) = (0, 9, Some(9));
        fresh.messages = vec![message(900, 9, "last")];
        merge_fresh(&mut s, fresh, &Default::default(), &kept);
        let ch = s.chat(&general).unwrap();
        assert_eq!((ch.unread, ch.mentions(), ch.seen_seq), (2, 1, Some(7)));
    }

    /// Nothing leads back to a chat the user left or was removed from while offline.
    #[test]
    fn a_chat_lost_while_offline_is_nowhere_to_go_back_to() {
        let c = test_ctx();
        let (general, dev) = (ChatId("general".into()), ChatId("dev".into()));
        let mut s = mostik_core::mock::demo(1_794_300_000_000_000);
        s.chats.retain(|ch| ch.id != general);
        c.snap.set(s);
        // The one open is another: opening the next chat needs a page.
        c.current.set(dev.clone());
        c.nav_back.set(vec![dev.clone(), general.clone()]);
        c.recent.set(vec![general.clone(), dev.clone()]);
        drop_gone(c, std::slice::from_ref(&general));
        assert_eq!(c.current.get_untracked(), dev);
        assert_eq!(c.nav_back.get_untracked(), std::slice::from_ref(&dev));
        assert_eq!(c.recent.get_untracked(), [dev]);
    }

    /// The messages of a chat the user left or was removed from while offline go with it after a
    /// reconnection: search would find them still.
    #[test]
    fn a_chat_lost_while_offline_takes_its_messages_along() {
        let general = ChatId("general".into());
        let mut s = mostik_core::mock::demo(1_794_300_000_000_000);
        s.messages = vec![message(700, 7, "private plans")];
        let mut fresh = mostik_core::mock::demo(1_794_300_000_000_000);
        fresh.chats.retain(|ch| ch.id != general);
        fresh.messages = vec![];
        merge_fresh(&mut s, fresh, &Default::default(), &Default::default());
        assert!(s.messages.iter().all(|m| m.chat_id != general));
        // Still in the chat: what was loaded stays.
        let mut s = mostik_core::mock::demo(1_794_300_000_000_000);
        s.messages = vec![message(700, 7, "plans")];
        let mut fresh = mostik_core::mock::demo(1_794_300_000_000_000);
        fresh.messages = vec![];
        merge_fresh(&mut s, fresh, &Default::default(), &Default::default());
        assert_eq!(s.messages.len(), 1);
    }
}
