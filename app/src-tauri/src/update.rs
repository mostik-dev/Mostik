//! Self-update from GitHub releases, as in Slack: a background check shows an "Update" button,
//! a click downloads the new version, installs it and restarts Mostik. The background check can
//! be turned off in Preferences → Updates, which also checks and installs on demand. A deb or rpm goes
//! in through the system's package manager (see package.rs).
//!
//! The release workflow publishes `latest.json` with minisign signatures of the bundles; the
//! updater plugin checks them against the public key in tauri.conf.json before installing.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use mostik_ipc::cmd::{self, Args, AutoUpdateArgs, Out};
use tauri::utils::config::BundleType;
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_updater::{Update, Updater, UpdaterExt};

use crate::package::{self, Package};

/// Event with the new [`UpdateStatus`].
pub const UPDATE_EVENT: &str = "mostik://update";

/// First check soon after the start, then every few hours while the app keeps running.
const FIRST_CHECK: Duration = Duration::from_secs(10);
const CHECK_EVERY: Duration = Duration::from_secs(4 * 60 * 60);
/// How long a check may wait for GitHub. (The updater's own timeout would also cut the download.)
const CHECK_TIMEOUT: Duration = Duration::from_secs(60);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(60 * 60);
const DOWNLOAD_STALL: Duration = Duration::from_secs(60);
const MAX_ARTIFACT: usize = 256 * 1024 * 1024;

/// What the UI shows in the top bar and in Preferences → Updates.
pub use mostik_ipc::UpdateStatus;

/// The update found by the last check, the status shown in the UI and the background check switch.
///
/// A check and an install both change `update` and the status while holding the `update` lock,
/// so a check that was waiting for the network sees an install that started meanwhile (status
/// `Installing`) and does not bring the "Update" button back, nor with it a second install.
pub struct UpdateState {
    update: Mutex<Option<Update>>,
    status: Mutex<UpdateStatus>,
    /// Background checks are on until the UI passes the saved preference.
    auto: AtomicBool,
}

impl Default for UpdateState {
    fn default() -> Self {
        Self {
            update: Mutex::new(None),
            status: Mutex::new(match updates() {
                Updates::Nowhere => UpdateStatus::Unsupported,
                Updates::Here | Updates::Package(_) => UpdateStatus::None,
            }),
            auto: AtomicBool::new(true),
        }
    }
}

/// Where dpkg keeps the list of the files of Mostik's deb while it is installed.
const DPKG_RECORD: &str = "/var/lib/dpkg/info/mostik.list";

/// How this build gets a new version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Updates {
    /// The updater replaces it: the AppImage, the NSIS setup and the macOS .app.
    Here,
    /// The system's package manager installs the new package, given to it by Mostik.
    Package(Package),
    /// Not Mostik's business: run from `cargo`, or put into a package by someone else.
    Nowhere,
}

fn updates() -> Updates {
    updates_of(tauri::utils::platform::bundle_type(), in_app_bundle, || {
        std::path::Path::new(DPKG_RECORD).exists()
    })
}

/// `in_app`: whether the executable is in a macOS .app; `by_dpkg`: whether dpkg installed Mostik.
fn updates_of(bundle: Option<BundleType>, in_app: impl Fn() -> bool, by_dpkg: impl Fn() -> bool) -> Updates {
    match bundle {
        Some(BundleType::AppImage | BundleType::Nsis) => Updates::Here,
        // Tauri reports App for every macOS build, so a `cargo` run is told apart by its path.
        Some(BundleType::App) if cfg!(target_os = "macos") && in_app() => Updates::Here,
        // A package made of our deb for another system, as Arch, says Deb too: that system updates it.
        Some(BundleType::Deb) if by_dpkg() => Updates::Package(Package::Deb),
        Some(BundleType::Rpm) => Updates::Package(Package::Rpm),
        _ => Updates::Nowhere,
    }
}

/// The executable sits inside `Mostik.app/Contents/MacOS`, which the updater replaces as a whole.
fn in_app_bundle() -> bool {
    std::env::current_exe().is_ok_and(|exe| {
        exe.ancestors()
            .any(|dir| dir.extension().is_some_and(|ext| ext == "app"))
    })
}

