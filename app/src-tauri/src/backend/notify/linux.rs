//! Linux notifications over one shared session-bus connection and one signal listener.
//!
//! Every notification is shown through the same connection, and the listener dispatches clicks and
//! forgets closed notifications by the server-assigned id. There is no thread or connection per
//! active notification, unlike `notify-rust`'s blocking `wait_for_response`.

use std::collections::HashMap;

use futures_util::StreamExt;
use tauri::AppHandle;
use tokio::sync::mpsc::UnboundedReceiver;
use zbus::message::Type;
use zbus::{MatchRule, MessageStream, Variant};

use super::worker::Request;
use super::{Notice, notification_icon, system_plays};

const BUS_NAME: &str = "org.freedesktop.Notifications";
const OBJECT_PATH: &str = "/org/freedesktop/Notifications";
const INTERFACE: &str = "org.freedesktop.Notifications";

/// Why a notification closed, in `NotificationClosed`: its time on the screen was over.
const EXPIRED: u32 = 1;

/// A notification on show, and what a click on it opens.
struct Shown {
    conversation: String,
    extra: serde_json::Map<String, serde_json::Value>,
}

/// By the id the server gave.
type AllShown = HashMap<u32, Shown>;

/// Shows and closes the notifications asked for and hands on the clicks on them, until the session bus goes away.
pub(super) fn run(app: &AppHandle, requests: UnboundedReceiver<Request>) -> Result<(), String> {
    zbus::block_on(serve(app, requests)).map_err(|e| e.to_string())
}

async fn serve(app: &AppHandle, mut requests: UnboundedReceiver<Request>) -> zbus::Result<()> {
    let connection = zbus::Connection::session().await?;
    let mut signals = MessageStream::for_match_rule(signals()?, &connection, None).await?;
    let mut servers = MessageStream::for_match_rule(servers()?, &connection, None).await?;
    let icon = notification_icon(app).unwrap_or_else(default_icon);
    let mut shown = AllShown::new();
    loop {
        tokio::select! {
            // What has closed is known before the next one shows.
            biased;
            message = servers.next() => match message {
                Some(message) => on_server(&message?, &mut shown),
                None => return Ok(()),
            },
            message = signals.next() => match message {
                Some(message) => on_signal(&message?, &mut shown, |extra| crate::notification_tapped(app, extra)),
                None => return Ok(()),
            },
            request = requests.recv() => match request {
                Some(Request::Show(notice, photo, told)) => {
                    let result = show(&connection, &icon, notice, photo, &mut shown).await;
                    match told {
                        Some(told) => drop(told.send(result)),
                        None => {
                            if let Err(e) = result {
                                eprintln!("notification not shown: {e}");
                            }
                        }
                    }
                }
                Some(Request::Close(conversation)) => close(&connection, &conversation, &mut shown).await,
                None => return Ok(()),
            },
        }
    }
}

fn signals() -> zbus::Result<MatchRule<'static>> {
    let rule = MatchRule::builder().msg_type(Type::Signal);
    rule.path(OBJECT_PATH).interface(INTERFACE).build()
}

/// The notification server starts and stops.
fn servers() -> zbus::Result<MatchRule<'static>> {
    const BUS: &str = "org.freedesktop.DBus";
    let rule = MatchRule::builder().msg_type(Type::Signal).sender(BUS).interface(BUS);
    rule.member("NameOwnerChanged").arg(0, BUS_NAME).build()
}

/// The next server counts its ids from the start: those of the one before would be other programs' there.
fn on_server(message: &zbus::Message, shown: &mut AllShown) {
    if let Ok((_, before, _)) = message.body().deserialize::<(String, String, String)>()
        && !before.is_empty()
    {
        shown.clear();
    }
}

fn on_signal(
    message: &zbus::Message,
    shown: &mut AllShown,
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
            if let Some(Shown { extra, .. }) = shown.get(&server_id) {
                clicked(extra);
            }
        }
        Some("NotificationClosed") => {
            let Ok((server_id, reason)) = message.body().deserialize::<(u32, u32)>() else {
                return;
            };
            // Off the screen, but still in the history of some servers (Plasma before 6.4).
            if reason != EXPIRED {
                shown.remove(&server_id);
            }
        }
        _ => {}
    }
}

