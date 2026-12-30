//! Linux notifications over one shared session-bus connection and one signal listener.
//!
//! Every notification is shown through the same connection, and the listener dispatches clicks and
//! forgets closed notifications by the server-assigned id. There is no thread or connection per
//! active notification, unlike `notify-rust`'s blocking `wait_for_response`.

use std::collections::HashMap;
use std::sync::Mutex as StdMutex;

use futures_util::StreamExt;
use mostik_core::Timestamp;
use tauri::AppHandle;
use zbus::Variant;

use super::{PendingNotice, system_plays};

const BUS_NAME: &str = "org.freedesktop.Notifications";
const OBJECT_PATH: &str = "/org/freedesktop/Notifications";
const INTERFACE: &str = "org.freedesktop.Notifications";

struct Show {
    title: String,
    body: String,
    app_icon: Option<String>,
    image_path: Option<String>,
    sound: String,
    extra: serde_json::Map<String, serde_json::Value>,
    key: String,
    marker: Option<(Timestamp, u64)>,
}

enum Request {
    Show(Show),
    Dismiss { key: String, marker: (Timestamp, u64) },
}

struct Active {
    server_id: u32,
    marker: Option<(Timestamp, u64)>,
}

static CHANNEL: StdMutex<Option<tokio::sync::mpsc::UnboundedSender<Request>>> = StdMutex::new(None);

/// Shows a notification with the sound `id` of the preferences, downloading the avatar already
/// done. The notification request is handled by the one worker of the process.
pub(super) fn show(app: &AppHandle, notice: PendingNotice, image_path: Option<String>) {
    let PendingNotice {
        title,
        body,
        app_icon,
        avatar: _,
        sound,
        extra,
        key,
        marker,
    } = notice;
    send(
        Some(app),
        Request::Show(Show {
            title,
            body,
            app_icon,
            image_path,
            sound,
            extra,
            key,
            marker,
        }),
    );
}

/// Closes the Linux notification of `key` if the shown message is not newer than the read marker.
pub(super) fn dismiss(key: String, ts: Timestamp, seq: u64) {
    send(None, Request::Dismiss { key, marker: (ts, seq) });
}

fn send(app: Option<&AppHandle>, request: Request) {
    let mut slot = CHANNEL.lock().unwrap_or_else(|e| e.into_inner());
    if slot.is_none() {
        let Some(app) = app else { return };
        *slot = start(app.clone());
    }
    let Some(sender) = slot.clone() else {
        eprintln!("notifications: could not start the Linux notification worker");
        return;
    };
    if let Err(error) = sender.send(request) {
        // The previous worker stopped (for example, the session bus restarted). Start another
        // one and try this notification once more.
        *slot = match app {
            Some(app) => start(app.clone()),
            None => None,
        };
        if let Some(sender) = slot.as_ref() {
            if sender.send(error.0).is_err() {
                eprintln!("notifications: could not send the notification");
            }
        } else if app.is_some() {
            eprintln!("notifications: could not start the Linux notification worker");
        }
    }
}

fn start(app: AppHandle) -> Option<tokio::sync::mpsc::UnboundedSender<Request>> {
    let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel::<Request>();
    let spawned = std::thread::Builder::new()
        .name("notifications-linux".into())
        .spawn(move || {
            let result = zbus::block_on(async move {
                let connection = zbus::Connection::session().await?;
                let rule = zbus::MatchRule::builder()
                    .msg_type(zbus::message::Type::Signal)
                    .path(OBJECT_PATH)
                    .interface(INTERFACE)
                    .build()?;
                let mut signals = zbus::MessageStream::for_match_rule(rule, &connection, None).await?;
                let mut shown: HashMap<u32, serde_json::Map<String, serde_json::Value>> = HashMap::new();
                let mut active: HashMap<String, Active> = HashMap::new();
                loop {
                    tokio::select! {
                        message = signals.next() => {
                            match message {
                                Some(Ok(message)) => on_signal(&message, &mut shown, &mut active, |extra| {
                                    crate::notification_tapped(&app, extra);
                                }),
                                Some(Err(e)) => {
                                    eprintln!("notifications: {e}");
                                    break;
                                }
                                None => break,
                            }
                        }
                        request = receiver.recv() => {
                            let Some(request) = request else { break };
                            handle_request(&connection, request, &mut shown, &mut active).await;
                        }
                    }
                }
                Ok::<(), zbus::Error>(())
            });
            if let Err(e) = result {
                eprintln!("notifications: {e}");
            }
        });
    match spawned {
        Ok(_) => Some(sender),
        Err(e) => {
            eprintln!("notifications: {e}");
            None
        }
    }
}

fn on_signal(
    message: &zbus::Message,
    shown: &mut HashMap<u32, serde_json::Map<String, serde_json::Value>>,
    active: &mut HashMap<String, Active>,
    mut clicked: impl FnMut(&serde_json::Map<String, serde_json::Value>),
) {
    let header = message.header();
    match header.member().map(|member| member.as_str()) {
        Some("ActionInvoked") => {
            let Ok((server_id, action)) = message.body().deserialize::<(u32, String)>() else {
                return;
            };
            if action != "default" {
                return;
            }
            if let Some(extra) = shown.get(&server_id) {
                clicked(extra);
            }
        }
        Some("NotificationClosed") => {
            let Ok((server_id, _reason)) = message.body().deserialize::<(u32, u32)>() else {
                return;
            };
            shown.remove(&server_id);
            active.retain(|_, notice| notice.server_id != server_id);
        }
        _ => {}
    }
}

