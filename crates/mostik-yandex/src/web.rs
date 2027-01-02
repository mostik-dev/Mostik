//! HTTP side of the client: the web client page, CSRF and the `/api/` RPC.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use reqwest::StatusCode;
use reqwest::header::{
    CONTENT_LENGTH, CONTENT_RANGE, COOKIE, HeaderMap, HeaderValue, LOCATION, ORIGIN, REFERER, SET_COOKIE, USER_AGENT,
};
use serde_json::Value;
use tokio::io::{AsyncWrite, AsyncWriteExt};

use crate::endpoints::{
    API_URL, CSRF_URL, FILES_HOST, is_stand_url, is_yandex_host, service_host, service_url, stand_origin, web_origin,
};
use crate::rpc::{FORM_FIELD, RpcRequest};
use crate::session::CookieJar;

/// Pauses before each new try of a request whose connection could not be made (see
/// [`SendRetrying`]): on a flaky network (a router that refuses one new connection in several with
/// "No route to host") a single failed connect would fail a video seek, a file or a chat request.
const CONNECT_RETRIES: [Duration; 3] = [
    Duration::from_millis(100),
    Duration::from_millis(250),
    Duration::from_millis(500),
];

/// How soon a connection that could not be made must have failed to be tried again: the network
/// refusing it at once (no route for a moment), not a wait that took a time limit of the request
/// (each try would take it whole once more).
const QUICK_FAILURE: Duration = Duration::from_secs(2);

/// Whether a request that failed after `took` goes again ([`SendRetrying`]).
fn again_after(e: &reqwest::Error, took: Duration) -> bool {
    e.is_connect() && took < QUICK_FAILURE
}

/// Sends a request again when its connection could not be made at once: it never reached the
/// server, so it goes again whatever it is, a POST too. Only a request that can be copied (not a
/// streamed body).
pub(crate) trait SendRetrying {
    fn send_retrying(self) -> impl std::future::Future<Output = Result<reqwest::Response, reqwest::Error>> + Send;
}

impl SendRetrying for reqwest::RequestBuilder {
    async fn send_retrying(self) -> Result<reqwest::Response, reqwest::Error> {
        let mut builder = self;
        for pause in CONNECT_RETRIES {
            let again = builder.try_clone();
            let sent = std::time::Instant::now();
            match builder.send().await {
                Err(e) if again_after(&e, sent.elapsed()) && again.is_some() => {
                    tokio::time::sleep(pause).await;
                    builder = again.unwrap_or_else(|| unreachable!());
                }
                done => return done,
            }
        }
        builder.send().await
    }
}

/// [`SendRetrying`] for a request built anew for each try (a multipart form is not copied).
pub(crate) async fn send_rebuilt(
    build: impl Fn() -> reqwest::RequestBuilder,
) -> Result<reqwest::Response, reqwest::Error> {
    for pause in CONNECT_RETRIES {
        let sent = std::time::Instant::now();
        match build().send().await {
            Err(e) if again_after(&e, sent.elapsed()) => tokio::time::sleep(pause).await,
            done => return done,
        }
    }
    build().send().await
}

/// HTTP transport error.
#[derive(Debug, thiserror::Error)]
pub enum WebError {
    #[error("network: {0}")]
    Http(#[source] reqwest::Error),
    #[error("session expired: please sign in again")]
    Unauthorized,
    #[error("the Telemost page has no {0} parameter")]
    MissingParam(&'static str),
    #[error("bad server response: {0}")]
    BadResponse(String),
    /// An API call answered 404 with no JSON: `get_users_data` does so when it knows none of
    /// the people asked about.
    #[error("{method}: not found (HTTP 404)")]
    NotFound { method: String },
    /// The RPC answered with a body that was not JSON.
    #[error("bad server response: {method}: HTTP {status}, not JSON")]
    InvalidRpcBody { method: String, status: StatusCode },
    /// A gateway or server error (5xx): Telemost is overloaded or restarting.
    #[error("{method}: Telemost is not responding (HTTP {status})")]
    Unavailable { method: String, status: u16 },
    /// Telemost says there are too many requests (429), and for how long to wait, when it says.
    #[error("{method}: too many requests to Telemost")]
    TooMany { method: String, wait: Option<Duration> },
    /// Telemost did not take the CSRF token of a call asked once ([`WebClient::rpc_unrepeated`]):
    /// the next call fetches another.
    #[error("{method}: Telemost did not take the token of the request")]
    StaleToken { method: String },
    #[error("JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("{0}")]
    Net(#[from] crate::net::NetError),
    /// The file is larger than the caller takes.
    #[error("the file is larger than {} KB", .0 / 1024)]
    TooLarge(u64),
    /// A download got no data for [`STALL_TIMEOUT`].
    #[error("the download stalled")]
    Stalled,
    #[error("could not write the file: {0}")]
    Write(#[from] std::io::Error),
    #[error("could not read the file: {0}")]
    Read(std::io::Error),
    #[error("disk upload: the file changed")]
    FileChanged,
    /// An upload address points outside the approved Disk hosts.
    #[error("the upload address is outside Yandex Disk")]
    BadDiskAddress,
    /// Yandex Disk has no room left for a file sent through it (`507`, and `403` as the web
    /// client takes it).
    #[error("there is no room left on Yandex Disk")]
    DiskFull,
    /// The file is larger than Yandex Disk takes (`413`).
    #[error("the file is larger than Yandex Disk takes")]
    DiskTooLarge,
    /// Not a file id that [`valid_file_id`] lets into an address.
    #[error("bad file identifier")]
    BadFileId,
    /// Not a chat or message id that may be in the address of an upload.
    #[error("bad chat identifier")]
    BadChatId,
    /// The file has no bytes in the range asked for: it is shorter (`416`). Its size, when the
    /// storage says it.
    #[error("the file has no such bytes")]
    OutOfRange(Option<u64>),
}

impl WebError {
    /// Whether a transfer that ended with it may go on from where it stopped: the network or the storage
    /// broke it off.
    fn breaks_off(&self) -> bool {
        matches!(
            self,
            WebError::Http(_) | WebError::Stalled | WebError::Unavailable { .. }
        )
    }
}

// Upload addresses can contain chat ids or grant access to the user's Disk.
impl From<reqwest::Error> for WebError {
    fn from(error: reqwest::Error) -> Self {
        Self::Http(error.without_url())
    }
}

fn check_server(method: &str, status: StatusCode) -> Result<(), WebError> {
    if status.is_server_error() {
        return Err(WebError::Unavailable {
            method: method.to_owned(),
            status: status.as_u16(),
        });
    }
    Ok(())
}

impl WebError {
    /// Whether trying again soon may help: a timeout, no connection or a 5xx answer. Not "too many
    /// requests": another one right away makes it worse.
    pub fn is_transient(&self) -> bool {
        match self {
            WebError::Unavailable { .. } | WebError::Stalled => true,
            WebError::Http(e) => e.is_timeout() || e.is_connect(),
            _ => false,
        }
    }
}

// Limit the bytes read before decoding, including answers without Content-Length.
const PAGE_LIMIT: u64 = 2 * 1024 * 1024;
const TOKEN_LIMIT: u64 = 64 * 1024;
const UPLOAD_LIMIT: u64 = 1024 * 1024;
const RPC_LIMIT: u64 = 16 * 1024 * 1024;

/// How long one API call may take before it counts as failed.
const RPC_TIMEOUT: Duration = Duration::from_secs(20);

/// How long opening a connection may take.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// How long one step of loading the page may take.
const PAGE_TIMEOUT: Duration = Duration::from_secs(30);

/// How long a file transfer may wait for the response or for the next piece of the file.
const STALL_TIMEOUT: Duration = Duration::from_secs(30);

/// The slowest transfer still waited for, in bytes per second (see [`transfer_timeout`]).
const SLOWEST_TRANSFER: u64 = 32 * 1024;

/// The longest time limit of a transfer.
const MAX_TRANSFER_TIME: Duration = Duration::from_secs(2 * 3600);

/// The time limit of a transfer of `bytes`: a minute plus the time it takes at 32 KB/s, at most
/// two hours. A transfer that stops altogether fails sooner, after [`STALL_TIMEOUT`].
pub fn transfer_timeout(bytes: u64) -> Duration {
    Duration::from_secs(60 + bytes / SLOWEST_TRANSFER).min(MAX_TRANSFER_TIME)
}

/// How long Mostik waits for Yandex Disk to take in a file it has got whole, how often it asks,
/// and the pauses before an upload broken off goes on from where the Disk got to, one per try:
/// growing, so that a minute without a network does not use them all up (#65).
/// `stall` is how long a `PUT` may go without a byte taken before it counts as broken off and
/// goes on like one: shorter than the minute after which the app gives up on a silent upload
/// (`UPLOAD_STALL`), which a connection that died mid-file would otherwise reach first.
/// `answer` is the same once the whole body is handed over: its end may still be in the buffers of a
/// slow line. Shorter than the app's own wait for that (`UPLOAD_ANSWER`).
#[derive(Debug, Clone, Copy)]
struct DiskTiming {
    processing: Duration,
    poll: Duration,
    resume_pauses: &'static [Duration],
    stall: Duration,
    answer: Duration,
}

const DISK_TIMING: DiskTiming = DiskTiming {
    processing: Duration::from_secs(20 * 60),
    poll: Duration::from_secs(5),
    // Two and a half minutes in all; a try that got further starts them again.
    resume_pauses: &[
        Duration::from_secs(2),
        Duration::from_secs(4),
        Duration::from_secs(8),
        Duration::from_secs(15),
        Duration::from_secs(30),
        Duration::from_secs(30),
        Duration::from_secs(30),
        Duration::from_secs(30),
    ],
    stall: Duration::from_secs(40),
    answer: Duration::from_secs(120),
};

/// Pauses before the repeats of a reading call that failed for a transient reason.
const READ_RETRIES: [Duration; 2] = [Duration::from_millis(500), Duration::from_millis(1500)];

/// Until when Telemost asked for no more requests. Of the process, not of a client: each connection
/// has a client of its own.
static THROTTLED: Mutex<Option<Instant>> = Mutex::new(None);

/// What is done when Telemost asks for no more requests (see [`on_throttled`]).
static ON_THROTTLED: OnceLock<Box<dyn Fn(Duration) + Send + Sync>> = OnceLock::new();

/// `f` is called with how long Telemost wants no more requests, each time it says so; set once.
pub fn on_throttled(f: impl Fn(Duration) + Send + Sync + 'static) {
    let _ = ON_THROTTLED.set(Box::new(f));
}

/// How long requests that can wait are held back when Telemost refused one and did not say.
const THROTTLED_FOR: Duration = Duration::from_secs(60);

/// The longest wait a server may ask for that is believed.
const MAX_RETRY_AFTER: Duration = Duration::from_secs(6 * 3600);

/// How long `Retry-After` says to wait, when it is there and in seconds (not a date).
fn retry_after(headers: &HeaderMap) -> Option<Duration> {
    let seconds = headers
        .get(reqwest::header::RETRY_AFTER)?
        .to_str()
        .ok()?
        .trim()
        .parse()
        .ok()?;
    Some(Duration::from_secs(seconds).min(MAX_RETRY_AFTER))
}

/// Whether an API method only reads, so it is safe to repeat. A write (send, create, leave)
/// is never repeated on its own: the first attempt may have gone through.
fn reads_only(method: &str) -> bool {
    method.starts_with("get_") || method == "search" || method.ends_with("_suggest")
}

/// User parameters from the `globalParams` of the web client page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageParams {
    pub puid: String,
    pub service_id: Option<String>,
    pub logged_in: bool,
    /// The organization's flag `enableDelayedMessages`: Telemost schedules messages ("Send
    /// later"). `None` when the page does not say.
    pub scheduling: Option<bool>,
    pub stickers: mostik_core::stickers::StickerSettings,
}

/// The raw scalar, including any quotes, up to the next field or end of the object.
fn find_param<'a>(html: &'a str, key: &str) -> Option<&'a str> {
    let (_, rest) = html.split_once(&format!("\"{key}\":"))?;
    Some(rest[..rest.find([',', '}'])?].trim())
}

fn unquote(value: &str) -> Option<&str> {
    if let Some(quoted) = value.strip_prefix('"') {
        quoted.strip_suffix('"')
    } else {
        Some(value)
    }
}

/// Reads the user parameters from the web client page.
fn parse_page_params(html: &str) -> Result<PageParams, WebError> {
    let puid = find_param(html, "puid")
        .and_then(unquote)
        .filter(|p| !p.is_empty() && p.len() <= 20 && p.bytes().all(|b| b.is_ascii_digit()))
        .ok_or(WebError::MissingParam("puid"))?;
    let logged_in = match find_param(html, "loggedIn") {
        Some("true") => true,
        Some("false") => false,
        _ => return Err(WebError::MissingParam("loggedIn")),
    };
    let service_id = match find_param(html, "serviceId") {
        None | Some("null" | "\"\"") => None,
        Some(raw) => Some(
            unquote(raw)
                .filter(|s| {
                    !s.is_empty()
                        && s.len() <= 64
                        && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
                })
                .ok_or(WebError::MissingParam("serviceId"))?
                .to_owned(),
        ),
    };
    let flags = page_flags(html);
    let override_ids = flag_values(&flags, "sticker_packs")
        .filter_map(Value::as_str)
        .find(|s| !s.trim().is_empty())
        .and_then(|s| crate::stickers::ids(s.split(',').map(str::trim)));
    Ok(PageParams {
        puid: puid.to_owned(),
        service_id,
        logged_in,
        scheduling: page_flag(&flags, "enableDelayedMessages"),
        stickers: mostik_core::stickers::StickerSettings {
            disabled: page_flag(&flags, "disableStikers") == Some(true),
            hide_recent: page_flag(&flags, "disableRecentStickersAndEmoji") == Some(true),
            override_ids,
            ..Default::default()
        },
    })
}

/// Parse the page flags once, before looking up boolean and string settings.
fn page_flags(html: &str) -> Value {
    html.match_indices("\"flags\":")
        .find_map(|(at, field)| {
            let value = serde_json::Deserializer::from_str(&html[at + field.len()..])
                .into_iter::<Value>()
                .next()?
                .ok()?;
            FLAG_LAYERS.iter().any(|l| value.get(l).is_some()).then_some(value)
        })
        .unwrap_or_default()
}

/// The web client's precedence, highest first.
const FLAG_LAYERS: [&str; 3] = ["runtime", "experiments", "base"];

fn flag_values<'a>(flags: &'a Value, key: &'a str) -> impl Iterator<Item = &'a Value> {
    FLAG_LAYERS
        .into_iter()
        .filter_map(move |layer| flags.get(layer)?.get(key))
}

fn page_flag(flags: &Value, key: &str) -> Option<bool> {
    flag_values(flags, key).find_map(|v| match v {
        Value::Bool(on) => Some(*on),
        Value::String(s) if s == "1" => Some(true),
        Value::String(s) if s == "0" => Some(false),
        _ => None,
    })
}

/// Extracts the CSRF token from the `/csrf-token/` response; accepts several layouts.
fn parse_csrf(body: &str) -> Option<String> {
    if let Ok(v) = serde_json::from_str::<Value>(body) {
        for key in ["token", "csrf_token", "csrf", "csrfToken"] {
            if let Some(t) = v.get(key).and_then(Value::as_str) {
                return Some(t.to_owned());
            }
            if let Some(t) = v.get("data").and_then(|d| d.get(key)).and_then(Value::as_str) {
                return Some(t.to_owned());
            }
        }
        return v.as_str().map(str::to_owned);
    }
    let t = body.trim();
    (!t.is_empty() && !t.contains(char::is_whitespace) && t.len() < 512).then(|| t.to_owned())
}

/// HTTP client with the session cookies, CSRF token and page parameters.
pub struct WebClient {
    /// Page and file redirects are handled explicitly. No other request follows a redirect.
    http: reqwest::Client,
    jar: CookieJar,
    user_agent: String,
    /// Shared by all `clone_light` copies, so a refreshed token reaches every one of them.
    csrf: Arc<Mutex<Option<String>>>,
    pub page: Option<PageParams>,
    /// Status, host and path of every response of the last `load_page`, for the probe.
    pub page_hops: Vec<String>,
}

/// Redirects `load_page` follows before giving up: Telemost sends to `cookier.360.yandex.ru` and
/// back, Yandex ID may add a hop or two to refresh the session.
const PAGE_REDIRECTS: usize = 8;

impl WebClient {
    pub fn new(jar: CookieJar, user_agent: String) -> Result<Self, WebError> {
        Self::with_http(jar, user_agent, crate::endpoints::http_builder())
    }

    fn with_http(jar: CookieJar, user_agent: String, builder: reqwest::ClientBuilder) -> Result<Self, WebError> {
        let http = builder
            .tls_backend_preconfigured(crate::net::http_tls()?)
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(RPC_TIMEOUT)
            .build()?;
        Ok(Self {
            http,
            jar,
            user_agent,
            csrf: Arc::default(),
            page: None,
            page_hops: Vec::new(),
        })
    }

    /// Copy of the client for parallel requests: shared connection pool, CSRF and page parameters.
    pub fn clone_light(&self) -> Self {
        Self {
            http: self.http.clone(),
            jar: self.jar.clone(),
            user_agent: self.user_agent.clone(),
            csrf: self.csrf.clone(),
            page: self.page.clone(),
            page_hops: Vec::new(),
        }
    }

    pub fn jar(&self) -> &CookieJar {
        &self.jar
    }

    fn headers(&self, host: &str, path: &str) -> HeaderMap {
        let mut h = self.anonymous_headers();
        if let Ok(v) = HeaderValue::from_str(&self.jar.header_for(host, path)) {
            h.insert(COOKIE, v);
        }
        h
    }

