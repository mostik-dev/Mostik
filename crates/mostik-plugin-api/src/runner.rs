//! What Mostik and a runner say to each other.
//!
//! A runner is a program of the user's that runs AI agents (Claude Code, Codex, Cursor) for Mostik, so that
//! Mostik itself starts none of them. It connects to the socket of the running Mostik that the bridges of agents
//! use (on Windows a named pipe, see `places`), says in its first line that it is a runner ([`ROLE`]) and which
//! agents it has, and once the user let it in, Mostik asks it for turns of the conversations of plugins that may
//! ask agents ([`Permission::Agents`](crate::Permission::Agents)). The answer comes back in pieces as the agent
//! writes it. A runner keeps nothing of a conversation but what the agent itself keeps: a turn names the agent's
//! session to go on with.
//!
//! A line of JSON each way, at most [`MAX_LINE`] bytes. A runner reads what it does not know as nothing: a
//! line of an unknown kind is left out, and so is a field.

use serde::{Deserialize, Serialize};

use crate::Lang;

/// Raised by a change the other side could not read.
pub const VERSION: u32 = 1;

/// What a runner says it is in its hello.
pub const ROLE: &str = "runner";

/// The longest line either way, in bytes: a turn with the messages of a chat it is about, an answer whole. A
/// character may take 6 bytes in JSON: [`bounded_line`] tells one that does not fit.
pub const MAX_LINE: usize = 2 * 1024 * 1024;

/// The longest prompt, and addition to the system prompt, in characters.
pub const MAX_PROMPT: usize = 200_000;
pub const MAX_SYSTEM: usize = 20_000;

/// The longest answer Mostik keeps, in characters: what comes past it is left out, and a runner sends no
/// longer one whole ([`FromRunner::Done`]).
pub const MAX_ANSWER: usize = 100_000;

/// The most agents a runner names, and models of an agent.
pub const MAX_AGENTS: usize = 8;
pub const MAX_MODELS: usize = 16;

/// The longest ID of an agent, of a model, of a session or of a place in it, and the longest reason.
pub const MAX_ID: usize = 128;
pub const MAX_WHY: usize = 500;
/// How many profiles of an agent a runner tells at most.
pub const MAX_PROFILES: usize = 16;

/// An agent a runner can run.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentInfo {
    /// Its ID: `claude`, `codex`, `cursor` (see [`agent_id_ok`]).
    pub id: String,
    /// Its name for the user: `Claude`.
    pub title: String,
    /// The version of its program, where it is known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// It may be asked now: its program is there.
    #[serde(default)]
    pub ready: bool,
    /// Of one not ready, why, in the language of the runner's system.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    /// A turn may go on from an answer of another conversation ([`Ask::fork`]).
    #[serde(default, skip_serializing_if = "is_false")]
    pub fork: bool,
    /// The models a turn may ask for ([`Ask::model`]); without one the agent's own default answers.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<String>,
    /// A turn may ask for a profile ([`Ask::profile`]): one of [`AgentInfo::profiles`], or one it had before.
    /// A runner without this would run it under its own sign-in.
    #[serde(default, skip_serializing_if = "is_false")]
    pub profile: bool,
    /// Its profiles, the folders of its settings and sign-in in the home folder (`~/.claude`, `~/.claude-team`,
    /// see [`profile_ok`]), a turn may ask for ([`Ask::profile`]); without one it runs as the runner was started.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub profiles: Vec<String>,
    /// Its picture beside its answers: a square PNG in base64, as a plugin's is ([`crate::icon_problem`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
}

fn is_false(b: &bool) -> bool {
    !b
}

/// Whether `id` may be the ID of an agent or a model: 1 to [`MAX_ID`] Latin letters, digits, `-`, `_`, `.`,
/// `:`, `/` and `[`, `]` (as in `opus[1m]`), not starting with `-` (it goes to a program's arguments).
pub fn agent_id_ok(id: &str) -> bool {
    (1..=MAX_ID).contains(&id.len())
        && !id.starts_with('-')
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':' | '/' | '[' | ']'))
}

/// Whether `profile` may be a profile of an agent: a folder right in the home folder, `~/` and its name of Latin
/// letters, digits, `-`, `_` and `.`, at most [`MAX_ID`] in all.
pub fn profile_ok(profile: &str) -> bool {
    profile.len() <= MAX_ID
        && profile.strip_prefix("~/").is_some_and(|n| {
            !n.is_empty()
                && n != "."
                && n != ".."
                && n.chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        })
}

