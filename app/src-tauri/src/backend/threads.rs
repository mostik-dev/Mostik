//! Followed threads: the list for "Threads", and which thread replies notify.

use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use mostik_core::event::Alert;
use mostik_core::{ChatId, Message, Timestamp, User};
use mostik_ipc::Threads;
use mostik_ipc::cmd::{self, Args, Out, ThreadReadArgs};
use mostik_yandex::convert::{self, LiveEvent};
use mostik_yandex::diag::shape;
use mostik_yandex::wire;
use mostik_yandex::xiva_client::XivaError;
use serde_json::Value;
use tauri::{AppHandle, Manager};

use super::connection::{id_patterns, probing, write_probe};
use super::notify::notify;
use super::{AppState, Live, Shared, emit_live, live, note_files, push, target_chat};

/// Threads the user follows, with unread counts, like Slack's "Threads". The UI asks once per
/// connection and then keeps the list current from the pushes. The thread ID format goes to
/// the diagnostics.
#[tauri::command]
pub async fn followed_threads(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
) -> Result<Out<cmd::FollowedThreads>, String> {
    let live = live(&state).await?;
    let v = live.xiva.call("history", &wire::thread_list(0), 30).await;
    if probing()
        && let Ok(v) = &v
    {
        write_probe(&app, "probe-threads.json", &{
            let mut entry = id_patterns(v);
            entry["shape"] = shape(v);
            entry
        });
    }
    let v = threads_answer(v)?;
    let (threads, users) = remember_threads(&state, &live, &v);
    super::notify::sync_read_threads(&threads);
    Ok(Threads { threads, users })
}

/// The list of followed threads, unless it is an error with none of them: that one says nothing of them, and with none
/// followed their replies would not notify.
fn threads_answer(v: Result<Value, XivaError>) -> Result<Value, String> {
    let v = v.map_err(|e| e.to_string())?;
    if convert::reports_error(&v) && convert::followed_threads(&v, None).0.is_empty() {
        return Err(super::not_returned("the threads", &v));
    }
    Ok(v)
}

/// Parses the followed threads and records them as the ones whose replies notify, and their
/// attachments as ones the UI may save. Threads the user left meanwhile stay out. Those with all
/// replies deleted stay in, with none: Telemost still has the user follow them, and the UI keeps
/// them out of sight until a new reply ([`mostik_core::FollowedThread::has_replies`]).
fn remember_threads(state: &AppState, live: &Live, v: &Value) -> (Vec<mostik_core::FollowedThread>, Vec<User>) {
    let (mut threads, users) = convert::followed_threads(v, Some(&live.me));
    if let Ok(mut sh) = live.shared.lock() {
        threads.retain(|t| !sh.service.contains(&t.parent.chat_id.0));
        threads.retain(|t| !sh.left.contains(&(t.parent.chat_id.0.clone(), t.parent.ts)));
        sh.muted_threads = threads
            .iter()
            .filter(|t| t.level == mostik_core::NotifyLevel::Mentions)
            .filter_map(|t| t.id())
            .collect();
        sh.followed = threads
            .iter()
            .map(|t| (t.parent.chat_id.0.clone(), t.parent.ts))
            .collect();
        // Joined by a push: the list takes over those it has; the others it may not have yet.
        let listed = std::mem::take(&mut sh.followed);
        sh.joined.retain(|k| !listed.contains(k));
        sh.followed = listed;
    }
    note_files(state, live, threads.iter().map(|t| &t.parent));
    (threads, users)
}

/// A reply that waits for the list of threads, with its author and how it is to notify.
type Waiting = (Message, Option<User>, Alert);

/// The replies that wait for the list of threads to be fetched again, and that fetch ([`refresh_threads`]).
#[derive(Default)]
pub(super) struct ThreadFetch {
    /// Those that came since the list was asked for: it may be from before them, and they wait for the next.
    waiting: Vec<Waiting>,
    /// Those the list on its way is to tell of.
    asked: Vec<Waiting>,
    /// The list is wanted again, since it was asked for.
    wanted: bool,
    running: bool,
}

impl ThreadFetch {
    /// The list is wanted again. Returns whether [`refresh_threads`] is to start: running already, it goes on.
    pub(super) fn want(&mut self) -> bool {
        self.wanted = true;
        !std::mem::replace(&mut self.running, true)
    }

    /// `reply` waits for the list. Returns what [`Self::want`] does.
    pub(super) fn wait(&mut self, reply: Waiting) -> bool {
        self.waiting.push(reply);
        self.want()
    }

