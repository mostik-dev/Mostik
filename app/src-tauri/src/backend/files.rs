//! Files: attachments served to the UI from a memory cache and saved to "Downloads", links and
//! files opened outside the app, and the files the user picks, pastes and sends.

use std::collections::BTreeMap;
use std::sync::Arc;

use mostik_core::{ChatId, Message, Timestamp, UserId};
use mostik_ipc::cmd::{self, Args, DownloadArgs, FileArgs, Out, SaveArgs, SendFilesArgs, UploadFileArgs, UrlArgs};
use mostik_yandex::convert::{self, LiveEvent};
use mostik_yandex::diag::id_pattern;
use mostik_yandex::web::{DiskFile, WebClient, WebError, percent_decode};
use mostik_yandex::wire::{self, request_id};
use serde_json::{Value, json};
use tauri::{AppHandle, Emitter, Manager};

use super::messages::sent_from_reply;
use super::{AppState, Live, PendingFile, live, live_again, push, sending_options, service, target_chat, text};
use crate::call;

/// In-memory attachment cache: showing an image again does not hit the network.
#[derive(Default)]
pub(super) struct FileCache {
    items: std::collections::HashMap<String, (bytes::Bytes, String)>,
    order: std::collections::VecDeque<String>,
    bytes: usize,
}

const FILE_CACHE_LIMIT: usize = 64 * 1024 * 1024;

/// The largest attachment served to the UI (an image, whole or a preview): it is held in memory.
const MIB: u64 = 1024 * 1024;
const SERVED_FILE_LIMIT: u64 = 50 * MIB;
pub(super) const PREVIEW_LIMIT: u64 = 12 * MIB;
static PREVIEW_BUDGET: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(64);

fn remote_limit(size: Option<&str>) -> u64 {
    if size.is_some() {
        PREVIEW_LIMIT
    } else {
        SERVED_FILE_LIMIT
    }
}

async fn preview_budget(
    budget: &tokio::sync::Semaphore,
    limit: u64,
    prefetch: bool,
) -> Option<tokio::sync::SemaphorePermit<'_>> {
    let permits = limit.div_ceil(MIB) as u32;
    if prefetch {
        budget.try_acquire_many(permits).ok()
    } else {
        budget.acquire_many(permits).await.ok()
    }
}

/// The largest attachment saved to "Downloads".
const SAVED_FILE_LIMIT: u64 = 4 * 1024 * 1024 * 1024;

use mostik_ipc::{ATTACHMENTS_PER_MESSAGE, PickedFiles, SAVES_AT_ONCE};

/// The attachments of the messages the UI got, by file id: their names and sizes as the messages
/// give them. Only these are saved, under these names: a script in the window cannot have any
/// file saved under any name, and a download cannot run much past the size the message says.
/// They belong to one account, taken on when its connection is made (see [`KnownFiles::adopt`]): a
/// late answer for another account, or of a session signed out of, does not mix in.
#[derive(Default)]
pub(super) struct KnownFiles {
    owner: Option<Owner>,
    files: std::collections::HashMap<String, KnownFile>,
}

/// Whose files and videos are: an account or, for a user Telemost has not named
/// ([`super::connection::UNKNOWN_ME`]), one connection alone. Two sign-ins that are both unnamed
/// may be two people.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Owner {
    me: UserId,
    connection: Option<u64>,
}

impl Owner {
    /// The owner of what connection number `connection` of account `me` gets: an account not
    /// known for sure (the stand-in `me`, an empty or strange ID) owns that connection alone.
    pub(super) fn new(me: &UserId, connection: u64) -> Self {
        Self {
            me: me.clone(),
            connection: (!super::connection::known_account(&me.0)).then_some(connection),
        }
    }

    /// The owner of a message pushed over connection number `connection`, whose account is `me`
    /// when known: before Telemost has named the user, the stand-in.
    pub(super) fn of_push(me: Option<&UserId>, connection: u64) -> Self {
        Self::new(me.unwrap_or(&UserId(super::connection::UNKNOWN_ME.into())), connection)
    }
}

/// The most attachments of pushed messages a connection keeps while it is made.
const EARLY_FILES: usize = 4096;

/// Keeps the attachments of `message` pushed over a connection that is not installed yet in
/// `early` (its [`Shared`] list); `false` when it is installed, and they go to the files known.
fn keep_early(early: &mut Option<Vec<mostik_core::Attachment>>, message: &Message) -> bool {
    let Some(early) = early else { return false };
    let room = EARLY_FILES.saturating_sub(early.len());
    early.extend(attachments_of([message]).take(room).cloned());
    true
}

/// The attachments of `messages`, forwarded ones too.
fn attachments_of<'a>(
    messages: impl IntoIterator<Item = &'a Message>,
) -> impl Iterator<Item = &'a mostik_core::Attachment> {
    messages.into_iter().flat_map(|m| {
        m.attachments
            .iter()
            .chain(m.forwarded.iter().flat_map(|f| f.attachments.iter()))
    })
}

/// Records the attachments of `message` pushed over the connection with list `shared` of session
/// `session`: kept in the connection until it is installed, as the UI shows such messages once it
/// has the snapshot.
pub(super) fn note_pushed(state: &AppState, shared: &std::sync::Mutex<super::Shared>, session: u64, message: &Message) {
    note_pushed_to(
        &state.known_files,
        shared,
        || state.session.is_current(session),
        message,
    );
}

/// [`note_pushed`] to `known`, while `current` says the session goes on. Once the connection is
/// installed, they are of its account as it is then, under the lock that found the list gone:
/// not as the push found it, before Telemost named the user.
fn note_pushed_to(
    known: &std::sync::Mutex<KnownFiles>,
    shared: &std::sync::Mutex<super::Shared>,
    current: impl Fn() -> bool,
    message: &Message,
) {
    let owner = {
        let Ok(mut sh) = shared.lock() else { return };
        if keep_early(&mut sh.early_files, message) {
            return;
        }
        Owner::of_push(sh.me.as_ref(), sh.connection)
    };
    if let Ok(mut known) = known.lock()
        && current()
    {
        known.note(&owner, [message]);
    }
}

/// The connection of `owner` with list `shared` is installed: the files known are its, of
/// `messages` (its snapshot) and of the messages pushed while it connected. The files known are
/// locked first and the connection's list taken under them: a push that finds the list gone
/// waits until they are this connection's.
pub(super) fn install_files(
    known: &std::sync::Mutex<KnownFiles>,
    shared: &std::sync::Mutex<super::Shared>,
    owner: &Owner,
    messages: &[Message],
) {
    install_files_then(known, shared, owner, messages, || {});
}

/// [`install_files`], doing `taken` once the list is taken, before the files are taken over.
fn install_files_then(
    known: &std::sync::Mutex<KnownFiles>,
    shared: &std::sync::Mutex<super::Shared>,
    owner: &Owner,
    messages: &[Message],
    taken: impl FnOnce(),
) {
    if let Ok(mut known) = known.lock() {
        let early = shared.lock().ok().and_then(|mut sh| sh.early_files.take());
        taken();
        known.take_over(owner, messages, early.unwrap_or_default());
    }
}

#[derive(Default)]
struct KnownFile {
    /// The names the file has in messages, and where it was saved under each.
    names: BTreeMap<String, Option<std::path::PathBuf>>,
    size: u64,
}

/// What a save of a known file may do.
#[derive(Debug, PartialEq)]
pub(super) struct SaveRule {
    /// How many bytes the download may take.
    pub(super) limit: u64,
    /// Where it was saved already under that name.
    saved: Option<std::path::PathBuf>,
}

impl KnownFiles {
    /// A connection of `owner` is made: the files of another one go.
    pub(super) fn adopt(&mut self, owner: &Owner) {
        if self.owner.as_ref() != Some(owner) {
            self.files.clear();
            self.owner = Some(owner.clone());
        }
    }

    /// The connection of `owner` is installed: the files are its, of `messages` (its snapshot)
    /// and of `early` (of the messages pushed while it connected).
    pub(super) fn take_over(&mut self, owner: &Owner, messages: &[Message], early: Vec<mostik_core::Attachment>) {
        self.adopt(owner);
        self.note(owner, messages);
        self.note_attachments(owner, early.iter());
    }

    /// Records the attachments of `messages` of `owner`, forwarded ones too; nothing when the
    /// files are another one's (an answer that comes late).
    pub(super) fn note<'a>(&mut self, owner: &Owner, messages: impl IntoIterator<Item = &'a Message>) {
        self.note_attachments(owner, attachments_of(messages));
    }

    fn note_attachments<'a>(&mut self, owner: &Owner, attachments: impl Iterator<Item = &'a mostik_core::Attachment>) {
        if self.owner.as_ref() != Some(owner) {
            return;
        }
        for a in attachments {
            let known = self.files.entry(a.file_id.clone()).or_default();
            known.names.entry(a.name.clone()).or_default();
            known.size = known.size.max(a.size);
        }
    }

    /// How file `id` named `name` may be saved for `owner`; `None` when no message of that account
    /// has that file under that name.
    pub(super) fn rule(&self, owner: &Owner, id: &str, name: &str) -> Option<SaveRule> {
        if self.owner.as_ref() != Some(owner) {
            return None;
        }
        let known = self.files.get(id)?;
        let saved = known.names.get(name)?.clone();
        let limit = match known.size {
            // Not said: the general limit.
            0 => SAVED_FILE_LIMIT,
            // A little over what the message says, in case its count is a bit off.
            size => size.saturating_add(size / 8 + 64 * 1024).min(SAVED_FILE_LIMIT),
        };
        Some(SaveRule { limit, saved })
    }

    /// File `id` named `name` has been saved at `path`. One saved there before is there no more.
    fn saved(&mut self, id: &str, name: &str, path: std::path::PathBuf) {
        for at in self.files.values_mut().flat_map(|k| k.names.values_mut()) {
            at.take_if(|at| *at == path);
        }
        if let Some(saved) = self.files.get_mut(id).and_then(|k| k.names.get_mut(name)) {
            *saved = Some(path);
        }
    }

    pub(super) fn clear(&mut self) {
        self.owner = None;
        self.files.clear();
    }
}

/// Where the attachments saved to "Downloads" went, kept over restarts: a second click on a file
/// shows the copy saved before instead of downloading another one. For one account; the latest
/// [`SAVED_FILES_KEPT`] saves.
#[derive(Default, serde::Serialize, serde::Deserialize)]
struct SavedFiles {
    owner: String,
    files: Vec<SavedFile>,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct SavedFile {
    id: String,
    name: String,
    path: std::path::PathBuf,
}

/// The file in the app data dir that holds [`SavedFiles`]. A copy being written is named after
/// it too, so the sign-out removes both by this prefix.
pub(super) const SAVED_FILES: &str = "saved-files.json";

const SAVED_FILES_KEPT: usize = 200;

/// Held while [`SAVED_FILES`] is changed or removed: two downloads ending at once keep both
/// entries, and a download that outlived the sign-out does not write the file back after it.
static SAVED_FILES_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Taken by the sign-out while it removes [`SAVED_FILES`]: see [`SAVED_FILES_LOCK`].
pub(super) fn lock_saved_files() -> std::sync::MutexGuard<'static, ()> {
    SAVED_FILES_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// Account `me` of session `generation` has saved file `id` named `name` at `path`. Not kept
/// once the session has ended: the sign-out has removed the list or is about to.
fn remember_saved(
    app: &AppHandle,
    state: &AppState,
    generation: u64,
    me: &UserId,
    id: &str,
    name: &str,
    path: std::path::PathBuf,
) {
    let _one = lock_saved_files();
    if !state.session.is_current(generation) {
        return;
    }
    let mut saved = SavedFiles::load(app);
    saved.add(me, id, name, path);
    saved.store(app);
}

impl SavedFiles {
    fn load(app: &AppHandle) -> Self {
        let Ok(dir) = app.path().app_data_dir() else {
            return Self::default();
        };
        std::fs::read(dir.join(SAVED_FILES))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    /// Replaces the file at once, through a copy of this process's own: a reader never sees it
    /// half-written, nor does another Mostik writing it at the same time.
    fn store(&self, app: &AppHandle) {
        if let Ok(dir) = app.path().app_data_dir()
            && let Ok(json) = serde_json::to_vec(self)
        {
            let _ = crate::folders::make(&dir);
            let part = dir.join(format!("{SAVED_FILES}.{}.part", std::process::id()));
            if std::fs::write(&part, json).is_err() || std::fs::rename(&part, dir.join(SAVED_FILES)).is_err() {
                let _ = std::fs::remove_file(&part);
            }
        }
    }

    /// Where account `me` saved file `id` named `name`, if that file is still there.
    fn find(&self, me: &UserId, id: &str, name: &str) -> Option<std::path::PathBuf> {
        if self.owner != me.0 {
            return None;
        }
        self.files
            .iter()
            .rev()
            .find(|f| f.id == id && f.name == name)
            .map(|f| f.path.clone())
            .filter(|p| p.is_file())
    }

    /// Account `me` has saved file `id` named `name` at `path`. One saved there before is there no more.
    fn add(&mut self, me: &UserId, id: &str, name: &str, path: std::path::PathBuf) {
        if self.owner != me.0 {
            *self = Self {
                owner: me.0.clone(),
                files: Vec::new(),
            };
        }
        self.files.retain(|f| !(f.id == id && f.name == name) && f.path != path);
        self.files.push(SavedFile {
            id: id.to_owned(),
            name: name.to_owned(),
            path,
        });
        let extra = self.files.len().saturating_sub(SAVED_FILES_KEPT);
        self.files.drain(..extra);
    }
}

/// Records the attachments of messages handed to the UI that came over `live`: see [`KnownFiles`].
pub(super) fn note_files<'a>(state: &AppState, live: &Live, messages: impl IntoIterator<Item = &'a Message>) {
    note_files_of(state, live.session, &live.owner(), messages);
}

/// Records the attachments of messages of `owner` in session `session` handed to the UI, unless
/// the session has ended: checked under the lock, as a sign-out renews the session first and
/// clears the files after.
pub(super) fn note_files_of<'a>(
    state: &AppState,
    session: u64,
    owner: &Owner,
    messages: impl IntoIterator<Item = &'a Message>,
) {
    if let Ok(mut known) = state.known_files.lock()
        && state.session.is_current(session)
    {
        known.note(owner, messages);
    }
}

/// The saves going on that [`cancel_download`] can stop, by the number the UI gave each, and the
/// numbers stopped before their save began (a cancel may come before the save it stops).
#[derive(Default)]
pub(super) struct Saves {
    going: std::collections::HashMap<u64, tokio::sync::oneshot::Sender<()>>,
    stopped_early: std::collections::VecDeque<u64>,
}

/// How many stops of saves not begun are kept: one whose save never comes is forgotten in time.
const EARLY_STOPS_KEPT: usize = 64;

impl Saves {
    /// Save `download` begins: what tells it to stop, already told if it was stopped before.
    fn start(&mut self, download: u64) -> tokio::sync::oneshot::Receiver<()> {
        let (stop, stopped) = tokio::sync::oneshot::channel();
        if let Some(i) = self.stopped_early.iter().position(|&n| n == download) {
            self.stopped_early.remove(i);
            let _ = stop.send(());
        } else {
            self.going.insert(download, stop);
        }
        stopped
    }

    /// Save `download` has ended.
    fn end(&mut self, download: u64) {
        self.going.remove(&download);
    }

    /// Tells save `download` to stop; one that has not begun stops as it begins.
    fn stop(&mut self, download: u64) {
        match self.going.remove(&download) {
            Some(stop) => {
                let _ = stop.send(());
            }
            None => {
                if self.stopped_early.len() >= EARLY_STOPS_KEPT {
                    self.stopped_early.pop_front();
                }
                self.stopped_early.push_back(download);
            }
        }
    }
}

