//! Video files of messages played in the window, as in Slack. WebKitGTK plays a `<video>` through
//! GStreamer, which reads only http(s), file and blob addresses and refuses the app's own scheme
//! (`mostikfile`). So a video goes through a small HTTP server on the loopback: each video the UI
//! asks to play gets an address with a random token of its own, good for that file of a message
//! of this account and while the session lasts. The server answers a `Range` by asking Telemost for
//! that part alone, so seeking does not load the whole file. The session's cookies and the
//! storage's addresses never reach the page (the ids of the files it has anyway, as of pictures).

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use mostik_ipc::cmd::{self, Args, FileArgs, Out};
use mostik_yandex::diag::id_pattern;
use mostik_yandex::web::{ByteRange, FilePart, WebError};
use tauri::{AppHandle, Manager};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use super::files::Owner;
use super::{AppState, live};

/// The videos the UI may play, by their tokens.
static VIDEOS: LazyLock<Registry> = LazyLock::new(Registry::default);

/// The port of the server, once it has started.
static PORT: tokio::sync::OnceCell<u16> = tokio::sync::OnceCell::const_new();

/// How many videos keep their addresses: a page shows a few dozen at most.
const KEPT: usize = 64;

/// How many requests are served at once; a paused video holds its own.
static CONNECTIONS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(16);

/// The largest request head read; a player's is a few hundred bytes.
const HEAD_LIMIT: usize = 8 * 1024;

/// How long a request head may take to come.
const HEAD_TIMEOUT: Duration = Duration::from_secs(10);

/// How long a piece of the video may wait for the player to take it: a player gone quiet does not
/// hold a connection of the server for ever.
const WRITE_TIMEOUT: Duration = Duration::from_secs(30);

/// How many times in a row Telemost is asked again for the rest of a part without a byte coming:
/// a part broken off (a paused video holds its request, and the storage may drop it meanwhile) or
/// shorter than asked goes on from where it stopped.
const RESUMES: u32 = 3;

/// How many requests over [`CONNECTIONS`] are still read, to answer them that the server is busy
/// rather than leave the player waiting.
static REFUSALS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(8);

/// How much of what a transfer read last is kept with it when the player leaves it (see [`Parked`]):
/// WebKit asks again before where it closed the connection, by what its buffers held: some hundred
/// kilobytes on a slow network, up to some 9 MB on a fast one.
const PARKED_BYTES: usize = 10 * 1024 * 1024;

/// How long a transfer the player left waits for it to come back (see [`Parked`]).
const PARKED_FOR: Duration = Duration::from_secs(20);

/// How many transfers are kept at most: one for each video playing.
const PARKED_MOST: usize = 3;

/// How long a request waits for the transfer of its video going on to be parked, and how often it
/// looks: WebKit asks again a few milliseconds before that transfer sees its connection closed.
const PARK_WAIT: Duration = Duration::from_millis(40);
const PARK_LOOK: Duration = Duration::from_millis(5);

/// How many requests of each video address are being answered (see [`Answering`]).
static ANSWERING: LazyLock<Mutex<HashMap<String, usize>>> = LazyLock::new(Mutex::default);

/// A request of a video address being answered, counted while it lives.
struct Answering(String);

impl Answering {
    fn new(token: &str) -> Self {
        if let Ok(mut all) = ANSWERING.lock() {
            *all.entry(token.to_owned()).or_default() += 1;
        }
        Self(token.to_owned())
    }

    /// Whether another request of `token` than the one asking is being answered.
    fn others(token: &str) -> bool {
        ANSWERING.lock().is_ok_and(|all| all.get(token).is_some_and(|&n| n > 1))
    }
}

impl Drop for Answering {
    fn drop(&mut self) {
        if let Ok(mut all) = ANSWERING.lock()
            && let Some(n) = all.get_mut(&self.0)
        {
            *n -= 1;
            if *n == 0 {
                all.remove(&self.0);
            }
        }
    }
}

/// Looks for a parked transfer with `look` (`Some` once it has decided) as long as another
/// transfer of the video may still be parked (`busy`), [`PARK_WAIT`] at most.
async fn wait_parked<T>(mut look: impl FnMut() -> Option<Option<T>>, busy: impl Fn() -> bool) -> Option<T> {
    let until = tokio::time::Instant::now() + PARK_WAIT;
    loop {
        if let Some(found) = look() {
            return found;
        }
        if !busy() || tokio::time::Instant::now() >= until {
            return None;
        }
        tokio::time::sleep(PARK_LOOK).await;
    }
}

/// A transfer of the storage the player has left, kept a while for it to come back. WebKit takes a
/// video by `Range` requests and, its buffer full, closes the connection and asks again from about
/// there a few seconds later: each time anew from the storage that is a new connection, a wait of
/// up to a second, and on a flaky network a new chance to fail. Asked again from within what was
/// kept, the same transfer goes on.
struct Parked<P> {
    part: P,
    /// Where in the file the next byte of `part` is.
    pos: u64,
    /// The last bytes `part` gave, ending at `pos`: [`PARKED_BYTES`] at most.
    kept: std::collections::VecDeque<bytes::Bytes>,
    kept_len: usize,
    total: u64,
    /// The `Content-Type` of the answers.
    kind: String,
    since: std::time::Instant,
}

impl<P> Parked<P> {
    /// Whether it gives the bytes from `from` on: fresh, `from` within what it kept and before the
    /// end of the file (a range past it is the player's own business).
    fn gives(&self, from: u64) -> bool {
        self.since.elapsed() < PARKED_FOR
            && from <= self.pos
            && from < self.total
            && self.pos - from <= self.kept_len as u64
    }

    /// The bytes it kept from `from` on (see [`Parked::gives`]).
    fn kept_from(&self, from: u64) -> Vec<bytes::Bytes> {
        let mut skip = (self.pos - self.kept_len as u64).abs_diff(from) as usize;
        let mut out = Vec::new();
        for chunk in &self.kept {
            if skip >= chunk.len() {
                skip -= chunk.len();
                continue;
            }
            out.push(chunk.slice(skip..));
            skip = 0;
        }
        out
    }
}

/// The last bytes a transfer read, for [`Parked`].
#[derive(Default)]
struct Kept {
    chunks: std::collections::VecDeque<bytes::Bytes>,
    len: usize,
}

impl Kept {
    fn push(&mut self, chunk: bytes::Bytes) {
        if chunk.is_empty() {
            return;
        }
        self.len += chunk.len();
        self.chunks.push_back(chunk);
        // The oldest bytes go past [`PARKED_BYTES`], a piece cut where it falls.
        while self.len > PARKED_BYTES
            && let Some(front) = self.chunks.front_mut()
        {
            let over = self.len - PARKED_BYTES;
            if over >= front.len() {
                self.len -= front.len();
                self.chunks.pop_front();
            } else {
                *front = front.slice(over..);
                self.len -= over;
            }
        }
    }
}

/// The transfers left by the player, by the token of their video.
static PARKED: LazyLock<Mutex<HashMap<String, Parked<FilePart>>>> = LazyLock::new(Mutex::default);

/// The addresses given and what stops the transfers of them.
struct Registry {
    videos: Mutex<Videos>,
    /// Moves on when the addresses are forgotten: the transfers going on stop.
    stop: tokio::sync::watch::Sender<u64>,
}

impl Default for Registry {
    fn default() -> Self {
        Self {
            videos: Mutex::default(),
            stop: tokio::sync::watch::Sender::new(0),
        }
    }
}

#[derive(Default)]
struct Videos {
    tokens: HashMap<String, Video>,
    order: VecDeque<String>,
    /// Moves on at each [`Registry::forget`]: an address given before it is not kept after it.
    epoch: u64,
}

#[derive(Clone)]
struct Video {
    file_id: String,
    name: String,
    /// Whose the address is (see `files::Owner`), and the session of the connection it was given
    /// over.
    owner: Owner,
    session: u64,
}

impl Registry {
    /// What an address given from now on is kept against ([`Registry::remember`]).
    fn ticket(&self) -> u64 {
        self.videos.lock().map_or(u64::MAX, |v| v.epoch)
    }

    /// Keeps `video` under `token`, unless the addresses were forgotten since `ticket` was taken
    /// (a sign-out, a reconnection as another account) or the session of its connection has
    /// ended (`current` says): checked under the lock [`Registry::forget`] clears under.
    fn remember(&self, token: String, video: Video, ticket: u64, current: impl Fn(u64) -> bool) -> bool {
        let Ok(mut videos) = self.videos.lock() else {
            return false;
        };
        if videos.epoch != ticket || !current(video.session) {
            return false;
        }
        videos.order.push_back(token.clone());
        let over = videos.order.len().saturating_sub(KEPT);
        let old: Vec<String> = videos.order.drain(..over).collect();
        if !old.is_empty()
            && let Ok(mut parked) = PARKED.lock()
        {
            parked.retain(|t, _| !old.contains(t));
        }
        for t in old {
            videos.tokens.remove(&t);
        }
        videos.tokens.insert(token, video);
        true
    }

    /// The video of `token`, when given to `owner` in a session that has not ended.
    fn get(&self, token: &str, owner: &Owner, current: impl Fn(u64) -> bool) -> Option<Video> {
        let mut videos = self.videos.lock().ok()?;
        let video = videos
            .tokens
            .get(token)
            .filter(|v| &v.owner == owner && current(v.session))
            .cloned()?;
        // In use: the ones not asked for the longest go first.
        if let Some(at) = videos.order.iter().position(|t| t == token)
            && let Some(token) = videos.order.remove(at)
        {
            videos.order.push_back(token);
        }
        Some(video)
    }

    /// No address works any longer, and the transfers going on stop.
    fn forget(&self) {
        if let Ok(mut videos) = self.videos.lock() {
            videos.tokens.clear();
            videos.order.clear();
            videos.epoch += 1;
            self.stop.send_modify(|n| *n += 1);
        }
    }

    /// A connection of `after` replaces one of `before`: when they are not the same owner, the
    /// addresses of the one before go and its videos stop.
    fn switch(&self, before: Option<&Owner>, after: &Owner) {
        if before.is_some_and(|before| before != after) {
            self.forget();
            if let Ok(mut parked) = PARKED.lock() {
                parked.clear();
            }
        }
    }

    /// Runs `keep` under the lock [`Registry::forget`] clears under, while `token` is still given:
    /// what it keeps for the token is not kept past a sign-out.
    fn while_given(&self, token: &str, keep: impl FnOnce()) {
        if let Ok(videos) = self.videos.lock()
            && videos.tokens.contains_key(token)
        {
            keep();
        }
    }

    /// What tells a transfer that began before it to stop.
    fn watch(&self) -> tokio::sync::watch::Receiver<u64> {
        self.stop.subscribe()
    }
}

/// The session ended: no video address works any longer, and the videos playing stop.
pub(super) fn forget() {
    VIDEOS.forget();
    if let Ok(mut parked) = PARKED.lock() {
        parked.clear();
    }
}

