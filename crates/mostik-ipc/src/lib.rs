//! The process contract of Mostik: the Tauri commands and the types the backend and the UI send
//! each other over IPC, command results and event payloads. The live events themselves are
//! domain events, [`mostik_core::event::LiveEvent`]. Both sides use these definitions, so a change
//! of the wire format is a compile error on the other side instead of an event the UI drops with
//! a console warning.
//!
//! The UI and the backend ship together, so no field needs a `#[serde(default)]` for an older peer.
//! The commands themselves, their names, arguments and results, are in [`cmd`].

pub mod cmd;
pub mod plugins;

use serde::{Deserialize, Serialize};

use mostik_core::event::LiveEvent;
use mostik_core::{Chat, ChatId, FollowedThread, Message, Snapshot, Timestamp, User};

/// Result of `bootstrap` and `login`: the login screen, a ready snapshot, or no connection yet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Boot {
    NeedLogin {
        reason: Option<String>,
    },
    /// The session is there, but it did not connect for `reason`: the backend goes on connecting by itself.
    /// The snapshot comes as an event then, and so does this for each attempt that fails.
    Connecting {
        reason: String,
    },
    /// `connection` is the number of the connection the snapshot is of, as in [`Pushed`].
    Ready {
        connection: u64,
        snapshot: Box<Snapshot>,
    },
}

/// A live event and the number of the connection it came over: one held for a snapshot is for that of
/// the same connection only.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pushed {
    pub connection: u64,
    pub event: LiveEvent,
}

/// A history page and the authors of its messages the app has not seen yet: the chat list at
/// start-up holds one message per chat, so most authors of an opened chat arrive only here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryPage {
    pub messages: Vec<Message>,
    pub users: Vec<User>,
    /// The server may have older messages (newer ones for a page asked for with `after`).
    /// Decided by the raw page: service records such as joins are dropped by the parser, so
    /// fewer messages than asked does not mean the end.
    pub more: bool,
    /// The time of the oldest record of the page, deleted messages and service records included:
    /// the next page starts before it, or a run of deleted messages would be asked for again.
    pub oldest: Option<Timestamp>,
    /// The time of the newest record of the page, counted the same way: a page asked for with
    /// `after` is followed by the one after it.
    pub newest: Option<Timestamp>,
    /// How far the others have read the chat (`LastSeenTsMcs`); 0 for a thread.
    pub peer_seen: Timestamp,
    /// How many replies the thread has in all, whatever the page holds, without the deleted ones;
    /// none for a chat, or when Telemost does not say.
    pub replies: Option<u32>,
    /// The deleted messages among its records (a thread's page: its replies), by number and time: Telemost counts
    /// them unread still.
    #[serde(default)]
    pub deleted: Vec<(u64, Timestamp)>,
    /// The `PayloadId`s of the user's own messages among its records: what was sent from here is known by them.
    #[serde(default)]
    pub sent: Vec<String>,
}

/// Followed threads and the people they mention.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Threads {
    pub threads: Vec<FollowedThread>,
    pub users: Vec<User>,
}

/// Who read one of the user's own messages and who reacted to it, newest first.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Audience {
    pub reads: Vec<Seen>,
    pub reactions: Vec<Reacted>,
}

/// Someone who read a message, and when.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Seen {
    pub user: User,
    pub ts: Timestamp,
}

/// Someone who reacted to a message, with what (the reaction's `Type`) and when.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reacted {
    pub user: User,
    pub kind: u64,
    pub ts: Timestamp,
}

/// Server-side message search result.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FoundMessages {
    pub messages: Vec<Message>,
    pub users: Vec<User>,
    /// A failed search in one or more chats. Results from other chats are still useful.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// A direct chat `open_dm` opened and the person it is with, as the directory knows them: a new
/// chat is not in the list yet, nor may the person be.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectChat {
    pub chat: Chat,
    /// The peer, or the user for the chat with oneself. The name is [`mostik_core::UNKNOWN_USER`]
    /// when nobody knows it.
    pub peer: User,
}

/// What "Find a conversation" finds in the organization beyond the user's own chats: public
/// channels and people. The UI leaves out the ones it has already.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectoryHits {
    /// Public groups, those the user is in among them.
    pub chats: Vec<Chat>,
    /// People with their job titles and photos, the user left out.
    pub people: Vec<User>,
}

/// What Telemost says of the chat of a link: for `chat_by_link`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum LinkAnswer {
    /// The chat, one the user is in or may join from the link.
    Found(Box<LinkedChat>),
    /// No chat the user may see: gone, closed to them, or a link that names another chat.
    Unavailable,
    /// An answer Mostik does not read (an invite to a chat behind a join wall, an error it does not
    /// know, a chat the user is neither in nor may join): the web client deals with it, unless the
    /// chat it names, if it names one, is in Mostik's list.
    Elsewhere { chat_id: Option<ChatId> },
}

