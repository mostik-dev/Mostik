//! Sends desktop notifications directly over the freedesktop D-Bus API on Linux.
//!
//! The Tauri notification plugin does not expose the `image-path` and `desktop-entry` hints that
//! GNOME uses for sender avatars and per-app settings. One persistent connection sends `Notify`
//! calls with those hints, carries the same action payloads as the plugin, and receives
//! `ActionInvoked` / `NotificationClosed` on the same connection (some servers only signal the
//! connection that sent the notification).

use std::collections::HashMap;
use std::sync::OnceLock;

use futures_util::StreamExt;
use serde_json::{Map, Value};
use tauri::AppHandle;
use tokio::sync::mpsc::{self, UnboundedSender};

/// GNOME resolves `desktop-entry` by appending `.desktop`; the installed menu entry is
/// `Mostik.desktop` (the app's startup WM class is `mostik`). The name is used for the source
/// label when no app is resolved.
const APP_NAME: &str = "Mostik";
const DESKTOP_ENTRY: &str = "Mostik";

/// A notification to show on Linux.
pub(crate) struct Notice {
    pub title: String,
    pub body: String,
    /// App icon path, used as the fallback source icon.
    pub app_icon: Option<String>,
    /// Cached sender avatar path, sent as the `image-path` hint.
    pub image_path: Option<String>,
    /// Freedesktop sound name, sent as the `sound-name` hint.
    pub sound: Option<&'static str>,
    /// Payload delivered back to Mostik when the notification is activated.
    pub extra: Map<String, Value>,
}

static WORKER: OnceLock<UnboundedSender<Notice>> = OnceLock::new();

/// Queues a notification to the persistent Linux notification worker.
pub(crate) fn show(app: &AppHandle, notice: Notice) -> Result<(), String> {
    let sender = WORKER.get_or_init(|| spawn_worker(app.clone()));
    sender.send(notice).map_err(|e| e.to_string())
}

fn spawn_worker(app: AppHandle) -> UnboundedSender<Notice> {
    let (tx, mut rx) = mpsc::unbounded_channel::<Notice>();
    let spawned = std::thread::Builder::new()
        .name("mostik-notifications".into())
        .spawn(move || {
            zbus::block_on(async move {
                let connection = match zbus::Connection::session().await {
                    Ok(connection) => connection,
                    Err(e) => {
                        eprintln!("notifications: session bus: {e}");
                        return;
                    }
                };
                let rule = match zbus::MatchRule::builder()
                    .msg_type(zbus::message::Type::Signal)
                    .path("/org/freedesktop/Notifications")
                    .interface("org.freedesktop.Notifications")
                    .build()
                {
                    Ok(rule) => rule,
                    Err(e) => {
                        eprintln!("notifications: match rule: {e}");
                        return;
                    }
                };
                let mut signals = match zbus::MessageStream::for_match_rule(rule, &connection, None).await {
                    Ok(signals) => signals,
                    Err(e) => {
                        eprintln!("notifications: listening: {e}");
                        return;
                    }
                };
                let mut shown: HashMap<u32, Map<String, Value>> = HashMap::new();
                loop {
                    tokio::select! {
                        notice = rx.recv() => {
                            let Some(notice) = notice else { break };
                            match send(&connection, &notice).await {
                                Ok(id) => {
                                    shown.insert(id, notice.extra);
                                }
                                Err(e) => eprintln!("notification not shown: {e}"),
                            }
                        }
                        message = signals.next() => {
                            let Some(Ok(message)) = message else { break };
                            let header = message.header();
                            match header.member().map(|member| member.as_str()) {
                                Some("ActionInvoked") => {
                                    if let Ok((id, action)) = message.body().deserialize::<(u32, String)>()
                                        && action == "default"
                                        && let Some(extra) = shown.get(&id)
                                    {
                                        crate::notification_tapped(&app, "tap", extra);
                                    }
                                }
                                Some("NotificationClosed") => {
                                    if let Ok((id, _)) = message.body().deserialize::<(u32, u32)>() {
                                        shown.remove(&id);
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                }
            });
        });
    if let Err(e) = spawned {
        eprintln!("notifications: worker thread: {e}");
    }
    tx
}

async fn send(connection: &zbus::Connection, notice: &Notice) -> zbus::Result<u32> {
    let mut hints: HashMap<&str, zbus::Variant<'_>> = HashMap::new();
    hints.insert("desktop-entry", zbus::Variant::from(DESKTOP_ENTRY));
    if let Some(path) = notice.image_path.as_deref() {
        hints.insert("image-path", zbus::Variant::from(path));
    }
    if let Some(sound) = notice.sound {
        hints.insert("sound-name", zbus::Variant::from(sound));
    }
    let actions = vec!["default", ""];
    let reply = connection
        .call_method(
            Some("org.freedesktop.Notifications"),
            "/org/freedesktop/Notifications",
            Some("org.freedesktop.Notifications"),
            "Notify",
            &(
                APP_NAME,
                0u32,
                notice.app_icon.as_deref().unwrap_or(""),
                notice.title.as_str(),
                notice.body.as_str(),
                actions,
                hints,
                -1i32,
            ),
        )
        .await?;
    reply.body().deserialize::<u32>()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_entry_is_the_installed_desktop_file_stem() {
        assert_eq!(format!("{DESKTOP_ENTRY}.desktop"), "Mostik.desktop");
        assert_eq!(APP_NAME, "Mostik");
    }

    /// Manual check against a running desktop notification server.
    #[test]
    #[ignore = "needs a session bus and notification server"]
    fn sends_and_closes_a_notification() {
        zbus::block_on(async {
            let connection = zbus::Connection::session().await.unwrap();
            let notice = Notice {
                title: "Mostik".into(),
                body: "linux_notify test".into(),
                app_icon: None,
                image_path: None,
                sound: None,
                extra: Map::new(),
            };
            let id = send(&connection, &notice).await.unwrap();
            let _ = connection
                .call_method(
                    Some("org.freedesktop.Notifications"),
                    "/org/freedesktop/Notifications",
                    Some("org.freedesktop.Notifications"),
                    "CloseNotification",
                    &(id,),
                )
                .await
                .unwrap();
        });
    }
}