/// A save in progress, counted in [`AppState::saving`] until it ends.
struct Saving<'a>(&'a std::sync::atomic::AtomicUsize);

impl<'a> Saving<'a> {
    fn start(count: &'a std::sync::atomic::AtomicUsize) -> Option<Self> {
        use std::sync::atomic::Ordering;
        let mut current = count.load(Ordering::SeqCst);
        while current < SAVES_AT_ONCE {
            match count.compare_exchange_weak(current, current + 1, Ordering::SeqCst, Ordering::SeqCst) {
                Ok(_) => return Some(Self(count)),
                Err(actual) => current = actual,
            }
        }
        None
    }
}

impl Drop for Saving<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

impl FileCache {
    fn get(&self, key: &str) -> Option<(bytes::Bytes, String)> {
        self.items.get(key).cloned()
    }

    fn put(&mut self, key: String, bytes: bytes::Bytes, kind: String) {
        if self.items.contains_key(&key) || bytes.len() > FILE_CACHE_LIMIT / 4 {
            return;
        }
        self.bytes += bytes.len();
        self.order.push_back(key.clone());
        self.items.insert(key, (bytes, kind));
        while self.bytes > FILE_CACHE_LIMIT {
            let Some(old) = self.order.pop_front() else { break };
            if let Some((b, _)) = self.items.remove(&old) {
                self.bytes -= b.len();
            }
        }
    }
}

/// Raster picture types an attachment may go out as over `mostikfile`.
const RASTER_TYPES: [&str; 8] = [
    "image/png",
    "image/jpeg",
    "image/gif",
    "image/webp",
    "image/avif",
    "image/bmp",
    "image/heic",
    "image/heif",
];

/// The `Content-Type` an attachment of type `kind` goes out with over `mostikfile`: a raster
/// picture keeps its own, anything else is plain bytes (`application/octet-stream`), so no page,
/// script or document of a message ever runs as one. SVG is a document that may carry scripts
/// and links, and whoever uploaded a file chose its type: it goes as bytes too.
pub fn served_type(kind: &str) -> &str {
    let essence = kind.split(';').next().unwrap_or_default().trim();
    if RASTER_TYPES.iter().any(|t| t.eq_ignore_ascii_case(essence)) {
        kind
    } else {
        "application/octet-stream"
    }
}

/// The most pixels a preview of a local picture may have (see [`serve_file`]).
const PREVIEW_PIXELS: u64 = 40_000_000;

// Only one full-size photo in memory at once, off the async runtime.
static THUMBNAILS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);

/// Side of a preview: a 64 px PNG covers the 32 px card on a HiDPI screen.
const PREVIEW_SIDE: u32 = 64;

/// A picture of `size` bytes as a PNG that fits `side` by `side`. Reads the header before decoding.
pub(super) fn thumbnail(mut source: impl std::io::BufRead + std::io::Seek, size: u64, side: u32) -> Option<Vec<u8>> {
    if size > mostik_ipc::THUMB_MAX {
        return None;
    }
    let dims = imagesize::reader_size(&mut source).ok()?;
    if (dims.width as u64).saturating_mul(dims.height as u64) > PREVIEW_PIXELS {
        return None;
    }
    source.rewind().ok()?;
    let mut reader = image::ImageReader::new(source).with_guessed_format().ok()?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(192 * 1024 * 1024);
    use image::ImageDecoder;
    reader.limits(limits.clone());
    let mut decoder = reader.into_decoder().ok()?;
    // Keep the output buffer within the same budget as ImageReader::decode.
    limits.reserve(decoder.total_bytes()).ok()?;
    decoder.set_limits(limits).ok()?;
    let orientation = decoder
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut thumb = image::DynamicImage::from_decoder(decoder).ok()?.thumbnail(side, side);
    // Rotate the small image so a quarter turn never needs a second full-size buffer.
    thumb.apply_orientation(orientation);
    let mut png = std::io::Cursor::new(Vec::new());
    thumb.write_to(&mut png, image::ImageFormat::Png).ok()?;
    Some(png.into_inner())
}

/// Width and height of picture `bytes` as it is shown: a photo the camera turned a quarter (its EXIF
/// orientation) is as wide as it is high in the file. Reads the headers alone.
fn shown_size(bytes: &[u8]) -> Option<(u64, u64)> {
    use image::ImageDecoder;
    use image::metadata::Orientation;
    let size = imagesize::blob_size(bytes).ok()?;
    let (width, height) = (size.width as u64, size.height as u64);
    // One of a kind that does not decode here goes with the size in the file.
    let orientation = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()
        .and_then(|r| r.into_decoder().ok())
        .and_then(|mut d| d.orientation().ok());
    Some(match orientation {
        Some(
            Orientation::Rotate90 | Orientation::Rotate270 | Orientation::Rotate90FlipH | Orientation::Rotate270FlipH,
        ) => (height, width),
        _ => (width, height),
    })
}

async fn serve_thumbnail(file: SelectedFile) -> Result<(bytes::Bytes, String), String> {
    let permit = THUMBNAILS.acquire().await.map_err(|e| e.to_string())?;
    let data = file.read(mostik_ipc::THUMB_MAX).await.map_err(|e| e.to_string())?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        thumbnail(std::io::Cursor::new(&data), data.len() as u64, PREVIEW_SIDE)
    })
    .await
    .map_err(|e| e.to_string())?
    .map(|png| (png.into(), "image/png".into()))
    .ok_or_else(|| "no thumbnail".into())
}

#[derive(Debug, PartialEq, Eq)]
enum FileRoute<'a> {
    Remote(&'a str),
    Local(&'a str),
    Emoji(&'a str),
}

/// Route before decoding so anything inside a remote identifier stays remote.
fn file_route(path: &str) -> Option<FileRoute<'_>> {
    let (route, id) = path.strip_prefix('/')?.split_once('/')?;
    if id.is_empty() || id.contains('/') {
        return None;
    }
    match route {
        "remote" => Some(FileRoute::Remote(id)),
        "local" if id.len() == 36 && id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-') => {
            Some(FileRoute::Local(id))
        }
        "emoji" => Some(FileRoute::Emoji(id)),
        _ => None,
    }
}

/// Holds a local preview reservation through the protocol response.
pub struct ServedFile {
    pub bytes: bytes::Bytes,
    pub kind: String,
    pub local: bool,
    _budget: Option<tokio::sync::SemaphorePermit<'static>>,
}

/// Serves a remote attachment, a local selection or a cached emoji image.
pub async fn serve_file(app: &AppHandle, path: &str, query: Option<&str>) -> Result<ServedFile, String> {
    let route = file_route(path).ok_or("bad file identifier")?;
    let id = match route {
        FileRoute::Emoji(id) => {
            let (bytes, kind) = service::serve(app, &percent_decode(id)).await?;
            return Ok(ServedFile {
                bytes: bytes.into(),
                kind,
                local: false,
                _budget: None,
            });
        }
        FileRoute::Local(id) => {
            let state = app.state::<AppState>();
            let thumb = query == Some("size=thumb");
            let budget = if thumb {
                None
            } else {
                preview_budget(&PREVIEW_BUDGET, PREVIEW_LIMIT, false).await
            };
            let file = selection(&state, id)?;
            let (bytes, kind) = if thumb {
                serve_thumbnail(file).await?
            } else {
                let bytes = file.read(PREVIEW_LIMIT).await.map_err(|e| e.to_string())?;
                if imagesize::blob_size(&bytes)
                    .is_ok_and(|d| (d.width as u64).saturating_mul(d.height as u64) > PREVIEW_PIXELS)
                {
                    return Err("too large to preview".into());
                }
                (
                    bytes,
                    mime_guess::from_path(&file.name)
                        .first_or_octet_stream()
                        .essence_str()
                        .to_owned(),
                )
            };
            // A card can be removed while a preview waits to be read or decoded.
            selection(&state, id)?;
            return Ok(ServedFile {
                bytes,
                kind,
                local: true,
                _budget: budget,
            });
        }
        FileRoute::Remote(id) => percent_decode(id),
    };
    if !mostik_yandex::web::valid_file_id(&id) {
        return Err("bad file identifier".into());
    }
    let size = query
        .and_then(|q| q.split('&').find_map(|kv| kv.strip_prefix("size=")))
        .filter(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'));
    let started = std::time::Instant::now();
    let live = live(&app.state::<AppState>()).await?;
    let (bytes, kind) = cached_file(&live, &id, size, false).await?;
    eprintln!(
        "file {} {size:?}: {} bytes, {kind}, {:?}",
        id_pattern(&id),
        bytes.len(),
        started.elapsed()
    );
    Ok(ServedFile {
        bytes,
        kind,
        local: false,
        _budget: None,
    })
}

async fn cached_file(
    live: &Live,
    id: &str,
    size: Option<&str>,
    prefetch: bool,
) -> Result<(bytes::Bytes, String), String> {
    let key = format!("{id}?{}", size.unwrap_or(""));
    let cached = || live.files.lock().ok().and_then(|c| c.get(&key));
    if let Some(hit) = cached() {
        return Ok(hit);
    }
    let lock = live
        .downloads
        .lock()
        .map_err(|e| e.to_string())?
        .entry(key.clone())
        .or_default()
        .clone();
    let _guard = if prefetch {
        lock.try_lock().map_err(|_| "preview is already loading")?
    } else {
        lock.lock().await
    };
    // Someone else may have fetched it while we waited for the lock.
    let result = if let Some(hit) = cached() {
        Ok(hit)
    } else if let Some(_budget) = preview_budget(&PREVIEW_BUDGET, remote_limit(size), prefetch).await {
        live.web
            .fetch_file(id, size, remote_limit(size))
            .await
            .map(|(bytes, kind)| {
                let bytes = bytes::Bytes::from(bytes);
                if let Ok(mut c) = live.files.lock() {
                    c.put(key.clone(), bytes.clone(), kind.clone());
                }
                (bytes, kind)
            })
            .map_err(|e| e.to_string())
    } else {
        Err("preview budget is busy".into())
    };
    if let Ok(mut d) = live.downloads.lock()
        && Arc::strong_count(&lock) == 2
    {
        d.remove(&key);
    }
    result
}

/// How many image previews are fetched at the same time.
const PREFETCH_CONCURRENCY: usize = 6;

/// Fetches image previews in parallel while the UI renders the history.
pub(super) fn prefetch_previews(live: Arc<Live>, messages: &[Message]) {
    let ids: Vec<String> = messages
        .iter()
        .flat_map(|m| m.attachments.iter())
        .filter(|a| a.kind == mostik_core::AttachmentKind::Image)
        .map(|a| a.file_id.clone())
        .collect();
    if ids.is_empty() {
        return;
    }
    tauri::async_runtime::spawn(async move {
        use futures_util::StreamExt;
        // Owned futures: a stream of closures over borrowed IDs trips the `Send` check of `spawn`.
        let jobs: Vec<_> = ids
            .into_iter()
            .map(|id| {
                let live = live.clone();
                async move {
                    let _ = cached_file(&live, &id, Some("middle"), true).await;
                }
            })
            .collect();
        futures_util::stream::iter(jobs)
            .buffer_unordered(PREFETCH_CONCURRENCY)
            .for_each(|_| async {})
            .await;
    });
}

/// The event with how far a download of [`save_file`] has got ([`mostik_ipc::DownloadProgress`]).
pub const DOWNLOAD_EVENT: &str = "mostik://download";

/// Downloads an attachment to "Downloads" and returns the file path, without opening or showing
/// it: the UI shows a card with the progress and offers [`show_saved_file`], as Slack does. Only an
/// attachment of a message the UI got is saved, under its own name (see [`KnownFiles`]), only a few
/// at a time, and only once: a file saved before and still there is returned again instead.
#[tauri::command]
pub async fn save_file(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    args: Args<cmd::SaveFile>,
) -> Result<Out<cmd::SaveFile>, String> {
    let SaveArgs {
        file_id,
        name,
        download,
    } = args;
    // Before anything else waits: a cancel coming meanwhile finds the save.
    let generation = state.session.current();
    let mut stopped = match state.saves.lock() {
        Ok(mut saves) if state.session.is_current(generation) => saves.start(download),
        _ => return Err("could not save the file".into()),
    };
    let saved = save_file_as(&app, &state, file_id, name, (download, generation), &mut stopped).await;
    if let Ok(mut saves) = state.saves.lock()
        && state.session.is_current(generation)
    {
        saves.end(download);
    }
    saved
}

/// [`save_file`] of download `download`, which `stopped` stops.
async fn save_file_as(
    app: &AppHandle,
    state: &AppState,
    file_id: String,
    name: String,
    (download, generation): (u64, u64),
    stopped: &mut tokio::sync::oneshot::Receiver<()>,
) -> Result<String, String> {
    if !mostik_yandex::web::valid_file_id(&file_id) {
        return Err("bad file identifier".into());
    }
    let live = live(state).await?;
    if !state.session.is_current(generation) {
        return Err(STOPPED.into());
    }
    let rule = state
        .known_files
        .lock()
        .ok()
        .and_then(|known| known.rule(&live.owner(), &file_id, &name))
        .ok_or("not a file from a message")?;
    let before = rule
        .saved
        .filter(|p| p.is_file())
        .or_else(|| SavedFiles::load(app).find(&live.me, &file_id, &name));
    let path = match before {
        Some(path) => path,
        None => {
            let _saving = Saving::start(&state.saving).ok_or(cmd::DOWNLOADS_BUSY)?;
            // Stopped while it waited: nothing is written.
            if !matches!(
                stopped.try_recv(),
                Err(tokio::sync::oneshot::error::TryRecvError::Empty)
            ) {
                return Err(STOPPED.into());
            }
            let dir = app.path().download_dir().map_err(|e| e.to_string())?;
            let staging = dir.clone();
            let save_failed = |e: std::io::Error| {
                eprintln!("could not save the file: {e}");
                cmd::DOWNLOAD_SAVE_FAILED.to_owned()
            };
            let (file, staged) = tokio::task::spawn_blocking(move || crate::downloads::stage(&staging))
                .await
                .map_err(|e| e.to_string())?
                .map_err(save_failed)?;
            download_to(app, &live, (&file_id, download), file.into(), rule.limit, stopped).await?;
            if !matches!(
                stopped.try_recv(),
                Err(tokio::sync::oneshot::error::TryRecvError::Empty)
            ) {
                return Err(STOPPED.into());
            }
            let safe = crate::downloads::safe_name(&name);
            let handle = app.clone();
            let path = tokio::task::spawn_blocking(move || {
                if !super::session_goes_on(&handle, generation) {
                    return Err(STOPPED.into());
                }
                crate::downloads::publish(staged, &dir, &safe).map_err(save_failed)
            })
            .await
            .map_err(|e| e.to_string())??;
            if let Ok(mut known) = state.known_files.lock()
                && state.session.is_current(generation)
            {
                known.saved(&file_id, &name, path.clone());
            }
            remember_saved(app, state, generation, &live.me, &file_id, &name, path.clone());
            path
        }
    };
    Ok(path.display().to_string())
}

/// Shows an attachment [`save_file`] saved in the file manager, selected. Only a file this account
/// saved and that is still there: the UI names the attachment, never a path.
#[tauri::command]
pub async fn show_saved_file(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    args: Args<cmd::ShowSavedFile>,
) -> Result<Out<cmd::ShowSavedFile>, String> {
    let FileArgs { file_id, name } = args;
    let live = live(&state).await?;
    let path = state
        .known_files
        .lock()
        .ok()
        .and_then(|known| known.rule(&live.owner(), &file_id, &name))
        .and_then(|rule| rule.saved)
        .filter(|p| p.is_file())
        .or_else(|| SavedFiles::load(&app).find(&live.me, &file_id, &name))
        .ok_or_else(|| {
            text(
                &app,
                "Файла больше нет в «Загрузках»",
                "The file is no longer in Downloads",
            )
            .to_owned()
        })?;
    // D-Bus may have to start the file manager first: off the async threads.
    tokio::task::spawn_blocking(move || crate::downloads::reveal(&path))
        .await
        .map_err(|e| e.to_string())?
}

/// A writer that tells how many bytes have gone through it.
struct Counting<W, F> {
    inner: W,
    got: u64,
    report: F,
}

impl<W: tokio::io::AsyncWrite + Unpin, F: FnMut(u64) + Unpin> tokio::io::AsyncWrite for Counting<W, F> {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        let this = &mut *self;
        let written = std::task::ready!(std::pin::Pin::new(&mut this.inner).poll_write(cx, buf))?;
        this.got += written as u64;
        (this.report)(this.got);
        std::task::Poll::Ready(Ok(written))
    }

    fn poll_flush(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// What a save stopped by [`cancel_download`] fails with.
const STOPPED: &str = "the download was cancelled";

/// Writes attachment `file_id` into the staging `file`, as it arrives, up to `limit`
/// bytes, telling the UI how far download `download` has got ([`DOWNLOAD_EVENT`]), until `stopped`
/// says to stop ([`cancel_download`]). The caller publishes the staging file on success.
async fn download_to(
    app: &AppHandle,
    live: &Live,
    (file_id, download): (&str, u64),
    file: tokio::fs::File,
    limit: u64,
    stopped: &mut tokio::sync::oneshot::Receiver<()>,
) -> Result<(), String> {
    let mut reported: Option<std::time::Instant> = None;
    let report = {
        let app = app.clone();
        move |got: u64| {
            if reported.is_none_or(|t| t.elapsed() >= PROGRESS_EVERY) {
                reported = Some(std::time::Instant::now());
                let event = mostik_ipc::DownloadProgress { download, got };
                let _ = app.emit(DOWNLOAD_EVENT, event);
            }
        }
    };
    let mut out = Counting {
        inner: file,
        got: 0,
        report,
    };
    tokio::select! {
        done = live.web.download(file_id, &mut out, limit) => done.map(drop).map_err(|e| {
            eprintln!("download failed: {e:?}");
            e.to_string()
        }),
        _ = stopped => Err(STOPPED.to_owned()),
    }
}

pub(super) fn end_session(state: &AppState) {
    if let Ok(mut uploads) = state.uploads.lock() {
        uploads.reset();
    }
    if let Ok(mut saves) = state.saves.lock() {
        *saves = Saves::default();
    }
    if let Ok(mut picked) = state.selected_files.lock() {
        picked.clear();
    }
}

/// × on the card of a download going on: it stops, and the part saved goes.
#[tauri::command]
pub fn cancel_download(state: tauri::State<'_, AppState>, args: Args<cmd::CancelDownload>) -> Out<cmd::CancelDownload> {
    let DownloadArgs { download } = args;
    if let Ok(mut saves) = state.saves.lock() {
        saves.stop(download);
    }
}

/// "Edit" in your own profile: the name and photo are edited in Yandex ID.
#[tauri::command]
pub fn open_yandex_id() -> Result<Out<cmd::OpenYandexId>, String> {
    open_external("https://id.yandex.ru/personal")
}

/// A link from a message opens in the default browser, if it is safe to (see
/// [`mostik_core::markup::safe_url`]): the address comes from someone else's text.
/// A Telemost meeting link opens in the call window, like a huddle link in Slack.
#[tauri::command]
pub async fn open_url(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    args: Args<cmd::OpenUrl>,
) -> Result<Out<cmd::OpenUrl>, String> {
    let UrlArgs { url } = args;
    if !mostik_core::markup::safe_url(&url) {
        return Err("this link cannot be opened".into());
    }
    let session = state.session.current();
    if call::is_meeting_url(&url)
        && let Ok(live) = live(&state).await
    {
        let info = call::CallInfo {
            chat_id: None,
            label: text(&app, "Встреча в Телемосте", "Telemost meeting").to_owned(),
            generation: 0,
        };
        // The meeting rings for the user: joining it by its link answers it, and the ringtone
        // does not play while the window opens.
        let ring = crate::ring::answer(&app, None, &url);
        super::calls::note_joined(&state, session, &url);
        let opened = call::open(&app, &url, info, (live.web.jar(), super::call_owner(&live)), session).await;
        if opened.is_ok() {
            crate::ring::accept(&app, &url);
        } else if let Some(ring) = ring {
            crate::ring::answered(&app, &ring.id, false);
        }
        return opened;
    }
    if call::is_meeting_url(&url)
        && let Some(opened) = call::open_already(&app, &url).await
    {
        return opened;
    }
    open_external(&url)
}

/// Opens a link or a file in the program the system has for it.
#[cfg(not(target_os = "windows"))]
pub(crate) fn open_external(url: &str) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    let mut command = std::process::Command::new("xdg-open");
    #[cfg(target_os = "macos")]
    let mut command = std::process::Command::new("open");
    command.arg(mostik_yandex::endpoints::service_url(url).as_ref());
    // With the AppImage's libraries xdg-open and the browser it starts would crash on startup.
    #[cfg(target_os = "linux")]
    crate::appimage::outside(&mut command);
    command
        .spawn()
        .map(reap)
        .map_err(|e| format!("could not open the browser: {e}"))
}

/// Waits for a started helper (`xdg-open`, `open`) on a thread of its own: a child no one waits
/// for stays a zombie until Mostik exits, one for every link opened.
#[cfg(not(target_os = "windows"))]
pub(crate) fn reap(mut child: std::process::Child) {
    std::thread::spawn(move || {
        let _ = child.wait();
    });
}

/// Opens a link or a file in the program the system has for it. ShellExecuteW, not
/// `cmd /C start`: cmd would treat `&`, `|` and `^` in a link as its own syntax, cutting the
/// link short or running what follows `&` as a command.
#[cfg(target_os = "windows")]
pub(crate) fn open_external(url: &str) -> Result<(), String> {
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    use windows::core::{HSTRING, PCWSTR, w};

    let target = HSTRING::from(mostik_yandex::endpoints::service_url(url).as_ref());
    // SAFETY: both strings are NUL-terminated UTF-16 that live until the call returns.
    let result = unsafe { ShellExecuteW(None, w!("open"), &target, PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL) };
    // Values above 32 mean success; the rest are error codes.
    if result.0 as usize > 32 {
        Ok(())
    } else {
        Err(format!("could not open the browser: error {}", result.0 as usize))
    }
}

/// "+" in the composer: the system file picker.
#[tauri::command]
pub async fn pick_files(app: AppHandle) -> Result<Out<cmd::PickFiles>, String> {
    use tauri_plugin_dialog::DialogExt;
    pick(&app, app.dialog().file(), true).await
}

/// Shows the system file picker `dialog`, for several files at once if `many`, and allows sending
/// the files picked (see [`allow_files`]); none if the user cancels.
pub(crate) async fn pick(
    app: &AppHandle,
    dialog: tauri_plugin_dialog::FileDialogBuilder<tauri::Wry>,
    many: bool,
) -> Result<PickedFiles, String> {
    let generation = app.state::<AppState>().session.current();
    let (tx, rx) = tokio::sync::oneshot::channel();
    if many {
        dialog.pick_files(move |picked| {
            let _ = tx.send(picked.unwrap_or_default());
        });
    } else {
        dialog.pick_file(move |picked| {
            let _ = tx.send(picked.into_iter().collect());
        });
    }
    let picked: Vec<tauri_plugin_dialog::FilePath> = rx.await.map_err(|e| e.to_string())?;
    let paths: Vec<std::path::PathBuf> = picked.into_iter().filter_map(|f| f.into_path().ok()).collect();
    let app = app.clone();
    tokio::task::spawn_blocking(move || approve_files(&app, &paths, generation))
        .await
        .map_err(|e| e.to_string())
}

#[derive(Clone)]
pub(super) struct SelectedFile {
    source: DiskFile,
    pub(super) name: String,
    size: u64,
    modified: Option<std::time::SystemTime>,
    /// Where it was picked from, and what tells it from another file put there since
    /// ([`file_identity`]); `None` for one pasted, held in memory.
    path: Option<std::path::PathBuf>,
    identity: Option<(u64, u128)>,
    _slot: Option<Arc<tokio::sync::OwnedSemaphorePermit>>,
}

impl SelectedFile {
    pub(super) async fn read(&self, limit: u64) -> Result<bytes::Bytes, WebError> {
        self.source.read(self.size, limit).await
    }
}

pub(super) fn selection(state: &AppState, id: &str) -> Result<SelectedFile, String> {
    state
        .selected_files
        .lock()
        .ok()
        .and_then(|picked| picked.get(id).cloned())
        .ok_or_else(|| cmd::FILE_NOT_SELECTED.to_owned())
}

/// Opens a picked file for reading, and its metadata: only a plain file.
fn open_picked(path: &std::path::Path) -> Option<(std::fs::File, std::fs::Metadata)> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // A selected path might have become a pipe before it could be opened.
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = options.open(path).ok()?;
    let meta = file.metadata().ok().filter(|m| m.is_file())?;
    Some((file, meta))
}