/// The chat a link names ([`LinkAnswer::Found`]): one the user is in (and Mostik did not know
/// of, such as a new direct chat), or one they may join.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkedChat {
    /// Its name, kind (public or not as Telemost says), members and description.
    pub chat: Chat,
    /// The user is in it already (their role, or a direct chat of theirs): it goes into the list
    /// as it is.
    pub member: bool,
    /// The people of the chat Mostik may not know: the peer of a direct chat the user is in.
    pub users: Vec<User>,
    /// The user may join it from the link: a public chat they have the `join` right in, or by a
    /// link with its invite hash, any chat they have that right in.
    pub joinable: bool,
    /// Telemost's invite hash of the chat, the chat is joined by it: that of a public chat, or
    /// for a link by its invite hash, the link's, which Telemost's matched.
    pub invite_hash: Option<String>,
    /// The connection the chat was found over: it is joined over the same one or not at all.
    pub connection: u64,
}

/// A chat's name, description, the user's role in it and its member count.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatDetails {
    pub name: String,
    pub description: String,
    pub role: String,
    pub member_count: u64,
}

/// A sent message: time and number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sent {
    pub ts: Timestamp,
    pub seq_no: u64,
}

/// A file the user picked in the dialog, dropped onto the window or pasted: only such files may
/// be sent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingFile {
    /// Opaque approval for this specific selection.
    pub path: String,
    /// Original path for replacing a duplicate in the composer; never used to open the file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    pub name: String,
    pub size: u64,
    pub image: bool,
    /// When the file was last changed, in milliseconds since the Unix epoch; none for a pasted
    /// one, which never changes. With `size` it tells a file overwritten under the same name.
    pub modified: Option<u64>,
}

/// Largest source for a composer thumbnail. Larger files still attach with an icon.
pub const THUMB_MAX: u64 = 20 * 1024 * 1024;

/// How far the upload of a file of a sending has gone (`mostik://upload`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UploadProgress {
    /// The UI's id of the sending ([`cmd::SendFilesArgs::upload`]).
    pub upload: String,
    /// The file, as the UI attached it.
    pub path: String,
    pub sent: u64,
    pub total: u64,
}

/// How many attachments [`cmd::SaveFile`] saves at the same time; one more is refused until one of
/// them ends.
pub const SAVES_AT_ONCE: usize = 4;

/// How much of an attachment [`cmd::SaveFile`] has written so far (`mostik://download`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownloadProgress {
    /// The number the UI gave the download ([`cmd::SaveArgs`]).
    pub download: u64,
    pub got: u64,
}

/// What [`cmd::SendMessage`] sent: its messages, in order, and when a long text went only in part,
/// what did not go.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SentText {
    pub messages: Vec<Message>,
    #[serde(default)]
    pub unsent: Option<Unsent>,
}

/// What this attempt sent, even if a later push failed. A retry needs only the remaining
/// text and the files whose paths were not acknowledged.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SentFiles {
    pub messages: Vec<Message>,
    pub sent_paths: Vec<String>,
    pub unsent: Option<Unsent>,
}

/// The parts of a long text that did not go, as one text to send again, and why the first of them
/// did not.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unsent {
    pub text: String,
    pub why: String,
}

/// A voice message played to its end, or that could not play (`mostik://voice`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VoiceEnded {
    pub file_id: String,
}

/// The loudness of the voice message being recorded and its length so far (`mostik://recording`), several
/// times a second.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordingLevel {
    /// 0 to 15.
    pub level: u8,
    pub ms: u64,
}

/// A recorded voice message, kept by the backend until it is sent or thrown away.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordedVoice {
    pub id: u64,
    pub duration_ms: u64,
    /// Loudness levels 0 to 15 of its bars.
    pub levels: Vec<u8>,
}

/// A voice message sent: as [`Sent`], with the file Telemost keeps it in, for its player until the echo
/// comes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SentVoice {
    pub ts: Timestamp,
    pub seq_no: u64,
    pub file_id: String,
}

/// Maximum attachments in one message or composer draft.
pub const ATTACHMENTS_PER_MESSAGE: usize = 10;

/// An approval batch, including names of files the picker could not open.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PickedFiles {
    pub files: Vec<PendingFile>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unopened: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub limited: bool,
}

/// Files dropped onto the chat window and where, in logical pixels of the window.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Dropped {
    #[serde(flatten)]
    pub picked: PickedFiles,
    pub x: f64,
    pub y: f64,
}

/// The message a clicked notification was about.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenTarget {
    pub chat_id: ChatId,
    pub ts: Timestamp,
    pub thread_parent: Option<Timestamp>,
}