fn set_status(app: &AppHandle, status: UpdateStatus) {
    let state = app.state::<UpdateState>();
    let mut current = state.status.lock().unwrap_or_else(|e| e.into_inner());
    if *current != status {
        *current = status.clone();
        let _ = app.emit(UPDATE_EVENT, &status);
    }
}

fn status(app: &AppHandle) -> UpdateStatus {
    app.state::<UpdateState>()
        .status
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

/// Whether the background checks are on (Preferences → Updates): those of the plugins' catalog
/// follow them.
pub fn auto_checks(app: &AppHandle) -> bool {
    app.state::<UpdateState>().auto.load(Ordering::Relaxed)
}

/// Starts the periodic update check in the background; it skips its turns while turned off.
pub fn start(app: &AppHandle) {
    if updates() == Updates::Nowhere {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(FIRST_CHECK).await;
        loop {
            if app.state::<UpdateState>().auto.load(Ordering::Relaxed)
                && let Err(e) = check(&app).await
            {
                eprintln!("update check failed: {e}");
            }
            tokio::time::sleep(CHECK_EVERY).await;
        }
    });
}

fn updater(app: &AppHandle) -> Result<Updater, String> {
    let builder = app.updater_builder().configure_client(release_redirects);
    #[cfg(target_os = "linux")]
    let builder = builder.target(linux_target());
    builder.build().map_err(|e| e.to_string())
}

/// The latest.json key of this build: of its kind of package, or of the AppImage that starts here. One AppImage cannot serve every Linux
/// (#60): the one built on Ubuntu 24.04 needs glibc 2.39, the one built on 22.04 crashes on COLRv1
/// emoji under FreeType 2.13+ (#57). So the choice is made by the glibc of this system, not by the
/// AppImage running now: a system updated to a newer glibc moves to the newer build with the
/// next release.
///
/// Mostik 0.5.1 and older read `linux-x86_64-appimage`, then `linux-x86_64`: these keys stay for
/// them only, and the release workflow points `linux-x86_64` to the 22.04 build.
#[cfg(target_os = "linux")]
fn linux_target() -> &'static str {
    if let Updates::Package(package) = updates() {
        return match package {
            Package::Deb => "linux-x86_64-deb",
            Package::Rpm => "linux-x86_64-rpm",
        };
    }
    if glibc_at_least(2, 39) {
        "linux-x86_64-new"
    } else {
        "linux-x86_64-legacy"
    }
}

#[cfg(target_os = "linux")]
fn glibc_at_least(major: u32, minor: u32) -> bool {
    // SAFETY: returns a pointer to a static NUL-terminated string such as "2.39".
    let version = unsafe { std::ffi::CStr::from_ptr(libc::gnu_get_libc_version()) };
    let mut parts = version.to_str().unwrap_or_default().split('.').map(str::parse::<u32>);
    match (parts.next(), parts.next()) {
        (Some(Ok(have_major)), Some(Ok(have_minor))) => (have_major, have_minor) >= (major, minor),
        // Unknown: the 22.04 build starts on any glibc it may be.
        _ => false,
    }
}

async fn check(app: &AppHandle) -> Result<UpdateStatus, String> {
    if matches!(status(app), UpdateStatus::Installing { .. } | UpdateStatus::Unsupported) {
        return Ok(status(app));
    }
    // A release can go out before its macOS bundle (no runner for it yet): until the bundle is
    // added, latest.json has no entry for this platform, which means no update, not an error.
    let checked = tokio::time::timeout(CHECK_TIMEOUT, updater(app)?.check())
        .await
        .map_err(|_| {
            crate::backend::text(
                app,
                "GitHub не ответил за минуту",
                "GitHub did not answer within a minute",
            )
        })?;
    let found = match checked {
        Ok(found) => found,
        Err(tauri_plugin_updater::Error::TargetNotFound(_) | tauri_plugin_updater::Error::TargetsNotFound(_)) => None,
        Err(e) => return Err(e.to_string()),
    };
    let new = match &found {
        Some(update) => UpdateStatus::Available {
            version: update.version.clone(),
        },
        None => UpdateStatus::None,
    };
    let state = app.state::<UpdateState>();
    let mut update = state.update.lock().unwrap_or_else(|e| e.into_inner());
    // An install may have started while this check waited for the network: it wins.
    if matches!(status(app), UpdateStatus::Installing { .. }) {
        return Ok(status(app));
    }
    *update = found;
    set_status(app, new.clone());
    Ok(new)
}

