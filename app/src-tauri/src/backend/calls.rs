//! Calls from a chat, like Slack huddles: starting or joining one, and the call window from the
//! sidebar.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;

use mostik_core::{CallNote, ChatId, ChatKind, Meeting, Message, Timestamp, UserId};
use mostik_ipc::cmd::{self, Args, Out, StartCallArgs};
use mostik_yandex::web::WebError;
use mostik_yandex::{convert, wire};
use reqwest::StatusCode;
use serde_json::{Value, json};
use tauri::{AppHandle, Manager};

use super::{AppState, Live, live, rpc};
use crate::call;

/// What Telemost said of a call in a chat.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct Known {
    /// The time of the latest note of it.
    ts: Timestamp,
    ended: bool,
    /// Telemost said so as it happened, on this connection: the history has nothing newer. A
    /// meeting may be used again after it ended, with the same link.
    live: bool,
    /// More than two people were in it at once, since it started last.
    crowded: bool,
    /// The latest socket version for this meeting, kept across call notes and reconnects.
    version: Option<u64>,
}

/// A call with a person that the user started here or answered here: leaving it ends it for both (see
/// [`end_for_both`]), unless someone else has joined the two.
#[derive(Clone)]
pub(crate) struct Personal {
    /// The session and the account it is of: no other one ends it.
    session: u64,
    owner: call::Owner,
    /// The server's meeting ID, sent back unchanged when the user hangs up.
    meeting_id: String,
    fate: Arc<Fate>,
}

/// What has become of a call with a person, of this very one: the meeting may be used again for the next
/// one, which has its own.
#[derive(Default)]
struct Fate {
    /// Telemost has told of more than two people in it.
    crowded: AtomicBool,
    /// The user has left it.
    left: AtomicBool,
    /// Since then it has ended, or the meeting is of another call.
    over: AtomicBool,
}

impl Personal {
    /// Whether leaving the call ends it.
    fn ends(&self) -> bool {
        !self.fate.crowded.load(Ordering::SeqCst) && !self.fate.over.load(Ordering::SeqCst)
    }
}

/// A personal call tracked while its window is open.
struct OpenPersonal {
    chat_id: String,
    number: String,
    /// Late updates at or before this version may belong to a previous use of the link.
    version_at_open: Option<u64>,
    fate: Weak<Fate>,
}

impl OpenPersonal {
    /// The call has ended or given way to another one: if the user has left it, there is nothing to end.
    fn pass(&self) {
        if let Some(fate) = self.fate.upgrade()
            && fate.left.load(Ordering::SeqCst)
        {
            fate.over.store(true, Ordering::SeqCst);
        }
    }
}

/// The calls Telemost told of in the chats of one account. Only these are joined from a chat: a
/// script in the window cannot pass another meeting off as the call of a chat (#88).
#[derive(Default)]
pub(super) struct KnownCalls {
    owner: Option<UserId>,
    /// By chat and link.
    calls: BTreeMap<(String, String), Known>,
    personal: Vec<OpenPersonal>,
}

impl KnownCalls {
    /// The account of a new connection is `me`: the calls of another one go.
    pub(super) fn adopt(&mut self, me: &UserId) {
        if self.owner.as_ref() != Some(me) {
            self.clear();
            self.owner = Some(me.clone());
        }
    }

    /// Whether the calls are of account `me`: what another one was told, as a page of the history
    /// that comes late, is not written.
    fn are_of(&mut self, me: &UserId) -> bool {
        self.owner.get_or_insert_with(|| me.clone()) == me
    }