/// What tells open file `file` (`meta`: its metadata) from another one at the same path: its
/// device and inode, or on Windows its volume and 128-bit file id (the 64-bit index is not unique
/// on ReFS); `None` when that cannot be told.
fn file_identity(file: &std::fs::File, meta: &std::fs::Metadata) -> Option<(u64, u128)> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let _ = file;
        Some((meta.dev(), u128::from(meta.ino())))
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::Foundation::HANDLE;
        use windows::Win32::Storage::FileSystem::{FILE_ID_INFO, FileIdInfo, GetFileInformationByHandleEx};
        let _ = meta;
        let mut info = FILE_ID_INFO::default();
        let size = u32::try_from(std::mem::size_of::<FILE_ID_INFO>()).ok()?;
        // SAFETY: the file handle and the writable information of the size given live through the
        // call.
        unsafe { GetFileInformationByHandleEx(HANDLE(file.as_raw_handle()), FileIdInfo, (&raw mut info).cast(), size) }
            .ok()?;
        Some((info.VolumeSerialNumber, u128::from_le_bytes(info.FileId.Identifier)))
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (file, meta);
        None
    }
}

fn open_selection(path: &std::path::Path) -> Option<(PendingFile, SelectedFile)> {
    let (file, meta) = open_picked(path)?;
    let identity = file_identity(&file, &meta);
    let name = path.file_name()?.to_string_lossy().into_owned();
    let modified = meta.modified().ok()?;
    let source = DiskFile::from_open(file, modified);
    let display = PendingFile {
        path: request_id(),
        source: Some(path.to_string_lossy().into_owned()),
        name: name.clone(),
        size: meta.len(),
        image: mime_guess::from_path(path)
            .first()
            .is_some_and(|m| m.type_() == "image"),
        modified: modified
            .duration_since(std::time::UNIX_EPOCH)
            .ok()
            .map(|d| d.as_millis() as u64),
    };
    Some((
        display,
        SelectedFile {
            source,
            name,
            size: meta.len(),
            modified: Some(modified),
            path: Some(path.to_path_buf()),
            identity,
            _slot: None,
        },
    ))
}

/// Leave room for sockets and other app files even with attachments in several drafts.
static PICKED_SLOTS: std::sync::LazyLock<Arc<tokio::sync::Semaphore>> =
    std::sync::LazyLock::new(|| Arc::new(tokio::sync::Semaphore::new(64)));

fn approve_paths(
    slots: &Arc<tokio::sync::Semaphore>,
    paths: &[std::path::PathBuf],
) -> (PickedFiles, Vec<SelectedFile>) {
    let mut picked = PickedFiles::default();
    let mut opened = Vec::new();
    for path in paths {
        let permit = (opened.len() < ATTACHMENTS_PER_MESSAGE)
            .then(|| slots.clone().try_acquire_owned().ok())
            .flatten();
        let Some(permit) = permit else {
            picked.limited = true;
            break;
        };
        match open_selection(path) {
            Some((display, mut file)) => {
                file._slot = Some(Arc::new(permit));
                picked.files.push(display);
                opened.push(file);
            }
            None => picked.unopened.push(
                path.file_name()
                    .unwrap_or(path.as_os_str())
                    .to_string_lossy()
                    .into_owned(),
            ),
        }
    }
    (picked, opened)
}

fn approve_files(app: &AppHandle, paths: &[std::path::PathBuf], generation: u64) -> PickedFiles {
    let (picked, opened) = approve_paths(&PICKED_SLOTS, paths);
    let state = app.state::<AppState>();
    let Ok(mut selections) = state.selected_files.lock() else {
        return PickedFiles::default();
    };
    if !state.session.is_current(generation) {
        return PickedFiles::default();
    }
    selections.extend(
        picked
            .files
            .iter()
            .zip(opened)
            .map(|(display, file)| (display.path.clone(), file)),
    );
    picked
}

/// Allows the files dropped into the main window.
pub fn allow_files(app: &AppHandle, paths: &[std::path::PathBuf]) -> PickedFiles {
    approve_files(app, paths, app.state::<AppState>().session.current())
}

/// The largest file kept in memory by [`keep_file`].
const KEPT_FILE_LIMIT: usize = 200 * 1024 * 1024;

/// The most bytes all kept files take together.
const KEPT_TOTAL_LIMIT: usize = 512 * 1024 * 1024;

fn fits(total: usize, size: usize) -> bool {
    size <= KEPT_FILE_LIMIT && total.saturating_add(size) <= KEPT_TOTAL_LIMIT
}

/// A file pasted or dropped into the message field: its contents come in the request body, its
/// name (URI-encoded) in the `x-file-name` header. It is kept in memory, so that a pasted
/// screenshot leaves nothing on disk, and is sent like a picked file.
#[tauri::command]
pub async fn keep_file(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    request: tauri::ipc::Request<'_>,
) -> Result<Out<cmd::KeepFile>, String> {
    let tauri::ipc::InvokeBody::Raw(bytes) = request.body() else {
        return Err("no file contents".into());
    };
    let name = request
        .headers()
        .get("x-file-name")
        .and_then(|v| v.to_str().ok())
        .map(percent_decode)
        .unwrap_or_default();
    let name = name
        .rsplit(['/', '\\'])
        .next()
        .filter(|n| !n.trim().is_empty() && !n.chars().any(char::is_control))
        .unwrap_or("file");
    let path = request_id();
    let file = PendingFile {
        path: path.clone(),
        source: None,
        name: name.to_owned(),
        size: bytes.len() as u64,
        image: mime_guess::from_path(name)
            .first()
            .is_some_and(|m| m.type_() == "image"),
        modified: None,
    };
    {
        let mut picked = state.selected_files.lock().map_err(|e| e.to_string())?;
        let total = picked
            .values()
            .filter_map(|f| match &f.source {
                DiskFile::Memory(bytes) => Some(bytes.len()),
                DiskFile::Open { .. } => None,
            })
            .sum();
        if !fits(total, bytes.len()) {
            return Err(text(
                &app,
                "Файл слишком большой, чтобы вставить его: прикрепите его кнопкой «+»",
                "The file is too large to paste: attach it with \"+\"",
            )
            .into());
        }
        // The request owns its body: one copy, which the upload then shares.
        picked.insert(
            path,
            SelectedFile {
                source: DiskFile::Memory(bytes::Bytes::copy_from_slice(bytes)),
                name: file.name.clone(),
                size: file.size,
                modified: None,
                path: None,
                identity: None,
                _slot: None,
            },
        );
    }
    Ok(file)
}

/// Revokes a selection taken off the message or the emoji dialog.
#[tauri::command]
pub fn forget_file(state: tauri::State<'_, AppState>, args: Args<cmd::ForgetFile>) -> Out<cmd::ForgetFile> {
    forget_selections(&state, std::iter::once(&args.path));
}