/// Current status, for a UI that starts after the check has already finished.
#[tauri::command]
pub fn update_status(app: AppHandle) -> Out<cmd::UpdateStatus> {
    status(&app)
}

/// Turns the background check on or off (Preferences → Updates). Turning it on checks at once.
#[tauri::command]
pub fn set_auto_update(app: AppHandle, args: Args<cmd::SetAutoUpdate>) -> Out<cmd::SetAutoUpdate> {
    let AutoUpdateArgs { enabled } = args;
    let was = app.state::<UpdateState>().auto.swap(enabled, Ordering::Relaxed);
    if enabled && !was && updates() != Updates::Nowhere {
        tauri::async_runtime::spawn(async move {
            if let Err(e) = check(&app).await {
                eprintln!("update check failed: {e}");
            }
        });
    }
}

/// Checks for a new version now ("Check for updates" in Preferences).
#[tauri::command]
pub async fn check_update(app: AppHandle) -> Result<Out<cmd::CheckUpdate>, String> {
    check(&app).await.map_err(|e| {
        format!(
            "{}: {e}",
            crate::backend::text(&app, "Не удалось проверить обновления", "Could not check for updates")
        )
    })
}

/// Releases start at Mostik's GitHub repository. GitHub serves the assets through its
/// release CDN, including redirects from the configured latest.json endpoint.
fn release_url(url: &reqwest::Url) -> bool {
    url.scheme() == "https"
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && match url.host_str() {
            Some("github.com") => {
                let p = url.path().to_ascii_lowercase();
                ["/mostik-dev/mostik", "/tsarev-i/mostik"].iter().any(|repo| {
                    p.strip_prefix(repo).is_some_and(|path| {
                        path.starts_with("/releases/download/") || path.starts_with("/releases/latest/download/")
                    })
                })
            }
            Some("release-assets.githubusercontent.com" | "objects.githubusercontent.com") => true,
            _ => false,
        }
}

fn release_redirect_allowed(url: &reqwest::Url, previous: usize) -> bool {
    previous < 5 && release_url(url)
}

fn release_redirects(builder: reqwest::ClientBuilder) -> reqwest::ClientBuilder {
    builder
        .https_only(true)
        .redirect(reqwest::redirect::Policy::custom(|hop| {
            if !release_redirect_allowed(hop.url(), hop.previous().len()) {
                hop.error("unapproved update redirect")
            } else {
                hop.follow()
            }
        }))
}