/// Shows `notice` and closes the notification its conversation had. Not by `replaces_id`: a server may then change the
/// old one where it is, and Plasma does not bring one back that has left the screen.
async fn show(
    connection: &zbus::Connection,
    icon: &str,
    notice: Notice,
    photo: Option<String>,
    shown: &mut AllShown,
) -> Result<(), String> {
    match notify(connection, icon, &notice, photo).await {
        Ok((server_id, own_sound)) => {
            close(connection, &notice.conversation, shown).await;
            let Notice {
                conversation,
                extra,
                sound,
                ..
            } = notice;
            shown.insert(server_id, Shown { conversation, extra });
            if own_sound {
                crate::sound::play(&sound);
            }
            Ok(())
        }
        Err(e) => Err(e.to_string()),
    }
}

async fn notify(
    connection: &zbus::Connection,
    icon: &str,
    notice: &Notice,
    photo: Option<String>,
) -> zbus::Result<(u32, bool)> {
    let named = system_plays(&notice.sound);
    let own_sound = named.is_none();
    let sound_name = named.filter(|_| crate::sound::due());
    let mut hints: HashMap<&'static str, Variant<'static>> = HashMap::new();
    hints.insert("desktop-entry", Variant::from("Mostik"));
    if let Some(name) = sound_name {
        hints.insert("sound-name", Variant::from(name));
    }
    if let Some(path) = photo {
        hints.insert("image-path", Variant::from(path));
    }
    // The freedesktop specification reports a click on the body as the `default` action.
    let actions = ["default", ""];
    let args = (
        "Mostik",
        0u32,
        icon,
        notice.title.as_str(),
        notice.body.as_str(),
        &actions[..],
        &hints,
        -1i32,
    );
    let reply = connection
        .call_method(Some(BUS_NAME), OBJECT_PATH, Some(INTERFACE), "Notify", &args)
        .await?;
    let server_id = reply.body().deserialize::<u32>()?;
    Ok((server_id, own_sound))
}