pub(super) fn forget_selections<'a>(state: &AppState, ids: impl IntoIterator<Item = &'a String>) {
    if let Ok(mut picked) = state.selected_files.lock() {
        for id in ids {
            picked.remove(id);
        }
    }
}

/// The upload progress of a sending, as [`mostik_ipc::UploadProgress`].
pub const UPLOAD_EVENT: &str = "mostik://upload";

/// How often the progress of an upload goes to the UI at most.
const PROGRESS_EVERY: std::time::Duration = std::time::Duration::from_millis(150);

/// How long an upload may go without sending a byte before it counts as failed: a hung connection
/// would otherwise wait for the whole transfer time.
const UPLOAD_STALL: std::time::Duration = std::time::Duration::from_secs(60);

/// How long the answer to an upload may take once the whole file has been handed over: the last
/// megabytes may still be in the connection's buffers on a slow line.
const UPLOAD_ANSWER: std::time::Duration = std::time::Duration::from_secs(180);

/// The uploads of the sendings going on, by the UI's id of the sending and the file's path, for
/// [`cancel_upload`].
#[derive(Default)]
pub(super) struct Uploads {
    requests: std::collections::HashMap<String, futures_util::future::AbortHandle>,
    running: std::collections::HashMap<(String, String), futures_util::future::AbortHandle>,
    /// Files cancelled before their upload began.
    cancelled: std::collections::BTreeSet<(String, String)>,
    /// What of a failed sending has gone already, by its id: a retry sends only the rest.
    sent: std::collections::HashMap<String, SentParts>,
}

/// The parts of a sending that have gone: how many parts of its text (alone or the first as the
/// caption of the gallery) and its files. The text's parts are kept as first cut: cut again, with
/// other names known by then, they could fall apart elsewhere and the count would not fit them.
#[derive(Clone, Debug, Default, PartialEq)]
struct SentParts {
    texts: usize,
    payloads: BTreeMap<Part, String>,
    paths: std::collections::BTreeSet<String>,
    parts: Option<Vec<String>>,
    /// How far the files going through Yandex Disk got, by path: a retry goes on from there
    /// instead of uploading gigabytes again (#65).
    disk: BTreeMap<String, DiskUpload>,
}

/// A timeout after a push may mean only the answer was lost. Telemost deduplicates by
/// PayloadId, so each part keeps its own id across attempts, even if a file is removed.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Part {
    Gallery,
    Text(usize),
    File(String),
}

fn payload_id(state: &AppState, upload: Option<&String>, part: Part) -> String {
    // The page knows these two as well: after a restart it looks for them in the history (#145).
    match (upload, &part) {
        (Some(upload), Part::Gallery) => return cmd::gallery_payload(upload),
        (Some(upload), Part::Text(i)) => {
            let id = upload.clone();
            return cmd::TextSend { id, part: 0 }.payload(*i);
        }
        _ => {}
    }
    let mut id = None;
    mark_sent(state, upload, |s| {
        id = Some(s.payloads.entry(part).or_insert_with(request_id).clone());
    });
    id.unwrap_or_else(request_id)
}

/// How far a file going through Yandex Disk got: the address it goes to, its place on the Disk
/// once it is there whole, its `file_id` once it is added to the chat. Each step is done once.
#[derive(Clone, Debug, Default, PartialEq)]
struct DiskUpload {
    /// The size the file had and when it was last changed (none for a pasted one, which never
    /// changes): a file changed since is uploaded anew.
    size: u64,
    stamp: Option<std::time::SystemTime>,
    url: Option<String>,
    /// When the Disk gave `url` or last took bytes there, and how many tries in a row on it moved
    /// no byte: an address quiet for long is asked first whether it still answers, and one that
    /// only fails is not used again (#70, #73).
    active: Option<std::time::Instant>,
    stalls: u32,
    location: Option<String>,
    file_id: Option<String>,
}

/// How long after the Disk last took bytes at an address a retry goes on there without asking
/// first: the Disk does not say when an address expires, and an expired one fails as if the Disk
/// were full or the network down, which a retry would wait out in vain (#70).
const DISK_URL_TTL: std::time::Duration = std::time::Duration::from_secs(30 * 60);

/// Tries in a row on one Disk address that move no byte before a new address is asked for.
const DISK_URL_STALLS: u32 = 2;

/// What a retry does with the Disk address of a try before.
#[derive(Debug, PartialEq)]
enum OldUrl<'a> {
    /// Goes on at it: the Disk took bytes there lately.
    GoOn(&'a str),
    /// Asks it once how much it has and goes on only if it answers: quiet for long, it may have
    /// expired, yet a new one would start a large file from zero (#73).
    Ask(&'a str),
    /// Asks the Disk for a new one: there is none, or the tries on it moved nothing.
    New,
}

impl DiskUpload {
    /// What to do with the address of a try before.
    fn old_url(&self, now: std::time::Instant) -> OldUrl<'_> {
        match self.url.as_deref() {
            Some(_) if self.stalls >= DISK_URL_STALLS => OldUrl::New,
            Some(url) if self.active.is_some_and(|at| now.duration_since(at) < DISK_URL_TTL) => OldUrl::GoOn(url),
            Some(url) => OldUrl::Ask(url),
            None => OldUrl::New,
        }
    }

    /// A try on `url` broke off at `now`: one that moved bytes keeps the address active, one that
    /// moved none counts as a stall.
    fn broke_off(&mut self, moved: bool, now: std::time::Instant) {
        if moved {
            self.active = Some(now);
        }
        self.stalls = if moved { 0 } else { self.stalls + 1 };
    }
}

/// Whether bytes moved during one `disk_put`: its first report is where it began.
#[derive(Default)]
struct Moved(std::sync::Mutex<Option<(u64, u64)>>);

impl Moved {
    fn saw(&self, sent: u64) {
        if let Ok(mut m) = self.0.lock() {
            let (_, last) = m.get_or_insert((sent, sent));
            *last = (*last).max(sent);
        }
    }

    fn any(&self) -> bool {
        self.0.lock().is_ok_and(|m| m.is_some_and(|(first, last)| last > first))
    }
}

/// Records a part of sending `upload` that has gone.
fn mark_sent(state: &AppState, upload: Option<&String>, change: impl FnOnce(&mut SentParts)) {
    if let Some(upload) = upload
        && let Ok(mut uploads) = state.uploads.lock()
        && let Some(sent) = uploads.sent.get_mut(upload)
    {
        change(sent);
    }
}

/// Stops the upload of one file of a sending: the message goes without it. A file whose upload
/// has not begun yet is skipped when its turn comes.
#[tauri::command]
pub fn cancel_upload(state: tauri::State<'_, AppState>, args: Args<cmd::CancelUpload>) -> Out<cmd::CancelUpload> {
    if let Ok(mut uploads) = state.uploads.lock() {
        uploads.cancel(args);
    }
}

impl Uploads {
    fn start(
        &mut self,
        key: String,
        upload: Option<&String>,
        abort: futures_util::future::AbortHandle,
    ) -> Result<(), &'static str> {
        use std::collections::hash_map::Entry;
        let Entry::Vacant(request) = self.requests.entry(key) else {
            return Err(cmd::UPLOAD_BUSY);
        };
        request.insert(abort);
        if let Some(id) = upload {
            self.sent.entry(id.clone()).or_default();
        }
        Ok(())
    }

    fn reset(&mut self) {
        for abort in self.requests.values() {
            abort.abort();
        }
        *self = Self::default();
    }

    fn cancel(&mut self, UploadFileArgs { upload, path }: UploadFileArgs) {
        let Some(path) = path else {
            if let Some(abort) = self.requests.get(&upload) {
                abort.abort();
            }
            self.sent.remove(&upload);
            self.cancelled.retain(|(u, _)| u != &upload);
            return;
        };
        let key = (upload, path);
        match self.running.remove(&key) {
            Some(abort) => abort.abort(),
            None => {
                self.cancelled.insert(key);
            }
        }
    }
}

/// Uploads the files and sends them: images as one gallery with a caption, the rest one by one.
/// For non-images the caption goes as a separate text message before them. A caption longer than
/// [`wire::MESSAGE_LIMIT`] goes in parts, as a text does (see `send_message`): the first with the
/// gallery, the rest after it without a sound. With `upload` the UI gets the progress of each file
/// and may cancel a file; a cancelled file is left out, and with every file cancelled only the
/// caption goes, if there is one.
#[tauri::command]
pub async fn send_files(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    args: Args<cmd::SendFiles>,
) -> Result<Out<cmd::SendFiles>, String> {
    use futures_util::future::{AbortHandle, Abortable};
    let generation = state.session.current();
    if args.paths.len() > ATTACHMENTS_PER_MESSAGE {
        return Err(cmd::TOO_MANY_ATTACHMENTS.into());
    }
    let live = live(&state).await?;
    let key = args.upload.clone().unwrap_or_else(request_id);
    let (abort, registration) = AbortHandle::new_pair();
    {
        let mut uploads = state.uploads.lock().map_err(|e| e.to_string())?;
        if !state.session.is_current(generation) {
            return Err(cmd::UPLOAD_OFFLINE.to_owned());
        }
        uploads.start(key.clone(), args.upload.as_ref(), abort)?;
    }
    let result = Abortable::new(send_selected(app, &state, (generation, live), args), registration).await;
    if let Ok(mut uploads) = state.uploads.lock()
        && state.session.is_current(generation)
    {
        uploads.requests.remove(&key);
        uploads.running.retain(|(id, _), _| id != &key);
        uploads.cancelled.retain(|(id, _)| id != &key);
    }
    result.unwrap_or_else(|_| Err(cmd::UPLOAD_OFFLINE.to_owned()))
}

async fn send_selected(
    app: AppHandle,
    state: &AppState,
    (session, live): (u64, Arc<Live>),
    args: SendFilesArgs,
) -> Result<Out<cmd::SendFiles>, String> {
    let SendFilesArgs {
        chat_id: ChatId(chat_id),
        thread,
        paths,
        text,
        upload,
        options,
    } = args;
    if mostik_core::split::utf16_len(&text) > wire::TEXT_MAX {
        return Err(cmd::MESSAGE_TOO_LONG.to_owned());
    }
    let target = target_chat(&chat_id, thread)?;
    let gallery_id = payload_id(state, upload.as_ref(), Part::Gallery);
    // A retry of a sending that failed halfway sends only what has not gone.
    let done = upload
        .as_ref()
        .and_then(|u| state.uploads.lock().ok()?.sent.get(u).cloned())
        .unwrap_or_default();
    let to_send: Vec<&String> = paths.iter().filter(|p| !done.paths.contains(*p)).collect();
    let selections = to_send
        .iter()
        .map(|path| selection(state, path))
        .collect::<Result<Vec<_>, _>>()?;
    // Files are read and uploaded a few at a time. The gallery keeps their order.
    let uploads: Vec<_> = to_send
        .iter()
        .zip(selections)
        .map(|(path, selected)| {
            let file = Upload {
                web: live.web.clone_light(),
                target: target.clone(),
                gallery_id: gallery_id.clone(),
                file_payload: payload_id(state, upload.as_ref(), Part::File((*path).clone())),
                path: (*path).clone(),
                selected,
                disk: done.disk.get(*path).cloned().unwrap_or_default(),
                disk_step: disk_progress(&app, upload.as_ref(), path),
            };
            upload_tracked(app.clone(), upload.clone(), file)
        })
        .collect();
    // Every upload goes on to its end even when another one fails: what got through is not
    // uploaded again by a retry, and a large file on its way to Yandex Disk is not dropped (#65).
    let uploaded: Result<Vec<(usize, Uploaded)>, String> = {
        use futures_util::StreamExt;
        let mut all: Vec<(usize, Result<Uploaded, String>)> = futures_util::stream::iter(
            uploads
                .into_iter()
                .enumerate()
                .map(|(i, job)| async move { (i, job.await) }),
        )
        .buffer_unordered(UPLOAD_CONCURRENCY)
        .collect()
        .await;
        all.sort_by_key(|(i, _)| *i);
        all.into_iter().map(|(i, u)| u.map(|u| (i, u))).collect()
    };
    let mut uploaded = uploaded?;
    uploaded.sort_by_key(|(i, _)| *i);
    let (mut images, mut image_paths, mut files) = (Vec::new(), Vec::new(), Vec::new());
    for (i, u) in uploaded {
        match u {
            Uploaded::Image(item) => {
                images.push(item);
                image_paths.push(to_send[i].clone());
            }
            Uploaded::File(payload, info, hint) => files.push((to_send[i].clone(), payload, info, hint)),
            Uploaded::Cancelled => {}
        }
    }
    let mut queue = Vec::new();
    let parts = match done.parts {
        Some(parts) => parts,
        None => super::messages::split_text(&live, text.trim()),
    };
    mark_sent(state, upload.as_ref(), |s| {
        s.parts.get_or_insert_with(|| parts.clone());
    });
    // The next part of the text to go: an earlier try may have sent some.
    let mut next = done.texts;
    // Only the first message of the sending goes as the user chose (see `sending_options`).
    let mut first = !options.follows && done.texts == 0 && done.paths.is_empty();
    let mut how = || {
        let how = sending_options(options, first);
        first = false;
        how
    };
    // The gallery, with the first part as its caption, goes before the rest of the text; files
    // go after it. Images still to send mean the gallery has not gone.
    if !images.is_empty() {
        let caption = if next == 0 {
            parts.first().map_or("", String::as_str)
        } else {
            ""
        };
        let (notify, important) = how();
        let msg = wire::with_options(wire::gallery(&target, &gallery_id, images, caption), notify, important);
        next = next.max(usize::from(!parts.is_empty()));
        queue.push(Queued {
            msg,
            caption,
            texts: next,
            paths: image_paths,
        });
    }
    for (i, part) in parts.iter().enumerate().skip(next) {
        let (notify, important) = how();
        let payload = payload_id(state, upload.as_ref(), Part::Text(i));
        let msg = wire::with_options(wire::plain_text(&target, &payload, part), notify, important);
        queue.push(Queued {
            msg,
            caption: part,
            texts: i + 1,
            paths: vec![],
        });
    }
    for (path, payload, info, hint) in files {
        // A video goes with its size and length, as the web client sends one: the other clients show
        // it with a player in a frame of its own proportions.
        let msg = wire::file_message(&target, &payload, info, hint);
        let (notify, important) = how();
        queue.push(Queued {
            msg: wire::with_options(msg, notify, important),
            caption: "",
            texts: parts.len(),
            paths: vec![path],
        });
    }
    // Over the connection there is by then: the one the uploads began over may have closed meanwhile.
    let (begun, chat) = (&live, &chat_id);
    let sent = send_parts(
        state,
        upload.as_ref(),
        &parts,
        done.texts,
        queue,
        |msg, caption| async move {
            let live = live_again(state, session, begun).await?;
            send_plain(&live, chat, thread, msg, caption).await
        },
    )
    .await?;
    if sent.unsent.is_none()
        && let Some(upload) = &upload
        && let Ok(mut uploads) = state.uploads.lock()
    {
        uploads.sent.remove(upload);
    }
    let finished = if sent.unsent.is_some() {
        &sent.sent_paths
    } else {
        &paths
    };
    forget_selections(state, finished);
    note_files(state, &live, &sent.messages);
    Ok(sent)
}

/// One push and the text count and paths to acknowledge only after it succeeds.
struct Queued<'a> {
    msg: Value,
    caption: &'a str,
    texts: usize,
    paths: Vec<String>,
}

