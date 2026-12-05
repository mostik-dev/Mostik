//! What the bridge an agent starts and the running Mostik say to each other: a line of JSON each
//! way. Nothing here is MCP; the bridge alone speaks that.

#[cfg(unix)]
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use tokio::io::{AsyncBufRead, AsyncBufReadExt};

/// Raised by a change the other side could not read: the bridge may be of an older Mostik.
pub const VERSION: u32 = 1;

/// The longest lines: the first one of a bridge, a request of it (the arguments of a call), and an
/// answer (a tool's text, the list of all tools).
pub const MAX_HELLO: usize = 4 * 1024;
pub const MAX_REQUEST: usize = 512 * 1024;
pub const MAX_ANSWER: usize = 8 * 1024 * 1024;

/// The app's identifier, and where the running Mostik is: shared with runners of agents.
#[cfg(unix)]
pub use mostik_plugin_api::runner::places::socket_paths;
pub use mostik_plugin_api::runner::places::{IDENTIFIER, data_dir};

/// From the bridge.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Request {
    pub id: u64,
    #[serde(flatten)]
    pub op: Op,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Op {
    /// First: the version, and what the agent calls itself.
    Hello { version: u32, client: String },
    /// The tools and prompts there are.
    List,
    /// Calls a tool.
    Call {
        tool: String,
        arguments: Map<String, Value>,
    },
    /// The text of a prompt.
    Prompt {
        name: String,
        arguments: Map<String, Value>,
    },
    /// The agent gave up on request `request`. Not answered.
    Cancel { request: u64 },
}

/// From Mostik.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Response {
    Done {
        id: u64,
        value: Value,
    },
    /// The agent gets `why` as the answer of its tool.
    Failed {
        id: u64,
        why: String,
    },
    /// The tools may be others now.
    Changed,
}

/// `message` as a line.
pub fn line(message: &impl Serialize) -> Vec<u8> {
    let mut bytes = serde_json::to_vec(message).unwrap_or_default();
    bytes.push(b'\n');
    bytes
}

/// The next line, `None` at the end; an error for one longer than `most`. Not to be dropped half-way:
/// what it read of a line goes with it.
pub async fn read_line(from: &mut (impl AsyncBufRead + Unpin), most: usize) -> std::io::Result<Option<String>> {
    let mut line = Vec::new();
    loop {
        let got = from.fill_buf().await?;
        if got.is_empty() {
            return Ok(None);
        }
        let end = got.iter().position(|&b| b == b'\n');
        let take = end.map_or(got.len(), |e| e + 1);
        if line.len() + take > most {
            return Err(std::io::Error::other("a line too long"));
        }
        line.extend_from_slice(&got[..take]);
        from.consume(take);
        if end.is_some() {
            line.pop();
            return String::from_utf8(line).map(Some).map_err(std::io::Error::other);
        }
    }
}

/// The variables (`NAME=value`) that say where the data and the socket of this Mostik are, when a
/// bridge started without them would look elsewhere: some agents (Cursor) give what they start no
/// more of the environment than `HOME` and `PATH`. On Windows the data are always in the same place.
#[cfg(windows)]
pub fn named_places() -> Vec<String> {
    vec![]
}

#[cfg(unix)]
pub fn named_places() -> Vec<String> {
    let var = |name: &str| std::env::var(name).ok();
    let data = var("XDG_DATA_HOME").filter(|_| !cfg!(target_os = "macos"));
    let runtime = var("XDG_RUNTIME_DIR").filter(|d| Path::new(d).is_dir());
    // SAFETY: a plain call without arguments.
    let uid = unsafe { libc::geteuid() };
    let system = cfg!(target_os = "linux").then(|| format!("/run/user/{uid}"));
    places(
        data.as_deref(),
        runtime.as_deref(),
        var("HOME").as_deref(),
        system.as_deref(),
    )
}

#[cfg(unix)]
fn places(data: Option<&str>, runtime: Option<&str>, home: Option<&str>, system: Option<&str>) -> Vec<String> {
    // As written, not as the same place: the socket is named after the letters of the path.
    let of = |base: &Path| base.join(IDENTIFIER).into_os_string();
    let usual = |d: &str| home.is_some_and(|h| of(&Path::new(h).join(".local/share")) == of(Path::new(d)));
    let data = data.filter(|d| Path::new(d).is_absolute() && !usual(d));
    let runtime = runtime.filter(|d| Path::new(d).is_absolute() && system.is_none_or(|s| Path::new(s) != Path::new(d)));
    data.map(|d| format!("XDG_DATA_HOME={d}"))
        .into_iter()
        .chain(runtime.map(|d| format!("XDG_RUNTIME_DIR={d}")))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_identifier_is_the_app_s() {
        let conf: Value = serde_json::from_str(include_str!("../../tauri.conf.json")).unwrap();
        assert_eq!(conf["identifier"], IDENTIFIER);
    }

    #[test]
    fn messages_are_lines() {
        let request = Request {
            id: 3,
            op: Op::Call {
                tool: "find".into(),
                arguments: serde_json::json!({"q": "a\nb"}).as_object().cloned().unwrap(),
            },
        };
        let bytes = line(&request);
        assert_eq!(bytes.iter().filter(|&&b| b == b'\n').count(), 1);
        assert_eq!(serde_json::from_slice::<Request>(&bytes).unwrap(), request);
        let bytes = line(&Response::Failed {
            id: 3,
            why: "no".into(),
        });
        assert_eq!(
            serde_json::from_slice::<Value>(&bytes).unwrap(),
            serde_json::json!({"kind": "failed", "id": 3, "why": "no"})
        );
    }

    #[tokio::test]
    async fn a_line_is_bounded() {
        let mut from = tokio::io::BufReader::new(&b"one\ntwo\nthree"[..]);
        assert_eq!(read_line(&mut from, 10).await.unwrap().as_deref(), Some("one"));
        assert_eq!(read_line(&mut from, 10).await.unwrap().as_deref(), Some("two"));
        // A line that does not end is none.
        assert_eq!(read_line(&mut from, 10).await.unwrap(), None);
        let long = vec![b'x'; MAX_REQUEST + 1];
        let mut from = tokio::io::BufReader::new(&long[..]);
        assert!(read_line(&mut from, MAX_REQUEST).await.is_err());
    }

    #[cfg(unix)]
    #[test]
    fn places_a_bridge_would_not_find_are_named() {
        let of = |data, runtime| places(data, runtime, Some("/home/a"), Some("/run/user/7"));
        for usual in [
            None,
            Some(""),
            Some("rel/data"),
            Some("/home/a/.local/share"),
            Some("/home/a/.local/share/"),
        ] {
            assert!(of(usual, Some("/run/user/7")).is_empty(), "{usual:?}");
        }
        // The same place written otherwise has a socket of another name.
        for other in ["/mnt/data", "/home/a/.local/./share", "/home/a//.local/share"] {
            assert_eq!(of(Some(other), None), [format!("XDG_DATA_HOME={other}")]);
        }
        assert!(of(None, Some("run")).is_empty());
        assert_eq!(
            of(Some("/mnt/data"), Some("/mnt/run")),
            ["XDG_DATA_HOME=/mnt/data", "XDG_RUNTIME_DIR=/mnt/run"]
        );
        assert_eq!(
            places(None, Some("/tmp/run"), Some("/home/a"), None),
            ["XDG_RUNTIME_DIR=/tmp/run"]
        );
    }
}