    /// Records the calls that start, ring or end in `messages` of account `me`, `live` ones or of the
    /// history.
    fn note<'a>(&mut self, me: &UserId, messages: impl IntoIterator<Item = &'a Message>, live: bool) {
        if !self.are_of(me) {
            return;
        }
        for m in messages {
            let Some(call) = m.call.as_ref().filter(|c| !c.url().is_empty()) else {
                continue;
            };
            // The ringing repeats, and a late repeat is no news.
            let live = live && !matches!(call, CallNote::Ringing { .. });
            if live && matches!(call, CallNote::Ended { .. }) {
                let number = convert::meeting_id(call.url());
                let same = |open: &&OpenPersonal| open.chat_id == m.chat_id.0 && open.number == number;
                self.personal.iter().filter(same).for_each(OpenPersonal::pass);
            }
            let key = (m.chat_id.0.clone(), call.url().to_owned());
            let known = self.calls.entry(key).or_default();
            if live || (!known.live && m.ts > known.ts) {
                known.ended = matches!(call, CallNote::Ended { .. });
                known.crowded &= !known.ended;
                known.live = live;
            }
            known.ts = known.ts.max(m.ts);
        }
    }

    /// Records what Telemost says of a call going on and returns whether to forward the update.
    fn note_meeting(&mut self, me: &UserId, meeting: &Meeting) -> bool {
        if !self.are_of(me) {
            // A reconnect can identify the account before the snapshot replaces the cache.
            return true;
        }
        let key = (meeting.chat_id.0.clone(), meeting.url.clone());
        let known = self.calls.entry(key).or_default();
        let stale = known.version.is_some() && meeting.version <= known.version;
        let crowd = meeting.participants > 2;
        if !stale {
            known.version = meeting.version;
            known.ts = known.ts.max(meeting.started);
            known.ended = meeting.ended;
            known.live = true;
            known.crowded = !meeting.ended && (known.crowded || crowd);
        }
        if crowd || meeting.ended {
            let number = convert::meeting_id(&meeting.url);
            for call in &self.personal {
                if call.chat_id != meeting.chat_id.0
                    || call.number != number
                    || (stale && meeting.version <= call.version_at_open)
                {
                    continue;
                }
                if crowd && let Some(fate) = call.fate.upgrade() {
                    fate.crowded.store(true, Ordering::SeqCst);
                }
                if meeting.ended {
                    call.pass();
                }
            }
        }
        !stale
    }

    /// The user calls or joins again in chat `chat_id`, or in the meeting at `url`: a call they have left there
    /// is not ended any more, or the new one would end with it.
    fn take_up(&self, chat_id: Option<&str>, url: Option<&str>) {
        let number = url.map(convert::meeting_id);
        let same = |open: &&OpenPersonal| chat_id == Some(&open.chat_id) || number.as_ref() == Some(&open.number);
        self.personal.iter().filter(same).for_each(OpenPersonal::pass);
    }

    /// The account `owner` of session `session` starts or answers a call with a person here. Someone else
    /// may be in it already.
    fn personal(&mut self, session: u64, owner: call::Owner, chat_id: &str, meeting_id: &str) -> Personal {
        let number = convert::meeting_id(meeting_id);
        let mut crowded = false;
        let mut version_at_open = None;
        for ((chat, url), known) in &self.calls {
            if chat == chat_id && convert::meeting_id(url) == number {
                crowded |= known.crowded;
                version_at_open = version_at_open.max(known.version);
            }
        }
        let fate = Arc::new(Fate {
            crowded: AtomicBool::new(crowded),
            ..Fate::default()
        });
        self.personal.retain(|call| call.fate.strong_count() > 0);
        self.personal.push(OpenPersonal {
            chat_id: chat_id.to_owned(),
            number,
            version_at_open,
            fate: Arc::downgrade(&fate),
        });
        Personal {
            session,
            owner,
            meeting_id: meeting_id.to_owned(),
            fate,
        }
    }

    /// Whether `url` is a call of chat `chat_id` of account `me` that has not ended.
    fn knows(&self, me: &UserId, chat_id: &str, url: &str) -> bool {
        let call = self.calls.get(&(chat_id.to_owned(), url.to_owned()));
        self.owner.as_ref() == Some(me) && call.is_some_and(|c| !c.ended)
    }

    /// The connection broke: what happens in the calls now is not heard of.
    fn miss(&mut self) {
        for known in self.calls.values_mut() {
            known.live = false;
        }
    }

    pub(super) fn clear(&mut self) {
        self.owner = None;
        self.calls.clear();
        self.personal.clear();
    }
}

/// Changes the calls known, unless session `session` has ended (`None`): what comes late of it must
/// not land among those of the next one. Checked under the lock: a sign-out renews the session first
/// and clears the calls after.
pub(super) fn with_calls<T>(state: &AppState, session: u64, change: impl FnOnce(&mut KnownCalls) -> T) -> Option<T> {
    let mut known = state.known_calls.lock().ok()?;
    state.session.is_current(session).then(|| change(&mut known))
}

/// Records the calls in messages of account `me` of session `session`: see [`KnownCalls::note`].
pub(super) fn note_calls<'a>(
    state: &AppState,
    session: u64,
    me: &UserId,
    messages: impl IntoIterator<Item = &'a Message>,
    live: bool,
) {
    with_calls(state, session, |known| known.note(me, messages, live));
}

/// Records a `meeting_updated` event of account `me`. Returns whether it should go on to the UI.
pub(super) fn note_meeting(state: &AppState, session: u64, me: &UserId, meeting: &Meeting) -> bool {
    with_calls(state, session, |known| known.note_meeting(me, meeting)).unwrap_or(false)
}

/// The user joins the meeting at `url` by its link: see [`KnownCalls::take_up`].
pub(super) fn note_joined(state: &AppState, session: u64, url: &str) {
    with_calls(state, session, |known| known.take_up(None, Some(url)));
}

/// The connection of session `session` closed: see [`KnownCalls::miss`].
pub(super) fn note_calls_missed(state: &AppState, session: u64) {
    with_calls(state, session, KnownCalls::miss);
}

/// The person a call started in chat `chat_id` rings: the other side of a direct chat of `me`, `None`
/// in any other chat. A direct chat of two other people is refused.
fn person_to_ring(chat_id: &str, me: &UserId) -> Result<Option<UserId>, String> {
    let ChatKind::Direct { peer } = convert::chat_kind(chat_id, Some(me), false) else {
        return Ok(None);
    };
    let mine = [format!("{}_{}", me.0, peer.0), format!("{}_{}", peer.0, me.0)];
    if mine.iter().any(|id| id == chat_id) {
        Ok(Some(peer))
    } else {
        Err(cmd::CALL_NOT_MEMBER.into())
    }
}

