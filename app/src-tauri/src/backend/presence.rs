//! Presence: people's availability and statuses, the user's own status, and the heartbeat that
//! keeps the user online.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::Ordering;
use std::time::Duration;

use mostik_core::UserId;
use mostik_ipc::cmd::{self, Args, GuidsArgs, Out, StatusArgs};
use mostik_yandex::wire::request_id;
use mostik_yandex::{clock, convert, identity};
use serde_json::{Value, json};
use tauri::{AppHandle, Manager};
use tokio::sync::Notify;
use tokio::time::Instant;

use super::{AppState, Live, live, push, push_as};
use crate::call;

async fn subscribe_body(live: &Live, extra: Value) -> Result<Value, String> {
    let sub = live
        .xiva
        .wait_subscription(Duration::from_secs(5))
        .await
        .ok_or("no Xiva subscription")?;
    let mut body = json!({
        "RequestId": request_id(),
        "ClientTransportId": { "XivaSubscriptionId": sub },
        "UserAgent": live.user_agent,
        "TtlMcs": 600_000_000u64,
    });
    if let (Some(b), Some(e)) = (body.as_object_mut(), extra.as_object()) {
        b.extend(e.clone());
    }
    Ok(body)
}

/// Presence and statuses of people. The subscription also enables pushes of their changes for 10 minutes:
/// all changes of the status, but of the heartbeats only the "active" ones (see [`start_heartbeat`]).
#[tauri::command]
pub async fn presence(
    state: tauri::State<'_, AppState>,
    args: Args<cmd::Presence>,
) -> Result<Out<cmd::Presence>, String> {
    let GuidsArgs { guids } = args;
    let live = live(&state).await?;
    let guids: Vec<String> = guids.into_iter().take(cmd::PRESENCE_MAX).map(|g| g.0).collect();
    let mut out: BTreeMap<String, mostik_core::PresenceInfo> = BTreeMap::new();
    // The people whose statuses did not come: without one a person would be shown with none set.
    let mut unknown: BTreeSet<String> = BTreeSet::new();
    // Once Telemost says there are too many requests, no more go: the page asks again after a while.
    let mut too_many = false;
    for chunk in guids.chunks(50) {
        if too_many {
            unknown.extend(chunk.iter().cloned());
            continue;
        }
        let body = subscribe_body(&live, json!({ "ToGuids": chunk, "MessageBodyTypes": [26] })).await?;
        match live.xiva.call("subscribe", &body, 20).await {
            Ok(v) if answered(&v) => {
                for p in convert::statuses_from_subscribe(&v) {
                    out.insert(p.user.0.clone(), p);
                }
            }
            // An error answer has no statuses: none of the people would be told as having none.
            Ok(v) => {
                too_many = refused_as_too_many(&v);
                eprintln!("presence: no statuses of {} people: {}", chunk.len(), refusal(&v));
                unknown.extend(chunk.iter().cloned());
            }
            Err(e) => {
                eprintln!("presence: no statuses of {} people: {e}", chunk.len());
                unknown.extend(chunk.iter().cloned());
            }
        }
    }
    // Their heartbeats are asked for all the same: they keep a person online.
    let mut heard = vec![];
    for chunk in guids.chunks(10) {
        if too_many {
            break;
        }
        let jobs = chunk.iter().map(|g| {
            let live = live.clone();
            let g = g.clone();
            async move {
                let body = subscribe_body(&live, json!({ "ToGuid": g, "MessageBodyType": 2 }))
                    .await
                    .ok()?;
                let v = live.xiva.call("subscribe", &body, 20).await.ok()?;
                // Of an error answer nothing is known, not that there has been no heartbeat.
                let told = answered(&v).then(|| (g, convert::heartbeat_from_subscribe(&v), clock::now_ms()));
                Some((told, refused_as_too_many(&v)))
            }
        });
        for (told, refused) in futures_util::future::join_all(jobs).await.into_iter().flatten() {
            heard.extend(told);
            too_many |= refused;
        }
    }
    if too_many {
        eprintln!(
            "presence: too many requests, {} of {} people heard",
            heard.len(),
            guids.len()
        );
    }
    Ok(cmd::PresenceAnswer {
        people: with_heartbeats(out, &unknown, heard.into_iter()),
        too_many,
    })
}

