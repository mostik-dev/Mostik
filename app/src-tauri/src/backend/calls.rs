//! Calls from a chat, like Slack huddles: starting or joining one, and the call window from the
//! sidebar.

use mostik_core::{ChatId, ChatKind, UserId};
use mostik_ipc::cmd::{self, Args, Out, StartCallArgs};
use mostik_yandex::convert;
use serde_json::{Value, json};
use tauri::{AppHandle, Manager};

use super::{AppState, live, rpc};
use crate::call;

/// A call from a chat, like a Slack huddle: the meeting bound to the chat (`create_meeting`) opens
/// in the call window (`call.rs`). In a direct chat it is a call to the person, as in the web
/// client: `create_personal_meeting` rings them. `meeting_id` is the meeting link itself. `label` is what the
/// window title and the sidebar show: `#dev` or the person's name. `url` is the link of a call
/// already going on in the chat: joining it needs no `create_meeting`.
#[tauri::command]
pub async fn start_call(app: AppHandle, args: Args<cmd::StartCall>) -> Result<Out<cmd::StartCall>, String> {
    let StartCallArgs {
        chat_id: ChatId(chat_id),
        label,
        url,
    } = args;
    open_call(&app, chat_id, label, url).await
}

/// See [`start_call`]. Joining a call that rings for the user answers it, but only once the call
/// can open: with another call open or no connection it goes on ringing, and the refusal comes
/// back, rather than stopping on every device for a call that never opens. A call window that
/// fails to start after that leaves the call answered.
pub(crate) async fn open_call(
    app: &AppHandle,
    chat_id: String,
    label: String,
    url: Option<String>,
) -> Result<(), String> {
    let ringing = url.clone();
    let state = app.state::<AppState>();
    let info = call::CallInfo {
        chat_id: Some(ChatId(chat_id.clone())),
        label,
    };
    // Runs only when no call is open: `create_meeting` announces the call in the chat. An open
    // call comes to the front even without a connection.
    let prepare = || async {
        let live = live(&state).await?;
        let peer = match convert::chat_kind(&chat_id, Some(&live.me), false) {
            ChatKind::Direct { peer } => Some(peer),
            _ => None,
        };
        if let Some(url) = url {
            // Free to open: the ringing stops now, not after the call window starts (seconds of
            // the ringtone after "Accept").
            crate::ring::accept(app, &url);
            // A call with a person ends for both when either leaves, as in the web client.
            let ends = peer.is_some().then(|| url.clone());
            return Ok(call::Prepared {
                url,
                jar: live.web.jar().clone(),
                ends,
            });
        }
        let Some(UserId(peer)) = peer else {
            let v = rpc(
                &live,
                "create_meeting",
                json!({ "chat_id": chat_id, "supported_features": [] }),
            )
            .await?;
            let id = v
                .pointer("/data/meeting_id")
                .and_then(Value::as_str)
                .ok_or("Telemost did not return the meeting link")?;
            return Ok(call::Prepared {
                url: convert::meeting_url(id),
                jar: live.web.jar().clone(),
                ends: None,
            });
        };
        // `create_meeting` in a direct chat opens a meeting the person never hears of.
        let v = rpc(
            &live,
            "create_personal_meeting",
            json!({ "call_type": "audio", "user_guid": peer, "supported_features": ["end_action"] }),
        )
        .await?;
        let id = v
            .pointer("/data/meeting_info/meeting_id")
            .and_then(Value::as_str)
            .ok_or("Telemost did not return the meeting link")?;
        Ok(call::Prepared {
            url: convert::meeting_url(id),
            jar: live.web.jar().clone(),
            ends: Some(id.to_owned()),
        })
    };
    let opened = call::open_chat_call(app, info, prepare).await;
    // The ringing stops as answered once the call can open (above), or if it was open already: a
    // failure (no connection, another call) leaves it ringing, its dialog saying why.
    if let (Ok(()), Some(url)) = (&opened, &ringing) {
        crate::ring::accept(app, url);
    }
    opened
}

/// The call window comes to the front (where the desktop lets an app raise its windows:
/// Windows and X11 do, Wayland compositors usually do not).
#[tauri::command]
pub async fn focus_call(app: AppHandle) -> Out<cmd::FocusCall> {
    call::focus(&app).await;
}

/// "Leave" in the sidebar call bar: the call window closes.
#[tauri::command]
pub fn leave_call(app: AppHandle) -> Out<cmd::LeaveCall> {
    call::close(&app);
}

/// The current call, for a UI that has just loaded.
#[tauri::command]
pub fn current_call(app: AppHandle) -> Out<cmd::CurrentCall> {
    call::info(&app)
}

/// "Invite" in the call window with no chat to add people to: the link of the call goes to the
/// clipboard from here, as the main window may not have the focus the page needs for it (#76).
/// Only the link of the call still open: one left since the click is not copied as if it were.
#[tauri::command]
pub async fn copy_call_link(app: AppHandle, args: Args<cmd::CopyCallLink>) -> Result<Out<cmd::CopyCallLink>, String> {
    if call::link(&app).as_deref() != Some(args.url.as_str()) {
        return Err("the call of this link is not open".into());
    }
    crate::clipboard::write_text(&app, &args.url).await
}

/// The user left a call with a person (`meeting_id`, see [`open_call`]): it ends for the other
/// side too, which otherwise goes on ringing or waits alone in the meeting. Supported by
/// `end_action` in `create_personal_meeting`, as the web client does on hanging up.
pub(crate) fn end_personal_meeting(app: &AppHandle, meeting_id: String) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let state = app.state::<AppState>();
        let Ok(live) = live(&state).await else { return };
        let params = json!({ "meeting_id": meeting_id, "action": "user" });
        if let Err(e) = rpc(&live, "end_personal_meeting", params).await {
            eprintln!("call: could not end the call with the person: {e}");
        }
    });
}