/// Whether `id` may be the ID of a session or of a place in it: as the agents write them (a UUID, an ID of
/// Codex), not starting with `-`.
pub fn session_ok(id: &str) -> bool {
    (1..=MAX_ID).contains(&id.len())
        && !id.starts_with('-')
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// From the runner.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum FromRunner {
    /// First: that it is a runner ([`ROLE`]), of what version, what it calls itself and its agents. Mostik asks
    /// the user whether to let it in and answers [`ToRunner::Welcome`] or [`ToRunner::Refused`]; it may take
    /// as long as the user does.
    Hello {
        version: u32,
        role: String,
        /// Its name and version: `mostik-agents 0.1.0`.
        client: String,
        agents: Vec<AgentInfo>,
    },
    /// A piece of the answer of turn `id`, to put after those before it.
    Delta { id: u64, text: String },
    /// Turn `id` ended. `session` goes on with it ([`Ask::session`]): none when the agent made none, stopped
    /// before it began. `at`, where the agent has one, is the place of this answer in it, to go on from in another
    /// conversation ([`Fork::at`]). `stopped`: it ended because Mostik asked ([`ToRunner::Stop`]); what was
    /// written of the answer is kept in the session. `text`, when there is one, is the whole answer, the pieces
    /// put together.
    Done {
        id: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<String>,
        #[serde(default, skip_serializing_if = "is_false")]
        stopped: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
    },
    /// Turn `id` failed, and why, in the language of the turn: not signed in, a limit until a time, no
    /// program. `session` where one was made all the same.
    Failed {
        id: u64,
        why: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session: Option<String>,
    },
    /// The agents are others now: one was installed, removed, updated.
    Agents { agents: Vec<AgentInfo> },
    /// A kind of a later version: nothing to this one.
    #[serde(other)]
    Other,
}

/// To the runner.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ToRunner {
    /// The user let it in: turns come from now on.
    Welcome { version: u32 },
    /// It is not let in, and why; the connection ends.
    Refused { why: String },
    /// A turn of a conversation.
    Ask(Ask),
    /// Stop turn `id`: it ends with [`FromRunner::Done`] (`stopped`), or as it would have.
    Stop { id: u64 },
    /// A kind of a later version: nothing to this one.
    #[serde(other)]
    Other,
}

/// A turn: a message to an agent, the answer to come back as [`FromRunner::Delta`] and then
/// [`FromRunner::Done`] or [`FromRunner::Failed`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Ask {
    /// Its number on this connection.
    pub id: u64,
    /// [`AgentInfo::id`].
    pub agent: String,
    /// One of [`AgentInfo::models`]; the agent's default for none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// One of [`AgentInfo::profiles`]: the session is of it too; as the runner was started for none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    /// The session to go on with (that of [`FromRunner::Done`]); a new one for none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    /// A new session that begins as another one was at an answer, its own from then on: the other one stays
    /// as it is. Not with `session`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fork: Option<Fork>,
    /// What to add to the agent's system prompt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system: Option<String>,
    /// The message.
    pub prompt: String,
    /// The language of Mostik's interface: what the runner says itself (why a turn failed) is in it.
    #[serde(default)]
    pub lang: Lang,
}

/// Where a new session goes on from.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Fork {
    pub session: String,
    /// The place of the answer (`at` of [`FromRunner::Done`]); the end of the session for none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
}

impl Ask {
    /// Whether the turn is well formed: IDs of the allowed characters and lengths, texts within theirs, and not
    /// both a session and a fork.
    pub fn problem(&self) -> Option<&'static str> {
        let fork_ok = self
            .fork
            .as_ref()
            .is_none_or(|f| session_ok(&f.session) && f.at.as_deref().is_none_or(session_ok));
        if !agent_id_ok(&self.agent) || self.model.as_deref().is_some_and(|m| !agent_id_ok(m)) {
            Some("bad agent or model")
        } else if self.profile.as_deref().is_some_and(|p| !profile_ok(p)) {
            Some("bad profile")
        } else if self.session.as_deref().is_some_and(|s| !session_ok(s)) || !fork_ok {
            Some("bad session")
        } else if self.session.is_some() && self.fork.is_some() {
            Some("both a session and a fork")
        } else if self.prompt.trim().is_empty() || self.prompt.chars().count() > MAX_PROMPT {
            Some("bad prompt")
        } else if self.system.as_deref().is_some_and(|s| s.chars().count() > MAX_SYSTEM) {
            Some("the addition to the system prompt is too long")
        } else {
            None
        }
    }
}

/// `message` as a line.
pub fn line(message: &impl Serialize) -> Vec<u8> {
    let mut bytes = serde_json::to_vec(message).unwrap_or_default();
    bytes.push(b'\n');
    bytes
}

/// `message` as a line, when it fits in [`MAX_LINE`].
pub fn bounded_line(message: &impl Serialize) -> Option<Vec<u8>> {
    Some(line(message)).filter(|l| l.len() <= MAX_LINE)
}

/// `text` cut to [`MAX_ANSWER`] characters.
pub fn answer_cut(text: &str) -> &str {
    match text.char_indices().nth(MAX_ANSWER) {
        Some((at, _)) => &text[..at],
        None => text,
    }
}