/// Whether a meeting may be started in chat `chat_id`: not in a channel, where Telemost refuses
/// `create_meeting` to everyone, admins too, and its own client shows no call button.
fn starts_meetings(chat_id: &str) -> bool {
    convert::chat_kind(chat_id, None, false) != ChatKind::Broadcast
}

/// Whether the user is in chat `chat_id`: one of their list, which a chat they leave goes from, or
/// their `own` direct chat, which may not be there yet. Not a service chat, which the UI never shows.
fn has_chat(live: &Live, chat_id: &str, own: bool) -> bool {
    live.shared
        .lock()
        .is_ok_and(|sh| !sh.service.contains(chat_id) && (own || sh.titles.contains_key(chat_id)))
}

/// Whether what the user asked for over connection `live` of session `session` may still be done:
/// they have not signed out, and no reconnection came back as another account.
async fn still_theirs(state: &AppState, session: u64, live: &Live) -> bool {
    let same = state.live.lock().await.as_ref().is_some_and(|l| l.me == live.me);
    same && state.session.is_current(session)
}

/// A call from a chat, like a Slack huddle: the meeting bound to the chat (`create_meeting`) opens
/// in the call window (`call.rs`). In a direct chat it is a call to the person, as in the web
/// client: `create_personal_meeting` rings them. `meeting_id` is the meeting link itself. `label` is what the
/// window title and the sidebar show: `#dev` or the person's name. `url` is the link of a call
/// already going on in the chat: joining it needs no `create_meeting`. Neither is taken on trust:
/// the chat must be the user's and the link a call Telemost told of there.
#[tauri::command]
pub async fn start_call(app: AppHandle, args: Args<cmd::StartCall>) -> Result<Out<cmd::StartCall>, String> {
    let StartCallArgs {
        chat_id: ChatId(chat_id),
        label,
        url,
    } = args;
    open_call(&app, chat_id, label, url).await
}

fn validate_join_url(url: Option<&str>) -> Result<(), String> {
    if url.is_some_and(|url| !call::is_meeting_url(url)) {
        return Err(cmd::CALL_UNKNOWN.into());
    }
    Ok(())
}

/// See [`start_call`]. Joining a call that rings for the user answers it, but only once its window
/// is open: with another call open, no connection or a window that does not start it goes on
/// ringing, and the refusal comes back, rather than stopping on every device for a call that never
/// opens. Here the ringtone is silent meanwhile.
///
/// Leaving ends a call with a person for both, one started here or answered here (see
/// [`end_for_both`]). A meeting merely joined goes on without the user (#88).
pub(crate) async fn open_call(
    app: &AppHandle,
    chat_id: String,
    label: String,
    url: Option<String>,
) -> Result<(), String> {
    validate_join_url(url.as_deref())?;
    let state = app.state::<AppState>();
    let session = state.session.current();
    let info = call::CallInfo {
        chat_id: Some(ChatId(chat_id.clone())),
        label,
        generation: 0,
    };
    // The connection the user asked over: while the call waits for another one to open, they may
    // sign in as someone else.
    let asked = live(&state).await;
    let ring = url
        .as_deref()
        .and_then(|url| crate::ring::answer(app, Some(&chat_id), url));
    let joined = url.clone();
    // Runs only when no call is open: `create_meeting` announces the call in the chat. An open
    // call comes to the front even without a connection.
    let prepare = || async {
        let live = asked?;
        if !still_theirs(&state, session, &live).await {
            return Err(call::SIGNED_OUT.into());
        }
        let peer = person_to_ring(&chat_id, &live.me)?;
        if !has_chat(&live, &chat_id, peer.is_some()) {
            return Err(cmd::CALL_NOT_MEMBER.into());
        }
        if url.is_none() && !starts_meetings(&chat_id) {
            return Err(cmd::CALL_IN_CHANNEL.into());
        }
        with_calls(&state, session, |known| known.take_up(Some(&chat_id), url.as_deref()));
        let jar = live.web.jar().clone();
        let personal = |meeting_id: &str| personal(&state, session, &live, &chat_id, meeting_id);
        if let Some(url) = url {
            // A call that rings is there, unless the caller hung up while this one waited its turn.
            let ringing = ring.as_ref().filter(|ring| crate::ring::rings(app, &ring.id));
            let known = || with_calls(&state, session, |known| known.knows(&live.me, &chat_id, &url));
            if ringing.is_none() && known() != Some(true) {
                return Err(cmd::CALL_UNKNOWN.into());
            }
            return Ok(call::Prepared {
                personal: ringing
                    .filter(|_| peer.is_some())
                    .and_then(|ring| personal(&ring.meeting_id)),
                url,
                jar,
                owner: super::call_owner(&live),
                rings: false,
            });
        }
        let Some(UserId(peer)) = peer else {
            let v = rpc(
                &live,
                "create_meeting",
                json!({ "chat_id": chat_id, "supported_features": [] }),
            )
            .await?;
            let id = v
                .pointer("/data/meeting_id")
                .and_then(Value::as_str)
                .ok_or("Telemost did not return the meeting link")?;
            let url = convert::meeting_url(id);
            return Ok(call::Prepared {
                url,
                jar,
                owner: super::call_owner(&live),
                personal: None,
                rings: false,
            });
        };
        let ring = ring_person(app.clone(), live.clone(), session, chat_id.clone(), peer);
        let (url, personal) = call::ring_out(app, ring).await?;
        Ok(call::Prepared {
            personal,
            url,
            jar,
            owner: super::call_owner(&live),
            rings: true,
        })
    };
    let opened = call::open_chat_call(app, info, joined.as_deref(), session, prepare).await;
    if let Some(ring) = ring {
        crate::ring::answered(app, &ring.id, opened.is_ok());
    }
    opened
}