/// Closes the notification of `conversation`, if there is one.
async fn close(connection: &zbus::Connection, conversation: &str, shown: &mut AllShown) {
    let of = shown.iter().find(|(_, s)| s.conversation == conversation);
    let Some(server_id) = of.map(|(id, _)| *id) else {
        return;
    };
    shown.remove(&server_id);
    // An error when it is gone already.
    let _ = connection
        .call_method(
            Some(BUS_NAME),
            OBJECT_PATH,
            Some(INTERFACE),
            "CloseNotification",
            &server_id,
        )
        .await;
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
    use std::os::unix::net::UnixStream;
    use std::sync::{Arc, Mutex};

    use super::*;

    #[test]
    fn signal_rule_listens_to_the_notification_server() {
        let rule = signals().unwrap();
        assert_eq!(rule.msg_type(), Some(Type::Signal));
        assert_eq!(rule.interface().map(|i| i.as_str()), Some(INTERFACE));
        assert!(rule.path_spec().is_some());
    }

    fn signal(member: &str) -> zbus::message::Builder<'_> {
        zbus::Message::signal(OBJECT_PATH, INTERFACE, member)
    }

    fn extra(ts: u64) -> serde_json::Map<String, serde_json::Value> {
        let extra = serde_json::json!({ "chat": "c", "ts": ts });
        extra.as_object().unwrap().clone()
    }

    fn one(server_id: u32) -> AllShown {
        let conversation = "chat:c".to_owned();
        let extra = extra(42);
        AllShown::from([(server_id, Shown { conversation, extra })])
    }

    #[test]
    fn a_click_and_a_close_act_on_the_right_notification() {
        let mut shown = one(7);

        let click = signal("ActionInvoked").build(&(7u32, "default")).unwrap();
        let mut tapped = Vec::new();
        on_signal(&click, &mut shown, |extra| tapped.push(extra.clone()));
        assert_eq!(tapped, [extra(42)]);

        let other = signal("ActionInvoked").build(&(7u32, "other")).unwrap();
        on_signal(&other, &mut shown, |_| panic!("another action must not open the chat"));
        let unknown = signal("ActionInvoked").build(&(99u32, "default")).unwrap();
        on_signal(&unknown, &mut shown, |_| panic!("an unknown id must not open anything"));
        assert!(shown.contains_key(&7));

        let closed = signal("NotificationClosed").build(&(7u32, 2u32)).unwrap();
        on_signal(&closed, &mut shown, |_| panic!("closing is not a click"));
        assert!(!shown.contains_key(&7));
    }

    /// It may still be in the history, and goes from there once read.
    #[test]
    fn a_notification_off_the_screen_is_remembered() {
        let mut shown = one(7);
        let expired = signal("NotificationClosed").build(&(7u32, EXPIRED)).unwrap();
        on_signal(&expired, &mut shown, |_| panic!("closing is not a click"));
        assert!(shown.contains_key(&7));
    }

    #[test]
    fn the_ids_of_a_server_end_with_it() {
        let changed = |before: &str, after: &str| {
            zbus::Message::signal("/org/freedesktop/DBus", "org.freedesktop.DBus", "NameOwnerChanged")
                .build(&(BUS_NAME, before, after))
                .unwrap()
        };
        let mut shown = one(7);
        // Started for the first notification, which it has shown by now.
        on_server(&changed("", ":1.5"), &mut shown);
        assert!(shown.contains_key(&7));
        on_server(&changed(":1.5", ""), &mut shown);
        assert!(shown.is_empty());
    }

    /// A notification server that says what it was asked for, with the number of notifications shown.
    #[derive(Clone, Default)]
    struct Server(Arc<Mutex<(Vec<String>, u32)>>);

    #[zbus::interface(name = "org.freedesktop.Notifications")]
    impl Server {
        #[expect(clippy::too_many_arguments, reason = "as the specification has it")]
        fn notify(
            &self,
            _app: String,
            replaces: u32,
            _icon: String,
            _title: String,
            body: String,
            _actions: Vec<String>,
            _hints: HashMap<String, zbus::OwnedVariant>,
            _timeout: i32,
        ) -> u32 {
            let (asked, last) = &mut *self.0.lock().unwrap();
            *last += 1;
            asked.push(format!("show {last} {body}, replaces {replaces}"));
            *last
        }

        fn close_notification(&self, id: u32) {
            self.0.lock().unwrap().0.push(format!("close {id}"));
        }
    }

    #[test]
    fn a_conversation_has_one_notification_until_it_is_read() {
        let notice = |conversation: &str, body: &str, ts| Notice {
            title: "Anna".into(),
            body: body.into(),
            sound: "none".into(),
            extra: extra(ts),
            conversation: conversation.into(),
        };
        let server = Server::default();
        let asked = || std::mem::take(&mut server.0.lock().unwrap().0);
        zbus::block_on(async {
            let (here, there) = UnixStream::pair().unwrap();
            let guid = zbus::Guid::generate();
            let serving = zbus::connection::Builder::unix_stream(there)
                .server(guid)
                .p2p()
                .serve_at(OBJECT_PATH, server.clone())
                .build();
            let asking = zbus::connection::Builder::unix_stream(here).p2p().build();
            let (serving, asking) = futures_util::future::join(serving, asking).await;
            let (_serving, asking) = (serving.unwrap(), asking.unwrap());

            let mut shown = AllShown::new();
            show(&asking, "", notice("chat:a", "one", 1), None, &mut shown)
                .await
                .unwrap();
            show(&asking, "", notice("chat:b", "other", 2), None, &mut shown)
                .await
                .unwrap();
            assert_eq!(asked(), ["show 1 one, replaces 0", "show 2 other, replaces 0"]);
            show(&asking, "", notice("chat:a", "two", 3), None, &mut shown)
                .await
                .unwrap();
            assert_eq!(asked(), ["show 3 two, replaces 0", "close 1"]);
            assert_eq!(shown.len(), 2);
            assert_eq!(shown[&3].extra, extra(3));

            close(&asking, "chat:a", &mut shown).await;
            close(&asking, "chat:a", &mut shown).await;
            assert_eq!(asked(), ["close 3"]);
            assert!(shown.contains_key(&2));
        });
    }
}