/// Whether Telemost refused a request as one of too many: `Status` 8.
fn refused_as_too_many(v: &Value) -> bool {
    v.get("Status").and_then(Value::as_u64) == Some(8)
}

/// Whether a `subscribe` answer is one: Telemost's time is in it, and no error status, as with
/// `{"Status": 8, "MessageInfo": {}, …}` for too many requests at once.
fn answered(v: &Value) -> bool {
    v.get("CurrentTime").and_then(Value::as_u64).is_some_and(|t| t > 0)
        && v.get("Status").is_none_or(|s| s.as_u64() == Some(0))
}

/// What an error answer says, for the log.
fn refusal(v: &Value) -> String {
    let status = v.get("Status").map_or_else(|| "none".to_owned(), Value::to_string);
    let details = v.get("Details").and_then(Value::as_str).unwrap_or_default();
    format!("status {status} {details}")
}

/// The statuses that came with the heartbeats `heard`: each with how long ago it was and when that was
/// told (local wall time, ms). The time of the heartbeat is reckoned then: the answer may wait for the
/// slowest of the requests, and a computer asleep meanwhile would make it look younger by an age alone.
/// A person whose heartbeat did not come is told as not known, to be asked about again; one of whom
/// nothing came is left out, which says the same.
fn with_heartbeats(
    mut out: BTreeMap<String, mostik_core::PresenceInfo>,
    unknown: &BTreeSet<String>,
    heard: impl Iterator<Item = (String, convert::Heartbeat, u64)>,
) -> Vec<mostik_core::PresenceInfo> {
    let mut known = BTreeSet::new();
    for (g, heartbeat, told) in heard {
        known.insert(g.clone());
        let p = out.entry(g.clone()).or_insert(mostik_core::PresenceInfo {
            status_unknown: unknown.contains(&g),
            heartbeat_unknown: false,
            status_at: None,
            user: UserId(g),
            heartbeat_ago_ms: None,
            heartbeat_at_ms: None,
            online_for_secs: None,
            heartbeat_hidden: false,
            availability: Default::default(),
            status: None,
        });
        match heartbeat {
            convert::Heartbeat::Seen {
                at_ms,
                ago_ms,
                online_for_secs,
            } => {
                p.heartbeat_ago_ms = Some(ago_ms);
                p.heartbeat_at_ms = Some(at_ms.min(told.saturating_sub(ago_ms)));
                p.online_for_secs = online_for_secs;
            }
            convert::Heartbeat::Hidden => p.heartbeat_hidden = true,
            convert::Heartbeat::Empty => {}
        }
    }
    for (g, p) in &mut out {
        p.heartbeat_unknown = !known.contains(g);
    }
    out.into_values().collect()
}

/// Own availability and status: `availability` 0–3, emoji and text (empty means no status),
/// `duration` is the number of seconds after which Telemost resets the status itself.
#[tauri::command]
pub async fn set_status(
    state: tauri::State<'_, AppState>,
    args: Args<cmd::SetStatus>,
) -> Result<Out<cmd::SetStatus>, String> {
    let StatusArgs {
        availability,
        emoji,
        text,
        duration,
    } = args;
    let live = live(&state).await?;
    // As the official web client does: "Do not disturb" also turns notifications off
    // (`NotificationMode` 1), on every device of the user.
    let dnd = availability == mostik_core::Availability::DoNotDisturb.code();
    let mut status = json!({ "Availability": availability, "NotificationMode": u64::from(dnd) });
    if !emoji.trim().is_empty() || !text.trim().is_empty() {
        status["CustomStatus"] = json!({ "Emoji": emoji.trim(), "Text": text.trim() });
    }
    if let Some(d) = duration.filter(|d| *d > 0) {
        status["Duration"] = json!(d);
    }
    // Telemost answers with the `status` bucket, which says whether notifications are paused.
    push(&live, json!({ "UserStatus": status })).await?;
    Ok(())
}

