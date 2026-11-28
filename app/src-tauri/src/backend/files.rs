//! Files: attachments served to the UI from a memory cache and saved to "Downloads", links and
//! files opened outside the app, and the files the user picks, pastes and sends.

use std::collections::BTreeMap;
use std::sync::Arc;

use mostik_core::{ChatId, Message, Timestamp, UserId};
use mostik_ipc::cmd::{
    self, Args, DownloadArgs, FileArgs, Out, PathArgs, SaveArgs, SendFilesArgs, UploadFileArgs, UrlArgs,
};
use mostik_yandex::convert::{self, LiveEvent};
use mostik_yandex::diag::id_pattern;
use mostik_yandex::web::{DiskFile, WebClient, WebError, percent_decode};
use mostik_yandex::wire::{self, request_id};
use serde_json::{Value, json};
use tauri::{AppHandle, Emitter, Manager};

use super::messages::sent_from_reply;
use super::{AppState, Live, PendingFile, allow_files, live, push, sending_options, service, target_chat, text};
use crate::call;

/// In-memory attachment cache: showing an image again does not hit the network.
#[derive(Default)]
pub(super) struct FileCache {
    items: std::collections::HashMap<String, (Arc<Vec<u8>>, String)>,
    order: std::collections::VecDeque<String>,
    bytes: usize,
}

const FILE_CACHE_LIMIT: usize = 64 * 1024 * 1024;

/// The largest attachment served to the UI (an image, whole or a preview): it is held in memory.
const SERVED_FILE_LIMIT: u64 = 50 * 1024 * 1024;

/// The largest attachment saved to "Downloads".
const SAVED_FILE_LIMIT: u64 = 4 * 1024 * 1024 * 1024;

use mostik_ipc::SAVES_AT_ONCE;

/// The attachments of the messages the UI got, by file id: their names and sizes as the messages
/// give them. Only these are saved, under these names: a script in the window cannot have any
/// file saved under any name, and a download cannot run much past the size the message says.
/// They belong to one account: a late answer for an account signed out of does not mix in.
#[derive(Default)]
pub(super) struct KnownFiles {
    owner: Option<UserId>,
    files: std::collections::HashMap<String, KnownFile>,
}

#[derive(Default)]
struct KnownFile {
    /// The names the file has in messages, and where it was saved under each.
    names: BTreeMap<String, Option<std::path::PathBuf>>,
    size: u64,
}

/// What a save of a known file may do.
#[derive(Debug, PartialEq)]
struct SaveRule {
    /// How many bytes the download may take.
    limit: u64,
    /// Where it was saved already under that name.
    saved: Option<std::path::PathBuf>,
}

impl KnownFiles {
    /// Records the attachments of `messages` of account `me`, forwarded ones too.
    pub(super) fn note<'a>(&mut self, me: &UserId, messages: impl IntoIterator<Item = &'a Message>) {
        if self.owner.as_ref() != Some(me) {
            self.files.clear();
            self.owner = Some(me.clone());
        }
        let attachments = messages.into_iter().flat_map(|m| {
            m.attachments
                .iter()
                .chain(m.forwarded.iter().flat_map(|f| f.attachments.iter()))
        });
        for a in attachments {
            let known = self.files.entry(a.file_id.clone()).or_default();
            known.names.entry(a.name.clone()).or_default();
            known.size = known.size.max(a.size);
        }
    }

    /// How file `id` named `name` may be saved for account `me`; `None` when no message of that
    /// account has that file under that name.
    fn rule(&self, me: &UserId, id: &str, name: &str) -> Option<SaveRule> {
        if self.owner.as_ref() != Some(me) {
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

    /// File `id` named `name` has been saved at `path`.
    fn saved(&mut self, id: &str, name: &str, path: std::path::PathBuf) {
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
            let _ = std::fs::create_dir_all(&dir);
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

    /// Account `me` has saved file `id` named `name` at `path`.
    fn add(&mut self, me: &UserId, id: &str, name: &str, path: std::path::PathBuf) {
        if self.owner != me.0 {
            *self = Self {
                owner: me.0.clone(),
                files: Vec::new(),
            };
        }
        self.files.retain(|f| !(f.id == id && f.name == name));
        self.files.push(SavedFile {
            id: id.to_owned(),
            name: name.to_owned(),
            path,
        });
        let extra = self.files.len().saturating_sub(SAVED_FILES_KEPT);
        self.files.drain(..extra);
    }
}

/// Records the attachments of messages of account `me` handed to the UI: see [`KnownFiles`].
pub(super) fn note_files<'a>(state: &AppState, me: &UserId, messages: impl IntoIterator<Item = &'a Message>) {
    if let Ok(mut known) = state.known_files.lock() {
        known.note(me, messages);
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
        count
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| {
                (n < SAVES_AT_ONCE).then_some(n + 1)
            })
            .ok()
            .map(|_| Self(count))
    }
}