/// A call with a person of chat `chat_id` that the user starts or answers here over `live`; `None` once
/// session `session` has ended.
fn personal(state: &AppState, session: u64, live: &Arc<Live>, chat_id: &str, meeting_id: &str) -> Option<Personal> {
    let owner = super::call_owner(live);
    with_calls(state, session, |known| {
        known.personal(session, owner, chat_id, meeting_id)
    })
}

/// Rings `peer`, the other side of direct chat `chat_id`: the link of the call, and what ends it.
/// `create_meeting` in a direct chat opens a meeting the person never hears of.
async fn ring_person(
    app: AppHandle,
    live: Arc<Live>,
    session: u64,
    chat_id: String,
    peer: String,
) -> Result<call::Rung, String> {
    let v = rpc(
        &live,
        "create_personal_meeting",
        json!({ "call_type": "audio", "user_guid": peer, "supported_features": ["end_action"] }),
    )
    .await?;
    let id = v
        .pointer("/data/meeting_info/meeting_id")
        .and_then(Value::as_str)
        .ok_or("Telemost did not return the meeting link")?;
    let ends = personal(&app.state::<AppState>(), session, &live, &chat_id, id);
    Ok((convert::meeting_url(id), ends))
}

/// The call window comes to the front (where the desktop lets an app raise its windows:
/// Windows, macOS, X11 and KDE Plasma do, other Wayland compositors usually do not).
#[tauri::command]
pub async fn focus_call(app: AppHandle) -> Out<cmd::FocusCall> {
    call::focus(&app).await;
}

/// "Leave" in the sidebar call bar: the call window closes.
#[tauri::command]
pub fn leave_call(app: AppHandle) -> Out<cmd::LeaveCall> {
    call::close(&app);
}

/// The current call, for a UI that has just loaded.
#[tauri::command]
pub fn current_call(app: AppHandle) -> Out<cmd::CurrentCall> {
    call::shown(&app)
}

/// "Invite" in the call window with no chat to add people to: the link of the call goes to the
/// clipboard from here, as the main window may not have the focus the page needs for it (#76).
/// Only the link of the call still open: one left since the click is not copied as if it were.
#[tauri::command]
pub async fn copy_call_link(app: AppHandle, args: Args<cmd::CopyCallLink>) -> Result<Out<cmd::CopyCallLink>, String> {
    if call::link(&app).as_deref() != Some(args.url.as_str()) {
        return Err(cmd::CALL_NOT_OPEN.into());
    }
    crate::clipboard::write_text(&app, &args.url).await
}

/// How long the end of a call is tried again while the network or Telemost does not let it through: a
/// reconnection takes a few seconds.
const ENDING_FOR: Duration = Duration::from_secs(12);
/// How long one try waits for the answer.
const ENDING_TRY: Duration = Duration::from_secs(5);
/// The pause before the next one.
const ENDING_PAUSE: Duration = Duration::from_secs(2);

/// The user left call `call` with a person: it ends for the other side too, which otherwise goes on
/// ringing or waits alone in the meeting. Supported by `end_action` in `create_personal_meeting`, as
/// the web client does on hanging up. Once Telemost has told of someone else there, the call goes on
/// without the user instead (#88).
///
/// The request needs no socket, so it goes while Mostik reconnects as well; one that does not get
/// through is tried again for [`ENDING_FOR`], over the connection there is by then (#146).
pub(crate) async fn end_for_both(app: &AppHandle, call: Personal) {
    call.fate.left.store(true, Ordering::SeqCst);
    if !call.ends() {
        eprintln!("call: others have joined the call, it goes on without the user");
        return;
    }
    let state = app.state::<AppState>();
    // The person may ring back meanwhile, in the same meeting.
    let goes_on =
        || state.session.is_current(call.session) && call.ends() && !crate::ring::rings_in(app, &call.meeting_id);
    // The connection may be a newer one by now, of another account even.
    let connection = || async {
        let live = state.live.lock().await.clone();
        live.filter(|live| call.owner.is(&super::call_owner(live)))
    };
    let end = |live: Arc<Live>| {
        let params = wire::end_personal_meeting(&call.meeting_id);
        let mut web = live.web.clone_light();
        async move { ended(web.rpc_with_status("end_personal_meeting", params).await) }
    };
    try_to_end(goes_on, connection, end).await;
}

