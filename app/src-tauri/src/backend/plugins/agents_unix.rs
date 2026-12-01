//! Where the bridges of agents reach the app on Linux and macOS: a socket in a directory of the user's alone.

use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Mutex as StdMutex;
use std::time::Duration;

use tauri::{AppHandle, Manager};
use tokio::net::{UnixListener, UnixStream};

use super::lock;
use crate::mcp::wire;

/// How long a socket found in place may take to answer.
const PROBE_WAIT: Duration = Duration::from_secs(2);

pub(super) type Stream = UnixStream;

pub(super) struct Door(UnixListener);

/// The socket made, and its inode: removed only while it is still ours. Closed, none is left that was
/// being made.
#[derive(Default)]
pub(super) struct Own {
    closed: bool,
    made: Option<(PathBuf, u64)>,
}

impl Own {
    pub(super) fn is_closed(&self) -> bool {
        self.closed
    }

    pub(super) fn close(&mut self) {
        self.closed = true;
        if let Some((path, ino)) = self.made.take()
            && std::fs::symlink_metadata(&path).is_ok_and(|m| m.ino() == ino)
        {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Makes the socket, unless it is closed already.
pub(super) async fn open(app: &AppHandle, own: &StdMutex<Own>) -> Result<Option<Door>, String> {
    let path = bind(app).await?;
    Ok(listen(&path, own)?.map(Door))
}

impl Door {
    /// The next connection of a process of the user's, with its number; `None` for another's. An error
    /// when there is none now.
    pub(super) async fn next(&mut self) -> std::io::Result<Option<(Stream, Option<i32>)>> {
        let (stream, _) = self.0.accept().await?;
        // Only the user's own processes: the directory lets no others in, and this does not depend on it.
        Ok(match stream.peer_cred() {
            Ok(peer) if peer.uid() == uid() => {
                let pid = peer.pid();
                Some((stream, pid))
            }
            _ => None,
        })
    }
}

/// Where to make the socket: in a directory of the user's alone. What is in its place goes only
/// when it is a socket of the user's that no one answers on.
async fn bind(app: &AppHandle) -> Result<PathBuf, String> {
    let data = app.path().app_data_dir().map_err(|e| e.to_string())?;
    let path = wire::socket_paths(&data)
        .into_iter()
        .find(|p| p.parent().is_some_and(private))
        .ok_or("no directory of the user's own for it, or its path is too long")?;
    if let Ok(meta) = std::fs::symlink_metadata(&path) {
        if !meta.file_type().is_socket() || meta.uid() != uid() {
            return Err(format!("{} is not a socket of this user", path.display()));
        }
        // Not waited for without end: whatever listens there may take no connections.
        let probe = tokio::time::timeout(PROBE_WAIT, UnixStream::connect(&path)).await;
        let dead = |e: &std::io::Error| {
            matches!(
                e.kind(),
                std::io::ErrorKind::ConnectionRefused | std::io::ErrorKind::NotFound
            )
        };
        if !matches!(&probe, Ok(Err(e)) if dead(e)) {
            return Err(format!("another Mostik answers on {}", path.display()));
        }
        match std::fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                return Err(format!("{}: {e}", path.display()));
            }
            _ => {}
        }
    }
    Ok(path)
}

/// Makes the socket, unless it is closed already.
fn listen(path: &Path, own: &StdMutex<Own>) -> Result<Option<UnixListener>, String> {
    let mut own = lock(own);
    if own.closed {
        return Ok(None);
    }
    let listener = UnixListener::bind(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let ino = std::fs::symlink_metadata(path).map_err(|e| e.to_string())?.ino();
    own.made = Some((path.to_owned(), ino));
    // The directory lets no one else in; this is for the socket by itself.
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).map_err(|e| e.to_string())?;
    Ok(Some(listener))
}

/// Whether `dir` is, or was made, a real directory only the user can enter.
fn private(dir: &Path) -> bool {
    use std::os::unix::fs::DirBuilderExt;
    let _ = std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir);
    std::fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir() && m.uid() == uid() && m.permissions().mode() & 0o077 == 0)
}

fn uid() -> u32 {
    // SAFETY: a plain call without arguments.
    unsafe { libc::geteuid() }
}