/// A connection of `after` replaces one of `before` (see [`Registry::switch`]).
pub(super) fn switch(before: Option<&Owner>, after: &Owner) {
    VIDEOS.switch(before, after);
}

/// Whose the files of connection `live` are, and the session it was made for: not the current one,
/// for a sign-out begins a new session before it takes the connection down.
fn connection_of(live: &super::Live) -> (Owner, u64) {
    (live.owner(), live.session)
}

/// The ticket ([`Registry::ticket`]) and the connection (`connection`: its owner and session) an
/// address is given against, in that order: the addresses forgotten while the connection is
/// looked up (a sign-out, another account) are seen when it is kept ([`grant`]).
async fn against(
    registry: &Registry,
    connection: impl Future<Output = Result<(Owner, u64), String>>,
) -> Result<(u64, Owner, u64), String> {
    let ticket = registry.ticket();
    let (owner, session) = connection.await?;
    Ok((ticket, owner, session))
}

/// Keeps the address `token` of file `file_id` named `name` given over a connection of `owner`
/// made for session `session` (not the one the command began in: a sign-out begins a new
/// session before it takes the connection down), unless that has ended (`current`) or the
/// addresses were forgotten since `ticket`.
fn grant(
    registry: &Registry,
    ticket: u64,
    token: String,
    (file_id, name): (String, String),
    (owner, session): (Owner, u64),
    current: impl Fn(u64) -> bool,
) -> bool {
    let video = Video {
        file_id,
        name,
        owner,
        session,
    };
    current(session) && registry.remember(token, video, ticket, current)
}

/// The address the `<video>` of attachment `file_id` named `name` plays from. Only a file of a
/// message the UI got, as for a save (see `KnownFiles`).
#[tauri::command]
pub async fn video_address(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    args: Args<cmd::VideoAddress>,
) -> Result<Out<cmd::VideoAddress>, String> {
    let FileArgs { file_id, name } = args;
    if !mostik_yandex::web::valid_file_id(&file_id) {
        return Err("bad file identifier".into());
    }
    let connection = async { live(&state).await.map(|live| connection_of(&live)) };
    let (ticket, owner, session) = against(&VIDEOS, connection).await?;
    if !state.session.is_current(session) {
        return Err(cmd::RECONNECTING.into());
    }
    state
        .known_files
        .lock()
        .ok()
        .and_then(|known| known.rule(&owner, &file_id, &name))
        .ok_or("not a file from a message")?;
    let port = *PORT
        .get_or_try_init(|| start(app.clone()))
        .await
        .map_err(|e| format!("the video server did not start: {e}"))?;
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|e| e.to_string())?;
    let token: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    let granted = grant(&VIDEOS, ticket, token.clone(), (file_id, name), (owner, session), |s| {
        state.session.is_current(s)
    });
    if !granted {
        return Err(cmd::RECONNECTING.into());
    }
    Ok(format!("http://127.0.0.1:{port}/{token}"))
}

/// Starts the server on a free port of the loopback; returns the port. It holds the app alone,
/// nothing of a session: each request looks the session up anew.
async fn start(app: AppHandle) -> std::io::Result<u16> {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
    let port = listener.local_addr()?.port();
    tauri::async_runtime::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            };
            if let Ok(permit) = CONNECTIONS.try_acquire() {
                let app = app.clone();
                tauri::async_runtime::spawn(async move {
                    let _permit = permit;
                    serve(&app, stream, port).await;
                });
            } else if let Ok(permit) = REFUSALS.try_acquire() {
                tauri::async_runtime::spawn(async move {
                    let _permit = permit;
                    let (reader, writer) = stream.into_split();
                    refuse(reader, writer, port).await;
                });
            }
        }
    });
    Ok(port)
}

/// A request the server takes: `GET` or `HEAD` of a token, with the `Range` it asks for.
#[derive(Debug, PartialEq, Eq)]
struct Request {
    head_only: bool,
    token: String,
    range: Option<String>,
}

/// Reads request head `bytes` (complete, up to the empty line). Only `GET` and `HEAD`, of a path
/// `/<token>`, sent to this server by its address: a page of another site that got a name of the
/// loopback to point at it (DNS rebinding) names another host. A head with two `Host` or two
/// `Range` fields is not taken: which of them counts is anyone's guess.
fn parse_request(bytes: &[u8], port: u16) -> Result<Request, u16> {
    let mut headers = [httparse::EMPTY_HEADER; 32];
    let mut req = httparse::Request::new(&mut headers);
    match req.parse(bytes) {
        Ok(httparse::Status::Complete(_)) => {}
        _ => return Err(400),
    }
    let head_only = match req.method {
        Some("GET") => false,
        Some("HEAD") => true,
        _ => return Err(405),
    };
    let header = |name: &str| {
        let mut found = req.headers.iter().filter(|h| h.name.eq_ignore_ascii_case(name));
        let first = found.next();
        if found.next().is_some() {
            return Err(400u16);
        }
        Ok(first.and_then(|h| std::str::from_utf8(h.value).ok()).map(str::trim))
    };
    if header("host")? != Some(format!("127.0.0.1:{port}").as_str()) {
        return Err(403);
    }
    let range = header("range")?.map(str::to_owned);
    let token = req
        .path
        .and_then(|p| p.strip_prefix('/'))
        .map(|p| p.split(['?', '#']).next().unwrap_or_default())
        .filter(|t| t.len() == 32 && t.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or(404u16)?;
    Ok(Request {
        head_only,
        token: token.to_owned(),
        range,
    })
}

/// The bytes a `Range` header asks for. Only one range of bytes is served; a header that asks
/// otherwise is not heeded (the whole file goes, as HTTP says). Whether the file has them, the
/// storage says: the size the message gives may be off.
fn asked_range(header: Option<&str>) -> Option<ByteRange> {
    let spec = header?.trim().strip_prefix("bytes=")?;
    if spec.contains(',') {
        return None;
    }
    let (from, to) = spec.split_once('-')?;
    let (from, to) = (from.trim(), to.trim());
    if from.is_empty() {
        return to.parse().ok().map(ByteRange::Last);
    }
    let from = from.parse::<u64>().ok()?;
    let to = match to {
        "" => None,
        to => Some(to.parse::<u64>().ok().filter(|&to| to >= from)?),
    };
    Some(ByteRange::From { from, to })
}

/// The `Content-Type` a video named `name` goes with: a video type by its name or, failing that, as
/// the storage says; anything else is plain bytes, so nothing but a player makes sense of it.
fn video_type(name: &str, stored: &str) -> String {
    let essence = |t: &str| t.split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
    let guessed = mime_guess::from_path(name)
        .first_or_octet_stream()
        .essence_str()
        .to_owned();
    [guessed, essence(stored)]
        .into_iter()
        .find(|t| t.starts_with("video/") && t.bytes().all(|b| b.is_ascii_graphic()))
        .unwrap_or_else(|| "application/octet-stream".into())
}

/// What an answer gives: `length` bytes (`None`: not known, to the end of the connection) from
/// byte `first` of a file of `total` bytes (`None`: not known), as a part (`206`) or the whole
/// file (`200`).
#[derive(Debug, PartialEq, Eq)]
struct Answer {
    ranged: bool,
    first: u64,
    length: Option<u64>,
    total: Option<u64>,
}

impl Answer {
    /// The answer to a request of `asked` (`None`: the whole file) that Telemost's storage met with
    /// a part from byte `first` of `length` bytes (`None`: as it comes) of a file of `total` bytes:
    /// by the size of the file the storage gives, the bytes asked for, also those its part falls
    /// short of (they are asked for after it). A whole file of unknown size goes whole, from its
    /// start, as it comes: no range of it can be told.
    fn to(asked: Option<ByteRange>, first: u64, length: Option<u64>, total: Option<u64>) -> Self {
        let whole = |total| Self {
            ranged: false,
            first: 0,
            length: total,
            total,
        };
        let (Some(asked), Some(length)) = (asked, length) else {
            return whole(total);
        };
        let length = match (asked, total) {
            (ByteRange::From { to: Some(to), .. }, Some(total)) => {
                to.min(total.saturating_sub(1)).saturating_add(1).saturating_sub(first)
            }
            (_, Some(total)) => total.saturating_sub(first),
            (_, None) => length,
        };
        Self {
            ranged: true,
            first,
            length: Some(length),
            total,
        }
    }

    /// Where the bytes end (not included), when known.
    fn end(&self) -> Option<u64> {
        self.length.map(|l| self.first.saturating_add(l))
    }

    /// The head of the answer, of a video of `Content-Type` `kind`.
    fn head(&self, kind: &str) -> String {
        let mut head = String::from(if self.ranged {
            "HTTP/1.1 206 Partial Content\r\n"
        } else {
            "HTTP/1.1 200 OK\r\n"
        });
        if self.ranged
            && let Some(length) = self.length.filter(|&l| l > 0)
        {
            let total = self.total.map_or("*".into(), |t| t.to_string());
            head += &format!(
                "Content-Range: bytes {}-{}/{total}\r\n",
                self.first,
                self.first.saturating_add(length - 1)
            );
        }
        if let Some(length) = self.length {
            head += &format!("Content-Length: {length}\r\n");
        }
        // Without the size, no part of the file can be given by its place.
        head += if self.total.is_some() {
            "Accept-Ranges: bytes\r\n"
        } else {
            "Accept-Ranges: none\r\n"
        };
        head += &format!("Content-Type: {kind}\r\n");
        head += COMMON_HEADERS;
        head + "\r\n"
    }
}

/// What every answer says: nothing is cached, sniffed or run as a page, and each request has a
/// connection of its own.
const COMMON_HEADERS: &str = "Cache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nContent-Security-Policy: sandbox\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n";

fn error_head(status: u16, extra: &str) -> String {
    let reason = match status {
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        416 => "Range Not Satisfiable",
        503 => "Service Unavailable",
        _ => "Bad Gateway",
    };
    format!("HTTP/1.1 {status} {reason}\r\nContent-Length: 0\r\n{extra}{COMMON_HEADERS}\r\n")
}

async fn read_head<R: AsyncRead + Unpin>(stream: &mut R) -> Option<Vec<u8>> {
    let mut head = Vec::with_capacity(1024);
    let mut buf = [0u8; 1024];
    let read = async {
        loop {
            let n = stream.read(&mut buf).await.ok()?;
            if n == 0 {
                return None;
            }
            head.extend_from_slice(&buf[..n]);
            // Where the head ends, the empty line included: within the limit, or not taken.
            if let Some(end) = head.windows(4).position(|w| w == b"\r\n\r\n") {
                return (end + 4 <= HEAD_LIMIT).then_some(());
            }
            if head.len() > HEAD_LIMIT {
                return None;
            }
        }
    };
    tokio::time::timeout(HEAD_TIMEOUT, read).await.ok()??;
    Some(head)
}

/// Serves one request of a connection, then closes it.
async fn serve(app: &AppHandle, stream: TcpStream, port: u16) {
    let (mut reader, mut writer) = stream.into_split();
    let Some(head) = read_head(&mut reader).await else {
        return;
    };
    let request = match parse_request(&head, port) {
        Ok(r) => r,
        Err(status) => {
            let _ = write(&mut writer, error_head(status, "").as_bytes(), WRITE_TIMEOUT).await;
            return;
        }
    };
    // Before the token is looked up: addresses forgotten after it stop this transfer.
    let stop = VIDEOS.watch();
    let _answering = Answering::new(&request.token);
    let state = app.state::<AppState>();
    let progress = Progress::default();
    let mut storage = Storage {
        state: state.inner(),
        token: request.token.clone(),
        name: String::new(),
        file: String::new(),
        progress: &progress,
    };
    answer(
        &mut storage,
        &request,
        reader,
        &mut writer,
        stop,
        WRITE_TIMEOUT,
        &progress,
    )
    .await;
}

/// Answers a request the server has no room for that it is busy: the video it asks for did not come.
async fn refuse<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(mut reader: R, mut writer: W, port: u16) {
    let Some(head) = read_head(&mut reader).await else {
        return;
    };
    let status = parse_request(&head, port).map_or_else(|status| status, |_| 503);
    let _ = write(&mut writer, error_head(status, "").as_bytes(), WRITE_TIMEOUT).await;
}

/// Answers `request` with the video of `source` ([`relay`]) until done, or until the player closes
/// the connection (a seek, the message gone) or `stop` moves on ([`Registry::forget`]): then all
/// of it stops where it is, writing to the player or reading the storage, also while the bytes
/// before a range are read past.
async fn answer<S: Source, R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
    source: &mut S,
    request: &Request,
    reader: R,
    writer: &mut W,
    mut stop: tokio::sync::watch::Receiver<u64>,
    timeout: Duration,
    progress: &Progress,
) {
    // The player gone, the transfer is told so: it ends where it is, kept for the player's coming
    // back when it may be (see `Parked`), not dropped here with the part of the storage.
    let (left, gone) = tokio::sync::watch::channel(false);
    let watching = async {
        closed(reader).await;
        let _ = left.send(true);
        std::future::pending::<()>().await;
    };
    tokio::select! {
        _ = stop.changed() => {}
        () = watching => {}
        () = relay(source, request, writer, timeout, progress, gone) => {}
    }
}