async fn send_parts<'a, F: Future<Output = Result<Message, String>>>(
    state: &AppState,
    upload: Option<&String>,
    parts: &[String],
    mut acknowledged: usize,
    queue: Vec<Queued<'a>>,
    mut push: impl FnMut(Value, &'a str) -> F,
) -> Result<mostik_ipc::SentFiles, String> {
    let mut sent = mostik_ipc::SentFiles::default();
    for Queued {
        msg,
        caption,
        texts,
        paths,
    } in queue
    {
        match push(msg, caption).await {
            Ok(message) => sent.messages.push(message),
            Err(why) if sent.messages.is_empty() => return Err(why),
            Err(why) => {
                sent.unsent = Some(mostik_ipc::Unsent {
                    text: parts[acknowledged..].join("\n"),
                    why,
                });
                break;
            }
        }
        acknowledged = texts;
        mark_sent(state, upload, |s| {
            s.texts = texts;
            s.paths.extend(paths.iter().cloned());
        });
        sent.sent_paths.extend(paths);
    }
    Ok(sent)
}

/// How many files are uploaded at the same time.
const UPLOAD_CONCURRENCY: usize = 3;

/// An uploaded file: a gallery item for an image, or a payload ID and `FileInfo` for any other file,
/// with the `PreviewHint` of a video.
enum Uploaded {
    Image(Value),
    File(String, Value, Option<Value>),
    /// The user cancelled it: it is left out.
    Cancelled,
}

/// One file to upload into chat `target`; an image goes into the gallery `gallery_id`. A file
/// going through Yandex Disk goes on from `disk`, where a try before got to, and tells
/// `disk_step` each step it makes.
struct Upload {
    web: WebClient,
    target: String,
    gallery_id: String,
    file_payload: String,
    path: String,
    selected: SelectedFile,
    disk: DiskUpload,
    disk_step: Arc<dyn Fn(DiskUpload) + Send + Sync>,
}

/// Records how far the file at `path` of sending `upload` got on its way through Yandex Disk,
/// for a retry of the sending (see [`DiskUpload`]).
fn disk_progress(app: &AppHandle, upload: Option<&String>, path: &str) -> Arc<dyn Fn(DiskUpload) + Send + Sync> {
    let (app, upload, path) = (app.clone(), upload.cloned(), path.to_owned());
    Arc::new(move |disk| {
        mark_sent(&app.state::<AppState>(), upload.as_ref(), |s| {
            s.disk.insert(path.clone(), disk);
        });
    })
}

/// How far an upload has got and when it last moved, for the stall check.
struct Progress {
    sent: u64,
    total: u64,
    moved: std::time::Instant,
    reported: Option<std::time::Instant>,
}

/// [`upload_one`] of a sending the UI follows (`upload`): the progress goes out as
/// [`UPLOAD_EVENT`], [`cancel_upload`] stops the file, and a minute without a byte sent fails it.
async fn upload_tracked(app: AppHandle, upload: Option<String>, file: Upload) -> Result<Uploaded, String> {
    use futures_util::future::{AbortHandle, Abortable};

    let key = upload.map(|u| (u, file.path.clone()));
    let state = app.state::<AppState>();
    let (abort, registration) = AbortHandle::new_pair();
    if let Some(key) = &key
        && let Ok(mut uploads) = state.uploads.lock()
    {
        if !uploads.sent.contains_key(&key.0) || uploads.cancelled.remove(key) {
            return Ok(Uploaded::Cancelled);
        }
        uploads.running.insert(key.clone(), abort);
    }
    let progress = Arc::new(std::sync::Mutex::new(Progress {
        sent: 0,
        total: 0,
        moved: std::time::Instant::now(),
        reported: None,
    }));
    let report = {
        let (app, key, progress) = (app.clone(), key.clone(), progress.clone());
        move |sent: u64, total: u64| {
            let Ok(mut p) = progress.lock() else { return };
            // Every call is a sign of life: bytes have gone, or Yandex Disk said it is still
            // taking the file in.
            (p.sent, p.total, p.moved) = (sent, total, std::time::Instant::now());
            let due = sent >= total || p.reported.is_none_or(|t| t.elapsed() >= PROGRESS_EVERY);
            if let Some((upload, path)) = &key
                && due
            {
                p.reported = Some(std::time::Instant::now());
                let event = mostik_ipc::UploadProgress {
                    upload: upload.clone(),
                    path: path.clone(),
                    sent,
                    total,
                };
                let _ = app.emit(UPLOAD_EVENT, event);
            }
        }
    };
    let name = file.selected.name.clone();
    let job = Abortable::new(upload_one(file, Arc::new(report)), registration);
    // Once the whole file is handed over, the answer has a longer while to come.
    let stalled = async {
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
            let stuck = progress.lock().is_ok_and(|p| {
                let handed_over = p.total > 0 && p.sent >= p.total;
                p.moved.elapsed() >= if handed_over { UPLOAD_ANSWER } else { UPLOAD_STALL }
            });
            if stuck {
                break;
            }
        }
    };
    let result = tokio::select! {
        done = job => done.unwrap_or(Ok(Uploaded::Cancelled)),
        () = stalled => Err(format!("{name}: {}", cmd::UPLOAD_STALLED)),
    };
    if let Some(key) = &key
        && let Ok(mut uploads) = state.uploads.lock()
    {
        uploads.running.remove(key);
    }
    result
}

/// Reads a file without blocking the runtime (unless its contents are `kept` in memory) and
/// uploads it to the Messenger storage, or one over [`cmd::MAX_UPLOAD`] to Yandex Disk, telling
/// `progress` how many of how many bytes have gone.
async fn upload_one(file: Upload, progress: Arc<dyn Fn(u64, u64) + Send + Sync>) -> Result<Uploaded, String> {
    let is_video = mime_guess::from_path(&file.selected.name)
        .first_or_octet_stream()
        .type_()
        == "video";
    // The file's headers are read for the hint of a video alongside its upload, not before it:
    // the upload neither waits for them nor goes still meanwhile.
    let selected = file.selected.clone();
    let hint = async move {
        if is_video {
            mostik_yandex::media::preview_hint(hint_source(&selected), selected.size).await
        } else {
            None
        }
    };
    hinted(upload_file(file, progress), hint).await
}

/// What the headers of `selected` are read from for its hint: the file opened again by its path,
/// with a cursor of its own, so a read that hangs (a network drive) holds nothing the upload
/// reads with; and only while it is the file picked: the same file ([`file_identity`]), of its
/// size and time. None when that cannot be told. One pasted is read in memory.
async fn hint_source(selected: &SelectedFile) -> Option<DiskFile> {
    if let DiskFile::Memory(_) = selected.source {
        return Some(selected.source.clone());
    }
    let (path, identity) = (selected.path.clone()?, selected.identity?);
    let (size, modified) = (selected.size, selected.modified?);
    tokio::task::spawn_blocking(move || {
        let (file, meta) = open_picked(&path)?;
        let same = file_identity(&file, &meta) == Some(identity) && meta.len() == size;
        (same && meta.modified().ok()? == modified).then(|| DiskFile::from_open(file, modified))
    })
    .await
    .ok()
    .flatten()
}

/// The upload `upload` of a file, with the hint `hint` gives it (`None`: none) once both are done;
/// `hint` is held to its own time ([`mostik_yandex::media::HINT_TIME`]).
async fn hinted(
    upload: impl std::future::Future<Output = Result<Uploaded, String>>,
    hint: impl std::future::Future<Output = Option<Value>>,
) -> Result<Uploaded, String> {
    let (uploaded, hint) = tokio::join!(upload, hint);
    Ok(match uploaded? {
        Uploaded::File(payload, info, _) => Uploaded::File(payload, info, hint),
        other => other,
    })
}

async fn upload_file(file: Upload, progress: Arc<dyn Fn(u64, u64) + Send + Sync>) -> Result<Uploaded, String> {
    let Upload {
        mut web,
        target,
        gallery_id,
        file_payload,
        selected,
        disk,
        disk_step,
        ..
    } = file;
    let name = &selected.name;
    let mime = mime_guess::from_path(name).first_or_octet_stream();
    let on_disk = selected.size;
    if on_disk > cmd::MAX_UPLOAD {
        selected
            .source
            .check(on_disk)
            .await
            .map_err(|e| upload_start_error(name, e))?;
        let to = DiskTarget {
            chat: &target,
            name,
            video: mime.type_() == "video",
            payload: file_payload,
            size: on_disk,
            stamp: selected.modified,
        };
        return upload_to_disk(&mut web, to, &selected.source, disk, disk_step, progress).await;
    }
    let bytes = selected
        .read(cmd::MAX_UPLOAD)
        .await
        .map_err(|e| upload_start_error(name, e))?;
    let size = bytes.len();
    progress(0, size as u64);
    let dims = (mime.type_() == "image").then(|| shown_size(&bytes)).flatten();
    let payload = if dims.is_some() { gallery_id } else { file_payload };
    let total = size as u64;
    let id = web
        .upload_file_with_progress(
            &target,
            &payload,
            name,
            mime.essence_str(),
            bytes,
            Arc::new(move |sent| progress(sent, total)),
        )
        .await
        .map_err(|e| upload_error(name, e))?;
    let info = wire::file_info(&id, name, size);
    Ok(match dims {
        Some((width, height)) => Uploaded::Image(wire::gallery_image(width, height, info)),
        None => Uploaded::File(payload, info, None),
    })
}

/// Both upload routes report the same known errors. The transport details stay in the log.
fn upload_start_error(name: &str, error: WebError) -> String {
    if matches!(error, WebError::FileChanged) {
        return format!("{name}: {}", cmd::FILE_REATTACH);
    }
    upload_error(name, error)
}

fn upload_error(name: &str, error: WebError) -> String {
    let reason = match &error {
        WebError::DiskFull => cmd::DISK_FULL,
        WebError::BadDiskAddress => cmd::DISK_BAD_DESTINATION,
        WebError::FileChanged => cmd::FILE_CHANGED,
        WebError::DiskTooLarge => cmd::DISK_FILE_TOO_LARGE,
        WebError::Stalled => cmd::UPLOAD_STALLED,
        WebError::BadResponse(s) if s.starts_with("upload: HTTP ") && s.ends_with(" bad_file") => cmd::FILE_REFUSED,
        WebError::Http(_) | WebError::Net(_) | WebError::Unavailable { .. } => {
            eprintln!("upload failed: {error:?}");
            cmd::UPLOAD_OFFLINE
        }
        WebError::BadResponse(s) if s.starts_with("upload: HTTP ") => {
            eprintln!("upload failed: {error:?}");
            // The status has its words after it: "upload: HTTP 413 Payload Too Large".
            match s.split(' ').nth(2).unwrap_or_default() {
                "413" => cmd::FILE_TOO_LARGE,
                code => return format!("{name}: {}{code})", cmd::UPLOAD_REJECTED),
            }
        }
        _ => return format!("{name}: {error}"),
    };
    format!("{name}: {reason}")
}

/// What of the try before (`done`) holds for the file as it is now: all of it, or nothing for a
/// file changed since, even one of the same size.
fn carried(done: DiskUpload, size: u64, stamp: Option<std::time::SystemTime>) -> DiskUpload {
    if done.size == size && done.stamp == stamp {
        done
    } else {
        DiskUpload {
            size,
            stamp,
            ..DiskUpload::default()
        }
    }
}

/// Where a file through Yandex Disk goes: chat `chat`, under `name`; a `video` gets a preview.
/// `size` and `stamp` (when it was last changed) tell the file from one changed since a try before.
struct DiskTarget<'a> {
    chat: &'a str,
    name: &'a str,
    video: bool,
    payload: String,
    size: u64,
    stamp: Option<std::time::SystemTime>,
}

/// Uploads a file over [`cmd::MAX_UPLOAD`] through the user's Yandex Disk, as the web client
/// does: Telemost gives an address on the Disk, the file goes there as it is read, then it is
/// added to the chat. It is sent as a file, an image too. A retry of the sending goes on from
/// `done`, where the try before got to, and each step goes to `step` (#65): a file added to the
/// chat is not uploaded again, one on the Disk is only added, one on its way goes on at its
/// address from where the Disk got to, or anew if the address no longer takes it.
async fn upload_to_disk(
    web: &mut WebClient,
    to: DiskTarget<'_>,
    file: &DiskFile,
    done: DiskUpload,
    step: Arc<dyn Fn(DiskUpload) + Send + Sync>,
    progress: Arc<dyn Fn(u64, u64) + Send + Sync>,
) -> Result<Uploaded, String> {
    let DiskTarget {
        chat,
        name,
        video,
        payload,
        size,
        stamp,
    } = to;
    let failed = |e| upload_error(name, e);
    let mut disk = carried(done, size, stamp);
    if let Some(id) = &disk.file_id {
        progress(size, size);
        return Ok(Uploaded::File(payload, wire::disk_file_info(id, name, size), None));
    }
    let location = match disk.location.clone() {
        Some(location) => {
            progress(size, size);
            location
        }
        None => {
            progress(0, size);
            let moved = Arc::new(Moved::default());
            let sent = {
                let (progress, moved) = (progress.clone(), moved.clone());
                Arc::new(move |sent| {
                    moved.saw(sent);
                    progress(sent, size);
                }) as Arc<dyn Fn(u64) + Send + Sync>
            };
            let old = old_url_to_use(&disk, std::time::Instant::now(), async |url| web.disk_offset(url).await).await;
            let fresh = match old {
                Some(url) => match web.disk_put(&url, file, size, true, sent.clone()).await {
                    Ok(location) => Some(location),
                    // Broken off again: the next retry goes on at the same address, unless it
                    // moved nothing too many times.
                    Err(e) if transient(&e) => {
                        disk.broke_off(moved.any(), std::time::Instant::now());
                        step(disk.clone());
                        return Err(failed(e));
                    }
                    Err(
                        e @ (WebError::DiskTooLarge
                        | WebError::FileChanged
                        | WebError::Read(_)
                        | WebError::BadDiskAddress),
                    ) => {
                        return Err(failed(e));
                    }
                    // The address no longer takes the file (an expired one may answer as if the
                    // Disk were full): a new one, from the start; the Disk tells there if it is.
                    Err(e) => {
                        eprintln!("disk upload: the address of the try before is refused ({e}), a new one");
                        None
                    }
                },
                None => None,
            };
            match fresh {
                Some(location) => location,
                None => {
                    let url = web.disk_upload_url(chat, name, size, video).await.map_err(&failed)?;
                    disk.url = Some(url.clone());
                    disk.active = Some(std::time::Instant::now());
                    disk.stalls = 0;
                    step(disk.clone());
                    let moved = Arc::new(Moved::default());
                    let sent = {
                        let (progress, moved) = (progress.clone(), moved.clone());
                        Arc::new(move |sent| {
                            moved.saw(sent);
                            progress(sent, size);
                        }) as Arc<dyn Fn(u64) + Send + Sync>
                    };
                    match web.disk_put(&url, file, size, false, sent).await {
                        Ok(location) => location,
                        Err(e) => {
                            if transient(&e) {
                                disk.broke_off(moved.any(), std::time::Instant::now());
                                step(disk.clone());
                            }
                            return Err(failed(e));
                        }
                    }
                }
            }
        }
    };
    disk.location = Some(location.clone());
    step(disk.clone());
    let id = match web.add_disk_file(chat, &location).await {
        Ok(id) => id,
        Err(e) => {
            // Refused for good: the next retry uploads the file anew rather than ask again.
            if !transient(&e) {
                step(DiskUpload {
                    size,
                    stamp,
                    ..DiskUpload::default()
                });
            }
            return Err(failed(e));
        }
    };
    disk.file_id = Some(id.clone());
    step(disk);
    Ok(Uploaded::File(payload, wire::disk_file_info(&id, name, size), None))
}

/// The Disk address of a try before to go on at, if any (see [`OldUrl`]): one quiet for long only
/// if it answers when asked how much it has.
async fn old_url_to_use(
    disk: &DiskUpload,
    now: std::time::Instant,
    probe: impl AsyncFnOnce(&str) -> Result<u64, WebError>,
) -> Option<String> {
    match disk.old_url(now) {
        OldUrl::GoOn(url) => Some(url.to_owned()),
        OldUrl::Ask(url) => match probe(url).await {
            Ok(_) => Some(url.to_owned()),
            Err(e) => {
                eprintln!("disk upload: the address quiet for long does not answer ({e}), a new one");
                None
            }
        },
        OldUrl::New => None,
    }
}