async fn handle_request(
    connection: &zbus::Connection,
    request: Request,
    shown: &mut HashMap<u32, serde_json::Map<String, serde_json::Value>>,
    active: &mut HashMap<String, Active>,
) {
    match request {
        Request::Show(show) => match notify(connection, &show).await {
            Ok((server_id, own_sound)) => {
                let Show {
                    sound,
                    extra,
                    key,
                    marker,
                    ..
                } = show;
                shown.insert(server_id, extra);
                active.insert(key, Active { server_id, marker });
                if own_sound {
                    crate::sound::play(&sound);
                }
            }
            Err(e) => eprintln!("notification not shown: {e}"),
        },
        Request::Dismiss { key, marker } => {
            let Some(shown_notice) = active.get(&key) else {
                return;
            };
            let Some(shown_marker) = shown_notice.marker else {
                return;
            };
            if !covers(marker, shown_marker) {
                return;
            }
            let server_id = shown_notice.server_id;
            active.remove(&key);
            shown.remove(&server_id);
            if let Err(e) = close(connection, server_id).await {
                eprintln!("notification: could not close {server_id}: {e}");
            }
        }
    }
}

/// Whether a read marker at `(mark_ts, mark_seq)` covers the message at `(ts, seq)`. As with
/// the UI's read marker, a marker without a sequence number reads the whole chat.
fn covers((mark_ts, mark_seq): (Timestamp, u64), (ts, seq): (Timestamp, u64)) -> bool {
    if mark_seq == 0 {
        return true;
    }
    let seq_ok = seq == 0 || seq <= mark_seq;
    let ts_ok = mark_ts == 0 || ts <= mark_ts;
    seq_ok && ts_ok
}

async fn notify(connection: &zbus::Connection, show: &Show) -> zbus::Result<(u32, bool)> {
    let named = system_plays(&show.sound);
    let own_sound = named.is_none();
    let sound_name = named.filter(|_| crate::sound::due());
    let mut hints: HashMap<&'static str, Variant<'static>> = HashMap::new();
    hints.insert("desktop-entry", Variant::from("Mostik"));
    if let Some(name) = sound_name {
        hints.insert("sound-name", Variant::from(name));
    }
    if let Some(path) = &show.image_path {
        hints.insert("image-path", Variant::from(path.clone()));
    }
    let app_icon = show.app_icon.clone().unwrap_or_else(default_icon);
    // The freedesktop specification reports a click on the body as the `default` action.
    let actions = vec!["default".to_owned(), String::new()];
    let reply = connection
        .call_method(
            Some(BUS_NAME),
            OBJECT_PATH,
            Some(INTERFACE),
            "Notify",
            &(
                "Mostik",
                0u32,
                app_icon.as_str(),
                show.title.as_str(),
                show.body.as_str(),
                &actions,
                &hints,
                -1i32,
            ),
        )
        .await?;
    let server_id = reply.body().deserialize::<u32>()?;
    Ok((server_id, own_sound))
}

async fn close(connection: &zbus::Connection, server_id: u32) -> zbus::Result<()> {
    connection
        .call_method(
            Some(BUS_NAME),
            OBJECT_PATH,
            Some(INTERFACE),
            "CloseNotification",
            &server_id,
        )
        .await?;
    Ok(())
}

/// What `notify-rust`'s `auto_icon` does when no icon path is given.
fn default_icon() -> String {
    std::env::current_exe()
        .ok()
        .and_then(|path| path.file_name().map(|name| name.to_string_lossy().into_owned()))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signal_rule_listens_to_the_notification_server() {
        let rule = zbus::MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .path(OBJECT_PATH)
            .interface(INTERFACE)
            .build()
            .unwrap();
        assert_eq!(rule.msg_type(), Some(zbus::message::Type::Signal));
        assert_eq!(rule.interface().map(|i| i.as_str()), Some(INTERFACE));
        assert!(rule.path_spec().is_some());
    }

    fn signal(member: &str) -> zbus::message::Builder<'_> {
        zbus::Message::signal(OBJECT_PATH, INTERFACE, member)
    }

    #[test]
    fn a_click_and_a_close_act_on_the_right_notification() {
        let mut shown = HashMap::new();
        let mut active = HashMap::new();
        let extra = serde_json::json!({ "chat": "c", "ts": 42 })
            .as_object()
            .unwrap()
            .clone();
        shown.insert(7, extra.clone());
        active.insert(
            "chat:c".into(),
            Active {
                server_id: 7,
                marker: None,
            },
        );

        let click = signal("ActionInvoked").build(&(7u32, "default")).unwrap();
        let mut tapped = Vec::new();
        on_signal(&click, &mut shown, &mut active, |extra| tapped.push(extra.clone()));
        assert_eq!(tapped, [extra]);

        let other = signal("ActionInvoked").build(&(7u32, "other")).unwrap();
        on_signal(&other, &mut shown, &mut active, |_| {
            panic!("another action must not open the chat")
        });
        let unknown = signal("ActionInvoked").build(&(99u32, "default")).unwrap();
        on_signal(&unknown, &mut shown, &mut active, |_| {
            panic!("an unknown id must not open anything")
        });
        assert!(shown.contains_key(&7));

        let closed = signal("NotificationClosed").build(&(7u32, 2u32)).unwrap();
        on_signal(&closed, &mut shown, &mut active, |_| panic!("closing is not a click"));
        assert!(!shown.contains_key(&7));
        assert!(active.is_empty());
    }

    #[test]
    fn read_markers_cover_only_up_to_the_marker() {
        assert!(covers((0, 0), (100, 5)));
        assert!(covers((90, 0), (100, 5)));
        assert!(!covers((90, 4), (100, 5)));
        assert!(covers((100, 5), (100, 5)));
        assert!(!covers((0, 4), (100, 5)));
        assert!(covers((100, 5), (100, 0)));
    }
}