/// Where the running Mostik is: its socket, or on Windows its named pipe (feature `places`).
#[cfg(feature = "places")]
#[allow(unsafe_code)]
pub mod places {
    #[cfg(unix)]
    use std::path::Path;
    use std::path::PathBuf;

    use sha2::{Digest, Sha256};

    /// The app's identifier, which its directories are named by.
    pub const IDENTIFIER: &str = "dev.mostik.client";

    /// Where the socket of the Mostik with data directory `data` may be, the first choice first: in the
    /// user's runtime directory, or beside the data where there is none (macOS). A program may be started
    /// without the variable that names the runtime directory, so that of the system is tried too.
    #[cfg(unix)]
    pub fn socket_paths(data: &Path) -> Vec<PathBuf> {
        // The longest path of a socket: 108 bytes on Linux, 104 on macOS, the zero at the end included.
        let most = if cfg!(target_os = "linux") { 107 } else { 103 };
        let hash = Sha256::digest(data.as_os_str().as_encoded_bytes());
        let name: String = hash.iter().take(8).map(|b| format!("{b:02x}")).collect();
        // SAFETY: a plain call without arguments.
        let uid = unsafe { libc::geteuid() };
        let named = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
        let system = cfg!(target_os = "linux").then(|| PathBuf::from(format!("/run/user/{uid}")));
        let mut paths: Vec<PathBuf> = [named, system]
            .into_iter()
            .flatten()
            .filter(|d| d.is_absolute() && d.is_dir())
            .map(|d| d.join(IDENTIFIER).join(format!("agents-{name}.sock")))
            // Short: the path of a user's data directory is long already.
            .chain([data.join("a").join(format!("{}.s", &name[..8]))])
            .filter(|p| p.as_os_str().len() <= most)
            .collect();
        paths.dedup();
        paths
    }

    /// The name of the pipe of the Mostik with data directory `data`.
    #[cfg(windows)]
    pub fn pipe_name(data: &std::path::Path) -> String {
        // As one place, whatever the case it is written in.
        let place = data.to_string_lossy().to_lowercase();
        let hash = Sha256::digest(place.as_bytes());
        let hash: String = hash.iter().take(8).map(|b| format!("{b:02x}")).collect();
        format!(r"\\.\pipe\{IDENTIFIER}-agents-{hash}")
    }

    /// The data directory of Mostik, as Tauri names it, without the app.
    #[cfg(windows)]
    pub fn data_dir() -> Option<PathBuf> {
        let var = |name: &str| std::env::var_os(name).map(PathBuf::from).filter(|p| p.is_absolute());
        let roaming = var("APPDATA").or_else(|| Some(var("USERPROFILE")?.join(r"AppData\Roaming")))?;
        Some(roaming.join(IDENTIFIER))
    }

    /// The data directory of Mostik, as Tauri names it, without the app.
    #[cfg(unix)]
    pub fn data_dir() -> Option<PathBuf> {
        let home = || std::env::var_os("HOME").map(PathBuf::from).filter(|p| p.is_absolute());
        let base = if cfg!(target_os = "macos") {
            home()?.join("Library/Application Support")
        } else {
            std::env::var_os("XDG_DATA_HOME")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .or_else(|| Some(home()?.join(".local/share")))?
        };
        Some(base.join(IDENTIFIER))
    }

    #[cfg(all(test, unix))]
    mod tests {
        use super::*;