/// The call window that is open now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallInfo {
    /// The chat whose meeting it is; `None` for a meeting link from a message.
    pub chat_id: Option<ChatId>,
    /// `#dev`, a person's name or "Telemost meeting".
    pub label: String,
    /// Which call window this is: each one opened has a new number.
    #[serde(default)]
    pub generation: u64,
}

/// A button of the meeting page that Telemost leaves to the messenger around the page
/// (`mostik://call-action`): the call window has no messenger around it, so Mostik answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CallAction {
    /// "Chat": the chat of the call.
    Chat,
    /// "Invite to the meeting": add people to the chat of the call.
    Invite,
}

/// [`CallAction`] of the call that is open now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallRequest {
    pub action: CallAction,
    /// The chat whose meeting it is; `None` for a meeting link from a message.
    pub chat_id: Option<ChatId>,
    /// The meeting link, to share where there is no chat to add people to.
    pub url: String,
    /// The call window it came from ([`CallInfo::generation`]): one closed since asks nothing.
    #[serde(default)]
    pub generation: u64,
}

/// What the UI shows in the top bar and in Preferences → Updates.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum UpdateStatus {
    /// No update known.
    #[default]
    None,
    /// This build does not look for updates: it runs from `cargo`, or someone else's package updates it.
    Unsupported,
    /// A newer release is out: show the "Update" button.
    Available { version: String },
    /// A newer deb or rpm is out, and the system did not install it when asked: show the link to it.
    Released { version: String },
    /// Downloading and installing; `percent` is unknown without a Content-Length.
    Installing { version: String, percent: Option<u8> },
}

