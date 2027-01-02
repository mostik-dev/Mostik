//! The one thread that shows and closes notifications, in the order asked for.

use std::sync::{Mutex as StdMutex, PoisonError};

use tauri::AppHandle;
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

use super::Notice;
#[cfg(target_os = "linux")]
use super::linux as system;
#[cfg(target_os = "macos")]
use super::macos as system;
#[cfg(target_os = "windows")]
use super::windows as system;

/// Told whether the system showed a notification: for the example in the preferences.
pub(super) type Shown = tokio::sync::oneshot::Sender<Result<(), String>>;

pub(super) enum Request {
    /// With the sender's photo, a file. Takes the place of the notification its conversation has. `Shown`
    /// hears whether the system showed it.
    Show(Notice, Option<String>, Option<Shown>),
    /// The notification of this conversation, if there is one.
    Close(String),
}

static WORKER: StdMutex<Option<UnboundedSender<Request>>> = StdMutex::new(None);

pub(super) fn show(app: &AppHandle, notice: Notice, photo: Option<String>) -> Result<(), String> {
    queue(app, Request::Show(notice, photo, None))
}

/// Shows `notice` and waits for the system to say whether it did.
pub(super) async fn show_and_wait(app: &AppHandle, notice: Notice) -> Result<(), String> {
    let (shown, heard) = tokio::sync::oneshot::channel();
    queue(app, Request::Show(notice, None, Some(shown)))?;
    match tokio::time::timeout(std::time::Duration::from_secs(10), heard).await {
        Ok(Ok(result)) => result,
        Ok(Err(_)) => Err("the notification thread stopped".into()),
        Err(_) => Err("no answer".into()),
    }
}

fn queue(app: &AppHandle, request: Request) -> Result<(), String> {
    let mut slot = WORKER.lock().unwrap_or_else(PoisonError::into_inner);
    let request = match slot.as_ref() {
        Some(worker) => match worker.send(request) {
            Ok(()) => return Ok(()),
            // The worker stopped (for example, the session bus restarted): another one takes its place.
            Err(unsent) => unsent.0,
        },
        None => request,
    };
    let worker = start(app.clone()).map_err(|e| e.to_string())?;
    let sent = worker.send(request).map_err(|e| e.to_string());
    *slot = Some(worker);
    sent
}

pub(super) fn close(conversation: String) {
    let slot = WORKER.lock().unwrap_or_else(PoisonError::into_inner);
    // Without a worker there is nothing on show that it could close.
    if let Some(worker) = slot.as_ref() {
        let _ = worker.send(Request::Close(conversation));
    }
}

fn start(app: AppHandle) -> std::io::Result<UnboundedSender<Request>> {
    let (sender, requests) = unbounded_channel();
    std::thread::Builder::new()
        .name("notifications".into())
        .spawn(move || {
            if let Err(e) = system::run(&app, requests) {
                eprintln!("notifications: {e}");
            }
        })?;
    Ok(sender)
}