/// Ends once the player has closed the connection (see [`answer`]); never when nothing tells.
async fn player_left(gone: &mut tokio::sync::watch::Receiver<bool>) {
    if gone.wait_for(|g| *g).await.is_err() {
        std::future::pending::<()>().await;
    }
}

/// Logs where the player left a transfer short of its end: the player (a seek, its buffer full),
/// not this server.
fn log_left(label: &str, progress: &Progress) {
    let (at, end) = (progress.at.load(Ordering::Relaxed), progress.end());
    if end.is_none_or(|end| at < end) {
        let asked = progress.asked.lock().map(|a| a.clone()).unwrap_or_default();
        eprintln!("video {label}: the player closed the connection at {at} of {end:?} (asked {asked:?})");
    }
}

/// How far an answer has got, for the log.
#[derive(Default)]
struct Progress {
    /// The file, as the log names it, once its request is looked up.
    label: Mutex<String>,
    /// The `Range` the player asked for.
    asked: Mutex<String>,
    /// Where the bytes the player has got end, or where it asked to begin.
    at: AtomicU64,
    /// Where the answer ends, plus one; 0 when not known.
    end: AtomicU64,
}

impl Progress {
    fn end(&self) -> Option<u64> {
        self.end.load(Ordering::Relaxed).checked_sub(1)
    }
}

/// Ends when the player has closed the connection: it sends nothing more after its request.
async fn closed<R: AsyncRead + Unpin>(mut reader: R) {
    let mut buf = [0u8; 256];
    while let Ok(n) = reader.read(&mut buf).await
        && n > 0
    {}
}

/// Why a part of a video is not given.
#[derive(Debug)]
enum Refused {
    /// No such video now: the address, the session or the message of the file is gone.
    Gone,
    Storage(WebError),
}

/// Where the bytes of a video come from, a part at a time.
trait Source {
    type Part: Part;
    /// Bytes `range` of the video (`None`: all of it).
    async fn open(&mut self, range: Option<ByteRange>) -> Result<Self::Part, Refused>;
    /// The `Content-Type` of the video, of one the storage says is `stored`.
    fn kind(&self, stored: &str) -> String;
    /// How the video is named in the log.
    fn label(&self) -> &str;
    /// The transfer the player left a moment ago that gives the bytes from `from` on ([`Parked`]).
    async fn take_parked(&mut self, _from: u64) -> Option<Parked<Self::Part>> {
        None
    }
    /// Keeps a transfer the player left ([`Parked`]).
    fn park(&mut self, _parked: Parked<Self::Part>) {}
}

/// A part of a video as it comes ([`FilePart`]).
trait Part {
    fn first(&self) -> u64;
    fn length(&self) -> Option<u64>;
    fn total(&self) -> Option<u64>;
    fn kind(&self) -> &str;
    async fn next(&mut self) -> Result<Option<bytes::Bytes>, WebError>;
}

impl Part for FilePart {
    fn first(&self) -> u64 {
        self.first
    }
    fn length(&self) -> Option<u64> {
        self.length
    }
    fn total(&self) -> Option<u64> {
        self.total
    }
    fn kind(&self) -> &str {
        FilePart::kind(self)
    }
    async fn next(&mut self) -> Result<Option<bytes::Bytes>, WebError> {
        FilePart::next(self).await
    }
}

/// The storage of Telemost, by the connection of the moment: each request checks again that the
/// address, the session, the account and the message of the file are still there, and the
/// connection is held for the request alone, not while the part goes.
struct Storage<'a> {
    state: &'a AppState,
    token: String,
    name: String,
    /// The file in the log.
    file: String,
    progress: &'a Progress,
}

impl Source for Storage<'_> {
    type Part = FilePart;

    async fn open(&mut self, range: Option<ByteRange>) -> Result<FilePart, Refused> {
        let (live, video, limit) = self.video().await?;
        live.web
            .file_part(&video.file_id, range, limit)
            .await
            .map_err(Refused::Storage)
    }

    fn kind(&self, stored: &str) -> String {
        video_type(&self.name, stored)
    }

    fn label(&self) -> &str {
        &self.file
    }

    async fn take_parked(&mut self, from: u64) -> Option<Parked<FilePart>> {
        // The address, the session, the message and how large the file may be are checked as for
        // a new request.
        let (_, _, limit) = self.video().await.ok()?;
        let asked = std::time::Instant::now();
        let token = self.token.clone();
        let look = || {
            let mut parked = PARKED.lock().ok()?;
            parked.retain(|_, p| p.since.elapsed() < PARKED_FOR);
            match parked.get(&token) {
                Some(p) if p.gives(from) && p.total <= limit => Some(parked.remove(&token)),
                // Parked since this request came, and not with these bytes.
                Some(p) if p.since >= asked => Some(None),
                _ => None,
            }
        };
        wait_parked(look, || Answering::others(&self.token)).await
    }

    fn park(&mut self, parked: Parked<FilePart>) {
        VIDEOS.while_given(&self.token, || {
            if let Ok(mut all) = PARKED.lock() {
                all.retain(|_, p| p.since.elapsed() < PARKED_FOR);
                all.remove(&self.token);
                while all.len() >= PARKED_MOST {
                    let oldest = all.iter().min_by_key(|(_, p)| p.since).map(|(t, _)| t.clone());
                    oldest.map(|t| all.remove(&t));
                }
                all.insert(self.token.clone(), parked);
            }
        });
        // Not come back for: the transfer goes, and its connection to the storage with it.
        tauri::async_runtime::spawn(async {
            tokio::time::sleep(PARKED_FOR + Duration::from_millis(100)).await;
            if let Ok(mut all) = PARKED.lock() {
                all.retain(|_, p| p.since.elapsed() < PARKED_FOR);
            }
        });
    }
}

impl Storage<'_> {
    /// The connection, the video of the address and how large a file of it may be, as long as the
    /// address, the session, the account and the message of the file are still there.
    async fn video(&mut self) -> Result<(std::sync::Arc<super::Live>, Video, u64), Refused> {
        let state = self.state;
        // The connection of the moment, also while its push socket reconnects: the storage does not
        // need it, and a video asked for more meanwhile would be told it is gone.
        let live = state.live.lock().await.clone().ok_or(Refused::Gone)?;
        let owner = live.owner();
        if !state.session.is_current(live.session) {
            return Err(Refused::Gone);
        }
        let video = VIDEOS
            .get(&self.token, &owner, |s| state.session.is_current(s))
            .ok_or(Refused::Gone)?;
        let rule = state
            .known_files
            .lock()
            .ok()
            .and_then(|known| known.rule(&owner, &video.file_id, &video.name))
            .ok_or(Refused::Gone)?;
        self.file = id_pattern(&video.file_id);
        self.name.clone_from(&video.name);
        // For the log, before the storage is waited for.
        if let Ok(mut label) = self.progress.label.lock() {
            self.file.clone_into(&mut label);
        }
        Ok((live, video, rule.limit))
    }
}

/// Why bytes did not go to the player.
#[derive(Debug, PartialEq, Eq)]
enum Unwritten {
    /// It closed the connection: it wants them no longer.
    Gone,
    /// It did not take them in time.
    Stalled,
}

/// Writes `bytes`, unless the player does not take them in `timeout`.
async fn write<W: AsyncWrite + Unpin>(out: &mut W, bytes: &[u8], timeout: Duration) -> Result<(), Unwritten> {
    match tokio::time::timeout(timeout, out.write_all(bytes)).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(_)) => Err(Unwritten::Gone),
        Err(_) => Err(Unwritten::Stalled),
    }
}

/// Writes chunk `bytes` of the video, unless the player does not take them in `timeout`: each
/// piece it takes moves `progress` on, so a break shows where the bytes the player got end.
async fn write_counted<W: AsyncWrite + Unpin>(
    out: &mut W,
    bytes: &[u8],
    timeout: Duration,
    progress: &Progress,
) -> Result<(), Unwritten> {
    let going = async {
        let mut left = bytes;
        while !left.is_empty() {
            match out.write(left).await {
                Ok(0) | Err(_) => return Err(Unwritten::Gone),
                Ok(n) => {
                    left = &left[n..];
                    progress.at.fetch_add(n as u64, Ordering::Relaxed);
                }
            }
        }
        Ok(())
    };
    tokio::time::timeout(timeout, going)
        .await
        .unwrap_or(Err(Unwritten::Stalled))
}

/// How long after a request to the storage that did not get there the one more goes (see `relay`).
const RETRY_AFTER: Duration = Duration::from_millis(300);

/// A request to the storage that did not get there or found it busy (the network for a moment, a
/// gateway's 5xx, no byte for a while): worth one more.
fn passing(refused: &Refused) -> bool {
    matches!(
        refused,
        Refused::Storage(WebError::Http(_) | WebError::Net(_) | WebError::Unavailable { .. } | WebError::Stalled)
    )
}

