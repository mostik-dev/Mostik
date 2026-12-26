//! Cached sender avatars for Linux notification image hints.
//!
//! The avatar URL is public (`files.messenger.yandex.net/<id>?size=small`, as in the UI). A photo is
//! fetched at most once, validated as an image, and written atomically into `app_cache_dir/avatars`
//! for `image-path`; failures leave the notification with the app icon instead.

use std::collections::HashMap;
use std::sync::{Arc, Mutex as StdMutex, OnceLock};
use std::time::Duration;

use reqwest::Client;
use sha2::{Digest, Sha256};
use tauri::{AppHandle, Manager};

/// Notification avatars need only a small picture; a larger response is refused.
const MAX_BYTES: u64 = 2 * 1024 * 1024;

fn plain_id(id: &str) -> bool {
    let plain = |s: &str| {
        !s.is_empty() && s != "." && s != ".." && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    };
    id.len() <= 256 && id.split('/').all(plain)
}

fn avatar_url(id: &str) -> Option<String> {
    if !plain_id(id) {
        return None;
    }
    let url = format!("https://files.messenger.yandex.net/{id}?size=small");
    Some(mostik_yandex::endpoints::service_url(&url).into_owned())
}

fn cache_path(app: &AppHandle, id: &str) -> Option<std::path::PathBuf> {
    let dir = app.path().app_cache_dir().ok()?.join("avatars");
    std::fs::create_dir_all(&dir).ok()?;
    let digest = Sha256::digest(id.as_bytes());
    let name: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    Some(dir.join(format!("{name}.img")))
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
                .redirect(reqwest::redirect::Policy::limited(3))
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

/// Cached path of avatar `id`, if it was downloaded before.
pub(super) fn cached_path(app: &AppHandle, id: &str) -> Option<String> {
    let path = cache_path(app, id)?;
    path.is_file().then(|| path.to_string_lossy().into_owned())
}

/// Local path of avatar `id` in the notification cache, downloading it if needed.
pub(super) async fn path(app: &AppHandle, id: &str) -> Option<String> {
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
    let url = avatar_url(id)?;
    let response = client()?.get(url).send().await.ok()?;
    if !response.status().is_success() || response.content_length().is_some_and(|len| len > MAX_BYTES) {
        return None;
    }
    let bytes = response.bytes().await.ok()?;
    if bytes.is_empty() || bytes.len() as u64 > MAX_BYTES || image::guess_format(&bytes).is_err() {
        return None;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, &bytes).ok()?;
    if std::fs::rename(&tmp, &path).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return None;
    }
    Some(path.to_string_lossy().into_owned())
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
}