/// A call ringing for the user, as the incoming call dialog shows it: only the caller. The
/// backend keeps the ringing ID, the chat and the meeting link to itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ring {
    pub caller: User,
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use mostik_core::UserId;

    /// Serializes `value`, checks the JSON against `expected` and reads it back unchanged.
    fn pinned<T>(value: T, expected: Value)
    where
        T: Serialize + for<'de> Deserialize<'de> + PartialEq + std::fmt::Debug,
    {
        let json = serde_json::to_value(&value).unwrap();
        assert_eq!(json, expected);
        assert_eq!(serde_json::from_value::<T>(json).unwrap(), value);
    }

    /// Serializes `value` and reads it back unchanged.
    fn round_trip<T>(value: T) -> Value
    where
        T: Serialize + for<'de> Deserialize<'de> + PartialEq + std::fmt::Debug,
    {
        let json = serde_json::to_value(&value).unwrap();
        assert_eq!(serde_json::from_value::<T>(json.clone()).unwrap(), value);
        json
    }

    fn chat(id: &str) -> ChatId {
        ChatId(id.to_owned())
    }

    #[test]
    fn boot_round_trips() {
        round_trip(Boot::Ready {
            connection: 1,
            snapshot: Box::new(mostik_core::mock::demo(1_000_000)),
        });
    }

    #[test]
    fn a_partial_file_send_keeps_the_messages_and_the_remainder() {
        let sent = SentFiles {
            messages: vec![mostik_core::mock::demo(1_000_000).messages.remove(0)],
            sent_paths: vec!["a.png".into()],
            unsent: Some(Unsent {
                text: "tail".into(),
                why: cmd::UPLOAD_OFFLINE.into(),
            }),
        };
        let json = round_trip(sent);
        assert_eq!(json["sent_paths"], json!(["a.png"]));
        assert_eq!(json["unsent"]["text"], "tail");
    }

    #[test]
    fn command_results_keep_their_field_names() {
        pinned(
            Boot::NeedLogin { reason: None },
            json!({ "state": "need_login", "reason": null }),
        );
        pinned(
            Boot::Connecting {
                reason: "no route".into(),
            },
            json!({ "state": "connecting", "reason": "no route" }),
        );
        pinned(
            UpdateStatus::Installing {
                version: "0.5.0".into(),
                percent: Some(40),
            },
            json!({ "state": "installing", "version": "0.5.0", "percent": 40 }),
        );
        pinned(UpdateStatus::None, json!({ "state": "none" }));
        pinned(
            CallInfo {
                chat_id: Some(chat("c1")),
                label: "#dev".into(),
                generation: 2,
            },
            json!({ "chatId": "c1", "label": "#dev", "generation": 2 }),
        );
        pinned(
            CallRequest {
                action: CallAction::Invite,
                chat_id: None,
                url: "https://telemost.yandex.ru/j/1".into(),
                generation: 2,
            },
            json!({ "action": "invite", "chatId": null, "url": "https://telemost.yandex.ru/j/1", "generation": 2 }),
        );
        pinned(
            OpenTarget {
                chat_id: chat("c1"),
                ts: 10,
                thread_parent: None,
            },
            json!({ "chat_id": "c1", "ts": 10, "thread_parent": null }),
        );
        pinned(Sent { ts: 10, seq_no: 3 }, json!({ "ts": 10, "seq_no": 3 }));
        pinned(
            UploadProgress {
                upload: "up1".into(),
                path: "/tmp/a.png".into(),
                sent: 5,
                total: 9,
            },
            json!({ "upload": "up1", "path": "/tmp/a.png", "sent": 5, "total": 9 }),
        );
        pinned(
            Dropped {
                picked: PickedFiles {
                    files: vec![PendingFile {
                        path: "/tmp/a.png".into(),
                        source: None,
                        name: "a.png".into(),
                        size: 5,
                        image: true,
                        modified: Some(1_700_000_000_000),
                    }],
                    ..PickedFiles::default()
                },
                x: 1.5,
                y: 2.0,
            },
            json!({
                "files": [{ "path": "/tmp/a.png", "name": "a.png", "size": 5, "image": true, "modified": 1_700_000_000_000u64 }],
                "x": 1.5, "y": 2.0,
            }),
        );
        // Pins only the `caller` key on purpose: `User` itself is pinned in `history_page_and_chat_details`.
        let caller = User::named(UserId("u1".into()), "Ann");
        let caller_json = serde_json::to_value(&caller).unwrap();
        pinned(Ring { caller }, json!({ "caller": caller_json }));
    }

    #[test]
    fn history_page_and_chat_details() {
        pinned(
            HistoryPage {
                messages: vec![],
                users: vec![User::named(UserId("u1".into()), "Ann")],
                more: true,
                oldest: Some(90),
                newest: Some(95),
                peer_seen: 80,
                replies: Some(120),
                deleted: vec![],
                sent: vec!["p1".into()],
            },
            json!({
                "messages": [],
                "users": [{
                    "id": "u1", "display_name": "Ann", "title": null, "presence": "Offline",
                    "status": null, "availability": "Default", "is_robot": false, "avatar": null,
                }],
                "more": true, "oldest": 90, "newest": 95, "peer_seen": 80, "replies": 120, "deleted": [],
                "sent": ["p1"],
            }),
        );
        pinned(
            ChatDetails {
                name: "dev".into(),
                description: "".into(),
                role: "admin".into(),
                member_count: 12,
            },
            json!({ "name": "dev", "description": "", "role": "admin", "member_count": 12 }),
        );
    }

    /// Pins only the keys of these: `Chat`, `Message` and `User` are `mostik-core` types, and
    /// `User` is pinned in `history_page_and_chat_details`.
    #[test]
    fn threads_found_messages_and_direct_chat_keep_their_field_names() {
        let ann = || User::named(UserId("u1".into()), "Ann");
        let ann_json = serde_json::to_value(ann()).unwrap();
        pinned(
            Threads {
                threads: vec![],
                users: vec![ann()],
            },
            json!({ "threads": [], "users": [ann_json.clone()] }),
        );
        pinned(
            FoundMessages {
                error: None,
                messages: vec![],
                users: vec![ann()],
            },
            json!({ "messages": [], "users": [ann_json.clone()] }),
        );
        let chat = mostik_core::Chat::new(chat("u0_u1"), mostik_core::ChatKind::Direct { peer: ann().id });
        let chat_json = serde_json::to_value(&chat).unwrap();
        pinned(
            DirectChat {
                chat: chat.clone(),
                peer: ann(),
            },
            json!({ "chat": chat_json.clone(), "peer": ann_json.clone() }),
        );
        pinned(
            DirectoryHits {
                chats: vec![chat],
                people: vec![ann()],
            },
            json!({ "chats": [chat_json], "people": [ann_json] }),
        );
    }

    #[test]
    fn update_status_and_call_info_edge_cases() {
        pinned(UpdateStatus::Unsupported, json!({ "state": "unsupported" }));
        pinned(
            UpdateStatus::Installing {
                version: "0.5.0".into(),
                percent: None,
            },
            json!({ "state": "installing", "version": "0.5.0", "percent": null }),
        );
        pinned(
            UpdateStatus::Available {
                version: "0.5.0".into(),
            },
            json!({ "state": "available", "version": "0.5.0" }),
        );
        pinned(
            UpdateStatus::Released {
                version: "0.5.0".into(),
            },
            json!({ "state": "released", "version": "0.5.0" }),
        );
        pinned(
            CallInfo {
                chat_id: None,
                label: "Telemost meeting".into(),
                generation: 0,
            },
            json!({ "chatId": null, "label": "Telemost meeting", "generation": 0 }),
        );
    }
}