impl Drop for Saving<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

impl FileCache {
    fn get(&self, key: &str) -> Option<(Arc<Vec<u8>>, String)> {
        self.items.get(key).cloned()
    }

    fn put(&mut self, key: String, bytes: Arc<Vec<u8>>, kind: String) {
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

/// Serves an attachment for the `mostikfile://localhost/<id>?size=…` scheme.
pub async fn serve_file(app: &AppHandle, path: &str, query: Option<&str>) -> Result<(Vec<u8>, String), String> {
    let id = percent_decode(path.trim_start_matches('/'));
    if id.is_empty() || id.contains("..") {
        return Err("bad file identifier".into());
    }
    if let Some(emoji) = id.strip_prefix("emoji/") {
        return service::serve(app, emoji).await;
    }
    // A preview of a file the user picked, pasted or dropped (the image of a new custom emoji, a
    // picture attached to a message); no other files. A pasted one is in memory.
    if let Some(path) = id.strip_prefix("local/") {
        let state = app.state::<AppState>();
        if !state.allowed_files.lock().is_ok_and(|a| a.contains(path)) {
            return Err("not a picked file".into());
        }
        let kept = state.kept_files.lock().ok().and_then(|k| k.get(path).cloned());
        let bytes = match kept {
            Some(bytes) => bytes.to_vec(),
            None => tokio::fs::read(path).await.map_err(|e| e.to_string())?,
        };
        // Decoded, a picture of many pixels takes far more memory than its file: none for a preview.
        if imagesize::blob_size(&bytes).is_ok_and(|d| (d.width as u64).saturating_mul(d.height as u64) > PREVIEW_PIXELS)
        {
            return Err("too large to preview".into());
        }
        let kind = mime_guess::from_path(path)
            .first_or_octet_stream()
            .essence_str()
            .to_owned();
        return Ok((bytes, kind));
    }
    let size = query
        .and_then(|q| q.split('&').find_map(|kv| kv.strip_prefix("size=")))
        .filter(|s| s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'));
    let started = std::time::Instant::now();
    let live = live(&app.state::<AppState>()).await?;
    let (bytes, kind) = cached_file(&live, &id, size).await?;
    eprintln!(
        "file {} {size:?}: {} bytes, {kind}, {:?}",
        id_pattern(&id),
        bytes.len(),
        started.elapsed()
    );
    Ok((bytes.as_ref().clone(), kind))
}

async fn cached_file(live: &Live, id: &str, size: Option<&str>) -> Result<(Arc<Vec<u8>>, String), String> {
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
    let _guard = lock.lock().await;
    // Someone else may have fetched it while we waited for the lock.
    if let Some(hit) = cached() {
        return Ok(hit);
    }
    let fetched = live
        .web
        .fetch_file(id, size, SERVED_FILE_LIMIT)
        .await
        .map_err(|e| e.to_string());
    if let Ok(mut d) = live.downloads.lock() {
        d.remove(&key);
    }
    let (bytes, kind) = fetched?;
    let bytes = Arc::new(bytes);
    if let Ok(mut c) = live.files.lock() {
        c.put(key, bytes.clone(), kind.clone());
    }
    Ok((bytes, kind))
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
                    let _ = cached_file(&live, &id, Some("middle")).await;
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
    let mut stopped = match state.saves.lock() {
        Ok(mut saves) => saves.start(download),
        Err(_) => return Err("could not save the file".into()),
    };
    let saved = save_file_as(&app, &state, file_id, name, download, &mut stopped).await;
    if let Ok(mut saves) = state.saves.lock() {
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
    download: u64,
    stopped: &mut tokio::sync::oneshot::Receiver<()>,
) -> Result<String, String> {
    if !mostik_yandex::web::valid_file_id(&file_id) {
        return Err("bad file identifier".into());
    }
    // Read before the connection: a sign-out taking it away has renewed the session first.
    let generation = state.session.current();
    let live = live(state).await?;
    let rule = state
        .known_files
        .lock()
        .ok()
        .and_then(|known| known.rule(&live.me, &file_id, &name))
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
            if stopped.try_recv().is_ok() {
                return Err(STOPPED.into());
            }
            let dir = app.path().download_dir().map_err(|e| e.to_string())?;
            let (path, file) = crate::downloads::create_new(&dir, &crate::downloads::safe_name(&name))
                .await
                .map_err(|e| format!("could not save the file: {e}"))?;
            download_to(app, &live, (&file_id, download), file, &path, rule.limit, stopped).await?;
            crate::downloads::mark_from_internet(&path);
            if let Ok(mut known) = state.known_files.lock() {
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
        .and_then(|known| known.rule(&live.me, &file_id, &name))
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

/// Writes attachment `file_id` into `file`, just created at `path`, as it arrives, up to `limit`
/// bytes, telling the UI how far download `download` has got ([`DOWNLOAD_EVENT`]), until `stopped`
/// says to stop ([`cancel_download`]); a failed or stopped download leaves no file behind.
async fn download_to(
    app: &AppHandle,
    live: &Live,
    (file_id, download): (&str, u64),
    file: tokio::fs::File,
    path: &std::path::Path,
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
    let downloaded = tokio::select! {
        done = live.web.download(file_id, &mut out, limit) => done.map_err(|e| e.to_string()),
        Ok(()) = stopped => Err(STOPPED.to_owned()),
    };
    drop(out);
    if let Err(e) = downloaded {
        let _ = tokio::fs::remove_file(path).await;
        return Err(e);
    }
    Ok(())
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
    if call::is_meeting_url(&url)
        && let Ok(live) = live(&state).await
    {
        let info = call::CallInfo {
            chat_id: None,
            label: text(&app, "Встреча в Телемосте", "Telemost meeting").to_owned(),
        };
        let opened = call::open(&app, &url, info, live.web.jar()).await;
        // The meeting rings for the user: joining it by its link answers it.
        if opened.is_ok() {
            crate::ring::accept(&app, &url);
        }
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
    command.arg(url);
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

    let target = HSTRING::from(url);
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
) -> Result<Vec<PendingFile>, String> {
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
    Ok(allow_files(app, &paths))
}

/// Path prefix of the files kept by [`keep_file`]: they have no path on disk.
pub(super) const KEPT: &str = "kept:";

/// The largest file kept in memory by [`keep_file`].
const KEPT_FILE_LIMIT: usize = 200 * 1024 * 1024;

/// The most bytes all kept files take together.
const KEPT_TOTAL_LIMIT: usize = 512 * 1024 * 1024;

/// Whether a file of `size` bytes may be kept next to the `kept` ones.
fn fits(kept: &BTreeMap<String, bytes::Bytes>, size: usize) -> bool {
    let total: usize = kept.values().map(bytes::Bytes::len).sum();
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
    let path = format!("{KEPT}{}/{name}", request_id());
    let file = PendingFile {
        path: path.clone(),
        name: name.to_owned(),
        size: bytes.len() as u64,
        image: mime_guess::from_path(name)
            .first()
            .is_some_and(|m| m.type_() == "image"),
        modified: None,
    };
    {
        let mut kept = state.kept_files.lock().map_err(|e| e.to_string())?;
        if !fits(&kept, bytes.len()) {
            return Err(text(
                &app,
                "Файл слишком большой, чтобы вставить его: прикрепите его кнопкой «+»",
                "The file is too large to paste: attach it with \"+\"",
            )
            .into());
        }
        // The request owns its body: one copy, which the upload then shares.
        kept.insert(path.clone(), bytes::Bytes::copy_from_slice(bytes));
    }
    if let Ok(mut allowed) = state.allowed_files.lock() {
        allowed.insert(path);
    }
    Ok(file)
}

/// A file taken off the message (× on its card): a pasted one is no longer kept.
#[tauri::command]
pub fn forget_file(state: tauri::State<'_, AppState>, args: Args<cmd::ForgetFile>) -> Out<cmd::ForgetFile> {
    let PathArgs { path } = args;
    if !path.starts_with(KEPT) {
        return;
    }
    if let Ok(mut kept) = state.kept_files.lock() {
        kept.remove(&path);
    }
    if let Ok(mut allowed) = state.allowed_files.lock() {
        allowed.remove(&path);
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
    paths: std::collections::BTreeSet<String>,
    parts: Option<Vec<String>>,
    /// How far the files going through Yandex Disk got, by path: a retry goes on from there
    /// instead of uploading gigabytes again (#65).
    disk: BTreeMap<String, DiskUpload>,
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
    {
        change(uploads.sent.entry(upload.clone()).or_default());
    }
}

/// Stops the upload of one file of a sending: the message goes without it. A file whose upload
/// has not begun yet is skipped when its turn comes.
#[tauri::command]
pub fn cancel_upload(state: tauri::State<'_, AppState>, args: Args<cmd::CancelUpload>) -> Out<cmd::CancelUpload> {
    let UploadFileArgs { upload, path } = args;
    if let Ok(mut uploads) = state.uploads.lock() {
        let key = (upload, path);
        match uploads.running.remove(&key) {
            Some(abort) => abort.abort(),
            None => {
                uploads.cancelled.insert(key);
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
    let live = live(&state).await?;
    let allowed = state.allowed_files.lock().map(|a| a.clone()).unwrap_or_default();
    if let Some(bad) = paths.iter().find(|p| !allowed.contains(*p)) {
        return Err(format!("the file was not picked by the user: {bad}"));
    }
    let target = target_chat(&chat_id, thread)?;
    let gallery_id = request_id();
    // A retry of a sending that failed halfway sends only what has not gone.
    let done = upload
        .as_ref()
        .and_then(|u| state.uploads.lock().ok()?.sent.get(u).cloned())
        .unwrap_or_default();
    let to_send: Vec<&String> = paths.iter().filter(|p| !done.paths.contains(*p)).collect();
    let kept: Vec<Option<bytes::Bytes>> = {
        let all = state.kept_files.lock().map_err(|e| e.to_string())?;
        to_send.iter().map(|p| all.get(*p).cloned()).collect()
    };
    // Files are read and uploaded a few at a time, the first failure stops the rest at once; the
    // gallery keeps their order.
    let uploads: Vec<_> = to_send
        .iter()
        .zip(kept)
        .map(|(path, kept)| {
            let file = Upload {
                web: live.web.clone_light(),
                target: target.clone(),
                gallery_id: gallery_id.clone(),
                path: (*path).clone(),
                kept,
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
    if let Some(upload) = &upload
        && let Ok(mut uploads) = state.uploads.lock()
    {
        uploads.running.retain(|(u, _), _| u != upload);
        uploads.cancelled.retain(|(u, _)| u != upload);
    }
    let mut uploaded = uploaded?;
    uploaded.sort_by_key(|(i, _)| *i);
    let (mut images, mut image_paths, mut files) = (Vec::new(), Vec::new(), Vec::new());
    for (i, u) in uploaded {
        match u {
            Uploaded::Image(item) => {
                images.push(item);
                image_paths.push(to_send[i].clone());
            }
            Uploaded::File(payload, info) => files.push((to_send[i].clone(), payload, info)),
            Uploaded::Cancelled => {}
        }
    }
    let mut sent = Vec::new();
    let parts = match done.parts {
        Some(parts) => parts,
        None => super::messages::split_text(&live, text.trim()),
    };
    mark_sent(&state, upload.as_ref(), |s| {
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
        sent.push(send_plain(&live, &chat_id, thread, msg, caption).await?);
        next = next.max(usize::from(!parts.is_empty()));
        mark_sent(&state, upload.as_ref(), |s| {
            s.texts = next;
            s.paths.extend(image_paths);
        });
    }
    for (i, part) in parts.iter().enumerate().skip(next) {
        let (notify, important) = how();
        let msg = wire::with_options(wire::plain_text(&target, &request_id(), part), notify, important);
        sent.push(send_plain(&live, &chat_id, thread, msg, part).await?);
        mark_sent(&state, upload.as_ref(), |s| s.texts = i + 1);
    }
    for (path, payload, info) in files {
        let msg = json!({ "Plain": { "ChatId": target, "PayloadId": payload, "MiscFile": { "FileInfo": info } } });
        let (notify, important) = how();
        let msg = wire::with_options(msg, notify, important);
        sent.push(send_plain(&live, &chat_id, thread, msg, "").await?);
        mark_sent(&state, upload.as_ref(), |s| {
            s.paths.insert(path);
        });
    }
    if let Some(upload) = &upload
        && let Ok(mut uploads) = state.uploads.lock()
    {
        uploads.sent.remove(upload);
    }
    if let Ok(mut kept) = state.kept_files.lock() {
        for p in &paths {
            kept.remove(p);
        }
    }
    note_files(&state, &live.me, &sent);
    Ok(sent)
}

/// How many files are uploaded at the same time.
const UPLOAD_CONCURRENCY: usize = 3;

/// An uploaded file: a gallery item for an image, or a payload ID and `FileInfo` for any other file.
enum Uploaded {
    Image(Value),
    File(String, Value),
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
    path: String,
    kept: Option<bytes::Bytes>,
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
        if uploads.cancelled.remove(key) {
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
    let name = file_name(&file.path);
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

/// The name of the file at `path`, as it is uploaded.
fn file_name(path: &str) -> String {
    std::path::Path::new(path)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".into())
}

/// Reads a file without blocking the runtime (unless its contents are `kept` in memory) and
/// uploads it to the Messenger storage, or one over [`cmd::MAX_UPLOAD`] to Yandex Disk, telling
/// `progress` how many of how many bytes have gone.
async fn upload_one(file: Upload, progress: Arc<dyn Fn(u64, u64) + Send + Sync>) -> Result<Uploaded, String> {
    let Upload {
        mut web,
        target,
        gallery_id,
        path,
        kept,
        disk,
        disk_step,
    } = file;
    let path = path.as_str();
    let p = std::path::Path::new(path);
    let name = file_name(path);
    let mime = mime_guess::from_path(p).first_or_octet_stream();
    let (on_disk, stamp) = match &kept {
        Some(bytes) => (bytes.len() as u64, None),
        None => {
            let meta = tokio::fs::metadata(p).await.map_err(|e| format!("{path}: {e}"))?;
            (meta.len(), meta.modified().ok())
        }
    };
    if on_disk > cmd::MAX_UPLOAD {
        let file = match kept {
            Some(bytes) => DiskFile::Memory(bytes),
            None => DiskFile::Path(p.to_owned()),
        };
        let video = mime.type_() == "video";
        let to = DiskTarget {
            chat: &target,
            name: &name,
            video,
            size: on_disk,
            stamp,
        };
        return upload_to_disk(&mut web, to, file, disk, disk_step, progress).await;
    }
    let bytes = match kept {
        Some(bytes) => bytes,
        None => tokio::fs::read(p).await.map_err(|e| format!("{path}: {e}"))?.into(),
    };
    let size = bytes.len();
    progress(0, size as u64);
    let dims = (mime.type_() == "image")
        .then(|| imagesize::blob_size(&bytes).ok())
        .flatten();
    let payload = if dims.is_some() { gallery_id } else { request_id() };
    let total = size as u64;
    let id = web
        .upload_file_with_progress(
            &target,
            &payload,
            &name,
            mime.essence_str(),
            bytes,
            Arc::new(move |sent| progress(sent, total)),
        )
        .await
        .map_err(|e| match e {
            // The storage's own refusal: `upload: HTTP <status> <data.code>`, no file name in it.
            WebError::BadResponse(s) if s.starts_with("upload: HTTP ") && s.ends_with(" bad_file") => {
                format!("{name}: {}", cmd::FILE_REFUSED)
            }
            e => format!("{name}: {e}"),
        })?;
    let info = wire::file_info(&id, &name, size);
    Ok(match dims {
        Some(d) => Uploaded::Image(wire::gallery_image(d.width as u64, d.height as u64, info)),
        None => Uploaded::File(payload, info),
    })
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
    file: DiskFile,
    done: DiskUpload,
    step: Arc<dyn Fn(DiskUpload) + Send + Sync>,
    progress: Arc<dyn Fn(u64, u64) + Send + Sync>,
) -> Result<Uploaded, String> {
    let DiskTarget {
        chat,
        name,
        video,
        size,
        stamp,
    } = to;
    let failed = |e: WebError| match e {
        WebError::DiskFull => format!("{name}: {}", cmd::DISK_FULL),
        WebError::DiskTooLarge => format!("{name}: {}", cmd::DISK_FILE_TOO_LARGE),
        WebError::Stalled => format!("{name}: {}", cmd::UPLOAD_STALLED),
        e => format!("{name}: {e}"),
    };
    let mut disk = carried(done, size, stamp);
    if let Some(id) = &disk.file_id {
        progress(size, size);
        return Ok(Uploaded::File(request_id(), wire::disk_file_info(id, name, size)));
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
            let fresh = match old_url_to_use(web, &disk, std::time::Instant::now()).await {
                Some(url) => match web.disk_put(&url, &file, size, true, sent.clone()).await {
                    Ok(location) => Some(location),
                    // Broken off again: the next retry goes on at the same address, unless it
                    // moved nothing too many times.
                    Err(e) if transient(&e) => {
                        disk.broke_off(moved.any(), std::time::Instant::now());
                        step(disk.clone());
                        return Err(failed(e));
                    }
                    Err(e @ WebError::DiskTooLarge) => return Err(failed(e)),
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
                    match web.disk_put(&url, &file, size, false, sent).await {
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
    Ok(Uploaded::File(request_id(), wire::disk_file_info(&id, name, size)))
}

/// The Disk address of a try before to go on at, if any (see [`OldUrl`]): one quiet for long only
/// if it answers when asked how much it has.
async fn old_url_to_use(web: &WebClient, disk: &DiskUpload, now: std::time::Instant) -> Option<String> {
    match disk.old_url(now) {
        OldUrl::GoOn(url) => Some(url.to_owned()),
        OldUrl::Ask(url) => match web.disk_offset(url).await {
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
            saved.add(&me, &format!("file/x{i}"), "a", dir.join("a"));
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
            reads: None,
        }
    }

    #[test]
    fn only_files_from_messages_are_saved_under_their_names() {
        let (me, other) = (UserId("me".into()), UserId("other".into()));
        let limit = |known: &KnownFiles, id: &str, name: &str| known.rule(&me, id, name).map(|r| r.limit);
        let mut known = KnownFiles::default();
        assert_eq!(limit(&known, "f1", "a.pdf"), None);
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
        // Another account's files are not this one's, and the first file of another account
        // forgets the rest.
        assert_eq!(known.rule(&other, "f1", "a.pdf"), None);
        known.note(&other, [&message(vec![file("f6", "d.txt", 1)], vec![])]);
        assert_eq!(limit(&known, "f1", "a.pdf"), None);
        assert!(known.rule(&other, "f6", "d.txt").is_some());
        known.clear();
        assert_eq!(known.rule(&other, "f6", "d.txt"), None);
    }

    #[test]
    fn a_saved_file_is_remembered_under_its_name() {
        let me = UserId("me".into());
        let mut known = KnownFiles::default();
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

    /// A retry of a sending that failed halfway knows what has gone; one without an id records nothing.
    #[test]
    fn sent_parts_are_kept_by_sending() {
        let state = AppState::default();
        let id = "up1".to_owned();
        mark_sent(&state, None, |s| s.texts = 1);
        assert!(state.uploads.lock().unwrap().sent.is_empty());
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

    /// A retry of a sending does not upload again a large file a try before has already put on
    /// Yandex Disk and added to the chat: it goes as it is, with no request (#65).
    #[tokio::test]
    async fn a_file_added_by_a_try_before_is_not_uploaded_again() {
        let mut web = WebClient::new(Default::default(), "Mostik/test".into()).unwrap();
        let size = cmd::MAX_UPLOAD + 1;
        let done = DiskUpload {
            size,
            stamp: None,
            url: Some("https://uploader.invalid/x".into()),
            location: Some("disk:/x.bin".into()),
            file_id: Some("disk/f1".into()),
            ..DiskUpload::default()
        };
        let steps = Arc::new(std::sync::Mutex::new(0));
        let counted = steps.clone();
        let to = DiskTarget {
            chat: "0/0/c",
            name: "x.bin",
            video: false,
            size,
            stamp: None,
        };
        let got = upload_to_disk(
            &mut web,
            to,
            DiskFile::Path("/nonexistent/x.bin".into()),
            done,
            Arc::new(move |_| *counted.lock().unwrap() += 1),
            Arc::new(|_, _| {}),
        )
        .await
        .unwrap();
        match got {
            Uploaded::File(_, info) => assert_eq!(info, wire::disk_file_info("disk/f1", "x.bin", size)),
            _ => panic!("not a file"),
        }
        assert_eq!(*steps.lock().unwrap(), 0);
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
        let web = WebClient::new(Default::default(), "Mostik/test".into()).unwrap();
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
            old_url_to_use(&web, &quiet(&url), later).await.as_deref(),
            Some(url.as_str())
        );
        assert_eq!(*asked.lock().unwrap(), ["HEAD"]);
        // Lately active: gone on at with no question.
        assert_eq!(
            old_url_to_use(&web, &quiet(&url), now).await.as_deref(),
            Some(url.as_str())
        );
        assert_eq!(asked.lock().unwrap().len(), 1);
        let gone = "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        let (url, asked) = fake_disk(gone).await;
        assert_eq!(old_url_to_use(&web, &quiet(&url), later).await, None);
        assert_eq!(*asked.lock().unwrap(), ["HEAD"]);
        // Nobody there.
        let closed = {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            format!("http://{}/upload-target/x", listener.local_addr().unwrap())
        };
        assert_eq!(old_url_to_use(&web, &quiet(&closed), later).await, None);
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
        let mut kept = BTreeMap::new();
        assert!(fits(&kept, KEPT_FILE_LIMIT));
        assert!(!fits(&kept, KEPT_FILE_LIMIT + 1));
        kept.insert("a".to_owned(), bytes::Bytes::from(vec![0; KEPT_TOTAL_LIMIT - 10]));
        assert!(fits(&kept, 10));
        assert!(!fits(&kept, 11));
    }
}