    /// The list is asked for now.
    fn ask(&mut self) {
        self.wanted = false;
        self.asked.append(&mut self.waiting);
    }

    /// The list came, or did not: the replies it was asked for, and whether to ask again.
    fn came(&mut self) -> (Vec<Waiting>, bool) {
        self.running = self.wanted;
        (std::mem::take(&mut self.asked), self.wanted)
    }

    /// The message of `chat` at `ts` is deleted: there is nothing to tell of.
    pub(super) fn forget(&mut self, chat: &ChatId, ts: Timestamp) {
        for replies in [&mut self.waiting, &mut self.asked] {
            replies.retain(|(m, ..)| m.chat_id != *chat || m.ts != ts);
        }
    }

    #[cfg(test)]
    pub(super) fn times(&self) -> Vec<Timestamp> {
        self.asked.iter().chain(&self.waiting).map(|(m, ..)| m.ts).collect()
    }
}

/// Fetches the followed threads again a moment after a reply in a thread the list did not
/// have (several replies wait for one fetch): Telemost may have subscribed the user to it,
/// for example for a mention. The UI gets the new list, and the waiting replies notify if
/// their thread is followed now. Those that come while it is on its way have a fetch of their own after it.
pub(super) async fn refresh_threads(app: AppHandle, shared: Arc<StdMutex<Shared>>) {
    loop {
        tokio::time::sleep(Duration::from_millis(1500)).await;
        let Ok(()) = shared.lock().map(|mut sh| sh.thread_fetch.ask()) else {
            return;
        };
        let fetched = match live(&app.state::<AppState>()).await {
            Ok(live) if Arc::ptr_eq(&live.shared, &shared) => {
                threads_answer(live.xiva.call("history", &wire::thread_list(0), 30).await)
                    .map(|v| remember_threads(&app.state::<AppState>(), &live, &v))
                    .map_err(|e| eprintln!("threads: {e}"))
                    .ok()
            }
            _ => None,
        };
        let (waiting, again) = {
            let Ok(mut sh) = shared.lock() else { return };
            let (waiting, again) = sh.thread_fetch.came();
            if fetched.is_some() {
                for (m, ..) in &waiting {
                    if let Some(key) = thread_key(m)
                        && !sh.follows(&key)
                    {
                        sh.not_followed.insert(key);
                    }
                }
            }
            (waiting, again)
        };
        tell_waiting(&app, &shared, fetched, waiting);
        if !again {
            return;
        }
    }
}

/// The list of threads came as `fetched`, or did not: the UI gets it, and the replies `waiting` for it notify if their
/// thread is followed.
fn tell_waiting(
    app: &AppHandle,
    shared: &Arc<StdMutex<Shared>>,
    fetched: Option<(Vec<mostik_core::FollowedThread>, Vec<User>)>,
    waiting: Vec<Waiting>,
) {
    let Some((threads, users)) = fetched else {
        // Without the list only the threads Telemost said the user joined are known to notify.
        for (m, author, alert) in waiting {
            if shared
                .lock()
                .is_ok_and(|sh| thread_key(&m).is_some_and(|k| sh.follows(&k)))
            {
                notify(app, shared, &m, author.as_ref(), alert);
            }
        }
        return;
    };
    eprintln!(
        "threads fetched again for {} replies: {} followed",
        waiting.len(),
        threads.len()
    );
    // Checked again and sent under the lock: a departure handled meanwhile either keeps its
    // thread out of this list or reaches the UI after it.
    if let Ok(sh) = shared.lock() {
        let threads: Vec<_> = threads
            .iter()
            .filter(|t| !sh.left.contains(&(t.parent.chat_id.0.clone(), t.parent.ts)))
            .cloned()
            .collect();
        emit_live(app, sh.connection, LiveEvent::Threads { threads, users });
    }
    for (m, author, alert) in waiting {
        let followed = shared
            .lock()
            .is_ok_and(|sh| thread_key(&m).is_some_and(|k| sh.follows(&k)));
        if followed {
            notify(app, shared, &m, author.as_ref(), alert);
        }
    }
    // After them: one may have been read while it waited.
    super::notify::sync_read_threads(&threads);
}

/// `(chat, parent)` of a thread reply.
fn thread_key(m: &Message) -> Option<(String, Timestamp)> {
    m.thread_parent.map(|p| (m.chat_id.0.clone(), p))
}