    /// Loads the web client page and takes `puid` and `serviceId` from it. Redirects are
    /// followed here, with the cookies they set going into the jar: Telemost sends a session
    /// without a fresh `yandex360session` to `cookier.360.yandex.ru` and back, and replaying the
    /// old cookies would loop. The caller saves the jar if it changed.
    pub async fn load_page(&mut self) -> Result<PageParams, WebError> {
        let mut url =
            reqwest::Url::parse(&format!("{}/", web_origin())).map_err(|e| WebError::BadResponse(e.to_string()))?;
        self.page_hops.clear();
        for _ in 0..=PAGE_REDIRECTS {
            let host = url.host_str().unwrap_or_default().to_owned();
            let resp = self
                .http
                .get(url.clone())
                .headers(self.headers(&host, url.path()))
                .timeout(PAGE_TIMEOUT)
                .send_retrying()
                .await?;
            let status = resp.status();
            self.page_hops.push(format!("{} {host}{}", status.as_u16(), url.path()));
            for header in resp.headers().get_all(SET_COOKIE) {
                if let Ok(header) = header.to_str() {
                    self.jar.set_cookie(&host, url.path(), header);
                }
            }
            if status.is_redirection() {
                url = redirect_target(&url, resp.headers())?;
                continue;
            }
            let params = page_answer(resp).await?;
            self.page = Some(params.clone());
            return Ok(params);
        }
        Err(WebError::BadResponse("page: too many redirects".into()))
    }

    /// CSRF token for write requests; fetched once and cached until the server rejects it.
    async fn csrf_token(&self) -> Result<String, WebError> {
        if let Some(t) = self.known_token() {
            return Ok(t);
        }
        let resp = self
            .http
            .post(service_url(CSRF_URL).as_ref())
            .headers(self.headers(service_host("messenger.360.yandex.ru"), "/csrf-token/"))
            .send_retrying()
            .await?;
        let status = resp.status();
        let wait = retry_after(resp.headers());
        if status.as_u16() == 401 || status.as_u16() == 403 {
            return Err(WebError::Unauthorized);
        }
        if status == StatusCode::TOO_MANY_REQUESTS {
            return Err(Self::too_many("csrf", wait));
        }
        check_server("csrf", status)?;
        // The body of an error page is no token, whatever it reads as.
        if !status.is_success() {
            return Err(WebError::BadResponse(format!("csrf: HTTP {status}")));
        }
        let body = response_text(resp, TOKEN_LIMIT).await?;
        let token = parse_csrf(&body).ok_or_else(|| WebError::BadResponse(format!("csrf: HTTP {status}")))?;
        if let Ok(mut c) = self.csrf.lock() {
            *c = Some(token.clone());
        }
        Ok(token)
    }

    fn known_token(&self) -> Option<String> {
        self.csrf.lock().ok().and_then(|c| c.clone())
    }

    /// Whether the next write request has a token without asking for one.
    pub fn has_token(&self) -> bool {
        self.known_token().is_some()
    }

    /// Asks for the CSRF token when there is none: one request. For calls that are counted, so this
    /// one is too (see [`WebClient::rpc_unrepeated`]).
    pub async fn fetch_token(&self) -> Result<(), WebError> {
        self.csrf_token().await.map(drop)
    }

    /// Notes that Telemost says there are too many requests.
    fn too_many(method: &str, wait: Option<Duration>) -> WebError {
        let until = Instant::now() + wait.unwrap_or(THROTTLED_FOR);
        if let Ok(mut t) = THROTTLED.lock() {
            *t = Some(t.map_or(until, |t| t.max(until)));
        }
        if let (Some(f), Some(left)) = (ON_THROTTLED.get(), Self::throttled()) {
            f(left);
        }
        WebError::TooMany {
            method: method.to_owned(),
            wait,
        }
    }

    /// For how long yet Telemost wants no requests that can wait: it refused one, whoever asked, on
    /// this connection or one before it.
    pub fn throttled() -> Option<Duration> {
        let until = (*THROTTLED.lock().ok()?)?;
        until.checked_duration_since(Instant::now()).filter(|d| !d.is_zero())
    }

    /// Forgets a token the server rejected, unless another request has already replaced it.
    fn invalidate_csrf(&self, rejected: &str) {
        if let Ok(mut c) = self.csrf.lock()
            && c.as_deref() == Some(rejected)
        {
            *c = None;
        }
    }

    /// A file or preview of the Messenger storage, whole, with its `Content-Type`. A file larger
    /// than `limit` bytes is refused.
    pub async fn fetch_file(
        &self,
        file_id: &str,
        size: Option<&str>,
        limit: u64,
    ) -> Result<(Vec<u8>, String), WebError> {
        self.fetch(file_url(file_id, size)?, limit, STALL_TIMEOUT).await
    }

    /// Writes a file of the Messenger storage into `out` as it arrives. A file larger than `limit`
    /// bytes is refused, or stopped once that much has come. One the storage breaks off goes on from
    /// there: it does so to some of the files saved at once. Returns the number of bytes written.
    pub async fn download(
        &self,
        file_id: &str,
        out: &mut (impl AsyncWrite + Unpin),
        limit: u64,
    ) -> Result<u64, WebError> {
        let saved = self.save(file_url(file_id, None)?, out, limit, STALL_TIMEOUT, RESUME_PAUSE);
        // Of all its parts together.
        let got = tokio::time::timeout(transfer_timeout(limit), saved)
            .await
            .map_err(|_| WebError::Stalled)??;
        out.flush().await?;
        Ok(got)
    }

    /// [`WebClient::download`] from `url`, with the given wait for data and pause before going on.
    async fn save(
        &self,
        url: reqwest::Url,
        out: &mut (impl AsyncWrite + Unpin),
        limit: u64,
        stall: Duration,
        pause: Duration,
    ) -> Result<u64, WebError> {
        let (mut got, mut total, mut tries) = (0, None, 0);
        // The last part that brought something came in full: the file may end there.
        let mut whole_part = false;
        loop {
            let before = got;
            let ended = self.save_from(&url, out, limit, stall, (&mut got, &mut total)).await;
            if got > before {
                tries = 0;
                whole_part = matches!(ended, Ok(false));
            }
            let why = match ended {
                Ok(true) if total.is_none_or(|t| got >= t) => return Ok(got),
                // Nothing after its last byte, its size not said before.
                Err(WebError::OutOfRange(size))
                    if got > 0 && total.is_none() && size.map_or(whole_part, |s| s == got) =>
                {
                    return Ok(got);
                }
                // Not whole: to the user, the transfer has stopped halfway. Nor is it by an answer after this one.
                Err(WebError::OutOfRange(_)) => {
                    whole_part = false;
                    WebError::Stalled
                }
                Ok(_) => WebError::Stalled,
                Err(WebError::BadResponse(why)) if why == ENDED_EARLY => WebError::Stalled,
                Err(e) => e,
            };
            // With nothing of the file yet, it is the first request that failed: the user hears of it at once.
            if got == 0 || tries == RESUMES || !why.breaks_off() {
                return Err(why);
            }
            tokio::time::sleep(pause * 2u32.pow(tries)).await;
            tries += 1;
        }
    }

    /// The rest of the file at `url`, from byte `got` on, into `out`: `got` tells how much of it is there,
    /// `total` its size once known. Returns whether that is all: after a part of a file of unknown size there
    /// may be more.
    async fn save_from(
        &self,
        url: &reqwest::Url,
        out: &mut (impl AsyncWrite + Unpin),
        limit: u64,
        stall: Duration,
        (got, total): (&mut u64, &mut Option<u64>),
    ) -> Result<bool, WebError> {
        let range = (*got > 0).then_some(ByteRange::From { from: *got, to: None });
        let download = self.open_range(url.clone(), limit, stall, range).await?;
        let mut part = FilePart::new(download, range)?;
        // Not where the file stopped, or not the same file.
        if part.first != *got || (total.is_some() && part.total.is_some() && part.total != *total) {
            return Err(WebError::BadResponse("file: another range came".into()));
        }
        *total = total.or(part.total);
        while let Some(chunk) = part.next().await? {
            out.write_all(&chunk).await?;
            *got += chunk.len() as u64;
        }
        Ok(total.is_some() || part.download.part.is_none())
    }

    /// [`WebClient::fetch_file`] from `url`, with the given wait for data.
    async fn fetch(&self, url: reqwest::Url, limit: u64, stall: Duration) -> Result<(Vec<u8>, String), WebError> {
        let mut download = self.open(url, limit, stall).await?;
        let mut bytes = Vec::with_capacity(download.expected as usize);
        while let Some(chunk) = download.next().await? {
            let needed = bytes.len() + chunk.len();
            if needed > bytes.capacity() {
                let capacity = bytes.capacity().saturating_mul(2).max(needed).min(limit as usize);
                bytes.reserve_exact(capacity - bytes.len());
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok((bytes, download.kind))
    }

    /// Bytes `range` of a file of the Messenger storage (`None`: the whole file) as they come, for a
    /// player that seeks without loading the whole file. A storage that sends the whole file
    /// instead is read past the bytes before the range. A file larger than `limit` bytes in all,
    /// not only in the part, is refused.
    pub async fn file_part(&self, file_id: &str, range: Option<ByteRange>, limit: u64) -> Result<FilePart, WebError> {
        let url = file_url(file_id, None)?;
        let download = self.open_range(url, limit, STALL_TIMEOUT, range).await?;
        FilePart::new(download, range)
    }

    /// Requests a file; refuses it at once when its `Content-Length` is over `limit`.
    async fn open(&self, url: reqwest::Url, limit: u64, stall: Duration) -> Result<Download, WebError> {
        self.open_range(url, limit, stall, None).await
    }

    /// [`WebClient::open`] of the bytes `range` of the file, when given.
    async fn open_range(
        &self,
        mut url: reqwest::Url,
        limit: u64,
        stall: Duration,
        range: Option<ByteRange>,
    ) -> Result<Download, WebError> {
        let deadline = tokio::time::Instant::now() + transfer_timeout(limit);
        let mut redirects = 0;
        let resp = loop {
            let mut headers = self.file_headers(&url);
            if let Some(range) = range
                && let Ok(v) = HeaderValue::from_str(&range.header())
            {
                headers.insert(reqwest::header::RANGE, v);
            }
            let request = self
                .http
                .get(url.clone())
                .headers(headers)
                .timeout(deadline.saturating_duration_since(tokio::time::Instant::now()))
                .send_retrying();
            let resp = tokio::time::timeout(stall, request)
                .await
                .map_err(|_| WebError::Stalled)??;
            if !resp.status().is_redirection() {
                break resp;
            }
            if redirects == 5 {
                return Err(WebError::BadResponse("file: too many redirects".into()));
            }
            url = redirect_target(&url, resp.headers())?;
            redirects += 1;
        };
        let status = resp.status();
        if status.as_u16() == 401 || status.as_u16() == 403 {
            return Err(WebError::Unauthorized);
        }
        if range.is_some() && status == StatusCode::RANGE_NOT_SATISFIABLE {
            let total = resp
                .headers()
                .get(CONTENT_RANGE)
                .and_then(|v| v.to_str().ok())
                .and_then(unsatisfied_size);
            return Err(WebError::OutOfRange(total));
        }
        // A gateway's 5xx is a moment's: the caller may ask again.
        check_server("file", status)?;
        if !status.is_success() {
            return Err(WebError::BadResponse(format!("file: HTTP {status}")));
        }
        Download::new(resp, limit, stall)
    }

    /// Only the files host gets cookies. Redirects to storage use the signed URL alone.
    fn file_headers(&self, url: &reqwest::Url) -> HeaderMap {
        let sends_cookies = if stand_origin().is_some() {
            url.scheme() == "http" && is_stand_url(url)
        } else {
            url.host_str() == Some(FILES_HOST)
        };
        if sends_cookies {
            self.headers(service_host(FILES_HOST), url.path())
        } else {
            self.anonymous_headers()
        }
    }

    /// File upload: `POST media_upload/{chatId}/{messageId}/{filename}`, the body is the file bytes.
    /// `message_id` is the UUID of the future message (also its `PayloadId`). Returns the `file_id`
    /// of the uploaded file (`Id2` in [`crate::wire::file_info`]).
    pub async fn upload_file(
        &mut self,
        chat_id: &str,
        message_id: &str,
        filename: &str,
        content_type: &str,
        bytes: bytes::Bytes,
    ) -> Result<String, WebError> {
        self.upload_file_with_progress(chat_id, message_id, filename, content_type, bytes, Arc::new(|_| {}))
            .await
    }

    /// [`WebClient::upload_file`] that tells `progress` how many bytes of the file have gone, as
    /// they go; a repeat after a stale CSRF token starts from 0 again.
    pub async fn upload_file_with_progress(
        &mut self,
        chat_id: &str,
        message_id: &str,
        filename: &str,
        content_type: &str,
        bytes: bytes::Bytes,
        progress: Arc<dyn Fn(u64) + Send + Sync>,
    ) -> Result<String, WebError> {
        let url = media_upload_url(chat_id, message_id, filename)?;
        self.upload_to(url, content_type, bytes, progress).await
    }

    /// A voice message's Ogg Opus file: `POST voice_upload/{chatId}?recognized=false`, as the web client
    /// sends one its own speech recognition did not read, so that Telemost makes the text. Returns the
    /// `file_id` for `Voice.FileInfo`.
    pub async fn upload_voice(&mut self, chat_id: &str, ogg: bytes::Bytes) -> Result<String, WebError> {
        let url = voice_upload_url(chat_id)?;
        self.upload_to(url, VOICE_TYPE, ogg, Arc::new(|_| {})).await
    }

    /// Uploads `bytes` to the Messenger storage at `url`, with the session's cookies and CSRF token.
    async fn upload_to(
        &mut self,
        url: reqwest::Url,
        content_type: &str,
        bytes: bytes::Bytes,
        progress: Arc<dyn Fn(u64) + Send + Sync>,
    ) -> Result<String, WebError> {
        let mut retried = false;
        let (status, body) = loop {
            let csrf = self.csrf_token().await?;
            let mut headers = self.headers(service_host(FILES_HOST), url.path());
            if let Ok(v) = HeaderValue::from_str(&csrf) {
                headers.insert("X-CSRF-TOKEN", v);
            }
            if let Ok(v) = HeaderValue::from_str(content_type) {
                headers.insert(reqwest::header::CONTENT_TYPE, v);
            }
            let body = UploadBody {
                bytes: bytes.clone(),
                sent: 0,
                progress: progress.clone(),
            };
            let resp = self
                .http
                .post(url.clone())
                .headers(headers)
                .body(reqwest::Body::wrap(body))
                .timeout(transfer_timeout(bytes.len() as u64))
                .send_retrying()
                .await?;
            let status = resp.status();
            let body = response_text(resp, UPLOAD_LIMIT).await?;
            if crate::diag::traffic_logging() {
                let logged = serde_json::from_str::<Value>(&body).unwrap_or_else(|_| Value::String(body.clone()));
                crate::diag::traffic_log(serde_json::json!({
                    "dir": "in", "via": "http", "upload": url.as_str(), "status": status.as_u16(), "body": logged
                }));
            }
            // A 403 usually means a stale CSRF token: retry once with a fresh one.
            if status == StatusCode::FORBIDDEN && !retried {
                self.invalidate_csrf(&csrf);
                retried = true;
                continue;
            }
            break (status, body);
        };
        if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
            return Err(WebError::Unauthorized);
        }
        check_server("upload", status)?;
        let v: Value =
            serde_json::from_str(&body).map_err(|_| WebError::BadResponse(format!("upload: HTTP {status}")))?;
        if !status.is_success() {
            return Err(WebError::BadResponse(format!(
                "upload: HTTP {status} {}",
                v.pointer("/data/code").and_then(Value::as_str).unwrap_or("")
            )));
        }
        v.get("data")
            .unwrap_or(&v)
            .get("file_id")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| WebError::BadResponse("Telemost did not return file_id".into()))
    }

    /// Where on the user's Yandex Disk a file goes that is too large for the Messenger storage
    /// (`upload_to_disk`, as the web client does it): an address that takes the file without
    /// cookies. `name` and `size` are the file's, `chat_id` is the chat it is sent to; a `video`
    /// gets a preview from its first frame.
    pub async fn disk_upload_url(
        &mut self,
        chat_id: &str,
        name: &str,
        size: u64,
        video: bool,
    ) -> Result<String, WebError> {
        let mut file = serde_json::json!({
            "name": name, "upload_id": crate::wire::request_id(), "size": size, "chat_id": chat_id
        });
        if video {
            file["preview_timecode"] = 0.into();
        }
        let v = self.rpc(UPLOAD_TO_DISK, serde_json::json!({ "files": [file] })).await?;
        if let Some(refused) = disk_refusal(&v) {
            return Err(refused);
        }
        let url = v
            .pointer("/data/files/0/upload_url")
            .and_then(Value::as_str)
            .ok_or_else(|| WebError::BadResponse(format!("upload_to_disk: no upload address {}", error_code(&v))))?;
        check_disk_address(url)?;
        Ok(url.to_owned())
    }

    /// Puts a file of `size` bytes to `url` from [`WebClient::disk_upload_url`], telling
    /// `progress` how many bytes the Disk has, and waits while Yandex Disk takes it in. An upload
    /// broken off goes on from where the Disk got to, with growing pauses. With `resume` the
    /// address was used before (a retry of the sending): the Disk is asked first how much it has.
    /// Returns the file's place on the Disk (`Location`) for [`WebClient::add_disk_file`].
    pub async fn disk_put(
        &self,
        url: &str,
        file: &DiskFile,
        size: u64,
        resume: bool,
        progress: Arc<dyn Fn(u64) + Send + Sync>,
    ) -> Result<String, WebError> {
        check_disk_address(url)?;
        self.disk_put_timed(url, file, size, resume, progress, DISK_TIMING)
            .await
    }