/// Whether `e` may pass by itself: the connection broke or timed out, or the server answered 5xx.
fn transient(e: &WebError) -> bool {
    e.is_transient() || matches!(e, WebError::Http(_) | WebError::Net(_))
}

/// Sends a ready `ClientMessage` and returns the feed message (with its attachments).
async fn send_plain(
    live: &Live,
    chat_id: &str,
    thread: Option<Timestamp>,
    msg: Value,
    text: &str,
) -> Result<Message, String> {
    let sent = sent_from_reply(&push(live, msg.clone()).await?)?;
    let fake = json!({ "ClientMessage": msg, "ServerMessageInfo": {
        "Timestamp": sent.ts, "SeqNo": sent.seq_no, "From": { "Guid": live.me.0 } } });
    let mut m = match convert::from_push(&fake, Some(&live.me)) {
        Some(LiveEvent::Upsert { message, .. }) => *message,
        _ => return Err("could not parse the sent message".into()),
    };
    m.chat_id = ChatId(chat_id.to_owned());
    m.thread_parent = thread;
    if !text.is_empty() {
        m.text = text.to_owned();
    }
    Ok(m)
}

#[cfg(test)]
mod tests {
    use mostik_core::{Attachment, AttachmentKind, Forwarded, UserId};

    use super::*;

    #[test]
    fn file_routes_keep_remote_ids_out_of_local_previews() {
        let handle = "8d6ded1f-6ad3-4503-b9a2-e33bcca11957";
        let local = format!("/local/{handle}");
        let remote = format!("/remote/local%2F{handle}");
        assert_eq!(file_route(&local), Some(FileRoute::Local(handle)));
        assert_eq!(file_route(&remote), Some(FileRoute::Remote(&remote[8..])));
        assert_eq!(
            file_route("/remote/report..final.png"),
            Some(FileRoute::Remote("report..final.png"))
        );
        assert_eq!(file_route("/emoji/disk%2Fx.1"), Some(FileRoute::Emoji("disk%2Fx.1")));
        assert_eq!(file_route("/local/report..final.png"), None);
        assert_eq!(file_route("/local%2Freport..final.png"), None);
        assert_eq!(file_route("/remote/local/more"), None);
    }

