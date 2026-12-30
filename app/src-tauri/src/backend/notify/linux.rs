//! Linux notifications over one shared session-bus connection and one signal listener.
//!
//! Every notification is shown through the same connection, and the listener dispatches clicks and
//! forgets closed notifications by the server-assigned id. There is no thread or connection per
//! active notification, unlike `notify-rust`'s blocking `wait_for_response`.

use std::collections::HashMap;
use std::sync::Mutex as StdMutex;

use futures_util::StreamExt;
use tauri::AppHandle;
use zbus::Variant;

use super::{PendingNotice, system_plays};

const BUS_NAME: &str = "org.freedesktop.Notifications";
const OBJECT_PATH: &str = "/org/freedesktop/Notifications";
const INTERFACE: &str = "org.freedesktop.Notifications";

struct Request {
    title: String,
    body: String,
    app_icon: Option<String>,
    image_path: Option<String>,
    sound: String,
    extra: serde_json::Map<String, serde_json::Value>,
    key: String,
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
    } = notice;
    let request = Request {
        title,
        body,
        app_icon,
        image_path,
        sound,
        extra,
        key,
    };
    let mut slot = CHANNEL.lock().unwrap_or_else(|e| e.into_inner());
    if slot.is_none() {
        *slot = start(app.clone());
    }
    let Some(sender) = slot.clone() else {
        eprintln!("notifications: could not start the Linux notification worker");
        return;
    };
    if let Err(error) = sender.send(request) {
        // The previous worker stopped (for example, the session bus restarted). Start another
        // one and try this notification once more.
        *slot = start(app.clone());
        if let Some(sender) = slot.as_ref() {
            if sender.send(error.0).is_err() {
                eprintln!("notifications: could not send the notification");
            }
        } else {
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
                let mut by_key: HashMap<String, u32> = HashMap::new();
                loop {
                    tokio::select! {
                        message = signals.next() => {
                            match message {
                                Some(Ok(message)) => on_signal(&message, &mut shown, &mut by_key, |extra| {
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
                            send_request(&connection, request, &mut shown, &mut by_key).await;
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
    by_key: &mut HashMap<String, u32>,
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
            by_key.retain(|_, id| *id != server_id);
        }
        _ => {}
    }
}

async fn send_request(
    connection: &zbus::Connection,
    request: Request,
    shown: &mut HashMap<u32, serde_json::Map<String, serde_json::Value>>,
    by_key: &mut HashMap<String, u32>,
) {
    let previous = by_key.get(&request.key).copied();
    match notify(connection, &request, previous.unwrap_or(0)).await {
        Ok((server_id, own_sound)) => {
            let Request { sound, extra, key, .. } = request;
            if let Some(old) = previous.filter(|&old| old != server_id) {
                if let Err(e) = close(connection, old).await {
                    eprintln!("notification: could not close {old}: {e}");
                }
                shown.remove(&old);
            }
            by_key.insert(key, server_id);
            shown.insert(server_id, extra);
            if own_sound {
                crate::sound::play(&sound);
            }
        }
        Err(e) => eprintln!("notification not shown: {e}"),
    }
}

async fn notify(connection: &zbus::Connection, request: &Request, replaces_id: u32) -> zbus::Result<(u32, bool)> {
    let named = system_plays(&request.sound);
    let own_sound = named.is_none();
    let sound_name = named.filter(|_| crate::sound::due());
    let mut hints: HashMap<&'static str, Variant<'static>> = HashMap::new();
    hints.insert("desktop-entry", Variant::from("Mostik"));
    if let Some(name) = sound_name {
        hints.insert("sound-name", Variant::from(name));
    }
    if let Some(path) = &request.image_path {
        hints.insert("image-path", Variant::from(path.clone()));
    }
    let app_icon = request.app_icon.clone().unwrap_or_else(default_icon);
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
                replaces_id,
                app_icon.as_str(),
                request.title.as_str(),
                request.body.as_str(),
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
        let mut by_key = HashMap::new();
        let extra = serde_json::json!({ "chat": "c", "ts": 42 })
            .as_object()
            .unwrap()
            .clone();
        shown.insert(7, extra.clone());
        by_key.insert("chat:c".to_owned(), 7);

        let click = signal("ActionInvoked").build(&(7u32, "default")).unwrap();
        let mut tapped = Vec::new();
        on_signal(&click, &mut shown, &mut by_key, |extra| tapped.push(extra.clone()));
        assert_eq!(tapped, [extra]);

        let other = signal("ActionInvoked").build(&(7u32, "other")).unwrap();
        on_signal(&other, &mut shown, &mut by_key, |_| {
            panic!("another action must not open the chat")
        });
        let unknown = signal("ActionInvoked").build(&(99u32, "default")).unwrap();
        on_signal(&unknown, &mut shown, &mut by_key, |_| {
            panic!("an unknown id must not open anything")
        });
        assert!(shown.contains_key(&7));

        let closed = signal("NotificationClosed").build(&(7u32, 2u32)).unwrap();
        on_signal(&closed, &mut shown, &mut by_key, |_| panic!("closing is not a click"));
        assert!(!shown.contains_key(&7));
        assert!(!by_key.contains_key("chat:c"));
    }
}