    async fn disk_put_timed(
        &self,
        url: &str,
        file: &DiskFile,
        size: u64,
        resume: bool,
        progress: Arc<dyn Fn(u64) + Send + Sync>,
        timing: DiskTiming,
    ) -> Result<String, WebError> {
        if size == 0 {
            return Err(WebError::BadResponse("disk upload: the file is empty".into()));
        }
        // `None`: how much the Disk has is to be asked before going on.
        let mut from = (!resume).then_some(0);
        let mut failures = 0;
        // How far the Disk had got at the last failure: a try that got further is not counted.
        let mut reached = 0;
        // How far the Disk is known to have got.
        let mut known = 0;
        // Where the body of the `PUT` going on is, and when it last moved (ms since `start`).
        let start = tokio::time::Instant::now();
        let (body_at, moved) = (Arc::new(AtomicU64::new(0)), Arc::new(AtomicU64::new(0)));
        let watched: Arc<dyn Fn(u64) + Send + Sync> = {
            let (body_at, moved, progress) = (body_at.clone(), moved.clone(), progress.clone());
            Arc::new(move |sent| {
                body_at.store(sent, Ordering::SeqCst);
                moved.store(start.elapsed().as_millis() as u64, Ordering::SeqCst);
                progress(sent);
            })
        };
        loop {
            file.check(size).await?;
            let step = match from {
                None => self.disk_offset_checked(url).await.map(|got| {
                    let got = got.min(size);
                    progress(got);
                    known = got;
                    if got > reached {
                        (reached, failures) = (got, 0);
                    }
                    from = Some(got);
                    None
                }),
                Some(at) if at < size => {
                    known = at;
                    body_at.store(at, Ordering::SeqCst);
                    moved.store(start.elapsed().as_millis() as u64, Ordering::SeqCst);
                    // A body that stops before its end is a break, not an upload to wait for; so is one with no
                    // answer long after it: the Disk tells how much of it came.
                    let stalled = async {
                        loop {
                            tokio::time::sleep(timing.stall / 10).await;
                            let still =
                                (start.elapsed().as_millis() as u64).saturating_sub(moved.load(Ordering::SeqCst));
                            let handed_over = body_at.load(Ordering::SeqCst) >= size;
                            let limit = if handed_over { timing.answer } else { timing.stall };
                            if still >= limit.as_millis() as u64 {
                                break;
                            }
                        }
                    };
                    tokio::select! {
                        answer = self.disk_put_part(url, file, size, at, watched.clone()) => answer.map(Some),
                        () = stalled => Err(WebError::Stalled),
                    }
                }
                Some(_) => Ok(Some(DiskAnswer::Processing)),
            };
            match step {
                Ok(None) => {}
                Ok(Some(answer)) => {
                    file.check(size).await?;
                    return match answer {
                        DiskAnswer::Done(location) => Ok(location),
                        DiskAnswer::Processing => self.disk_wait(url, size, &progress, timing).await,
                    };
                }
                Err(e) if disk_retry(&e) && failures < timing.resume_pauses.len() => {
                    // A sign of life for the caller, whose watch for a silent upload would end it
                    // while the tries wait: a pause and one try take less than its minute.
                    progress(known);
                    tokio::time::sleep(timing.resume_pauses[failures]).await;
                    failures += 1;
                    from = None;
                }
                Err(e) => return Err(e),
            }
        }
    }

    /// One `PUT` of the file from byte `from` to its end, with its `Content-Range`.
    async fn disk_put_part(
        &self,
        url: &str,
        file: &DiskFile,
        size: u64,
        from: u64,
        progress: Arc<dyn Fn(u64) + Send + Sync>,
    ) -> Result<DiskAnswer, WebError> {
        let body = match file {
            DiskFile::Memory(bytes) => reqwest::Body::wrap(UploadBody {
                bytes: bytes.slice(from as usize..),
                sent: 0,
                progress: Arc::new(move |sent| progress(from + sent)),
            }),
            DiskFile::Open { file, cursor, .. } => reqwest::Body::wrap(FileBody {
                file: file.clone(),
                cursor: cursor.clone(),
                reading: None,
                left: size - from,
                sent: from,
                progress,
            }),
        };
        let mut headers = self.anonymous_headers();
        if let Ok(range) = HeaderValue::from_str(&format!("bytes {from}-{}/{size}", size - 1)) {
            headers.insert(CONTENT_RANGE, range);
        }
        let resp = self
            .http
            .put(url)
            .headers(headers)
            .body(body)
            .timeout(transfer_timeout(size - from))
            .send_retrying()
            .await
            .map_err(reqwest::Error::without_url)?;
        disk_logged(resp.status(), "put");
        disk_answer(resp.status(), resp.headers())
    }

    /// How many bytes of the file Yandex Disk has got at `url`: `Content-Length` of a `HEAD`.
    /// Asked once, with no tries again: also tells whether an old address still answers.
    pub async fn disk_offset(&self, url: &str) -> Result<u64, WebError> {
        check_disk_address(url)?;
        self.disk_offset_checked(url).await
    }

    async fn disk_offset_checked(&self, url: &str) -> Result<u64, WebError> {
        let resp = self
            .http
            .head(url)
            .headers(self.anonymous_headers())
            .timeout(RPC_TIMEOUT)
            .send_retrying()
            .await
            .map_err(reqwest::Error::without_url)?;
        let status = resp.status();
        disk_logged(status, "head");
        if !status.is_success() {
            return Err(disk_error(status));
        }
        Ok(resp
            .headers()
            .get(CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse().ok())
            .unwrap_or(0))
    }

    /// Asks with an empty `PUT` until Yandex Disk has taken in the whole file (`201`), every
    /// `timing.poll`, for `timing.processing` at most. Each ask tells `progress` that the upload
    /// is alive.
    async fn disk_wait(
        &self,
        url: &str,
        size: u64,
        progress: &Arc<dyn Fn(u64) + Send + Sync>,
        timing: DiskTiming,
    ) -> Result<String, WebError> {
        let deadline = tokio::time::Instant::now() + timing.processing;
        loop {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            if left.is_zero() {
                return Err(WebError::BadResponse(
                    "Yandex Disk did not take in the file in time".into(),
                ));
            }
            let asked = self
                .http
                .put(url)
                .headers(self.anonymous_headers())
                .body(Vec::new())
                .timeout(left.min(RPC_TIMEOUT))
                .send_retrying()
                .await
                .map_err(|e| WebError::from(e.without_url()))
                .and_then(|resp| {
                    disk_logged(resp.status(), "wait");
                    disk_answer(resp.status(), resp.headers())
                });
            match asked {
                Ok(DiskAnswer::Done(location)) => return Ok(location),
                Ok(DiskAnswer::Processing) => {}
                Err(e) if disk_retry(&e) => {}
                Err(e) => return Err(e),
            }
            progress(size);
            tokio::time::sleep(timing.poll.min(left)).await;
        }
    }

    /// Headers for storage requests where the address alone grants access.
    fn anonymous_headers(&self) -> HeaderMap {
        let mut h = HeaderMap::new();
        if let Ok(v) = HeaderValue::from_str(&self.user_agent) {
            h.insert(USER_AGENT, v);
        }
        h.insert(ORIGIN, HeaderValue::from_static(web_origin()));
        h.insert(
            REFERER,
            HeaderValue::from_str(&format!("{}/", web_origin())).expect("valid web origin"),
        );
        h
    }

    /// Adds a file put on Yandex Disk (`Location` from [`WebClient::disk_put`]) to chat `chat_id`
    /// (`add_files`). Returns its `file_id` for the message, as [`WebClient::upload_file`] does.
    pub async fn add_disk_file(&mut self, chat_id: &str, location: &str) -> Result<String, WebError> {
        let v = self
            .rpc(
                "add_files",
                serde_json::json!({ "chat_id": chat_id, "files": [{ "location": location }] }),
            )
            .await?;
        v.pointer("/data/files/0/id")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| WebError::BadResponse(format!("add_files: no file {}", error_code(&v))))
    }

    /// One bounded batch. No session cookies or CSRF token go to the public catalogue.
    pub async fn sticker_packs(&self, ids: &[String]) -> Result<Vec<mostik_core::stickers::StickerPack>, WebError> {
        let url = reqwest::Url::parse(&service_url(&format!("https://{FILES_HOST}/stickers/packs")))
            .map_err(|e| WebError::BadResponse(e.to_string()))?;
        self.sticker_batch(url, ids).await
    }

    async fn sticker_batch(
        &self,
        mut url: reqwest::Url,
        ids: &[String],
    ) -> Result<Vec<mostik_core::stickers::StickerPack>, WebError> {
        let invalid = || WebError::BadResponse("invalid sticker catalogue".into());
        if ids.is_empty() || ids.len() > mostik_core::stickers::BATCH {
            return Err(invalid());
        }
        let ids = crate::stickers::ids(ids.iter().map(String::as_str)).ok_or_else(invalid)?;
        for id in &ids {
            url.query_pairs_mut().append_pair("id", id);
        }
        let resp = self
            .http
            .get(url)
            .headers(self.anonymous_headers())
            .timeout(RPC_TIMEOUT)
            .send_retrying()
            .await
            .map_err(reqwest::Error::without_url)?;
        if !resp.status().is_success() {
            return Err(WebError::BadResponse(format!("stickers: HTTP {}", resp.status())));
        }
        let body = response_text(resp, 4 * 1024 * 1024).await?;
        let data = serde_json::from_str(&body).map_err(|_| invalid())?;
        crate::stickers::catalogue(&data, &ids).ok_or_else(invalid)
    }

    /// All the synced settings (`get_buckets` from version 0); [`crate::convert::bucket`] finds
    /// one of them.
    pub async fn buckets(&mut self) -> Result<Value, WebError> {
        self.rpc("get_buckets", serde_json::json!({ "version": 0 })).await
    }

    /// `POST /api/` call in the web client format. Returns the whole response JSON. A reading
    /// call that times out or gets a 5xx answer is repeated twice, after a pause.
    pub async fn rpc(&mut self, method: &str, params: Value) -> Result<Value, WebError> {
        self.rpc_with_status(method, params).await.map(|(_, reply)| reply)
    }

    /// The JSON reply and its HTTP status, including structured refusals to a write on 5xx.
    pub async fn rpc_with_status(&mut self, method: &str, params: Value) -> Result<(StatusCode, Value), WebError> {
        let retries = if reads_only(method) { READ_RETRIES.len() } else { 0 };
        self.rpc_within(method, params, Some(retries)).await
    }

    /// [`WebClient::rpc`] asked once, for calls that are counted: neither a failure nor a token
    /// Telemost did not take is asked again about. One request where there is a token
    /// ([`WebClient::fetch_token`]).
    pub async fn rpc_unrepeated(&mut self, method: &str, params: Value) -> Result<Value, WebError> {
        self.rpc_within(method, params, None).await.map(|(_, reply)| reply)
    }

    /// `retries` repeats of a transient failure; `None`: asked once, whatever the answer.
    async fn rpc_within(
        &mut self,
        method: &str,
        params: Value,
        retries: Option<usize>,
    ) -> Result<(StatusCode, Value), WebError> {
        let request = RpcRequest::new(method, params).form_value()?;
        if crate::diag::traffic_logging() {
            let body = serde_json::from_str::<Value>(&request).unwrap_or_else(|_| Value::String(request.clone()));
            crate::diag::traffic_log(
                serde_json::json!({ "dir": "out", "via": "http", "method": method, "body": body }),
            );
        }
        let mut attempt = 0;
        loop {
            match self.rpc_once(method, &request, attempt, retries.is_some()).await {
                Err(e) if e.is_transient() && attempt < retries.unwrap_or(0) => {
                    tokio::time::sleep(READ_RETRIES[attempt]).await;
                    attempt += 1;
                }
                result => return result,
            }
        }
    }

    /// One attempt of [`WebClient::rpc`]; `attempt` counts the earlier ones. A token not taken is
    /// replaced and the call made again with `renew`.
    async fn rpc_once(
        &mut self,
        method: &str,
        request: &str,
        attempt: usize,
        renew: bool,
    ) -> Result<(StatusCode, Value), WebError> {
        let mut retried = false;
        loop {
            let csrf = match renew {
                true => self.csrf_token().await?,
                // Fetching one is a request of its own, to be counted as one.
                false => self.known_token().ok_or_else(|| WebError::StaleToken {
                    method: method.to_owned(),
                })?,
            };
            let mut headers = self.headers(service_host("messenger.360.yandex.ru"), "/api/");
            if let Ok(v) = HeaderValue::from_str(&csrf) {
                headers.insert("X-CSRF-TOKEN", v);
            }
            headers.insert("X-Request-Attempt", HeaderValue::from(attempt + usize::from(retried)));
            if let Some(id) = self.page.as_ref().and_then(|p| p.service_id.as_deref())
                && let Ok(v) = HeaderValue::from_str(id)
            {
                headers.insert("X-Origin-Service-ID", v);
            }
            let resp = send_rebuilt(|| {
                self.http
                    .post(service_url(API_URL).as_ref())
                    .headers(headers.clone())
                    .multipart(reqwest::multipart::Form::new().text(FORM_FIELD, request.to_owned()))
                    .timeout(RPC_TIMEOUT)
            })
            .await?;
            let status = resp.status();
            let wait = retry_after(resp.headers());
            if status == StatusCode::UNAUTHORIZED {
                return Err(WebError::Unauthorized);
            }
            if status == StatusCode::TOO_MANY_REQUESTS {
                return Err(Self::too_many(method, wait));
            }
            let parsed = rpc_body(method, resp).await;
            // The server rejects a stale CSRF token with a 403 or a `csrf…` error code: retry once with a fresh one.
            if !retried && csrf_rejected(status, parsed.as_ref().ok()) {
                self.invalidate_csrf(&csrf);
                if !renew {
                    return Err(WebError::StaleToken {
                        method: method.to_owned(),
                    });
                }
                retried = true;
                continue;
            }
            return parsed.map(|reply| (status, reply));
        }
    }
}

/// What a URI component keeps as it is: letters, digits and `-_.~()!'`, as `encodeURIComponent`
/// does but for `*`.
const URI_COMPONENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~')
    .remove(b'(')
    .remove(b')')
    .remove(b'!')
    .remove(b'\'');

/// `s` percent-encoded as one URI component: nothing in it can end or split the URL around it.
pub fn encode_uri_component(s: &str) -> String {
    utf8_percent_encode(s, URI_COMPONENT).to_string()
}

/// `s` with its `%XX` escapes decoded. A broken escape stays as it is, and bytes that are not
/// UTF-8 become U+FFFD.
pub fn percent_decode(s: &str) -> String {
    percent_encoding::percent_decode_str(s).decode_utf8_lossy().into_owned()
}

/// Whether `id` may be the `Id2` of a file of the Messenger storage in an address of the files
/// host: path segments (`disk/…`), none of them empty, `.` or `..`, without whitespace, control
/// characters, `\`, `?`, `#` or `%`. Every address of a file takes its id through here, so an id
/// from a message (or from a script in the window) cannot reach another path of the host. The chat
/// in the address of an upload, `0/0/<uuid>`, has the same rules.
pub fn valid_file_id(id: &str) -> bool {
    let bad = |c: char| c.is_whitespace() || c.is_control() || matches!(c, '\\' | '?' | '#' | '%');
    !id.is_empty()
        && id.len() <= 512
        && id
            .split('/')
            .all(|seg| !seg.is_empty() && seg != "." && seg != ".." && !seg.contains(bad))
}

/// Address of a file or preview of the Messenger storage: `file_shortterm/<Id2>[?size=…]`, the id
/// checked by [`valid_file_id`] and put in segment by segment, the size as a query parameter.
fn file_url(file_id: &str, size: Option<&str>) -> Result<reqwest::Url, WebError> {
    if !valid_file_id(file_id) {
        return Err(WebError::BadFileId);
    }
    let mut url = reqwest::Url::parse(&service_url(&format!("https://{FILES_HOST}/file_shortterm/")))
        .map_err(|e| WebError::BadResponse(e.to_string()))?;
    url.path_segments_mut()
        .map_err(|()| WebError::BadFileId)?
        .pop_if_empty()
        .extend(file_id.split('/'));
    if let Some(size) = size {
        url.query_pairs_mut().append_pair("size", size);
    }
    Ok(url)
}

/// Address a file goes to for message `message_id` of chat `chat_id`:
/// `media_upload/<chat>/<message>/<name>`. As with `encodeURI` in the web client, the chat goes in
/// with its slashes, only the file name is encoded, so a `/` in it cannot break the path.
/// The type of a voice message file, as the web client uploads it.
pub const VOICE_TYPE: &str = "audio/ogg;codecs=opus";

fn voice_upload_url(chat_id: &str) -> Result<reqwest::Url, WebError> {
    if !valid_file_id(chat_id) {
        return Err(WebError::BadChatId);
    }
    reqwest::Url::parse(&service_url(&format!(
        "https://{FILES_HOST}/voice_upload/{chat_id}?recognized=false"
    )))
    .map_err(|e| WebError::BadResponse(e.to_string()))
}

fn media_upload_url(chat_id: &str, message_id: &str, filename: &str) -> Result<reqwest::Url, WebError> {
    if !valid_file_id(chat_id) || !valid_file_id(message_id) || message_id.contains('/') {
        return Err(WebError::BadChatId);
    }
    // These would be steps in the path, not a name in it.
    let name = match filename {
        "" | "." | ".." => "file",
        name => name,
    };
    reqwest::Url::parse(&service_url(&format!(
        "https://{FILES_HOST}/media_upload/{chat_id}/{message_id}/{}",
        encode_uri_component(name)
    )))
    .map_err(|e| WebError::BadResponse(e.to_string()))
}

/// TLS and origin policy for Yandex requests.
fn yandex_https(url: &reqwest::Url) -> bool {
    if stand_origin().is_some() {
        return url.scheme() == "http" && is_stand_url(url);
    }
    url.scheme() == "https"
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && url.host_str().is_some_and(is_yandex_host)
}

fn redirect_target(url: &reqwest::Url, headers: &HeaderMap) -> Result<reqwest::Url, WebError> {
    headers
        .get(LOCATION)
        .and_then(|l| l.to_str().ok())
        .and_then(|l| url.join(l).ok())
        .filter(|next| {
            let allowed = yandex_https(next);
            if !allowed && let Some(host) = next.host_str() {
                // Storage URLs can grant access to the file. Only the host helps diagnose this.
                eprintln!("refused redirect to host {host}");
            }
            allowed
        })
        .ok_or_else(|| WebError::BadResponse("redirect without a usable Location".into()))
}

/// Whether Disk may get the file at `url`: an https address on `disk.yandex.net`, or, while the debug test stand is
/// active, its own origin (which [`yandex_https`] then accepts alone).
pub(crate) fn is_disk_address(url: &str) -> bool {
    reqwest::Url::parse(url).is_ok_and(|u| {
        yandex_https(&u)
            && (stand_origin().is_some()
                || u.host_str()
                    .is_some_and(|host| host == "disk.yandex.net" || host.ends_with(".disk.yandex.net")))
    })
}

