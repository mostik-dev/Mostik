//! Calls in their own window, like Slack huddles.
//!
//! The Telemost meeting page needs WebRTC. The webviews of Tauri on Windows (WebView2) and macOS
//! (WKWebView) have it, and the call opens in a window of Mostik there (`window`).
//! The WebKitGTK builds of Linux distributions do not (`RTCPeerConnection` is missing), so on
//! Linux Mostik starts an installed Chromium-based browser in app mode: a window without tabs
//! or an address bar, with a throwaway profile, driven over a DevTools pipe (`cdp.rs`). The
//! session cookies are put into that profile, so the user does not sign in again. The profile
//! lives in memory (`$XDG_RUNTIME_DIR`) and is deleted when the call ends, at sign-out and when
//! Mostik exits. On Windows and macOS the call window is private: its cookies never reach the disk.
//! On Linux without such a browser or a private directory in memory, and on macOS before 12 or if the
//! window cannot be made, the call opens in the default browser.
//!
//! One call at a time, as in Slack. The UI learns about the current call from [`CALL_EVENT`]
//! and shows it at the bottom of the sidebar.

use std::collections::VecDeque;
use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};

pub use mostik_core::markup::is_meeting_url;
use mostik_core::markup::{MEETING_HOSTS, is_meeting_origin};
use mostik_core::{ChatId, UserId};
use mostik_yandex::session::CookieJar;
#[cfg(any(target_os = "windows", target_os = "macos", test))]
use mostik_yandex::session::StoredCookie;
use tauri::{AppHandle, Emitter, Manager, Url};
use tokio::sync::{Mutex, oneshot, watch};

use crate::backend::calls::Personal;

/// The current call changed: [`CallInfo`] or `null` when there is no call.
pub const CALL_EVENT: &str = "mostik://call";

/// A button of the meeting page asked Mostik for something: [`CallRequest`].
pub const ACTION_EVENT: &str = "mostik://call-action";

/// Refusal to open a second call while one is open.
pub const BUSY: &str = mostik_ipc::cmd::CALL_BUSY;

/// The window closed while the call was opening.
const CLOSED: &str = mostik_ipc::cmd::CALL_CLOSED;

/// The user signed out while the call was opening: the login screen is all they see.
pub(crate) const SIGNED_OUT: &str = "the session has ended";

/// Initial size of the call window: compact, like the Slack huddle window.
const WIDTH: f64 = 960.0;
const HEIGHT: f64 = 680.0;

/// What the UI shows about the current call.
pub use mostik_ipc::CallInfo;
use mostik_ipc::{CallAction, CallRequest};

struct Active {
    info: CallInfo,
    url: String,
    /// For a call with a person the user started or answered here: it ends for both when the user
    /// leaves it.
    personal: Option<Personal>,
    generation: u64,
    /// Whom it is of: only their UI is told of it.
    owner: Owner,
    handle: imp::Handle,
}

/// The call window, if one is open.
#[derive(Default)]
pub struct CallState {
    /// Held while a window is being opened, so that two clicks do not open two windows.
    opening: Mutex<()>,
    /// Tells a call that is opening to give up: the user has signed out or quit (see
    /// [`cancel_startup`]).
    cancel_opening: watch::Sender<()>,
    exiting: AtomicBool,
    active: StdMutex<Option<Active>>,
    /// The call whose window is opening. Where both are locked, `active` goes first.
    starting: StdMutex<Option<Starting<imp::Handle>>>,
    /// Calls opened so far, in the window or in the default browser: the latest call's number.
    generation: AtomicU64,
    /// Calls with a person that ended while the one asked for was opening (the latest few): one
    /// declined meanwhile closes as soon as it opens.
    ended: StdMutex<Vec<String>>,
    /// How many calls the user has left are being ended for the other side (see [`left`]).
    ending: AtomicUsize,
    /// Whom the connection is of now (see [`note_account`]).
    account: StdMutex<Option<Owner>>,
}

/// Whom a call is of: the account it opened under, or, for a user Telemost has not named (no GUID
/// known), the connection it opened over alone, as the next one may be of another such account.
#[derive(Clone)]
pub enum Owner {
    Account(UserId),
    Connection(std::sync::Weak<dyn std::any::Any + Send + Sync>),
}

impl Owner {
    /// Whether a call of this owner is of `now`'s too. A connection is held by its call, so no other
    /// one takes its place in memory and passes for it.
    pub(crate) fn is(&self, now: &Owner) -> bool {
        match (self, now) {
            (Owner::Account(a), Owner::Account(b)) => a == b,
            (Owner::Connection(a), Owner::Connection(b)) => std::sync::Weak::ptr_eq(a, b),
            _ => false,
        }
    }
}

/// A call whose window is opening. It is no open call yet, but its window may be there already, with
/// the session in it: it can close, and a sign-out takes it.
struct Starting<H> {
    generation: u64,
    /// The session it opens for.
    session: u64,
    /// Its window, once made (Windows and macOS).
    window: Option<H>,
    /// The window has closed, or the user has signed out or quit: the call is not to open.
    off: bool,
}

impl<H> Starting<H> {
    fn new(generation: u64, session: u64) -> Self {
        Self {
            generation,
            session,
            window: None,
            off: false,
        }
    }

    /// Whether call `generation` is still the one to open.
    fn goes_on(&self, generation: u64) -> bool {
        self.generation == generation && !self.off
    }

    /// Whether call `generation` may go to the meeting and be open: also its session must go on.
    fn may_open(&self, generation: u64, session_goes_on: impl FnOnce(u64) -> bool) -> bool {
        self.goes_on(generation) && session_goes_on(self.session)
    }

    /// The window of call `generation` is made. Returns whether the call goes on; if not, the
    /// window is the caller's to close.
    #[cfg(any(target_os = "windows", target_os = "macos", test))]
    fn made(&mut self, generation: u64, window: H) -> bool {
        let goes_on = self.goes_on(generation);
        if goes_on {
            self.window = Some(window);
        }
        goes_on
    }

    /// The window of call `generation` has closed.
    fn closed(&mut self, generation: u64) {
        if self.generation == generation {
            self.off = true;
            self.window = None;
        }
    }

    /// The user has signed out or quit. Returns the window to close, if it is there.
    fn call_off(&mut self) -> Option<H> {
        self.off = true;
        self.window.take()
    }
}

/// How many calls ended elsewhere [`CallState::ended`] keeps.
const ENDED_KEPT: usize = 8;

/// How long a call being ended holds back the exit of Mostik and the next call.
const ENDING_WAIT: std::time::Duration = std::time::Duration::from_secs(3);

/// Whether a frame may have the camera and the microphone on macOS, where WebKit tells its origin:
/// only the window's own page, at a Telemost origin. `port` is 0 for the usual one.
#[cfg(any(target_os = "macos", test))]
fn frame_may_record(main_frame: bool, protocol: &str, host: &str, port: isize) -> bool {
    let port = if port == 0 { String::new() } else { format!(":{port}") };
    main_frame && Url::parse(&format!("{protocol}://{host}{port}")).is_ok_and(|origin| is_meeting_origin(&origin))
}

/// A leading dot makes this a domain cookie in Chromium, WebView2 and WebKit.
fn cookie_domain(domain: &str) -> String {
    format!(".{}", domain.trim_start_matches('.'))
}

/// The domain of a cookie for the call window of Windows and macOS: to both webviews one without its
/// leading dot is that host only.
#[cfg(any(target_os = "windows", target_os = "macos", test))]
fn window_domain(c: &StoredCookie) -> String {
    if c.on_host_only() {
        c.domain.trim_start_matches('.').to_owned()
    } else {
        cookie_domain(&c.domain)
    }
}

/// Whether the call window of macOS keeps a cookie from the pages' scripts: the session itself always,
/// the others as Yandex has set them (the page reads `yandexuid`).
#[cfg(any(target_os = "macos", test))]
fn hidden_from_scripts(c: &StoredCookie) -> bool {
    c.http_only || mostik_yandex::session::is_session_cookie(&c.name)
}

/// The session cookie the meeting at `page` would go without, if any: it would open on a sign-in page.
/// `jar` must have a session for it, and WebKit must have `stored` every session cookie the page gets
/// just as the jar has it, and out of reach of the page's scripts.
#[cfg(any(target_os = "macos", test))]
fn missing_session<'a>(jar: &'a CookieJar, stored: &[StoredCookie], page: &Url) -> Option<&'a str> {
    use mostik_yandex::session::{SESSION_COOKIE, is_session_cookie};
    let sent = jar.for_request(page.host_str().unwrap_or_default(), page.path());
    if !sent.iter().any(|c| c.is_session()) {
        return Some(SESSION_COOKIE);
    }
    let same = |a: &StoredCookie, b: &StoredCookie| {
        (&a.name, &a.value, &a.path) == (&b.name, &b.value, &b.path) && window_domain(a) == window_domain(b)
    };
    sent.into_iter()
        .filter(|c| is_session_cookie(&c.name))
        .find(|c| !stored.iter().any(|s| s.secure && s.http_only && same(s, c)))
        .map(|c| c.name.as_str())
}

/// How long the opening waits for the meeting page, whatever pages come on the way.
#[cfg(any(target_os = "macos", test))]
const LOAD_WAIT: Duration = Duration::from_secs(30);

/// How long it waits, all in all, once the window has shown a sign-in page (a corporate one, say).
#[cfg(any(target_os = "macos", test))]
const SIGN_IN_WAIT: Duration = Duration::from_secs(300);

/// How far the call window of macOS has come to the meeting. The call is open, and a ringing one is
/// answered, only once the meeting page has loaded and shows something: WebKit leaves a window whose
/// page did not load empty, with nothing to load it again with.
#[cfg(any(target_os = "macos", test))]
struct Arrival {
    at: At,
    since: Instant,
    /// A sign-in page has been there: the user gets the time for it, once.
    signs_in: bool,
    /// The HTTP status of the page about to show.
    status: Option<isize>,
}

#[cfg(any(target_os = "macos", test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum At {
    /// No page yet, or one on the way to the meeting.
    OnTheWay,
    /// The meeting page: whether all of it has come, and whether it shows something.
    Meeting {
        loaded: bool,
        drawn: bool,
    },
    Arrived,
    Failed,
}

#[cfg(any(target_os = "macos", test))]
impl Arrival {
    fn new(now: Instant) -> Self {
        Self {
            at: At::OnTheWay,
            since: now,
            signs_in: false,
            status: None,
        }
    }

    /// The server has answered with the window's next page.
    fn answered(&mut self, status: Option<isize>) {
        self.status = status;
    }

    /// `url` has begun to come into the window. What the page before it had reached is void.
    fn shows(&mut self, url: &str) {
        let refused = self.status.take().is_some_and(|s| s >= 400);
        let Some(page) = Url::parse(url).ok().filter(|u| u.scheme() == "https") else {
            return;
        };
        if matches!(self.at, At::Arrived | At::Failed) {
            return;
        }
        // Some of the sign-in pages come with 401.
        let sign_in = is_sign_in(&page) || !is_yandex(&page);
        self.signs_in |= sign_in;
        self.at = if refused && !sign_in {
            At::Failed
        } else if is_meeting_url(url) {
            At::Meeting {
                loaded: false,
                drawn: false,
            }
        } else {
            At::OnTheWay
        };
    }

    /// All of the page at `url` has come.
    fn finished(&mut self, url: &str) {
        self.reaches(url, true, false);
    }

    /// The page at `url` shows something (see [`message_binding`]).
    fn draws(&mut self, url: &str) {
        self.reaches(url, false, true);
    }

    fn reaches(&mut self, url: &str, now_loaded: bool, now_drawn: bool) {
        if let At::Meeting { loaded, drawn } = self.at
            && is_meeting_url(url)
        {
            let (loaded, drawn) = (loaded || now_loaded, drawn || now_drawn);
            self.at = if loaded && drawn {
                At::Arrived
            } else {
                At::Meeting { loaded, drawn }
            };
        }
    }

    /// The page did not load, or WebKit's process for it is gone. Returns `false` once the call is
    /// open, which that does not undo.
    fn fail(&mut self) -> bool {
        let on_the_way = self.at != At::Arrived;
        if on_the_way {
            self.at = At::Failed;
        }
        on_the_way
    }

    /// Whether the meeting is there (`true`) or is not to be (`false`); `None` while it may yet come.
    ///
    /// Telemost may stay in `readyState = loading` for long, with the meeting on the screen already:
    /// at the end of the wait that one is there too, or the window would close on a user in it.
    fn outcome(&self, now: Instant) -> Option<bool> {
        let limit = if self.signs_in { SIGN_IN_WAIT } else { LOAD_WAIT };
        match self.at {
            At::Arrived => Some(true),
            At::Failed => Some(false),
            _ if now.duration_since(self.since) < limit => None,
            At::Meeting { drawn, .. } => Some(drawn),
            At::OnTheWay => Some(false),
        }
    }
}

/// Whether an error of WebKit's means that the page did not load. A page that gives way to another
/// one (a redirect by a script) is "cancelled", and a link to another app has an address WebKit does
/// not know.
#[cfg(any(target_os = "macos", test))]
fn is_load_error(domain: &str, code: isize) -> bool {
    const CANCELLED: isize = -999;
    const UNSUPPORTED_URL: isize = -1002;
    domain == "NSURLErrorDomain" && !matches!(code, CANCELLED | UNSUPPORTED_URL)
}

/// The label of window `n` that the pages of call `generation` have opened (a sign-in, the account
/// settings).
#[cfg(any(target_os = "macos", test))]
pub(crate) fn popup_label(generation: u64, n: u64) -> String {
    format!("call-{generation}-{n}")
}

/// Whether window `label` is one of those of call `generation`.
#[cfg(any(target_os = "macos", test))]
fn is_popup_of(label: &str, generation: u64) -> bool {
    label
        .strip_prefix(&format!("call-{generation}-"))
        .is_some_and(|n| n.parse::<u64>().is_ok())
}

/// How long the meeting page must be open before leaving it counts as the end of the call.
/// Redirects right after the load (language, sign-in, the server's own routing) are not "Leave".
const ARM_AFTER: Duration = Duration::from_secs(5);

/// Watches the call window's navigations for the end of the call, the same way on Linux (CDP
/// events), Windows (`on_navigation`) and macOS (`imp::Listener`).
#[derive(Default)]
struct EndWatch {
    /// When the window first reached the meeting page.
    meeting_since: Option<Instant>,
}

impl EndWatch {
    /// Whether the window going to `url` at `now` ends the call. `same_document` marks the page
    /// changing its own address (the single-page app's routing) rather than loading a new one.
    ///
    /// The page script's [`ENDED_URL`] always does. Leaving the meeting page for another Yandex
    /// page does too: after "Leave" Telemost shows its chats or home page there. The page's own
    /// routing counts at once; a page load only once the meeting page has been open for
    /// [`ARM_AFTER`], since loads right after it are redirects. Sign-in pages never end the
    /// call, nor do pages outside Yandex (a corporate sign-in): the user may sign in right there.
    fn ends(&mut self, url: &str, now: Instant, same_document: bool) -> bool {
        if is_ended_url(url) {
            return true;
        }
        if is_meeting_url(url) {
            self.meeting_since.get_or_insert(now);
            return false;
        }
        let Some(since) = self.meeting_since else { return false };
        let armed = same_document || now.duration_since(since) >= ARM_AFTER;
        armed && Url::parse(url).is_ok_and(|u| u.scheme() == "https" && is_yandex(&u) && !is_sign_in(&u))
    }
}

/// How many times within [`ASKS_WINDOW`] the page in the call window may ask Mostik for something.
const ASKS: usize = 5;
const ASKS_WINDOW: Duration = Duration::from_secs(30);

/// Holds back what the page in the call window asks of Mostik: the chat, an invite, a link to open.
/// Each brings up the main window or a browser tab, and a script there can ask without the user
/// (#107).
#[derive(Default)]
struct Asks {
    /// When the latest ones came, up to [`ASKS`] of them, oldest first.
    latest: VecDeque<Instant>,
}

impl Asks {
    /// Whether to do what the window asks at `now` while it shows `page`: only a meeting may ask,
    /// and only so often. What is refused counts too, so a page that keeps on asking gets nothing
    /// until it calms down.
    fn allows(&mut self, page: &str, now: Instant) -> bool {
        let mut often = false;
        if self.latest.len() == ASKS {
            often = self
                .latest
                .pop_front()
                .is_some_and(|first| now.duration_since(first) < ASKS_WINDOW);
        }
        self.latest.push_back(now);
        !often && is_meeting_url(page)
    }
}

/// What becomes of a new window the page in the call window of Windows or macOS asks for.
#[cfg(any(target_os = "windows", target_os = "macos", test))]
#[derive(Debug, PartialEq, Eq)]
enum NewWindow<'a> {
    /// No window: a button of the meeting page, for Mostik.
    Action(&'a str),
    /// No window: a link to another site, for the user's browser.
    Link,
    /// It opens, as the page means it to.
    Opens,
    Refused,
}

/// Decides on a new window of `url` asked for by the frame showing `source`, the window's `main` one or
/// one inside it, `by_user` or by a script. Only the meeting asks Mostik for anything; a sign-in page
/// on the way to it keeps its windows (#107).
#[cfg(any(target_os = "windows", target_os = "macos", test))]
fn new_window<'a>(url: &'a str, source: &str, main: bool, by_user: bool) -> NewWindow<'a> {
    let meeting = main && is_meeting_url(source);
    match url.strip_prefix(ACTION_URL) {
        Some(action) if by_user && meeting => NewWindow::Action(action),
        Some(_) => NewWindow::Refused,
        None if Url::parse(url).is_ok_and(|u| u.scheme() == "https" && is_yandex(&u)) => NewWindow::Opens,
        None if by_user && meeting && elsewhere(url) => NewWindow::Link,
        None if by_user
            && main
            && !meeting
            && Url::parse(source).is_ok_and(|u| u.scheme() == "https")
            && (matches!(url, "" | "about:blank") || Url::parse(url).is_ok_and(|u| u.scheme() == "https")) =>
        {
            NewWindow::Opens
        }
        None => NewWindow::Refused,
    }
}

fn is_yandex(u: &Url) -> bool {
    u.host_str().is_some_and(mostik_yandex::endpoints::is_yandex_host)
}

/// Yandex ID and other sign-in pages: `passport.yandex.ru` and its regional twins, `id.`,
/// `oauth.`, `sso.` and `auth.` hosts.
fn is_sign_in(u: &Url) -> bool {
    u.host_str().is_some_and(|h| {
        h.contains(".passport.")
            || ["passport.", "id.", "oauth.", "sso.", "auth."]
                .iter()
                .any(|p| h.starts_with(p))
    })
}

/// Opens the meeting in the call window. If that call is already open, its window comes to the
/// front; a different call is refused until the current one ends. `jar` is of session `session`.
pub async fn open(
    app: &AppHandle,
    url: &str,
    info: CallInfo,
    (jar, owner): (&CookieJar, Owner),
    session: u64,
) -> Result<(), String> {
    let state = app.state::<CallState>();
    let cancel = state.cancel_opening.subscribe();
    let _opening = state.opening.lock().await;
    if !can_open(app, &state, session, &cancel) {
        return Err(SIGNED_OUT.into());
    }
    if let Some((current, handle)) = current(app) {
        until_cancelled(&cancel, async {
            imp::focus(app, &handle).await;
            Ok(())
        })
        .await?;
        return if same_meeting(&current.url, url) {
            Ok(())
        } else {
            Err(BUSY.into())
        };
    }
    open_locked(app, url, info, (jar, owner), None, (session, &cancel)).await
}

/// Meeting link `url` clicked while Mostik has no connection to open a call with: with a call open its
/// window comes up, as [`open`] does, and the answer says whether it is that meeting. `None` with no call:
/// the link is the browser's then.
pub async fn open_already(app: &AppHandle, url: &str) -> Option<Result<(), String>> {
    let state = app.state::<CallState>();
    // One whose window is opening counts too.
    let _opening = state.opening.lock().await;
    let (current, handle) = current(app)?;
    imp::focus(app, &handle).await;
    Some(if same_meeting(&current.url, url) {
        Ok(())
    } else {
        Err(BUSY.into())
    })
}

/// What a chat call opens with: its link, the session cookies and, for a call with a person the
/// user started or answered here, what ends it when the user leaves it.
pub struct Prepared {
    pub url: String,
    pub jar: CookieJar,
    /// Whom it is of (see [`Owner`]).
    pub owner: Owner,
    pub personal: Option<Personal>,
    /// The person was just rung for it: they stop ringing if it does not open.
    pub rings: bool,
}

/// Opens the call of a chat. `prepare` asks Telemost for its link (`create_meeting`, which also
/// announces the call in the chat) and gives the session cookies; it runs only when no call is
/// open. An open call of this chat only comes to the front, and so does a second click while the
/// window is still opening: the check and the request run under the same lock as the opening.
/// Any other open call, including one from a message link or, where the user joins meeting `joined`,
/// another one of this chat, is refused before `prepare`, so no chat hears of a call that does not
/// open. `session`: see [`open_locked`].
pub async fn open_chat_call<F, Fut>(
    app: &AppHandle,
    info: CallInfo,
    joined: Option<&str>,
    session: u64,
    prepare: F,
) -> Result<(), String>
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<Prepared, String>>,
{
    let state = app.state::<CallState>();
    let cancel = state.cancel_opening.subscribe();
    let _opening = state.opening.lock().await;
    if !can_open(app, &state, session, &cancel) {
        return Err(SIGNED_OUT.into());
    }
    if let Some((current, handle)) = current(app) {
        until_cancelled(&cancel, async {
            imp::focus(app, &handle).await;
            Ok(())
        })
        .await?;
        return if is_asked_for(&current, &info, joined) {
            Ok(())
        } else {
            Err(BUSY.into())
        };
    }
    // The one just left ends first: the next one may be in the same meeting.
    until_cancelled(&cancel, async {
        all_ended(app).await;
        Ok(())
    })
    .await?;
    if !can_open(app, &state, session, &cancel) {
        return Err(SIGNED_OUT.into());
    }
    // What ended before this call was asked for is another one, if in the same meeting.
    if let Ok(mut ended) = state.ended.lock() {
        ended.clear();
    }
    let Prepared {
        url,
        jar,
        owner,
        personal,
        rings,
    } = until_cancelled(&cancel, prepare()).await?;
    let opened = open_locked(app, &url, info, (&jar, owner), personal.clone(), (session, &cancel)).await;
    // The person was rung for a call that did not open: they stop ringing. A call that was already
    // going on is left as it is, to be joined again.
    if opened.is_err() && rings {
        left(app, personal);
    }
    opened
}