/// After a call: if Telemost still shows "In meeting" a few seconds after the window closed (the
/// page had no chance to say goodbye), take that status off. A status the user set stays.
pub fn clear_meeting_status_later(app: AppHandle) {
    // A call opened in the meantime, in the window or in the browser, has its own status.
    let opens = call::opens(&app);
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_secs(8)).await;
        if call::opens(&app) != opens || call::info(&app).is_some() {
            return;
        }
        let state = app.state::<AppState>();
        let Ok(live) = live(&state).await else { return };
        let me = std::slice::from_ref(&live.me.0);
        let Ok(body) = subscribe_body(&live, json!({ "ToGuids": me, "MessageBodyTypes": [26] })).await else {
            return;
        };
        let Ok(v) = live.xiva.call("subscribe", &body, 20).await else {
            return;
        };
        let Some(status) = convert::own_user_status(&v, &live.me).filter(|s| convert::is_meeting_status(s)) else {
            return;
        };
        let availability = status.get("Availability").and_then(Value::as_u64).unwrap_or(0);
        match push(&live, json!({ "UserStatus": { "Availability": availability } })).await {
            Ok(_) => eprintln!("call: cleared the meeting status left after the call"),
            Err(e) => eprintln!("call: could not clear the meeting status: {e}"),
        }
    });
}

/// How often Mostik says you are online, as the web client does (`heartbeat_send_interval_ms`):
/// there a person is online for a minute after the last one, so once a minute made them blink.
const HEARTBEAT_EVERY: Duration = Duration::from_secs(30);

/// How soon the heartbeat is tried again while there is no connection.
const HEARTBEAT_RETRY: Duration = Duration::from_secs(5);

/// Tells Telemost that you are online: "active" while the window is on the screen, focused or not,
/// otherwise (minimized, hidden to the tray) "background", as the web client tells them apart. Only the
/// "active" ones make a person online: a "background" one is neither pushed to other people nor told
/// when they ask (checked on 2026-12-28, #174), and only from a client Telemost knows, see
/// [`identity::heartbeat_user_agent`]. A window that gets the focus is told of at once, see [`window_focused`].
pub(super) fn start_heartbeat(app: &AppHandle) {
    let state = app.state::<AppState>();
    if state.heartbeat_running.swap(true, Ordering::SeqCst) {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        loop {
            let state = app.state::<AppState>();
            let (pause, online) = if let Ok(live) = live(&state).await {
                let on_screen = on_screen(&app);
                let ua = identity::heartbeat_user_agent(&live.user_agent);
                let heartbeat = json!({ "Heartbeat": { "Type": if on_screen { 2 } else { 1 } } });
                let sent = push_as(&live, &ua, heartbeat).await;
                if let Err(e) = &sent {
                    eprintln!("heartbeat: {e}");
                }
                (HEARTBEAT_EVERY, on_screen && sent.is_ok())
            } else {
                (HEARTBEAT_RETRY, false)
            };
            next_heartbeat(&state.window_focused, pause, online).await;
        }
    });
}

/// Whether the main window is on the screen. A focused one is, though it may still be known as minimized:
/// the focus can be told of before the end of the minimized state.
fn on_screen(app: &AppHandle) -> bool {
    app.get_webview_window("main").is_some_and(|w| {
        w.is_visible().unwrap_or(false) && (w.is_focused().unwrap_or(false) || !w.is_minimized().unwrap_or(false))
    })
}

/// The main window got the focus: if the last heartbeat did not make you online, the next one goes at once,
/// as the web client's does. Else a short visit from the tray would pass between two of them.
pub fn window_focused(app: &AppHandle) {
    app.state::<AppState>().window_focused.notify_one();
}