/// Whether a reply can notify now: it is in a followed thread or is not a reply. A reply in a
/// thread of unknown standing waits for the list to be fetched again (see [`refresh_threads`]).
pub(super) fn reply_notifies_now(
    app: &AppHandle,
    shared: &Arc<StdMutex<Shared>>,
    m: &Message,
    author: Option<&User>,
    alert: Alert,
) -> bool {
    let Some(key) = thread_key(m) else { return true };
    let Ok(mut sh) = shared.lock() else { return false };
    if sh.me.as_ref() == Some(&m.author) {
        // An edit is no new reply: it subscribes no one.
        if m.edited {
            return false;
        }
        // Telemost subscribes the user to a thread they reply in.
        sh.not_followed.remove(&key);
        let revived = sh.left.remove(&key);
        sh.followed.insert(key);
        // The UI dropped a thread the user left and cannot bring it back without its parent:
        // it gets the list fetched again.
        if revived && sh.ready && sh.thread_fetch.want() {
            let (app, shared) = (app.clone(), shared.clone());
            tauri::async_runtime::spawn(async move { refresh_threads(app, shared).await });
        }
        return false;
    }
    if sh.follows(&key) {
        return true;
    }
    if !m.edited && m.personal_mention {
        // Telemost subscribes the user to a thread they are mentioned in, left or not.
        sh.left.remove(&key);
    }
    if m.edited || !sh.ready || (sh.not_followed.contains(&key) && !m.personal_mention) {
        return false;
    }
    if sh.thread_fetch.wait((m.clone(), author.cloned(), alert)) {
        let (app, shared) = (app.clone(), shared.clone());
        tauri::async_runtime::spawn(async move { refresh_threads(app, shared).await });
    }
    false
}

/// Marks the thread of message `parent` read up to its reply `ts` with number `seq_no`
/// (the thread chat's own numbering).
#[tauri::command]
pub async fn mark_thread_read(
    state: tauri::State<'_, AppState>,
    args: Args<cmd::MarkThreadRead>,
) -> Result<Out<cmd::MarkThreadRead>, String> {
    let ThreadReadArgs {
        chat_id: ChatId(chat_id),
        parent,
        ts,
        seq_no,
    } = args;
    let live = live(&state).await?;
    let thread = target_chat(&chat_id, Some(parent))?;
    super::notify::dismiss_read_thread(&chat_id, parent, ts, seq_no);
    push(&live, wire::seen_marker(&thread, ts, seq_no)).await.map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A reply that comes while the list is on its way waits for the next one, asked for by the same run: this list
    /// may be from before it, and would say its thread is not followed.
    #[test]
    fn a_reply_waits_for_a_list_asked_for_after_it() {
        let reply = |ts| (crate::backend::notify::tests::msg("a", ts, "ann"), None, Alert::Default);
        let times = |replies: Vec<Waiting>| replies.iter().map(|(m, ..)| m.ts).collect::<Vec<_>>();
        let mut fetch = ThreadFetch::default();
        assert!(fetch.wait(reply(10)));
        assert!(!fetch.wait(reply(20)));
        fetch.ask();
        // Deleted while the list is on its way.
        fetch.forget(&ChatId("a".into()), 10);
        assert!(!fetch.wait(reply(30)));
        let (told, again) = fetch.came();
        assert_eq!((times(told), again), (vec![20], true));
        fetch.ask();
        let (told, again) = fetch.came();
        assert_eq!((times(told), again), (vec![30], false));
        // With none left, the next one starts the run again.
        assert!(fetch.want());
    }

    #[test]
    fn an_error_without_threads_is_not_their_list() {
        let taken = |v: Value| threads_answer(Ok(v)).is_ok();
        assert!(taken(json!({"Chats": []})));
        assert!(!taken(json!({"Status": 13, "Chats": []})));
        // It may name the chat it is about.
        let about = json!({"ChatId": "100/0/a_1", "Messages": []});
        assert!(!taken(
            json!({"Status": 2, "Chats": [about], "ErrorInfos": [{"Message": "busy"}]})
        ));
        let with = |parent: Value| {
            let thread = json!({"ChatId": "100/0/a_1", "ThreadParentMessage": parent});
            taken(json!({"Status": 2, "Chats": [thread], "ErrorInfos": [{"Message": "busy"}]}))
        };
        assert!(!with(json!({})));
        assert!(with(
            json!({"ClientMessage": {"Plain": {"ChatId": "0/0/a", "Text": {"MessageText": "plan"}}},
            "ServerMessageInfo": {"Timestamp": 1, "SeqNo": 1, "From": {"Guid": "u1"}}})
        ));
    }
}