/// The link of the call a person was rung for, and what ends it.
pub type Rung = (String, Option<Personal>);

/// Rings a person by `ring`. The request goes on if the call is called off meanwhile (a sign-out, a quit):
/// rung for a call that does not open, they stop ringing (#146). Both wait for that as for a call being ended.
pub async fn ring_out<F>(app: &AppHandle, ring: F) -> Result<Rung, String>
where
    F: Future<Output = Result<Rung, String>> + Send + 'static,
{
    struct Ending(AppHandle);
    impl Drop for Ending {
        fn drop(&mut self) {
            self.0.state::<CallState>().ending.fetch_sub(1, Ordering::SeqCst);
        }
    }
    app.state::<CallState>().ending.fetch_add(1, Ordering::SeqCst);
    let ending = Ending(app.clone());
    to_the_end(ring, move |(_, personal)| left(&ending.0, personal)).await
}

/// The answer of `work`, which goes on also when nobody waits for it any more: what it brings then goes to
/// `unclaimed`.
async fn to_the_end<T: Send + 'static>(
    work: impl Future<Output = Result<T, String>> + Send + 'static,
    unclaimed: impl Fn(T) + Send + Sync + 'static,
) -> Result<T, String> {
    struct Waiting<T, U: Fn(T)> {
        answer: oneshot::Receiver<Result<T, String>>,
        unclaimed: Arc<U>,
    }
    impl<T, U: Fn(T)> Drop for Waiting<T, U> {
        fn drop(&mut self) {
            self.answer.close();
            // Answered, but not taken.
            if let Ok(Ok(got)) = self.answer.try_recv() {
                (self.unclaimed)(got);
            }
        }
    }
    let (tell, answer) = oneshot::channel();
    let unclaimed = Arc::new(unclaimed);
    let mut waiting = Waiting {
        answer,
        unclaimed: unclaimed.clone(),
    };
    tauri::async_runtime::spawn(async move {
        if let Err(Ok(got)) = tell.send(work.await) {
            unclaimed(got);
        }
    });
    (&mut waiting.answer).await.unwrap_or_else(|_| Err(SIGNED_OUT.into()))
}

/// Whether the open call is the one asked for: of the same chat and, where a call going on there is
/// joined, the same meeting. A person may ring in a direct chat whose other call is open.
fn is_asked_for(open: &Current, info: &CallInfo, joined: Option<&str>) -> bool {
    open.info.chat_id.is_some()
        && open.info.chat_id == info.chat_id
        && joined.is_none_or(|url| same_meeting(&open.url, url))
}

/// Whether a call of session `session` may open: the user has neither signed out nor quit since it was
/// asked for. Once its window is opening, [`Starting`] also tells whether the window is there.
fn can_open(app: &AppHandle, state: &CallState, session: u64, cancel: &watch::Receiver<()>) -> bool {
    still_wanted(state, cancel) && crate::backend::session_goes_on(app, session)
}

/// Whether the call asked for with `cancel` is not called off. Quitting says so before it cancels.
fn still_wanted(state: &CallState, cancel: &watch::Receiver<()>) -> bool {
    !state.exiting.load(Ordering::SeqCst) && matches!(cancel.has_changed(), Ok(false))
}

async fn until_cancelled<T>(
    cancel: &watch::Receiver<()>,
    task: impl Future<Output = Result<T, String>>,
) -> Result<T, String> {
    tokio::select! {
        biased;
        // changed() marks the notification seen. Keep it unseen for the publish check.
        _ = async { let mut copy = cancel.clone(); copy.changed().await } => Err(SIGNED_OUT.into()),
        result = task => result,
    }
}

/// The opening itself; the caller holds `CallState::opening` and has seen no open call. Only a
/// Telemost meeting opens: the window gets the camera, the microphone and the session cookies,
/// and without it the system would open any address it is given (`file://`, another app). Nothing
/// opens for session `session` once it has ended: a window that was starting then closes.
async fn open_locked(
    app: &AppHandle,
    url: &str,
    info: CallInfo,
    (jar, owner): (&CookieJar, Owner),
    personal: Option<Personal>,
    (session, cancel): (u64, &watch::Receiver<()>),
) -> Result<(), String> {
    if !is_meeting_url(url) {
        return Err(format!("not a Telemost meeting link: {url}"));
    }
    let state = app.state::<CallState>();
    // Under the lock: a sign-out ends the session first and cancels after, so it finds either no
    // session here or this call there.
    let generation = state.active.lock().ok().and_then(|_active| {
        can_open(app, &state, session, cancel).then(|| {
            let generation = state.generation.fetch_add(1, Ordering::SeqCst) + 1;
            if let Ok(mut starting) = state.starting.lock() {
                *starting = Some(Starting::new(generation, session));
            }
            generation
        })
    });
    let Some(generation) = generation else {
        return Err(SIGNED_OUT.into());
    };
    let title = window_title(app, &info.label);
    let english = crate::backend::text(app, "ru", "en") == "en";
    let page = meeting_page(url, english);
    let page = mostik_yandex::endpoints::service_url(&page);
    let launched = imp::launch(app, &page, &title, jar, generation, cancel).await;
    if let Err(e) = &launched {
        eprintln!("call: {e}");
    }
    // Under the lock again, for the sign-out as above; a window that closes is forgotten either as the
    // one opening or as the open one. The UI hears of the call there too, so that its end comes after it.
    let goes_on = state.active.lock().is_ok_and(|mut active| {
        let goes_on = state.starting.lock().is_ok_and(|mut s| {
            s.take()
                .is_some_and(|s| s.may_open(generation, |session| can_open(app, &state, session, cancel)))
        });
        if goes_on && let Ok(Some(handle)) = &launched {
            let info = CallInfo {
                generation,
                ..info.clone()
            };
            *active = Some(Active {
                info: info.clone(),
                url: url.to_owned(),
                personal,
                generation,
                owner: owner.clone(),
                handle: handle.clone(),
            });
            // The account may have changed while the window opened: then the UI is of another one.
            if ours(&state, &owner) {
                let _ = app.emit(CALL_EVENT, Some(&info));
            }
        }
        goes_on
    });
    if !goes_on {
        let why = match launched {
            Ok(handle) => {
                if let Some(handle) = handle {
                    let app = app.clone();
                    let _ = tauri::async_runtime::spawn_blocking(move || imp::shutdown(&app, &handle)).await;
                }
                CLOSED.to_owned()
            }
            Err(e) => e,
        };
        return Err(if can_open(app, &state, session, cancel) {
            why
        } else {
            SIGNED_OUT.into()
        });
    }
    if launched?.is_none() {
        // Asked once more: no browser comes up after the user has quit or signed out.
        if !can_open(app, &state, session, cancel) {
            return Err(SIGNED_OUT.into());
        }
        return crate::backend::open_external(url);
    }
    // Declined while the window was opening: the push came before the call had a window.
    let gone = state.ended.lock().is_ok_and(|mut ended| take_ended(&mut ended, url));
    if gone && let Some(call) = state.active.lock().ok().and_then(|mut a| take_ended_call(&mut a, url)) {
        close_ended_call(app, &call);
    }
    Ok(())
}

/// The window of call `generation`, which is opening, is made: from now on a sign-out closes it.
/// Returns whether the call goes on.
#[cfg(any(target_os = "windows", target_os = "macos"))]
fn made(app: &AppHandle, generation: u64, handle: &imp::Handle) -> bool {
    let state = app.state::<CallState>();
    let starting = state.starting.lock();
    starting.is_ok_and(|mut s| s.as_mut().is_some_and(|s| s.made(generation, handle.clone())))
}

/// Whether call `generation` is still opening: its window is there and the user has not signed out.
#[cfg(target_os = "macos")]
fn starts(app: &AppHandle, generation: u64) -> bool {
    let state = app.state::<CallState>();
    let starting = state.starting.lock();
    starting.is_ok_and(|s| {
        s.as_ref()
            .is_some_and(|s| s.may_open(generation, |session| crate::backend::session_goes_on(app, session)))
    })
}

/// Calls opened so far (in the window or in the default browser): a status clean-up scheduled
/// before a newer call must leave that call's status alone.
pub fn opens(app: &AppHandle) -> u64 {
    app.state::<CallState>().generation.load(Ordering::SeqCst)
}

/// Brings the call window to the front.
pub async fn focus(app: &AppHandle) {
    if let Some((_, handle)) = current(app) {
        imp::focus(app, &handle).await;
    }
}

/// Ends the call when Mostik exits, also one whose window is still opening (see [`shutdown_call`]).
pub fn shutdown(app: &AppHandle) {
    let state = app.state::<CallState>();
    state.exiting.store(true, Ordering::SeqCst);
    if let Some(window) = cancel_startup(&state) {
        imp::shutdown(app, &window);
    }
    // Chromium is a separate process. On Windows and macOS the private webview dies with the app,
    // and waiting for its startup here would block the main thread it needs.
    #[cfg(target_os = "linux")]
    let _opening = tauri::async_runtime::block_on(state.opening.lock());
    shutdown_call(app);
}

/// Ends the call at sign-out, as [`shutdown`] does: first while the session goes on, so that a call with a
/// person ends for them too, and again once it has ended, for a call opened in between.
pub async fn shutdown_session(app: &AppHandle) {
    let state = app.state::<CallState>();
    if let Some(window) = cancel_startup(&state) {
        imp::shutdown(app, &window);
    }
    let _opening = state.opening.lock().await;
    let app = app.clone();
    let _ = tauri::async_runtime::spawn_blocking(move || shutdown_call(&app)).await;
}

/// Calls off the call that is opening, whatever it waits for. Returns its window to close, if it is
/// there (Windows and macOS; the browser of Linux goes with the `launch` it cancels).
fn cancel_startup(state: &CallState) -> Option<imp::Handle> {
    // Publishing the handle and cancelling its startup take the same lock.
    let _active = state.active.lock().unwrap_or_else(|e| e.into_inner());
    state.cancel_opening.send_replace(());
    state.starting.lock().ok()?.as_mut()?.call_off()
}

/// Whether a call is open or opening: a restart would end it, for the person called too.
#[cfg(target_os = "linux")]
pub fn in_call(app: &AppHandle) -> bool {
    let state = app.state::<CallState>();
    // One being opened holds this, the person maybe rung already; and held, it keeps one from
    // going from opening to open between the two looks below.
    let Ok(_opening) = state.opening.try_lock() else {
        return true;
    };
    let active = state.active.lock().map_or(true, |a| a.is_some());
    let starting = state.starting.lock().map_or(true, |s| s.is_some());
    active || starting
}

/// Ends the open call, so that the meeting sees the user leave, and removes what it left on disk, the
/// browser profile with the session cookies. Returns when that is done and a call with a person is
/// ended for them too, within a few seconds.
fn shutdown_call(app: &AppHandle) {
    let active = app.state::<CallState>().active.lock().ok().and_then(|mut a| a.take());
    if let Some(active) = active {
        // Not after the window: it may take seconds to close.
        left(app, active.personal);
        imp::shutdown(app, &active.handle);
        let _ = app.emit(CALL_EVENT, None::<CallInfo>);
    }
    imp::cleanup(app);
    // Once the session has ended, it gives up at once.
    tauri::async_runtime::block_on(all_ended(app));
}

/// Leaves the call: closes its window.
pub fn close(app: &AppHandle) {
    let active = app.state::<CallState>().active.lock().ok().and_then(|mut a| a.take());
    if let Some(active) = active {
        imp::close(app, &active.handle);
        let _ = app.emit(CALL_EVENT, None::<CallInfo>);
        crate::backend::clear_meeting_status_later(app.clone());
        left(app, active.personal);
    }
}

/// Telemost says the call with a person at `url` has ended: declined, not answered or hung up on
/// the other side. Its window closes, as there is no one left to talk to; nothing goes back.
pub fn ended_elsewhere(app: &AppHandle, url: &str) {
    let state = app.state::<CallState>();
    let call = {
        let Ok(mut active) = state.active.lock() else { return };
        let call = take_ended_call(&mut active, url);
        // Maybe the call whose window is opening now: it closes once it opens. Noted with the calls still held: a
        // window that comes up right now looks for it after that.
        if call.is_none()
            && let Ok(mut ended) = state.ended.lock()
        {
            if ended.len() >= ENDED_KEPT {
                ended.remove(0);
            }
            ended.push(url.to_owned());
        }
        call
    };
    if let Some(call) = call {
        close_ended_call(app, &call);
    }
}

/// The open call, if it is the one with a person at `url`: it is no more.
fn take_ended_call(active: &mut Option<Active>, url: &str) -> Option<Active> {
    // A call in a direct chat, however the user came to it.
    active.take_if(|a| a.info.chat_id.as_ref().is_some_and(ChatId::is_personal) && same_meeting(&a.url, url))
}

fn close_ended_call(app: &AppHandle, active: &Active) {
    eprintln!("call: the call has ended on the other side, closing the window");
    imp::close(app, &active.handle);
    let _ = app.emit(CALL_EVENT, None::<CallInfo>);
    crate::backend::clear_meeting_status_later(app.clone());
}

fn take_ended(ended: &mut Vec<String>, url: &str) -> bool {
    let before = ended.len();
    ended.retain(|entry| !same_meeting(entry, url));
    ended.len() != before
}

/// Whether two links are of the same meeting: the same link, or the same number, whichever Telemost host.
fn same_meeting(a: &str, b: &str) -> bool {
    let key = |url: &str| {
        let u = Url::parse(url).ok().filter(|_| is_meeting_url(url))?;
        let id = ["/j/", "/private-join/"]
            .iter()
            .find_map(|p| u.path().strip_prefix(p))?;
        Some(id.trim_end_matches('/').to_owned()).filter(|id| !id.is_empty())
    };
    a == b || key(a).is_some_and(|k| key(b) == Some(k))
}

/// The user has left the call: a call with a person ends for them too.
fn left(app: &AppHandle, personal: Option<Personal>) {
    let Some(personal) = personal else { return };
    app.state::<CallState>().ending.fetch_add(1, Ordering::SeqCst);
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        crate::backend::calls::end_for_both(&app, personal).await;
        app.state::<CallState>().ending.fetch_sub(1, Ordering::SeqCst);
    });
}

/// Waits until the calls the user has left are ended, for [`ENDING_WAIT`] at most.
async fn all_ended(app: &AppHandle) {
    let state = app.state::<CallState>();
    let asked = std::time::Instant::now();
    while state.ending.load(Ordering::SeqCst) > 0 && asked.elapsed() < ENDING_WAIT {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

/// The current call, if any, of whichever account.
pub fn info(app: &AppHandle) -> Option<CallInfo> {
    current(app).map(|(c, _)| c.info)
}

/// The current call, if it is of the account the connection is of: what the UI shows about it. For
/// the UI of another account there is no call, and nothing to invite to.
pub fn shown(app: &AppHandle) -> Option<CallInfo> {
    let state = app.state::<CallState>();
    current(app)
        .filter(|(c, _)| ours(&state, &c.owner))
        .map(|(c, _)| c.info)
}

/// The link of the open call, if any, and of the account the connection is of.
pub fn link(app: &AppHandle) -> Option<String> {
    let state = app.state::<CallState>();
    current(app).filter(|(c, _)| ours(&state, &c.owner)).map(|(c, _)| c.url)
}

/// The connection is of `now` (a sign-in, a reconnection, maybe as another account). A call of
/// another account, or of an earlier connection of a user Telemost has not named, is not this one's:
/// its UI hears that there is no call, and hears of it again when that account comes back.
pub fn note_account(app: &AppHandle, now: Owner) {
    let state = app.state::<CallState>();
    let Ok(mut account) = state.account.lock() else { return };
    if account.replace(now.clone()).is_some_and(|was| was.is(&now)) {
        return;
    }
    drop(account);
    if current(app).is_some() {
        let _ = app.emit(CALL_EVENT, shown(app));
    }
}

/// Whether a call of `owner` is of whom the connection is of now.
fn ours(state: &CallState, owner: &Owner) -> bool {
    state
        .account
        .lock()
        .is_ok_and(|account| account.as_ref().is_some_and(|now| owner.is(now)))
}

/// Removes leftovers of earlier runs (profiles of the call browser). Called at startup.
pub fn cleanup(app: &AppHandle) {
    imp::cleanup(app);
}

/// What is known about the open call.
struct Current {
    info: CallInfo,
    url: String,
    owner: Owner,
}

/// The open call and its window handle; `None` once its window is gone. Forgetting the call is
/// up to `ended`, which runs when the window goes on every platform, so that the status check
/// after the call is scheduled once.
fn current(app: &AppHandle) -> Option<(Current, imp::Handle)> {
    let state = app.state::<CallState>();
    let active = state.active.lock().ok()?;
    let a = active.as_ref()?;
    imp::alive(app, &a.handle).then(|| {
        let current = Current {
            info: a.info.clone(),
            url: a.url.clone(),
            owner: a.owner.clone(),
        };
        (current, a.handle.clone())
    })
}

/// The window of call `generation` has closed: forget the call, unless a newer one replaced it.
fn ended(app: &AppHandle, generation: u64) {
    let state = app.state::<CallState>();
    let Ok(mut active) = state.active.lock() else { return };
    if let Ok(mut starting) = state.starting.lock()
        && let Some(starting) = starting.as_mut()
    {
        starting.closed(generation);
    }
    if active.as_ref().is_some_and(|a| a.generation == generation) {
        let personal = active.take().and_then(|a| a.personal);
        drop(active);
        let _ = app.emit(CALL_EVENT, None::<CallInfo>);
        crate::backend::clear_meeting_status_later(app.clone());
        left(app, personal);
    }
}

/// "Chat" and "Invite to the meeting" of the meeting page, from the page script: the main window
/// comes to the front and the UI opens the chat of the call or adds people to it, as the
/// messenger around the page does in Telemost. Only for the call that is open now.
fn requested(app: &AppHandle, generation: u64, action: &str) {
    let action = match action {
        "chat" => CallAction::Chat,
        "invite" => CallAction::Invite,
        _ => return,
    };
    let request = {
        let state = app.state::<CallState>();
        let Ok(active) = state.active.lock() else { return };
        let Some(a) = active
            .as_ref()
            .filter(|a| a.generation == generation && ours(&state, &a.owner))
        else {
            return;
        };
        CallRequest {
            action,
            chat_id: a.info.chat_id.clone(),
            url: a.url.clone(),
            generation: a.generation,
        }
    };
    let app2 = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Some(w) = app2.get_webview_window("main") {
            crate::webview::raise(&w);
        }
        let _ = app2.emit(ACTION_EVENT, &request);
    });
}

/// A link to another site the meeting page opens in a new window: in the user's browser.
fn open_link(app: &AppHandle, generation: u64, url: &str) {
    let state = app.state::<CallState>();
    let active = state
        .active
        .lock()
        .is_ok_and(|a| a.as_ref().is_some_and(|a| a.generation == generation));
    if !active || !elsewhere(url) {
        return;
    }
    if let Err(e) = crate::backend::open_external(url) {
        eprintln!("call: could not open a link: {e}");
    }
}

/// The page script calls this function with "chat" or "invite" (Linux: a DevTools binding, macOS:
/// [`message_binding`]).
const BINDING: &str = "__mostikCall";

/// Whether a link the meeting page opens in a new window goes to the user's browser: a page of
/// another site, which has nothing to do in a window of the call's throwaway profile, over the
/// call (a "Share" link to Telegram, help pages). Yandex pages stay in the call window's browser,
/// which has the session (the account settings).
fn elsewhere(url: &str) -> bool {
    mostik_core::markup::safe_url(url)
        && Url::parse(url).is_ok_and(|u| matches!(u.scheme(), "http" | "https") && !is_yandex(&u))
}

/// Where the page script asks for "chat" or "invite" without [`BINDING`] (Windows): a new window
/// at `<ACTION_URL><action>`, which the call window refuses.
const ACTION_URL: &str = "https://mostik.invalid/call/";

/// Where the page script sends the window once the call is over; the window then closes.
const ENDED_URL: &str = "about:blank#mostik-call-ended";

/// Whether the window has gone to [`ENDED_URL`]. WebKit on macOS reports it as
/// `about:blank%23mostik-call-ended`: its `NSURL` of `about:blank` takes the `#` for a part of the
/// path and escapes it, and the window stayed open, blank, after every call.
fn is_ended_url(url: &str) -> bool {
    url == ENDED_URL || url.replacen("%23", "#", 1) == ENDED_URL
}

/// The meeting page for the call window. On `telemost.360.yandex.ru` the `/j/<id>` link opens the
/// whole messenger (Yandex 360 bar, chats, notifications) with the meeting in an iframe; the call
/// window shows only that iframe's page, `/private-join/<id>`, as its own. Other links stay as is.
pub fn meeting_page(url: &str, english: bool) -> String {
    let Ok(u) = Url::parse(url) else { return url.to_owned() };
    let id = u
        .path()
        .strip_prefix("/j/")
        .filter(|id| !id.is_empty() && !id.contains('/'));
    match (u.host_str(), id) {
        (Some(host @ "telemost.360.yandex.ru"), Some(id)) => format!(
            "https://{host}/private-join/{id}?theme=dark&preview_theme=dark&lang={}",
            if english { "en" } else { "ru" }
        ),
        _ => url.to_owned(),
    }
}

