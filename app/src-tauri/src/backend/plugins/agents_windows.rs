//! Where the bridges of agents reach the app on Windows: a named pipe of the user's alone (see `mcp::pipe`).

use std::io;
use std::sync::Mutex as StdMutex;
use std::time::Duration;

use tauri::{AppHandle, Manager};
use tokio::net::windows::named_pipe::NamedPipeServer;

use super::lock;
use crate::mcp::pipe;

/// How long the pipe is tried for: longer than a bridge may take to say what it is.
const TRY_AGAIN: Duration = Duration::from_millis(500);
const TRIES: u32 = 16;

pub(super) type Stream = NamedPipeServer;

/// The pipe, with the place the next bridge takes.
pub(super) struct Door {
    name: String,
    next: Option<NamedPipeServer>,
}

/// Whether the pipe is closed: its places go with the task that has them.
#[derive(Default)]
pub(super) struct Own {
    closed: bool,
}

impl Own {
    pub(super) fn is_closed(&self) -> bool {
        self.closed
    }

    pub(super) fn close(&mut self) {
        self.closed = true;
    }
}

/// Makes the pipe, unless it is closed already.
pub(super) async fn open(app: &AppHandle, own: &StdMutex<Own>) -> Result<Option<Door>, String> {
    let data = app.path().app_data_dir().map_err(|e| e.to_string())?;
    let name = pipe::name(&data);
    if lock(own).is_closed() {
        return Ok(None);
    }
    // The first one: no other has a pipe of the name, whose bridges would come to it. A place of the pipe
    // closed a moment ago may still be going.
    let mut tries = 0;
    let next = loop {
        match pipe::create(&name, true) {
            Ok(next) => break next,
            Err(e) if tries >= TRIES => return Err(format!("another program may have the pipe {name}: {e}")),
            Err(_) => {}
        }
        tries += 1;
        tokio::time::sleep(TRY_AGAIN).await;
        if lock(own).is_closed() {
            return Ok(None);
        }
    };
    Ok(Some(Door { name, next: Some(next) }))
}

impl Door {
    /// The next connection of a process of the user's, with its number; `None` for another's, or for one
    /// gone before it was connected. An error when no place for one can be made now.
    pub(super) async fn next(&mut self) -> io::Result<Option<(Stream, Option<i32>)>> {
        let stream = match self.next.take() {
            Some(place) => place,
            None => pipe::create(&self.name, false)?,
        };
        let connected = stream.connect().await;
        // The next bridge finds a place at once; else the next look makes one.
        self.next = pipe::create(&self.name, false).ok();
        if connected.is_err() {
            return Ok(None);
        }
        // Only the user's own processes: the pipe lets no others in, and this does not depend on it.
        let pid = pipe::client(&stream).filter(|pid| pipe::mine(*pid));
        Ok(pid.map(|pid| (stream, i32::try_from(pid).ok())))
    }
}