/// Waits for the time of the next heartbeat: `pause`, or less if the window gets the focus while the last
/// one did not make you `online`.
async fn next_heartbeat(focused: &Notify, pause: Duration, online: bool) {
    let at = Instant::now() + pause;
    while tokio::time::timeout_at(at, focused.notified()).await.is_ok() {
        if !online {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A heartbeat has the time it was when its age was told, however late the whole answer comes, a
    /// person whose status did not come keeps the one they have, and one whose heartbeat did not come is
    /// told as not known: no heartbeat (vera) is not one refused (gleb).
    #[test]
    fn heartbeats_are_timed_when_told_and_a_missing_status_is_unknown() {
        let status = mostik_core::PresenceInfo {
            user: UserId("anna".into()),
            heartbeat_ago_ms: None,
            heartbeat_at_ms: None,
            online_for_secs: None,
            heartbeat_hidden: false,
            availability: mostik_core::Availability::Away,
            status: None,
            status_unknown: false,
            heartbeat_unknown: false,
            status_at: None,
        };
        let gleb = mostik_core::PresenceInfo {
            user: UserId("gleb".into()),
            ..status.clone()
        };
        let out = BTreeMap::from([("anna".to_owned(), status.clone()), ("gleb".to_owned(), gleb)]);
        let unknown = BTreeSet::from(["boris".to_owned()]);
        let heard = [
            (
                "anna".to_owned(),
                convert::Heartbeat::Seen {
                    at_ms: 980_000,
                    ago_ms: 20_000,
                    online_for_secs: Some(90),
                },
                1_000_000,
            ),
            (
                "boris".to_owned(),
                convert::Heartbeat::Seen {
                    at_ms: 1_180_000,
                    ago_ms: 1_000,
                    online_for_secs: None,
                },
                1_180_000,
            ),
            ("vera".to_owned(), convert::Heartbeat::Empty, 1_180_000),
            ("hidden".to_owned(), convert::Heartbeat::Hidden, 1_180_000),
        ];
        let list = with_heartbeats(out, &unknown, heard.into_iter());
        let of = |id: &str| list.iter().find(|p| p.user.0 == id).unwrap();
        assert_eq!(
            of("anna"),
            &mostik_core::PresenceInfo {
                heartbeat_ago_ms: Some(20_000),
                heartbeat_at_ms: Some(980_000),
                online_for_secs: Some(90),
                ..status
            }
        );
        let boris = of("boris");
        assert_eq!((boris.heartbeat_at_ms, boris.status_unknown), (Some(1_179_000), true));
        let vera = of("vera");
        assert_eq!(
            (vera.heartbeat_at_ms, vera.status_unknown, vera.heartbeat_unknown),
            (None, false, false)
        );
        assert!(!vera.heartbeat_hidden);
        assert!(of("hidden").heartbeat_hidden && !of("hidden").heartbeat_unknown);
        let gleb = of("gleb");
        assert_eq!(
            (gleb.heartbeat_ago_ms, gleb.availability, gleb.heartbeat_unknown),
            (None, mostik_core::Availability::Away, true)
        );
        assert!(!of("anna").heartbeat_unknown && !boris.heartbeat_unknown);
    }

    /// The focus brings the next heartbeat forward only when the last one did not make you online: going
    /// from window to window sends no more of them.
    #[tokio::test(start_paused = true)]
    async fn the_focus_hastens_a_heartbeat_only_when_not_online() {
        let focused = Notify::new();
        for (focus, online, waits) in [
            (true, false, Duration::ZERO),
            (false, false, HEARTBEAT_EVERY),
            (true, true, HEARTBEAT_EVERY),
            (false, true, HEARTBEAT_EVERY),
        ] {
            if focus {
                focused.notify_one();
            }
            let from = Instant::now();
            next_heartbeat(&focused, HEARTBEAT_EVERY, online).await;
            let waited = from.elapsed();
            // The timer of tokio ticks in milliseconds.
            assert!(
                waited >= waits && waited < waits + Duration::from_millis(5),
                "focus {focus}, online {online}: {waited:?}"
            );
        }
    }

    /// An error answer to `subscribe` is no answer: its statuses and heartbeat are not known. One that
    /// has Telemost's time is, with no status or heartbeat in it.
    #[test]
    fn an_error_answer_tells_nothing() {
        assert!(!answered(&json!({"Status": 8, "MessageInfo": {}, "DebugInfo": {}})));
        assert!(!answered(&json!({"Status": 7, "CurrentTime": 5})));
        assert!(!answered(&json!({"Status": "8", "CurrentTime": 5})));
        assert!(!answered(&json!({"CurrentTime": null})));
        assert!(!answered(&json!({"RequestId": "r"})));
        assert!(answered(&json!({"CurrentTime": 5, "LastMessages": []})));
        assert!(answered(&json!({"CurrentTime": 5, "RequestId": "r"})));
        assert!(answered(&json!({"CurrentTime": 5, "Status": 0})));
        assert!(refused_as_too_many(&json!({"Status": 8, "MessageInfo": {}})));
        assert!(!refused_as_too_many(&json!({"Status": 7, "CurrentTime": 5})));
        assert!(!refused_as_too_many(&json!({"CurrentTime": 5})));
    }
}