/// What a try to end a call came to.
#[derive(Debug, PartialEq)]
enum Ended {
    /// Telemost has answered: the call is ended, or it will not end it.
    Done,
    /// The request or its answer was lost, or a newer connection may do better.
    Lost(String),
}

fn ended(answer: Result<(StatusCode, Value), WebError>) -> Ended {
    let refused = match answer {
        // An outage may come as a refusal of the usual form.
        Ok((status, _)) if status.is_server_error() => return Ended::Lost(status.to_string()),
        Ok((_, v)) => super::rpc_ok(&v).err(),
        // A reconnection of the account brings new cookies, and the next try goes with them.
        Err(e @ (WebError::Http(_) | WebError::Net(_) | WebError::Unavailable { .. } | WebError::Unauthorized)) => {
            return Ended::Lost(e.to_string());
        }
        Err(e) => Some(e.to_string()),
    };
    if let Some(why) = refused {
        eprintln!("call: could not end the call with the person: {why}");
    }
    Ended::Done
}

/// Tries to `end` a call until it is, for [`ENDING_FOR`] at most and only while it `goes_on` as the user's to
/// end, over the `connection` there is at each try; without one of the account there is nothing to try. A try
/// on its way is given up as well once the call does not go on.
async fn try_to_end<L, C, F>(goes_on: impl Fn() -> bool, connection: impl Fn() -> C, end: impl Fn(L) -> F)
where
    C: Future<Output = Option<L>>,
    F: Future<Output = Ended>,
{
    let one = async || {
        // The wait for the connection may have taken long enough for the call to be another one.
        match connection().await.filter(|_| goes_on()) {
            Some(live) => end(live).await,
            None => Ended::Done,
        }
    };
    let tries = async {
        loop {
            let why = match tokio::time::timeout(ENDING_TRY, one()).await {
                Ok(Ended::Done) => return,
                Ok(Ended::Lost(why)) => why,
                Err(_) => "no answer".to_owned(),
            };
            eprintln!("call: could not end the call with the person: {why}, trying again");
            tokio::time::sleep(ENDING_PAUSE).await;
        }
    };
    let given_up = async {
        while goes_on() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    tokio::select! {
        biased;
        () = given_up => {}
        () = tries => {}
        () = tokio::time::sleep(ENDING_FOR) => eprintln!("call: the call with the person may go on for them"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_meetings_in_channels() {
        assert!(!starts_meetings("1/0/21f1425e-b7c1-4793-b5dc-558fdeb0a114"));
        assert!(starts_meetings("0/0/21f1425e-b7c1-4793-b5dc-558fdeb0a114"));
        assert!(starts_meetings("a_b"));
    }

    #[test]
    fn only_meeting_links_can_be_joined_from_a_chat() {
        assert!(validate_join_url(None).is_ok());
        assert!(validate_join_url(Some("https://telemost.360.yandex.ru/j/1234")).is_ok());
        assert_eq!(
            validate_join_url(Some("https://example.org/j/1234")),
            Err(cmd::CALL_UNKNOWN.into())
        );
    }

    fn note(chat: &str, call: CallNote) -> Message {
        Message {
            chat_id: ChatId(chat.into()),
            ts: 1,
            author: UserId("bb".into()),
            text: String::new(),
            thread_parent: None,
            edited: false,
            important: false,
            reactions: vec![],
            thread: None,
            seq_no: 0,
            attachments: vec![],
            forwarded: vec![],
            call: Some(call),
            system: None,
            media: None,
            personal_mention: false,
            reads: None,
        }
    }

    fn of(me: &UserId) -> call::Owner {
        call::Owner::Account(me.clone())
    }

    fn link(id: u32) -> String {
        format!("https://telemost.360.yandex.ru/j/{id}")
    }

    fn meeting(chat: &str, id: u32, participants: u32, version: u64) -> Meeting {
        Meeting {
            chat_id: ChatId(chat.into()),
            url: link(id),
            started: 1,
            participants,
            ended: false,
            version: Some(version),
        }
    }

    /// Only a call Telemost told of in that very chat is joined from it, and only by the account it
    /// told (#88).
    #[test]
    fn a_chat_has_only_the_calls_telemost_told_of() {
        let me = UserId("aa".into());
        let mut known = KnownCalls::default();
        assert!(!known.knows(&me, "aa_bb", &link(1)));
        let started = note("0/0/c", CallNote::Started { url: link(1) });
        let ringing = note("aa_bb", CallNote::Ringing { url: link(2) });
        // The first call of a group call chat has no link in its note.
        let nameless = note("0/58/g", CallNote::Started { url: String::new() });
        known.note(&me, [&started, &ringing, &nameless], true);
        known.note_meeting(&me, &meeting("0/58/g", 3, 1, 1));
        assert!(known.knows(&me, "0/0/c", &link(1)));
        assert!(known.knows(&me, "aa_bb", &link(2)));
        assert!(known.knows(&me, "0/58/g", &link(3)));
        assert!(!known.knows(&me, "0/58/g", ""));
        assert!(!known.knows(&me, "aa_bb", &link(1)), "a call of another chat");
        assert!(!known.knows(&me, "aa_bb", &link(4)));
        let other = UserId("cc".into());
        assert!(!known.knows(&other, "aa_bb", &link(2)));
        known.adopt(&other);
        assert!(!known.knows(&me, "aa_bb", &link(2)));
    }

    /// What the account before was told, come late, neither lands among the calls of the next one
    /// nor drops them.
    #[test]
    fn a_late_answer_of_another_account_changes_nothing() {
        let (me, before) = (UserId("aa".into()), UserId("cc".into()));
        let mut known = KnownCalls::default();
        known.adopt(&me);
        known.note_meeting(&me, &meeting("aa_bb", 1, 2, 1));
        let over = Meeting {
            ended: true,
            ..meeting("aa_bb", 1, 0, 2)
        };
        known.note(&before, [&note("cc_bb", CallNote::Started { url: link(2) })], false);
        known.note_meeting(&before, &over);
        assert!(known.knows(&me, "aa_bb", &link(1)));
        assert_eq!(known.calls.len(), 1);

        // Nor does anything of a session that has ended, the same account signed in again or not.
        let state = AppState::default();
        let session = state.session.current();
        let started = note("aa_bb", CallNote::Started { url: link(1) });
        note_calls(&state, session + 1, &me, [&started], false);
        assert!(!state.known_calls.lock().unwrap().knows(&me, "aa_bb", &link(1)));
        note_calls(&state, session, &me, [&started], false);
        assert!(state.known_calls.lock().unwrap().knows(&me, "aa_bb", &link(1)));
    }

    /// A call that has ended is not joined by its old link, whatever the history brings again; one
    /// started anew in the same meeting is.
    #[test]
    fn an_old_link_does_not_stay_good() {
        let me = UserId("aa".into());
        let at = |ts, call| Message {
            ts,
            ..note("0/0/c", call)
        };
        let started = |ts| at(ts, CallNote::Started { url: link(1) });
        let ended = |ts| {
            let (url, reason, seconds) = (link(1), None, None);
            at(ts, CallNote::Ended { url, reason, seconds })
        };
        let mut known = KnownCalls::default();
        let knows = |known: &KnownCalls| known.knows(&me, "0/0/c", &link(1));
        // The history brings the latest first.
        known.note(&me, [&ended(20), &started(10)], false);
        assert!(!knows(&known));
        known.note(&me, [&started(30), &ended(20)], false);
        assert!(knows(&known));
        let over = Meeting {
            ended: true,
            ..meeting("0/0/c", 1, 0, 1)
        };
        known.note_meeting(&me, &over);
        known.note(&me, [&ended(40)], true);
        assert!(!knows(&known));
        // A late repeat of its ringing is no new call; people in the meeting again are, whose
        // creation is the old one, and the history read again does not end that.
        known.note(&me, [&at(5, CallNote::Ringing { url: link(1) })], true);
        assert!(!knows(&known));
        known.note_meeting(&me, &meeting("0/0/c", 1, 1, 2));
        known.note(&me, [&ended(40), &started(30)], false);
        assert!(knows(&known));
        // It ended while the connection was down: only the history tells.
        known.miss();
        known.note(&me, [&ended(50)], false);
        assert!(!knows(&known));
    }

    #[test]
    fn meeting_updates_from_before_a_call_cannot_change_joinability_or_mark_it_as_crowded() {
        let me = UserId("aa".into());
        let chat = "aa_bb";
        let url = link(7);
        let mut known = KnownCalls::default();
        assert!(known.note_meeting(&me, &meeting(chat, 7, 2, 10)));
        let call = known.personal(1, of(&me), chat, &url);
        known.miss();
        for version in [Some(9), Some(10), None] {
            assert!(!known.note_meeting(
                &me,
                &Meeting {
                    version,
                    ..meeting(chat, 7, 3, 10)
                },
            ));
            assert!(!known.note_meeting(
                &me,
                &Meeting {
                    version,
                    ended: true,
                    ..meeting(chat, 7, 0, 10)
                },
            ));
            assert!(known.knows(&me, chat, &url));
            assert!(call.ends());
        }

        assert!(known.note_meeting(&me, &meeting(chat, 8, 1, 1)));
        assert!(known.knows(&me, chat, &link(8)));
        assert!(known.note_meeting(&me, &meeting(chat, 7, 3, 11)));
        assert!(!call.ends());
        known.note_meeting(
            &me,
            &Meeting {
                ended: true,
                ..meeting(chat, 7, 0, 12)
            },
        );
        known.note_meeting(&me, &meeting(chat, 7, 2, 11));
        assert!(!known.knows(&me, chat, &url));
    }

    #[test]
    fn a_late_third_participant_counts_for_the_personal_call_that_was_open() {
        let me = UserId("aa".into());
        let chat = "aa_bb";
        let url = link(7);
        let mut known = KnownCalls::default();
        known.note_meeting(&me, &meeting(chat, 7, 2, 9));
        let first = known.personal(1, of(&me), chat, &url);
        known.note_meeting(&me, &meeting(chat, 7, 2, 11));
        let second = known.personal(1, of(&me), chat, &url);

        assert!(!known.note_meeting(&me, &meeting(chat, 7, 3, 10)));
        assert!(!first.ends());
        assert!(second.ends());
        assert!(known.personal(1, of(&me), chat, &url).ends());
        assert!(known.knows(&me, chat, &url));
    }

    #[test]
    fn meeting_forwarding_rejects_stale_versions_and_old_sessions_but_allows_account_handoff() {
        let (me, next) = (UserId("aa".into()), UserId("cc".into()));
        let state = AppState::default();
        let session = state.session.current();
        let update = meeting("0/58/g", 7, 2, 10);
        assert!(note_meeting(&state, session, &me, &update));
        assert!(!note_meeting(&state, session, &me, &update));
        assert!(!note_meeting(&state, session + 1, &next, &update));

        assert!(note_meeting(&state, session, &next, &update));
        let known = state.known_calls.lock().unwrap();
        assert!(known.knows(&me, &update.chat_id.0, &update.url));
        assert!(!known.knows(&next, &update.chat_id.0, &update.url));
    }

    #[test]
    fn a_personal_call_keeps_the_server_id_for_hangup() {
        let me = UserId("aa".into());
        let mut known = KnownCalls::default();
        known.note_meeting(&me, &meeting("aa_bb", 7, 3, 1));
        let id = "https://telemost.yandex.ru/j/7/";
        let call = known.personal(1, of(&me), "aa_bb", id);
        assert_eq!(call.meeting_id, id);
        assert!(!call.ends(), "the update and the hang-up ID name the same room");
    }

    /// A call with a person ends as one of the two leaves, answered or not, whatever Telemost has said
    /// of it but that a third one was there: then it never does, whoever is left (#88).
    #[test]
    fn a_call_with_a_person_ends_unless_others_have_joined() {
        let me = UserId("aa".into());
        for (people, ends) in [
            (&[][..], true),
            (&[0], true),
            (&[1], true),
            (&[1, 2], true),
            (&[1, 2, 1, 0], true),
            (&[3], false),
            (&[1, 2, 3], false),
            (&[1, 2, 3, 2, 1, 0], false),
        ] {
            let mut known = KnownCalls::default();
            let call = known.personal(1, of(&me), "aa_bb", &link(7));
            for (version, &n) in (1..).zip(people) {
                known.note_meeting(&me, &meeting("aa_bb", 7, n, version));
            }
            // The connection broke: what was said stands.
            known.miss();
            assert_eq!(call.ends(), ends, "{people:?}");
        }
        // Of another chat or another meeting.
        let mut known = KnownCalls::default();
        let call = known.personal(1, of(&me), "aa_bb", &link(7));
        known.note_meeting(&me, &meeting("aa_cc", 7, 3, 1));
        known.note_meeting(&me, &meeting("aa_bb", 8, 3, 1));
        assert!(call.ends());
    }

    /// What Telemost said of a call is of that one alone, not of the next one in the same meeting; and
    /// it counts if it came before the user answered.
    #[test]
    fn a_call_with_a_person_is_told_from_the_next_one() {
        let me = UserId("aa".into());
        let mut known = KnownCalls::default();
        known.note_meeting(&me, &meeting("aa_bb", 7, 3, 1));
        known.note_meeting(&me, &meeting("aa_bb", 7, 2, 2));
        let first = known.personal(1, of(&me), "aa_bb", &link(7));
        assert!(!first.ends(), "others were there before the user");
        let over = Meeting {
            ended: true,
            ..meeting("aa_bb", 7, 0, 3)
        };
        known.note_meeting(&me, &over);
        let second = known.personal(1, of(&me), "aa_bb", &link(7));
        assert!(second.ends() && !first.ends());
        // The same where only the note of its end came.
        known.note_meeting(&me, &meeting("aa_bb", 7, 3, 4));
        assert!(!second.ends());
        let (url, reason, seconds) = (link(7), None, None);
        let ended = note("aa_bb", CallNote::Ended { url, reason, seconds });
        known.note(&me, [&ended], true);
        assert!(known.personal(1, of(&me), "aa_bb", &link(7)).ends());
        // Calls that are gone are not kept.
        drop((first, second));
        let _last = known.personal(1, of(&me), "aa_bb", &link(7));
        assert_eq!(known.personal.len(), 1);
    }

    /// A call the user has left is ended for the person only while it is that very call: not once Telemost says
    /// it has ended, nor once the user is back in its chat or meeting. One still open is not touched by that.
    #[test]
    fn a_call_left_is_ended_only_while_it_is_the_same() {
        let me = UserId("aa".into());
        let left = |known: &mut KnownCalls| {
            let call = known.personal(1, of(&me), "aa_bb", &link(7));
            call.fate.left.store(true, Ordering::SeqCst);
            call
        };
        let over = |chat: &str, id| {
            let (url, reason, seconds) = (link(id), None, None);
            note(chat, CallNote::Ended { url, reason, seconds })
        };
        let gone = |version| Meeting {
            ended: true,
            ..meeting("aa_bb", 7, 0, version)
        };
        let mut known = KnownCalls::default();
        known.note_meeting(&me, &meeting("aa_bb", 7, 2, 5));
        let (first, open) = (
            left(&mut known),
            known.personal(1, of(&me), "aa_bb", "https://telemost.yandex.ru/j/7/"),
        );
        // Of another call, or of before this one.
        known.note(&me, [&over("aa_bb", 8), &over("aa_cc", 7)], true);
        known.note(&me, [&over("aa_bb", 7)], false);
        known.note_meeting(&me, &gone(4));
        known.take_up(Some("aa_cc"), Some(&link(8)));
        assert!(first.ends());
        known.note(&me, [&over("aa_bb", 7)], true);
        assert!(!first.ends() && open.ends());

        let second = left(&mut known);
        known.note_meeting(&me, &gone(6));
        assert!(!second.ends() && open.ends());
        for (chat, url) in [(Some("aa_bb"), None), (None, Some(link(7)))] {
            let again = left(&mut known);
            known.take_up(chat, url.as_deref());
            assert!(!again.ends() && open.ends());
        }
    }

    fn unavailable() -> WebError {
        WebError::Unavailable {
            method: "end_personal_meeting".into(),
            status: 502,
        }
    }

    /// Telemost's word, a refusal too, is the end of it; a request that did not get through, or met an outage,
    /// is not.
    #[test]
    fn only_a_lost_request_is_tried_again() {
        assert_eq!(ended(Ok((StatusCode::OK, json!({ "status": "ok" })))), Ended::Done);
        let refusal = json!({ "status": "error", "data": { "code": "meeting_not_found" } });
        for status in [StatusCode::OK, StatusCode::NOT_FOUND] {
            assert_eq!(ended(Ok((status, refusal.clone()))), Ended::Done);
        }
        assert!(matches!(ended(Ok((StatusCode::BAD_GATEWAY, refusal))), Ended::Lost(_)));
        // The cookies may be old ones: the connection there is by the next try may have new.
        for lost in [unavailable(), WebError::Unauthorized] {
            assert!(matches!(ended(Err(lost)), Ended::Lost(_)));
        }
    }

    /// Hanging up with no network, as while Mostik reconnects, is tried again until it gets through, for a few
    /// seconds; not after the user has signed out or called again, also with a request on its way (#146).
    #[tokio::test(start_paused = true)]
    async fn a_hang_up_that_did_not_get_through_is_tried_again() {
        use std::cell::Cell;
        let started = tokio::time::Instant::now();
        let tries = Cell::new(0);
        let lost_first = |lost: u32| {
            let tries = &tries;
            tries.set(0);
            move |()| async move {
                tries.set(tries.get() + 1);
                match tries.get() {
                    n if n > lost => Ended::Done,
                    // No answer at all, then a refused connection.
                    1 => std::future::pending().await,
                    _ => ended(Err(unavailable())),
                }
            }
        };
        let there = || async { Some(()) };
        try_to_end(|| true, there, lost_first(2)).await;
        assert_eq!(tries.get(), 3);
        assert!(started.elapsed() < ENDING_FOR);

        let started = tokio::time::Instant::now();
        try_to_end(|| true, there, lost_first(u32::MAX)).await;
        assert_eq!(started.elapsed(), ENDING_FOR);

        let started = tokio::time::Instant::now();
        let same = || started.elapsed() < Duration::from_secs(1);
        try_to_end(same, there, lost_first(u32::MAX)).await;
        assert_eq!(tries.get(), 1);
        assert!(started.elapsed() < Duration::from_secs(2));

        try_to_end(|| false, there, lost_first(0)).await;
        assert_eq!(tries.get(), 0);
        try_to_end(|| true, || async { None }, lost_first(0)).await;
        assert_eq!(tries.get(), 0);

        // Another call by the time the connection is there, before that is looked at again.
        let started = tokio::time::Instant::now();
        let same = || started.elapsed() < Duration::from_millis(5);
        let soon = || async {
            tokio::time::sleep(Duration::from_millis(10)).await;
            Some(())
        };
        try_to_end(same, soon, lost_first(0)).await;
        assert_eq!(tries.get(), 0);
    }

    /// The person to ring is the other side of the user's own direct chat, never one of a chat
    /// between two others (#88).
    #[test]
    fn a_call_rings_only_the_other_side_of_ones_own_chat() {
        let me = UserId("aa".into());
        let bb = Ok(Some(UserId("bb".into())));
        assert_eq!(person_to_ring("aa_bb", &me), bb);
        assert_eq!(person_to_ring("bb_aa", &me), bb);
        for other in ["aa_aa", "0/0/aa_bb", "1/0/x", "0/58/x"] {
            assert_eq!(person_to_ring(other, &me), Ok(None), "{other}");
        }
        assert!(person_to_ring("bb_cc", &me).is_err());
        assert!(person_to_ring("bb_cc_aa", &me).is_err());
    }
}