/// Runs in the meeting page before its own scripts.
///
/// It keeps the window title ("Call · #dev"): writes to `document.title` are ignored, and a
/// `<title>` the page changes directly is put back.
///
/// It also notices the end of the call. Opened on its own, the meeting page does not navigate
/// anywhere after "Leave": it just goes blank. The "×" of the join screen does nothing at all, so
/// a click on it ends the call right away. So once the page
/// has shown something, has no WebRTC connection left and stays blank for two seconds, it goes
/// to [`ENDED_URL`] and the window closes. While any connection is open the window stays, even
/// if the page hides all its controls.
///
/// "Chat" and "Invite to the meeting" go to Mostik (see [`requested`]), and with `hands_links` so do
/// links to other sites: on Linux, where Chromium would open them itself.
fn page_script(title: &str, hands_links: bool) -> String {
    let t = serde_json::to_string(title).unwrap_or_else(|_| "\"\"".into());
    let ended = serde_json::to_string(ENDED_URL).unwrap_or_default();
    let binding = serde_json::to_string(BINDING).unwrap_or_default();
    let yandex = serde_json::to_string(&mostik_yandex::endpoints::YANDEX_DOMAINS).unwrap_or_default();
    let action_url = serde_json::to_string(ACTION_URL).unwrap_or_default();
    let hosts = serde_json::to_string(&MEETING_HOSTS).unwrap_or_default();
    format!(
        r#"(() => {{
  if (window.top !== window) return;
  const t = {t};
  const own = Object.getOwnPropertyDescriptor(Document.prototype, "title");
  Object.defineProperty(document, "title", {{ configurable: true, get: () => own.get.call(document), set: () => {{}} }});
  const fix = () => {{ if (own.get.call(document) !== t) own.set.call(document, t); }};
  // Telemost may stay in `readyState = loading` for long, so `DOMContentLoaded` is no signal:
  // wait for `<head>` itself, then watch only it.
  const watch = () => {{
    if (!document.head) return false;
    fix();
    new MutationObserver(fix).observe(document.head, {{ subtree: true, childList: true, characterData: true }});
    return true;
  }};
  if (!watch()) {{
    const boot = new MutationObserver(() => {{ if (watch()) boot.disconnect(); }});
    boot.observe(document, {{ childList: true, subtree: true }});
  }}

  // The "×" of the join screen leads to the messenger's home screen, which the window does
  // not have: here it closes the window.
  document.addEventListener("click", e => {{
    if (e.target instanceof Element && e.target.closest('[data-testid="to-home-screen-button"]')) {{
      e.stopPropagation();
      location.replace({ended});
    }}
  }}, true);

  // The page's Redux store, from the `store` of react-redux's `Provider` in React's tree. The
  // page takes the messenger's answers only in a frame of the messenger, which the call window
  // is not, so what the messenger would answer goes straight to the store.
  let store = null;
  const pageStore = () => {{
    if (store) return store;
    for (const el of document.querySelectorAll("body, body > div")) {{
      const key = Object.keys(el).find(k => k.startsWith("__reactContainer$"));
      if (!key) continue;
      // The marker may be the root fiber of the first render: the mounted tree is its root's
      // `current`.
      const marker = el[key];
      const stack = [marker, marker && marker.alternate, marker && marker.stateNode && marker.stateNode.current];
      for (let n = 0; stack.length && n < 20000; n++) {{
        const f = stack.pop();
        if (!f) continue;
        const s = f.memoizedProps && f.memoizedProps.store;
        if (s && typeof s.dispatch === "function" && typeof s.getState === "function") return (store = s);
        if (f.sibling) stack.push(f.sibling);
        if (f.child) stack.push(f.child);
      }}
    }}
    return null;
  }};
  const dispatch = action => {{
    try {{ const s = pageStore(); if (s) s.dispatch(action); }} catch {{}}
  }};

  // "Chat", "Invite to the meeting" and "Settings" only tell the messenger around the page (a
  // JSON string posted to the parent window, here the page itself). Mostik opens the chat or
  // adds people; the settings are the page's own dialog, which it shows when not in the messenger.
  const asks = {{ CHAT_OPEN: "chat", ADD_USERS_EVENT: "invite" }};
  window.addEventListener("message", e => {{
    if (e.source !== window || typeof e.data !== "string") return;
    let m;
    try {{ m = JSON.parse(e.data); }} catch {{ return; }}
    if (m && m.event === "OPEN_SETTINGS") return dispatch({{ type: "settingsModal/setIsOpened", payload: true }});
    const ask = m && Object.hasOwn(asks, m.event) ? asks[m.event] : null;
    if (!ask) return;
    const call = window[{binding}];
    if (typeof call === "function") call(ask);
    else window.open({action_url} + ask, "_blank");
    // Until the messenger answers that the chat is open, the page keeps a spinner on "Chat" and
    // takes no other click on it.
    if (ask === "chat") dispatch({{ type: "chat/setIsChatLoading", payload: false }});
  }});

  // A link to another site the page opens in a new window goes to Mostik, which opens it in the
  // user's browser rather than in a window of this throwaway profile over the call (see
  // `elsewhere`); Yandex pages open here as the page means them to. Only on Linux: the Windows
  // and macOS windows sort out their new windows themselves. A link cancelled the old way
  // (`return false` in `onclick`) is not told from one let through: the page does not do that.
  // Only the meeting page: one on the way to it, a company's sign-in say, keeps its windows.
  const yandex = {yandex};
  const hosts = {hosts};
  const meeting = () => location.protocol === "https:" && hosts.includes(location.hostname)
    && /^\/(j|private-join)\/./.test(location.pathname);
  const webLink = url => {{
    if (!{hands_links} || !url || !meeting()) return null;
    let u;
    try {{ u = new URL(String(url), location.href); }} catch {{ return null; }}
    if (u.protocol !== "https:" && u.protocol !== "http:") return null;
    const host = u.hostname.toLowerCase();
    return yandex.some(d => host === d || host.endsWith("." + d)) ? null : u.href;
  }};
  const openOut = url => {{
    const href = webLink(url);
    if (href) window.dispatchEvent(new CustomEvent("__mostikOpenLink", {{ detail: href }}));
    return !!href;
  }};
  let pageOpened = false;
  const nativeOpen = window.open;
  // Only a new window: `_self`, `_top` or a named one keep what they are.
  window.open = function (url, target, ...rest) {{
    const fresh = target === undefined || target === "" || target === "_blank";
    if (!fresh || !openOut(url)) return nativeOpen.call(window, url, target, ...rest);
    pageOpened = true;
    return null;
  }};
  // A link with `target=_blank`: the page's handlers may stop the click before it bubbles up
  // here, so it is caught on the way down and kept from opening a window; once they have run, it
  // goes to Mostik, unless the page has cancelled it or opened it with `window.open` itself.
  window.addEventListener("click", e => {{
    const a = e.target instanceof Element ? e.target.closest("a[href]") : null;
    const href = a && a.target === "_blank" && !e.defaultPrevented ? webLink(a.href) : null;
    if (!href) return;
    const cancel = e.preventDefault.bind(e);
    let cancelled = false;
    e.preventDefault = () => {{ cancelled = true; cancel(); }};
    cancel();
    pageOpened = false;
    setTimeout(() => {{ if (!cancelled && !pageOpened) openOut(href); }});
  }}, true);

  const Native = window.RTCPeerConnection;
  if (!Native) return;
  const open = new Set();
  window.RTCPeerConnection = class RTCPeerConnection extends Native {{
    constructor(...args) {{
      super(...args);
      open.add(this);
      this.addEventListener("connectionstatechange", () => {{ if (this.connectionState === "closed") open.delete(this); }});
    }}
    close() {{
      open.delete(this);
      return super.close();
    }}
  }};
  let shown = false, blankSince = 0;
  setInterval(() => {{
    if (open.size) {{ shown = true; blankSince = 0; return; }}
    const blank = !document.body || !document.body.innerText.trim();
    if (!blank) {{ shown = true; blankSince = 0; return; }}
    if (!shown) return;
    blankSince = blankSince || Date.now();
    if (Date.now() - blankSince > 2000) location.replace({ended});
  }}, 500);
}})();"#
    )
}

/// What [`message_binding`] puts before the address the page has given itself.
#[cfg(any(target_os = "macos", all(test, target_os = "linux")))]
const WENT: &str = "went:";

/// What [`message_binding`] says once the page shows something.
#[cfg(any(target_os = "macos", all(test, target_os = "linux")))]
const DRAWN: &str = "drawn";

/// [`BINDING`] on macOS, where a page reaches the app through a message handler of WebKit (see
/// `imp::Listener`). Runs in the meeting page next to [`page_script`].
///
/// It also tells, after [`WENT`], where the page's own routing goes: WebKit reports only the pages
/// that load, and "Leave" may be no more than a new address (see [`EndWatch`]). And it says
/// [`DRAWN`] once there is something to read on the page (see [`Arrival`]).
#[cfg(any(target_os = "macos", all(test, target_os = "linux")))]
fn message_binding() -> String {
    format!(
        r#"(() => {{
  if (window.top !== window) return;
  const post = message => window.webkit.messageHandlers.{BINDING}.postMessage(message);
  window.{BINDING} = post;
  const went = () => post("{WENT}" + location.href);
  for (const name of ["pushState", "replaceState"]) {{
    const own = History.prototype[name];
    History.prototype[name] = function (...args) {{
      own.apply(this, args);
      went();
    }};
  }}
  window.addEventListener("popstate", went);
  window.addEventListener("hashchange", went);
  const look = setInterval(() => {{
    if (!document.body || !document.body.innerText.trim()) return;
    clearInterval(look);
    post("{DRAWN}");
  }}, 200);
}})();"#
    )
}

/// The `User-Agent` of Safari `version`.
#[cfg(any(target_os = "macos", test))]
fn safari_user_agent(version: &str) -> String {
    format!(
        "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) \
         Version/{version} Safari/605.1.15"
    )
}

fn window_title(app: &AppHandle, label: &str) -> String {
    format!("{} · {label}", crate::backend::text(app, "Созвон", "Call"))
}