/// Answers `request` with the video of `source`, to `out`: `206` for a range, `200` for the
/// whole file, the bytes asked for as they come, and not one more than the answer says. What the
/// storage gives short of them (a part broken off, or shorter than asked) is asked for again from
/// where it stopped. `gone` tells that the player has closed the connection.
async fn relay<S: Source, W: AsyncWrite + Unpin>(
    source: &mut S,
    request: &Request,
    out: &mut W,
    timeout: Duration,
    progress: &Progress,
    mut gone: tokio::sync::watch::Receiver<bool>,
) {
    // HEAD says what a GET of the whole file would: its `Range` is not heeded, as HTTP says.
    let asked = if request.head_only {
        None
    } else {
        asked_range(request.range.as_deref())
    };
    let started = std::time::Instant::now();
    let start = match asked {
        Some(ByteRange::From { from, .. }) => from,
        _ => 0,
    };
    // For the log, before the storage is waited for: where the player asked to begin.
    progress.at.store(start, Ordering::Relaxed);
    if let Ok(mut asked) = progress.asked.lock() {
        request.range.clone().unwrap_or_default().clone_into(&mut asked);
    }
    // WebKit back from about where it left a transfer: the same one goes on (see `Parked`). A
    // request to the end of the file: a range with no end, or the whole file (its first request).
    let open_ended = !request.head_only && matches!(asked, None | Some(ByteRange::From { to: None, .. }));
    if open_ended && let Some(parked) = source.take_parked(start).await {
        return relay_parked(source, request, out, timeout, progress, start, parked, gone).await;
    }
    // The player gone before the storage answers: nothing to give, and nothing to keep.
    let mut opened = tokio::select! {
        () = player_left(&mut gone) => return log_left(source.label(), progress),
        o = source.open(asked) => o,
    };
    // A request to the storage that did not get there or found it busy (the network for a moment,
    // a gateway): once more, the player having got nothing yet. Each seek asks anew, and one such
    // moment would end the video.
    if opened.as_ref().is_err_and(passing) {
        opened = tokio::select! {
            () = player_left(&mut gone) => return log_left(source.label(), progress),
            o = async {
                tokio::time::sleep(RETRY_AFTER).await;
                source.open(asked).await
            } => o,
        };
    }
    let part = match opened {
        Ok(p) => p,
        Err(refused) => {
            let (status, extra) = match refused {
                Refused::Gone => (404, String::new()),
                // A range past the end is the player's own business.
                Refused::Storage(WebError::OutOfRange(total)) => (
                    416,
                    total
                        .map(|t| format!("Content-Range: bytes */{t}\r\n"))
                        .unwrap_or_default(),
                ),
                Refused::Storage(e) => {
                    eprintln!("video {}: {e}", source.label());
                    (502, String::new())
                }
            };
            let _ = write(out, error_head(status, &extra).as_bytes(), timeout).await;
            return;
        }
    };
    let total = part.total();
    let answer = Answer::to(asked, part.first(), part.length(), total);
    let kind = source.kind(part.kind());
    eprintln!(
        "video {} from {} ({:?} of {:?} bytes), {kind}, {:?}",
        source.label(),
        answer.first,
        answer.length,
        total,
        started.elapsed()
    );
    if write(out, answer.head(&kind).as_bytes(), timeout).await.is_err() || request.head_only {
        return;
    }
    let end = answer.end();
    // Kept for the player's coming back only of an answer to the end of a file of known size.
    let parkable = open_ended && total.is_some() && end == total;
    pump(
        source,
        out,
        timeout,
        progress,
        gone,
        Pumping {
            part,
            first: answer.first,
            end,
            total,
            kind,
            parkable,
            kept: Kept::default(),
            pos: None,
        },
    )
    .await;
}

/// What [`pump`] goes on with.
struct Pumping<P> {
    part: P,
    /// The first byte of the answer.
    first: u64,
    end: Option<u64>,
    total: Option<u64>,
    kind: String,
    /// Whether the transfer is parked when the player leaves it.
    parkable: bool,
    kept: Kept,
    /// Where in the file the next byte of `part` is, when it was taken parked.
    pos: Option<u64>,
}

/// Answers a request taken by a parked transfer (see [`Parked`]): the bytes it kept from `from` on,
/// then on with it.
#[allow(clippy::too_many_arguments)]
async fn relay_parked<S: Source, W: AsyncWrite + Unpin>(
    source: &mut S,
    request: &Request,
    out: &mut W,
    timeout: Duration,
    progress: &Progress,
    from: u64,
    parked: Parked<S::Part>,
    mut gone: tokio::sync::watch::Receiver<bool>,
) {
    let total = parked.total;
    let answer = Answer::to(
        asked_range(request.range.as_deref()),
        from,
        Some(total - from),
        Some(total),
    );
    eprintln!(
        "video {} from {} ({:?} of {total} bytes), {}, went on",
        source.label(),
        answer.first,
        answer.length,
        parked.kind
    );
    if write(out, answer.head(&parked.kind).as_bytes(), timeout).await.is_err() {
        source.park(parked);
        return;
    }
    progress.at.store(from, Ordering::Relaxed);
    progress.end.store(total.saturating_add(1), Ordering::Relaxed);
    let mut kept = Kept::default();
    for chunk in &parked.kept {
        kept.push(chunk.clone());
    }
    for chunk in parked.kept_from(from) {
        let written = tokio::select! {
            biased;
            () = player_left(&mut gone) => Err(Unwritten::Gone),
            w = write_counted(out, &chunk, timeout, progress) => w,
        };
        if written.is_err() {
            log_left(source.label(), progress);
            source.park(Parked {
                kept: kept.chunks,
                kept_len: kept.len,
                since: std::time::Instant::now(),
                ..parked
            });
            return;
        }
    }
    let Parked { part, pos, kind, .. } = parked;
    pump(
        source,
        out,
        timeout,
        progress,
        gone,
        Pumping {
            part,
            first: from,
            end: Some(total),
            total: Some(total),
            kind,
            parkable: true,
            kept,
            pos: Some(pos),
        },
    )
    .await;
}