    #[tokio::test]
    async fn picked_files_use_the_approved_handle_and_revoke_by_selection() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("report..final.png");
        std::fs::write(&path, b"original").unwrap();
        let (first, original) = open_selection(&path).unwrap();
        std::fs::rename(&path, dir.path().join("old.png")).unwrap();
        std::fs::write(&path, b"new file").unwrap();
        let (second, replacement) = open_selection(&path).unwrap();
        assert_eq!(first.name, "report..final.png");
        assert_ne!(first.path, second.path);
        let state = AppState::default();
        state
            .selected_files
            .lock()
            .unwrap()
            .extend([(first.path.clone(), original), (second.path.clone(), replacement)]);
        let approved = selection(&state, &first.path).unwrap();
        assert!(matches!(approved.read(7).await, Err(WebError::TooLarge(7))));
        assert_eq!(approved.read(8).await.unwrap(), &b"original"[..]);
        assert_eq!(approved.read(8).await.unwrap(), &b"original"[..]);
        forget_selections(&state, [&first.path]);
        assert!(selection(&state, &first.path).is_err());
        let approved = selection(&state, &second.path).unwrap();
        assert_eq!(approved.read(8).await.unwrap(), &b"new file"[..]);
        std::fs::write(&path, b"grown file").unwrap();
        assert!(matches!(approved.read(8).await, Err(WebError::FileChanged)));
    }

    #[test]
    fn picker_reports_failures_and_releases_slots_with_approvals() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing.txt");
        let file = dir.path().join("readable.txt");
        std::fs::write(&file, b"data").unwrap();
        let slots = Arc::new(tokio::sync::Semaphore::new(1));
        let paths = [missing, file.clone(), file];
        let (picked, approvals) = approve_paths(&slots, &paths);
        assert_eq!(picked.unopened, ["missing.txt"]);
        assert_eq!(picked.files.len(), 1);
        assert!(picked.limited);
        let held = approvals[0].clone();
        drop(approvals);
        assert_eq!(slots.available_permits(), 0);
        drop(held);
        assert_eq!(slots.available_permits(), 1);
    }

    #[test]
    fn changed_attachment_before_upload_asks_for_a_new_selection() {
        assert_eq!(
            upload_start_error("file.txt", WebError::FileChanged),
            format!("file.txt: {}", cmd::FILE_REATTACH)
        );
        assert_eq!(
            upload_error("file.txt", WebError::FileChanged),
            format!("file.txt: {}", cmd::FILE_CHANGED)
        );
    }

    #[tokio::test]
    async fn leaving_a_session_revokes_and_aborts_transfers() {
        use futures_util::future::{AbortHandle, Abortable};
        let state = AppState::default();
        let mut download = state.saves.lock().unwrap().start(1);
        state.saves.lock().unwrap().stop(2);
        state.selected_files.lock().unwrap().insert(
            "picked".into(),
            SelectedFile {
                source: DiskFile::Memory(bytes::Bytes::from_static(b"selected")),
                name: "test.txt".into(),
                size: 8,
                modified: None,
                path: None,
                identity: None,
                _slot: None,
            },
        );
        let (abort, registration) = AbortHandle::new_pair();
        let upload = "sending".to_owned();
        {
            let mut uploads = state.uploads.lock().unwrap();
            uploads.requests.insert(upload.clone(), abort);
            uploads.sent.entry(upload.clone()).or_default();
        }
        end_session(&state);
        assert!(selection(&state, "picked").is_err());
        assert_eq!(
            download.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Closed)
        );
        assert!(Abortable::new(std::future::ready(()), registration).await.is_err());
        mark_sent(&state, Some(&upload), |s| s.texts = 1);
        assert!(state.uploads.lock().unwrap().sent.is_empty());
        assert_eq!(
            state.saves.lock().unwrap().start(2).try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Empty)
        );
    }

    #[test]
    fn cached_previews_share_the_response_buffer() {
        let bytes = bytes::Bytes::from(vec![42; 4096]);
        let mut cache = FileCache::default();
        cache.put("x?middle".into(), bytes.clone(), "image/png".into());
        let (hit, _) = cache.get("x?middle").unwrap();
        assert_eq!(hit.as_ptr(), bytes.as_ptr());
    }

    #[tokio::test]
    async fn remote_previews_share_one_byte_budget() {
        let budget = tokio::sync::Semaphore::new(64);
        let full = preview_budget(&budget, SERVED_FILE_LIMIT, false).await.unwrap();
        let preview = preview_budget(&budget, PREVIEW_LIMIT, true).await.unwrap();
        assert!(preview_budget(&budget, PREVIEW_LIMIT, true).await.is_none());
        let next = preview_budget(&budget, PREVIEW_LIMIT, false);
        let mut next = std::pin::pin!(next);
        assert!(futures_util::poll!(&mut next).is_pending());
        drop(full);
        assert!(next.await.is_some());
        assert_eq!(remote_limit(Some("middle")), 12 * MIB);
        drop(preview);
    }

    #[test]
    fn both_storage_services_report_connection_errors_without_details() {
        let network = reqwest::Client::new().get("://").build().unwrap_err();
        for err in [
            WebError::from(network),
            WebError::Unavailable {
                method: "upload".into(),
                status: 503,
            },
        ] {
            assert_eq!(upload_error("a.txt", err), format!("a.txt: {}", cmd::UPLOAD_OFFLINE));
        }
        for (error, why) in [
            (
                WebError::BadResponse("upload: HTTP 400 bad_file".into()),
                cmd::FILE_REFUSED,
            ),
            (
                WebError::BadResponse("upload: HTTP 413 Payload Too Large".into()),
                cmd::FILE_TOO_LARGE,
            ),
            (WebError::FileChanged, cmd::FILE_CHANGED),
            (WebError::DiskFull, cmd::DISK_FULL),
            (WebError::BadDiskAddress, cmd::DISK_BAD_DESTINATION),
            (WebError::DiskTooLarge, cmd::DISK_FILE_TOO_LARGE),
            (WebError::Stalled, cmd::UPLOAD_STALLED),
        ] {
            assert_eq!(upload_error("a", error), format!("a: {why}"));
        }
        // Another refusal names its status alone, with a code of Telemost's after it or not.
        for answer in ["upload: HTTP 409 Conflict", "upload: HTTP 409 Conflict some_code"] {
            assert_eq!(
                upload_error("a", WebError::BadResponse(answer.into())),
                format!("a: {}409)", cmd::UPLOAD_REJECTED)
            );
        }
    }

    #[tokio::test]
    async fn composer_thumbnails_are_small_for_pasted_and_picked_pictures() {
        let mut png = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(640, 320)
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let data = png.into_inner();
        let path = std::env::temp_dir().join(format!("mostik-thumb-{}.png", std::process::id()));
        std::fs::write(&path, &data).unwrap();
        let (_, selected) = open_selection(&path).unwrap();
        let picked = serve_thumbnail(selected).await.unwrap();
        std::fs::remove_file(path).unwrap();
        assert_eq!(picked.1, "image/png");
        let thumb = image::load_from_memory(&picked.0).unwrap();
        assert_eq!((thumb.width(), thumb.height()), (64, 32));
        let pasted = SelectedFile {
            size: data.len() as u64,
            name: "pasted.png".into(),
            source: DiskFile::Memory(data.into()),
            modified: None,
            path: None,
            identity: None,
            _slot: None,
        };
        assert_eq!(serve_thumbnail(pasted).await.unwrap(), picked);
    }

    #[test]
    fn thumbnails_follow_camera_orientation_and_support_gif_and_bmp() {
        use image::{DynamicImage, ImageFormat};
        use std::io::Cursor;

        let picture = DynamicImage::new_rgb8(160, 80);
        for format in [ImageFormat::Jpeg, ImageFormat::Gif, ImageFormat::Bmp] {
            let mut encoded = Cursor::new(Vec::new());
            picture.write_to(&mut encoded, format).unwrap();
            let mut data = encoded.into_inner();
            let expected = if format == ImageFormat::Jpeg {
                // APP1 with a little-endian EXIF orientation tag (6 = 90 degrees clockwise).
                let exif = b"\xff\xe1\x00\x22Exif\0\0II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0\x06\0\0\0\0\0\0\0";
                data.splice(2..2, exif.iter().copied());
                (32, 64)
            } else {
                (64, 32)
            };
            let png = thumbnail(Cursor::new(&data), data.len() as u64, PREVIEW_SIDE).unwrap();
            let thumb = image::load_from_memory(&png).unwrap();
            assert_eq!((thumb.width(), thumb.height()), expected, "{format:?}");
        }
    }

    /// A photo turned by its EXIF orientation is sent with the size it is shown in (5-8 swap the
    /// sides), others with the size in the file.
    #[test]
    fn pictures_are_sent_with_the_size_they_are_shown_in() {
        use image::{DynamicImage, ImageFormat};
        let encoded = |format| {
            let mut out = std::io::Cursor::new(Vec::new());
            DynamicImage::new_rgb8(60, 40).write_to(&mut out, format).unwrap();
            out.into_inner()
        };
        let plain = encoded(ImageFormat::Jpeg);
        assert_eq!(shown_size(&plain), Some((60, 40)));
        for turn in 1..=8u8 {
            let mut exif = *b"\xff\xe1\x00\x22Exif\0\0II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0\x01\0\0\0\0\0\0\0";
            exif[28] = turn;
            let mut data = plain.clone();
            data.splice(2..2, exif);
            let expected = if turn >= 5 { (40, 60) } else { (60, 40) };
            assert_eq!(shown_size(&data), Some(expected), "orientation {turn}");
        }
        assert_eq!(shown_size(&encoded(ImageFormat::Png)), Some((60, 40)));
        assert_eq!(shown_size(b"not a picture"), None);
    }

    #[test]
    fn oversized_thumbnails_stop_before_reading_the_body() {
        let mut png = vec![0; 65536];
        png[..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
        png[12..16].copy_from_slice(b"IHDR");
        png[16..20].copy_from_slice(&10000u32.to_be_bytes());
        png[20..24].copy_from_slice(&10000u32.to_be_bytes());
        assert_eq!(imagesize::blob_size(&png).unwrap().width, 10000);
        let mut source = std::io::Cursor::new(png);
        assert!(thumbnail(&mut source, mostik_ipc::THUMB_MAX + 1, PREVIEW_SIDE).is_none());
        assert_eq!(source.position(), 0);
        assert!(thumbnail(&mut source, 65536, PREVIEW_SIDE).is_none());
        assert!(source.position() < 65536);
        assert!(thumbnail(std::io::Cursor::new(b"broken"), 6, PREVIEW_SIDE).is_none());
    }

    /// A file saved before a restart is found again while it is in its place, for its account
    /// only; saving it again keeps one entry, and the oldest go past the limit.
    #[test]
    fn a_saved_file_is_found_after_a_restart() {
        let dir = std::env::temp_dir().join(format!("mostik-saved-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("Cargo.toml");
        std::fs::write(&path, "x").unwrap();
        let (me, other) = (UserId("u1".into()), UserId("u2".into()));
        let mut saved = SavedFiles::default();
        saved.add(&me, "file/1", "Cargo.toml", path.clone());
        let again: SavedFiles = serde_json::from_slice(&serde_json::to_vec(&saved).unwrap()).unwrap();
        assert_eq!(again.find(&me, "file/1", "Cargo.toml"), Some(path.clone()));
        assert_eq!(again.find(&me, "file/1", "other.toml"), None);
        assert_eq!(again.find(&other, "file/1", "Cargo.toml"), None);
        saved.add(&me, "file/1", "Cargo.toml", path.clone());
        assert_eq!(saved.files.len(), 1);
        for i in 0..SAVED_FILES_KEPT {
            saved.add(&me, &format!("file/x{i}"), "a", dir.join(format!("a{i}")));
        }
        assert_eq!(saved.files.len(), SAVED_FILES_KEPT);
        assert_eq!(saved.find(&me, "file/1", "Cargo.toml"), None);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(again.find(&me, "file/1", "Cargo.toml"), None);
        saved.add(&other, "file/2", "b", dir.join("b"));
        assert_eq!((saved.owner.as_str(), saved.files.len()), ("u2", 1));
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn file(id: &str, name: &str, size: u64) -> Attachment {
        Attachment {
            kind: AttachmentKind::File,
            file_id: id.into(),
            name: name.into(),
            size,
            width: 0,
            height: 0,
            video: None,
        }
    }

    fn message(attachments: Vec<Attachment>, forwarded: Vec<Attachment>) -> Message {
        Message {
            chat_id: ChatId("c1".into()),
            ts: 1,
            author: UserId("u1".into()),
            text: String::new(),
            thread_parent: None,
            edited: false,
            important: false,
            reactions: vec![],
            thread: None,
            seq_no: 1,
            attachments,
            forwarded: vec![Forwarded {
                author: UserId("u2".into()),
                author_name: "Ann".into(),
                ts: 0,
                chat_id: None,
                text: String::new(),
                attachments: forwarded,
                quote: None,
                media: None,
                reply: false,
            }],
            call: None,
            system: None,
            media: None,
            personal_mention: false,
            reads: None,
        }
    }

    #[test]
    fn only_files_from_messages_are_saved_under_their_names() {
        let (me, other) = (Owner::new(&UserId("u1".into()), 1), Owner::new(&UserId("u2".into()), 2));
        let limit = |known: &KnownFiles, id: &str, name: &str| known.rule(&me, id, name).map(|r| r.limit);
        let mut known = KnownFiles::default();
        assert_eq!(limit(&known, "f1", "a.pdf"), None);
        // Before the connection of the account is made, nothing is noted for it.
        known.note(&me, [&message(vec![file("f0", "early.pdf", 1)], vec![])]);
        known.adopt(&me);
        assert_eq!(limit(&known, "f0", "early.pdf"), None);
        known.note(
            &me,
            [&message(
                vec![file("f1", "a.pdf", 8 * 1024 * 1024), file("f2", "b.bin", 0)],
                vec![file("f3", "c.txt", 10)],
            )],
        );
        // Somewhat over the size the message gives, and the general limit when it gives none.
        assert_eq!(limit(&known, "f1", "a.pdf"), Some(9 * 1024 * 1024 + 64 * 1024));
        assert_eq!(limit(&known, "f2", "b.bin"), Some(SAVED_FILE_LIMIT));
        assert_eq!(limit(&known, "f3", "c.txt"), Some(10 + 1 + 64 * 1024));
        // A known file under another name, and an unknown file.
        assert_eq!(limit(&known, "f1", "a.pdf.exe"), None);
        assert_eq!(limit(&known, "f4", "a.pdf"), None);
        // The same file forwarded under another name is saved under either.
        known.note(&me, [&message(vec![file("f1", "copy.pdf", 8 * 1024 * 1024)], vec![])]);
        assert!(limit(&known, "f1", "copy.pdf").is_some() && limit(&known, "f1", "a.pdf").is_some());
        // A size past the general limit is held to it.
        known.note(&me, [&message(vec![file("f5", "big.iso", u64::MAX)], vec![])]);
        assert_eq!(limit(&known, "f5", "big.iso"), Some(SAVED_FILE_LIMIT));
        // Another account's files are not this one's; a late answer of it changes nothing.
        assert_eq!(known.rule(&other, "f1", "a.pdf"), None);
        known.note(&other, [&message(vec![file("f6", "d.txt", 1)], vec![])]);
        assert!(limit(&known, "f1", "a.pdf").is_some());
        assert_eq!(known.rule(&other, "f6", "d.txt"), None);
        // Its connection made, the files of the one before go.
        known.adopt(&other);
        assert_eq!(limit(&known, "f1", "a.pdf"), None);
        known.note(&other, [&message(vec![file("f6", "d.txt", 1)], vec![])]);
        assert!(known.rule(&other, "f6", "d.txt").is_some());
        known.clear();
        assert_eq!(known.rule(&other, "f6", "d.txt"), None);
    }

    #[test]
    fn an_unnamed_account_owns_its_connection_alone() {
        let unknown = UserId(super::super::connection::UNKNOWN_ME.into());
        let named = UserId("00000000-0000-4000-8000-000000000001".into());
        // A named account is the same over its reconnections; an unnamed one is another each time.
        assert_eq!(Owner::new(&named, 1), Owner::new(&named, 2));
        assert_ne!(Owner::new(&unknown, 1), Owner::new(&unknown, 2));
        let mut known = KnownFiles::default();
        known.adopt(&Owner::new(&unknown, 1));
        known.note(
            &Owner::new(&unknown, 1),
            [&message(vec![file("f1", "a.pdf", 1)], vec![])],
        );
        assert!(known.rule(&Owner::new(&unknown, 1), "f1", "a.pdf").is_some());
        known.adopt(&Owner::new(&unknown, 2));
        assert_eq!(known.rule(&Owner::new(&unknown, 2), "f1", "a.pdf"), None);
        assert_eq!(known.rule(&Owner::new(&unknown, 1), "f1", "a.pdf"), None);
    }

    #[test]
    fn an_account_not_named_for_sure_owns_its_connection_alone() {
        // An empty or strange ID, as `whoami` may give, is no account's either.
        for id in [
            "",
            "me",
            "not-a-guid",
            "0123",
            "----------------",
            "0000000000000000",
            "00000000-0000-0000-0000-000000000000",
            "0123456789abcdef0123456789abcdef0123",
        ] {
            let id = UserId(id.into());
            assert_ne!(Owner::new(&id, 1), Owner::new(&id, 2), "{id:?}");
        }
        let guid = UserId("00000000-0000-4000-8000-000000000001".into());
        assert_eq!(Owner::new(&guid, 1), Owner::new(&guid, 2));
        // A push before the user is named is of the stand-in, over that connection.
        let unknown = UserId(super::super::connection::UNKNOWN_ME.into());
        assert_eq!(Owner::of_push(None, 3), Owner::new(&unknown, 3));
        assert_eq!(Owner::of_push(Some(&guid), 3), Owner::new(&guid, 9));
    }

    #[test]
    fn the_files_of_messages_pushed_while_connecting_are_taken_on() {
        let owner = Owner::new(&UserId("00000000-0000-4000-8000-000000000001".into()), 1);
        let pushed = message(vec![file("f9", "pushed.mp4", 10)], vec![file("f8", "fwd.pdf", 1)]);
        // Not installed yet: kept in the connection, not lost.
        let mut early = Some(Vec::new());
        assert!(keep_early(&mut early, &pushed));
        let mut known = KnownFiles::default();
        known.take_over(
            &owner,
            &[message(vec![file("f1", "a.pdf", 1)], vec![])],
            early.take().unwrap(),
        );
        for (id, name) in [("f1", "a.pdf"), ("f9", "pushed.mp4"), ("f8", "fwd.pdf")] {
            assert!(known.rule(&owner, id, name).is_some(), "{id}");
        }
        // Installed: a push goes to the files known straight away.
        assert!(!keep_early(&mut early, &pushed));
        // No more are kept than allowed, however many a message has.
        let one = file("f1", "a.pdf", 1);
        let mut early = Some(vec![one.clone(); EARLY_FILES - 1]);
        let many = message(vec![one; 10], vec![]);
        assert!(keep_early(&mut early, &many));
        assert_eq!(early.as_ref().map(Vec::len), Some(EARLY_FILES));
        assert!(keep_early(&mut early, &many));
        assert_eq!(early.map(|e| e.len()), Some(EARLY_FILES));
    }

    #[test]
    fn a_push_as_the_connection_is_installed_is_not_lost() {
        use std::sync::{Arc, Barrier, Mutex};
        let guid = UserId("00000000-0000-4000-8000-000000000001".into());
        let owner = Owner::new(&guid, 1);
        let connecting = || super::super::Shared {
            connection: 1,
            me: Some(guid.clone()),
            early_files: Some(Vec::new()),
            ..Default::default()
        };
        let known = Arc::new(Mutex::new(KnownFiles::default()));
        let shared = Arc::new(Mutex::new(connecting()));
        // The push comes just after the list is taken, while the files are not this connection's
        // yet: it waits for them.
        let (taken, pushed) = (
            Arc::new(Barrier::new(2)),
            message(vec![file("f9", "late.mp4", 1)], vec![]),
        );
        let install = {
            let (known, shared, taken, owner) = (known.clone(), shared.clone(), taken.clone(), owner.clone());
            std::thread::spawn(move || {
                install_files_then(&known, &shared, &owner, &[], || {
                    taken.wait();
                    std::thread::sleep(std::time::Duration::from_millis(50));
                });
            })
        };
        taken.wait();
        note_pushed_to(&known, &shared, || true, &pushed);
        install.join().unwrap();
        assert!(known.lock().unwrap().rule(&owner, "f9", "late.mp4").is_some());
        // What was pushed before the list is taken goes along with the snapshot.
        let known = Mutex::new(KnownFiles::default());
        let shared = Mutex::new(connecting());
        note_pushed_to(&known, &shared, || true, &pushed);
        install_files(
            &known,
            &shared,
            &owner,
            &[message(vec![file("f1", "a.pdf", 1)], vec![])],
        );
        let known = known.lock().unwrap();
        assert!(known.rule(&owner, "f9", "late.mp4").is_some() && known.rule(&owner, "f1", "a.pdf").is_some());
    }

    #[test]
    fn a_push_read_before_the_user_was_named_is_of_the_account_named_since() {
        // The handler of a push read no name yet; the connection named the user and was installed
        // meanwhile: the files are of the account, as the connection is now.
        let guid = UserId("00000000-0000-4000-8000-000000000001".into());
        let owner = Owner::new(&guid, 1);
        let known = std::sync::Mutex::new(KnownFiles::default());
        let shared = std::sync::Mutex::new(super::super::Shared {
            connection: 1,
            me: Some(guid.clone()),
            early_files: Some(Vec::new()),
            ..Default::default()
        });
        install_files(&known, &shared, &owner, &[]);
        note_pushed_to(
            &known,
            &shared,
            || true,
            &message(vec![file("f9", "late.mp4", 1)], vec![]),
        );
        assert!(known.lock().unwrap().rule(&owner, "f9", "late.mp4").is_some());
        // Not of a session that ended.
        note_pushed_to(
            &known,
            &shared,
            || false,
            &message(vec![file("f7", "old.mp4", 1)], vec![]),
        );
        assert!(known.lock().unwrap().rule(&owner, "f7", "old.mp4").is_none());
    }

    #[test]
    fn a_saved_file_is_remembered_under_its_name() {
        let me = Owner::new(&UserId("u1".into()), 1);
        let mut known = KnownFiles::default();
        known.adopt(&me);
        known.note(
            &me,
            [&message(vec![file("f1", "a.pdf", 10), file("f1", "b.pdf", 10)], vec![])],
        );
        known.saved("f1", "a.pdf", "/d/a.pdf".into());
        assert_eq!(
            known.rule(&me, "f1", "a.pdf").and_then(|r| r.saved),
            Some("/d/a.pdf".into())
        );
        assert_eq!(known.rule(&me, "f1", "b.pdf").and_then(|r| r.saved), None);
        // A message that comes again does not forget the saved file.
        known.note(&me, [&message(vec![file("f1", "a.pdf", 10)], vec![])]);
        assert_eq!(
            known.rule(&me, "f1", "a.pdf").and_then(|r| r.saved),
            Some("/d/a.pdf".into())
        );
    }

    /// A file saved where another one of the same name was before (deleted since) is not shown as that one,
    /// in this session or after a restart.
    #[test]
    fn a_file_saved_in_the_place_of_another_is_not_taken_for_it() {
        let me = Owner::new(&UserId("u1".into()), 1);
        let mut known = KnownFiles::default();
        known.adopt(&me);
        let two = message(vec![file("f1", "a.pdf", 10), file("f2", "a.pdf", 20)], vec![]);
        known.note(&me, [&two]);
        known.saved("f1", "a.pdf", "/d/a.pdf".into());
        known.saved("f2", "a.pdf", "/d/a.pdf".into());
        let saved = |id| known.rule(&me, id, "a.pdf").and_then(|r| r.saved);
        assert_eq!((saved("f1"), saved("f2")), (None, Some("/d/a.pdf".into())));

        let mut kept = SavedFiles::default();
        for id in ["f1", "f2"] {
            kept.add(&UserId("u1".into()), id, "a.pdf", "/d/a.pdf".into());
        }
        let ids: Vec<_> = kept.files.iter().map(|f| f.id.as_str()).collect();
        assert_eq!(ids, ["f2"]);
    }

    #[tokio::test]
    async fn a_late_failure_returns_only_acknowledged_messages_and_keeps_the_rest() {
        let state = AppState::default();
        let id = String::from("up1");
        let parts = ["caption".into(), "second".into(), "third".into()];
        let part = |texts, paths| Queued {
            msg: Value::Null,
            caption: "",
            texts,
            paths,
        };
        for (fail_at, rest, paths) in [
            (0, "", vec![]),
            (1, "second\nthird", vec!["a", "b"]),
            (2, "third", vec!["a", "b"]),
            (4, "", vec!["a", "b", "c"]),
            (5, "", vec!["a", "b", "c", "d"]),
        ] {
            let queue = vec![
                part(1, vec!["a".into(), "b".into()]),
                part(2, vec![]),
                part(3, vec![]),
                part(3, vec!["c".into()]),
                part(3, vec!["d".into()]),
            ];
            let mut calls = 0;
            state.uploads.lock().unwrap().sent.entry(id.clone()).or_default();
            let sent = send_parts(&state, Some(&id), &parts, 0, queue, |_, _| {
                let failed = calls == fail_at;
                calls += 1;
                std::future::ready(if failed {
                    Err("offline".into())
                } else {
                    Ok(message(vec![], vec![]))
                })
            })
            .await;
            if fail_at == 0 {
                assert_eq!(sent.unwrap_err(), "offline");
                continue;
            }
            let sent = sent.unwrap();
            assert_eq!(sent.messages.len(), fail_at);
            assert_eq!(sent.sent_paths, paths);
            assert_eq!(
                sent.unsent,
                (fail_at < 5).then(|| mostik_ipc::Unsent {
                    text: rest.into(),
                    why: "offline".into()
                })
            );
            let done = state.uploads.lock().unwrap().sent.remove(&id).unwrap();
            assert_eq!(done.texts, fail_at.min(3));
            assert_eq!(done.paths.into_iter().collect::<Vec<_>>(), paths);
        }
    }

    #[test]
    fn a_duplicate_upload_reports_busy_and_keeps_the_first_request() {
        use futures_util::future::AbortHandle;
        let mut uploads = Uploads::default();
        let id = String::from("sending");
        let (first, registration) = AbortHandle::new_pair();
        let (second, _) = AbortHandle::new_pair();
        assert_eq!(uploads.start(id.clone(), Some(&id), first), Ok(()));
        assert_eq!(uploads.start(id.clone(), Some(&id), second), Err(cmd::UPLOAD_BUSY));
        assert!(!registration.handle().is_aborted());
        uploads.cancel(UploadFileArgs { upload: id, path: None });
        assert!(registration.handle().is_aborted());
    }

    #[test]
    fn removing_a_failed_send_releases_only_its_retry_state() {
        let mut uploads = Uploads::default();
        for id in ["one", "two"] {
            uploads.sent.insert(id.into(), SentParts::default());
            uploads.cancel(UploadFileArgs {
                upload: id.into(),
                path: Some("file".into()),
            });
        }
        uploads.cancel(UploadFileArgs {
            upload: "one".into(),
            path: None,
        });
        assert!(!uploads.sent.contains_key("one"));
        assert!(uploads.sent.contains_key("two"));
        assert_eq!(
            uploads.cancelled.into_iter().collect::<Vec<_>>(),
            [("two".into(), "file".into())]
        );
    }

    #[test]
    fn ambiguous_push_retries_reuse_only_the_same_parts_payload() {
        let state = AppState::default();
        let id = "up1".to_owned();
        let other = "up2".to_owned();
        {
            let mut uploads = state.uploads.lock().unwrap();
            uploads.sent.entry(id.clone()).or_default();
            uploads.sent.entry(other.clone()).or_default();
        }
        let mut ids = std::collections::BTreeSet::new();
        for part in [
            Part::Gallery,
            Part::Text(0),
            Part::Text(1),
            Part::File("x".into()),
            Part::File("y".into()),
        ] {
            let first = payload_id(&state, Some(&id), part.clone());
            assert!(ids.insert(first.clone()));
            assert_eq!(first, payload_id(&state, Some(&id), part.clone()));
            assert_ne!(first, payload_id(&state, Some(&other), part));
        }
    }

    /// A retry of a sending that failed halfway knows what has gone; one without an id records nothing.
    #[test]
    fn sent_parts_are_kept_by_sending() {
        let state = AppState::default();
        let id = "up1".to_owned();
        mark_sent(&state, None, |s| s.texts = 1);
        assert!(state.uploads.lock().unwrap().sent.is_empty());
        state.uploads.lock().unwrap().sent.entry(id.clone()).or_default();
        mark_sent(&state, Some(&id), |s| s.texts = 1);
        mark_sent(&state, Some(&id), |s| {
            s.paths.insert("/tmp/a.pdf".into());
        });
        // The text keeps the parts it was first cut into.
        for cut in [["first", "cut"], ["other", "cut"]] {
            mark_sent(&state, Some(&id), |s| {
                s.parts.get_or_insert_with(|| cut.map(String::from).to_vec());
            });
        }
        let sent = state.uploads.lock().unwrap().sent.get(&id).cloned().unwrap();
        assert_eq!(sent.parts.as_deref(), Some(&["first".to_owned(), "cut".to_owned()][..]));
        assert_eq!(sent.texts, 1);
        assert_eq!(sent.paths.into_iter().collect::<Vec<_>>(), ["/tmp/a.pdf"]);
    }

    /// The hint of a video goes with its upload, whichever ends first; an image or an upload that
    /// failed has none to take.
    #[tokio::test]
    async fn a_video_takes_its_hint_along_with_its_upload() {
        let hint = || Some(json!({"VideoPreview": {"Width": 4, "Height": 3}}));
        let file = || Uploaded::File("p".into(), wire::file_info("f", "v.mp4", 1), None);
        // The two go at once: each waits here for the other to have begun.
        let met = tokio::sync::Barrier::new(2);
        let upload = async {
            met.wait().await;
            Ok(file())
        };
        let reading = async {
            met.wait().await;
            hint()
        };
        let both = tokio::time::timeout(std::time::Duration::from_secs(5), hinted(upload, reading));
        assert!(matches!(both.await, Ok(Ok(Uploaded::File(_, _, Some(_))))));
        // The headers read slower than the upload, or faster.
        let slow_hint = async {
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
            hint()
        };
        match hinted(async { Ok(file()) }, slow_hint).await.unwrap() {
            Uploaded::File(_, _, got) => assert_eq!(got, hint()),
            _ => panic!("not a file"),
        }
        let slow_upload = async {
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
            Ok(file())
        };
        assert!(matches!(
            hinted(slow_upload, async { hint() }).await,
            Ok(Uploaded::File(_, _, Some(_)))
        ));
        // No hint: the file as any other.
        assert!(matches!(
            hinted(async { Ok(file()) }, async { None }).await,
            Ok(Uploaded::File(_, _, None))
        ));
        assert!(matches!(
            hinted(async { Ok(Uploaded::Image(json!({}))) }, async { hint() }).await,
            Ok(Uploaded::Image(_))
        ));
        assert!(hinted(async { Err("failed".into()) }, async { hint() }).await.is_err());
    }

    /// An MP4 file: a video `width` by `height` of `duration` seconds, its media `media` bytes.
    fn mp4(width: u32, height: u32, duration: u32, media: u64) -> Vec<u8> {
        let boxed = |kind: &[u8; 4], body: &[u8]| [&((body.len() + 8) as u32).to_be_bytes()[..], kind, body].concat();
        let mut mvhd = vec![0u8; 100];
        mvhd[12..16].copy_from_slice(&1u32.to_be_bytes());
        mvhd[16..20].copy_from_slice(&duration.to_be_bytes());
        let mut tkhd = vec![0u8; 84];
        tkhd[40..44].copy_from_slice(&0x0001_0000u32.to_be_bytes());
        tkhd[56..60].copy_from_slice(&0x0001_0000u32.to_be_bytes());
        tkhd[76..80].copy_from_slice(&(width << 16).to_be_bytes());
        tkhd[80..84].copy_from_slice(&(height << 16).to_be_bytes());
        let mut hdlr = vec![0u8; 24];
        hdlr[8..12].copy_from_slice(b"vide");
        let trak = boxed(
            b"trak",
            &[boxed(b"tkhd", &tkhd), boxed(b"mdia", &boxed(b"hdlr", &hdlr))].concat(),
        );
        let moov = boxed(b"moov", &[boxed(b"mvhd", &mvhd), trak].concat());
        // The media to the end of the file, its size not said.
        let mdat = [&0u32.to_be_bytes()[..], b"mdat"].concat();
        let mut file = [boxed(b"ftyp", b"isom\0\0\x02\0"), moov, mdat].concat();
        file.resize(file.len() + media as usize, 0);
        file
    }

    /// A retry of a sending does not upload again a large file a try before has already put on
    /// Yandex Disk and added to the chat: it goes as it is, with no request (#65). A video takes
    /// its hint all the same, from its headers.
    #[tokio::test]
    async fn a_file_added_by_a_try_before_is_not_uploaded_again() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clip.mp4");
        // Past the upload to the Messenger: the media is a hole in the file, taking no room.
        std::fs::write(&path, mp4(540, 960, 30, 0)).unwrap();
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(cmd::MAX_UPLOAD + 1)
            .unwrap();
        let (_, selected) = open_selection(&path).unwrap();
        let size = selected.size;
        let done = DiskUpload {
            size,
            stamp: selected.modified,
            url: Some("https://uploader.invalid/x".into()),
            location: Some("disk:/clip.mp4".into()),
            file_id: Some("disk/f1".into()),
            ..DiskUpload::default()
        };
        let steps = Arc::new(std::sync::Mutex::new(0));
        let counted = steps.clone();
        let upload = Upload {
            web: WebClient::new(Default::default(), "Mostik/test".into()).unwrap(),
            target: "0/0/c".into(),
            gallery_id: "gallery".into(),
            file_payload: "payload".into(),
            path: "picked".into(),
            selected,
            disk: done,
            disk_step: Arc::new(move |_| *counted.lock().unwrap() += 1),
        };
        let got = upload_one(upload, Arc::new(|_, _| {})).await.unwrap();
        let hint = json!({"VideoPreview": {"Width": 540, "Height": 960, "DurationMs": 30_000}});
        let Uploaded::File(payload, info, got_hint) = got else {
            panic!("not a file")
        };
        assert_eq!(info, wire::disk_file_info("disk/f1", "clip.mp4", size));
        assert_eq!(got_hint.as_ref(), Some(&hint));
        let msg = wire::file_message("0/0/c", &payload, info, got_hint);
        assert_eq!(msg["Plain"]["MiscFile"]["FileInfo"]["Source"], 1);
        assert_eq!(msg["Plain"]["MiscFile"]["FileInfo"]["Id2"], "disk/f1");
        assert_eq!(msg["Plain"]["MiscFile"]["PreviewHint"], hint);
        assert_eq!(*steps.lock().unwrap(), 0);
    }

    /// The hint is read from the file picked alone: one that has changed since goes without.
    #[tokio::test]
    async fn the_hint_is_of_the_file_picked() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clip.mp4");
        std::fs::write(&path, mp4(640, 480, 2, 100)).unwrap();
        let (_, selected) = open_selection(&path).unwrap();
        let read = |selected: SelectedFile| async move {
            let size = selected.size;
            mostik_yandex::media::preview_hint(hint_source(&selected), size).await
        };
        assert_eq!(
            read(selected.clone()).await,
            Some(json!({"VideoPreview": {"Width": 640, "Height": 480, "DurationMs": 2000}}))
        );
        // Another file put in its place, of the same size and time: its headers are not this
        // file's.
        let then = std::fs::metadata(&path).unwrap().modified().unwrap();
        std::fs::rename(&path, dir.path().join("moved.mp4")).unwrap();
        let other = mp4(320, 240, 2, 100);
        assert_eq!(other.len() as u64, selected.size);
        std::fs::write(&path, other).unwrap();
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(then)
            .unwrap();
        let meta = std::fs::metadata(&path).unwrap();
        assert_eq!((meta.len(), meta.modified().unwrap()), (selected.size, then));
        assert_eq!(read(selected.clone()).await, None);
        // Changed in place to another size; or gone.
        std::fs::rename(dir.path().join("moved.mp4"), &path).unwrap();
        assert!(read(selected.clone()).await.is_some());
        let mut grown = std::fs::OpenOptions::new().append(true).open(&path).unwrap();
        std::io::Write::write_all(&mut grown, b"more").unwrap();
        assert_eq!(read(selected.clone()).await, None);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(read(selected).await, None);
    }

    /// A file changed between the tries, even to the same size, keeps nothing of the try before:
    /// neither its address (the old start with the new end) nor its `file_id` (the old file).
    #[test]
    fn a_file_changed_since_the_try_before_starts_anew() {
        let then = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1000);
        let later = then + std::time::Duration::from_secs(1);
        let done = DiskUpload {
            size: 100,
            stamp: Some(then),
            url: Some("https://uploader.invalid/x".into()),
            location: None,
            file_id: Some("disk/f1".into()),
            ..DiskUpload::default()
        };
        assert_eq!(carried(done.clone(), 100, Some(then)), done);
        let anew = DiskUpload {
            size: 100,
            stamp: Some(later),
            ..DiskUpload::default()
        };
        assert_eq!(carried(done.clone(), 100, Some(later)), anew);
        assert_eq!(carried(done, 101, Some(then)).file_id, None);
    }

    /// The Disk address of a try before is gone on at while the Disk took bytes there lately, asked
    /// first once quiet for half an hour (#73), and left after two tries in a row that moved
    /// nothing (#70).
    #[test]
    fn an_old_disk_address_is_asked_and_a_stuck_one_is_left() {
        let issued = std::time::Instant::now();
        let url = "https://uploader.invalid/x";
        let mut disk = DiskUpload {
            url: Some(url.into()),
            active: Some(issued),
            ..DiskUpload::default()
        };
        assert_eq!(disk.old_url(issued), OldUrl::GoOn(url));
        assert_eq!(disk.old_url(issued + DISK_URL_TTL), OldUrl::Ask(url));
        // A 2 GB file at 5 Mbit/s breaks off at minute 35: half an hour counts from then.
        let broke = issued + std::time::Duration::from_secs(35 * 60);
        disk.broke_off(true, broke);
        assert_eq!(
            disk.old_url(broke + std::time::Duration::from_secs(60)),
            OldUrl::GoOn(url)
        );
        assert_eq!(disk.old_url(broke + DISK_URL_TTL), OldUrl::Ask(url));
        // A try that moved nothing keeps the time of the last bytes.
        disk.broke_off(false, broke + DISK_URL_TTL);
        assert_eq!(disk.old_url(broke + DISK_URL_TTL), OldUrl::Ask(url));
        disk.broke_off(true, broke);
        disk.broke_off(false, broke);
        assert_eq!(
            disk.old_url(broke),
            OldUrl::GoOn(url),
            "a try that moved bytes starts the count again"
        );
        disk.broke_off(false, broke);
        assert_eq!(disk.old_url(broke), OldUrl::New);
        // An address with no time known is asked first.
        (disk.active, disk.stalls) = (None, 0);
        assert_eq!(disk.old_url(broke), OldUrl::Ask(url));
        assert_eq!(DiskUpload::default().old_url(broke), OldUrl::New);
    }

    /// A fake Yandex Disk on a local port that answers each request with `answer`; the methods it
    /// got go to the returned list.
    async fn fake_disk(answer: &'static str) -> (String, Arc<std::sync::Mutex<Vec<String>>>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/upload-target/x", listener.local_addr().unwrap());
        let methods = Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = methods.clone();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = listener.accept().await {
                let mut head = Vec::new();
                let mut buf = [0; 4096];
                while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut buf).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => head.extend_from_slice(&buf[..n]),
                    }
                }
                let method = String::from_utf8_lossy(&head)
                    .split(' ')
                    .next()
                    .unwrap_or_default()
                    .to_owned();
                seen.lock().unwrap().push(method);
                let _ = s.write_all(answer.as_bytes()).await;
            }
        });
        (url, methods)
    }

    /// An address quiet for long is asked once with `HEAD` and gone on at if it answers (#73); one
    /// that refuses or does not answer gives way to a new one; a lately active one is not asked.
    #[tokio::test]
    async fn an_address_quiet_for_long_is_asked_first() {
        // The real Disk probe only accepts Yandex HTTPS URLs. Exercise the same HEAD on loopback.
        async fn probe(url: &str) -> Result<u64, WebError> {
            let http = reqwest::Client::builder().no_proxy().build()?;
            http.head(url).send().await?.error_for_status()?;
            Ok(0)
        }
        let now = std::time::Instant::now();
        let quiet = |url: &str| DiskUpload {
            url: Some(url.into()),
            active: Some(now),
            ..DiskUpload::default()
        };
        let later = now + DISK_URL_TTL;
        let ok = "HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\n";
        let (url, asked) = fake_disk(ok).await;
        assert_eq!(
            old_url_to_use(&quiet(&url), later, probe).await.as_deref(),
            Some(url.as_str())
        );
        assert_eq!(*asked.lock().unwrap(), ["HEAD"]);
        // Lately active: gone on at with no question.
        assert_eq!(
            old_url_to_use(&quiet(&url), now, probe).await.as_deref(),
            Some(url.as_str())
        );
        assert_eq!(asked.lock().unwrap().len(), 1);
        let gone = "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        let (url, asked) = fake_disk(gone).await;
        assert_eq!(old_url_to_use(&quiet(&url), later, probe).await, None);
        assert_eq!(*asked.lock().unwrap(), ["HEAD"]);
        // Nobody there.
        let closed = {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            format!("http://{}/upload-target/x", listener.local_addr().unwrap())
        };
        assert_eq!(old_url_to_use(&quiet(&closed), later, probe).await, None);
    }

    #[test]
    fn moved_bytes_are_counted_from_where_the_try_began() {
        let m = Moved::default();
        assert!(!m.any());
        m.saw(500);
        m.saw(500);
        assert!(!m.any());
        m.saw(501);
        assert!(m.any());
    }

    #[test]
    fn a_save_stops_by_its_number_even_before_it_begins() {
        let mut saves = Saves::default();
        // Stopped while it runs.
        let mut first = saves.start(1);
        assert!(first.try_recv().is_err());
        saves.stop(1);
        assert_eq!(first.try_recv(), Ok(()));
        // Stopped before it begins: it begins stopped.
        saves.stop(2);
        let mut second = saves.start(2);
        assert_eq!(second.try_recv(), Ok(()));
        // A stop of another number, or of one ended, leaves a save alone.
        let mut third = saves.start(3);
        saves.end(1);
        saves.stop(1);
        assert!(third.try_recv().is_err());
        // Stops of saves that never come are forgotten in time.
        for n in 100..100 + EARLY_STOPS_KEPT as u64 + 5 {
            saves.stop(n);
        }
        assert_eq!(saves.stopped_early.len(), EARLY_STOPS_KEPT);
    }

    #[test]
    fn saves_at_once_are_limited() {
        let count = std::sync::atomic::AtomicUsize::new(0);
        let saves: Vec<_> = (0..SAVES_AT_ONCE).map_while(|_| Saving::start(&count)).collect();
        assert_eq!(saves.len(), SAVES_AT_ONCE);
        assert!(Saving::start(&count).is_none());
        drop(saves);
        assert!(Saving::start(&count).is_some());
    }

    #[test]
    fn only_pictures_keep_their_type() {
        assert_eq!(served_type("image/png"), "image/png");
        assert_eq!(served_type("IMAGE/JPEG; q=1"), "IMAGE/JPEG; q=1");
        for other in [
            "text/html",
            "application/pdf",
            "image/",
            "imagé/x",
            "",
            "application/javascript",
            "image/svg+xml",
            "IMAGE/SVG+XML; charset=utf-8",
            "image/x-unknown",
        ] {
            assert_eq!(served_type(other), "application/octet-stream", "{other:?}");
        }
    }

    #[test]
    fn kept_files_stay_within_the_limits() {
        assert!(fits(0, KEPT_FILE_LIMIT));
        assert!(!fits(0, KEPT_FILE_LIMIT + 1));
        assert!(fits(KEPT_TOTAL_LIMIT - 10, 10));
        assert!(!fits(KEPT_TOTAL_LIMIT - 10, 11));
    }
}