async fn download_artifact(update: &Update, progress: impl FnMut(usize, Option<u64>)) -> Result<Vec<u8>, String> {
    if !release_url(&update.download_url) {
        return Err("unapproved update URL".into());
    }
    let tls = mostik_yandex::net::http_tls().map_err(|e| e.to_string())?;
    let client = release_redirects(reqwest::Client::builder())
        .tls_backend_preconfigured(tls)
        .timeout(DOWNLOAD_TIMEOUT)
        .read_timeout(DOWNLOAD_STALL)
        .user_agent(concat!("Mostik/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| e.to_string())?;
    let response = client
        .get(update.download_url.clone())
        .header(reqwest::header::ACCEPT, "application/octet-stream")
        .send()
        .await
        .map_err(download_error)?;
    if !response.status().is_success() {
        return Err(format!("update download returned {}", response.status()));
    }
    artifact_bytes(response, MAX_ARTIFACT, progress).await
}

fn download_error(error: reqwest::Error) -> String {
    error.without_url().to_string()
}

async fn artifact_bytes(
    mut response: reqwest::Response,
    limit: usize,
    mut progress: impl FnMut(usize, Option<u64>),
) -> Result<Vec<u8>, String> {
    let total = response.content_length();
    let too_large = || "the update exceeds the download size limit".to_owned();
    if total.is_some_and(|len| len > limit as u64) {
        return Err(too_large());
    }
    let mut buffer = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(download_error)? {
        if chunk.len() > limit - buffer.len() {
            return Err(too_large());
        }
        buffer.extend_from_slice(&chunk);
        progress(chunk.len(), total);
    }
    Ok(buffer)
}

/// Downloads and installs the update found by the last check, then restarts Mostik.
/// On Windows the NSIS setup takes over: the app exits and the setup starts it again. A deb or rpm
/// asks for an administrator's password; declined, the update stays on offer. One the system would not
/// install is left to the user to download.
#[tauri::command]
pub async fn install_update(app: AppHandle) -> Result<Out<cmd::InstallUpdate>, String> {
    let state = app.state::<UpdateState>();
    let (update, version) = {
        let mut found = state.update.lock().unwrap_or_else(|e| e.into_inner());
        if matches!(status(&app), UpdateStatus::Installing { .. }) {
            return Err(crate::backend::text(
                &app,
                "Обновление уже устанавливается",
                "The update is already installing",
            )
            .to_owned());
        }
        let Some(update) = found.take() else {
            return Err(crate::backend::text(&app, "Обновление не найдено", "No update found").to_owned());
        };
        let version = update.version.clone();
        set_status(
            &app,
            UpdateStatus::Installing {
                version: version.clone(),
                percent: Some(0),
            },
        );
        (update, version)
    };
    let mut received = 0u64;
    let progress = |chunk: usize, total: Option<u64>| {
        received += chunk as u64;
        let percent = total.filter(|t| *t > 0).map(|t| (received * 100 / t).min(100) as u8);
        set_status(
            &app,
            UpdateStatus::Installing {
                version: version.clone(),
                percent,
            },
        );
    };
    let result = match download_artifact(&update, progress).await {
        Ok(bytes) => {
            let installer = update.clone();
            // Both ways verify the bundle signature and the signed version first.
            tokio::task::spawn_blocking(move || match updates() {
                Updates::Package(package) => {
                    installer
                        .verify(&bytes)
                        .map_err(|e| package::Failed::NotStarted(e.to_string()))?;
                    package::install(package, &bytes)
                }
                _ => installer
                    .install(bytes)
                    .map_err(|e| package::Failed::NotStarted(e.to_string())),
            })
            .await
            .unwrap_or_else(|e| Err(package::Failed::NotStarted(e.to_string())))
        }
        Err(e) => Err(package::Failed::NotStarted(e)),
    };
    match result {
        Ok(()) => {
            // The new process runs while this one is still exiting: it must not hand over to it.
            crate::instance::release();
            // A package started from an AppImage's terminal has the variable too, and `restart` would start
            // that AppImage: the program itself is started then.
            #[cfg(target_os = "linux")]
            if let Some(appimage) = std::env::var_os("APPIMAGE") {
                let program = match updates() {
                    Updates::Here => appimage,
                    _ => tauri::utils::platform::current_exe().map_or(appimage, Into::into),
                };
                match relaunch_appimage(&program) {
                    Ok(()) => {
                        app.exit(0);
                        return Ok(());
                    }
                    Err(e) => eprintln!("relaunch failed, restarting as is: {e}"),
                }
            }
            app.restart()
        }
        Err(failed) => {
            let mut found = state.update.lock().unwrap_or_else(|e| e.into_inner());
            if let package::Failed::Refused(_) = failed {
                // The next try would end the same: the user installs this one.
                set_status(&app, UpdateStatus::Released { version });
            } else {
                // Keep the update so that the button can try again.
                *found = Some(update);
                set_status(&app, UpdateStatus::Available { version });
            }
            drop(found);
            match failed {
                package::Failed::Declined => Ok(()),
                package::Failed::NotStarted(e) | package::Failed::Refused(e) => {
                    eprintln!("update failed: {e}");
                    Err(mostik_ipc::cmd::UPDATE_FAILED.into())
                }
            }
        }
    }
}

/// Starts Mostik anew after its page crashed (see `webview::watch_crash`), as after an update: the
/// instance handed over, an AppImage started clean, and this one leaving the usual way (the call left,
/// the window's size kept). Not while an update installs: it is replacing the app's file. Returns
/// whether it does.
/// Nor during a call, which a restart would end, for the person called too; nor when the program is
/// no longer there to start (removed or replaced since). `allowed` is asked last: it counts the
/// restart (see `webview::restart_allowed`).
#[cfg(target_os = "linux")]
pub fn relaunch_after_crash(app: &AppHandle, allowed: impl FnOnce() -> bool) -> bool {
    if matches!(status(app), UpdateStatus::Installing { .. }) || crate::call::in_call(app) {
        return false;
    }
    let Ok(own) = std::env::current_exe() else {
        return false;
    };
    // An AppImage is started by its file. Of this Mostik, not of an AppImage whose terminal started it.
    let under = |dir: &std::ffi::OsStr| !dir.is_empty() && own.starts_with(dir);
    let image =
        std::env::var_os("APPIMAGE").filter(|p| !p.is_empty() && std::env::var_os("APPDIR").is_some_and(|d| under(&d)));
    let program = image.clone().map_or_else(|| own.clone(), std::path::PathBuf::from);
    // One that cannot start would leave this one without its socket (`instance::release`).
    let runnable = {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(&program).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    };
    // Tauri restarts the program it takes for this one: not an AppImage whose terminal started it.
    let tauri_own = image.is_some() || tauri::process::current_binary(&app.env()).is_ok_and(|p| p == own);
    if !runnable || !tauri_own || !allowed() {
        return false;
    }
    eprintln!("the page's process died: starting anew");
    if let Some(appimage) = image {
        crate::instance::release();
        return match relaunch_appimage(&appimage) {
            Ok(()) => {
                app.exit(0);
                true
            }
            Err(e) => {
                eprintln!("relaunch failed: {e}");
                false
            }
        };
    }
    app.request_restart();
    true
}

/// Restarts Mostik to apply a changed title bar mode. The same clean handover as after an update
/// or a crash: the instance is released, an AppImage starts from its own file, the rest requests
/// a normal restart with its exit cleanup.
pub fn restart_for_titlebar(app: &AppHandle) {
    #[cfg(target_os = "linux")]
    if let Some(appimage) = std::env::var_os("APPIMAGE").filter(|p| !p.is_empty()) {
        crate::instance::release();
        match relaunch_appimage(&appimage) {
            Ok(()) => {
                app.exit(0);
                return;
            }
            Err(e) => eprintln!("relaunch failed, restarting as is: {e}"),
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = app;
    app.request_restart();
}

/// Starts the updated AppImage. `AppHandle::restart` would pass on what the old AppImage set up
/// for itself: its keepalive pipe (the old runtime and mount then live as long as the new app),
/// its mount as the working directory and in `PATH`, `LD_LIBRARY_PATH` and the other search
/// paths. The old mount goes away once this process exits, so all of that is dropped here.
#[cfg(target_os = "linux")]
fn relaunch_appimage(appimage: &std::ffi::OsStr) -> Result<(), String> {
    close_fds_on_exec();
    let mut command = std::process::Command::new(appimage);
    command.args(std::env::args_os().skip(1));
    crate::appimage::outside(&mut command);
    command
        .spawn()
        .map(drop)
        .map_err(|e| format!("{}: {e}", appimage.to_string_lossy()))
}

/// The AppImage runtime keeps its FUSE mount, and itself, alive while anyone holds its keepalive
/// pipe. The restarted app would inherit the pipe and keep the old version mounted until it exits,
/// so every descriptor above stdio is marked close-on-exec before the restart.
#[cfg(target_os = "linux")]
fn close_fds_on_exec() {
    let Ok(dir) = std::fs::read_dir("/proc/self/fd") else {
        return;
    };
    let fds: Vec<i32> = dir
        .filter_map(|e| e.ok()?.file_name().to_str()?.parse().ok())
        .filter(|fd| *fd > 2)
        .collect();
    for fd in fds {
        // SAFETY: fcntl on a descriptor number only reads or sets its flags; a descriptor that
        // has already been closed (such as the one of the directory listing) returns an error.
        unsafe {
            let flags = libc::fcntl(fd, libc::F_GETFD);
            if flags >= 0 {
                libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{BundleType, Package, Updates, artifact_bytes, release_redirect_allowed, release_url, updates_of};
    use serde_json::Value;

    /// A deb and an rpm go to their package managers, and a deb that dpkg did not install is left to
    /// whoever put it there.
    #[test]
    fn packages_are_updated_as_packages_and_others_packages_not_at_all() {
        let of = |bundle, by_dpkg: bool| updates_of(bundle, || false, || by_dpkg);
        assert_eq!(of(Some(BundleType::AppImage), true), Updates::Here);
        assert_eq!(of(Some(BundleType::Nsis), false), Updates::Here);
        assert_eq!(of(Some(BundleType::Deb), true), Updates::Package(Package::Deb));
        assert_eq!(of(Some(BundleType::Deb), false), Updates::Nowhere);
        assert_eq!(of(Some(BundleType::Rpm), false), Updates::Package(Package::Rpm));
        assert_eq!(of(None, true), Updates::Nowhere);
    }

    #[test]
    fn only_approved_https_release_urls_are_used() {
        for (url, allowed) in [
            (
                "https://github.com/tsarev-i/Mostik/releases/latest/download/latest.json",
                true,
            ),
            ("https://github.com/tsarev-i/Mostik/releases/download/v1/bundle", true),
            ("https://github.com/mostik-dev/MoStIk/releases/download/v1/bundle", true),
            (
                "https://github.com/mostik-dev/Mostik/releases/latest/download/latest.json",
                true,
            ),
            (
                "https://github.com/mostik-dev/Mostik-other/releases/download/v1/bundle",
                false,
            ),
            ("https://release-assets.githubusercontent.com/file?signature=test", true),
            ("https://objects.githubusercontent.com/file", true),
            ("https://github.com/another/project/releases/download/v1/bundle", false),
            (
                "https://github.com/tsarev-i/Mostik/releases/download/../../../other",
                false,
            ),
            ("https://release-assets.githubusercontent.com.example.org/file", false),
            ("http://release-assets.githubusercontent.com/file", false),
            ("https://release-assets.githubusercontent.com:8443/file", false),
            ("https://name@release-assets.githubusercontent.com/file", false),
        ] {
            assert_eq!(release_url(&url.parse().unwrap()), allowed, "{url}");
        }
    }

    #[test]
    fn release_redirect_can_follow_the_repository_move() {
        let old = "https://github.com/tsarev-i/Mostik/releases/latest/download/latest.json"
            .parse()
            .unwrap();
        let new = "https://github.com/mostik-dev/Mostik/releases/latest/download/latest.json"
            .parse()
            .unwrap();
        let cdn = "https://release-assets.githubusercontent.com/asset".parse().unwrap();
        let other = "https://github.com/other/Mostik/releases/latest/download/latest.json"
            .parse()
            .unwrap();
        assert!(release_url(&old));
        assert!(release_redirect_allowed(&new, 1));
        assert!(release_redirect_allowed(&cdn, 2));
        assert!(!release_redirect_allowed(&other, 1));
        assert!(!release_redirect_allowed(&new, 5));
    }

    #[tokio::test]
    async fn artifact_download_rejects_excess_streamed_bytes() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = server.local_addr().unwrap();
        let served = tokio::spawn(async move {
            let (socket, _) = server.accept().await.unwrap();
            let mut socket = BufReader::new(socket);
            let mut line = String::new();
            while socket.read_line(&mut line).await.unwrap() > 0 && line != "\r\n" {
                line.clear();
            }
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n3\r\ndef\r\n0\r\n\r\n")
                .await
                .unwrap();
        });
        let response = reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .get(format!("http://{addr}"))
            .send()
            .await
            .unwrap();
        assert_eq!(response.content_length(), None);
        let mut received = 0;
        assert!(artifact_bytes(response, 4, |n, _| received += n).await.is_err());
        assert_eq!(received, 3);
        served.await.unwrap();
    }

    /// The updater installs only what its signature vouches for: the version in the signed
    /// trusted comment must be the one `latest.json` announces, so a tampered `latest.json`
    /// cannot pair a new version number with an old, vulnerable bundle. No downgrades, no plain
    /// HTTP.
    #[test]
    fn updater_config_is_pinned() {
        let conf: Value = serde_json::from_str(include_str!("../tauri.conf.json")).expect("tauri.conf.json");
        let updater = &conf["plugins"]["updater"];
        assert_eq!(updater["requireSignedVersion"], Value::Bool(true));
        assert_ne!(updater["allowDowngrades"], Value::Bool(true));
        assert!(updater["pubkey"].as_str().is_some_and(|k| !k.is_empty()));
        let endpoints = updater["endpoints"].as_array().expect("endpoints");
        assert!(!endpoints.is_empty());
        assert!(endpoints.iter().all(|e| {
            e.as_str()
                .is_some_and(|u| u.starts_with("https://") && u.parse().is_ok_and(|url| release_url(&url)))
        }));
    }
}