/// Gives the bytes of `p.part` to the player until the end of the answer, asking the storage for
/// the rest of a part broken off or shorter than asked; a transfer the player leaves is parked
/// when it may be ([`Parked`]).
async fn pump<S: Source, W: AsyncWrite + Unpin>(
    source: &mut S,
    out: &mut W,
    timeout: Duration,
    progress: &Progress,
    mut gone: tokio::sync::watch::Receiver<bool>,
    p: Pumping<S::Part>,
) {
    let Pumping {
        mut part,
        first,
        mut end,
        mut total,
        kind,
        parkable,
        mut kept,
        pos,
    } = p;
    // Of a parked transfer the player has had the bytes it kept already.
    progress.at.store(pos.unwrap_or(first), Ordering::Relaxed);
    progress
        .end
        .store(end.map_or(0, |e| e.saturating_add(1)), Ordering::Relaxed);
    // Where the bytes have got to, how many times the rest was asked for since one came, and how
    // many bytes of a whole file sent for the rest have gone already.
    let (mut at, mut tries, mut skip) = (pos.unwrap_or(first), 0, 0u64);
    // Where in the file the next byte of the part is, for parking.
    let mut upstream = pos.unwrap_or(first);
    loop {
        let next = tokio::select! {
            biased;
            () = player_left(&mut gone) => None,
            n = part.next() => Some(n),
        };
        // Not kept while the start of a whole file sent for the rest is still read past: its part is
        // behind where the transfer is.
        let Some(next) = next else {
            log_left(source.label(), progress);
            if parkable
                && skip == 0
                && let Some(total) = total
            {
                source.park(Parked {
                    part,
                    pos: upstream,
                    kept: kept.chunks,
                    kept_len: kept.len,
                    total,
                    kind,
                    since: std::time::Instant::now(),
                });
            }
            return;
        };
        match next {
            Ok(Some(mut chunk)) => {
                let past = skip.min(chunk.len() as u64);
                skip -= past;
                chunk = chunk.slice(past as usize..);
                // Not a byte past the end, also of a whole file of unknown size sent for the rest.
                if let Some(end) = end {
                    chunk.truncate(end.saturating_sub(upstream).min(chunk.len() as u64) as usize);
                }
                if chunk.is_empty() {
                    continue;
                }
                upstream += chunk.len() as u64;
                if parkable {
                    kept.push(chunk.clone());
                }
                tries = 0;
                // The player went (a seek, the message scrolled away): it wants them no longer. Or
                // it stopped taking them: the video did not come.
                let written = tokio::select! {
                    biased;
                    () = player_left(&mut gone) => Err(Unwritten::Gone),
                    w = write_counted(out, &chunk, timeout, progress) => w,
                };
                at = progress.at.load(Ordering::Relaxed);
                match written {
                    Err(Unwritten::Gone) => {
                        log_left(source.label(), progress);
                        if parkable
                            && skip == 0
                            && let Some(total) = total
                        {
                            source.park(Parked {
                                part,
                                pos: upstream,
                                kept: kept.chunks,
                                kept_len: kept.len,
                                total,
                                kind,
                                since: std::time::Instant::now(),
                            });
                        }
                        return;
                    }
                    Err(Unwritten::Stalled) => {
                        eprintln!(
                            "video {}: the player took nothing for {timeout:?}, at {at}",
                            source.label()
                        );
                        return;
                    }
                    Ok(()) => {}
                }
                if end.is_some_and(|end| at >= end) {
                    return;
                }
                continue;
            }
            // The end of the file, or of a part shorter than asked: then the rest is asked for. A
            // part of a file of unknown size may be followed by more.
            Ok(None) if end.map_or(part.length().is_none(), |end| at >= end) => return,
            Ok(None) => {}
            Err(_) if end.is_some_and(|end| at >= end) => return,
            Err(e @ WebError::TooLarge(_)) => {
                eprintln!("video {}: {e}", source.label());
                return;
            }
            Err(e) => eprintln!("video {}: {e}, at {at}", source.label()),
        }
        if tries == RESUMES {
            return;
        }
        tries += 1;
        let rest = ByteRange::From {
            from: at,
            to: end.map(|e| e - 1),
        };
        let opened = loop {
            let opened = tokio::select! {
                biased;
                () = player_left(&mut gone) => return log_left(source.label(), progress),
                o = source.open(Some(rest)) => o,
            };
            match &opened {
                Err(refused) if passing(refused) && tries < RESUMES => {
                    eprintln!("video {}: {refused:?}, at {at}, asked again", source.label());
                    tries += 1;
                    tokio::select! {
                        biased;
                        () = player_left(&mut gone) => return log_left(source.label(), progress),
                        () = tokio::time::sleep(RETRY_AFTER) => {}
                    }
                }
                _ => break opened,
            }
        };
        // What was kept goes on with the rest: it ends where the rest begins.
        part = match opened {
            Ok(p) if p.total().is_some() && total.is_some() && p.total() != total => {
                eprintln!(
                    "video {}: the file is of another size ({:?}), at {at}",
                    source.label(),
                    p.total()
                );
                return;
            }
            // The same file, from where it stopped.
            Ok(p) if p.first() == at => {
                skip = 0;
                upstream = at;
                p
            }
            // A whole file of unknown size instead: what has gone of it is read past.
            Ok(p) if p.first() == 0 && p.length().is_none() => {
                skip = at;
                upstream = at;
                p
            }
            Ok(p) => {
                eprintln!("video {}: another part came ({}), at {at}", source.label(), p.first());
                return;
            }
            // The end of a file of unknown size: where the storage says it is.
            Err(Refused::Storage(WebError::OutOfRange(size))) if end.is_none() && size.is_none_or(|s| s == at) => {
                return;
            }
            Err(e) => {
                eprintln!("video {}: {e:?}, at {at}", source.label());
                return;
            }
        };
        // The size of a file not known at first, when the storage says it now: the transfer ends
        // there, and what comes later is held to it.
        if total.is_none() && part.total().is_some() {
            total = part.total();
            end = end.or(total);
            progress
                .end
                .store(end.map_or(0, |e| e.saturating_add(1)), Ordering::Relaxed);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    use super::*;

    fn from(from: u64, to: Option<u64>) -> Option<ByteRange> {
        Some(ByteRange::From { from, to })
    }

    #[test]
    fn a_range_is_taken_as_a_player_asks_it() {
        assert_eq!(asked_range(None), None);
        assert_eq!(asked_range(Some("bytes=0-")), from(0, None));
        assert_eq!(asked_range(Some("bytes=500-")), from(500, None));
        assert_eq!(asked_range(Some("bytes=10-19")), from(10, Some(19)));
        // The end past the file is cut by the size the storage gives.
        assert_eq!(asked_range(Some("bytes=10-5000")), from(10, Some(5000)));
        assert_eq!(asked_range(Some("bytes=-100")), Some(ByteRange::Last(100)));
        assert_eq!(asked_range(Some("bytes=-0")), Some(ByteRange::Last(0)));
        // What is not one range of bytes is not heeded.
        assert_eq!(asked_range(Some("bytes=0-1,5-9")), None);
        assert_eq!(asked_range(Some("bytes=9-5")), None);
        assert_eq!(asked_range(Some("items=0-5")), None);
        assert_eq!(asked_range(Some("bytes=x-")), None);
        assert_eq!(asked_range(Some("bytes=5")), None);
    }

    #[test]
    fn only_a_get_or_head_of_a_token_to_this_address_is_taken() {
        let token = "0123456789abcdef0123456789abcdef";
        let get = format!("GET /{token} HTTP/1.1\r\nHost: 127.0.0.1:8000\r\nRange: bytes=5-\r\n\r\n");
        assert_eq!(
            parse_request(get.as_bytes(), 8000),
            Ok(Request {
                head_only: false,
                token: token.into(),
                range: Some("bytes=5-".into()),
            })
        );
        let head = format!("HEAD /{token}?x=1 HTTP/1.1\r\nhost: 127.0.0.1:8000\r\n\r\n");
        assert!(parse_request(head.as_bytes(), 8000).is_ok_and(|r| r.head_only && r.range.is_none()));
        let post = format!("POST /{token} HTTP/1.1\r\nHost: 127.0.0.1:8000\r\n\r\n");
        assert_eq!(parse_request(post.as_bytes(), 8000), Err(405));
        // Another host: a name of another site that points at the loopback.
        let rebound = format!("GET /{token} HTTP/1.1\r\nHost: evil.example:8000\r\n\r\n");
        assert_eq!(parse_request(rebound.as_bytes(), 8000), Err(403));
        assert_eq!(parse_request(get.as_bytes(), 8001), Err(403));
        let no_host = format!("GET /{token} HTTP/1.1\r\n\r\n");
        assert_eq!(parse_request(no_host.as_bytes(), 8000), Err(403));
        // Two of a field: which one counts is not to be guessed.
        let two_hosts = format!("GET /{token} HTTP/1.1\r\nHost: 127.0.0.1:8000\r\nHost: evil.example\r\n\r\n");
        assert_eq!(parse_request(two_hosts.as_bytes(), 8000), Err(400));
        let two_ranges =
            format!("GET /{token} HTTP/1.1\r\nHost: 127.0.0.1:8000\r\nRange: bytes=0-1\r\nrange: bytes=5-\r\n\r\n");
        assert_eq!(parse_request(two_ranges.as_bytes(), 8000), Err(400));
        for path in [
            "/",
            "/../etc/passwd",
            "/0123",
            &format!("/{token}/x"),
            &format!("/{token}0"),
        ] {
            let get = format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:8000\r\n\r\n");
            assert_eq!(parse_request(get.as_bytes(), 8000), Err(404), "{path}");
        }
        assert_eq!(parse_request(b"GET / HTTP/1.1\r\n", 8000), Err(400));
    }

    #[test]
    fn the_answer_goes_by_the_size_the_storage_gives() {
        let answer = |ranged, first, length, total| Answer {
            ranged,
            first,
            length,
            total,
        };
        // A part shorter than asked: the answer still has all the bytes asked for.
        assert_eq!(
            Answer::to(None, 0, Some(4), Some(10)),
            answer(false, 0, Some(10), Some(10))
        );
        assert_eq!(
            Answer::to(from(0, None), 0, Some(4), Some(10)),
            answer(true, 0, Some(10), Some(10))
        );
        // The end asked for past the file: up to its last byte.
        assert_eq!(
            Answer::to(from(7, Some(12)), 7, Some(3), Some(10)),
            answer(true, 7, Some(3), Some(10))
        );
        assert_eq!(
            Answer::to(from(2, Some(4)), 2, Some(2), Some(10)),
            answer(true, 2, Some(3), Some(10))
        );
        // The last bytes, wherever the storage says they begin.
        assert_eq!(
            Answer::to(Some(ByteRange::Last(2)), 8, Some(2), Some(10)),
            answer(true, 8, Some(2), Some(10))
        );
        // A file of unknown size: the part as the storage gave it, or the whole file as it comes.
        assert_eq!(
            Answer::to(from(5, None), 5, Some(3), None),
            answer(true, 5, Some(3), None)
        );
        assert_eq!(Answer::to(from(5, None), 0, None, None), answer(false, 0, None, None));
        assert_eq!(Answer::to(None, 0, None, None), answer(false, 0, None, None));
    }

    #[test]
    fn the_head_says_which_bytes_of_how_many_go() {
        let head = Answer::to(from(100, None), 100, Some(900), Some(1000)).head("video/mp4");
        assert!(head.starts_with("HTTP/1.1 206 Partial Content\r\n"), "{head}");
        assert!(head.contains("\r\nContent-Range: bytes 100-999/1000\r\n"), "{head}");
        assert!(head.contains("\r\nContent-Length: 900\r\n"), "{head}");
        assert!(head.contains("\r\nAccept-Ranges: bytes\r\n"), "{head}");
        assert!(head.ends_with("\r\nConnection: close\r\n\r\n"), "{head}");
        let head = Answer::to(from(5, None), 5, Some(3), None).head("video/mp4");
        assert!(head.contains("\r\nContent-Range: bytes 5-7/*\r\n"), "{head}");
        let whole = Answer::to(None, 0, Some(1000), Some(1000)).head("video/webm");
        assert!(
            whole.starts_with("HTTP/1.1 200 OK\r\n") && !whole.contains("Content-Range"),
            "{whole}"
        );
        assert!(
            whole.contains("\r\nContent-Length: 1000\r\nAccept-Ranges: bytes\r\nContent-Type: video/webm\r\n"),
            "{whole}"
        );
        let unknown = Answer::to(from(5, None), 0, None, None).head("video/mp4");
        assert!(
            unknown.starts_with("HTTP/1.1 200 OK\r\n")
                && !unknown.contains("Content-Range")
                && !unknown.contains("Content-Length")
                && unknown.contains("\r\nAccept-Ranges: none\r\n"),
            "{unknown}"
        );
        assert!(error_head(416, "Content-Range: bytes */5\r\n").starts_with("HTTP/1.1 416 Range Not Satisfiable\r\n"));
    }

    #[test]
    fn a_video_goes_as_video_and_anything_else_as_bytes() {
        assert_eq!(video_type("clip.mp4", "application/octet-stream"), "video/mp4");
        assert_eq!(video_type("clip.MOV", ""), "video/quicktime");
        assert_eq!(video_type("clip.webm", "text/html"), "video/webm");
        assert_eq!(video_type("clip", "video/mp4; codecs=avc1"), "video/mp4");
        assert_eq!(video_type("page.html", "text/html"), "application/octet-stream");
        assert_eq!(video_type("clip", "video/mp4\r\nX: y"), "application/octet-stream");
    }

    /// How the fake storage answers a request.
    #[derive(Clone, Copy, Debug)]
    enum Storing {
        /// The bytes asked for, at most this many, of a file of the size said or not.
        Part {
            most: usize,
            sized: bool,
        },
        /// The whole file as it comes, without its size.
        Unsized,
        /// The bytes asked for, broken off after this many.
        Broken(usize),
        /// A file of another size.
        Resized(u64),
        Fails,
        /// Busy for a moment (a gateway's 5xx).
        Busy,
        TooLarge,
        Gone,
        /// Never answers.
        Silent,
        /// Answers, then gives no byte (a whole file read past up to a far range).
        Slow,
    }

    struct Fake {
        file: Vec<u8>,
        answers: std::collections::VecDeque<Storing>,
        asked: Vec<Option<ByteRange>>,
        /// Set when the part read last is dropped: its reading stopped.
        dropped: Arc<AtomicBool>,
        parked: Option<Parked<FakePart>>,
        /// The player leaves as the storage is asked this many times.
        leave_at: Option<(usize, tokio::sync::watch::Sender<bool>)>,
    }

    impl Fake {
        fn new(answers: &[Storing]) -> Self {
            Self::of(b"0123456789".to_vec(), answers)
        }

        fn of(file: Vec<u8>, answers: &[Storing]) -> Self {
            Self {
                file,
                answers: answers.iter().copied().collect(),
                asked: Vec::new(),
                dropped: Arc::default(),
                parked: None,
                leave_at: None,
            }
        }
    }

    struct FakePart {
        first: u64,
        length: Option<u64>,
        total: Option<u64>,
        chunks: std::collections::VecDeque<bytes::Bytes>,
        then: Option<WebError>,
        slow: bool,
        _dropped: Dropped,
    }

    /// Sets its flag when dropped.
    struct Dropped(Arc<AtomicBool>);

    impl Drop for Dropped {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    impl Part for FakePart {
        fn first(&self) -> u64 {
            self.first
        }
        fn length(&self) -> Option<u64> {
            self.length
        }
        fn total(&self) -> Option<u64> {
            self.total
        }
        fn kind(&self) -> &str {
            "video/mp4"
        }
        async fn next(&mut self) -> Result<Option<bytes::Bytes>, WebError> {
            if self.slow {
                std::future::pending::<()>().await;
            }
            match self.chunks.pop_front() {
                Some(chunk) => Ok(Some(chunk)),
                None => self.then.take().map_or(Ok(None), Err),
            }
        }
    }

    fn chunks(bytes: &[u8]) -> std::collections::VecDeque<bytes::Bytes> {
        let size = if bytes.len() > 64 { 4096 } else { 2 };
        bytes.chunks(size).map(bytes::Bytes::copy_from_slice).collect()
    }

    impl Source for Fake {
        type Part = FakePart;

        async fn open(&mut self, range: Option<ByteRange>) -> Result<FakePart, Refused> {
            self.asked.push(range);
            if let Some((at, left)) = &self.leave_at
                && *at == self.asked.len()
            {
                let _ = left.send(true);
            }
            let storing = self.answers.pop_front().unwrap_or(Storing::Part {
                most: usize::MAX,
                sized: true,
            });
            let size = self.file.len() as u64;
            let (first, last) = match range {
                None => (0, size - 1),
                Some(ByteRange::From { from, to }) if from < size => (from, to.unwrap_or(size - 1).min(size - 1)),
                Some(ByteRange::Last(n)) if n > 0 => (size - n.min(size), size - 1),
                Some(_) => return Err(Refused::Storage(WebError::OutOfRange(Some(size)))),
            };
            let bytes = &self.file[first as usize..=last as usize];
            let dropped = self.dropped.clone();
            let part = |bytes: &[u8], total| FakePart {
                first,
                length: Some(bytes.len() as u64),
                total,
                chunks: chunks(bytes),
                then: None,
                slow: false,
                _dropped: Dropped(dropped.clone()),
            };
            match storing {
                Storing::Part { most, sized } => Ok(part(&bytes[..most.min(bytes.len())], sized.then_some(size))),
                Storing::Unsized => Ok(FakePart {
                    first: 0,
                    length: None,
                    total: None,
                    chunks: chunks(&self.file),
                    ..part(bytes, None)
                }),
                Storing::Broken(after) => Ok(FakePart {
                    chunks: chunks(&bytes[..after.min(bytes.len())]),
                    then: Some(WebError::Stalled),
                    ..part(bytes, Some(size))
                }),
                Storing::Resized(other) => Ok(part(bytes, Some(other))),
                Storing::Fails => Err(Refused::Storage(WebError::BadResponse("file: HTTP 404".into()))),
                Storing::Busy => Err(Refused::Storage(WebError::Unavailable {
                    method: "file".into(),
                    status: 503,
                })),
                Storing::TooLarge => Ok(FakePart {
                    then: Some(WebError::TooLarge(5)),
                    ..part(&bytes[..2], Some(size))
                }),
                Storing::Gone => Err(Refused::Gone),
                Storing::Silent => {
                    // Its reading stops when this request is dropped.
                    let _waiting = part(bytes, Some(size));
                    std::future::pending().await
                }
                Storing::Slow => Ok(FakePart {
                    slow: true,
                    ..part(bytes, Some(size))
                }),
            }
        }

        fn kind(&self, stored: &str) -> String {
            stored.to_owned()
        }

        fn label(&self) -> &str {
            "f"
        }

        async fn take_parked(&mut self, from: u64) -> Option<Parked<FakePart>> {
            self.parked.take_if(|p| p.gives(from))
        }

        fn park(&mut self, parked: Parked<FakePart>) {
            self.parked = Some(parked);
        }
    }

    fn request(head_only: bool, range: Option<&str>) -> Request {
        Request {
            head_only,
            token: "t".into(),
            range: range.map(str::to_owned),
        }
    }

    /// A player that does not leave: nothing tells it has.
    fn staying() -> tokio::sync::watch::Receiver<bool> {
        tokio::sync::watch::channel(false).1
    }

    /// The head and the body of the answer to a request with `range` (`head_only`: a `HEAD`).
    async fn ask(fake: &mut Fake, head_only: bool, range: Option<&str>) -> (String, String) {
        let mut out = Vec::new();
        relay(
            fake,
            &request(head_only, range),
            &mut out,
            Duration::from_secs(5),
            &Progress::default(),
            staying(),
        )
        .await;
        let out = String::from_utf8(out).unwrap();
        let (head, body) = out.split_once("\r\n\r\n").unwrap();
        (head.to_owned(), body.to_owned())
    }

    /// A player that closes the connection after `body` bytes of the answer.
    struct Leaving {
        out: Vec<u8>,
        body: usize,
        in_body: bool,
    }

    impl tokio::io::AsyncWrite for Leaving {
        fn poll_write(
            mut self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
            buf: &[u8],
        ) -> std::task::Poll<std::io::Result<usize>> {
            if !self.in_body {
                self.out.extend_from_slice(buf);
                self.in_body = self.out.windows(4).any(|w| w == b"\r\n\r\n");
                return std::task::Poll::Ready(Ok(buf.len()));
            }
            if self.body == 0 {
                return std::task::Poll::Ready(Err(std::io::ErrorKind::BrokenPipe.into()));
            }
            let n = buf.len().min(self.body);
            self.body -= n;
            self.out.extend_from_slice(&buf[..n]);
            std::task::Poll::Ready(Ok(n))
        }
        fn poll_flush(
            self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::task::Poll::Ready(Ok(()))
        }
        fn poll_shutdown(
            self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::task::Poll::Ready(Ok(()))
        }
    }

    /// Asks for `range` with a player that leaves after `body` bytes of the answer.
    async fn ask_leaving(fake: &mut Fake, range: &str, body: usize) {
        let mut out = Leaving {
            out: Vec::new(),
            body,
            in_body: false,
        };
        relay(
            fake,
            &request(false, Some(range)),
            &mut out,
            Duration::from_secs(5),
            &Progress::default(),
            staying(),
        )
        .await;
    }

    fn twenty_k() -> Vec<u8> {
        (0..20_000u32).map(|i| (i % 251) as u8).collect()
    }

    /// WebKit leaves a transfer and asks again from about where it left: the same transfer goes on,
    /// the storage not asked again; from elsewhere, or later, it is.
    #[tokio::test]
    async fn a_transfer_the_player_left_goes_on_when_it_comes_back() {
        let file = twenty_k();
        let mut fake = Fake::of(file.clone(), &[]);
        ask_leaving(&mut fake, "bytes=0-", 5000).await;
        let parked = fake.parked.as_ref().expect("parked");
        assert_eq!((parked.pos, parked.kept_len), (8192, 8192));
        // A little before where it left.
        let (head, body) = ask_bytes(&mut fake, "bytes=4900-").await;
        assert!(
            head.starts_with("HTTP/1.1 206") && head.contains("Content-Range: bytes 4900-19999/20000"),
            "{head}"
        );
        assert_eq!(body, file[4900..]);
        assert_eq!(fake.asked.len(), 1);
        // Past where it got to: a new request.
        let mut fake = Fake::of(file.clone(), &[]);
        ask_leaving(&mut fake, "bytes=0-", 5000).await;
        let (_, body) = ask_bytes(&mut fake, "bytes=9000-").await;
        assert_eq!(body, file[9000..]);
        assert_eq!(fake.asked.len(), 2);
        // Too late: a new request.
        let mut fake = Fake::of(file.clone(), &[]);
        ask_leaving(&mut fake, "bytes=0-", 5000).await;
        if let Some(p) = fake.parked.as_mut() {
            p.since -= PARKED_FOR;
        }
        let (_, body) = ask_bytes(&mut fake, "bytes=100-").await;
        assert_eq!(body, file[100..]);
        assert_eq!(fake.asked.len(), 2);
        // A range with an end is not kept; one left again is.
        let mut fake = Fake::of(file.clone(), &[]);
        ask_leaving(&mut fake, "bytes=0-9999", 5000).await;
        assert!(fake.parked.is_none());
        ask_leaving(&mut fake, "bytes=0-", 5000).await;
        ask_leaving(&mut fake, "bytes=5000-", 6000).await;
        let parked = fake.parked.as_ref().expect("parked again");
        assert!(parked.pos >= 11_000 && parked.gives(11_000), "{}", parked.pos);
        let (_, body) = ask_bytes(&mut fake, "bytes=11000-").await;
        assert_eq!(body, file[11000..]);
        assert_eq!(fake.asked.len(), 2);
    }

    /// A request looks for the transfer of its video going on to be parked a moment, not while
    /// nothing else of the video is answered, nor once it has decided. The clock is tokio's own, stopped:
    /// a slow machine does not count.
    #[tokio::test(start_paused = true)]
    async fn a_request_waits_a_moment_for_the_transfer_left_to_be_parked() {
        let start = tokio::time::Instant::now();
        let mut looks = 0;
        let found = wait_parked(
            || {
                looks += 1;
                (looks == 3).then_some(Some(7))
            },
            || true,
        )
        .await;
        assert_eq!((found, looks), (Some(7), 3));
        assert!(start.elapsed() < PARK_WAIT);
        // Nothing else answered: at once.
        let start = tokio::time::Instant::now();
        assert_eq!(wait_parked(|| None::<Option<u8>>, || false).await, None);
        assert!(start.elapsed() < PARK_LOOK);
        // Decided: none.
        assert_eq!(wait_parked(|| Some(None::<u8>), || true).await, None);
        // Never: no longer than the wait.
        let start = tokio::time::Instant::now();
        assert_eq!(wait_parked(|| None::<Option<u8>>, || true).await, None);
        assert!(start.elapsed() >= PARK_WAIT && start.elapsed() < PARK_WAIT * 3);
    }

    /// A whole file sent for the rest of a part broken off is read past up to where the transfer is:
    /// the player gone meanwhile, the transfer is not kept, its part being behind where it is.
    #[tokio::test]
    async fn a_transfer_left_while_a_whole_file_is_read_past_is_not_kept() {
        let mut fake = Fake::new(&[Storing::Broken(6), Storing::Unsized]);
        let (left, gone) = tokio::sync::watch::channel(false);
        fake.leave_at = Some((2, left));
        let mut out = Vec::new();
        relay(
            &mut fake,
            &request(false, Some("bytes=0-")),
            &mut out,
            Duration::from_secs(5),
            &Progress::default(),
            gone,
        )
        .await;
        assert!(fake.parked.is_none());
        let out = String::from_utf8(out).unwrap();
        assert!(out.ends_with("\r\n\r\n012345"), "{out}");
        assert_eq!(fake.asked, [from(0, None), from(6, Some(9))]);
    }

    /// The bytes kept are cut at [`PARKED_BYTES`], also within a piece.
    #[test]
    fn no_more_is_kept_than_the_limit() {
        let mut kept = Kept::default();
        let piece = bytes::Bytes::from(vec![1u8; PARKED_BYTES / 2 + 1]);
        kept.push(piece.clone());
        kept.push(piece.clone());
        kept.push(bytes::Bytes::from_static(b"end"));
        assert_eq!(kept.len, PARKED_BYTES);
        assert_eq!(kept.chunks.iter().map(bytes::Bytes::len).sum::<usize>(), PARKED_BYTES);
        assert_eq!(kept.chunks.back().map(|c| &c[..]), Some(&b"end"[..]));
    }

    /// A transfer left at the end of the file does not take a request past it: that is told `416`
    /// as ever.
    #[tokio::test]
    async fn a_transfer_left_at_the_end_does_not_answer_past_it() {
        let file = twenty_k();
        let mut fake = Fake::of(file.clone(), &[]);
        ask_leaving(&mut fake, "bytes=0-", 19_999).await;
        let parked = fake.parked.as_ref().expect("parked");
        assert_eq!(parked.pos, 20_000);
        assert!(parked.gives(19_999) && !parked.gives(20_000));
        let mut kept = Kept::default();
        kept.push(bytes::Bytes::new());
        assert!(kept.chunks.is_empty());
    }

    /// The head and the body bytes of the answer to `range`.
    async fn ask_bytes(fake: &mut Fake, range: &str) -> (String, Vec<u8>) {
        let mut out = Vec::new();
        relay(
            fake,
            &request(false, Some(range)),
            &mut out,
            Duration::from_secs(5),
            &Progress::default(),
            staying(),
        )
        .await;
        let split = out.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        (
            String::from_utf8(out[..split].to_vec()).unwrap(),
            out[split + 4..].to_vec(),
        )
    }

    fn part(most: usize) -> Storing {
        Storing::Part { most, sized: true }
    }

    #[tokio::test]
    async fn a_part_shorter_than_asked_is_followed_by_the_rest() {
        let mut fake = Fake::new(&[part(4), part(4)]);
        let (head, body) = ask(&mut fake, false, None).await;
        assert!(
            head.starts_with("HTTP/1.1 200 OK") && head.contains("Content-Length: 10\r\n"),
            "{head}"
        );
        assert_eq!(body, "0123456789");
        assert_eq!(fake.asked, [None, from(4, Some(9)), from(8, Some(9))]);
        let mut fake = Fake::new(&[part(1)]);
        let (head, body) = ask(&mut fake, false, Some("bytes=3-")).await;
        assert!(
            head.contains("Content-Range: bytes 3-9/10\r\nContent-Length: 7\r\n"),
            "{head}"
        );
        assert_eq!(body, "3456789");
    }

    #[tokio::test]
    async fn a_range_is_served_by_the_real_size() {
        // Past the end of the file: up to its last byte, as many as there are.
        let (head, body) = ask(&mut Fake::new(&[]), false, Some("bytes=7-12")).await;
        assert!(
            head.contains("Content-Range: bytes 7-9/10\r\nContent-Length: 3\r\n"),
            "{head}"
        );
        assert_eq!(body, "789");
        // The last bytes by the size the storage gives, whatever the message said.
        let (head, body) = ask(&mut Fake::new(&[]), false, Some("bytes=-2")).await;
        assert!(head.contains("Content-Range: bytes 8-9/10\r\n"), "{head}");
        assert_eq!(body, "89");
        // None there: 416 with the size of the file.
        let (head, body) = ask(&mut Fake::new(&[]), false, Some("bytes=10-")).await;
        assert!(
            head.starts_with("HTTP/1.1 416") && head.contains("Content-Range: bytes */10\r\n"),
            "{head}"
        );
        assert_eq!(body, "");
        // A part of a file of unknown size: as the storage gave it, and no more.
        let mut fake = Fake::new(&[Storing::Part { most: 3, sized: false }]);
        let (head, body) = ask(&mut fake, false, Some("bytes=2-")).await;
        assert!(
            head.contains("Content-Range: bytes 2-4/*\r\nContent-Length: 3\r\n"),
            "{head}"
        );
        assert_eq!(body, "234");
        assert_eq!(fake.asked.len(), 1);
    }

    #[tokio::test]
    async fn a_whole_file_of_unknown_size_goes_whole() {
        let mut fake = Fake::new(&[Storing::Unsized]);
        let (head, body) = ask(&mut fake, false, Some("bytes=5-")).await;
        assert!(head.starts_with("HTTP/1.1 200 OK"), "{head}");
        assert!(
            !head.contains("Content-Range") && !head.contains("Content-Length"),
            "{head}"
        );
        assert!(head.contains("Accept-Ranges: none\r\n"), "{head}");
        assert_eq!(body, "0123456789");
        // A part of unknown size for the whole file: the next ones follow until the storage has
        // no more.
        let mut fake = Fake::new(&[
            Storing::Part { most: 4, sized: false },
            Storing::Part { most: 4, sized: false },
            Storing::Part { most: 4, sized: false },
        ]);
        let (head, body) = ask(&mut fake, false, None).await;
        assert!(
            head.starts_with("HTTP/1.1 200 OK") && !head.contains("Content-Length"),
            "{head}"
        );
        assert_eq!(body, "0123456789");
        assert_eq!(fake.asked.last(), Some(&from(10, None)));
    }

    #[tokio::test]
    async fn a_part_broken_off_goes_on_from_where_it_stopped() {
        let mut fake = Fake::new(&[Storing::Broken(3), Storing::Broken(2)]);
        let (_, body) = ask(&mut fake, false, None).await;
        assert_eq!(body, "0123456789");
        assert_eq!(fake.asked, [None, from(3, Some(9)), from(5, Some(9))]);
        // A storage that gives nothing more: given up on.
        let mut fake = Fake::new(&[
            Storing::Broken(4),
            Storing::Broken(0),
            Storing::Broken(0),
            Storing::Broken(0),
        ]);
        let (_, body) = ask(&mut fake, false, None).await;
        assert_eq!(body, "0123");
        assert_eq!(fake.asked.len(), 1 + RESUMES as usize);
        // Another size than at first: another file, not its rest.
        let mut fake = Fake::new(&[part(4), Storing::Resized(20)]);
        let (_, body) = ask(&mut fake, false, None).await;
        assert_eq!(body, "0123");
    }

    #[tokio::test]
    async fn no_more_goes_than_the_answer_says() {
        // The rest of a part comes as a whole file of unknown size: cut at the end of the part.
        let mut fake = Fake::new(&[Storing::Broken(0), Storing::Unsized]);
        let (head, body) = ask(&mut fake, false, Some("bytes=0-3")).await;
        assert!(head.contains("Content-Length: 4\r\n"), "{head}");
        assert_eq!(body, "0123");
        // What has gone of it is read past.
        let mut fake = Fake::new(&[Storing::Broken(2), Storing::Unsized]);
        let (_, body) = ask(&mut fake, false, Some("bytes=0-3")).await;
        assert_eq!(body, "0123");
        let mut fake = Fake::new(&[Storing::Broken(1), Storing::Unsized]);
        let (head, body) = ask(&mut fake, false, Some("bytes=3-6")).await;
        assert!(
            head.contains("Content-Range: bytes 3-6/10\r\nContent-Length: 4\r\n"),
            "{head}"
        );
        assert_eq!(body, "3456");
        assert_eq!(fake.asked, [from(3, Some(6)), from(4, Some(6))]);
    }

    #[tokio::test]
    async fn a_file_over_the_limit_is_not_asked_for_again() {
        let mut fake = Fake::new(&[Storing::TooLarge]);
        let (_, body) = ask(&mut fake, false, None).await;
        assert_eq!(body, "01");
        assert_eq!(fake.asked.len(), 1);
    }

    /// Regression: a seek whose request to the storage did not get there ended the video ("network:
    /// error sending request"). It is asked once more; a second failure is told.
    #[tokio::test]
    async fn a_request_that_did_not_get_there_is_asked_once_more() {
        let mut fake = Fake::new(&[Storing::Busy]);
        let (head, body) = ask(&mut fake, false, Some("bytes=2-")).await;
        assert!(head.starts_with("HTTP/1.1 206"), "{head}");
        assert_eq!(body, "23456789");
        assert_eq!(fake.asked.len(), 2);
        let mut fake = Fake::new(&[Storing::Busy, Storing::Busy]);
        let (head, _) = ask(&mut fake, false, None).await;
        assert!(head.starts_with("HTTP/1.1 502"), "{head}");
        assert_eq!(fake.asked.len(), 2);
        // A refusal is not asked again.
        let mut fake = Fake::new(&[Storing::Fails]);
        ask(&mut fake, false, None).await;
        assert_eq!(fake.asked.len(), 1);
    }

    #[tokio::test]
    async fn what_the_storage_fails_the_player_is_told() {
        let mut fake = Fake::new(&[Storing::Fails]);
        let (head, _) = ask(&mut fake, false, None).await;
        assert!(head.starts_with("HTTP/1.1 502"), "{head}");
        let mut fake = Fake::new(&[Storing::Gone]);
        let (head, _) = ask(&mut fake, false, None).await;
        assert!(head.starts_with("HTTP/1.1 404"), "{head}");
        let mut fake = Fake::new(&[]);
        let (head, _) = ask(&mut fake, false, Some("bytes=-0")).await;
        assert!(head.starts_with("HTTP/1.1 416"), "{head}");
    }

    #[tokio::test]
    async fn a_head_says_what_the_whole_file_is() {
        let mut fake = Fake::new(&[]);
        let (head, body) = ask(&mut fake, true, Some("bytes=2-3")).await;
        assert!(
            head.starts_with("HTTP/1.1 200 OK") && head.contains("Content-Length: 10\r\n"),
            "{head}"
        );
        assert!(!head.contains("Content-Range"), "{head}");
        assert_eq!(body, "");
        assert_eq!(fake.asked, [None]);
    }

    /// Reads the head of the answer from `client` and a few bytes of the body, then stops reading;
    /// returns them.
    async fn read_a_little(client: &mut (impl tokio::io::AsyncRead + Unpin)) -> Vec<u8> {
        let mut got = Vec::new();
        let mut buf = [0u8; 512];
        while !got.windows(4).any(|w| w == b"\r\n\r\n") || got.len() < 600 {
            let n = client.read(&mut buf).await.unwrap();
            assert!(n > 0);
            got.extend_from_slice(&buf[..n]);
        }
        got
    }

    #[tokio::test]
    async fn a_player_that_stops_taking_the_video_does_not_hold_the_server() {
        let mut fake = Fake::of(vec![7; 1 << 20], &[]);
        let (mut client, mut out) = tokio::io::duplex(8 * 1024 + 100);
        let whole = request(false, None);
        let progress = Progress::default();
        let relay = relay(
            &mut fake,
            &whole,
            &mut out,
            Duration::from_millis(100),
            &progress,
            staying(),
        );
        let ((), mut got) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(relay, read_a_little(&mut client))
        })
        .await
        .unwrap();
        // The log says where the bytes the player has got end, also of a piece it took a part of:
        // the pieces are of 4096 bytes, and the room of the connection is not a sum of them.
        drop(out);
        client.read_to_end(&mut got).await.unwrap();
        let body = got.len() - (got.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4);
        let at = progress.at.load(Ordering::Relaxed);
        assert_eq!(at, body as u64);
        assert_ne!(at % 4096, 0);
        assert_eq!(progress.end(), Some(1 << 20));
    }

    fn video(me: &str, connection: u64, session: u64) -> Video {
        Video {
            file_id: "f".into(),
            name: "clip.mp4".into(),
            owner: Owner::new(&mostik_core::UserId(me.into()), connection),
            session,
        }
    }

    fn owner(me: &str, connection: u64) -> Owner {
        Owner::new(&mostik_core::UserId(me.into()), connection)
    }

    #[tokio::test]
    async fn the_end_of_the_session_stops_the_videos_playing() {
        let registry = Registry::default();
        assert!(registry.remember("t".into(), video("a", 1, 1), registry.ticket(), |_| true));
        // A storage that does not answer, and a player that stopped taking the body.
        for (file, storing) in [(vec![7; 10], Storing::Silent), (vec![7; 1 << 20], part(usize::MAX))] {
            let stop = registry.watch();
            let mut fake = Fake::of(file, &[storing]);
            let (mut client, mut out) = tokio::io::duplex(8 * 1024);
            let (_reader, quiet) = tokio::io::duplex(64);
            let whole = request(false, None);
            let progress = Progress::default();
            let work = answer(
                &mut fake,
                &whole,
                quiet,
                &mut out,
                stop,
                Duration::from_secs(60),
                &progress,
            );
            let forget = async {
                if matches!(storing, Storing::Silent) {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                } else {
                    read_a_little(&mut client).await;
                }
                registry.forget();
            };
            let ((), ()) = tokio::time::timeout(Duration::from_secs(5), async { tokio::join!(work, forget) })
                .await
                .unwrap();
            assert!(fake.dropped.load(Ordering::SeqCst));
        }
        assert!(registry.get("t", &owner("a", 1), |_| true).is_none());
    }

    #[tokio::test]
    async fn a_player_gone_stops_the_reading_of_the_storage() {
        // The storage has not answered yet, or reads past the bytes before a far range of a
        // whole file it sent: the player closes the connection before a byte comes. A part come
        // is kept for its coming back, not read on.
        for storing in [Storing::Silent, Storing::Slow, part(usize::MAX)] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let client = TcpStream::connect(listener.local_addr().unwrap()).await.unwrap();
            let (stream, _) = listener.accept().await.unwrap();
            let (reader, mut writer) = stream.into_split();
            // Larger than the room of the connection: the player leaves a transfer going on.
            let mut fake = Fake::of(vec![7; 32 << 20], &[storing]);
            let (_registry, stop) = {
                let registry = Registry::default();
                let stop = registry.watch();
                (registry, stop)
            };
            let far = request(false, Some("bytes=900000-"));
            let progress = Progress::default();
            let work = answer(
                &mut fake,
                &far,
                reader,
                &mut writer,
                stop,
                Duration::from_secs(60),
                &progress,
            );
            let close = async {
                let mut client = client;
                if matches!(storing, Storing::Part { .. }) {
                    read_a_little(&mut client).await;
                } else {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                drop(client);
            };
            let ((), ()) = tokio::time::timeout(Duration::from_secs(5), async { tokio::join!(work, close) })
                .await
                .unwrap();
            match storing {
                Storing::Silent => assert!(fake.dropped.load(Ordering::SeqCst)),
                _ => {
                    let parked = fake.parked.as_ref().unwrap_or_else(|| panic!("{storing:?} not parked"));
                    let from = parked.pos - parked.kept_len as u64;
                    assert!(from >= 900_000 && parked.gives(from), "{storing:?}: {from}");
                }
            }
        }
    }

    #[tokio::test]
    async fn a_head_past_its_limit_is_not_taken() {
        // A head `len` bytes long, the empty line that ends it included.
        let head = |len: usize| {
            let mut head = b"GET /x HTTP/1.1\r\nX-Pad: ".to_vec();
            head.resize(len - 4, b'a');
            head.extend_from_slice(b"\r\n\r\n");
            head
        };
        let read = |bytes: Vec<u8>| async move {
            let (mut client, mut server) = tokio::io::duplex(64 * 1024);
            client.write_all(&bytes).await.unwrap();
            read_head(&mut server).await
        };
        assert!(read(head(HEAD_LIMIT)).await.is_some());
        // Its end comes in the read that goes past the limit.
        assert!(read(head(HEAD_LIMIT + 1)).await.is_none());
        assert!(read(head(HEAD_LIMIT + 500)).await.is_none());
    }

    #[tokio::test]
    async fn a_request_with_no_room_is_told_the_server_is_busy() {
        let (mut client, server) = tokio::io::duplex(4096);
        let (reader, writer) = tokio::io::split(server);
        client
            .write_all(b"GET /0123456789abcdef0123456789abcdef HTTP/1.1\r\nHost: 127.0.0.1:8000\r\n\r\n")
            .await
            .unwrap();
        refuse(reader, writer, 8000).await;
        let mut got = vec![0; 64];
        let n = client.read(&mut got).await.unwrap();
        assert!(got[..n].starts_with(b"HTTP/1.1 503"));
    }

    #[test]
    fn an_address_is_of_its_session_and_account_alone() {
        let registry = Registry::default();
        let a = owner("a", 1);
        // Given as the session ended: not kept.
        assert!(!registry.remember("old".into(), video("a", 1, 1), registry.ticket(), |s| s == 2));
        assert!(registry.get("old", &a, |_| true).is_none());
        assert!(registry.remember("t".into(), video("a", 1, 2), registry.ticket(), |s| s == 2));
        assert!(registry.get("t", &a, |s| s == 2).is_some());
        // Another account in the same session (a reconnection), or a later session.
        assert!(registry.get("t", &owner("b", 1), |s| s == 2).is_none());
        assert!(registry.get("t", &a, |s| s == 3).is_none());
        // Only the latest addresses are kept.
        for i in 0..KEPT {
            assert!(registry.remember(format!("n{i}"), video("a", 1, 2), registry.ticket(), |_| true));
        }
        assert!(registry.get("t", &a, |_| true).is_none());
        assert!(registry.get("n0", &a, |_| true).is_some());
        // Asked for just now, it stays, and the one after it goes.
        assert!(registry.remember("next".into(), video("a", 1, 2), registry.ticket(), |_| true));
        assert!(registry.get("n0", &a, |_| true).is_some());
        assert!(registry.get("n1", &a, |_| true).is_none());
    }

    #[test]
    fn an_unnamed_account_has_its_addresses_over_one_connection_alone() {
        let unknown = super::super::connection::UNKNOWN_ME;
        let registry = Registry::default();
        assert!(registry.remember("t".into(), video(unknown, 1, 1), registry.ticket(), |_| true));
        assert!(registry.get("t", &owner(unknown, 1), |_| true).is_some());
        // Reconnected, Telemost still not naming the user: maybe someone else.
        assert!(registry.get("t", &owner(unknown, 2), |_| true).is_none());
    }

    fn grant_t(registry: &Registry, ticket: u64, session: u64, current: u64) -> bool {
        grant(
            registry,
            ticket,
            "t".into(),
            ("f".into(), "clip.mp4".into()),
            (owner("a", 1), session),
            |s| s == current,
        )
    }

    #[test]
    fn an_address_given_over_the_connection_of_an_ended_session_is_not_kept() {
        let registry = Registry::default();
        // The command took its ticket and got the connection of session 1 …
        let ticket = registry.ticket();
        // … the sign-out began session 2 and forgot the addresses, the connection not yet taken
        // down …
        registry.forget();
        // … and the command, going on, does not keep its address.
        assert!(!grant_t(&registry, ticket, 1, 2));
        // Nor does one that got that connection after the addresses were forgotten: the session
        // is the connection's, not the current one.
        assert!(!grant_t(&registry, registry.ticket(), 1, 2));
        assert!(registry.get("t", &owner("a", 1), |_| true).is_none());
        assert!(grant_t(&registry, registry.ticket(), 2, 2));
    }

    #[tokio::test]
    async fn an_address_is_not_kept_when_the_addresses_go_while_the_connection_is_looked_up() {
        let registry = Registry::default();
        // A sign-out forgets the addresses while the command waits for the connection, which is
        // still the one of the session that ends.
        let connection = async {
            registry.forget();
            Ok((owner("a", 1), 1))
        };
        let (ticket, owner_got, session) = against(&registry, connection).await.unwrap();
        let file = ("f".into(), "clip.mp4".into());
        assert!(!grant(
            &registry,
            ticket,
            "t".into(),
            file.clone(),
            (owner_got, session),
            |_| true
        ));
        // Nothing forgotten meanwhile: kept.
        let (ticket, owner_got, session) = against(&registry, async { Ok((owner("a", 1), 1)) }).await.unwrap();
        assert!(grant(&registry, ticket, "t".into(), file, (owner_got, session), |s| s == 1));
        // No connection: no address.
        assert!(
            against(&registry, async { Err("reconnecting".to_owned()) })
                .await
                .is_err()
        );
    }

    #[test]
    fn an_address_is_not_kept_past_a_reconnection_as_another_account() {
        let registry = Registry::default();
        let ticket = registry.ticket();
        // The session goes on, the account changes meanwhile.
        registry.switch(Some(&owner("a", 1)), &owner("b", 2));
        assert!(!grant_t(&registry, ticket, 1, 1));
        assert!(registry.get("t", &owner("a", 1), |_| true).is_none());
    }

    #[test]
    fn another_owner_connecting_stops_the_videos_of_the_one_before() {
        let unknown = super::super::connection::UNKNOWN_ME;
        let registry = Registry::default();
        assert!(registry.remember("t".into(), video(unknown, 1, 1), registry.ticket(), |_| true));
        let mut stop = registry.watch();
        // The same account reconnecting: its videos go on.
        let guid = "00000000-0000-4000-8000-000000000001";
        registry.switch(Some(&owner(guid, 1)), &owner(guid, 2));
        assert!(!stop.has_changed().unwrap());
        assert!(registry.get("t", &owner(unknown, 1), |_| true).is_some());
        // Two connections of users not named: maybe two people.
        registry.switch(Some(&owner(unknown, 1)), &owner(unknown, 2));
        assert!(stop.has_changed().unwrap());
        stop.mark_unchanged();
        assert!(registry.get("t", &owner(unknown, 1), |_| true).is_none());
        // The first connection: nothing before it.
        registry.switch(None, &owner(unknown, 3));
        assert!(!stop.has_changed().unwrap());
    }

    #[tokio::test]
    async fn a_size_told_later_ends_the_transfer() {
        // A part of unknown size, then the rest with the size: no request past the end.
        let mut fake = Fake::new(&[Storing::Part { most: 4, sized: false }, part(usize::MAX)]);
        let mut out = Vec::new();
        let progress = Progress::default();
        relay(
            &mut fake,
            &request(false, None),
            &mut out,
            Duration::from_secs(5),
            &progress,
            staying(),
        )
        .await;
        let out = String::from_utf8(out).unwrap();
        let (head, body) = out.split_once("\r\n\r\n").unwrap();
        assert!(!head.contains("Content-Length"), "{head}");
        assert_eq!(body, "0123456789");
        assert_eq!(fake.asked, [None, from(4, None)]);
        // The log knows the end too.
        assert_eq!((progress.at.load(Ordering::Relaxed), progress.end()), (10, Some(10)));
    }
}