fn check_disk_address(url: &str) -> Result<(), WebError> {
    if is_disk_address(url) {
        Ok(())
    } else {
        Err(WebError::BadDiskAddress)
    }
}

/// The RPC that gives an address to upload a file to Yandex Disk.
const UPLOAD_TO_DISK: &str = "upload_to_disk";

/// Answer `body` of RPC `method` for the traffic log. Of [`UPLOAD_TO_DISK`] only how it went and how
/// long it is, whatever came: the upload address lets anyone in, wherever in the answer it is (#108).
fn logged_answer(method: &str, body: &str) -> Value {
    let answer = serde_json::from_str::<Value>(body).ok();
    if method != UPLOAD_TO_DISK {
        return answer.unwrap_or_else(|| body.into());
    }
    // A code, not some text with an address in it.
    let word = |at: &str| answer.as_ref()?.pointer(at)?.as_str().filter(|s| is_code(s));
    serde_json::json!({ "status": word("/status"), "code": word("/data/code"), "hidden_bytes": body.len() })
}

/// A file download in progress, read piece by piece so that a file over its limit is dropped
/// as soon as it gets there and a stalled one fails instead of waiting forever.
struct Download {
    resp: reqwest::Response,
    /// `Content-Type` of the file.
    kind: String,
    /// `Content-Length`, 0 when unknown.
    expected: u64,
    /// `Content-Length` as said, also when 0.
    length: Option<u64>,
    /// `Content-Range` of a part of the file (`206`).
    part: Option<String>,
    limit: u64,
    got: u64,
    stall: Duration,
}

async fn page_answer(resp: reqwest::Response) -> Result<PageParams, WebError> {
    let status = resp.status();
    check_server("page", status)?;
    if !status.is_success() {
        return Err(WebError::BadResponse(format!("page: HTTP {status}")));
    }
    let params = parse_page_params(&response_text(resp, PAGE_LIMIT).await?)?;
    if !params.logged_in {
        return Err(WebError::Unauthorized);
    }
    Ok(params)
}

async fn rpc_body(method: &str, resp: reqwest::Response) -> Result<Value, WebError> {
    let status = resp.status();
    if status.is_redirection() {
        return Err(WebError::BadResponse(format!("{method}: HTTP {status}")));
    }
    let logging = crate::diag::traffic_logging();
    if !logging && reads_only(method) {
        check_server(method, status)?;
    }
    let body = response_text(resp, RPC_LIMIT).await;
    if logging {
        crate::diag::traffic_log(serde_json::json!({
            "dir": "in", "via": "http", "method": method, "status": status.as_u16(),
            "body": body.as_ref().ok().map(|b| logged_answer(method, b))
        }));
    }
    let parsed = body.and_then(|body| {
        serde_json::from_str::<Value>(&body).map_err(|_| {
            if status == StatusCode::NOT_FOUND {
                WebError::NotFound {
                    method: method.to_owned(),
                }
            } else {
                WebError::InvalidRpcBody {
                    method: method.to_owned(),
                    status,
                }
            }
        })
    });
    if status.is_server_error() {
        // A write can explicitly fail with a version conflict. Keep that refusal for
        // the caller, but never accept success or blindly replay a write on a 5xx.
        let refusal = parsed.as_ref().is_ok_and(|v| {
            v.get("status").and_then(Value::as_str) != Some("ok")
                && v.pointer("/data/code")
                    .is_some_and(|code| code.is_u64() || code.as_str().is_some_and(|s| !s.is_empty() && is_code(s)))
                && !csrf_rejected(status, Some(v))
        });
        if reads_only(method) || !refusal {
            check_server(method, status)?;
        }
    }
    parsed.map_err(|e| match e {
        WebError::TooLarge(_) => WebError::BadResponse(format!("{method}: answer too large")),
        other => other,
    })
}

async fn response_text(resp: reqwest::Response, limit: u64) -> Result<String, WebError> {
    let mut download = Download::new(resp, limit, STALL_TIMEOUT)?;
    let mut bytes = Vec::new();
    while let Some(chunk) = download.next().await? {
        bytes.extend_from_slice(&chunk);
    }
    Ok(String::from_utf8(bytes).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()))
}

impl Download {
    fn new(resp: reqwest::Response, limit: u64, stall: Duration) -> Result<Self, WebError> {
        let length = resp.content_length();
        let expected = length.unwrap_or(0);
        if expected > limit {
            return Err(WebError::TooLarge(limit));
        }
        let kind = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("application/octet-stream")
            .to_owned();
        let part = (resp.status() == StatusCode::PARTIAL_CONTENT)
            .then(|| resp.headers().get(CONTENT_RANGE)?.to_str().ok().map(str::to_owned))
            .map(Option::unwrap_or_default);
        Ok(Self {
            resp,
            kind,
            expected,
            length,
            part,
            limit,
            got: 0,
            stall,
        })
    }

    /// The next piece of the file, `None` after the last one.
    async fn next(&mut self) -> Result<Option<bytes::Bytes>, WebError> {
        let chunk = tokio::time::timeout(self.stall, self.resp.chunk())
            .await
            .map_err(|_| WebError::Stalled)??;
        if let Some(chunk) = &chunk {
            self.got += chunk.len() as u64;
            if self.got > self.limit {
                return Err(WebError::TooLarge(self.limit));
            }
        }
        Ok(chunk)
    }
}

/// Bytes of a file asked for: from `from` to `to` inclusive (or to its end), or its last ones.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ByteRange {
    From { from: u64, to: Option<u64> },
    Last(u64),
}

impl ByteRange {
    /// The `Range` header that asks for these bytes.
    fn header(self) -> String {
        match self {
            Self::From { from, to: Some(to) } => format!("bytes={from}-{to}"),
            Self::From { from, to: None } => format!("bytes={from}-"),
            Self::Last(n) => format!("bytes=-{n}"),
        }
    }
}

/// `Content-Range` of a part (`bytes 0-99/1000`, the size may be `*`): its first and last byte
/// and the size of the whole file, when said.
fn content_range(value: &str) -> Option<(u64, u64, Option<u64>)> {
    let (span, total) = value.trim().strip_prefix("bytes ")?.split_once('/')?;
    let (first, last) = span.split_once('-')?;
    let (first, last) = (first.trim().parse().ok()?, last.trim().parse().ok()?);
    let total = match total.trim() {
        "*" => None,
        t => Some(t.parse().ok()?),
    };
    (first <= last && total.is_none_or(|t| last < t)).then_some((first, last, total))
}

/// The size of the file a `416` gives in its `Content-Range` (`bytes */1000`).
fn unsatisfied_size(value: &str) -> Option<u64> {
    value.trim().strip_prefix("bytes */")?.trim().parse().ok()
}

/// What of an answer to a request of `range` is the part asked for.
#[derive(Debug, PartialEq, Eq)]
struct Plan {
    /// Bytes of a whole file sent instead of the part, to read past first.
    skip: u64,
    /// The first byte of the part in the file.
    first: u64,
    /// How many bytes the part has, `None`: all the storage sends.
    length: Option<u64>,
    /// The size of the whole file, when said.
    total: Option<u64>,
    /// How many bytes the file has at least, by what the storage sent (before it is cut to what
    /// was asked): a part of a file over the limit is refused, whatever bytes of it were asked.
    seen: u64,
}

/// [`Plan`] of an answer to a request of `range` (`None`: the whole file). `part` is the
/// `Content-Range` of a `206`, `None` for a whole file (`200`) of `length` bytes (`None`: not
/// said). A whole file of unknown size is given as it comes, from its first byte: there is no
/// telling where its last bytes begin.
fn part_plan(range: Option<ByteRange>, part: Option<&str>, length: Option<u64>) -> Result<Plan, WebError> {
    match part {
        Some(part) => {
            let another = || WebError::BadResponse("file: another range came".into());
            let (sent, last, total) =
                content_range(part).ok_or_else(|| WebError::BadResponse("file: bad Content-Range".into()))?;
            let sent_last = last;
            let (first, last) = match range {
                // The last `n` bytes begin where the size says; a part from before them is read past,
                // one from after them is not what was asked.
                Some(ByteRange::Last(0)) => return Err(another()),
                Some(ByteRange::Last(n)) => match total {
                    Some(total) if sent > total.saturating_sub(n) => return Err(another()),
                    Some(total) => (total.saturating_sub(n), last),
                    // Of a file of unknown size, the part ends where the file does: its last `n`
                    // bytes, the ones before them read past.
                    None => (sent.max(last.saturating_sub(n - 1)), last),
                },
                Some(ByteRange::From { from, to }) => {
                    if sent != from {
                        return Err(another());
                    }
                    (sent, to.map_or(last, |to| to.min(last)))
                }
                None if sent != 0 => return Err(another()),
                None => (sent, last),
            };
            // A part that ends before the bytes asked for begin.
            if last < first {
                return Err(another());
            }
            let bad = || WebError::BadResponse("file: bad Content-Range".into());
            let length = (last - first).checked_add(1).ok_or_else(bad)?;
            Ok(Plan {
                skip: first - sent,
                first,
                length: Some(length),
                total,
                seen: sent_last.checked_add(1).ok_or_else(bad)?,
            })
        }
        None => {
            let Some(size) = length else {
                return Ok(Plan {
                    skip: 0,
                    first: 0,
                    length: None,
                    total: None,
                    seen: 0,
                });
            };
            let (first, last) = match range {
                None if size == 0 => (0, None),
                None => (0, Some(size - 1)),
                Some(ByteRange::From { from, to }) if from < size => {
                    (from, Some(to.map_or(size - 1, |to| to.min(size - 1))))
                }
                Some(ByteRange::Last(n)) if n > 0 && size > 0 => (size - n.min(size), Some(size - 1)),
                Some(_) => return Err(WebError::OutOfRange(Some(size))),
            };
            Ok(Plan {
                skip: first,
                first,
                length: Some(last.map_or(0, |last| last - first + 1)),
                total: Some(size),
                seen: size,
            })
        }
    }
}

/// What the storage broke off before the end of a part is told by.
const ENDED_EARLY: &str = "file: the part ended early";
/// How many times in a row a download goes on after the storage broke it off, with nothing new coming.
const RESUMES: u32 = 3;
/// The pause before a download goes on, twice as long each time.
const RESUME_PAUSE: Duration = Duration::from_secs(1);

/// Part of a file of the Messenger storage as it comes ([`WebClient::file_part`]).
pub struct FilePart {
    download: Download,
    /// Bytes of a whole file sent instead of the part, yet to be read past.
    skip: u64,
    /// Bytes of the part yet to give, `None` when it goes to the end of a file of unknown size.
    left: Option<u64>,
    /// Where in the file the next byte given is.
    at: u64,
    /// The first byte of the part in the file.
    pub first: u64,
    /// How many bytes the part has, when known.
    pub length: Option<u64>,
    /// The size of the whole file, when known.
    pub total: Option<u64>,
}

impl FilePart {
    fn new(download: Download, range: Option<ByteRange>) -> Result<Self, WebError> {
        let Plan {
            skip,
            first,
            length,
            total,
            seen,
        } = part_plan(range, download.part.as_deref(), download.length)?;
        // The size of the whole file counts, not that of the part: a part asked for of a file too
        // large is no way round the limit. Of a file of unknown size, where the part the storage
        // sent ends says it, before the part is cut to the bytes asked for.
        if total.is_some_and(|t| t > download.limit) || seen > download.limit {
            return Err(WebError::TooLarge(download.limit));
        }
        Ok(Self {
            download,
            skip,
            left: length,
            at: first,
            first,
            length,
            total,
        })
    }

    /// `Content-Type` of the file, as the storage says.
    pub fn kind(&self) -> &str {
        &self.download.kind
    }

    /// The next piece of the part, `None` after the last one.
    pub async fn next(&mut self) -> Result<Option<bytes::Bytes>, WebError> {
        loop {
            if self.left == Some(0) {
                return Ok(None);
            }
            let Some(mut chunk) = self.download.next().await? else {
                return match self.left {
                    // The storage broke off before the end of the part.
                    Some(_) => Err(WebError::BadResponse(ENDED_EARLY.into())),
                    None => Ok(None),
                };
            };
            let skipped = self.skip.min(chunk.len() as u64);
            self.skip -= skipped;
            chunk = chunk.slice(skipped as usize..);
            if let Some(left) = &mut self.left {
                chunk.truncate((*left).min(chunk.len() as u64) as usize);
                *left -= chunk.len() as u64;
            }
            // Where in the file the bytes are, also of a part of a file of unknown size.
            self.at = self.at.saturating_add(chunk.len() as u64);
            if self.at > self.download.limit {
                return Err(WebError::TooLarge(self.download.limit));
            }
            if !chunk.is_empty() {
                return Ok(Some(chunk));
            }
        }
    }
}

/// How many bytes of an upload go at a time: its progress moves by this much.
const UPLOAD_CHUNK: usize = 64 * 1024;

/// The body of an upload: the file in pieces, each one telling `progress` how many bytes have
/// gone. The connection takes a piece only when it can send it, so the count follows the network.
struct UploadBody {
    bytes: bytes::Bytes,
    sent: usize,
    progress: Arc<dyn Fn(u64) + Send + Sync>,
}

impl http_body::Body for UploadBody {
    type Data = bytes::Bytes;
    type Error = std::convert::Infallible;

    fn poll_frame(
        self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<http_body::Frame<bytes::Bytes>, Self::Error>>> {
        let this = self.get_mut();
        if this.sent >= this.bytes.len() {
            return std::task::Poll::Ready(None);
        }
        let end = (this.sent + UPLOAD_CHUNK).min(this.bytes.len());
        let piece = this.bytes.slice(this.sent..end);
        this.sent = end;
        (this.progress)(end as u64);
        std::task::Poll::Ready(Some(Ok(http_body::Frame::data(piece))))
    }

    fn is_end_stream(&self) -> bool {
        self.sent >= self.bytes.len()
    }

    fn size_hint(&self) -> http_body::SizeHint {
        http_body::SizeHint::with_exact((self.bytes.len() - self.sent) as u64)
    }
}

/// What a file sent through Yandex Disk is read from: memory (a pasted file) or its place on the
/// disk, read as it goes.
#[derive(Clone)]
pub enum DiskFile {
    Memory(bytes::Bytes),
    Open {
        file: Arc<std::fs::File>,
        // Blocking reads hold the cursor through the operation, even when the caller is cancelled.
        cursor: Arc<Mutex<()>>,
        modified: std::time::SystemTime,
    },
}

impl DiskFile {
    /// Takes ownership of the file approved by the picker, along with its modification time.
    pub fn from_open(file: std::fs::File, modified: std::time::SystemTime) -> Self {
        Self::Open {
            file: Arc::new(file),
            cursor: Arc::new(Mutex::new(())),
            modified,
        }
    }

    /// Reads the approved bytes within the caller's limit and checks for changes on the open handle.
    pub async fn read(&self, size: u64, limit: u64) -> Result<bytes::Bytes, WebError> {
        if size > limit {
            return Err(WebError::TooLarge(limit));
        }
        self.check(size).await?;
        match self {
            Self::Memory(bytes) => Ok(bytes.clone()),
            Self::Open { file, cursor, .. } => {
                let (file, cursor) = (file.clone(), cursor.clone());
                let bytes = read_file_at(file, cursor, 0, size as usize)
                    .await
                    .map_err(|e| WebError::Read(std::io::Error::other(e)))?
                    .map_err(|e| {
                        if e.kind() == std::io::ErrorKind::UnexpectedEof {
                            WebError::FileChanged
                        } else {
                            WebError::Read(e)
                        }
                    })?;
                self.check(size).await?;
                Ok(bytes.into())
            }
        }
    }

    /// `len` bytes from byte `at`, for a look at the headers of the file; `None` when it has not
    /// as many.
    pub async fn read_at(&self, at: u64, len: usize) -> Option<Vec<u8>> {
        match self {
            Self::Memory(bytes) => {
                let at = usize::try_from(at).ok()?;
                bytes.get(at..at.checked_add(len)?).map(<[u8]>::to_vec)
            }
            // Read where it is, not through the cursor of an upload of the same file going on.
            Self::Open { file, cursor, .. } => {
                let (file, cursor) = (file.clone(), cursor.clone());
                tokio::task::spawn_blocking(move || read_exact_at(&file, &cursor, at, len))
                    .await
                    .ok()?
                    .ok()
            }
        }
    }