        #[test]
        fn each_data_directory_has_its_socket() {
            let a = socket_paths(Path::new("/home/a/data"));
            let b = socket_paths(Path::new("/home/b/data"));
            assert!(!a.is_empty() && a.iter().all(|p| !b.contains(p)));
            assert!(a.iter().all(|p| p.as_os_str().len() <= 107));
            // Beside the data also for a long name of a user.
            let mac = format!("/Users/{}/Library/Application Support/{IDENTIFIER}", "n".repeat(30));
            let beside = socket_paths(Path::new(&mac)).pop().unwrap();
            assert!(
                beside.starts_with(&mac) && beside.as_os_str().len() <= 103,
                "{}",
                beside.display()
            );
            assert!(
                socket_paths(Path::new(&format!("/{}", "d".repeat(200))))
                    .iter()
                    .all(|p| !p.starts_with("/ddd"))
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_profile_is_a_folder_right_in_the_home_folder() {
        for ok in ["~/.claude", "~/.claude-team", "~/claude_2"] {
            assert!(profile_ok(ok), "{ok}");
        }
        for bad in [
            "~/",
            "~/..",
            "~/.",
            "/etc",
            "~/a/b",
            "~/.claude team",
            ".claude",
            "~/-x;rm",
        ] {
            assert!(!profile_ok(bad), "{bad}");
        }
    }

    #[test]
    fn a_hello_is_a_line_of_its_role() {
        let hello = FromRunner::Hello {
            version: VERSION,
            role: ROLE.into(),
            client: "mostik-agents 0.1.0".into(),
            agents: vec![AgentInfo {
                id: "claude".into(),
                title: "Claude".into(),
                version: Some("2.1.337".into()),
                ready: true,
                fork: true,
                models: vec!["opus".into(), "sonnet".into(), "haiku".into()],
                ..AgentInfo::default()
            }],
        };
        let bytes = line(&hello);
        assert_eq!(bytes.iter().filter(|&&b| b == b'\n').count(), 1);
        let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(v["op"], "hello");
        assert_eq!(v["role"], "runner");
        assert_eq!(v["agents"][0]["fork"], true);
        assert!(v["agents"][0].get("why").is_none());
        assert_eq!(serde_json::from_slice::<FromRunner>(&bytes).unwrap(), hello);
    }

    #[test]
    fn turns_read_as_written() {
        let ask = ToRunner::Ask(Ask {
            id: 7,
            agent: "claude".into(),
            model: Some("haiku".into()),
            fork: Some(Fork {
                session: "423adb1e-1dcd-46c9-9e48-43940d872204".into(),
                at: Some("6ad4ce65-81d9-48e5-995c-93e893b93130".into()),
            }),
            prompt: "a\nb".into(),
            lang: Lang::Ru,
            ..Ask::default()
        });
        let bytes = line(&ask);
        let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(v["kind"], "ask");
        assert_eq!(v["fork"]["at"], "6ad4ce65-81d9-48e5-995c-93e893b93130");
        assert_eq!(v["lang"], "ru");
        assert_eq!(serde_json::from_slice::<ToRunner>(&bytes).unwrap(), ask);
        let done: FromRunner = serde_json::from_str(r#"{"op":"done","id":7,"session":"s","more":1}"#).unwrap();
        assert_eq!(
            done,
            FromRunner::Done {
                id: 7,
                session: Some("s".into()),
                at: None,
                stopped: false,
                text: None
            }
        );
    }

    #[test]
    fn kinds_of_later_versions_are_nothing_and_lines_are_bounded() {
        assert_eq!(
            serde_json::from_str::<ToRunner>(r#"{"kind":"later","x":1}"#).unwrap(),
            ToRunner::Other
        );
        assert_eq!(
            serde_json::from_str::<FromRunner>(r#"{"op":"later"}"#).unwrap(),
            FromRunner::Other
        );
        // A known kind that is not well formed is an error still.
        assert!(serde_json::from_str::<ToRunner>(r#"{"kind":"stop"}"#).is_err());
        // Any turn well formed fits, its every character escaped.
        let escapes = Ask {
            agent: "claude".into(),
            prompt: "\u{1}".repeat(MAX_PROMPT),
            system: Some("\u{1}".repeat(MAX_SYSTEM)),
            ..Ask::default()
        };
        assert_eq!(escapes.problem(), None);
        assert!(bounded_line(&ToRunner::Ask(escapes)).is_some());
        let over = Ask {
            prompt: "\u{1}".repeat(MAX_LINE / 4),
            ..Ask::default()
        };
        assert!(bounded_line(&ToRunner::Ask(over)).is_none());
        let long = "я".repeat(MAX_ANSWER + 5);
        assert_eq!(answer_cut(&long).chars().count(), MAX_ANSWER);
        let done = FromRunner::Done {
            id: 1,
            session: None,
            at: None,
            stopped: false,
            text: Some("\u{1}".repeat(MAX_ANSWER)),
        };
        assert!(bounded_line(&done).is_some());
    }

    #[test]
    fn a_turn_names_what_a_program_takes() {
        let ask = |agent: &str, model: Option<&str>, session: Option<&str>| Ask {
            id: 1,
            agent: agent.into(),
            model: model.map(Into::into),
            session: session.map(Into::into),
            prompt: "hi".into(),
            ..Ask::default()
        };
        assert_eq!(ask("claude", Some("opus[1m]"), Some("a-b_c.d")).problem(), None);
        assert!(ask("--help", None, None).problem().is_some());
        assert!(ask("claude", Some("-x"), None).problem().is_some());
        assert!(ask("claude", Some("a b"), None).problem().is_some());
        assert!(ask("claude", None, Some("--fork-session")).problem().is_some());
        assert!(ask("claude", None, Some("a/b")).problem().is_some());
        let mut both = ask("claude", None, Some("s"));
        both.fork = Some(Fork {
            session: "t".into(),
            at: None,
        });
        assert!(both.problem().is_some());
        let mut empty = ask("claude", None, None);
        empty.prompt = " \n".into();
        assert!(empty.problem().is_some());
    }
}
