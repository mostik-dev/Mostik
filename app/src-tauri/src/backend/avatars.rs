//! Cached sender avatars for notification images.
//!
//! The avatar URL is public (`files.messenger.yandex.net/<id>?size=small`, as in the UI). A photo is
//! fetched at most once, decoded, and written atomically as a small PNG into `app_cache_dir/avatars`
//! for the notification's image path; failures leave the notification with the app icon instead.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex as StdMutex, OnceLock};
use std::time::{Duration, SystemTime};

use reqwest::{Client, Url};
use sha2::{Digest, Sha256};
use tauri::{AppHandle, Manager};

/// Notification avatars need only a small picture; a larger response is refused.
const MAX_BYTES: u64 = 2 * 1024 * 1024;

/// Side of a cached photo in pixels: the largest a notification draws it, on a HiDPI screen too.
const SIDE: u32 = 128;

/// How much disk space the notification avatar cache may use. Older files are deleted when a new
/// photo makes it exceed this.
const MAX_CACHE_BYTES: u64 = 16 * 1024 * 1024;

/// The only host avatars may be loaded from, including after redirects.
const PHOTO_HOST: &str = mostik_core::PUBLIC_FILES_HOST;

fn avatar_url(id: &str) -> Option<String> {
    let url = mostik_core::photo_url(id, "small")?;
    Some(mostik_yandex::endpoints::service_url(&url).into_owned())
}

/// Whether `url` is an avatar address on the public file host, or the debug stand.
fn photo_allowed(url: &Url) -> bool {
    if !url.username().is_empty() || url.password().is_some() {
        return false;
    }
    #[cfg(debug_assertions)]
    if mostik_yandex::endpoints::is_stand_url(url) {
        return true;
    }
    url.scheme() == "https" && url.port().is_none() && url.host_str() == Some(PHOTO_HOST)
}

fn redirect_allowed(url: &Url, previous: usize) -> bool {
    previous < 3 && photo_allowed(url)
}

fn cache_path(app: &AppHandle, id: &str) -> Option<std::path::PathBuf> {
    let dir = app.path().app_cache_dir().ok()?.join("avatars");
    crate::folders::make(&dir).ok()?;
    let digest = Sha256::digest(id.as_bytes());
    let name: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    Some(dir.join(format!("{name}.png")))
}

fn lock_for(id: &str) -> Arc<tokio::sync::Mutex<()>> {
    static LOCKS: OnceLock<StdMutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> = OnceLock::new();
    let locks = LOCKS.get_or_init(Default::default);
    let mut locks = locks.lock().unwrap_or_else(|e| e.into_inner());
    locks
        .entry(id.to_owned())
        .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
        .clone()
}

fn client() -> Option<Client> {
    static CLIENT: OnceLock<Option<Client>> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            let builder = Client::builder()
                .tls_backend_preconfigured(mostik_yandex::net::http_tls().ok()?)
                .https_only(!cfg!(debug_assertions))
                .redirect(reqwest::redirect::Policy::custom(|hop| {
                    if redirect_allowed(hop.url(), hop.previous().len()) {
                        hop.follow()
                    } else {
                        hop.error("unapproved avatar redirect")
                    }
                }))
                .connect_timeout(Duration::from_secs(5))
                .timeout(Duration::from_secs(10));
            #[cfg(debug_assertions)]
            let builder = if mostik_yandex::endpoints::stand_origin().is_some() {
                builder.no_proxy()
            } else {
                builder
            };
            builder.build().ok()
        })
        .clone()
}

/// Local path of avatar `id` in the notification cache, downloading it if needed. A photo that comes
/// after session `session` has ended is not kept: the sign-out has emptied the cache.
pub(super) async fn path(app: &AppHandle, id: &str, session: u64) -> Option<String> {
    let path = cache_path(app, id)?;
    if path.is_file() {
        return Some(path.to_string_lossy().into_owned());
    }
    // A handful of notifications for one sender wait for the same download.
    let lock = lock_for(id);
    let _guard = lock.lock().await;
    if path.is_file() {
        return Some(path.to_string_lossy().into_owned());
    }
    let url = Url::parse(&avatar_url(id)?).ok()?;
    if !photo_allowed(&url) {
        return None;
    }
    let response = client()?.get(url).send().await.ok()?;
    let bytes = read_body(response, MAX_BYTES).await?;
    let photo = tauri::async_runtime::spawn_blocking(move || as_png(&bytes))
        .await
        .ok()??;
    if !super::session_goes_on(app, session) {
        return None;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, &photo).ok()?;
    if std::fs::rename(&tmp, &path).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return None;
    }
    if let Some(dir) = path.parent() {
        prune_cache(dir, &path, MAX_CACHE_BYTES);
    }
    Some(path.to_string_lossy().into_owned())
}

/// The photo as a small PNG, whatever format it came in: Windows tells the format by the file's extension.
/// `None` for what is not an image.
fn as_png(bytes: &[u8]) -> Option<Vec<u8>> {
    super::files::thumbnail(std::io::Cursor::new(bytes), bytes.len() as u64, SIDE)
}