#[cfg(target_os = "linux")]
mod imp {
    use std::io::pipe;
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
    use std::os::unix::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command, Stdio};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use mostik_yandex::session::CookieJar;
    use serde_json::{Value, json};
    use tauri::{AppHandle, Manager};

    use super::{HEIGHT, MEETING_HOSTS, WIDTH};
    use tokio::sync::mpsc::Receiver;

    use crate::cdp::{Cdp, EVENTS_SKIPPED, Event};

    const LINK_WORLD: &str = "mostik-call-links";
    const LINK_BINDING: &str = "__mostikOpenExternal";
    // The isolated world reads Chromium's transient activation, which page code cannot fake
    // by replacing APIs or calling a binding in the page world.
    const LINK_SCRIPT: &str = r#"(() => {
        if (window !== window.top) return;
        const open = window.__mostikOpenExternal;
        window.addEventListener("__mostikOpenLink", event => {
            if (navigator.userActivation.isActive && typeof event.detail === "string")
                open(event.detail);
        });
    })();"#;

    /// Lets the user pick the browser for calls, for example a Chromium build outside `PATH`.
    const BROWSER_ENV: &str = "MOSTIK_CALL_BROWSER";

    /// Chromium-based browsers, in order of preference. Firefox has no app mode and no pipe.
    const BROWSERS: [&str; 11] = [
        "chromium",
        "chromium-browser",
        "google-chrome-stable",
        "google-chrome",
        "yandex-browser-stable",
        "yandex-browser",
        "microsoft-edge-stable",
        "microsoft-edge",
        "brave-browser",
        "brave",
        "vivaldi-stable",
    ];

    const PROFILE_PREFIX: &str = "call-browser-";

    /// A snap browser can write only to its own directories: `snap.<name>` in the runtime
    /// directory, `~/snap/<name>/common` at home.
    const SNAP_RUNTIME_PREFIX: &str = "snap.";

    /// Start page of the app window: empty and dark, until the "connecting" page replaces it.
    const START_PAGE: &str = "data:text/html,%3Cmeta%20name=color-scheme%20content=dark%3E";

    #[derive(Clone)]
    pub struct Handle {
        cdp: Arc<Cdp>,
        target: String,
        browser: Arc<Browser>,
    }

    /// The browser process of a call and its profile. Whoever comes first, the browser exiting
    /// or [`shutdown`], stops the one and deletes the other.
    struct Browser {
        child: Mutex<Option<Child>>,
        profile: PathBuf,
    }

    impl Browser {
        /// The process while it runs: KWin knows the call window by it.
        fn pid(&self) -> Option<u32> {
            let slot = self.child.lock().unwrap_or_else(|e| e.into_inner());
            slot.as_ref().map(Child::id)
        }

        /// The browser has closed the pipe, or Mostik is done with it. Its helper processes
        /// (network, storage, GPU) may still write to the profile for a moment, so the whole
        /// process group goes first, then the profile.
        fn dispose(&self) {
            let mut slot = self.child.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(mut child) = slot.take() {
                // Before `wait`: until the leader is reaped its pid, and so the group id, cannot be
                // reused, so the signal cannot reach an unrelated group.
                // SAFETY: plain syscall; the group was created for this browser by `process_group(0)`.
                unsafe {
                    libc::killpg(child.id() as libc::pid_t, libc::SIGKILL);
                }
                let _ = child.wait();
            } else {
                return;
            }
            for _ in 0..5 {
                std::thread::sleep(Duration::from_millis(200));
                match std::fs::remove_dir_all(&self.profile) {
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => continue,
                    _ if self.profile.exists() => continue,
                    _ => return,
                }
            }
            eprintln!("call: could not remove {}", self.profile.display());
        }
    }

    pub async fn launch(
        app: &AppHandle,
        url: &str,
        title: &str,
        jar: &CookieJar,
        generation: u64,
        cancel: &tokio::sync::watch::Receiver<()>,
    ) -> Result<Option<Handle>, String> {
        let Some(browser) = find_browser() else {
            eprintln!("call: no Chromium-based browser found, opening the default browser");
            return Ok(None);
        };
        cleanup(app);
        let profile = match profile_dir(app, &browser, generation) {
            Ok(profile) => profile,
            Err(e) => {
                eprintln!("call: {e}, opening the default browser");
                return Ok(None);
            }
        };
        // A tiny dark page first and the "connecting" page right after it: app mode needs a
        // real URL (`about:blank` gives an ordinary browser window), and Chromium names the
        // window's class after the start URL, so a whole page there would make it a page long.
        let (cdp, child) = match spawn(&browser, &profile, START_PAGE, &[]) {
            Ok(v) => v,
            Err(e) => {
                eprintln!("call: could not start {}: {e}", browser.display());
                let _ = std::fs::remove_dir_all(&profile);
                return Ok(None);
            }
        };
        eprintln!("call: started {}", browser.display());
        let process = Arc::new(Browser {
            child: Mutex::new(Some(child)),
            profile,
        });
        let (app2, exited) = (app.clone(), process.clone());
        let (cdp, events) = Cdp::start(cdp.0, cdp.1, move || {
            super::ended(&app2, generation);
            exited.dispose();
        });
        let loading = loading_page(app, title);
        let starting = async {
            let (target, session) = prepare(&cdp, title, &loading, jar).await?;
            // Drain page events before navigation can generate them, including while its reply
            // is still on the pipe.
            let watch = close_when_left(app.clone(), generation, cdp.clone(), events, target.clone());
            tauri::async_runtime::spawn(watch);
            let shown = cdp.send("Page.navigate", json!({ "url": url }), Some(&session)).await?;
            loaded(&shown)?;
            Ok(target)
        };
        match super::until_cancelled(cancel, starting).await {
            Ok(target) => Ok(Some(Handle {
                cdp,
                target,
                browser: process,
            })),
            Err(e) => {
                let _ = tauri::async_runtime::spawn_blocking(move || process.dispose()).await;
                Err(e)
            }
        }
    }

    /// Under Wayland KWin does not let the browser bring its own window forward: the click was in
    /// Mostik. KWin is then asked to do it.
    pub async fn focus(_app: &AppHandle, h: &Handle) {
        let _ = h
            .cdp
            .send("Target.activateTarget", json!({ "targetId": h.target }), None)
            .await;
        if let Some(pid) = h.browser.pid() {
            crate::webview::raise_process(pid);
        }
    }

    pub fn close(_app: &AppHandle, h: &Handle) {
        let cdp = h.cdp.clone();
        let target = h.target.clone();
        tauri::async_runtime::spawn(async move { leave(&cdp, &target).await });
    }

    pub fn alive(_app: &AppHandle, h: &Handle) -> bool {
        !h.cdp.is_closed()
    }

    /// Leaves the meeting first (see [`leave`]), then makes sure the browser and its profile are
    /// gone. Runs outside the async workers (the exit of the app, `spawn_blocking`).
    pub fn shutdown(_app: &AppHandle, h: &Handle) {
        tauri::async_runtime::block_on(leave(&h.cdp, &h.target));
        h.browser.dispose();
    }

    /// How long the meeting page has to unload and the browser to exit after its window closes.
    const LEAVE_WAIT: Duration = Duration::from_secs(3);

    /// Closes the call window as its "×" does, and so leaves the meeting the way a closed browser
    /// tab does: the page unloads (its `pagehide` handlers run, its WebSocket closes with "going
    /// away"), and the browser exits once its only window is gone. `Browser.close` skips the
    /// page's unload handlers and killing the browser cuts its connections dead: the meeting then
    /// kept the user in it, and after a restart they were there twice. If the window does not go,
    /// the browser is told to close.
    pub(super) async fn leave(cdp: &Cdp, target: &str) {
        let gone = tokio::time::timeout(LEAVE_WAIT, async {
            let _ = cdp
                .send("Target.closeTarget", json!({ "targetId": target }), None)
                .await;
            while !cdp.is_closed() {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .is_ok();
        if !gone {
            let _ = tokio::time::timeout(Duration::from_secs(1), cdp.send("Browser.close", json!({}), None)).await;
        }
    }

    /// Removes call profiles left by Mostik processes that are gone (a crash, a killed process).
    /// Profiles of another running Mostik are its own business; this process has no call open
    /// when it calls this, so its own leftovers go too.
    pub fn cleanup(app: &AppHandle) {
        for dir in profile_parents(app) {
            let Ok(entries) = std::fs::read_dir(&dir) else { continue };
            for e in entries.flatten() {
                let name = e.file_name();
                let Some(owner) = name.to_str().and_then(profile_owner) else {
                    continue;
                };
                let alive = Path::new("/proc").join(owner.to_string()).exists();
                if owner == std::process::id() || !alive {
                    let _ = std::fs::remove_dir_all(e.path());
                }
            }
        }
    }

    /// Where call profiles live (see `profile_dir`), and where earlier versions kept them: the
    /// app cache and `~/snap/<name>/common`.
    fn profile_parents(app: &AppHandle) -> Vec<PathBuf> {
        let mut dirs: Vec<PathBuf> = app.path().app_cache_dir().into_iter().collect();
        if let Some(snaps) = std::env::var_os("HOME").map(|h| PathBuf::from(h).join("snap"))
            && let Ok(entries) = std::fs::read_dir(snaps)
        {
            dirs.extend(entries.flatten().map(|e| e.path().join("common")));
        }
        if let Some(runtime) = runtime_dir() {
            dirs.push(runtime.join(&app.config().identifier));
            if let Ok(entries) = std::fs::read_dir(&runtime) {
                dirs.extend(
                    entries
                        .flatten()
                        .filter(|e| e.file_name().to_string_lossy().starts_with(SNAP_RUNTIME_PREFIX))
                        .map(|e| e.path().join(&app.config().identifier)),
                );
            }
        }
        dirs
    }

    /// `$XDG_RUNTIME_DIR`: the user's own directory in memory (a tmpfs), gone at logout.
    fn runtime_dir() -> Option<PathBuf> {
        std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .filter(|d| d.is_absolute() && d.is_dir())
    }

    /// The Mostik process a profile directory (`call-browser-<pid>-<n>`) belongs to.
    pub(super) fn profile_owner(name: &str) -> Option<u32> {
        name.strip_prefix(PROFILE_PREFIX)?.split_once('-')?.0.parse().ok()
    }

    /// The "connecting" page, cookies, camera and microphone, and the window title.
    async fn prepare(cdp: &Cdp, title: &str, loading: &str, jar: &CookieJar) -> Result<(String, String), String> {
        let target = page_target(cdp).await?;
        cdp.track_main_frame(&target);
        let session = cdp
            .send(
                "Target.attachToTarget",
                json!({ "targetId": target, "flatten": true }),
                None,
            )
            .await?;
        let session = session
            .get("sessionId")
            .and_then(Value::as_str)
            .ok_or("Target.attachToTarget: no sessionId")?;
        // Navigation events, for `close_when_left`.
        cdp.send("Page.enable", json!({}), Some(session)).await?;
        // "Chat" and "Invite" of the meeting page (see `page_script`). The page gets the binding
        // only while the Runtime domain is on; its other events (console) are dropped unread.
        cdp.send("Runtime.enable", json!({}), Some(session)).await?;
        cdp.send("Runtime.addBinding", json!({ "name": super::BINDING }), Some(session))
            .await?;
        install_link_bridge(cdp, session).await?;
        cdp.send("Page.navigate", json!({ "url": loading }), Some(session))
            .await?;
        cdp.send("Storage.setCookies", json!({ "cookies": cookies(jar) }), None)
            .await?;
        // The user has asked for the call, so the meeting page gets the camera and the
        // microphone without another prompt, as in a native app.
        for origin in origins() {
            allow_camera(cdp, &origin).await?;
        }
        cdp.send(
            "Page.addScriptToEvaluateOnNewDocument",
            json!({ "source": super::page_script(title, true) }),
            Some(session),
        )
        .await?;
        Ok((target, session.to_owned()))
    }

    async fn install_link_bridge(cdp: &Cdp, session: &str) -> Result<(), String> {
        cdp.send(
            "Runtime.addBinding",
            json!({ "name": LINK_BINDING, "executionContextName": LINK_WORLD }),
            Some(session),
        )
        .await?;
        cdp.send(
            "Page.addScriptToEvaluateOnNewDocument",
            json!({
                "source": LINK_SCRIPT,
                "worldName": LINK_WORLD
            }),
            Some(session),
        )
        .await?;
        Ok(())
    }

    /// Whether the page of `Page.navigate` that gave `answer` is there: with no network the command
    /// itself succeeds, and the window shows the browser's error.
    pub(super) fn loaded(answer: &Value) -> Result<(), String> {
        match answer.get("errorText").and_then(Value::as_str) {
            Some(e) if !e.is_empty() => Err(format!("the meeting page did not load: {e}")),
            _ => Ok(()),
        }
    }

    /// Closes the window once the user leaves the meeting, as the Slack huddle window does
    /// (see `EndWatch`). Passes on what the page's buttons ask of Mostik (see `page_script`).
    async fn close_when_left(
        app: AppHandle,
        generation: u64,
        cdp: Arc<Cdp>,
        mut events: Receiver<Event>,
        target: String,
    ) {
        let mut watch = super::EndWatch::default();
        let mut asks = super::Asks::default();
        // What the window shows now: the events come in the order things happened in it.
        let mut page = String::new();
        let mut meeting = None;
        let mut links = None;
        while let Some(e) = events.recv().await {
            if matches!(e.method.as_str(), "Runtime.executionContextsCleared" | EVENTS_SKIPPED) {
                if e.method == EVENTS_SKIPPED {
                    page.clear();
                }
                meeting = None;
                links = None;
                continue;
            }
            if let Some(context) = main_context(&e, &target) {
                meeting = context;
                links = None;
                continue;
            }
            if let Some(context) = frame_context(&e, &target, Some(LINK_WORLD)) {
                links = context;
                continue;
            }
            if let Some(url) = bound_payload(&e, LINK_BINDING, links) {
                if meeting.is_some() && asks.allows(&page, std::time::Instant::now()) {
                    super::open_link(&app, generation, url);
                }
                continue;
            }
            if let Some(action) = binding_call(&e, meeting) {
                if asks.allows(&page, std::time::Instant::now()) {
                    super::requested(&app, generation, action);
                }
                continue;
            }
            let Some(url) = main_frame_url(&e, &target) else {
                continue;
            };
            let same_document = e.method == "Page.navigatedWithinDocument";
            if watch.ends(&url, std::time::Instant::now(), same_document) {
                eprintln!("call: left the meeting, closing the window");
                drop(events);
                let _ = cdp.send("Browser.close", json!({}), None).await;
                return;
            }
            page = url;
        }
    }

    /// The script context of the window's page, if the event is that the page got a new one: `Some`
    /// of its number on a meeting host, `None` inside on any other. Each page the window goes to
    /// gets one before its scripts run.
    pub(super) fn main_context(e: &Event, target: &str) -> Option<Option<i64>> {
        frame_context(e, target, None)
    }

    fn frame_context(e: &Event, target: &str, world: Option<&str>) -> Option<Option<i64>> {
        if e.method != "Runtime.executionContextCreated" {
            return None;
        }
        let context = e.params.get("context")?;
        let aux = context.get("auxData")?;
        let default = aux.get("isDefault")?.as_bool()?;
        let expected = match world {
            None => default,
            Some(name) => !default && context.get("name")?.as_str() == Some(name),
        };
        (expected && aux.get("frameId")?.as_str()? == target).then(|| {
            // An isolated world's origin label can be empty. Its frame must also pass the
            // meeting navigation check before any request is acted on.
            if world.is_none() {
                let origin = tauri::Url::parse(context.get("origin")?.as_str()?).ok()?;
                if !super::is_meeting_origin(&origin) {
                    return None;
                }
            }
            context.get("id")?.as_i64()
        })
    }

    /// What the page script asked for through [`super::BINDING`], if the event is that. Every frame
    /// and every page of the window has the binding: only the context `meeting` of the meeting page
    /// itself is heard (#107).
    pub(super) fn binding_call(e: &Event, meeting: Option<i64>) -> Option<&str> {
        bound_payload(e, super::BINDING, meeting)
    }

    fn bound_payload<'a>(e: &'a Event, binding: &str, context: Option<i64>) -> Option<&'a str> {
        let ours = e.method == "Runtime.bindingCalled"
            && e.params.get("name").and_then(Value::as_str) == Some(binding)
            && context.is_some()
            && e.params.get("executionContextId").and_then(Value::as_i64) == context;
        ours.then(|| e.params.get("payload")?.as_str()).flatten()
    }

    /// The new URL of the window's page, if the event is its navigation. The main frame has
    /// the target's id; `navigatedWithinDocument` covers the single-page app's own routing.
    /// `frameNavigated` keeps the fragment apart (`urlFragment`): it goes back on, since
    /// `ENDED_URL` is told apart by it.
    pub(super) fn main_frame_url(e: &Event, target: &str) -> Option<String> {
        let (frame, url, fragment) = match e.method.as_str() {
            "Page.frameNavigated" => {
                let f = e.params.get("frame")?;
                (
                    f.get("id")?,
                    f.get("url")?,
                    f.get("urlFragment").and_then(Value::as_str),
                )
            }
            "Page.navigatedWithinDocument" => (e.params.get("frameId")?, e.params.get("url")?, None),
            _ => return None,
        };
        (frame.as_str()? == target).then_some(())?;
        Some(format!("{}{}", url.as_str()?, fragment.unwrap_or_default()))
    }

    /// The app window's page. Right after the start the browser may not have created it yet.
    async fn page_target(cdp: &Cdp) -> Result<String, String> {
        for _ in 0..50 {
            let v = cdp.send("Target.getTargets", json!({}), None).await?;
            let page = v
                .get("targetInfos")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .find(|t| matches!(t.get("type").and_then(Value::as_str), Some("page" | "app")))
                .and_then(|t| t.get("targetId")?.as_str());
            if let Some(id) = page {
                return Ok(id.to_owned());
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        Err("the call window did not open".into())
    }

    /// Starts the browser with the DevTools pipe on fds 3 (commands) and 4 (replies).
    pub(super) fn spawn(
        browser: &Path,
        profile: &Path,
        start_url: &str,
        extra: &[&str],
    ) -> std::io::Result<((std::io::PipeReader, std::io::PipeWriter), std::process::Child)> {
        let (child_in, to_child) = pipe()?;
        let (from_child, child_out) = pipe()?;
        let (fd_in, fd_out) = (child_in.as_raw_fd(), child_out.as_raw_fd());
        let mut cmd = Command::new(browser);
        cmd.arg(format!("--app={start_url}"))
            .arg(format!("--user-data-dir={}", profile.display()))
            .arg(format!("--window-size={WIDTH},{HEIGHT}"))
            .args([
                "--remote-debugging-pipe",
                "--no-first-run",
                "--no-default-browser-check",
                "--disable-sync",
                // The profile lives in memory and goes with the call: no reason to ask KWallet or
                // GNOME Keyring for a key, which may prompt the user.
                "--password-store=basic",
                // No "Translate this page?" over the call.
                "--disable-features=Translate",
            ])
            .args(extra)
            // Its own process group, so that `dispose` can stop the helpers of a crashed browser.
            .process_group(0)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        // From inside an AppImage the image's libraries would break the system browser.
        crate::appimage::outside(&mut cmd);
        // SAFETY: only async-signal-safe calls (fcntl, dup2) between fork and exec.
        unsafe {
            cmd.pre_exec(move || {
                // Move both ends above 4 first, so that one dup2 cannot overwrite the other.
                let a = libc::fcntl(fd_in, libc::F_DUPFD_CLOEXEC, 10);
                let b = libc::fcntl(fd_out, libc::F_DUPFD_CLOEXEC, 10);
                if a < 0 || b < 0 || libc::dup2(a, 3) < 0 || libc::dup2(b, 4) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = cmd.spawn()?;
        // The child's ends stay open only in the child: then its exit closes the pipe.
        drop(child_in);
        drop(child_out);
        Ok(((from_child, to_child), child))
    }

    /// The browser from `MOSTIK_CALL_BROWSER`, or the first known one in `PATH`.
    pub(super) fn find_browser() -> Option<PathBuf> {
        if let Some(p) = std::env::var_os(BROWSER_ENV).filter(|p| !p.is_empty()) {
            return Some(PathBuf::from(p));
        }
        let path = std::env::var_os("PATH")?;
        BROWSERS.iter().find_map(|name| {
            std::env::split_paths(&path)
                .map(|dir| dir.join(name))
                .find(|p| is_executable(p))
        })
    }

    fn is_executable(p: &Path) -> bool {
        std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }

    /// A fresh private profile on tmpfs, including for a Snap browser. No session cookies
    /// go to the browser if the runtime directory is unavailable or backed by a disk.
    fn profile_dir(app: &AppHandle, browser: &Path, generation: u64) -> Result<PathBuf, String> {
        let runtime = runtime_dir().ok_or("no runtime directory for the call profile")?;
        if !private_tmpfs(&runtime) {
            return Err("the runtime directory is not a private tmpfs".into());
        }
        let parent = match snap_name(browser) {
            Some(snap) => runtime.join(format!("{SNAP_RUNTIME_PREFIX}{snap}")),
            None => runtime,
        };
        let name = format!("{PROFILE_PREFIX}{}-{generation}", std::process::id());
        let dir = parent.join(&app.config().identifier).join(name);
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir)
            .map_err(|e| format!("could not create {}: {e}", dir.display()))?;
        if !private_tmpfs(&dir) {
            let _ = std::fs::remove_dir(&dir);
            return Err("the call profile is not on a private tmpfs".into());
        }
        Ok(dir)
    }

    pub(super) fn private_tmpfs(path: &Path) -> bool {
        let Ok(dir) = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(path)
        else {
            return false;
        };
        // SAFETY: fd belongs to dir; fstatfs writes the result on success.
        unsafe {
            let mut fs = std::mem::MaybeUninit::<libc::statfs>::uninit();
            dir.metadata()
                .is_ok_and(|m| m.uid() == libc::geteuid() && m.mode() & 0o077 == 0)
                && libc::fstatfs(dir.as_raw_fd(), fs.as_mut_ptr()) == 0
                && fs.assume_init().f_type == libc::TMPFS_MAGIC
        }
    }

    /// Snap name of a browser started through `/snap/bin` (Ubuntu's Chromium).
    fn snap_name(browser: &Path) -> Option<String> {
        let name = browser.file_name()?.to_str()?;
        if browser.starts_with("/snap/bin") {
            return Some(name.split('.').next()?.to_owned());
        }
        // Ubuntu's `chromium-browser` package is a wrapper around the snap.
        (name == "chromium-browser" && Path::new("/snap/bin/chromium").exists()).then(|| "chromium".to_owned())
    }

    /// Chromium writes even session cookies to its profile, so the profile must not outlive
    /// the call (see `profile_dir`). A host-only cookie takes a URL instead of a Domain.
    fn cookies(jar: &CookieJar) -> Vec<Value> {
        jar.cookies
            .iter()
            .filter(|c| !c.expired())
            .map(|c| {
                let mut v = json!({
                    "name": c.name,
                    "value": c.value,
                    "path": c.path,
                    "httpOnly": c.http_only,
                    // The call profile only needs HTTPS, including for SameSite=None cookies.
                    "secure": true,
                });
                if let Some(site) = &c.same_site {
                    v["sameSite"] = json!(site);
                }
                if let Some(at) = c.expires {
                    v["expires"] = json!(at);
                }
                if c.on_host_only() {
                    v["url"] = json!(format!("https://{}/", c.domain.trim_start_matches('.')));
                } else {
                    v["domain"] = json!(super::cookie_domain(&c.domain));
                }
                v
            })
            .collect()
    }

    /// Origins that get the camera and microphone: the Telemost hosts only.
    pub(super) fn origins() -> Vec<String> {
        MEETING_HOSTS.iter().map(|h| format!("https://{h}")).collect()
    }

    /// Gives `origin` the camera and the microphone and leaves its other permissions as the
    /// browser has them. `Browser.grantPermissions` would deny all the rest: the meeting then
    /// could not keep the screen on (wake lock) or copy its link. A browser without
    /// `Browser.setPermission` gets `grantPermissions` after all.
    pub(super) async fn allow_camera(cdp: &Cdp, origin: &str) -> Result<(), String> {
        let mut set = Ok(());
        for name in ["camera", "microphone"] {
            set = cdp
                .send(
                    "Browser.setPermission",
                    json!({ "origin": origin, "permission": { "name": name }, "setting": "granted" }),
                    None,
                )
                .await
                .map(|_| ());
            if set.is_err() {
                break;
            }
        }
        if set.is_ok() {
            return Ok(());
        }
        cdp.send(
            "Browser.grantPermissions",
            json!({ "origin": origin, "permissions": ["audioCapture", "videoCapture"] }),
            None,
        )
        .await
        .map(|_| ())
    }

    /// Dark "connecting" page shown until the meeting loads, in the colours of the Slack huddle window.
    fn loading_page(app: &AppHandle, title: &str) -> String {
        let connecting = crate::backend::text(app, "Подключаемся к созвону…", "Joining the call…");
        let html = format!(
            r##"<!doctype html><meta charset="utf-8"><title>{title}</title>
<style>
html,body{{margin:0;height:100%;background:#1a1d21;color:#d1d2d3;font:15px/1.4 Lato,"Noto Sans","Segoe UI",system-ui,sans-serif}}
body{{display:flex;flex-direction:column;align-items:center;justify-content:center;gap:14px}}
.dot{{width:56px;height:56px;border-radius:50%;background:#2bac76;display:flex;align-items:center;justify-content:center;animation:p 1.6s ease-out infinite}}
@keyframes p{{0%{{box-shadow:0 0 0 0 rgba(43,172,118,.55)}}100%{{box-shadow:0 0 0 22px rgba(43,172,118,0)}}}}
b{{color:#f8f8f8;font-size:17px}}
</style>
<div class="dot"><svg width="26" height="26" viewBox="0 0 24 24" fill="none" stroke="#fff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M3 14h3a2 2 0 0 1 2 2v3a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-7a9 9 0 0 1 18 0v7a2 2 0 0 1-2 2h-1a2 2 0 0 1-2-2v-3a2 2 0 0 1 2-2h3"/></svg></div>
<b>{connecting}</b>"##,
            title = html_escape(title),
        );
        format!(
            "data:text/html;charset=utf-8,{}",
            mostik_yandex::web::encode_uri_component(&html)
        )
    }

    fn html_escape(s: &str) -> String {
        s.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;")
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn only_telemost_gets_the_camera() {
            assert_eq!(
                origins(),
                vec!["https://telemost.360.yandex.ru", "https://telemost.yandex.ru"]
            );
        }

        #[test]
        fn host_prefixed_cookies_stay_on_their_host() {
            use mostik_yandex::session::StoredCookie;
            let jar = CookieJar {
                cookies: vec![StoredCookie {
                    name: "__Host-x".into(),
                    value: "1".into(),
                    domain: "telemost.360.yandex.ru".into(),
                    host_only: false,
                    ..Default::default()
                }],
            };
            let c = cookies(&jar);
            assert_eq!(c[0]["url"], "https://telemost.360.yandex.ru/");
            assert!(c[0].get("domain").is_none());
        }

        #[test]
        fn call_profile_accepts_only_a_private_tmpfs_directory() {
            assert!(!private_tmpfs(Path::new("/")));
            assert!(!private_tmpfs(Path::new("/dev/shm")));
            if let Ok(profile) = tempfile::tempdir_in("/dev/shm") {
                std::fs::set_permissions(profile.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
                assert!(private_tmpfs(profile.path()));
                let link_dir = tempfile::tempdir().unwrap();
                let link = link_dir.path().join("link");
                std::os::unix::fs::symlink(profile.path(), &link).unwrap();
                assert!(!private_tmpfs(&link));
            }
        }

        #[test]
        fn call_cookies_keep_their_restrictions() {
            let mut jar = CookieJar::default();
            let host = "telemost.360.yandex.ru";
            jar.set_cookie(
                host,
                "/",
                "s=v; Path=/j; HttpOnly; Secure; SameSite=Strict; Max-Age=3600",
            );
            jar.set_cookie(host, "/", "old=v");
            jar.cookies[1].expires = Some(0);
            let got = cookies(&jar);
            assert_eq!(got.len(), 1);
            assert_eq!(
                got[0],
                json!({
                    "name":"s", "value":"v", "path":"/j", "httpOnly":true, "secure":true,
                    "sameSite":"Strict", "url":"https://telemost.360.yandex.ru/", "expires":jar.cookies[0].expires
                })
            );
        }

        #[test]
        fn cookies_cover_subdomains() {
            use mostik_yandex::session::StoredCookie;
            let cookie = |domain: &str| StoredCookie {
                name: "Session_id".into(),
                value: "s".into(),
                domain: domain.into(),
                host_only: false,
                same_site: Some("None".into()),
                ..Default::default()
            };
            let jar = CookieJar {
                cookies: vec![cookie("yandex.ru"), cookie(".yandex.ru")],
            };
            let c = cookies(&jar);
            assert_eq!(c[0]["domain"], ".yandex.ru");
            assert_eq!(c[1]["domain"], ".yandex.ru");
            assert_eq!(c[0]["sameSite"], "None");
        }

        #[test]
        fn profile_owner_is_the_pid_in_the_name() {
            assert_eq!(profile_owner("call-browser-4242-3"), Some(4242));
            assert_eq!(profile_owner("call-browser-3"), None);
            assert_eq!(profile_owner("other-4242-3"), None);
        }

        #[test]
        fn navigation_of_the_main_frame_only() {
            let ev = |method: &str, params: Value| Event {
                method: method.into(),
                params,
            };
            let nav = ev(
                "Page.frameNavigated",
                json!({ "frame": { "id": "T", "url": "https://telemost.yandex.ru/" } }),
            );
            assert_eq!(
                main_frame_url(&nav, "T").as_deref(),
                Some("https://telemost.yandex.ru/")
            );
            let iframe = ev(
                "Page.frameNavigated",
                json!({ "frame": { "id": "F", "parentId": "T", "url": "x" } }),
            );
            assert_eq!(main_frame_url(&iframe, "T"), None);
            let ended = ev(
                "Page.frameNavigated",
                json!({ "frame": { "id": "T", "url": "about:blank", "urlFragment": "#mostik-call-ended" } }),
            );
            assert_eq!(main_frame_url(&ended, "T").as_deref(), Some(super::super::ENDED_URL));
            let spa = ev(
                "Page.navigatedWithinDocument",
                json!({ "frameId": "T", "url": "https://telemost.yandex.ru/j/1" }),
            );
            assert_eq!(
                main_frame_url(&spa, "T").as_deref(),
                Some("https://telemost.yandex.ru/j/1")
            );
            assert_eq!(main_frame_url(&ev("Page.loadEventFired", json!({})), "T"), None);
        }

        #[test]
        fn binding_calls_of_the_page_script_only() {
            let ev = |name: &str| Event {
                method: "Runtime.bindingCalled".into(),
                params: json!({ "name": name, "payload": "chat", "executionContextId": 1 }),
            };
            assert_eq!(binding_call(&ev(super::super::BINDING), Some(1)), Some("chat"));
            assert_eq!(binding_call(&ev("other"), Some(1)), None);
            // From another frame, and before there is a meeting or on a page that is none.
            assert_eq!(binding_call(&ev(super::super::BINDING), Some(2)), None);
            assert_eq!(binding_call(&ev(super::super::BINDING), None), None);
            let console = Event {
                method: "Runtime.consoleAPICalled".into(),
                params: json!({ "name": super::super::BINDING, "payload": "chat" }),
            };
            assert_eq!(binding_call(&console, Some(1)), None);
        }

        /// The command that opens the page succeeds without it too.
        #[test]
        fn a_page_that_did_not_load_is_an_error() {
            assert!(loaded(&json!({ "frameId": "T", "loaderId": "L" })).is_ok());
            assert!(loaded(&json!({ "frameId": "T", "errorText": "" })).is_ok());
            assert!(loaded(&json!({ "frameId": "T", "errorText": "net::ERR_NAME_NOT_RESOLVED" })).is_err());
        }

        /// Only the page of the window itself is heard, and only on a meeting host over TLS (#107).
        #[test]
        fn the_context_of_the_meeting_page_only() {
            let made = |frame: &str, default: bool, origin: &str| Event {
                method: "Runtime.executionContextCreated".into(),
                params: json!({ "context": { "id": 7, "origin": origin,
                    "auxData": { "frameId": frame, "isDefault": default } } }),
            };
            let meeting = "https://telemost.360.yandex.ru";
            assert_eq!(main_context(&made("T", true, meeting), "T"), Some(Some(7)));
            // A page elsewhere, the company's sign-in say, takes the meeting's place.
            for origin in [
                "https://sso.example",
                "http://telemost.yandex.ru",
                "https://yandex.ru",
                "://",
            ] {
                assert_eq!(main_context(&made("T", true, origin), "T"), Some(None), "{origin}");
            }
            assert_eq!(
                main_context(&made("F", true, meeting), "T"),
                None,
                "a frame in the page"
            );
            assert_eq!(
                main_context(&made("T", false, meeting), "T"),
                None,
                "an extension's world"
            );
        }

        /// Drives a real browser in headless mode: the pipe, cookies and permissions work, and
        /// WebRTC is there. Needs Chromium or Chrome: `cargo test -- --ignored`.
        #[tokio::test]
        #[ignore]
        async fn real_browser_round_trip() {
            let Some(browser) = find_browser() else {
                eprintln!("no Chromium-based browser, skipped");
                return;
            };
            let profile = tempdir().join("round-trip");
            std::fs::create_dir_all(&profile).unwrap();
            let (pipe, mut child) = spawn(
                &browser,
                &profile,
                "about:blank",
                &[
                    "--headless=new",
                    "--host-resolver-rules=MAP * ~NOTFOUND",
                    "--use-fake-ui-for-media-stream",
                    "--use-fake-device-for-media-stream",
                ],
            )
            .unwrap();
            let (tx, rx) = std::sync::mpsc::channel();
            let (cdp, mut events) = Cdp::start(pipe.0, pipe.1, move || {
                let _ = tx.send(());
            });
            let target = page_target(&cdp).await.unwrap();
            cdp.track_main_frame(&target);
            let jar = CookieJar {
                cookies: vec![mostik_yandex::session::StoredCookie {
                    name: "mostik_test".into(),
                    value: "1".into(),
                    domain: "yandex.ru".into(),
                    host_only: false,
                    ..Default::default()
                }],
            };
            cdp.send("Storage.setCookies", json!({ "cookies": cookies(&jar) }), None)
                .await
                .unwrap();
            let s = cdp
                .send(
                    "Target.attachToTarget",
                    json!({ "targetId": target, "flatten": true }),
                    None,
                )
                .await
                .unwrap();
            let s = s["sessionId"].as_str().unwrap().to_owned();
            // The cookie of `yandex.ru` goes to the meeting host as well.
            let sent = cdp
                .send(
                    "Network.getCookies",
                    json!({ "urls": ["https://telemost.360.yandex.ru/j/1"] }),
                    Some(&s),
                )
                .await
                .unwrap();
            assert!(
                sent["cookies"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|c| c["name"] == "mostik_test")
            );
            let eval = |expr: &'static str| {
                let cdp = &cdp;
                let s = s.clone();
                async move {
                    cdp.send(
                        "Runtime.evaluate",
                        json!({ "expression": expr, "awaitPromise": true, "returnByValue": true }),
                        Some(&s),
                    )
                    .await
                    .unwrap()["result"]["value"]
                        .clone()
                }
            };
            assert_eq!(eval("typeof RTCPeerConnection").await, "function");
            // The title survives a page that sets its own, both ways.
            cdp.send("Page.enable", json!({}), Some(&s)).await.unwrap();
            cdp.send("Runtime.enable", json!({}), Some(&s)).await.unwrap();
            cdp.send("Runtime.addBinding", json!({ "name": super::super::BINDING }), Some(&s))
                .await
                .unwrap();
            cdp.send(
                "Page.addScriptToEvaluateOnNewDocument",
                json!({ "source": super::super::page_script("Call · #dev", true) }),
                Some(&s),
            )
            .await
            .unwrap();
            let page = "data:text/html,<title>Telemost</title><script>document.title='In a call';\
                setTimeout(()=>{document.querySelector('title').textContent='Left'},50)</script>";
            cdp.send("Page.navigate", json!({ "url": page }), Some(&s))
                .await
                .unwrap();
            tokio::time::sleep(Duration::from_millis(400)).await;
            assert_eq!(eval("document.title").await, "Call · #dev");
            // Its navigation came as an event of the main frame.
            let mut seen = false;
            while let Ok(e) = events.try_recv() {
                seen |= main_frame_url(&e, &target).is_some_and(|u| u.starts_with("data:text/html,<title>"));
            }
            assert!(seen, "no Page.frameNavigated for the main frame");
            assert_eq!(eval("console.log('x'.repeat(3_000_000)); 42").await, 42);
            while let Ok(event) = events.try_recv() {
                assert_ne!(event.method, EVENTS_SKIPPED);
            }

            // "Chat" and "Invite" of the meeting page, posted to the messenger around it, reach
            // Mostik; other messages do not. What the messenger would answer goes to the page's
            // store, found in React's tree: "Chat" stops its spinner, "Settings" opens the dialog.
            let page = "data:text/html,<p>In a call</p><div id=root></div><script>window.acts = [];\
                const store = {dispatch: a => acts.push(a.type + '=' + a.payload), getState: () => ({})};\
                root['__reactContainer$x'] = {child: null, stateNode: {current: {child: {sibling: {memoizedProps: {store}}}}}};\
                for (const event of ['CHAT_OPEN', 'SET_THEME', 'ADD_USERS_EVENT', 'toString', 'OPEN_SETTINGS'])\
                postMessage(JSON.stringify({event}), '*')</script>";
            cdp.send("Page.navigate", json!({ "url": page }), Some(&s))
                .await
                .unwrap();
            let mut asked = vec![];
            let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
            while tokio::time::Instant::now() < deadline {
                if let Ok(Some(e)) = tokio::time::timeout(Duration::from_millis(200), events.recv()).await
                    && let Some(action) = binding_call(&e, e.params["executionContextId"].as_i64())
                {
                    asked.push(action.to_owned());
                }
            }
            assert_eq!(asked, ["chat", "invite"]);
            assert_eq!(
                eval("acts.join()").await,
                "chat/setIsChatLoading=false,settingsModal/setIsOpened=true"
            );
            // External links use a binding in the isolated world. A real Chromium activation
            // lets a click (including a link handled via window.open) through.
            install_link_bridge(&cdp, &s).await.unwrap();
            let page = "<a id=a target=_blank href='https://t.me/share'>t</a>\
                <a id=b target=_blank href='https://example.org/b'>b</a><script>\
                b.addEventListener('click', e => e.preventDefault());\
                setTimeout(() => a.click(), 100);\
                setTimeout(() => window.open('https://example.org/script'), 200)</script>";
            let opened = |events: Vec<Event>| -> Vec<String> {
                events
                    .iter()
                    .filter_map(|e| {
                        let id = e.params["executionContextId"].as_i64();
                        bound_payload(e, LINK_BINDING, id).map(str::to_owned)
                    })
                    .collect()
            };
            let meeting = "https://telemost.360.yandex.ru/j/1";
            let unsolicited = opened(show(&cdp, &mut events, &s, meeting, page).await);
            assert!(unsolicited.is_empty(), "{unsolicited:?}");
            assert_eq!(eval("typeof window.__mostikOpenExternal").await, "undefined");
            cdp.send(
                "Runtime.evaluate",
                json!({
                    "userGesture": true,
                    "expression": "a.click(); setTimeout(() => { b.click(); window.open('https://example.org/w'); window.open('https://example.org/n', 'named'); window.open('https://id.yandex.ru/personal'); }, 50)"
                }),
                Some(&s),
            ).await.unwrap();
            tokio::time::sleep(Duration::from_millis(200)).await;
            let there = opened(std::iter::from_fn(|| events.try_recv().ok()).collect());
            assert_eq!(there, ["https://t.me/share", "https://example.org/w"]);
            let page = "<a id=a target=_blank href='https://example.org/help'>?</a><script>\
                addEventListener('click', e => { window.kept = !e.defaultPrevented; });\
                setTimeout(() => a.click(), 100)</script>";
            let other = opened(show(&cdp, &mut events, &s, "https://sso.example/", page).await);
            assert!(other.is_empty(), "{other:?}");
            assert_eq!(eval("window.kept").await, true);
            // A page that showed something and went blank, with no WebRTC connection: the call is over.
            let page =
                "data:text/html,<p>In a call</p><script>setTimeout(()=>{document.body.textContent=''},1200)</script>";
            cdp.send("Page.navigate", json!({ "url": page }), Some(&s))
                .await
                .unwrap();
            let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
            let mut ended = false;
            while !ended && tokio::time::Instant::now() < deadline {
                if let Ok(Some(e)) = tokio::time::timeout(Duration::from_millis(200), events.recv()).await {
                    ended = main_frame_url(&e, &target).as_deref() == Some(super::super::ENDED_URL);
                }
            }
            assert!(ended, "the blank page did not report the end of the call");
            cdp.send("Browser.close", json!({}), None).await.ok();
            rx.recv_timeout(Duration::from_secs(10)).expect("browser did not exit");
            let _ = child.wait();
            let _ = std::fs::remove_dir_all(&profile);
        }

        /// On macOS the page script reaches Mostik through a message handler of WebKit, stood in for
        /// here: the buttons go there as they do to the DevTools binding, and so does the page's own
        /// routing, which there comes from DevTools. That the page shows something is said once. The
        /// links to other sites stay the page's: WebKit asks about their windows itself.
        /// Needs Chromium or Chrome: `cargo test -- --ignored`.
        #[tokio::test]
        #[ignore]
        async fn the_page_script_reaches_the_handler_of_webkit() {
            let Some(browser) = find_browser() else {
                eprintln!("no Chromium-based browser, skipped");
                return;
            };
            let profile = tempdir().join("webkit");
            std::fs::create_dir_all(&profile).unwrap();
            let (pipe, mut child) = spawn(&browser, &profile, "about:blank", &["--headless=new"]).unwrap();
            let (cdp, mut events) = Cdp::start(pipe.0, pipe.1, || {});
            let target = page_target(&cdp).await.unwrap();
            let attach = json!({ "targetId": target, "flatten": true });
            let s = cdp.send("Target.attachToTarget", attach, None).await.unwrap();
            let s = s["sessionId"].as_str().unwrap().to_owned();
            let webkit = format!(
                "window.heard = []; window.webkit = {{ messageHandlers: {{ {}: {{ postMessage: m => heard.push(m) }} }} }};",
                super::super::BINDING
            );
            cdp.send("Page.enable", json!({}), Some(&s)).await.unwrap();
            for source in [
                webkit,
                super::super::page_script("Call · #dev", false),
                super::super::message_binding(),
            ] {
                let script = json!({ "source": source });
                cdp.send("Page.addScriptToEvaluateOnNewDocument", script, Some(&s))
                    .await
                    .unwrap();
            }
            let page = "<a id=a target=_blank href='https://t.me/share'>t</a><script>\
                addEventListener('__mostikOpenLink', () => heard.push('link'));\
                addEventListener('click', e => heard.push(e.defaultPrevented ? 'taken' : 'left'));\
                for (const event of ['CHAT_OPEN', 'ADD_USERS_EVENT']) postMessage(JSON.stringify({event}), '*');\
                setTimeout(() => { a.click(); setTimeout(() => history.pushState(null, '', '/chats')); }, 200)</script>";
            show(&cdp, &mut events, &s, "https://telemost.360.yandex.ru/j/1", page).await;
            let heard = json!({ "expression":
                "heard.filter(m => m !== 'drawn').join() + ';' + heard.filter(m => m === 'drawn').length", "returnByValue": true });
            let heard = cdp.send("Runtime.evaluate", heard, Some(&s)).await;
            let _ = child.kill();
            let _ = child.wait();
            let _ = std::fs::remove_dir_all(&profile);
            assert_eq!(
                heard.unwrap()["result"]["value"],
                "chat,invite,left,went:https://telemost.360.yandex.ru/chats;1"
            );
        }

        /// Every frame and page of the window has the binding, and only the meeting page is heard: not
        /// a frame in it, nor the page the window goes to after it (#107). The pages are made up, with
        /// no request to the network. Needs Chromium or Chrome: `cargo test -- --ignored`.
        #[tokio::test]
        #[ignore]
        async fn only_the_meeting_page_is_heard() {
            let Some(browser) = find_browser() else {
                eprintln!("no Chromium-based browser, skipped");
                return;
            };
            let profile = tempdir().join("heard");
            std::fs::create_dir_all(&profile).unwrap();
            let (pipe, mut child) = spawn(
                &browser,
                &profile,
                "about:blank",
                &[
                    "--headless=new",
                    "--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE localhost",
                ],
            )
            .unwrap();
            let (cdp, mut events) = Cdp::start(pipe.0, pipe.1, || {});
            let target = page_target(&cdp).await.unwrap();
            let attach = json!({ "targetId": target, "flatten": true });
            let s = cdp.send("Target.attachToTarget", attach, None).await.unwrap();
            let s = s["sessionId"].as_str().unwrap().to_owned();
            for (method, params) in [
                ("Page.enable", json!({})),
                ("Runtime.enable", json!({})),
                ("Runtime.addBinding", json!({ "name": super::super::BINDING })),
            ] {
                cdp.send(method, params, Some(&s)).await.unwrap();
            }
            let call = |what: &str| format!("<script>{}('{what}')</script>", super::super::BINDING);
            let (mut all, mut heard, mut meeting) = (vec![], vec![], None);
            for url in ["https://telemost.360.yandex.ru/j/1", "https://sso.example/"] {
                let page = format!("{}<iframe srcdoc=\"{}\"></iframe>", call(url), call("frame"));
                for e in show(&cdp, &mut events, &s, url, &page).await {
                    if let Some(context) = main_context(&e, &target) {
                        meeting = context;
                    } else if e.method == "Runtime.bindingCalled" {
                        all.push(e.params["payload"].as_str().unwrap().to_owned());
                        heard.extend(binding_call(&e, meeting).map(str::to_owned));
                    }
                }
            }
            // Nothing listens there.
            let nowhere = json!({ "url": "http://127.0.0.1:1/" });
            let failed = cdp.send("Page.navigate", nowhere, Some(&s)).await.unwrap();
            assert!(loaded(&failed).is_err(), "{failed}");
            let _ = child.kill();
            let _ = child.wait();
            let _ = std::fs::remove_dir_all(&profile);
            let (meeting, other) = ("https://telemost.360.yandex.ru/j/1", "https://sso.example/");
            assert_eq!(all, [meeting, "frame", other, "frame"], "all of them have the binding");
            assert_eq!(heard, [meeting]);
        }

        /// Leaving unloads the meeting page: its `pagehide` handler gets to tell the server, as
        /// when a browser tab closes. Needs Chromium or Chrome: `cargo test -- --ignored`.
        #[tokio::test]
        #[ignore]
        async fn leaving_lets_the_page_say_goodbye() {
            use std::io::{Read, Write};
            let Some(browser) = find_browser() else {
                eprintln!("no Chromium-based browser, skipped");
                return;
            };
            // The page, and a beacon from its `pagehide`.
            let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let port = server.local_addr().unwrap().port();
            let (bye_tx, bye) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let page = "<p>In a call</p><script>addEventListener('pagehide', \
                    () => navigator.sendBeacon('/bye', 'x'))</script>";
                for stream in server.incoming() {
                    let Ok(mut stream) = stream else { continue };
                    let mut buf = [0u8; 4096];
                    let n = stream.read(&mut buf).unwrap_or(0);
                    let request = String::from_utf8_lossy(&buf[..n]).into_owned();
                    let body = if request.starts_with("GET / ") { page } else { "" };
                    if request.starts_with("POST /bye ") {
                        let _ = bye_tx.send(());
                    }
                    let _ = write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                }
            });
            let profile = tempdir().join("leave");
            std::fs::create_dir_all(&profile).unwrap();
            let (pipe, mut child) = spawn(&browser, &profile, "about:blank", &["--headless=new"]).unwrap();
            let (cdp, _events) = Cdp::start(pipe.0, pipe.1, || {});
            let target = page_target(&cdp).await.unwrap();
            let s = cdp
                .send(
                    "Target.attachToTarget",
                    json!({ "targetId": target, "flatten": true }),
                    None,
                )
                .await
                .unwrap();
            let s = s["sessionId"].as_str().unwrap().to_owned();
            cdp.send(
                "Page.navigate",
                json!({ "url": format!("http://127.0.0.1:{port}/") }),
                Some(&s),
            )
            .await
            .unwrap();
            tokio::time::sleep(Duration::from_millis(800)).await;
            leave(&cdp, &target).await;
            let said = bye.recv_timeout(Duration::from_secs(2)).is_ok();
            let _ = child.kill();
            let _ = child.wait();
            let _ = std::fs::remove_dir_all(&profile);
            assert!(said, "the page did not unload before the browser went");
        }

        /// The meeting gets the camera and the microphone and keeps the screen awake: granting
        /// the first two must not deny the rest. Needs Chromium or Chrome: `cargo test -- --ignored`.
        #[tokio::test]
        #[ignore]
        async fn the_meeting_keeps_its_other_permissions() {
            use std::io::{Read, Write};
            let Some(browser) = find_browser() else {
                eprintln!("no Chromium-based browser, skipped");
                return;
            };
            let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let port = server.local_addr().unwrap().port();
            std::thread::spawn(move || {
                for stream in server.incoming() {
                    let Ok(mut stream) = stream else { continue };
                    let _ = stream.read(&mut [0u8; 4096]);
                    let _ = stream.write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                    );
                }
            });
            let origin = format!("http://127.0.0.1:{port}");
            let profile = tempdir().join("permissions");
            std::fs::create_dir_all(&profile).unwrap();
            let (pipe, mut child) = spawn(&browser, &profile, "about:blank", &["--headless=new"]).unwrap();
            let (cdp, _events) = Cdp::start(pipe.0, pipe.1, || {});
            let target = page_target(&cdp).await.unwrap();
            let s = cdp
                .send(
                    "Target.attachToTarget",
                    json!({ "targetId": target, "flatten": true }),
                    None,
                )
                .await
                .unwrap();
            let s = s["sessionId"].as_str().unwrap().to_owned();
            allow_camera(&cdp, &origin).await.unwrap();
            cdp.send("Page.navigate", json!({ "url": format!("{origin}/") }), Some(&s))
                .await
                .unwrap();
            tokio::time::sleep(Duration::from_millis(500)).await;
            let states = cdp
                .send(
                    "Runtime.evaluate",
                    json!({
                        "expression": "Promise.all(['camera', 'microphone', 'screen-wake-lock']\
                            .map(n => navigator.permissions.query({name: n}).then(p => p.state)))",
                        "awaitPromise": true,
                        "returnByValue": true,
                    }),
                    Some(&s),
                )
                .await
                .map(|v| v["result"]["value"].clone());
            let _ = child.kill();
            let _ = child.wait();
            let _ = std::fs::remove_dir_all(&profile);
            assert_eq!(states.unwrap(), json!(["granted", "granted", "granted"]));
        }

        /// Shows `page` as the one at `url`, with no request to the network, and gives the events of
        /// the next three seconds.
        async fn show(
            cdp: &Arc<Cdp>,
            events: &mut Receiver<Event>,
            session: &str,
            url: &'static str,
            page: &str,
        ) -> Vec<Event> {
            use base64::Engine;
            let all = json!({ "patterns": [{ "urlPattern": "*" }] });
            cdp.send("Fetch.enable", all, Some(session)).await.unwrap();
            // Not waited for: its answer comes after the page, which is given below.
            let (cdp2, s) = (cdp.clone(), session.to_owned());
            tokio::spawn(async move { cdp2.send("Page.navigate", json!({ "url": url }), Some(&s)).await });
            let body = base64::engine::general_purpose::STANDARD.encode(page);
            let mut first_request = true;
            let mut deadline = tokio::time::Instant::now() + Duration::from_secs(10);
            let mut seen = vec![];
            while let Ok(Some(e)) = tokio::time::timeout_at(deadline, events.recv()).await {
                if e.method == "Fetch.requestPaused" {
                    let html = json!([{ "name": "Content-Type", "value": "text/html" }]);
                    let answer = json!({ "requestId": e.params["requestId"], "responseCode": 200,
                        "responseHeaders": html, "body": body });
                    cdp.send("Fetch.fulfillRequest", answer, Some(session)).await.unwrap();
                    if first_request {
                        first_request = false;
                        deadline = tokio::time::Instant::now() + Duration::from_secs(3);
                    }
                } else {
                    seen.push(e);
                }
            }
            cdp.send("Fetch.disable", json!({}), Some(session)).await.unwrap();
            seen
        }

        fn tempdir() -> PathBuf {
            let dir = std::env::temp_dir().join(format!("mostik-cdp-test-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            dir
        }
    }
}

/// The call window of Windows and macOS: a private webview window of Tauri. What the two webviews do
/// in their own way (cookies, new windows, the page script's requests) is in their `imp`.
#[cfg(any(target_os = "windows", target_os = "macos"))]
mod window {
    use std::sync::Mutex;
    use std::time::Instant;

    use tauri::webview::Color;
    use tauri::{AppHandle, Manager, Url, WebviewUrl, WebviewWindow, WebviewWindowBuilder, WindowEvent, Wry};

    use super::{EndWatch, HEIGHT, WIDTH};

    #[derive(Clone)]
    pub struct Handle {
        label: String,
    }

    impl Handle {
        /// Of call `generation`. A closing window keeps its label for a while, so each call gets its own.
        pub fn new(generation: u64) -> Self {
            Self {
                label: format!("call-{generation}"),
            }
        }
    }

    /// The window before it is made, empty: the cookies go in before the meeting loads. A profile of
    /// its own in memory keeps the session cookies off the disk.
    pub fn builder<'a>(
        app: &'a AppHandle,
        handle: &Handle,
        title: &str,
    ) -> Result<WebviewWindowBuilder<'a, Wry, AppHandle>, String> {
        let blank: Url = "about:blank".parse().map_err(|e| format!("{e}"))?;
        Ok(
            WebviewWindowBuilder::new(app, &handle.label, WebviewUrl::External(blank))
                .title(title)
                .incognito(true)
                .initialization_script(super::page_script(title, false))
                .inner_size(WIDTH, HEIGHT)
                .min_inner_size(480.0, 360.0)
                .background_color(Color(0x1a, 0x1d, 0x21, 0xff)),
        )
    }

    /// Makes the window of call `generation`; the call ends when it closes, also while it is opening.
    pub fn build(
        builder: WebviewWindowBuilder<'_, Wry, AppHandle>,
        handle: &Handle,
        generation: u64,
    ) -> Result<WebviewWindow, String> {
        let window = builder
            .build()
            .map_err(|e| format!("could not open the call window: {e}"))?;
        crate::webview::harden(&window);
        let app = window.app_handle().clone();
        window.on_window_event(move |event| {
            if matches!(event, WindowEvent::Destroyed) {
                super::ended(&app, generation);
            }
        });
        if !super::made(window.app_handle(), generation, handle) {
            let _ = window.close();
            return Err(super::CLOSED.into());
        }
        Ok(window)
    }

    /// Closes the window at the end of the call, as on Linux ([`EndWatch`]). On Windows routing inside
    /// the page does not come here; on the bare meeting page the page script covers it with
    /// `ENDED_URL`.
    pub struct Leaving {
        app: AppHandle,
        handle: Handle,
        watch: Mutex<EndWatch>,
    }

    impl Leaving {
        pub fn new(app: &AppHandle, handle: &Handle) -> Self {
            Self {
                app: app.clone(),
                handle: handle.clone(),
                watch: Mutex::default(),
            }
        }

        /// Whether the window going to `url` ends the call: then it closes. `same_document`: see
        /// [`EndWatch::ends`].
        pub fn ends(&self, url: &str, same_document: bool) -> bool {
            let ends = self
                .watch
                .lock()
                .is_ok_and(|mut w| w.ends(url, Instant::now(), same_document));
            // Not from inside the webview's handler: it closes once that has returned.
            if ends && let Some(w) = self.app.get_webview_window(&self.handle.label) {
                tauri::async_runtime::spawn(async move {
                    let _ = w.close();
                });
            }
            ends
        }
    }

    pub async fn focus(app: &AppHandle, h: &Handle) {
        if let Some(w) = app.get_webview_window(&h.label) {
            crate::webview::raise(&w);
        }
    }

    pub fn close(app: &AppHandle, h: &Handle) {
        if let Some(w) = app.get_webview_window(&h.label) {
            let _ = w.close();
        }
    }

    pub fn alive(app: &AppHandle, h: &Handle) -> bool {
        app.get_webview_window(&h.label).is_some()
    }

    /// The private profile leaves nothing on disk: closing the window is enough.
    pub fn shutdown(app: &AppHandle, h: &Handle) {
        close(app, h);
    }

    pub fn cleanup(_app: &AppHandle) {}
}

#[cfg(target_os = "windows")]
mod imp {
    use std::sync::Mutex;

    use mostik_yandex::session::CookieJar;
    use tauri::{AppHandle, Manager, WebviewWindow};
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        COREWEBVIEW2_COOKIE_SAME_SITE_KIND_LAX, COREWEBVIEW2_COOKIE_SAME_SITE_KIND_NONE,
        COREWEBVIEW2_COOKIE_SAME_SITE_KIND_STRICT, COREWEBVIEW2_FRAME_KIND, COREWEBVIEW2_FRAME_KIND_MAIN_FRAME,
        COREWEBVIEW2_PERMISSION_KIND, COREWEBVIEW2_PERMISSION_KIND_CAMERA, COREWEBVIEW2_PERMISSION_KIND_MICROPHONE,
        COREWEBVIEW2_PERMISSION_STATE_ALLOW, COREWEBVIEW2_PERMISSION_STATE_DENY, ICoreWebView2_2,
        ICoreWebView2FrameInfo2, ICoreWebView2NewWindowRequestedEventArgs, ICoreWebView2NewWindowRequestedEventArgs3,
        ICoreWebView2PermissionRequestedEventArgs3,
    };
    use webview2_com::{NewWindowRequestedEventHandler, PermissionRequestedEventHandler, take_pwstr};
    use windows_core::{BOOL, HSTRING, Interface, PWSTR};

    use super::NewWindow;
    use super::window::{self, Leaving};
    pub use super::window::{Handle, alive, cleanup, close, focus, shutdown};

    /// A private WebView2 window: Chromium inside, so WebRTC works as in the browser.
    pub async fn launch(
        app: &AppHandle,
        url: &str,
        title: &str,
        jar: &CookieJar,
        generation: u64,
        cancel: &tokio::sync::watch::Receiver<()>,
    ) -> Result<Option<Handle>, String> {
        let meeting: tauri::Url = url.parse().map_err(|e| format!("meeting URL: {e}"))?;
        let handle = Handle::new(generation);
        let leaving = Leaving::new(app, &handle);
        let builder =
            window::builder(app, &handle, title)?.on_navigation(move |url| !leaving.ends(url.as_str(), false));
        let window = window::build(builder, &handle, generation)?;
        watch_new_windows(&window, generation);
        watch_permissions(&window);
        // The cookies go in before the meeting loads, so the page sees the session at once.
        let prepared = super::until_cancelled(cancel, async {
            if let Err(e) = set_cookies(&window, jar).await {
                eprintln!("call: could not set the session cookies: {e}");
            }
            if !matches!(cancel.has_changed(), Ok(false)) {
                return Err(super::SIGNED_OUT.into());
            }
            window
                .navigate(meeting)
                .map_err(|e| format!("could not open the meeting: {e}"))
        })
        .await;
        if let Err(e) = prepared {
            let _ = window.close();
            return Err(e);
        }
        Ok(Some(handle))
    }

    fn watch_permissions(window: &WebviewWindow) {
        let watched = window.with_webview(move |pw| {
            let handler = PermissionRequestedEventHandler::create(Box::new(|_, args| {
                let Some(args) = args else { return Ok(()) };
                // SAFETY: event arguments live on this thread until the handler returns.
                unsafe {
                    let mut kind = COREWEBVIEW2_PERMISSION_KIND::default();
                    args.PermissionKind(&mut kind)?;
                    if !matches!(
                        kind,
                        COREWEBVIEW2_PERMISSION_KIND_CAMERA | COREWEBVIEW2_PERMISSION_KIND_MICROPHONE
                    ) {
                        return Ok(());
                    }
                    args.SetState(COREWEBVIEW2_PERMISSION_STATE_DENY)?;
                    let mut uri = PWSTR::null();
                    args.Uri(&mut uri)?;
                    let uri = take_pwstr(uri);
                    if tauri::Url::parse(&uri).is_ok_and(|u| super::is_meeting_origin(&u)) {
                        args.cast::<ICoreWebView2PermissionRequestedEventArgs3>()?
                            .SetSavesInProfile(false)?;
                        args.SetState(COREWEBVIEW2_PERMISSION_STATE_ALLOW)?;
                    }
                    Ok(())
                }
            }));
            let mut token = 0;
            // SAFETY: WebView2 COM calls on the webview's own thread.
            let added = unsafe {
                pw.controller()
                    .CoreWebView2()
                    .and_then(|webview| webview.add_PermissionRequested(&handler, &mut token))
            };
            if let Err(e) = added {
                eprintln!("call: could not set automatic media permissions: {e}");
            }
        });
        if let Err(e) = watched {
            eprintln!("call: could not set automatic media permissions: {e}");
        }
    }

    /// Uses WebView2's source frame and gesture information for new windows. Wry's earlier
    /// handler denies popups by default. Yandex popups and HTTPS sign-in popups approved by
    /// `new_window` reset that decision.
    fn watch_new_windows(window: &WebviewWindow, generation: u64) {
        let app = window.app_handle().clone();
        let watched = window.with_webview(move |pw| {
            let asks = Mutex::new(super::Asks::default());
            let handler = NewWindowRequestedEventHandler::create(Box::new(move |_, args| {
                let Some(args) = args else { return Ok(()) };
                // SAFETY: the arguments of the event, alive while it is handled.
                unsafe { args.SetHandled(true)? };
                let (url, source, main, by_user) = asked_for(&args)?;
                let what = super::new_window(&url, &source, main, by_user);
                if what == NewWindow::Opens {
                    // SAFETY: the arguments of the event, alive while it is handled.
                    return unsafe { args.SetHandled(false) };
                }
                let ours = what != NewWindow::Refused
                    && asks
                        .lock()
                        .is_ok_and(|mut a| a.allows(&source, std::time::Instant::now()));
                if ours {
                    let action = match what {
                        NewWindow::Action(action) => Some(action.to_owned()),
                        _ => None,
                    };
                    let app = app.clone();
                    // Not from inside the event: both may run the message loop.
                    tauri::async_runtime::spawn(async move {
                        match action {
                            Some(action) => super::requested(&app, generation, &action),
                            // Another site goes to the user's browser, as on Linux (see `elsewhere`).
                            None => super::open_link(&app, generation, &url),
                        }
                    });
                }
                Ok(())
            }));
            let mut token = 0;
            // SAFETY: WebView2 COM calls on the webview's own thread, where `with_webview` runs.
            let added = unsafe {
                pw.controller()
                    .CoreWebView2()
                    .and_then(|webview| webview.add_NewWindowRequested(&handler, &mut token))
            };
            if let Err(e) = added {
                eprintln!("call: the call window opens no links: {e}");
            }
        });
        if let Err(e) = watched {
            eprintln!("call: the call window opens no links: {e}");
        }
    }

    /// The address of a new window, that of the frame that asks for it, and whether the user did it.
    fn asked_for(
        args: &ICoreWebView2NewWindowRequestedEventArgs,
    ) -> windows_core::Result<(String, String, bool, bool)> {
        let (mut url, mut source, mut by_user) = (PWSTR::null(), PWSTR::null(), BOOL::default());
        // SAFETY: the arguments of the event, alive while it is handled; the strings are the
        // caller's to free, as `take_pwstr` does.
        unsafe {
            args.IsUserInitiated(&mut by_user)?;
            let frame = args
                .cast::<ICoreWebView2NewWindowRequestedEventArgs3>()?
                .OriginalSourceFrameInfo()?;
            frame.Source(&mut source)?;
            let source = take_pwstr(source);
            let mut kind = COREWEBVIEW2_FRAME_KIND::default();
            let main = frame
                .cast::<ICoreWebView2FrameInfo2>()
                .and_then(|frame| frame.FrameKind(&mut kind))
                .is_ok()
                && kind == COREWEBVIEW2_FRAME_KIND_MAIN_FRAME;
            args.Uri(&mut url)?;
            Ok((take_pwstr(url), source, main, by_user.as_bool()))
        }
    }

    /// WebView2 needs the leading dot of a domain cookie, which Tauri's set_cookie strips.
    async fn set_cookies(window: &WebviewWindow, jar: &CookieJar) -> Result<(), String> {
        let cookies = jar.cookies.clone();
        let (tx, rx) = tokio::sync::oneshot::channel();
        window
            .with_webview(move |pw| {
                // SAFETY: WebView2 COM calls on the webview's own thread, where `with_webview` runs.
                let result = unsafe {
                    (|| -> windows_core::Result<()> {
                        let webview: ICoreWebView2_2 = pw.controller().CoreWebView2()?.cast()?;
                        let manager = webview.CookieManager()?;
                        // One cookie WebView2 refuses must not cost the others, `Session_id` among them.
                        for c in cookies.iter().filter(|c| !c.expired()) {
                            let domain = super::window_domain(c);
                            let added = (|| -> windows_core::Result<()> {
                                let cookie = manager.CreateCookie(
                                    &HSTRING::from(&c.name),
                                    &HSTRING::from(&c.value),
                                    &HSTRING::from(&domain),
                                    &HSTRING::from(&c.path),
                                )?;
                                cookie.SetIsSecure(true)?;
                                cookie.SetIsHttpOnly(c.http_only)?;
                                if let Some(at) = c.expires {
                                    cookie.SetExpires(at as f64)?;
                                }
                                cookie.SetSameSite(match c.same_site.as_deref() {
                                    Some("Strict") => COREWEBVIEW2_COOKIE_SAME_SITE_KIND_STRICT,
                                    Some("None") => COREWEBVIEW2_COOKIE_SAME_SITE_KIND_NONE,
                                    _ => COREWEBVIEW2_COOKIE_SAME_SITE_KIND_LAX,
                                })?;
                                manager.AddOrUpdateCookie(&cookie)
                            })();
                            if let Err(e) = added {
                                eprintln!("call: cookie {} for {domain} not set: {e}", c.name);
                            }
                        }
                        Ok(())
                    })()
                };
                let _ = tx.send(result.map_err(|e| e.to_string()));
            })
            .map_err(|e| e.to_string())?;
        rx.await.map_err(|_| "the call window went away".to_owned())?
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use std::cell::RefCell;
    use std::ptr::{NonNull, null_mut};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use block2::{DynBlock, RcBlock};
    use mostik_yandex::session::{CookieJar, StoredCookie};
    use objc2::rc::{Retained, Weak, autoreleasepool};
    use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject};
    use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
    use objc2_foundation::{
        NSArray, NSBundle, NSDate, NSDictionary, NSError, NSHTTPCookie, NSHTTPCookieDomain, NSHTTPCookieExpires,
        NSHTTPCookieName, NSHTTPCookiePath, NSHTTPCookieSecure, NSHTTPCookieValue, NSHTTPURLResponse, NSNumber,
        NSString, NSURL, ns_string,
    };
    use objc2_web_kit::{
        WKFrameInfo, WKHTTPCookieStore, WKMediaCaptureType, WKNavigation, WKNavigationAction, WKNavigationActionPolicy,
        WKNavigationDelegate, WKNavigationResponse, WKNavigationResponsePolicy, WKOpenPanelParameters,
        WKPermissionDecision, WKScriptMessage, WKScriptMessageHandler, WKSecurityOrigin, WKUIDelegate,
        WKUserContentController, WKWebView, WKWebViewConfiguration, WKWindowFeatures,
    };
    use tauri::utils::config::BackgroundThrottlingPolicy;
    use tauri::webview::{NewWindowFeatures, NewWindowResponse, PermissionResponse};
    use tauri::{AppHandle, Manager, Url, WebviewUrl, WebviewWindow, WebviewWindowBuilder, WindowEvent};

    use super::window::{self, Leaving};
    pub use super::window::{Handle, alive, cleanup, close, focus, shutdown};
    use super::{Arrival, Asks, HEIGHT, NewWindow, WIDTH};

    /// How long WebKit has to take the session cookies.
    const COOKIES_WAIT: Duration = Duration::from_secs(5);

    /// Safari's version where it cannot be read.
    const SAFARI: &str = "18.0";

    /// A private WKWebView window: WebKit on macOS has WebRTC, unlike WebKitGTK. Without a window the
    /// call opens in the default browser, and so it does before macOS 12: there WebKit does not ask
    /// [`Listener`] which page gets the camera and the microphone.
    pub async fn launch(
        app: &AppHandle,
        url: &str,
        title: &str,
        jar: &CookieJar,
        generation: u64,
        cancel: &tokio::sync::watch::Receiver<()>,
    ) -> Result<Option<Handle>, String> {
        if !objc2::available!(macos = 12.0) {
            eprintln!("call: the call window needs macOS 12, opening the default browser");
            return Ok(None);
        }
        let meeting: Url = url.parse().map_err(|e| format!("meeting URL: {e}"))?;
        let handle = Handle::new(generation);
        let window = match make(app, &handle, title, generation) {
            Ok(window) => window,
            Err(_) if !super::starts(app, generation) => return Err(super::CLOSED.into()),
            Err(e) => {
                eprintln!("call: {e}, opening the default browser");
                return Ok(None);
            }
        };
        let arrived = super::until_cancelled(cancel, arrive(&window, &handle, meeting, jar, generation)).await;
        if let Err(e) = arrived {
            // Not so if it is the user's doing: closed, signed out or quit.
            let failed = super::starts(app, generation);
            close(app, &handle);
            if !failed {
                return Err(super::CLOSED.into());
            }
            eprintln!("call: {e}");
            return Err(mostik_ipc::cmd::CALL_NOT_LOADED.into());
        }
        Ok(Some(handle))
    }

    /// Takes the window to the meeting, with the session. The cookies go in first: the meeting must
    /// not open on a sign-in page.
    async fn arrive(
        window: &WebviewWindow,
        handle: &Handle,
        meeting: Url,
        jar: &CookieJar,
        generation: u64,
    ) -> Result<(), String> {
        let arrival = Arc::new(Mutex::new(Arrival::new(Instant::now())));
        listen(window, handle, generation, arrival.clone())?;
        set_cookies(window, jar, generation, &meeting)
            .await
            .map_err(|e| format!("could not set the session cookies: {e}"))?;
        let (to, failed) = (window.clone(), arrival.clone());
        window
            .run_on_main_thread(move || {
                // Asked where the window closes at a sign-out: none comes in between.
                if super::starts(to.app_handle(), generation)
                    && let Err(e) = to.navigate(meeting)
                {
                    eprintln!("call: could not open the meeting: {e}");
                    let _ = failed.lock().map(|mut a| a.fail());
                }
            })
            .map_err(|e| e.to_string())?;
        while super::starts(window.app_handle(), generation) {
            let outcome = arrival.lock().map_or(Some(false), |a| a.outcome(Instant::now()));
            match outcome {
                Some(true) => return Ok(()),
                Some(false) => return Err("the meeting page did not load".into()),
                None => tokio::time::sleep(Duration::from_millis(100)).await,
            }
        }
        Err(super::CLOSED.into())
    }

    fn make(app: &AppHandle, handle: &Handle, title: &str, generation: u64) -> Result<WebviewWindow, String> {
        let (opener, opened) = (app.clone(), AtomicU64::new(0));
        let builder = window::builder(app, handle, title)?
            .user_agent(&user_agent())
            .initialization_script(super::message_binding())
            // The call goes on in a window that is minimized or behind others.
            .background_throttling(BackgroundThrottlingPolicy::Disabled)
            // Only what `Listener` lets through comes here.
            .on_new_window(move |url, features| {
                let label = super::popup_label(generation, opened.fetch_add(1, Ordering::Relaxed));
                match open_popup(&opener, &label, &url, features) {
                    Ok(window) => NewWindowResponse::Create { window },
                    Err(e) => {
                        eprintln!("call: could not open a window of the meeting page: {e}");
                        NewWindowResponse::Deny
                    }
                }
            });
        let window = window::build(builder, handle, generation)?;
        close_popups_with(&window, generation);
        Ok(window)
    }

    /// A window the page opens as its own: a sign-in, the account settings. It shares the session, so
    /// it is a window of Mostik's that goes with the call (see [`close_popups_with`]).
    fn open_popup(
        app: &AppHandle,
        label: &str,
        url: &Url,
        features: NewWindowFeatures,
    ) -> Result<WebviewWindow, String> {
        // WebKit loads the page itself.
        let blank: Url = "about:blank".parse().map_err(|e| format!("{e}"))?;
        let window = WebviewWindowBuilder::new(app, label, WebviewUrl::External(blank))
            .title(url.host_str().unwrap_or_default())
            .on_document_title_changed(|window, title| {
                let _ = window.set_title(&title);
            })
            .user_agent(&user_agent())
            .on_permission_request(|_, _| PermissionResponse::Deny)
            .inner_size(WIDTH, HEIGHT)
            .window_features(features)
            .build()
            .map_err(|e| e.to_string())?;
        crate::webview::harden(&window);
        Ok(window)
    }

    /// The windows the pages of the call have opened close with the call window, however it closes:
    /// "Leave", a sign-out, the end of Mostik.
    fn close_popups_with(window: &WebviewWindow, generation: u64) {
        let app = window.app_handle().clone();
        window.on_window_event(move |event| {
            if !matches!(event, WindowEvent::Destroyed) {
                return;
            }
            let app = app.clone();
            // Not from inside the event.
            tauri::async_runtime::spawn(async move {
                for (label, window) in app.webview_windows() {
                    if super::is_popup_of(&label, generation) {
                        let _ = window.close();
                    }
                }
            });
        });
    }

    /// Closes the window of the call's pages that `webview` is in.
    fn close_popup(app: &AppHandle, generation: u64, webview: &WKWebView) {
        // Only told apart by it.
        let closed = std::ptr::from_ref(webview).addr();
        for (label, window) in app.webview_windows() {
            if !super::is_popup_of(&label, generation) {
                continue;
            }
            let popup = window.clone();
            let _ = window.with_webview(move |pw| {
                if pw.inner().addr() == closed {
                    // Not from inside the webview's handler.
                    tauri::async_runtime::spawn(async move {
                        let _ = popup.close();
                    });
                }
            });
        }
    }

    /// What [`Listener`] needs to know of the call.
    struct Call {
        app: AppHandle,
        generation: u64,
        asks: RefCell<Asks>,
        leaving: Leaving,
        arrival: Arc<Mutex<Arrival>>,
        /// The call window. Weak, as the next one is.
        own: Weak<WKWebView>,
        /// wry's own, which has the file dialog and makes new windows. Weak: nothing the webview
        /// keeps may keep the webview in turn, or the page would go on in a closed window.
        wry: Weak<ProtocolObject<dyn WKUIDelegate>>,
    }

    define_class!(
        // SAFETY: `NSObject` asks nothing of its subclasses, and `Listener` does not implement `Drop`.
        /// Hears WebKit itself in the call window: Tauri passes on neither which frame asks for the
        /// camera or a new window, nor that a page did not load. Also hears what the page script asks
        /// for ([`super::message_binding`]).
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "MostikCallListener"]
        #[ivars = Call]
        struct Listener;

        // SAFETY: the protocol has no requirements of its own.
        unsafe impl NSObjectProtocol for Listener {}

        // SAFETY: the method has the signature the protocol declares.
        unsafe impl WKScriptMessageHandler for Listener {
            #[unsafe(method(userContentController:didReceiveScriptMessage:))]
            fn received(&self, _controller: &WKUserContentController, message: &WKScriptMessage) {
                // SAFETY: a plain getter of a message WebKit has just delivered, on the main thread.
                let frame = unsafe { message.frameInfo() };
                let (Some(page), Some(ask)) = (page(&frame), text(message)) else {
                    return;
                };
                let call = self.ivars();
                if let Some(url) = ask.strip_prefix(super::WENT) {
                    call.leaving.ends(url, true);
                    return;
                }
                if ask == super::DRAWN {
                    if let Ok(mut arrival) = call.arrival.lock() {
                        arrival.draws(&page);
                    }
                    return;
                }
                if !call.asks.borrow_mut().allows(&page, Instant::now()) {
                    return;
                }
                let (app, generation) = (call.app.clone(), call.generation);
                // Not from inside the handler: it brings up the main window.
                tauri::async_runtime::spawn(async move { super::requested(&app, generation, &ask) });
            }
        }

        // SAFETY: the methods have the signatures the protocol declares.
        unsafe impl WKUIDelegate for Listener {
            /// The user has asked for the call, so the meeting page gets the camera and the microphone
            /// without a prompt of WebKit's on top of the system's own, as on Linux. No other page
            /// does, nor a frame inside the meeting, nor a window opened from it.
            #[unsafe(method(webView:requestMediaCapturePermissionForOrigin:initiatedByFrame:type:decisionHandler:))]
            fn may_record(
                &self,
                webview: &WKWebView,
                origin: &WKSecurityOrigin,
                frame: &WKFrameInfo,
                _kind: WKMediaCaptureType,
                decide: &DynBlock<dyn Fn(WKPermissionDecision)>,
            ) {
                // SAFETY: plain getters of objects WebKit has just handed over, on the main thread.
                let (main, protocol, host, port) =
                    unsafe { (frame.isMainFrame(), origin.protocol(), origin.host(), origin.port()) };
                decide.call((
                    if self.is_own(webview)
                        && super::frame_may_record(main, &protocol.to_string(), &host.to_string(), port)
                    {
                        WKPermissionDecision::Grant
                    } else {
                        WKPermissionDecision::Deny
                    },
                ));
            }

            #[unsafe(method_id(webView:createWebViewWithConfiguration:forNavigationAction:windowFeatures:))]
            fn new_window(
                &self,
                webview: &WKWebView,
                configuration: &WKWebViewConfiguration,
                action: &WKNavigationAction,
                features: &WKWindowFeatures,
            ) -> Option<Retained<WKWebView>> {
                // A window opened from the call window opens no more of them.
                let opens = self.is_own(webview) && self.opens(action);
                let wry = opens.then(|| self.ivars().wry.load()).flatten();
                // SAFETY: what WebKit has just handed over goes on to wry as it came. With the call
                // window's own controller the new one would get the page script too.
                wry.and_then(|wry| unsafe {
                    configuration.setUserContentController(&WKUserContentController::new(self.mtm()));
                    wry.webView_createWebViewWithConfiguration_forNavigationAction_windowFeatures(
                        webview,
                        configuration,
                        action,
                        features,
                    )
                    // Hears its `window.close()` here, which wry does not.
                    .inspect(|popup| popup.setUIDelegate(Some(ProtocolObject::from_ref(self))))
                })
            }

            /// The page has closed its window with `window.close()`, as a sign-in does when it is done.
            #[unsafe(method(webViewDidClose:))]
            fn closed(&self, webview: &WKWebView) {
                let call = self.ivars();
                if !self.is_own(webview) {
                    close_popup(&call.app, call.generation, webview);
                }
            }

            #[unsafe(method(webView:runOpenPanelWithParameters:initiatedByFrame:completionHandler:))]
            fn choose_files(
                &self,
                webview: &WKWebView,
                parameters: &WKOpenPanelParameters,
                frame: &WKFrameInfo,
                chosen: &DynBlock<dyn Fn(*mut NSArray<NSURL>)>,
            ) {
                match self.ivars().wry.load() {
                    // SAFETY: as in `new_window`.
                    Some(wry) => unsafe {
                        wry.webView_runOpenPanelWithParameters_initiatedByFrame_completionHandler(
                            webview, parameters, frame, chosen,
                        );
                    },
                    None => chosen.call((null_mut(),)),
                }
            }
        }

        // SAFETY: the methods have the signatures the protocol declares.
        unsafe impl WKNavigationDelegate for Listener {
            /// Downloads are refused, as wry does without a handler for them.
            #[unsafe(method(webView:decidePolicyForNavigationAction:decisionHandler:))]
            fn may_go(
                &self,
                _webview: &WKWebView,
                action: &WKNavigationAction,
                decide: &DynBlock<dyn Fn(WKNavigationActionPolicy)>,
            ) {
                // SAFETY: a plain getter of an object WebKit has just handed over, on the main thread.
                let download = unsafe { action.shouldPerformDownload() };
                decide.call((if download {
                    WKNavigationActionPolicy::Cancel
                } else {
                    WKNavigationActionPolicy::Allow
                },));
            }

            #[unsafe(method(webView:decidePolicyForNavigationResponse:decisionHandler:))]
            fn answered(
                &self,
                _webview: &WKWebView,
                response: &WKNavigationResponse,
                decide: &DynBlock<dyn Fn(WKNavigationResponsePolicy)>,
            ) {
                // SAFETY: plain getters of an object WebKit has just handed over, on the main thread.
                let (main, response) = unsafe { (response.isForMainFrame(), response.response()) };
                if main && let Ok(mut arrival) = self.ivars().arrival.lock() {
                    arrival.answered(response.downcast::<NSHTTPURLResponse>().ok().map(|r| r.statusCode()));
                }
                decide.call((WKNavigationResponsePolicy::Allow,));
            }

            /// The window's own page only: what its frames load does not come here.
            #[unsafe(method(webView:didCommitNavigation:))]
            fn shows(&self, webview: &WKWebView, _navigation: Option<&WKNavigation>) {
                let Some(url) = address(webview) else { return };
                let call = self.ivars();
                if let Ok(mut arrival) = call.arrival.lock() {
                    arrival.shows(&url);
                }
                call.leaving.ends(&url, false);
            }

            #[unsafe(method(webView:didFinishNavigation:))]
            fn finished(&self, webview: &WKWebView, _navigation: Option<&WKNavigation>) {
                if let Some(url) = address(webview)
                    && let Ok(mut arrival) = self.ivars().arrival.lock()
                {
                    arrival.finished(&url);
                }
            }

            #[unsafe(method(webView:didFailProvisionalNavigation:withError:))]
            fn not_loaded(&self, _webview: &WKWebView, _navigation: Option<&WKNavigation>, error: &NSError) {
                self.failed(error);
            }

            /// The page broke off half way.
            #[unsafe(method(webView:didFailNavigation:withError:))]
            fn cut_short(&self, _webview: &WKWebView, _navigation: Option<&WKNavigation>, error: &NSError) {
                self.failed(error);
            }

            /// WebKit's process for the page is gone. An open call loads its page again, as Tauri does.
            #[unsafe(method(webViewWebContentProcessDidTerminate:))]
            fn crashed(&self, webview: &WKWebView) {
                if !self.fail() {
                    // SAFETY: a plain call on the main thread.
                    let _ = unsafe { webview.reload() };
                }
            }
        }
    );

    impl Listener {
        fn new(mtm: MainThreadMarker, call: Call) -> Retained<Self> {
            let this = mtm.alloc::<Self>().set_ivars(call);
            // SAFETY: `init` of `NSObject`, with the ivars set.
            unsafe { msg_send![super(this), init] }
        }

        fn failed(&self, error: &NSError) {
            if super::is_load_error(&error.domain().to_string(), error.code()) {
                eprintln!("call: {}", error.localizedDescription());
                self.fail();
            }
        }

        /// Whether it is the call window that asks, not one opened from it.
        fn is_own(&self, webview: &WKWebView) -> bool {
            self.ivars().own.load().is_some_and(|own| std::ptr::eq(&*own, webview))
        }

        /// See [`Arrival::fail`].
        fn fail(&self) -> bool {
            self.ivars().arrival.lock().is_ok_and(|mut a| a.fail())
        }

        /// Whether a new window the page asks for opens; a link to another site goes to the user's
        /// browser instead (see [`super::new_window`]). It is always the user's doing: WebKit refuses
        /// a script's own (see [`listen`]). Only the window's own page counts as the meeting, not a
        /// frame in it.
        fn opens(&self, action: &WKNavigationAction) -> bool {
            // SAFETY: plain getters of an object WebKit has just handed over, on the main thread.
            let (url, source) = unsafe { (action.request().URL(), action.sourceFrame()) };
            let Some(url) = url.and_then(|url| url.absoluteString()).map(|url| url.to_string()) else {
                return false;
            };
            let source = source.and_then(|frame| page(&frame));
            let (source, main) = (source.as_deref().unwrap_or_default(), source.is_some());
            match super::new_window(&url, source, main, true) {
                // Tauri makes no window for an address it cannot read.
                NewWindow::Opens => Url::parse(&url).is_ok(),
                NewWindow::Link => {
                    let call = self.ivars();
                    if call.asks.borrow_mut().allows(source, Instant::now()) {
                        let (app, generation) = (call.app.clone(), call.generation);
                        // Not from inside the handler, as in `received`.
                        tauri::async_runtime::spawn(async move { super::open_link(&app, generation, &url) });
                    }
                    false
                }
                // "Chat" and "Invite" do not come this way ([`super::message_binding`]).
                NewWindow::Action(_) | NewWindow::Refused => false,
            }
        }
    }

    /// The page the window shows; asked as it comes or has come, when no next one is on its way.
    fn address(webview: &WKWebView) -> Option<String> {
        // SAFETY: a plain getter, on the main thread.
        Some(unsafe { webview.URL() }?.absoluteString()?.to_string())
    }

    /// The page of the window, if `frame` is its own; none for a frame inside the page: those can
    /// reach the handler and open windows too, and only the meeting page itself is heard (#107).
    fn page(frame: &WKFrameInfo) -> Option<String> {
        // SAFETY: plain getters of an object WebKit has just handed over, on the main thread.
        let url = unsafe { frame.isMainFrame().then(|| frame.request().URL()) }.flatten()?;
        Some(url.absoluteString()?.to_string())
    }

    fn text(message: &WKScriptMessage) -> Option<String> {
        // SAFETY: a plain getter of a message WebKit has just delivered, on the main thread.
        let body = unsafe { message.body() };
        body.downcast::<NSString>().ok().map(|s| s.to_string())
    }

    /// Puts [`Listener`] in charge of the window, and keeps the page's scripts from opening windows the
    /// user did not ask for, as browsers do; by default WKWebView on macOS lets them.
    fn listen(
        window: &WebviewWindow,
        handle: &Handle,
        generation: u64,
        arrival: Arc<Mutex<Arrival>>,
    ) -> Result<(), String> {
        let app = window.app_handle().clone();
        let leaving = Leaving::new(&app, handle);
        window
            .with_webview(move |pw| {
                let Some(mtm) = MainThreadMarker::new() else { return };
                // SAFETY: both pointers are of live objects of these classes while `with_webview` runs.
                unsafe {
                    let webview = &*pw.inner().cast::<WKWebView>();
                    let controller = &*pw.controller().cast::<WKUserContentController>();
                    let listener = Listener::new(
                        mtm,
                        Call {
                            app,
                            generation,
                            asks: RefCell::default(),
                            leaving,
                            arrival,
                            own: Weak::new(webview),
                            wry: webview
                                .UIDelegate()
                                .map_or_else(Weak::default, |d| Weak::from_retained(&d)),
                        },
                    );
                    webview
                        .configuration()
                        .preferences()
                        .setJavaScriptCanOpenWindowsAutomatically(false);
                    // The webview keeps its delegates weakly; the controller keeps the listener.
                    controller.addScriptMessageHandler_name(
                        ProtocolObject::from_ref(&*listener),
                        &NSString::from_str(super::BINDING),
                    );
                    webview.setUIDelegate(Some(ProtocolObject::from_ref(&*listener)));
                    webview.setNavigationDelegate(Some(ProtocolObject::from_ref(&*listener)));
                }
            })
            .map_err(|e| e.to_string())
    }

    /// Puts the session cookies into the window's own store and returns once WebKit has the session for
    /// the meeting at `page` there. Tauri's `set_cookie` would not do: the `cookie` crate hands
    /// out the domain without its leading dot, as on Windows.
    async fn set_cookies(window: &WebviewWindow, jar: &CookieJar, generation: u64, page: &Url) -> Result<(), String> {
        let put = async {
            let wanted = jar.cookies.clone();
            let app = window.app_handle().clone();
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<()>();
            with_cookie_store(window, move |store| {
                // Signed out meanwhile: the session goes nowhere any more.
                if !super::starts(&app, generation) {
                    return;
                }
                for c in wanted.iter().filter(|c| !c.expired()) {
                    // One cookie WebKit refuses must not cost the others.
                    let Some(cookie) = cookie(c) else {
                        eprintln!("call: cookie {} for {} not set", c.name, c.domain);
                        continue;
                    };
                    let tx = tx.clone();
                    let stored = RcBlock::new(move || {
                        let _ = tx.send(());
                    });
                    // SAFETY: a cookie and a block of the type the method declares, on the main thread.
                    unsafe { store.setCookie_completionHandler(&cookie, Some(&stored)) };
                }
            })?;
            // The channel closes once every cookie is dealt with.
            while rx.recv().await.is_some() {}

            // WebKit does not say whether it has taken a cookie.
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            with_cookie_store(window, move |store| {
                let all = RcBlock::new(move |cookies: NonNull<NSArray<NSHTTPCookie>>| {
                    // SAFETY: WebKit hands over an array that lives through the call.
                    let cookies = unsafe { cookies.as_ref() };
                    let stored: Vec<_> = cookies.iter().map(|c| crate::login::stored_cookie(&c)).collect();
                    let _ = tx.send(stored);
                });
                // SAFETY: a block of the type the method declares, on the main thread.
                unsafe { store.getAllCookies(&all) };
            })?;
            rx.recv().await.ok_or_else(|| super::CLOSED.to_owned())
        };
        let stored = tokio::time::timeout(COOKIES_WAIT, put)
            .await
            .map_err(|_| "WebKit did not answer in time")??;
        match super::missing_session(jar, &stored, page) {
            Some(name) => Err(format!("no {name} for the meeting in WebKit")),
            None => Ok(()),
        }
    }

    fn with_cookie_store(
        window: &WebviewWindow,
        use_it: impl FnOnce(&WKHTTPCookieStore) + Send + 'static,
    ) -> Result<(), String> {
        window
            .with_webview(move |pw| {
                // SAFETY: the pointer is of a live `WKWebView` while `with_webview` runs.
                let store = unsafe {
                    (*pw.inner().cast::<WKWebView>())
                        .configuration()
                        .websiteDataStore()
                        .httpCookieStore()
                };
                use_it(&store);
            })
            .map_err(|e| e.to_string())
    }

    /// A cookie of the jar with the attributes Yandex has given it, over TLS only; the session is also
    /// kept from scripts whatever the jar says.
    fn cookie(c: &StoredCookie) -> Option<Retained<NSHTTPCookie>> {
        let (name, value, domain, path) = (
            NSString::from_str(&c.name),
            NSString::from_str(&c.value),
            NSString::from_str(&super::window_domain(c)),
            NSString::from_str(&c.path),
        );
        let on = NSNumber::new_bool(true);
        let expires = c.expires.map(|at| NSDate::dateWithTimeIntervalSince1970(at as f64));
        // WebKit takes a cookie without `SameSite` for `None`.
        let same_site = match c.same_site.as_deref() {
            Some(site) if site.eq_ignore_ascii_case("strict") => Some(ns_string!("strict")),
            Some(site) if site.eq_ignore_ascii_case("lax") => Some(ns_string!("lax")),
            _ => None,
        };
        // SAFETY: constants of Foundation, there on every macOS.
        let mut properties: Vec<(&NSString, &AnyObject)> = unsafe {
            vec![
                (NSHTTPCookieName, &name),
                (NSHTTPCookieValue, &value),
                (NSHTTPCookieDomain, &domain),
                (NSHTTPCookiePath, &path),
                (NSHTTPCookieSecure, ns_string!("TRUE")),
            ]
        };
        if let Some(at) = &expires {
            // SAFETY: as above.
            properties.push((unsafe { NSHTTPCookieExpires }, at));
        }
        // Foundation has no constant for the first, and for the second only since macOS 10.15. WebKit
        // itself sets both so.
        if super::hidden_from_scripts(c) {
            properties.push((ns_string!("HttpOnly"), &on));
        }
        if let Some(site) = same_site {
            properties.push((ns_string!("SameSite"), site));
        }
        let (keys, values): (Vec<_>, Vec<_>) = properties.into_iter().unzip();
        let properties = NSDictionary::from_slices(&keys, &values);
        // SAFETY: every value is of the type its property takes.
        unsafe { NSHTTPCookie::cookieWithProperties(&properties) }
    }

    /// The `User-Agent` of this Mac's Safari. The one WebKit gives an app names no browser, and
    /// Telemost, which goes by it, would not treat the window as Safari (the choice of devices, the
    /// sound output).
    fn user_agent() -> String {
        let version = autoreleasepool(|_| {
            let safari = NSBundle::bundleWithPath(ns_string!("/Applications/Safari.app"))?;
            let version = safari.objectForInfoDictionaryKey(ns_string!("CFBundleShortVersionString"))?;
            Some(version.downcast::<NSString>().ok()?.to_string())
        });
        super::safari_user_agent(version.as_deref().unwrap_or(SAFARI))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn opening_cancelled_by_shutdown_stays_cancelled() {
        let state = CallState::default();
        let receiver = state.cancel_opening.subscribe();
        let mut opening = std::pin::pin!(until_cancelled(&receiver, std::future::pending::<Result<(), String>>()));
        assert!(futures_util::poll!(&mut opening).is_pending());
        cancel_startup(&state);
        assert_eq!(opening.await.unwrap_err(), SIGNED_OUT);
        assert_eq!(
            until_cancelled(&receiver, async { Ok(1) }).await.unwrap_err(),
            SIGNED_OUT
        );
        let next = state.cancel_opening.subscribe();
        assert_eq!(until_cancelled(&next, async { Ok(2) }).await.unwrap(), 2);
    }

    /// The sign-out that cancels an opening call also takes its window, in one step.
    #[test]
    fn a_cancelled_opening_does_not_go_on() {
        let state = CallState::default();
        *state.starting.lock().unwrap() = Some(Starting::new(1, 1));
        assert!(cancel_startup(&state).is_none(), "no window yet");
        let starting = state.starting.lock().unwrap().take().unwrap();
        assert!(!starting.may_open(1, |_| true));
    }

    /// Quitting stops an opening call at once, also while its cancel still waits for the lock.
    #[test]
    fn no_call_opens_once_mostik_quits() {
        let state = CallState::default();
        let cancel = state.cancel_opening.subscribe();
        let starting = Starting::<()>::new(1, 1);
        assert!(starting.may_open(1, |_| still_wanted(&state, &cancel)));
        state.exiting.store(true, Ordering::SeqCst);
        assert!(!starting.may_open(1, |_| still_wanted(&state, &cancel)));
    }

    /// A person rung for a call that is called off, before the answer or as it comes, stops ringing; one whose
    /// call opens rings on (#146).
    #[tokio::test]
    async fn a_ringing_nobody_waits_for_is_ended() {
        let (ended, mut told) = tokio::sync::mpsc::unbounded_channel();
        let ring = |answer: oneshot::Receiver<u32>| {
            let ended = ended.clone();
            to_the_end(async move { answer.await.map_err(|e| e.to_string()) }, move |call| {
                _ = ended.send(call)
            })
        };
        let (answer, asked) = oneshot::channel();
        answer.send(1).unwrap();
        assert_eq!(ring(asked).await, Ok(1));

        let (answer, asked) = oneshot::channel();
        let mut waiting = Box::pin(ring(asked));
        assert!(futures_util::poll!(&mut waiting).is_pending());
        drop(waiting);
        answer.send(2).unwrap();
        assert_eq!(told.recv().await, Some(2));

        let (answer, asked) = oneshot::channel();
        let mut waiting = Box::pin(ring(asked));
        assert!(futures_util::poll!(&mut waiting).is_pending());
        answer.send(3).unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        drop(waiting);
        assert_eq!(told.recv().await, Some(3));
        assert!(told.try_recv().is_err());
    }

    #[test]
    fn a_matching_end_is_consumed_even_for_duplicate_notifications() {
        let url = "https://telemost.360.yandex.ru/j/1";
        let other = "https://telemost.360.yandex.ru/j/2";
        let mut ended = vec![
            other.into(),
            url.into(),
            "https://telemost.yandex.ru/private-join/1".into(),
        ];
        assert!(take_ended(&mut ended, url));
        assert!(!take_ended(&mut ended, url));
        assert_eq!(ended, [other]);
    }

    #[test]
    fn media_permission_requires_an_exact_meeting_origin() {
        for (url, allowed) in [
            ("https://telemost.360.yandex.ru", true),
            ("https://telemost.yandex.ru:443", true),
            ("http://telemost.yandex.ru", false),
            ("https://telemost.yandex.ru:8443", false),
            ("https://example.telemost.yandex.ru", false),
            ("https://telemost.yandex.ru.example.org", false),
        ] {
            assert_eq!(is_meeting_origin(&Url::parse(url).unwrap()), allowed, "{url}");
        }
    }

    #[test]
    fn cookie_import_keeps_http_only_and_protects_legacy_sessions() {
        use mostik_yandex::session::StoredCookie;
        let old: StoredCookie =
            serde_json::from_str(r#"{"name":"Session_id","value":"secret","domain":"yandex.ru"}"#).unwrap();
        assert!(old.http_only);
        for http_only in [false, true] {
            let from_browser = tauri::webview::Cookie::build(("preference", "1"))
                .http_only(http_only)
                .build();
            let cookie = StoredCookie::from_browser(&from_browser, true);
            assert_eq!(cookie.http_only, http_only);
        }
    }

    #[test]
    fn links_to_other_sites_leave_the_call_window() {
        assert!(elsewhere("https://t.me/share/url?url=x"));
        assert!(elsewhere("http://example.org/"));
        assert!(!elsewhere("https://id.yandex.ru/personal"));
        assert!(!elsewhere("https://telemost.360.yandex.ru/j/1"));
        assert!(elsewhere("https://yandex.ru.evil.example/"), "not a Yandex host");
        assert!(!elsewhere("file:///etc/passwd"));
        assert!(!elsewhere("javascript:alert(1)"));
    }

    /// The page in the call window gets only so many things done, and nothing while it keeps on
    /// asking or is no meeting (#107).
    #[test]
    fn the_call_window_cannot_ask_without_end() {
        let t0 = Instant::now();
        let at = |s: u64| t0 + Duration::from_secs(s);
        let meeting = "https://telemost.360.yandex.ru/private-join/1?theme=dark";
        let mut asks = Asks::default();
        // A few clicks in a row are the user's.
        assert!((0..ASKS as u64).all(|s| asks.allows(meeting, at(s))));
        // A script asking every second gets nothing more, however long it goes on.
        assert!((ASKS as u64..120).all(|s| !asks.allows(meeting, at(s))));
        // Once it has been quiet, the user's click is heard again.
        assert!(asks.allows(meeting, at(119) + ASKS_WINDOW));
        for page in [
            "",
            "about:blank",
            "https://evil.example/j/1",
            "https://telemost.yandex.ru/",
        ] {
            assert!(!Asks::default().allows(page, t0), "{page}");
        }
    }

    /// Only the top-level meeting page may ask Mostik to open anything. A top-level sign-in
    /// page can open its HTTPS popups inside the webview, including those that start blank (#107).
    #[test]
    fn a_new_window_is_mostiks_only_from_the_meeting() {
        let meeting = "https://telemost.360.yandex.ru/private-join/1?theme=dark";
        let chat = format!("{ACTION_URL}chat");
        let link = "https://t.me/share";
        assert_eq!(new_window(&chat, meeting, true, true), NewWindow::Action("chat"));
        assert_eq!(new_window(link, meeting, true, true), NewWindow::Link);
        for url in [&chat, link] {
            assert_eq!(new_window(url, meeting, true, false), NewWindow::Refused, "a script");
        }
        for source in [
            "https://sso.example/",
            "about:srcdoc",
            "https://telemost.yandex.ru/",
            "",
        ] {
            assert_eq!(new_window(&chat, source, true, true), NewWindow::Refused, "{source}");
            let expected = if source.starts_with("https://") {
                NewWindow::Opens
            } else {
                NewWindow::Refused
            };
            assert_eq!(new_window(link, source, true, true), expected, "{source}");
            assert_eq!(new_window(link, source, false, true), NewWindow::Refused, "{source}");
            assert_eq!(new_window("http://id.example/", source, true, true), NewWindow::Refused);
            assert_eq!(new_window(link, source, true, false), NewWindow::Refused, "{source}");
        }
        for blank in ["", "about:blank"] {
            let sign_in = "https://sso.example/";
            assert_eq!(new_window(blank, sign_in, true, true), NewWindow::Opens);
            assert_eq!(new_window(blank, sign_in, false, true), NewWindow::Refused);
            assert_eq!(new_window(blank, sign_in, true, false), NewWindow::Refused);
            assert_eq!(new_window(blank, "http://sso.example/", true, true), NewWindow::Refused);
            assert_eq!(new_window(blank, meeting, true, true), NewWindow::Refused);
        }
        let yandex = "https://id.yandex.ru/personal";
        assert_eq!(new_window(yandex, meeting, true, false), NewWindow::Opens);
        assert_eq!(new_window(link, meeting, false, true), NewWindow::Refused);
        assert_eq!(new_window(&chat, meeting, false, true), NewWindow::Refused);
        for unsafe_url in ["http://id.yandex.ru/personal", "file:///tmp/test", "javascript:void(0)"] {
            assert_eq!(new_window(unsafe_url, meeting, true, true), NewWindow::Refused);
        }
    }

    /// Both webviews take a domain without its dot for that one host: `Session_id` of `yandex.ru`
    /// must reach the meeting on `telemost.360.yandex.ru`, and a cookie of one host no other.
    #[test]
    fn window_cookies_reach_the_meeting_host() {
        let cookie = |name: &str, domain: &str, host_only| StoredCookie {
            name: name.into(),
            domain: domain.into(),
            host_only,
            ..Default::default()
        };
        for (c, domain) in [
            (cookie("Session_id", "yandex.ru", false), ".yandex.ru"),
            (cookie("L", ".yandex.ru", false), ".yandex.ru"),
            (cookie("tm", "telemost.360.yandex.ru", true), "telemost.360.yandex.ru"),
            (
                cookie("__Host-x", ".telemost.360.yandex.ru", false),
                "telemost.360.yandex.ru",
            ),
        ] {
            assert_eq!(window_domain(&c), domain, "{}", c.name);
        }
    }

    /// The call window of macOS goes to the meeting only with the session for that very page in it, as
    /// the jar has it; a cookie that is no session may be missing.
    #[test]
    fn the_meeting_does_not_load_without_the_session() {
        let page = |host: &str| Url::parse(&format!("https://{host}/j/1")).unwrap();
        let meeting = page("telemost.yandex.ru");
        let cookie = |name: &str, value: &str, domain: &str| StoredCookie {
            name: name.into(),
            value: value.into(),
            domain: domain.trim_start_matches('.').into(),
            host_only: !domain.starts_with('.'),
            ..Default::default()
        };
        let jar = |cookies: &[StoredCookie]| CookieJar {
            cookies: cookies.to_vec(),
        };
        let wanted = [
            cookie("yandexuid", "1", ".yandex.ru"),
            cookie("Session_id", "3:abc", ".yandex.ru"),
            cookie("sessionid2", "3:def", ".yandex.ru"),
            // Of another site or page: not for this meeting.
            cookie("Session_id", "3:com", ".yandex.com"),
            StoredCookie {
                path: "/auth".into(),
                ..cookie("sessguard", "3:ghi", ".yandex.ru")
            },
        ];
        let all = || wanted[1..3].to_vec();
        assert_eq!(missing_session(&jar(&wanted), &all(), &meeting), None);
        assert_eq!(
            missing_session(&jar(&wanted), &all()[..1], &meeting),
            Some("sessionid2")
        );
        assert_eq!(missing_session(&jar(&wanted), &[], &meeting), Some("Session_id"));
        let spoilt: [fn(&mut StoredCookie); 6] = [
            |c| c.value = "3:old".into(),
            |c| c.host_only = true,
            |c| c.domain = "360.yandex.ru".into(),
            |c| c.path = "/j".into(),
            |c| c.secure = false,
            |c| c.http_only = false,
        ];
        for (n, spoil) in spoilt.iter().enumerate() {
            let mut cookies = all();
            spoil(&mut cookies[0]);
            assert_eq!(
                missing_session(&jar(&wanted), &cookies, &meeting),
                Some("Session_id"),
                "{n}"
            );
        }
        // One that does not reach the page, or has no session in it, is none, stored or not.
        let expired = StoredCookie {
            expires: Some(1),
            ..cookie("Session_id", "3:abc", ".yandex.ru")
        };
        for c in [
            cookie("Session_id", "3:abc", ".360.yandex.ru"),
            cookie("Session_id", "3:abc", "yandex.ru"),
            cookie("Session_id", "noauth:1700000000", ".yandex.ru"),
            cookie("Session_id", "", ".yandex.ru"),
            expired,
        ] {
            let wanted = [c];
            assert_eq!(
                missing_session(&jar(&wanted), &wanted, &meeting),
                Some("Session_id"),
                "{wanted:?}"
            );
        }
        let wanted = [cookie("Session_id", "3:abc", ".360.yandex.ru")];
        assert_eq!(
            missing_session(&jar(&wanted), &wanted, &page("telemost.360.yandex.ru")),
            None
        );
    }

    /// The session is out of reach of the meeting page's scripts on macOS even if the jar has it
    /// otherwise; the cookies the page reads are not.
    #[test]
    fn the_session_is_always_hidden_from_scripts() {
        let cookie = |name: &str, http_only| StoredCookie {
            name: name.into(),
            value: "3:abc".into(),
            domain: "yandex.ru".into(),
            host_only: false,
            http_only,
            ..Default::default()
        };
        for name in ["Session_id", "sessionid2", "sessar", "sessguard"] {
            assert!(hidden_from_scripts(&cookie(name, false)), "{name}");
        }
        assert!(!hidden_from_scripts(&cookie("yandexuid", false)));
        assert!(hidden_from_scripts(&cookie("yandexuid", true)));

        let page = Url::parse("https://telemost.yandex.ru/j/1").unwrap();
        let jar = CookieJar {
            cookies: vec![cookie("Session_id", false)],
        };
        assert_eq!(missing_session(&jar, &[cookie("Session_id", true)], &page), None);
        assert_eq!(
            missing_session(&jar, &[cookie("Session_id", false)], &page),
            Some("Session_id")
        );
    }

    /// Only the window's own page on a Telemost host gets the camera and the microphone on macOS.
    #[test]
    fn a_frame_in_the_meeting_does_not_record() {
        let host = "telemost.360.yandex.ru";
        assert!(frame_may_record(true, "https", host, 0));
        assert!(frame_may_record(true, "https", "telemost.yandex.ru", 443));
        // WebKit may name the page around a frame as the origin: the frame gets nothing by it.
        assert!(!frame_may_record(false, "https", host, 0));
        assert!(!frame_may_record(true, "http", host, 0));
        assert!(!frame_may_record(true, "https", host, 8443));
        for other in [
            "passport.yandex.ru",
            "telemost.yandex.ru.evil.example",
            "evil.example",
            "",
        ] {
            assert!(!frame_may_record(true, "https", other, 0), "{other}");
        }
    }

    /// The call of macOS is open once the meeting page has loaded and shows something, and only then.
    #[test]
    fn the_call_is_open_once_the_meeting_is_there() {
        let t0 = Instant::now();
        let meeting = "https://telemost.360.yandex.ru/private-join/1?theme=dark";
        let redirect = "https://telemost.360.yandex.ru/?retpath=x";
        let sign_in = "https://passport.yandex.ru/auth";
        let after = |pages: &[(&str, isize)]| {
            let mut a = Arrival::new(t0);
            for (url, status) in pages {
                a.answered(Some(*status));
                a.shows(url);
            }
            a
        };
        let arrive = |a: &mut Arrival| {
            a.finished(meeting);
            a.draws(meeting);
        };
        for pages in [&[(meeting, 200)][..], &[(redirect, 200), (meeting, 200)]] {
            let mut a = after(pages);
            assert_eq!(a.outcome(t0), None, "it has only begun to come");
            a.finished(meeting);
            assert_eq!(a.outcome(t0), None, "nothing to see yet");
            a.draws(meeting);
            assert_eq!(a.outcome(t0), Some(true));
        }
        // A script takes the page to a sign-in: what the meeting page had reached is void.
        let mut a = after(&[(meeting, 200)]);
        a.finished(meeting);
        a.shows(sign_in);
        a.finished(sign_in);
        a.draws(sign_in);
        assert_eq!(a.outcome(t0), None);
        // The server's error is a page too.
        for page in [(meeting, 502), (redirect, 404)] {
            let mut a = after(&[page]);
            arrive(&mut a);
            assert_eq!(a.outcome(t0), Some(false));
        }
        // Nothing has come, an empty page, a redirect or a blank meeting: it may yet, but not for ever.
        for pages in [&[][..], &[("about:blank", 200)], &[(redirect, 200)], &[(meeting, 200)]] {
            let mut a = after(pages);
            a.finished(meeting);
            assert_eq!(a.outcome(t0), None);
            assert_eq!(a.outcome(t0 + LOAD_WAIT), Some(false), "slow");
        }
        // The meeting is on the screen while its page goes on loading: the user may be in it.
        let mut a = after(&[(meeting, 200)]);
        a.draws(meeting);
        assert_eq!(a.outcome(t0), None);
        assert_eq!(a.outcome(t0 + LOAD_WAIT), Some(true));
        // The user has the time to sign in, and the call opens only after that.
        for page in [(sign_in, 200), ("https://sso.example/login", 401)] {
            let mut a = after(&[page]);
            assert_eq!(a.outcome(t0 + LOAD_WAIT), None);
            assert_eq!(a.outcome(t0 + SIGN_IN_WAIT), Some(false));
            a.shows(meeting);
            arrive(&mut a);
            assert_eq!(a.outcome(t0 + LOAD_WAIT), Some(true));
        }
        // Pages that send the window round and round do not put the end off.
        let round = [(sign_in, 200), (redirect, 200), (meeting, 200)].repeat(50);
        assert_eq!(after(&round).outcome(t0 + SIGN_IN_WAIT), Some(false));
        let round = [(redirect, 200), (meeting, 200)].repeat(50);
        assert_eq!(after(&round).outcome(t0 + LOAD_WAIT), Some(false));
    }

    /// An error or a crash on the way ends the opening, also half way through the meeting page; an
    /// open call stays.
    #[test]
    fn a_page_that_fails_on_the_way_opens_no_call() {
        let t0 = Instant::now();
        let meeting = "https://telemost.yandex.ru/j/1";
        let mut a = Arrival::new(t0);
        a.shows(meeting);
        a.draws(meeting);
        assert!(a.fail());
        a.shows(meeting);
        a.finished(meeting);
        assert_eq!(a.outcome(t0), Some(false));
        let mut a = Arrival::new(t0);
        a.shows(meeting);
        a.finished(meeting);
        a.draws(meeting);
        assert!(!a.fail());
        assert_eq!(a.outcome(t0), Some(true));
        assert!(is_load_error("NSURLErrorDomain", -1009), "no network");
        assert!(!is_load_error("NSURLErrorDomain", -999), "another page took over");
        assert!(!is_load_error("NSURLErrorDomain", -1002), "a link to an app");
        assert!(!is_load_error("WebKitErrorDomain", 102), "refused by the window itself");
    }

    /// A window that is opening is known: a sign-out takes it, and one that has closed opens no call.
    #[test]
    fn a_call_opens_only_while_its_window_is_there() {
        let mut open = Starting::new(7, 1);
        assert!(open.goes_on(7) && !open.goes_on(6));
        assert!(open.made(7, "window"));
        open.closed(6);
        assert!(open.goes_on(7), "an older window has closed");

        // Signed out while it opens: its window is handed over to be closed.
        let mut signed_out = Starting::new(7, 1);
        assert!(signed_out.made(7, "window"));
        assert_eq!(signed_out.call_off(), Some("window"));
        assert!(!signed_out.may_open(7, |_| true));
        assert_eq!(signed_out.call_off(), None);

        // Signed out before the window was there: it is not to stay.
        let mut early = Starting::new(7, 1);
        assert_eq!(early.call_off(), None);
        assert!(!early.made(7, "window"));

        // The session has ended, and the sign-out has not come for the window yet.
        let mut ending = Starting::new(7, 1);
        assert!(ending.made(7, "window"));
        assert!(ending.may_open(7, |session| session == 1));
        assert!(!ending.may_open(7, |session| session == 2));

        let mut closed = Starting::new(7, 1);
        assert!(closed.made(7, "window"));
        closed.closed(7);
        assert!(!closed.goes_on(7));
        assert_eq!(closed.call_off(), None);
    }

    /// The windows the pages of a call have opened go with that call, not with another one.
    #[test]
    fn the_windows_of_a_call_are_told_by_their_labels() {
        assert!(is_popup_of(&popup_label(1, 0), 1));
        assert!(!is_popup_of(&popup_label(11, 0), 1));
        for other in ["call-1", "call-1-", "call-12", "main"] {
            assert!(!is_popup_of(other, 1), "{other}");
        }
    }

    /// Telemost knows Safari by these two parts, which WebKit leaves out for an app.
    #[test]
    fn the_macos_window_is_safari_to_telemost() {
        let ua = safari_user_agent("18.5");
        assert!(ua.contains(" AppleWebKit/605.1.15 (KHTML, like Gecko) "), "{ua}");
        assert!(ua.ends_with(" Version/18.5 Safari/605.1.15"), "{ua}");
    }

    /// Without the texts macOS gives an app neither the camera nor the microphone, and without the
    /// entitlements the hardened runtime keeps it from both.
    #[test]
    fn the_macos_app_may_use_the_camera_and_the_microphone() {
        let info = include_str!("../Info.plist");
        for key in ["NSCameraUsageDescription", "NSMicrophoneUsageDescription"] {
            let text = info
                .split_once(&format!("<key>{key}</key>"))
                .and_then(|(_, rest)| rest.split_once("<string>")?.1.split_once("</string>"))
                .map(|(text, _)| text);
            assert!(text.is_some_and(|t| t.contains(" / ")), "{key}: Russian and English");
        }
        let config: serde_json::Value = serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        assert_eq!(config["bundle"]["macOS"]["entitlements"], "Entitlements.plist");
        let entitlements: String = include_str!("../Entitlements.plist").split_whitespace().collect();
        for key in ["camera", "audio-input"] {
            let granted = format!("<key>com.apple.security.device.{key}</key><true/>");
            assert!(entitlements.contains(&granted), "{key}");
        }
    }

    /// A call ringing in a chat whose other call is open is not that one: "Accept" must not take it
    /// for opened.
    #[test]
    fn an_open_call_is_the_one_asked_for_by_its_meeting() {
        let info = |chat: Option<&str>| CallInfo {
            chat_id: chat.map(|c| ChatId(c.into())),
            label: String::new(),
            generation: 0,
        };
        let link = |id: u32| format!("https://telemost.360.yandex.ru/j/{id}");
        let open = |chat| Current {
            info: info(chat),
            url: link(1),
            owner: Owner::Account(UserId("me".into())),
        };
        let chat = Some("a_b");
        assert!(is_asked_for(&open(chat), &info(chat), None));
        assert!(is_asked_for(&open(chat), &info(chat), Some(&link(1))));
        assert!(!is_asked_for(&open(chat), &info(chat), Some(&link(2))));
        assert!(!is_asked_for(&open(chat), &info(Some("a_c")), None));
        assert!(!is_asked_for(&open(None), &info(None), None));
    }

    /// A call is the account's it was opened under: after a reconnection that came back as another
    /// account, that one's UI neither sees it nor invites to it; back as the first, it is there again.
    /// A call of a user Telemost has not named is its connection's alone: after any other connection,
    /// even of a user not named either, it is nobody's.
    #[test]
    fn a_call_is_shown_only_to_the_account_it_was_opened_under() {
        use std::any::Any;
        use std::sync::Arc;
        let account = |id: &str| Owner::Account(UserId(id.into()));
        assert!(account("a").is(&account("a")));
        assert!(!account("a").is(&account("b")));
        let (first, next): (Arc<dyn Any + Send + Sync>, Arc<dyn Any + Send + Sync>) = (Arc::new(1), Arc::new(1));
        let over = |c: &Arc<dyn Any + Send + Sync>| Owner::Connection(Arc::downgrade(c));
        assert!(over(&first).is(&over(&first)));
        assert!(!over(&first).is(&over(&next)));
        let gone = over(&first);
        drop(first);
        assert!(!gone.is(&over(&next)));
        assert!(!over(&next).is(&account("me")) && !account("me").is(&over(&next)));
    }

    #[test]
    fn the_same_meeting_on_either_host() {
        assert!(same_meeting(
            "https://telemost.360.yandex.ru/j/123",
            "https://telemost.yandex.ru/j/123/"
        ));
        assert!(!same_meeting(
            "https://telemost.yandex.ru/j/123",
            "https://telemost.yandex.ru/j/1234"
        ));
        // The same link, whatever it is.
        assert!(same_meeting("http://127.0.0.1/j/1", "http://127.0.0.1/j/1"));
        assert!(!same_meeting(
            "https://telemost.yandex.ru/j/",
            "https://telemost.360.yandex.ru/j/"
        ));
        assert!(!same_meeting("not a link", "no link either"));
        assert!(!same_meeting(
            "https://telemost.yandex.ru/j/123",
            "https://example.com/j/123"
        ));
        assert!(!same_meeting(
            "http://telemost.yandex.ru/j/123",
            "https://telemost.yandex.ru/j/123"
        ));
    }

    #[test]
    fn meeting_links() {
        assert!(is_meeting_url("https://telemost.yandex.ru/j/12345678901234"));
        assert!(is_meeting_url("https://telemost.360.yandex.ru/j/12345678901234"));
        assert!(!is_meeting_url("https://telemost.yandex.ru/"));
        assert!(!is_meeting_url("https://telemost.yandex.ru/j/"));
        assert!(!is_meeting_url("http://telemost.yandex.ru/j/1"));
        assert!(!is_meeting_url("https://telemost.yandex.ru:8443/j/1"));
        assert!(!is_meeting_url("https://telemost.yandex.ru.evil.example/j/1"));
        assert!(!is_meeting_url("https://example.org/j/1"));
        assert!(is_meeting_url(
            "https://telemost.360.yandex.ru/private-join/1?theme=dark"
        ));
        assert!(!is_meeting_url("https://telemost.360.yandex.ru/private-join/"));
    }

    #[test]
    fn what_ends_the_call() {
        let t0 = Instant::now();
        let soon = t0 + Duration::from_secs(1);
        let later = t0 + ARM_AFTER;
        let meeting = "https://telemost.360.yandex.ru/private-join/123?theme=dark";
        let in_meeting = || {
            let mut w = EndWatch::default();
            assert!(!w.ends(meeting, t0, false));
            w
        };
        // The page script's signal, at any time, also as WebKit on macOS reports it.
        assert!(EndWatch::default().ends(ENDED_URL, t0, false));
        assert!(EndWatch::default().ends("about:blank%23mostik-call-ended", t0, false));
        assert!(!EndWatch::default().ends("about:blank", t0, false));
        // A page load right after the meeting page is a redirect, not "Leave".
        assert!(!in_meeting().ends("https://telemost.360.yandex.ru/?retpath=x", soon, false));
        // The page's own routing away from the meeting is "Leave", however soon.
        assert!(in_meeting().ends("https://telemost.yandex.ru/chats", soon, true));
        // Later, loading Telemost's or another Yandex page ends it too.
        assert!(in_meeting().ends("https://telemost.yandex.ru/chats", later, false));
        assert!(in_meeting().ends("https://360.yandex.ru/", later, false));
        // Sign-in pages and pages outside Yandex do not, nor does staying in the meeting.
        assert!(!in_meeting().ends("https://passport.yandex.ru/auth?retpath=x", later, false));
        assert!(!in_meeting().ends("https://oauth.yandex.ru/authorize?x", later, true));
        assert!(!in_meeting().ends("https://id.yandex.ru/", later, false));
        assert!(!in_meeting().ends("https://login.example-corp.com/saml", later, false));
        assert!(!in_meeting().ends("https://telemost.360.yandex.ru/j/123", later, true));
        // Before the meeting page, nothing but the signal counts.
        assert!(!EndWatch::default().ends("https://telemost.360.yandex.ru/", later, true));
        assert!(!EndWatch::default().ends("about:blank", later, false));
    }

    #[test]
    fn the_window_shows_the_bare_meeting_page() {
        assert_eq!(
            meeting_page("https://telemost.360.yandex.ru/j/123", false),
            "https://telemost.360.yandex.ru/private-join/123?theme=dark&preview_theme=dark&lang=ru"
        );
        assert!(meeting_page("https://telemost.360.yandex.ru/j/123", true).ends_with("lang=en"));
        // Personal Telemost has no messenger around the meeting: the link stays.
        assert_eq!(
            meeting_page("https://telemost.yandex.ru/j/123", false),
            "https://telemost.yandex.ru/j/123"
        );
        assert_eq!(
            meeting_page("https://telemost.360.yandex.ru/", false),
            "https://telemost.360.yandex.ru/"
        );
    }
}
