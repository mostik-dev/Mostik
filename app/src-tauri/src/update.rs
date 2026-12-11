//! Self-update from GitHub releases, as in Slack: a background check shows an "Update" button,
//! a click downloads the new version, installs it and restarts Mostik. The background check can
//! be turned off in Preferences → Updates, which also checks and installs on demand.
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

/// Event with the new [`UpdateStatus`].
pub const UPDATE_EVENT: &str = "mostik://update";

/// First check soon after the start, then every few hours while the app keeps running.
const FIRST_CHECK: Duration = Duration::from_secs(10);
const CHECK_EVERY: Duration = Duration::from_secs(4 * 60 * 60);
/// How long a check may wait for GitHub. (The updater's own timeout would also cut the download.)
const CHECK_TIMEOUT: Duration = Duration::from_secs(60);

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
            status: Mutex::new(if supported() {
                UpdateStatus::None
            } else {
                UpdateStatus::Unsupported
            }),
            auto: AtomicBool::new(true),
        }
    }
}

/// Only the bundles the updater can replace: the AppImage, the NSIS setup and the macOS .app.
/// Builds run from `cargo` or installed some other way are left alone.
fn supported() -> bool {
    match tauri::utils::platform::bundle_type() {
        Some(BundleType::AppImage | BundleType::Nsis) => true,
        // Tauri reports App for every macOS build, so a `cargo` run is told apart by its path.
        Some(BundleType::App) => cfg!(target_os = "macos") && in_app_bundle(),
        _ => false,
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
    if !supported() {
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
    let builder = app.updater_builder();
    #[cfg(target_os = "linux")]
    let builder = builder.target(linux_target());
    builder.build().map_err(|e| e.to_string())
}

/// The latest.json key of the AppImage that starts here. One AppImage cannot serve every Linux
/// (#60): the one built on Ubuntu 24.04 needs glibc 2.39, the one built on 22.04 crashes on COLRv1
/// emoji under FreeType 2.13+ (#57). So the choice is made by the glibc of this system, not by the
/// AppImage running now: a system updated to a newer glibc moves to the newer build with the
/// next release.
///
/// Mostik 0.5.1 and older read `linux-x86_64-appimage`, then `linux-x86_64`: these keys stay for
/// them only, and the release workflow points `linux-x86_64` to the 22.04 build.
#[cfg(target_os = "linux")]
fn linux_target() -> &'static str {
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
    if enabled && !was && supported() {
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

/// Downloads and installs the update found by the last check, then restarts Mostik.
/// On Windows the NSIS setup takes over: the app exits and the setup starts it again.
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
    match update.download_and_install(progress, || {}).await {
        Ok(()) => {
            // The new process runs while this one is still exiting: it must not hand over to it.
            crate::instance::release();
            #[cfg(target_os = "linux")]
            if let Some(appimage) = std::env::var_os("APPIMAGE") {
                match relaunch_appimage(&appimage) {
                    Ok(()) => {
                        app.exit(0);
                        return Ok(());
                    }
                    Err(e) => eprintln!("relaunch failed, restarting as is: {e}"),
                }
            }
            app.restart()
        }
        Err(e) => {
            // Keep the update so that the button can try again.
            let mut found = state.update.lock().unwrap_or_else(|e| e.into_inner());
            *found = Some(update);
            set_status(&app, UpdateStatus::Available { version });
            drop(found);
            Err(format!(
                "{}: {e}",
                crate::backend::text(&app, "Не удалось обновить Мостик", "Could not update Mostik")
            ))
        }
    }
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
    use serde_json::Value;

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
        assert!(
            endpoints
                .iter()
                .all(|e| e.as_str().is_some_and(|u| u.starts_with("https://")))
        );
    }
}