/// Reads an avatar response, stopping as soon as it is over `max` bytes.
async fn read_body(mut response: reqwest::Response, max: u64) -> Option<Vec<u8>> {
    if !response.status().is_success() || response.content_length().is_some_and(|len| len > max) {
        return None;
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if bytes.len() as u64 + chunk.len() as u64 > max {
            return None;
        }
        bytes.extend_from_slice(&chunk);
    }
    Some(bytes)
}

/// Deletes cached sender photos on sign-out: they are pictures of other people.
pub(super) fn forget(app: &AppHandle) {
    if let Ok(cache) = app.path().app_cache_dir() {
        let _ = std::fs::remove_dir_all(cache.join("avatars"));
    }
}

/// Deletes the oldest cached avatars until `dir` fits into `max_bytes`, never deleting `keep`.
fn prune_cache(dir: &Path, keep: &Path, max_bytes: u64) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(SystemTime, std::path::PathBuf, u64)> = entries
        .filter_map(|entry| entry.ok())
        .filter_map(|entry| {
            if !entry.file_type().ok()?.is_file() {
                return None;
            }
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("png") {
                return None;
            }
            let meta = entry.metadata().ok()?;
            Some((meta.modified().unwrap_or(SystemTime::UNIX_EPOCH), path, meta.len()))
        })
        .collect();
    let mut total: u64 = files.iter().map(|(_, _, len)| *len).sum();
    if total <= max_bytes {
        return;
    }
    files.sort_by_key(|(modified, _, _)| *modified);
    for (_, path, len) in files {
        if total <= max_bytes {
            break;
        }
        if path == keep {
            continue;
        }
        if std::fs::remove_file(&path).is_ok() {
            total = total.saturating_sub(len);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn avatar_urls_reject_paths() {
        assert_eq!(
            avatar_url("1/abc").as_deref(),
            Some("https://files.messenger.yandex.net/1/abc?size=small")
        );
        assert_eq!(avatar_url("../secret"), None);
        assert_eq!(avatar_url(""), None);
        assert_eq!(avatar_url("1//abc"), None);
    }

    #[test]
    fn avatars_only_load_from_the_public_host() {
        let ok = Url::parse("https://files.messenger.yandex.net/1/abc?size=small").unwrap();
        assert!(photo_allowed(&ok));
        assert!(redirect_allowed(&ok, 0));
        assert!(!redirect_allowed(&ok, 3));
        for bad in [
            "http://files.messenger.yandex.net/1/abc",
            "https://evil.example/1/abc",
            "https://files.messenger.yandex.net.evil/1/abc",
            "https://user@files.messenger.yandex.net/1/abc",
            "https://files.messenger.yandex.net:444/1/abc",
        ] {
            let url = Url::parse(bad).unwrap();
            assert!(!photo_allowed(&url), "{bad}");
            assert!(!redirect_allowed(&url, 0), "{bad}");
        }
    }

    async fn serve(response: Vec<u8>) -> (String, tokio::task::JoinHandle<()>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = [0u8; 1024];
            let _ = socket.read(&mut request).await;
            let _ = socket.write_all(&response).await;
            let _ = socket.shutdown().await;
        });
        (format!("http://{addr}/photo"), task)
    }

    #[tokio::test]
    async fn an_oversized_photo_is_refused_while_reading() {
        let mut response = b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n".to_vec();
        response.extend(std::iter::repeat_n(b'x', 64));
        let (url, task) = serve(response).await;
        let response = Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .get(url)
            .send()
            .await
            .unwrap();
        assert!(read_body(response, 16).await.is_none());
        task.await.unwrap();
    }

    #[test]
    fn a_photo_is_kept_as_a_small_png_and_what_is_no_image_is_refused() {
        let mut jpeg = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(400, 200)
            .write_to(&mut jpeg, image::ImageFormat::Jpeg)
            .unwrap();
        let png = as_png(jpeg.get_ref()).unwrap();
        assert_eq!(image::guess_format(&png).unwrap(), image::ImageFormat::Png);
        let photo = image::load_from_memory(&png).unwrap();
        assert_eq!((photo.width(), photo.height()), (SIDE, SIDE / 2));
        // Neither a page of an error, nor the start of a picture with nothing after it.
        assert!(as_png(b"<html>not found</html>").is_none());
        assert!(as_png(&jpeg.get_ref()[..20]).is_none());
        assert!(as_png(b"").is_none());
    }

    #[test]
    fn cache_pruning_removes_oldest_files_and_keeps_the_new_one() {
        let dir = tempfile::tempdir().unwrap();
        let old = dir.path().join("old.png");
        let keep = dir.path().join("keep.png");
        let newest = dir.path().join("newest.png");
        for (path, seconds) in [(&old, 1), (&keep, 2), (&newest, 3)] {
            std::fs::write(path, [0u8; 4]).unwrap();
            let file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
            file.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(seconds))
                .unwrap();
        }
        prune_cache(dir.path(), &keep, 8);
        assert!(!old.exists());
        assert!(keep.exists());
        assert!(newest.exists());
    }
}