    pub async fn check(&self, size: u64) -> Result<(), WebError> {
        let unchanged = match self {
            Self::Memory(bytes) => bytes.len() as u64 == size,
            Self::Open { file, modified, .. } => {
                let file = file.clone();
                let meta = tokio::task::spawn_blocking(move || file.metadata())
                    .await
                    .map_err(|e| WebError::Read(std::io::Error::other(e)))?
                    .map_err(WebError::Read)?;
                meta.is_file() && meta.len() == size && meta.modified().map_err(WebError::Read)? == *modified
            }
        };
        if unchanged { Ok(()) } else { Err(WebError::FileChanged) }
    }
}

/// How Yandex Disk answered a `PUT`.
enum DiskAnswer {
    /// It has the whole file: its place for `add_files`.
    Done(String),
    /// It has the whole file and is taking it in (`202`): ask again later.
    Processing,
}

/// A `PUT` answer: `202` is [`DiskAnswer::Processing`], another 2xx has the file's place in
/// `Location`.
fn disk_answer(status: StatusCode, headers: &HeaderMap) -> Result<DiskAnswer, WebError> {
    if status == StatusCode::ACCEPTED {
        return Ok(DiskAnswer::Processing);
    }
    if !status.is_success() {
        return Err(disk_error(status));
    }
    headers
        .get(LOCATION)
        .and_then(|l| l.to_str().ok())
        .filter(|l| !l.is_empty())
        .map(|l| DiskAnswer::Done(l.to_owned()))
        .ok_or_else(|| WebError::BadResponse(format!("disk upload: HTTP {status} without Location")))
}

/// The error of a failed answer of Yandex Disk.
fn disk_error(status: StatusCode) -> WebError {
    disk_status(u64::from(status.as_u16())).unwrap_or_else(|| {
        if status.is_server_error() {
            WebError::Unavailable {
                method: "disk upload".into(),
                status: status.as_u16(),
            }
        } else {
            WebError::BadResponse(format!("disk upload: HTTP {status}"))
        }
    })
}

/// The refusals of Yandex Disk the user can do something about, by their HTTP status.
fn disk_status(status: u64) -> Option<WebError> {
    match status {
        403 | 507 => Some(WebError::DiskFull),
        413 => Some(WebError::DiskTooLarge),
        _ => None,
    }
}

/// A refusal of Yandex Disk passed on by an RPC answer: `data.source` is `disk`, `data.code` its
/// HTTP status.
fn disk_refusal(v: &Value) -> Option<WebError> {
    if v.pointer("/data/source").and_then(Value::as_str) != Some("disk") {
        return None;
    }
    let code = v.pointer("/data/code")?;
    let code = code.as_u64().or_else(|| code.as_str()?.parse().ok())?;
    disk_status(code)
}

/// Whether an upload to Yandex Disk may go on after `e`: the connection broke or stalled, or the
/// Disk answered 5xx.
fn disk_retry(e: &WebError) -> bool {
    matches!(e, WebError::Http(_) | WebError::Unavailable { .. } | WebError::Stalled)
}

fn is_code(s: &str) -> bool {
    s.len() <= 40 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// Disk errors can reach the UI. Keep only a short code, never a capability URL.
fn error_code(v: &Value) -> String {
    v.pointer("/data/code")
        .filter(|c| c.is_number() || c.as_str().is_some_and(is_code))
        .map(|c| format!("({c})"))
        .unwrap_or_default()
}

/// Writes the status of an answer of Yandex Disk to the traffic log, without the address: it lets
/// anyone in.
fn disk_logged(status: StatusCode, step: &str) {
    if crate::diag::traffic_logging() {
        crate::diag::traffic_log(serde_json::json!({
            "dir": "in", "via": "http", "disk": step, "status": status.as_u16()
        }));
    }
}

/// `len` bytes of `file` from byte `at`, its cursor left as it is (on Unix; on Windows a read at a
/// place moves the cursor, so it is held as an upload holds it).
fn read_exact_at(file: &std::fs::File, cursor: &Mutex<()>, at: u64, len: usize) -> std::io::Result<Vec<u8>> {
    let mut bytes = vec![0; len];
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileExt;
        let _ = cursor;
        file.read_exact_at(&mut bytes, at)?;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileExt;
        let _cursor = cursor
            .lock()
            .map_err(|_| std::io::Error::other("file cursor lock poisoned"))?;
        let mut done = 0;
        while done < len {
            match file.seek_read(&mut bytes[done..], at + done as u64)? {
                0 => return Err(std::io::ErrorKind::UnexpectedEof.into()),
                n => done += n,
            }
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        use std::io::{Read, Seek, SeekFrom};
        let _cursor = cursor
            .lock()
            .map_err(|_| std::io::Error::other("file cursor lock poisoned"))?;
        let mut file = file;
        file.seek(SeekFrom::Start(at))?;
        file.read_exact(&mut bytes)?;
    }
    Ok(bytes)
}

fn read_file_at(
    file: Arc<std::fs::File>,
    cursor: Arc<Mutex<()>>,
    at: u64,
    len: usize,
) -> tokio::task::JoinHandle<std::io::Result<Vec<u8>>> {
    tokio::task::spawn_blocking(move || {
        use std::io::{Read, Seek, SeekFrom};
        let _cursor = cursor
            .lock()
            .map_err(|_| std::io::Error::other("file cursor lock poisoned"))?;
        let mut file = &*file;
        file.seek(SeekFrom::Start(at))?;
        let mut bytes = vec![0; len];
        file.read_exact(&mut bytes)?;
        Ok(bytes)
    })
}

/// The body of an upload read from a file as it goes, from where `sent` says on, `left` bytes;
/// each piece tells `progress` how many bytes of the file have gone. A file shorter than that
/// fails the upload.
struct FileBody {
    file: Arc<std::fs::File>,
    cursor: Arc<Mutex<()>>,
    reading: Option<tokio::task::JoinHandle<std::io::Result<Vec<u8>>>>,
    left: u64,
    sent: u64,
    progress: Arc<dyn Fn(u64) + Send + Sync>,
}

impl http_body::Body for FileBody {
    type Data = bytes::Bytes;
    type Error = std::io::Error;

    fn poll_frame(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<http_body::Frame<bytes::Bytes>, Self::Error>>> {
        use std::future::Future;
        use std::task::Poll;
        let this = self.get_mut();
        if this.left == 0 {
            return Poll::Ready(None);
        }
        let job = this.reading.get_or_insert_with(|| {
            let want = (UPLOAD_CHUNK as u64).min(this.left) as usize;
            read_file_at(this.file.clone(), this.cursor.clone(), this.sent, want)
        });
        let result = std::task::ready!(std::pin::Pin::new(job).poll(cx));
        this.reading = None;
        let piece = match result.map_err(std::io::Error::other).and_then(|bytes| bytes) {
            Ok(bytes) => bytes,
            Err(e) => return Poll::Ready(Some(Err(e))),
        };
        this.left -= piece.len() as u64;
        this.sent += piece.len() as u64;
        (this.progress)(this.sent);
        Poll::Ready(Some(Ok(http_body::Frame::data(piece.into()))))
    }

    fn is_end_stream(&self) -> bool {
        self.left == 0
    }

    fn size_hint(&self) -> http_body::SizeHint {
        http_body::SizeHint::with_exact(self.left)
    }
}

/// Whether a response says the CSRF token was not accepted.
fn csrf_rejected(status: StatusCode, body: Option<&Value>) -> bool {
    status == StatusCode::FORBIDDEN
        || body
            .and_then(|v| v.pointer("/data/code"))
            .and_then(Value::as_str)
            .is_some_and(|code| code.to_ascii_lowercase().contains("csrf"))
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_reading_calls_are_repeated() {
        for read in [
            "get_users_data",
            "get_members_and_contacts_suggest",
            "search",
            "get_buckets",
        ] {
            assert!(super::reads_only(read), "{read}");
        }
        for write in ["create_chat", "set_bucket", "leave", "create_meeting", "activate_chat"] {
            assert!(!super::reads_only(write), "{write}");
        }
    }

    /// A connection that cannot be made is tried again: the request never reached the server. One
    /// that is made and answered is not; nor one that cannot be made at all, after the tries.
    #[tokio::test]
    async fn a_request_whose_connection_failed_is_sent_again() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let port = {
            let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            probe.local_addr().unwrap().port()
        };
        // Nothing listens at first: "connection refused", as a flaky router's "No route to host".
        let server = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(150)).await;
            let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await.unwrap();
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 1024];
            let _ = socket.read(&mut buf).await;
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                .await
                .unwrap();
        });
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let url = format!("http://127.0.0.1:{port}/");
        let resp = http.get(&url).send_retrying().await.unwrap();
        assert_eq!(resp.text().await.unwrap(), "ok");
        server.await.unwrap();
        // Never there: the error after the tries, a connect error.
        let started = std::time::Instant::now();
        let err = send_rebuilt(|| http.post(&url).body("x")).await.unwrap_err();
        assert!(err.is_connect());
        assert!(started.elapsed() >= Duration::from_millis(800));
    }

    use super::*;

    #[tokio::test]
    async fn a_refusal_of_one_holds_back_the_others() {
        assert_eq!(WebClient::throttled(), None);
        WebClient::too_many("search", Some(Duration::from_secs(100)));
        // A shorter wait told later does not end a longer one.
        WebClient::too_many("search", None);
        assert!(WebClient::throttled().is_some_and(|d| d > THROTTLED_FOR));
        // A call that is counted does not fetch a token by the way.
        let mut web = WebClient::new(CookieJar::default(), "test".into()).unwrap();
        assert!(!web.has_token());
        let asked = web.rpc_unrepeated("search", serde_json::json!({})).await;
        assert!(matches!(asked, Err(WebError::StaleToken { .. })));
    }

    #[test]
    fn upload_errors_hide_addresses_and_recognize_server_failures() {
        let url = reqwest::Url::parse("https://example.invalid/private-chat").unwrap();
        let err = reqwest::Client::new().get("://").build().unwrap_err().with_url(url);
        let err = WebError::from(err);
        assert!(!err.to_string().contains("private-chat"));
        assert!(matches!(err, WebError::Http(e) if e.url().is_none()));
        assert!(matches!(
            check_server("upload", StatusCode::BAD_GATEWAY),
            Err(WebError::Unavailable { status: 502, .. })
        ));
        assert!(check_server("upload", StatusCode::BAD_REQUEST).is_ok());
    }

    #[test]
    fn too_many_requests_are_not_repeated_at_once() {
        let many = |wait| WebError::TooMany {
            method: "search".into(),
            wait,
        };
        assert!(!many(None).is_transient());
        let after = |v: &str| {
            let mut h = HeaderMap::new();
            h.insert(reqwest::header::RETRY_AFTER, HeaderValue::from_str(v).unwrap());
            retry_after(&h)
        };
        assert_eq!(after(" 120 "), Some(Duration::from_secs(120)));
        assert_eq!(after("99999999999"), Some(MAX_RETRY_AFTER));
        assert_eq!(after("Wed, 21 Oct 2026 07:28:00 GMT"), None);
        assert_eq!(after("-1"), None);
        assert_eq!(retry_after(&HeaderMap::new()), None);
    }

    #[test]
    fn an_upload_goes_in_pieces_with_its_progress() {
        use http_body::Body;
        let len = UPLOAD_CHUNK * 2 + 10;
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        let mut body = UploadBody {
            bytes: bytes::Bytes::from(vec![7u8; len]),
            sent: 0,
            progress: Arc::new(move |n| log.lock().unwrap().push(n)),
        };
        assert_eq!(body.size_hint().exact(), Some(len as u64));
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        let mut got = 0;
        while let std::task::Poll::Ready(Some(Ok(frame))) = std::pin::Pin::new(&mut body).poll_frame(&mut cx) {
            got += frame.into_data().map_or(0, |d| d.len());
        }
        assert_eq!(got, len);
        assert!(body.is_end_stream());
        let chunk = UPLOAD_CHUNK as u64;
        assert_eq!(*seen.lock().unwrap(), [chunk, 2 * chunk, len as u64]);
    }

    #[test]
    fn detects_rejected_csrf() {
        let ok = serde_json::json!({"status": "ok", "data": {}});
        let bad = serde_json::json!({"status": "error", "data": {"code": "csrf_token_invalid"}});
        assert!(!csrf_rejected(StatusCode::OK, Some(&ok)));
        assert!(csrf_rejected(StatusCode::OK, Some(&bad)));
        assert!(csrf_rejected(StatusCode::FORBIDDEN, None));
    }

    #[test]
    fn sticker_flags_respect_layer_priority() {
        let html = r#"{"puid":1,"loggedIn":true,"flags":{"runtime":{"disableStikers":"1","sticker_packs":"x,y,x"},"base":{"disableStikers":false,"disableRecentStickersAndEmoji":true}}}"#;
        let settings = parse_page_params(html).unwrap().stickers;
        assert!(settings.disabled && settings.hide_recent);
        assert_eq!(settings.ids().unwrap(), ["x", "y"]);
    }

    #[tokio::test]
    async fn sticker_catalogue_uses_repeated_encoded_ids_without_credentials() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/stickers/packs", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                request.push(socket.read_u8().await.unwrap());
            }
            let body = r#"{"status":"ok","data":[{"id":"a&b","stickers":[{"id":"st/1"}]}]}"#;
            socket
                .write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}", body.len()).as_bytes())
                .await
                .unwrap();
            String::from_utf8(request).unwrap()
        });
        let mut web = client();
        web.jar.set_cookie(FILES_HOST, "/", "Session_id=test; Secure");
        let packs = web
            .sticker_batch(url.parse().unwrap(), &["a&b".into(), "second".into(), "a&b".into()])
            .await
            .unwrap();
        let request = server.await.unwrap();
        assert!(request.starts_with("GET /stickers/packs?id=a%26b&id=second HTTP/"));
        assert!(!request.to_ascii_lowercase().contains("cookie:"));
        assert!(!request.to_ascii_lowercase().contains("csrf"));
        assert_eq!(packs[0].stickers[0].id, "st/1");
    }

    #[test]
    fn parses_global_params() {
        let html = r#"<script>window.globalParams={"serviceId":"abc-1","puid":"1130000000001","loggedIn":true,"x":null}</script>"#;
        assert_eq!(
            parse_page_params(html).unwrap(),
            PageParams {
                puid: "1130000000001".into(),
                service_id: Some("abc-1".into()),
                logged_in: true,
                scheduling: None,
                stickers: Default::default(),
            }
        );
        let numeric = r#"{"puid":1130000000001,"loggedIn":false}"#;
        let p = parse_page_params(numeric).unwrap();
        assert_eq!(p.puid, "1130000000001");
        assert!(!p.logged_in);
        assert!(matches!(
            parse_page_params("<html></html>"),
            Err(WebError::MissingParam("puid"))
        ));
    }

    /// The page of 2026-12-19 has `staticFlags` and `flags` of `base`, `experiments` and `runtime`
    /// in `globalParams`, and further on a `var flags` of the experiments, all as strings: only
    /// `globalParams.flags` counts, `runtime` over `experiments` over `base`, as in the web client.
    #[test]
    fn the_scheduling_flag_comes_from_the_page_flags_by_their_order() {
        let page = |base: &str, experiments: &str, runtime: &str| {
            format!(
                r#"<script>var globalParams = {{"serviceId":27,"puid":"1","loggedIn":true,"staticFlags":{{"base":{{"calls":true}},"experiments":{{"enableDelayedMessages":true}},"runtime":{{}}}},"flags":{{"base":{{"importantMessages":true{base}}},"experiments":{{"enableDeletedUsers":true{experiments}}},"runtime":{{{runtime}}}}},"rawExpsResponse":{{"x":"y"}}}};</script><script>var flags = {{"enableDelayedMessages":"0"}};</script>"#
            )
        };
        let flag =
            |base, experiments, runtime| parse_page_params(&page(base, experiments, runtime)).unwrap().scheduling;
        // As the page has it now: on in the experiments.
        assert_eq!(flag("", r#","enableDelayedMessages":true"#, ""), Some(true));
        assert_eq!(
            flag(
                r#","enableDelayedMessages":true"#,
                r#","enableDelayedMessages":false"#,
                ""
            ),
            Some(false)
        );
        assert_eq!(
            flag(
                r#","enableDelayedMessages":false"#,
                r#","enableDelayedMessages":"0""#,
                r#""enableDelayedMessages":"1""#
            ),
            Some(true)
        );
        assert_eq!(flag(r#","enableDelayedMessages":true"#, "", ""), Some(true));
        // Neither the static flags nor the later `var flags` count.
        assert_eq!(flag("", r#","enableDelayedMessagesOnboarding":true"#, ""), None);
        let bare = r#"<script>window.globalParams={"puid":"1","loggedIn":true}</script>"#;
        assert_eq!(parse_page_params(bare).unwrap().scheduling, None);
    }

    #[test]
    fn only_explicit_login_state_and_safe_identifiers_are_accepted() {
        for html in [
            r#"{"puid":"42"}"#,
            r#"{"puid":"42","loggedIn":null}"#,
            r#"{"puid":"42","loggedIn":"false"}"#,
            r#"{"puid":"42","loggedIn":false.bad}"#,
            r#"{"puid":"42&user=x","loggedIn":true}"#,
            r#"{"puid":42#fragment,"loggedIn":true}"#,
            r#"{"puid":"٤٢","loggedIn":true}"#,
            r#"{"puid":"123456789012345678901","loggedIn":true}"#,
            r#"{"puid":42,"loggedIn":true,"serviceId":"a b"}"#,
            r#"{"puid":42,"loggedIn":true,"serviceId":"a#b"}"#,
        ] {
            assert!(
                matches!(parse_page_params(html), Err(WebError::MissingParam(_))),
                "{html}"
            );
        }
        let long = serde_json::json!({"puid":42,"loggedIn":true,"serviceId":"a".repeat(65)});
        assert!(parse_page_params(&long.to_string()).is_err());
    }

    async fn answer(status: &str, body: &str) -> reqwest::Response {
        let response = format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\n\r\n{body}", body.len());
        let url = serve_once(vec![response.into_bytes()], Duration::ZERO).await;
        client().http.get(url).send().await.unwrap()
    }

    #[tokio::test]
    async fn only_a_successful_page_can_sign_out() {
        let page = r#"{"puid":42,"loggedIn":false}"#;
        for status in ["403 Forbidden", "503 Unavailable"] {
            let got = page_answer(answer(status, page).await).await;
            assert!(matches!(
                got,
                Err(WebError::BadResponse(_) | WebError::Unavailable { .. })
            ));
        }
        assert!(matches!(
            page_answer(answer("200 OK", page).await).await,
            Err(WebError::Unauthorized)
        ));
    }

    #[tokio::test]
    async fn an_rpc_reply_with_no_json_is_distinct_from_an_outage() {
        let reply = answer("403 Forbidden", "Forbidden").await;
        assert!(matches!(
            rpc_body("get_chats_info", reply).await,
            Err(WebError::InvalidRpcBody {
                status: StatusCode::FORBIDDEN,
                ..
            })
        ));
        let reply = answer("503 Unavailable", "Unavailable").await;
        assert!(matches!(
            rpc_body("get_chats_info", reply).await,
            Err(WebError::Unavailable { status: 503, .. })
        ));
    }

    #[tokio::test]
    async fn a_json_server_error_is_transient_even_on_a_read() {
        for method in ["get_buckets", "set_bucket"] {
            let resp = answer("503 Unavailable", r#"{"data":{"code":"csrf_token_invalid"}}"#).await;
            let err = rpc_body(method, resp).await.unwrap_err();
            assert!(matches!(err, WebError::Unavailable { status: 503, .. }));
            assert!(err.is_transient());
        }
    }

    #[tokio::test]
    async fn only_a_structured_write_refusal_survives_a_server_error() {
        let conflict = r#"{"status":"error","data":{"code":"object_version_is_mismatch"}}"#;
        let got = rpc_body("set_bucket", answer("500 Error", conflict).await)
            .await
            .unwrap();
        assert_eq!(got["data"]["code"], "object_version_is_mismatch");
        assert!(matches!(
            rpc_body("get_buckets", answer("500 Error", conflict).await).await,
            Err(WebError::Unavailable { .. })
        ));
        for body in [
            "not JSON",
            "{}",
            r#"{"data":{"code":""}}"#,
            r#"{"status":"ok","data":{"code":"ok"}}"#,
        ] {
            assert!(matches!(
                rpc_body("set_bucket", answer("500 Error", body).await).await,
                Err(WebError::Unavailable { .. })
            ));
        }
    }

    #[tokio::test]
    async fn a_large_rpc_reply_names_the_method_not_a_file() {
        let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", RPC_LIMIT + 1);
        let url = serve_once(vec![head.into_bytes()], Duration::ZERO).await;
        let resp = client().http.get(url).send().await.unwrap();
        assert!(matches!(rpc_body("get_buckets", resp).await,
            Err(WebError::BadResponse(s)) if s == "get_buckets: answer too large"));
    }

    #[tokio::test]
    async fn bad_utf8_is_replaced_inside_a_bounded_answer() {
        let reply = b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\na\xffb".to_vec();
        let url = serve_once(vec![reply], Duration::ZERO).await;
        let resp = client().http.get(url).send().await.unwrap();
        assert_eq!(response_text(resp, 3).await.unwrap(), "a�b");
    }

    #[tokio::test]
    async fn text_limits_apply_before_reading_and_during_chunked_errors() {
        let head = b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n".to_vec();
        let url = serve_once(vec![head], Duration::ZERO).await;
        let resp = client().http.get(url).send().await.unwrap();
        assert!(matches!(response_text(resp, 50).await, Err(WebError::TooLarge(50))));
        let mut pieces = chunked(2);
        pieces[0] = b"HTTP/1.1 400 Bad Request\r\nTransfer-Encoding: chunked\r\n\r\n".to_vec();
        let url = serve_once(pieces, Duration::ZERO).await;
        let resp = client().http.get(url).send().await.unwrap();
        assert!(matches!(response_text(resp, 50).await, Err(WebError::TooLarge(50))));
        assert_eq!(response_text(answer("200 OK", "test").await, 4).await.unwrap(), "test");
    }

    #[tokio::test]
    async fn an_authenticated_post_never_follows_a_redirect_chain() {
        let (second, seen) = fake_disk(vec![
            DiskStep::Reply("HTTP/1.1 302 Found\r\nLocation: /again\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"),
            DiskStep::Reply(CREATED),
        ])
        .await;
        let first = format!("HTTP/1.1 302 Found\r\nLocation: {second}\r\nContent-Length: 2\r\n\r\n{{}}");
        let url = serve_once(vec![first.into_bytes()], Duration::ZERO).await;
        let resp = client()
            .http
            .post(&url)
            .header(COOKIE, "Session_id=s")
            .header("X-CSRF-TOKEN", "secret")
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::FOUND);
        assert!(matches!(
            rpc_body("set_bucket", resp).await,
            Err(WebError::BadResponse(_))
        ));
        assert!(seen.lock().unwrap().is_empty());
        let prod = WebClient::new(Default::default(), "test".into()).unwrap();
        assert!(prod.http.get(url).send().await.unwrap_err().is_builder());
    }

    #[test]
    fn redirects_check_each_hop_and_never_restore_file_cookies_on_storage() {
        let mut web = client();
        web.jar
            .set_cookie(FILES_HOST, "/", "Session_id=s; Domain=yandex.ru; Secure");
        let file = file_url("f", None).unwrap();
        assert_eq!(web.file_headers(&file)[COOKIE], "Session_id=s");
        let hop = |url: &reqwest::Url, location: &str| {
            let mut headers = HeaderMap::new();
            headers.insert(LOCATION, HeaderValue::from_str(location).unwrap());
            redirect_target(url, &headers)
        };
        let storage = hop(&file, "https://storage.yandex.ru/start").unwrap();
        let again = hop(&storage, "/again").unwrap();
        for url in [&storage, &again] {
            let headers = web.file_headers(url);
            assert!(!headers.contains_key(COOKIE));
            assert!(!headers.contains_key("X-CSRF-TOKEN"));
        }
        for bad in [
            "http://yandex.ru",
            "//evil.example",
            "https://storage.yandexcloud.net/private?token=secret",
            "https://me:password@yandex.ru",
            "https://yandex.ru:444/",
        ] {
            assert!(hop(&storage, bad).is_err());
        }
    }

    #[tokio::test]
    async fn a_resume_probe_uses_head_and_rejects_an_expired_address() {
        let (url, log) = fake_disk(vec![
            DiskStep::Reply("HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\n"),
            DiskStep::Reply("HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"),
        ])
        .await;
        let web = client();
        assert_eq!(web.disk_offset_checked(&url).await.unwrap(), 5);
        assert!(matches!(
            web.disk_offset_checked(&url).await,
            Err(WebError::BadResponse(_))
        ));
        let log = log.lock().unwrap();
        assert_eq!(log.len(), 2);
        assert!(log.iter().all(|request| request.0 == "HEAD"));
    }

    #[tokio::test]
    async fn disk_revalidates_saved_addresses_before_head_and_put() {
        let (url, log) = fake_disk(vec![DiskStep::Reply(CREATED)]).await;
        let web = client();
        let file = DiskFile::Memory(vec![1; 10].into());
        assert!(matches!(web.disk_offset(&url).await, Err(WebError::BadDiskAddress)));
        for resume in [true, false] {
            assert!(matches!(
                web.disk_put(&url, &file, 10, resume, Arc::new(|_| {})).await,
                Err(WebError::BadDiskAddress)
            ));
        }
        assert!(log.lock().unwrap().is_empty());
    }

    /// Answers one request on a local port with `parts`, a moment apart, then keeps the
    /// connection open for `hang`. Returns the address to ask.
    async fn serve_once(parts: Vec<Vec<u8>>, hang: Duration) -> String {
        use tokio::io::AsyncReadExt;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/file", listener.local_addr().unwrap());
        tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.unwrap();
            let mut request = [0; 4096];
            let _ = s.read(&mut request).await;
            for part in parts {
                let _ = s.write_all(&part).await;
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            tokio::time::sleep(hang).await;
        });
        url
    }

    fn client() -> WebClient {
        WebClient::with_http(
            CookieJar::default(),
            "Mostik/test".into(),
            reqwest::Client::builder().no_proxy(),
        )
        .unwrap()
    }

    /// A chunked answer of `pieces` pieces of 40 bytes.
    fn chunked(pieces: usize) -> Vec<Vec<u8>> {
        let mut parts =
            vec![b"HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nTransfer-Encoding: chunked\r\n\r\n".to_vec()];
        for _ in 0..pieces {
            parts.push([b"28\r\n".as_slice(), &[b'x'; 40], b"\r\n"].concat());
        }
        parts.push(b"0\r\n\r\n".to_vec());
        parts
    }

    #[test]
    fn file_ids_stay_in_their_path() {
        let url = |id, size| file_url(id, size).map(|u| u.to_string());
        assert_eq!(
            url("disk/x1", Some("orig")).unwrap(),
            "https://files.messenger.yandex.ru/file_shortterm/disk/x1?size=orig"
        );
        for bad in [
            "",
            "../../x",
            "disk/../x",
            "disk/./x",
            "disk//x",
            "/x",
            "x/",
            "a?b",
            "a#b",
            "a b",
            "a%2e",
            "a\\b",
            "a\nb",
        ] {
            assert!(!valid_file_id(bad), "{bad:?}");
            assert!(matches!(file_url(bad, None), Err(WebError::BadFileId)), "{bad:?}");
        }
        // The size is a query parameter, whatever it holds.
        assert_eq!(
            url("x", Some("a&b=c")).unwrap(),
            "https://files.messenger.yandex.ru/file_shortterm/x?size=a%26b%3Dc"
        );
    }

    /// A voice message goes to `voice_upload/<chat>`, for Telemost to make its text; no other chat
    /// gets into the path or the query.
    #[test]
    fn a_voice_upload_stays_in_its_path() {
        for chat in ["0/0/abc-1", "aa_bb", "110/0/aa_bb_17"] {
            let url = voice_upload_url(chat).unwrap();
            assert_eq!(url.path(), format!("/voice_upload/{chat}"));
            assert_eq!(url.query(), Some("recognized=false"));
        }
        for bad in ["", "../../x", "0//x", "a?b", "a#b", "a%2e", "a\\b", "a\nb"] {
            assert!(matches!(voice_upload_url(bad), Err(WebError::BadChatId)), "{bad:?}");
        }
    }

    /// An upload stays in `media_upload/<chat>/<message>/<name>`, whatever the chat and the file
    /// are called (#108).
    #[test]
    fn an_upload_stays_in_its_path() {
        let path = |chat, message, name| media_upload_url(chat, message, name).map(|u| u.path().to_owned());
        for chat in ["0/0/abc-1", "1/0/abc", "aa_bb", "100/0/abc_17", "110/0/aa_bb_17"] {
            assert_eq!(
                path(chat, "m1", "a b.txt").unwrap(),
                format!("/media_upload/{chat}/m1/a%20b.txt")
            );
        }
        for bad in [
            "", "../../x", "0/../x", "0//x", "/x", "x/", "a?b", "a#b", "a%2e", "a\\b", "a\nb",
        ] {
            assert!(matches!(path(bad, "m1", "a"), Err(WebError::BadChatId)), "{bad:?}");
            assert!(matches!(path("c", bad, "a"), Err(WebError::BadChatId)), "{bad:?}");
        }
        assert!(matches!(path("c", "m/1", "a"), Err(WebError::BadChatId)));
        // A hostile name is still one segment of the path.
        for (name, sent) in [
            ("../../x", "..%2F..%2Fx"),
            ("..", "file"),
            (".", "file"),
            ("", "file"),
            ("%2e%2e", "%252e%252e"),
            ("..\\x", "..%5Cx"),
            ("a?b#c", "a%3Fb%23c"),
        ] {
            assert_eq!(
                path("c", "m1", name).unwrap(),
                format!("/media_upload/c/m1/{sent}"),
                "{name:?}"
            );
        }
    }

    /// Only an address of Yandex gets the user's file, and the traffic log gets none (#108).
    #[test]
    fn an_upload_address_is_of_yandex_and_stays_out_of_the_log() {
        assert!(is_disk_address("https://uploader1.disk.yandex.net:443/upload-target/x"));
        for bad in [
            "http://uploader1.disk.yandex.net/x",
            "https://telemost.360.yandex.ru/x",
            "https://yandex.net/x",
            "https://uploader1.disk.yandex.net.evil.example/x",
            "https://uploader1.disk.yandex.net:8443/x",
            "https://user:pass@uploader1.disk.yandex.net/x",
            "https://disk.example/x",
            "https://yandex.net.evil.example/x",
            "https://yandex.net@evil.example/x",
            "https://notyandex.net/x",
            "https://127.0.0.1/x",
            "file:///etc/passwd",
            "",
        ] {
            assert!(!is_disk_address(bad), "{bad}");
        }
        use serde_json::json;
        // As it should be, in another place, in an error, cut short or not JSON at all.
        let url = "https://uploader1.disk.yandex.net/upload-target/secret";
        for (body, status, code) in [
            (
                json!({"status": "ok", "data": {"files": [{"upload_url": url}]}}).to_string(),
                Some("ok"),
                None,
            ),
            (
                json!({"status": "ok", "data": {"url": url}, "upload_url": url}).to_string(),
                Some("ok"),
                None,
            ),
            (
                json!({"status": "error", "data": {"code": "no_space", "text": url}}).to_string(),
                Some("error"),
                Some("no_space"),
            ),
            (json!({"status": url, "data": {"code": url}}).to_string(), None, None),
            (
                format!(r#"{{"status": "ok", "data": {{"files": [{{"upload_url": "{url}""#),
                None,
                None,
            ),
            (format!("<html>{url}</html>"), None, None),
        ] {
            let logged = logged_answer(UPLOAD_TO_DISK, &body);
            assert_eq!(
                logged,
                json!({"status": status, "code": code, "hidden_bytes": body.len()})
            );
            assert!(!logged.to_string().contains("secret"), "{body}");
        }
        assert_eq!(error_code(&json!({"data":{"code":url}})), "");
        assert_eq!(error_code(&json!({"data":{"code":507}})), "(507)");
        // The answers of other requests are logged as they are.
        assert_eq!(logged_answer("get_chat", r#"{"a": 1}"#), json!({"a": 1}));
        assert_eq!(logged_answer("get_chat", "oops"), json!("oops"));
    }

    #[tokio::test]
    async fn a_file_over_its_limit_is_refused() {
        let second = Duration::from_secs(1);
        let declared = vec![
            b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n".to_vec(),
            vec![b'x'; 100],
        ];
        let url = serve_once(declared, Duration::ZERO).await;
        assert!(matches!(
            client().fetch(url.parse().unwrap(), 50, second).await,
            Err(WebError::TooLarge(50))
        ));
        // Without a length the download stops once it passes the limit.
        let url = serve_once(chunked(2), Duration::ZERO).await;
        assert!(matches!(
            client().fetch(url.parse().unwrap(), 50, second).await,
            Err(WebError::TooLarge(50))
        ));
        let url = serve_once(chunked(2), Duration::ZERO).await;
        let (bytes, kind) = client().fetch(url.parse().unwrap(), 80, second).await.unwrap();
        assert_eq!((bytes.len(), kind.as_str()), (80, "image/png"));
    }

    #[tokio::test]
    async fn a_stalled_download_fails() {
        let short = Duration::from_millis(300);
        let head = b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\n12345".to_vec();
        let url = serve_once(vec![head], Duration::from_secs(10)).await;
        assert!(matches!(
            client().fetch(url.parse().unwrap(), 100, short).await,
            Err(WebError::Stalled)
        ));
        let url = serve_once(vec![], Duration::from_secs(10)).await;
        assert!(matches!(
            client().fetch(url.parse().unwrap(), 100, short).await,
            Err(WebError::Stalled)
        ));
    }

    #[test]
    fn disk_refusals_are_told_apart() {
        use serde_json::json;
        let refusal = |v: Value| disk_refusal(&v);
        assert!(matches!(
            refusal(json!({"data": {"source": "disk", "code": "507"}})),
            Some(WebError::DiskFull)
        ));
        assert!(matches!(
            refusal(json!({"data": {"source": "disk", "code": 403}})),
            Some(WebError::DiskFull)
        ));
        assert!(matches!(
            refusal(json!({"data": {"source": "disk", "code": "413"}})),
            Some(WebError::DiskTooLarge)
        ));
        assert!(refusal(json!({"data": {"source": "disk", "code": "500"}})).is_none());
        assert!(refusal(json!({"data": {"code": "507"}})).is_none());
        assert!(matches!(
            disk_error(StatusCode::INSUFFICIENT_STORAGE),
            WebError::DiskFull
        ));
        assert!(matches!(
            disk_error(StatusCode::PAYLOAD_TOO_LARGE),
            WebError::DiskTooLarge
        ));
        assert!(disk_retry(&disk_error(StatusCode::BAD_GATEWAY)));
        assert!(!disk_retry(&disk_error(StatusCode::NOT_FOUND)));
        assert!(!disk_retry(&WebError::DiskFull));
    }

    /// What the fake Yandex Disk got: the method, `Content-Range` and the body bytes it read.
    type DiskLog = Arc<Mutex<Vec<(String, Option<String>, Vec<u8>)>>>;

    /// One answer of the fake Yandex Disk.
    enum DiskStep {
        /// Read the whole request, then answer this.
        Reply(&'static str),
        /// Read this many bytes of the body, then drop the connection.
        Cut(usize),
        /// Read this many bytes of the body, then hold the connection without a word.
        Hang(usize),
    }

    /// A fake Yandex Disk on a local port: each request comes on its own connection and gets
    /// the next of `steps`.
    async fn fake_disk(steps: Vec<DiskStep>) -> (String, DiskLog) {
        use tokio::io::AsyncReadExt;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/upload-target/x", listener.local_addr().unwrap());
        let log = DiskLog::default();
        let seen = log.clone();
        tokio::spawn(async move {
            for step in steps {
                let (mut s, _) = listener.accept().await.unwrap();
                let mut data = Vec::new();
                let mut buf = vec![0; 65536];
                let head_end = loop {
                    let n = s.read(&mut buf).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    data.extend_from_slice(&buf[..n]);
                    if let Some(i) = data.windows(4).position(|w| w == b"\r\n\r\n") {
                        break i + 4;
                    }
                };
                let head = String::from_utf8_lossy(&data[..head_end]).into_owned();
                let header = |name: &str| {
                    head.lines().find_map(|l| {
                        let (k, v) = l.split_once(':')?;
                        k.eq_ignore_ascii_case(name).then(|| v.trim().to_owned())
                    })
                };
                let length: usize = header("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
                let wanted = match step {
                    DiskStep::Cut(n) | DiskStep::Hang(n) => n.min(length),
                    DiskStep::Reply(_) => length,
                };
                let mut body = data[head_end..].to_vec();
                while body.len() < wanted {
                    let n = s.read(&mut buf).await.unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    body.extend_from_slice(&buf[..n]);
                }
                body.truncate(length);
                let method = head.split(' ').next().unwrap_or_default().to_owned();
                seen.lock().unwrap().push((method, header("content-range"), body));
                match step {
                    DiskStep::Reply(answer) => {
                        let _ = s.write_all(answer.as_bytes()).await;
                    }
                    DiskStep::Hang(_) => {
                        tokio::spawn(async move {
                            tokio::time::sleep(Duration::from_secs(30)).await;
                            drop(s);
                        });
                    }
                    DiskStep::Cut(_) => {}
                }
            }
        });
        (url, log)
    }

    const FAST_DISK: DiskTiming = DiskTiming {
        processing: Duration::from_secs(5),
        poll: Duration::from_millis(10),
        resume_pauses: &[Duration::from_millis(10); 3],
        stall: Duration::from_millis(300),
        answer: Duration::from_millis(600),
    };

    const ACCEPTED: &str = "HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
    const CREATED: &str =
        "HTTP/1.1 201 Created\r\nLocation: disk:/x.bin\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";

    /// The file goes whole with its range, then empty `PUT`s ask until the Disk has taken it in.
    #[tokio::test]
    async fn a_file_goes_to_yandex_disk_and_is_waited_for() {
        let size = UPLOAD_CHUNK * 3 + 5;
        let bytes: Vec<u8> = (0..size).map(|i| (i % 251) as u8).collect();
        let (url, log) = fake_disk(vec![
            DiskStep::Reply(ACCEPTED),
            DiskStep::Reply(ACCEPTED),
            DiskStep::Reply(CREATED),
        ])
        .await;
        let last = Arc::new(Mutex::new(0));
        let seen = last.clone();
        let file = DiskFile::Memory(bytes.clone().into());
        let progress = Arc::new(move |n| *seen.lock().unwrap() = n);
        let location = client()
            .disk_put_timed(&url, &file, size as u64, false, progress, FAST_DISK)
            .await
            .unwrap();
        assert_eq!(location, "disk:/x.bin");
        assert_eq!(*last.lock().unwrap(), size as u64);
        let log = log.lock().unwrap();
        let range = format!("bytes 0-{}/{size}", size - 1);
        assert_eq!((log[0].0.as_str(), log[0].1.as_deref()), ("PUT", Some(range.as_str())));
        assert_eq!(log[0].2, bytes);
        for ask in &log[1..] {
            assert_eq!((ask.0.as_str(), ask.1.as_deref(), ask.2.len()), ("PUT", None, 0));
        }
        assert_eq!(log.len(), 3);
    }

    /// A connection that dies with the end of the file in its buffers: no answer comes, and the rest goes from
    /// where the Disk got to. One that has it whole is waited for.
    #[tokio::test]
    async fn a_file_handed_over_with_no_answer_goes_on() {
        let bytes: Vec<u8> = (0..1000).map(|i| (i % 251) as u8).collect();
        let had = |n: usize| match n {
            400 => "HTTP/1.1 200 OK\r\nContent-Length: 400\r\nConnection: close\r\n\r\n",
            _ => "HTTP/1.1 200 OK\r\nContent-Length: 1000\r\nConnection: close\r\n\r\n",
        };
        for got in [400, 1000] {
            let (url, log) = fake_disk(vec![
                DiskStep::Hang(1000),
                DiskStep::Reply(had(got)),
                DiskStep::Reply(CREATED),
            ])
            .await;
            let file = DiskFile::Memory(bytes.clone().into());
            let location = client()
                .disk_put_timed(&url, &file, 1000, false, Arc::new(|_| {}), FAST_DISK)
                .await
                .unwrap();
            assert_eq!(location, "disk:/x.bin");
            let log = log.lock().unwrap();
            assert_eq!((log.len(), log[1].0.as_str()), (3, "HEAD"));
            assert_eq!(log[2].2, bytes[got..]);
        }
    }

    async fn open_disk_file(
        path: &std::path::Path,
        size: u64,
        stamp: Option<std::time::SystemTime>,
    ) -> Result<DiskFile, WebError> {
        let file = std::fs::File::open(path).map_err(WebError::Read)?;
        let source = DiskFile::from_open(file, stamp.ok_or(WebError::FileChanged)?);
        source.check(size).await?;
        Ok(source)
    }

    /// A broken upload asks the Disk how much it has and sends the rest of the file from there.
    #[tokio::test]
    async fn a_broken_upload_to_yandex_disk_goes_on() {
        let size = 300_000;
        let bytes: Vec<u8> = (0..size).map(|i| (i % 253) as u8).collect();
        let path = std::env::temp_dir().join(format!("mostik-disk-{}.bin", std::process::id()));
        std::fs::write(&path, &bytes).unwrap();
        let (url, log) = fake_disk(vec![
            DiskStep::Cut(1000),
            DiskStep::Reply("HTTP/1.1 200 OK\r\nContent-Length: 100000\r\nConnection: close\r\n\r\n"),
            DiskStep::Reply(CREATED),
        ])
        .await;
        let stamp = std::fs::metadata(&path).unwrap().modified().unwrap();
        let file = open_disk_file(&path, size as u64, Some(stamp)).await.unwrap();
        let location = client()
            .disk_put_timed(&url, &file, size as u64, false, Arc::new(|_| {}), FAST_DISK)
            .await
            .unwrap();
        assert_eq!(location, "disk:/x.bin");
        let log = log.lock().unwrap();
        assert_eq!(log[1].0, "HEAD");
        let range = format!("bytes 100000-{}/{size}", size - 1);
        assert_eq!((log[2].0.as_str(), log[2].1.as_deref()), ("PUT", Some(range.as_str())));
        assert_eq!(log[2].2, bytes[100_000..]);
        let _ = std::fs::remove_file(&path);
    }

    #[tokio::test]
    async fn a_resume_uses_the_open_file_even_if_the_path_is_replaced() {
        let path = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        std::fs::write(&path, b"original").unwrap();
        let stamp = std::fs::metadata(&path).unwrap().modified().unwrap();
        let file = open_disk_file(&path, 8, Some(stamp)).await.unwrap();
        let (url, log) = fake_disk(vec![
            DiskStep::Cut(1),
            DiskStep::Reply("HTTP/1.1 200 OK\r\nContent-Length: 3\r\nConnection: close\r\n\r\n"),
            DiskStep::Reply(CREATED),
        ])
        .await;
        let swapped = path.clone();
        let progress = Arc::new(move |at| {
            if at == 3 {
                std::fs::rename(&swapped, swapped.with_extension("old")).unwrap();
                std::fs::write(&swapped, b"replaced").unwrap();
            }
        });
        client()
            .disk_put_timed(&url, &file, 8, false, progress, FAST_DISK)
            .await
            .unwrap();
        assert_eq!(log.lock().unwrap()[2].2, b"ginal");
        drop(file);
        std::fs::remove_file(&path).unwrap();
        std::fs::remove_file(path.with_extension("old")).unwrap();
    }

    #[tokio::test]
    async fn a_busy_upload_cursor_does_not_block_metadata_checks() {
        let path = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        std::fs::write(&path, b"original").unwrap();
        let stamp = std::fs::metadata(&path).unwrap().modified().unwrap();
        let source = open_disk_file(&path, 8, Some(stamp)).await.unwrap();
        let DiskFile::Open { cursor, .. } = &source else {
            unreachable!()
        };
        let busy = cursor.clone();
        let (locked, holding) = tokio::sync::oneshot::channel();
        let (release, released) = std::sync::mpsc::channel();
        let holder = std::thread::spawn(move || {
            let _guard = busy.lock().unwrap();
            let _ = locked.send(());
            let _ = released.recv();
        });
        holding.await.unwrap();
        tokio::time::timeout(Duration::from_secs(2), source.check(8))
            .await
            .unwrap()
            .unwrap();
        std::fs::write(&path, b"short").unwrap();
        assert!(matches!(source.check(8).await, Err(WebError::FileChanged)));
        release.send(()).unwrap();
        holder.join().unwrap();
        std::fs::remove_file(path).unwrap();
    }

    #[tokio::test]
    async fn a_changed_file_stops_before_sending_a_suffix() {
        let path = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        std::fs::write(&path, b"original").unwrap();
        let stamp = std::fs::metadata(&path).unwrap().modified().unwrap();
        assert!(matches!(
            open_disk_file(&path, 7, Some(stamp)).await,
            Err(WebError::FileChanged)
        ));
        let file = open_disk_file(&path, 8, Some(stamp)).await.unwrap();
        let (url, log) = fake_disk(vec![
            DiskStep::Reply("HTTP/1.1 200 OK\r\nContent-Length: 3\r\nConnection: close\r\n\r\n"),
            DiskStep::Reply(CREATED),
        ])
        .await;
        let changed = path.clone();
        let progress = Arc::new(move |at| {
            if at == 3 {
                std::fs::write(&changed, b"modified").unwrap();
                std::fs::File::options()
                    .write(true)
                    .open(&changed)
                    .unwrap()
                    .set_modified(stamp - Duration::from_secs(60))
                    .unwrap();
            }
        });
        let result = client().disk_put_timed(&url, &file, 8, true, progress, FAST_DISK).await;
        assert!(matches!(result, Err(WebError::FileChanged)));
        assert_eq!(log.lock().unwrap().len(), 1);
        std::fs::remove_file(path).unwrap();
    }

    /// A retry of the sending goes on at the address of the try before: it asks the Disk first
    /// how much it has, and sends only the rest (#65).
    #[tokio::test]
    async fn a_retry_goes_on_where_the_disk_got_to() {
        let size = 2000;
        let bytes: Vec<u8> = (0..size).map(|i| (i % 251) as u8).collect();
        let (url, log) = fake_disk(vec![
            DiskStep::Reply("HTTP/1.1 200 OK\r\nContent-Length: 1500\r\nConnection: close\r\n\r\n"),
            DiskStep::Reply(CREATED),
        ])
        .await;
        let file = DiskFile::Memory(bytes.clone().into());
        let location = client()
            .disk_put_timed(&url, &file, size as u64, true, Arc::new(|_| {}), FAST_DISK)
            .await
            .unwrap();
        assert_eq!(location, "disk:/x.bin");
        let log = log.lock().unwrap();
        assert_eq!(log[0].0, "HEAD");
        assert_eq!(log[1].1.as_deref(), Some("bytes 1500-1999/2000"));
        assert_eq!(log[1].2, bytes[1500..]);
    }

    /// Breaks that each got further do not use up the tries: only the ones in a row that got
    /// nowhere count (#65).
    #[tokio::test]
    async fn breaks_that_get_further_do_not_use_up_the_tries() {
        let size = 10_000;
        let bytes: Vec<u8> = (0..size).map(|i| (i % 251) as u8).collect();
        let has = |n: usize| -> &'static str {
            Box::leak(format!("HTTP/1.1 200 OK\r\nContent-Length: {n}\r\nConnection: close\r\n\r\n").into_boxed_str())
        };
        // Four breaks with three tries: each one after more of the file got there.
        let mut steps = Vec::new();
        for got in [1000, 2000, 3000, 4000] {
            steps.push(DiskStep::Cut(500));
            steps.push(DiskStep::Reply(has(got)));
        }
        steps.push(DiskStep::Reply(CREATED));
        let (url, _) = fake_disk(steps).await;
        let file = DiskFile::Memory(bytes.into());
        let location = client()
            .disk_put_timed(&url, &file, size as u64, false, Arc::new(|_| {}), FAST_DISK)
            .await
            .unwrap();
        assert_eq!(location, "disk:/x.bin");
        // Four breaks in a row that get nowhere are too many.
        let mut steps = Vec::new();
        for _ in 0..4 {
            steps.push(DiskStep::Cut(0));
            steps.push(DiskStep::Reply(has(0)));
        }
        let (url, _) = fake_disk(steps).await;
        let file = DiskFile::Memory(vec![1; 10].into());
        let result = client()
            .disk_put_timed(&url, &file, 10, false, Arc::new(|_| {}), FAST_DISK)
            .await;
        assert!(result.is_err());
    }

    /// A `PUT` that stops taking bytes before the end of the file (the connection died on the
    /// way, and nothing tells it) is broken off and goes on like a broken one, telling `progress`
    /// meanwhile that the upload is alive (#65).
    #[tokio::test]
    async fn a_put_that_stalls_goes_on() {
        // More than the socket buffers take in: the rest of the body stays unsent.
        let size = 24 * 1024 * 1024;
        let bytes: Vec<u8> = (0..size).map(|i| (i % 251) as u8).collect();
        let (url, log) = fake_disk(vec![
            DiskStep::Hang(1000),
            DiskStep::Reply("HTTP/1.1 200 OK\r\nContent-Length: 1000\r\nConnection: close\r\n\r\n"),
            DiskStep::Reply(CREATED),
        ])
        .await;
        let calls = Arc::new(Mutex::new(Vec::new()));
        let seen = calls.clone();
        let file = DiskFile::Memory(bytes.clone().into());
        let started = std::time::Instant::now();
        let location = client()
            .disk_put_timed(
                &url,
                &file,
                size as u64,
                false,
                Arc::new(move |n| seen.lock().unwrap().push(n)),
                FAST_DISK,
            )
            .await
            .unwrap();
        assert_eq!(location, "disk:/x.bin");
        // Not after the fake Disk lets the stalled connection go, 30 s on.
        assert!(started.elapsed() < Duration::from_secs(10), "{:?}", started.elapsed());
        let log = log.lock().unwrap();
        assert_eq!(log[1].0, "HEAD");
        let range = format!("bytes 1000-{}/{size}", size - 1);
        assert_eq!(log[2].1.as_deref(), Some(range.as_str()));
        assert_eq!(log[2].2, bytes[1000..]);
        // The break said the upload was alive, at where the Disk was known to be.
        assert!(calls.lock().unwrap().contains(&0));
    }

    /// A full Disk is told at once, without going on.
    #[tokio::test]
    async fn a_full_yandex_disk_stops_the_upload() {
        let (url, log) = fake_disk(vec![DiskStep::Reply(
            "HTTP/1.1 507 Insufficient Storage\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        )])
        .await;
        let file = DiskFile::Memory(vec![1; 10].into());
        let result = client()
            .disk_put_timed(&url, &file, 10, false, Arc::new(|_| {}), FAST_DISK)
            .await;
        assert!(matches!(result, Err(WebError::DiskFull)));
        assert_eq!(log.lock().unwrap().len(), 1);
    }

    /// A redirect from the Disk is refused, not followed: neither the file nor the question how much
    /// of it is there goes to another address (#108). The error does not name the address either.
    #[tokio::test]
    async fn an_upload_to_yandex_disk_follows_no_redirect() {
        let (elsewhere, followed) = fake_disk(vec![DiskStep::Reply(CREATED), DiskStep::Reply(CREATED)]).await;
        let redirect: &'static str = Box::leak(
            format!(
                "HTTP/1.1 307 Temporary Redirect\r\nLocation: {elsewhere}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            )
            .into_boxed_str(),
        );
        let (url, _) = fake_disk(vec![DiskStep::Reply(redirect), DiskStep::Reply(redirect)]).await;
        let file = DiskFile::Memory(vec![1; 10].into());
        let put = client()
            .disk_put_timed(&url, &file, 10, false, Arc::new(|_| {}), FAST_DISK)
            .await;
        assert!(matches!(put, Err(WebError::BadResponse(_))), "{put:?}");
        let asked = client().disk_offset_checked(&url).await;
        assert!(matches!(asked, Err(WebError::BadResponse(_))), "{asked:?}");
        assert!(followed.lock().unwrap().is_empty());
        // Nothing listens there any more: the error is of the connection.
        let gone = client()
            .disk_offset_checked("http://127.0.0.1:1/upload-target/x")
            .await
            .unwrap_err();
        assert!(!gone.to_string().contains("upload-target"), "{gone}");
    }

    #[test]
    fn transfer_time_grows_with_the_size() {
        assert_eq!(transfer_timeout(0), Duration::from_secs(60));
        assert_eq!(transfer_timeout(60 * SLOWEST_TRANSFER), Duration::from_secs(120));
        assert_eq!(transfer_timeout(u64::MAX), MAX_TRANSFER_TIME);
    }

    #[test]
    fn percent_coding() {
        assert_eq!(
            encode_uri_component("Отчёт (1)!.pdf"),
            "%D0%9E%D1%82%D1%87%D1%91%D1%82%20(1)!.pdf"
        );
        assert_eq!(encode_uri_component("a/b?c#d&e*f'~"), "a%2Fb%3Fc%23d%26e%2Af'~");
        assert_eq!(
            encode_uri_component("<b>a b\n#&</b>"),
            "%3Cb%3Ea%20b%0A%23%26%3C%2Fb%3E"
        );
        assert_eq!(percent_decode("disk%2Fabc-1"), "disk/abc-1");
        assert_eq!(percent_decode("%D1%84%D0%B0%D0%B9%D0%BB"), "файл");
        assert_eq!(percent_decode("bad%2"), "bad%2");
        assert_eq!(percent_decode("%zz%+5"), "%zz%+5");
        assert_eq!(percent_decode("%FF"), "\u{FFFD}");
        assert_eq!(percent_decode("plain"), "plain");
        let name = "Отчёт за май (итог) #2 100%.docx";
        assert_eq!(percent_decode(&encode_uri_component(name)), name);
    }

    #[test]
    fn parses_csrf_variants() {
        assert_eq!(parse_csrf(r#"{"token":"t1"}"#).as_deref(), Some("t1"));
        assert_eq!(parse_csrf(r#"{"data":{"csrf_token":"t2"}}"#).as_deref(), Some("t2"));
        assert_eq!(parse_csrf("t3:1700000000").as_deref(), Some("t3:1700000000"));
        assert_eq!(parse_csrf("<html> login </html>"), None);
    }

    #[test]
    fn content_range_gives_the_bytes_and_the_size() {
        assert_eq!(content_range("bytes 0-99/1000"), Some((0, 99, Some(1000))));
        assert_eq!(content_range("bytes 500-999/*"), Some((500, 999, None)));
        assert_eq!(content_range("bytes 5-4/10"), None);
        assert_eq!(content_range("bytes 0-10/10"), None);
        assert_eq!(content_range("bytes */1000"), None);
        assert_eq!(content_range("items 0-1/2"), None);
        assert_eq!(content_range(""), None);
    }

    #[test]
    fn a_part_is_cut_from_what_the_storage_sends() {
        let from = |from, to| Some(ByteRange::From { from, to });
        // `seen` is checked on its own below: here, the rest of the plan.
        let plan = |skip, first, length, total| (skip, first, length, total);
        let part_plan =
            |range, part, length| part_plan(range, part, length).map(|p: Plan| (p.skip, p.first, p.length, p.total));
        // A part as asked: given whole, the size from the header.
        assert_eq!(
            part_plan(from(100, None), Some("bytes 100-999/1000"), Some(900)).unwrap(),
            plan(0, 100, Some(900), Some(1000))
        );
        // A shorter part than asked: as much as came, the size of the file still known.
        assert_eq!(
            part_plan(from(0, None), Some("bytes 0-99/1000"), Some(100)).unwrap(),
            plan(0, 0, Some(100), Some(1000))
        );
        // A longer one: cut at the end asked for.
        assert_eq!(
            part_plan(from(0, Some(9)), Some("bytes 0-99/*"), Some(100)).unwrap(),
            plan(0, 0, Some(10), None)
        );
        // The last bytes: wherever the storage says they begin.
        assert_eq!(
            part_plan(Some(ByteRange::Last(2)), Some("bytes 8-9/10"), Some(2)).unwrap(),
            plan(0, 8, Some(2), Some(10))
        );
        // A wider part than the last bytes asked: the bytes before them are read past.
        assert_eq!(
            part_plan(Some(ByteRange::Last(2)), Some("bytes 6-9/10"), Some(4)).unwrap(),
            plan(2, 8, Some(2), Some(10))
        );
        // One that begins after them, ends before them, or answers none of them, is no answer.
        for answer in ["bytes 9-9/10", "bytes 0-3/10"] {
            assert!(
                part_plan(Some(ByteRange::Last(2)), Some(answer), Some(1)).is_err(),
                "{answer}"
            );
        }
        assert!(part_plan(Some(ByteRange::Last(0)), Some("bytes 9-9/10"), Some(1)).is_err());
        // Of a file of unknown size, the last bytes are where the storage says.
        assert_eq!(
            part_plan(Some(ByteRange::Last(2)), Some("bytes 8-9/*"), Some(2)).unwrap(),
            plan(0, 8, Some(2), None)
        );
        assert!(super::part_plan(None, Some(&format!("bytes 0-{}/*", u64::MAX)), None).is_err());
        // The last bytes of a file of unknown size: the end of the part is its end.
        assert_eq!(
            part_plan(Some(ByteRange::Last(2)), Some("bytes 6-9/*"), Some(4)).unwrap(),
            plan(2, 8, Some(2), None)
        );
        // How much of the file the storage showed, before the part is cut to what was asked.
        let seen = |range, part: &str| super::part_plan(range, Some(part), None).unwrap().seen;
        assert_eq!(seen(from(8, Some(9)), "bytes 8-11/*"), 12);
        assert_eq!(seen(Some(ByteRange::Last(2)), "bytes 6-9/*"), 10);
        // Another range than asked is no answer.
        assert!(part_plan(from(100, None), Some("bytes 0-99/1000"), Some(100)).is_err());
        assert!(part_plan(None, Some("bytes 5-9/10"), Some(5)).is_err());
        assert!(part_plan(from(100, None), Some("nonsense"), Some(100)).is_err());
        // The whole file instead: read past the bytes before the range.
        assert_eq!(
            part_plan(from(100, None), None, Some(1000)).unwrap(),
            plan(100, 100, Some(900), Some(1000))
        );
        assert_eq!(
            part_plan(from(100, Some(199)), None, Some(1000)).unwrap(),
            plan(100, 100, Some(100), Some(1000))
        );
        assert_eq!(
            part_plan(Some(ByteRange::Last(2)), None, Some(10)).unwrap(),
            plan(8, 8, Some(2), Some(10))
        );
        assert_eq!(
            part_plan(Some(ByteRange::Last(50)), None, Some(10)).unwrap(),
            plan(0, 0, Some(10), Some(10))
        );
        assert_eq!(part_plan(None, None, Some(10)).unwrap(), plan(0, 0, Some(10), Some(10)));
        // A whole file of unknown size: as it comes, from its start, whatever was asked.
        for range in [None, from(100, None), Some(ByteRange::Last(5))] {
            assert_eq!(part_plan(range, None, None).unwrap(), plan(0, 0, None, None));
        }
        for range in [from(1000, None), Some(ByteRange::Last(0))] {
            assert!(matches!(
                part_plan(range, None, Some(1000)),
                Err(WebError::OutOfRange(Some(1000)))
            ));
        }
        assert_eq!(from(5, None).unwrap().header(), "bytes=5-");
        assert_eq!(from(5, Some(9)).unwrap().header(), "bytes=5-9");
        assert_eq!(ByteRange::Last(9).header(), "bytes=-9");
        assert_eq!(unsatisfied_size("bytes */1000"), Some(1000));
        assert_eq!(unsatisfied_size("bytes */*"), None);
    }

    /// A storage on a local port that answers each request, on a connection of its own, with the
    /// next of `answers`, given whole. Returns its address and the heads of the requests it got.
    async fn storage(answers: Vec<&'static str>) -> (reqwest::Url, Arc<std::sync::Mutex<Vec<String>>>) {
        use tokio::io::AsyncReadExt;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/file_shortterm/disk/f", listener.local_addr().unwrap())
            .parse()
            .unwrap();
        let asked = Arc::new(std::sync::Mutex::new(Vec::new()));
        let heads = asked.clone();
        tokio::spawn(async move {
            for answer in answers {
                let Ok((mut s, _)) = listener.accept().await else {
                    return;
                };
                // The whole head, however many reads it takes.
                let (mut head, mut buf) = (Vec::new(), [0u8; 512]);
                while !head.windows(4).any(|w| w == b"\r\n\r\n") && head.len() < 16 * 1024 {
                    match s.read(&mut buf).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => head.extend_from_slice(&buf[..n]),
                    }
                }
                heads
                    .lock()
                    .unwrap()
                    .push(String::from_utf8_lossy(&head).to_ascii_lowercase());
                let _ = s.write_all(answer.as_bytes()).await;
            }
        });
        (url, asked)
    }

    /// Bytes `range` of a file as `answer` of the storage gives them, through the request the
    /// client makes; and the head of that request.
    async fn read_part(
        answer: &'static str,
        range: Option<ByteRange>,
        limit: u64,
    ) -> (Result<(Vec<u8>, FilePart), WebError>, String) {
        let (url, asked) = storage(vec![answer]).await;
        let read = async {
            let download = client().open_range(url, limit, STALL_TIMEOUT, range).await?;
            let mut part = FilePart::new(download, range)?;
            let mut got = Vec::new();
            while let Some(chunk) = part.next().await? {
                got.extend_from_slice(&chunk);
            }
            Ok((got, part))
        };
        let result = read.await;
        let head = asked.lock().unwrap().pop().unwrap_or_default();
        (result, head)
    }

    fn from(from: u64, to: Option<u64>) -> Option<ByteRange> {
        Some(ByteRange::From { from, to })
    }

    /// A download the storage breaks off goes on from where it stopped, whatever the storage answers with,
    /// and is given up only when nothing more comes.
    #[tokio::test]
    async fn a_download_broken_off_goes_on() {
        const START: &str = "HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\n0123";
        const BUSY: &str = "HTTP/1.1 503 Service Unavailable\r\nConnection: close\r\nContent-Length: 0\r\n\r\n";
        let save = async |answers: Vec<&'static str>| {
            let (url, asked) = storage(answers).await;
            let mut out = Vec::new();
            let short = Duration::from_millis(1);
            let saved = client().save(url, &mut out, 1000, STALL_TIMEOUT, short).await;
            let asked: Vec<bool> = asked
                .lock()
                .unwrap()
                .iter()
                .map(|h| h.contains("range: bytes=4-"))
                .collect();
            (saved, String::from_utf8(out).unwrap(), asked)
        };
        let part = "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 4-9/10\r\nContent-Length: 6\r\n\r\n456789";
        let (saved, out, asked) = save(vec![START, BUSY, part]).await;
        assert_eq!((saved.unwrap(), out.as_str()), (10, "0123456789"));
        assert_eq!(asked, [false, true, true]);
        // The whole file again: what is there is not written twice.
        let whole = "HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\n0123456789";
        assert_eq!(save(vec![START, whole]).await.1, "0123456789");
        // Another file, or no more of it.
        let another = "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 4-7/8\r\nContent-Length: 4\r\n\r\nabcd";
        let (saved, out, _) = save(vec![START, another]).await;
        assert!(saved.is_err());
        assert_eq!(out, "0123");
        let (saved, _, asked) = save(vec![START, BUSY, BUSY, BUSY, part]).await;
        assert!(matches!(saved, Err(WebError::Unavailable { .. })), "{saved:?}");
        assert_eq!(asked.len(), 4);
        // Parts of a file whose size is not said: all of them, up to where the storage has no more.
        let begun = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\n0123\r\n";
        let more = "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 4-7/*\r\nContent-Length: 4\r\n\r\n4567";
        let last = "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 8-9/*\r\nContent-Length: 2\r\n\r\n89";
        let none = "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Length: 0\r\n\r\n";
        let (saved, out, _) = save(vec![begun, more, last, none]).await;
        assert_eq!((saved.unwrap(), out.as_str()), (10, "0123456789"));
        // Nor once the storage has named another size.
        let other = "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */20\r\nContent-Length: 0\r\n\r\n";
        let (saved, ..) = save(vec![begun, more, other, none, none, none]).await;
        assert!(matches!(saved, Err(WebError::Stalled)), "{saved:?}");
        // One broken off in the middle of its part is not whole.
        let broken = "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 4-9/*\r\nContent-Length: 6\r\n\r\n45";
        let (saved, ..) = save(vec![begun, broken, none, none, none, none]).await;
        assert!(matches!(saved, Err(WebError::Stalled)), "{saved:?}");
        let short = "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 4-9/10\r\nContent-Length: 6\r\n\r\n";
        let (saved, ..) = save(vec![START, short, short, short, short]).await;
        assert!(matches!(saved, Err(WebError::Stalled | WebError::Http(_))), "{saved:?}");
        // The first request is not repeated here.
        let (saved, _, asked) = save(vec![BUSY, whole]).await;
        assert!(saved.is_err());
        assert_eq!(asked.len(), 1);
    }

    #[tokio::test]
    async fn a_part_comes_as_asked_whatever_the_storage_sends() {
        let (got, head) = read_part(
            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 2-5/10\r\nContent-Length: 4\r\n\r\n2345",
            from(2, None),
            1000,
        )
        .await;
        let (got, part) = got.unwrap();
        assert!(head.contains("\r\nrange: bytes=2-\r\n"), "{head}");
        assert_eq!(
            (got.as_slice(), part.first, part.length, part.total),
            (&b"2345"[..], 2, Some(4), Some(10))
        );
        // No range asked: none goes.
        let (got, head) = read_part("HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\n0123456789", None, 1000).await;
        assert!(!head.contains("range:"), "{head}");
        assert_eq!(got.unwrap().0, b"0123456789");
        // The whole file instead of the part: the bytes before it and after it are not given.
        let (got, head) = read_part(
            "HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\n0123456789",
            from(3, Some(6)),
            1000,
        )
        .await;
        let (got, part) = got.unwrap();
        assert!(head.contains("\r\nrange: bytes=3-6\r\n"), "{head}");
        assert_eq!(
            (got.as_slice(), part.length, part.total),
            (&b"3456"[..], Some(4), Some(10))
        );
        // The last bytes of a whole file: by its real size.
        let (got, head) = read_part(
            "HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\n0123456789",
            Some(ByteRange::Last(2)),
            1000,
        )
        .await;
        let (got, part) = got.unwrap();
        assert!(head.contains("\r\nrange: bytes=-2\r\n"), "{head}");
        assert_eq!((got.as_slice(), part.first), (&b"89"[..], 8));
        // A wider part than the last bytes asked: cut to them.
        let (got, _) = read_part(
            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 6-9/10\r\nContent-Length: 4\r\n\r\n6789",
            Some(ByteRange::Last(2)),
            1000,
        )
        .await;
        let (got, part) = got.unwrap();
        assert_eq!((got.as_slice(), part.first), (&b"89"[..], 8));
        // A whole file of unknown size goes as it comes, from its start.
        let (got, _) = read_part(
            "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n0123456789",
            from(5, None),
            1000,
        )
        .await;
        let (got, part) = got.unwrap();
        assert_eq!(
            (got.as_slice(), part.first, part.length, part.total),
            (&b"0123456789"[..], 0, None, None)
        );
    }

    #[tokio::test]
    async fn a_part_broken_off_is_an_error_not_its_end() {
        let (cut, _) = read_part(
            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 2-5/10\r\nContent-Length: 4\r\nConnection: close\r\n\r\n23",
            from(2, None),
            1000,
        )
        .await;
        assert!(cut.is_err());
        let (past, _) = read_part(
            "HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\n0123456789",
            from(10, None),
            1000,
        )
        .await;
        assert!(matches!(past, Err(WebError::OutOfRange(Some(10)))));
        // The storage's own 416 gives the size, when it says it.
        let (past, _) = read_part(
            "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */10\r\nContent-Length: 0\r\n\r\n",
            from(10, None),
            1000,
        )
        .await;
        assert!(matches!(past, Err(WebError::OutOfRange(Some(10)))));
        let (past, _) = read_part(
            "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Length: 0\r\n\r\n",
            from(10, None),
            1000,
        )
        .await;
        assert!(matches!(past, Err(WebError::OutOfRange(None))));
    }

    #[tokio::test]
    async fn the_headers_of_a_file_are_read_where_they_are_not_through_its_cursor() {
        use std::io::{Seek, Write};
        let path = std::env::temp_dir().join(format!("mostik-read-at-{}", std::process::id()));
        std::fs::File::create(&path).unwrap().write_all(b"0123456789").unwrap();
        let mut opened = std::fs::File::open(&path).unwrap();
        let modified = opened.metadata().unwrap().modified().unwrap();
        // An upload has got to byte 3.
        opened.seek(std::io::SeekFrom::Start(3)).unwrap();
        let handle = opened.try_clone().unwrap();
        let file = DiskFile::from_open(opened, modified);
        assert_eq!(file.read_at(6, 3).await.as_deref(), Some(&b"678"[..]));
        assert_eq!(file.read_at(8, 5).await, None);
        #[cfg(unix)]
        assert_eq!((&handle).stream_position().unwrap(), 3);
        // And the whole of it still reads from its start.
        assert_eq!(file.read(10, 100).await.unwrap(), &b"0123456789"[..]);
        drop(handle);
        let _ = std::fs::remove_file(path);
    }

    #[tokio::test]
    async fn the_limit_is_of_the_whole_file_not_of_the_part() {
        // A small part of a file over the limit: refused before a byte of it is given.
        let (url, _) = storage(vec![
            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-3/500000\r\nContent-Length: 4\r\n\r\n0123",
            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 8-11/*\r\nContent-Length: 4\r\n\r\n89ab",
            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 8-11/*\r\nContent-Length: 4\r\n\r\n89ab",
        ])
        .await;
        let download = client()
            .open_range(url.clone(), 66_000, STALL_TIMEOUT, from(0, Some(3)))
            .await
            .unwrap();
        assert!(matches!(
            FilePart::new(download, from(0, Some(3))),
            Err(WebError::TooLarge(66_000))
        ));
        // Of a file of unknown size: where the part the storage sent ends, also when fewer bytes of
        // it were asked.
        let download = client()
            .open_range(url.clone(), 10, STALL_TIMEOUT, from(8, None))
            .await
            .unwrap();
        assert!(matches!(
            FilePart::new(download, from(8, None)),
            Err(WebError::TooLarge(10))
        ));
        let download = client()
            .open_range(url, 10, STALL_TIMEOUT, from(8, Some(9)))
            .await
            .unwrap();
        assert!(matches!(
            FilePart::new(download, from(8, Some(9))),
            Err(WebError::TooLarge(10))
        ));
        let (part, _) = read_part(
            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-3/10\r\nContent-Length: 4\r\n\r\n0123",
            from(0, None),
            10,
        )
        .await;
        assert!(part.is_ok());
    }

    proptest::proptest! {
        #![proptest_config(crate::fuzz::config())]

        /// The page of the web client and the short answers are text of the server too.
        #[test]
        fn pages_and_short_answers_of_any_shape_are_read(
            start in crate::fuzz::hostile(),
            value in proptest::sample::select(vec!["1", "\"1\"", "true", "\"", "null", "{\"base\":{\"enableDelayedMessages\":true}}", ""]),
            end in crate::fuzz::hostile(),
        ) {
            for key in ["puid", "loggedIn", "serviceId", "flags"] {
                let page = format!("{start}{{\"puid\":\"1\",\"loggedIn\":true,\"{key}\":{value}{end}}}");
                if let Ok(params) = parse_page_params(&page) {
                    assert!(params.puid.bytes().all(|b| b.is_ascii_digit()));
                }
            }
            let text = format!("{start}{value}{end}");
            for body in [format!("{{\"token\":{value}}}"), text.clone()] {
                parse_csrf(&body);
                logged_answer(UPLOAD_TO_DISK, &body);
            }
            percent_decode(&text);
            let base = reqwest::Url::parse("https://files.messenger.yandex.net/a").unwrap();
            if let Ok(value) = HeaderValue::from_str(&text) {
                let headers = HeaderMap::from_iter([(LOCATION, value)]);
                if let Ok(next) = redirect_target(&base, &headers) {
                    assert!(yandex_https(&next), "{next}");
                }
            }
            if let Ok(url) = file_url(&text, Some(&end)) {
                assert_eq!(url.host_str(), Some(FILES_HOST));
                assert!(url.path().starts_with("/file_shortterm/"), "{url}");
            }
        }

        /// The part planned is within what was asked, whatever range the storage says it sends.
        #[test]
        fn a_part_is_planned_from_any_numbers(
            numbers in proptest::array::uniform3(proptest::prop_oneof![0..9u64, u64::MAX - 9..=u64::MAX]),
            asked in proptest::array::uniform2(proptest::prop_oneof![0..9u64, u64::MAX - 9..=u64::MAX]),
            sized in proptest::bool::ANY,
        ) {
            let [first, last, total] = numbers;
            let total = if sized { total.to_string() } else { "*".to_owned() };
            let part = format!("bytes {first}-{last}/{total}");
            // A player's range that ends before it begins is not asked for.
            let (from, to) = (asked[0].min(asked[1]), asked[0].max(asked[1]));
            for range in [
                None,
                Some(ByteRange::Last(to)),
                Some(ByteRange::From { from, to: None }),
                Some(ByteRange::From { from, to: Some(to) }),
            ] {
                for (part, length) in [(Some(part.as_str()), None), (None, Some(first)), (None, None)] {
                    if let (Ok(plan), Some(ByteRange::From { from, .. })) = (part_plan(range, part, length), range) {
                        assert!(plan.first == from || length.is_none() && part.is_none(), "{plan:?}");
                    }
                }
            }
        }
    }
}
