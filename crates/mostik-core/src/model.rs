use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

/// Server time of a message in microseconds since the Unix epoch.
/// In Telemost it also identifies the message within its chat.
pub type Timestamp = u64;

/// Messenger user GUID.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct UserId(pub String);

/// Telemost chat identifier, for example `0/0/<uuid>`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ChatId(pub String);

impl ChatId {
    /// A chat of Telemost meetings: namespaces 22 and 32 (`namespace_aliases.telemost` in
    /// config.json) and the group call chats of namespace 58.
    pub fn is_meeting(&self) -> bool {
        ["0/22/", "0/32/"].iter().any(|ns| self.0.starts_with(ns)) || self.is_group_call()
    }

    /// The chat Telemost makes for a group call started outside any chat, named like
    /// "Групповой звонок 01.02 в 10:00": namespace 58, `0/58/<uuid>`.
    pub fn is_group_call(&self) -> bool {
        self.0.starts_with("0/58/")
    }

    /// A personal chat: the two users' GUIDs, `<guid>_<guid>`. A direct chat with someone else,
    /// or "Notes", the chat with oneself, with the same GUID twice.
    pub fn is_personal(&self) -> bool {
        !self.0.contains('/')
            && self
                .0
                .split_once('_')
                .is_some_and(|(a, b)| !a.is_empty() && !b.is_empty() && !b.contains('_'))
    }

    /// Telemost keeps thread settings under a separate chat id.
    pub fn thread_id(&self, parent: Timestamp) -> Option<ChatId> {
        if let Some(rest) = self.0.strip_prefix("0/") {
            let (ns, uuid) = rest.split_once('/')?;
            return (!uuid.is_empty() && !uuid.contains('/')).then(|| ChatId(format!("100/{ns}/{uuid}_{parent}")));
        }
        self.is_personal().then(|| ChatId(format!("110/0/{}_{parent}", self.0)))
    }

    /// Inverse of [`ChatId::thread_id`]: the chat of thread chat `self` and the time of the
    /// thread's parent message.
    pub fn thread_of(&self) -> Option<(ChatId, Timestamp)> {
        let (chat, ts) = if let Some(rest) = self.0.strip_prefix("100/") {
            let (ns, tail) = rest.split_once('/')?;
            let (uuid, ts) = tail.rsplit_once('_')?;
            (ChatId(format!("0/{ns}/{uuid}")), ts)
        } else {
            let (chat, ts) = self.0.strip_prefix("110/0/")?.rsplit_once('_')?;
            let chat = ChatId(chat.to_owned());
            if !chat.is_personal() {
                return None;
            }
            (chat, ts)
        };
        Some((chat, ts.parse().ok()?))
    }

    pub fn is_thread(&self) -> bool {
        self.0.starts_with("100/") || self.0.starts_with("110/")
    }

    /// Messages here can have threads: in groups (`0/<ns>/<uuid>`), direct chats and "Notes",
    /// not in channels (`1/…`). The web client offers none in "Notes", but Telemost keeps them.
    pub fn has_threads(&self) -> bool {
        self.0.starts_with("0/") || self.is_personal()
    }
}

/// Coarse presence shown as the dot on an avatar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Presence {
    Online,
    Away,
    Offline,
}

/// Availability in Telemost (`UserStatus.Availability`): 0 is the default (online), 1 is away,
/// 2 is busy, 3 is do not disturb.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Availability {
    #[default]
    Default,
    Away,
    Busy,
    DoNotDisturb,
}

impl Availability {
    /// Maps the protocol code; unknown codes fall back to the default.
    pub fn from_code(code: u64) -> Self {
        match code {
            1 => Self::Away,
            2 => Self::Busy,
            3 => Self::DoNotDisturb,
            _ => Self::Default,
        }
    }

    /// Protocol code of the availability.
    pub fn code(self) -> u64 {
        match self {
            Self::Default => 0,
            Self::Away => 1,
            Self::Busy => 2,
            Self::DoNotDisturb => 3,
        }
    }
}

/// Presence and status of a person: from the last `Heartbeat` and `UserStatus`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresenceInfo {
    pub user: UserId,
    /// How long ago the last `Heartbeat` was, by Telemost's clock. `None` means nothing is known
    /// about the presence.
    pub heartbeat_ago_ms: Option<u64>,
    /// When the last `Heartbeat` was by the local wall clock (ms since the Unix epoch), as estimated when
    /// its age came: unlike the age, it does not get younger while the answer waits, the computer asleep.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heartbeat_at_ms: Option<u64>,
    pub availability: Availability,
    pub status: Option<CustomStatus>,
    /// The availability and the status are not known, only the heartbeat: they stay as they were.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub status_unknown: bool,
    /// The heartbeat is not known: Telemost refused to tell it. Unlike `heartbeat_ago_ms` of `None`,
    /// not that there has been none, but that the person is to be asked about again.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub heartbeat_unknown: bool,
    /// When Telemost was told the status (µs, Telemost's clock), if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_at: Option<Timestamp>,
}

/// Notifications paused on every device of the user: Telemost's "Do not disturb".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pause {
    /// Until when (µs); `None` means until turned back on.
    pub until: Option<Timestamp>,
}

impl Pause {
    /// Whether notifications are still paused at `now` (µs): Telemost does not say when a pause
    /// ends by itself.
    pub fn active_at(&self, now: Timestamp) -> bool {
        self.until.is_none_or(|until| now < until)
    }
}

/// Custom status: an emoji and a short text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomStatus {
    /// When Telemost clears the status (µs), if timed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<Timestamp>,
    pub emoji: String,
    pub text: String,
    /// Telemost's own "In meeting" status for the time of a call, shown as a call icon
    /// (like the headphones of a Slack huddle) rather than its 📞.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub in_meeting: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct User {
    pub id: UserId,
    pub display_name: String,
    /// Job title from the organization directory.
    pub title: Option<String>,
    pub presence: Presence,
    pub status: Option<CustomStatus>,
    #[serde(default)]
    pub availability: Availability,
    pub is_robot: bool,
    /// Yandex avatar identifier (`AvatarId`), if any.
    #[serde(default)]
    pub avatar: Option<String>,
}

/// The name of a person Telemost has said nothing about yet.
pub const UNKNOWN_USER: &str = "Unknown user";

impl User {
    /// A person known only by id and name: offline, with no title, status or photo. What else is
    /// known goes in with struct update syntax.
    pub fn named(id: UserId, display_name: impl Into<String>) -> Self {
        Self {
            id,
            display_name: display_name.into(),
            title: None,
            presence: Presence::Offline,
            status: None,
            availability: Availability::default(),
            is_robot: false,
            avatar: None,
        }
    }

    /// Takes from `other` what this one lacks: a real name for a stand-in, a photo, a title, being a robot.
    /// Returns whether any field changed.
    pub fn fill_gaps(&mut self, other: User) -> bool {
        let name = !self.has_name() && other.has_name();
        let avatar = self.avatar.is_none() && other.avatar.is_some();
        let title = self.title.is_none() && other.title.is_some();
        // A robot told so is one, also known first from where nothing said it (a member list).
        let robot = !self.is_robot && other.is_robot;
        self.is_robot |= robot;
        if name {
            self.display_name = other.display_name;
        }
        if avatar {
            self.avatar = other.avatar;
        }
        if title {
            self.title = other.title;
        }
        name || avatar || title || robot
    }

    /// Whether the name is a real one and not a stand-in: empty, the GUID or [`UNKNOWN_USER`].
    /// A stand-in gives way to the first real name that comes.
    pub fn has_name(&self) -> bool {
        !self.display_name.is_empty() && self.display_name != self.id.0 && self.display_name != UNKNOWN_USER
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChatKind {
    /// Group chat: a channel in Slack terms, public or private.
    Group { public: bool },
    /// Telemost channel: only admins can post.
    Broadcast,
    /// Direct chat with a single peer.
    Direct { peer: UserId },
    /// Chat with oneself ("Notes").
    Notes,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Chat {
    pub id: ChatId,
    pub kind: ChatKind,
    pub name: String,
    pub description: Option<String>,
    pub member_count: u32,
    pub unread: u32,
    /// Unread feed messages that mention the user without Telemost listing them: `@all`, a name typed by
    /// hand. By their time, so that each leaves once (see [`Chat::mentions`]).
    #[serde(default)]
    pub other_mentions: BTreeSet<Timestamp>,
    /// Unread personal mentions from Telemost (MentionTsMcs), including messages outside the loaded feed.
    #[serde(default)]
    pub personal_mentions: BTreeSet<Timestamp>,
    /// Telemost's `mute`: the chat is quiet in the sidebar and notifies only about mentions,
    /// or about nothing with `mute_mentions` (see [`Chat::notify_level`]).
    pub muted: bool,
    #[serde(default)]
    pub mute_mentions: bool,
    /// Time of the last message, used for sorting.
    pub last_ts: Timestamp,
    /// Pinned message of the chat (`PinnedMessageInfo.PinnedMessageTs`).
    #[serde(default)]
    pub pinned: Option<Timestamp>,
    /// Organizations the chat belongs to (`ChatInfo.OrganizationIds`); empty for direct chats.
    #[serde(default)]
    pub organizations: Vec<u64>,
    /// How far the others have read the chat (`LastSeenTsMcs`): the peer of a direct chat, the
    /// furthest reader of a group.
    #[serde(default)]
    pub peer_seen_ts: Timestamp,
    /// The sequence number of the latest message (`LastSeqNo`), as far as known.
    #[serde(default)]
    pub last_seq: u64,
    /// How far the user has read the chat, by sequence number (`LastSeenByMeSeqNo`): a message
    /// numbered above it is unread (see [`Snapshot::among_unread`]). Unknown for a chat that came
    /// during the session (joined, created, found) until it is read.
    #[serde(default)]
    pub seen_seq: Option<u64>,
    /// The time of the last message read (`LastSeenByMeTsMcs`): the unread ones not loaded come after
    /// it. 0 when nothing has been read or it is not known.
    #[serde(default)]
    pub seen_ts: Timestamp,
    /// Messages numbered above [`Chat::seen_seq`] that the unread count did not take in: they came
    /// while the chat was in view, with "Mark as read on open" off. Kept for this session only.
    #[serde(default, skip)]
    pub uncounted: Vec<u64>,
    /// The user's role and rights in the chat (`MyRole`), when Telemost said: a chat that came
    /// without them allows everything until the next chat list.
    #[serde(default)]
    pub role: Option<MyRole>,
}

/// The user's role in a chat and what it lets them do: `MyRole` of the chat list, `chat_member`
/// of a `roles_changed` push.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MyRole {
    /// Telemost's `Role` 2 ("admin"); 1 is a member, and a channel's subscriber has none.
    pub admin: bool,
    /// A bit per right, by [`Right`].
    pub rights: u64,
    /// Grows with every change of the role, so an older change does not undo a newer one.
    pub version: u64,
}

impl MyRole {
    pub fn can(&self, right: Right) -> bool {
        self.rights >> (right as u32) & 1 == 1
    }

    /// Newer by version. An equal version is not newer: the role that came later wins.
    pub fn newer_than(&self, other: &MyRole) -> bool {
        self.version > other.version
    }

    /// The bits of the rights named as `roles_changed` names them; unknown names are left out.
    pub fn rights_of<'a>(names: impl IntoIterator<Item = &'a str>) -> u64 {
        names
            .into_iter()
            .filter_map(Right::named)
            .fold(0, |bits, r| bits | 1 << (r as u32))
    }
}

/// A right of [`MyRole::rights`], by its bit in Telemost's `MyRole.Rights`. Matched on 2026-11-24
/// against two pushes that list the rights by name (`roles_changed` of a group, 15 names, and
/// `you_added_to_thread`, 10): the names go up with the bits. The bits only admins have (4, 7,
/// 9, 11–13, 25) and bit 11 of direct chats are not named yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Right {
    Leave = 1,
    Read = 2,
    Write = 3,
    AddUsers = 6,
    ListMembers = 8,
    MarkAsImportant = 10,
    EditMessage = 14,
    WriteToThread = 15,
    ManageMeetings = 16,
    SendStickers = 18,
    SendReactions = 19,
    SendAttachments = 20,
    DownloadFiles = 21,
    MakeExtCall = 22,
    Share = 23,
}

impl Right {
    const ALL: [(Right, &'static str); 15] = [
        (Right::Leave, "leave"),
        (Right::Read, "read"),
        (Right::Write, "write"),
        (Right::AddUsers, "add_users"),
        (Right::ListMembers, "list_members"),
        (Right::MarkAsImportant, "mark_as_important"),
        (Right::EditMessage, "edit_message"),
        (Right::WriteToThread, "write_to_thread"),
        (Right::ManageMeetings, "manage_meetings"),
        (Right::SendStickers, "send_stickers"),
        (Right::SendReactions, "send_reactions"),
        (Right::SendAttachments, "send_attachments"),
        (Right::DownloadFiles, "download_files"),
        (Right::MakeExtCall, "make_ext_call"),
        (Right::Share, "share"),
    ];

    /// The right Telemost names `name`.
    pub fn named(name: &str) -> Option<Right> {
        Self::ALL.iter().find(|(_, n)| *n == name).map(|(r, _)| *r)
    }
}

/// User's organization: a "workspace" in Slack terms.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Organization {
    pub id: u64,
    pub name: String,
    pub avatar: Option<String>,
}

/// Sidebar section. In Telemost it corresponds to a folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Section {
    pub id: String,
    pub title: String,
    pub chats: Vec<ChatId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reaction {
    /// Telemost reaction type (`1001xx`).
    pub kind: u64,
    pub emoji: String,
    pub count: u32,
    pub mine: bool,
    /// Who reacted, as far as Telemost says: `RecentUserReactions` holds only the latest ones,
    /// so the list may be shorter than `count`.
    #[serde(default)]
    pub users: Vec<UserId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadSummary {
    pub reply_count: u32,
    pub last_reply_ts: Timestamp,
    /// Who replied, as far as this session knows, the one who replied last first: Telemost does
    /// not say.
    pub participants: Vec<UserId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    pub chat_id: ChatId,
    pub ts: Timestamp,
    pub author: UserId,
    /// Text in Telemost markup: `**bold**`, `__italic__`, `~~strike~~`, `` `code` ``.
    pub text: String,
    /// The current user's GUID is in Telemost's MentionedUsers for this message.
    #[serde(default)]
    pub personal_mention: bool,
    /// For a thread reply, the time of the parent message.
    pub thread_parent: Option<Timestamp>,
    pub edited: bool,
    pub important: bool,
    pub reactions: Vec<Reaction>,
    pub thread: Option<ThreadSummary>,
    /// Sequence number within the chat (`SeqNo`), needed to mark messages as read.
    #[serde(default)]
    pub seq_no: u64,
    #[serde(default)]
    pub attachments: Vec<Attachment>,
    /// Forwarded messages (`ForwardedMessages`), like a "shared message" in Slack.
    #[serde(default)]
    pub forwarded: Vec<Forwarded>,
    /// Not a text message but Telemost's note that a call in the chat started or ended.
    #[serde(default)]
    pub call: Option<CallNote>,
    /// Not a text message but Telemost's note about the chat itself: created, people added or
    /// removed, someone joined or left.
    #[serde(default)]
    pub system: Option<SystemNote>,
    /// Who read the message: only the user's own messages have it, and only when Telemost sent
    /// it (`ShowReadsCount`); `None` is "not known", not "nobody".
    #[serde(default)]
    pub reads: Option<Reads>,
    /// What the message is besides text and attachments: a voice message, a sticker.
    #[serde(default)]
    pub media: Option<Media>,
}

/// What a message is besides text and attachments.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Media {
    Voice(Voice),
    Sticker(Sticker),
    /// A kind Mostik does not show yet (a poll and the like), or a voice message or sticker that
    /// cannot be read: its text is [`UNSUPPORTED_TEXT`], and it is kept from being edited.
    Unsupported,
}

impl Media {
    /// The voice message, if this is one.
    pub fn voice(&self) -> Option<&Voice> {
        match self {
            Self::Voice(v) => Some(v),
            Self::Sticker(_) | Self::Unsupported => None,
        }
    }
}

/// A sticker (`Plain.Sticker`): a picture from a sticker pack, on Telemost's public file host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sticker {
    pub id: String,
    /// The pack it is from.
    #[serde(default)]
    pub set_id: String,
}

/// Telemost's public file host: sender photos, stickers and reaction pictures, no login needed. The one
/// place it is named, for the interface that shows them and the backend that fetches photos.
pub const PUBLIC_FILES_HOST: &str = "files.messenger.yandex.net";

/// Address of a picture on Telemost's public file host: a sender photo or a sticker, by its
/// `AvatarId` or sticker `id` and `size` (`small`, `middle`). `None` for an id or size that is not
/// a plain path, so it cannot lead elsewhere.
pub fn photo_url(id: &str, size: &str) -> Option<String> {
    let plain = |s: &str| {
        !s.is_empty() && s != "." && s != ".." && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    };
    (id.len() <= 256 && id.split('/').all(plain) && plain(size))
        .then(|| format!("https://{PUBLIC_FILES_HOST}/{id}?size={size}"))
}

impl Sticker {
    /// The picture of the sticker at `size` (`small`, `middle`), as the web client loads it:
    /// `https://files.messenger.yandex.net/<id>?size=<size>`, no login needed. `None` for an id
    /// that is not a plain path, so it cannot lead elsewhere.
    pub fn url(&self, size: &str) -> Option<String> {
        photo_url(&self.id, size)
    }
}

/// A voice message (`Plain.Voice`): an Ogg Opus file with what Telemost made of the speech.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Voice {
    /// File identifier in the Messenger storage (`FileInfo.Id2`), as an attachment's.
    pub file_id: String,
    /// Length in milliseconds.
    pub duration_ms: u64,
    /// Loudness along the message, from 0 to 15, for the bars.
    #[serde(default)]
    pub waveform: Vec<u8>,
    /// The speech as text; empty when there is none.
    #[serde(default)]
    pub text: String,
    /// The text is what Telemost recognized (`WasRecognized`); otherwise it is still at it.
    #[serde(default)]
    pub recognized: bool,
}

/// Who read one of the user's own messages, as far as Telemost says (`ReadsCount`,
/// `RecentUserReads`, `SeenByPartnerMcs`); see [`crate::receipts`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reads {
    /// How many people have read it.
    pub count: u32,
    /// The latest readers, at most three, newest first.
    #[serde(default)]
    pub recent: Vec<UserId>,
    /// A direct chat: when the peer read it, rounded down to the minute.
    #[serde(default)]
    pub peer_seen: Option<Timestamp>,
}

impl Message {
    /// A direct call ringing: a note that only a push brings (history never has it), so it has no
    /// sequence number, must not count as unread and must survive reloading the chat history.
    pub fn is_ringing(&self) -> bool {
        matches!(self.call, Some(CallNote::Ringing { .. }))
    }

    /// A note of Telemost (a call, a change of the chat) rather than a message someone wrote: it
    /// has no text, menu or replies.
    pub fn is_note(&self) -> bool {
        self.call.is_some() || self.system.is_some()
    }

    /// Whether the user can edit the message's text: not a file other than a picture, which
    /// Telemost keeps without text (its caption goes as a message of its own, and a text added
    /// in an edit is dropped); not a voice message, a sticker or a kind Mostik does not show yet
    /// (a poll and the like): an edit sends text only and would put it in their place.
    pub fn editable(&self) -> bool {
        !self.is_note() && self.media.is_none() && !self.attachments.iter().any(|a| a.kind == AttachmentKind::File)
    }

    /// The message this one replies to, with the quoted fragment if there is one.
    pub fn reply_to(&self) -> Option<&Forwarded> {
        match self.forwarded.as_slice() {
            [f] if f.reply => Some(f),
            _ => None,
        }
    }
}

/// The text of a message of a kind Mostik does not show yet (a poll, a contact and the like).
pub const UNSUPPORTED_TEXT: &str = "Message (this type is not supported yet)";

/// A call in the chat started or ended, like Slack's huddle messages. `url` is the meeting link.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CallNote {
    /// The call started. `url` is empty when Telemost does not say: the first call of a group
    /// call chat starts with the chat itself, and nothing in it has the link until the call ends.
    Started { url: String },
    /// Someone is calling the user in a direct chat; it ends with `Ended` like a started call.
    Ringing { url: String },
    Ended {
        url: String,
        /// Why a direct call ended; group calls do not say.
        #[serde(default)]
        reason: Option<CallEndReason>,
        /// How long the call lasted, in seconds: `DurationSeconds` of a direct call. Group calls
        /// do not say; the UI fills it in from the meeting's start when it saw the call end.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        seconds: Option<u64>,
    },
}

impl CallNote {
    /// The meeting link.
    pub fn url(&self) -> &str {
        match self {
            CallNote::Started { url } | CallNote::Ringing { url } | CallNote::Ended { url, .. } => url,
        }
    }
}

/// How long a call lasted, in seconds, from its end note: Telemost's own count for a direct call,
/// else the time since `start`, the call's start note or its meeting's creation.
pub fn call_seconds(end: &Message, start: Option<Timestamp>) -> Option<u64> {
    match &end.call {
        Some(CallNote::Ended {
            seconds: Some(seconds), ..
        }) => Some(*seconds),
        Some(CallNote::Ended { .. }) => start
            .filter(|start| *start < end.ts)
            .map(|start| (end.ts - start) / 1_000_000),
        _ => None,
    }
}

/// A call in a chat as Telemost reports it in `StateSync` `meeting_updated`: on every change while
/// it goes on (people join or leave) and once more when it ends, right before its end note.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Meeting {
    pub chat_id: ChatId,
    /// The meeting link, as in the chat's call notes.
    pub url: String,
    /// When the meeting was created (`create_timestamp`): the start of a group call even when its
    /// start note is not loaded or there is none.
    pub started: Timestamp,
    /// How many people are in the call (`participants_count`).
    pub participants: u32,
    /// The call is over: `status` 2 (0 is "nobody joined yet", 1 "going on").
    pub ended: bool,
    /// Telemost's ordering of updates for this meeting link. Values above JavaScript's safe
    /// integer range cross the UI bridge as decimal strings.
    #[serde(default, skip_serializing_if = "Option::is_none", with = "meeting_version")]
    pub version: Option<u64>,
}

mod meeting_version {
    use serde::{Deserialize, Deserializer, Serializer, de};

    const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;

    pub(super) fn serialize<S: Serializer>(version: &Option<u64>, serializer: S) -> Result<S::Ok, S::Error> {
        match version {
            Some(version) if *version <= MAX_SAFE_INTEGER => serializer.serialize_u64(*version),
            Some(version) => serializer.collect_str(version),
            None => serializer.serialize_none(),
        }
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<u64>, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Version {
            Decimal(String),
            Number(u64),
        }

        match Option::<Version>::deserialize(deserializer)? {
            Some(Version::Decimal(version)) => version.parse().map(Some).map_err(de::Error::custom),
            Some(Version::Number(version)) => Ok(Some(version)),
            None => Ok(None),
        }
    }
}

/// A change of the chat, as Telemost notes it in the chat; the message author is who made it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SystemNote {
    /// The chat was created with this name.
    Created { name: String },
    /// People were added to the chat or removed from it.
    Members { added: Vec<UserId>, removed: Vec<UserId> },
    /// The author joined the chat.
    Joined,
    /// The author left the chat.
    Left,
}

/// Why a direct call ended: Telemost's `MeetingEndedReason`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CallEndReason {
    /// The person called declined.
    Declined,
    /// The caller hung up before an answer.
    Canceled,
    /// Someone left the call.
    Disconnected,
    /// Nobody answered.
    Timeout,
    /// Everyone left.
    Empty,
    Abandoned,
}

impl CallEndReason {
    /// From the numeric `Reason`.
    pub fn from_code(code: u64) -> Option<Self> {
        Some(match code {
            0 => Self::Declined,
            1 => Self::Canceled,
            2 => Self::Disconnected,
            3 => Self::Timeout,
            4 => Self::Empty,
            5 => Self::Abandoned,
            _ => return None,
        })
    }

    /// The call never connected: declined, cancelled or not answered.
    pub fn unanswered(self) -> bool {
        matches!(self, Self::Declined | Self::Canceled | Self::Timeout)
    }
}

/// A thread the user follows (wrote in, started or was mentioned in), like Slack's "Threads".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FollowedThread {
    /// The message that started the thread, in its chat.
    pub parent: Message,
    /// Notification setting of the thread itself, independent of its parent chat.
    pub level: NotifyLevel,
    pub personal_mentions: BTreeSet<Timestamp>,
    /// Replies the user has not read yet.
    pub unread: u32,
    /// Time and number of the last reply: the order of the list and the read marker.
    pub last_ts: Timestamp,
    pub last_seq: u64,
    /// How far the user has read the thread, by the replies' sequence numbers; unknown for a
    /// thread followed during the session until it is read.
    #[serde(default)]
    pub seen_seq: Option<u64>,
    /// The time of the last reply read, as [`Chat::seen_ts`].
    #[serde(default)]
    pub seen_ts: Timestamp,
}

impl FollowedThread {
    /// Whether "Threads" counts it: by the thread's own notifications. Those of its chat are about the
    /// chat: a followed thread there has new replies all the same, as its row in "Threads" says.
    pub fn counts_as_unread(&self) -> bool {
        self.unread > 0 && self.has_replies() && self.level.allows(!self.personal_mentions.is_empty())
    }

    pub fn id(&self) -> Option<ChatId> {
        self.parent.chat_id.thread_id(self.parent.ts)
    }

    /// The list can already include the pushed reply.
    pub fn receive_reply(&mut self, m: &Message, read: bool) {
        let new = if m.seq_no > 0 {
            m.seq_no > self.last_seq
        } else {
            m.ts > self.last_ts
        };
        self.last_ts = self.last_ts.max(m.ts);
        self.last_seq = self.last_seq.max(m.seq_no);
        if read {
            self.read();
        } else if past_seen(self.seen_seq, m.seq_no) {
            if new {
                self.unread = self.unread.saturating_add(1);
            }
            if m.personal_mention {
                self.personal_mentions.insert(m.ts);
            }
        }
    }

    /// Editing an unread reply changes only its mention, never the number of replies.
    pub fn edit_mention(&mut self, ts: Timestamp, seq: u64, personal: bool) {
        if !personal {
            self.personal_mentions.remove(&ts);
        } else if self.unread > 0 && seq > 0 && past_seen(self.seen_seq, seq) {
            self.personal_mentions.insert(ts);
        }
    }

    /// Whether the thread has replies left, so "Threads" shows it: not once all of them are
    /// deleted, though Telemost still has the user follow it. One with no known count has them.
    pub fn has_replies(&self) -> bool {
        self.parent.thread.as_ref().is_none_or(|t| t.reply_count > 0)
    }

    /// A new reply at `ts`: one more in the count, so a thread with all replies deleted is back.
    /// An unknown count stays unknown.
    pub fn add_reply(&mut self, ts: Timestamp) {
        if let Some(t) = self.parent.thread.as_mut() {
            t.reply_count = t.reply_count.saturating_add(1);
            t.last_reply_ts = t.last_reply_ts.max(ts);
        }
    }

    /// A reply deleted: one fewer in the count, and no more unread ones than are left (the reply
    /// may have been an unread one not loaded). The thread stays followed with none left, out of
    /// sight until a new reply.
    pub fn remove_reply(&mut self, ts: Timestamp, unread: bool) {
        if self.personal_mentions.remove(&ts) || unread {
            self.unread = self.unread.saturating_sub(1);
        }
        if let Some(t) = self.parent.thread.as_mut() {
            t.reply_count = t.reply_count.saturating_sub(1);
            self.unread = self.unread.min(t.reply_count);
            if self.unread == 0 {
                self.personal_mentions.clear();
            }
        }
    }

    /// The thread is read up to its last known reply.
    pub fn read(&mut self) {
        self.unread = 0;
        self.personal_mentions.clear();
        self.seen_seq = Some(self.seen_seq.unwrap_or(0).max(self.last_seq));
        self.seen_ts = self.seen_ts.max(self.last_ts);
    }

    /// The thread is read up to reply number `seq` (a read marker of the user's, maybe from another
    /// device): the position only moves forward, and replies after it stay unread. A marker that did
    /// not say how far (`seq` 0) or that reaches the last reply reads it all. Returns whether the
    /// marker changed anything.
    pub fn read_to(&mut self, seq: u64, ts: Timestamp) -> bool {
        let before = (self.unread, self.seen_seq, self.personal_mentions.len());
        if seq == 0 || seq >= self.last_seq {
            self.read();
            // Ahead of the replies known: the reply it points at may come after it.
            self.seen_seq = self.seen_seq.max(Some(seq));
            self.seen_ts = self.seen_ts.max(ts);
        } else if self.seen_seq.is_none_or(|s| seq > s) {
            self.personal_mentions.retain(|at| *at > ts);
            self.unread = self.unread.min(u32::try_from(self.last_seq - seq).unwrap_or(u32::MAX));
            self.seen_seq = Some(seq);
            self.seen_ts = self.seen_ts.max(ts);
        }
        before != (self.unread, self.seen_seq, self.personal_mentions.len())
    }
}

/// Forwarded message: author, time, text and attachments of the original.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Forwarded {
    pub author: UserId,
    pub author_name: String,
    pub ts: Timestamp,
    /// Chat of the original, if known.
    pub chat_id: Option<ChatId>,
    pub text: String,
    #[serde(default)]
    pub attachments: Vec<Attachment>,
    /// The fragment of the original the sender quoted (`ForwardedMessageStyles[].Quote`).
    #[serde(default)]
    pub quote: Option<String>,
    /// The message replies to this one rather than forwards it: Telemost sends a reply as the
    /// only forwarded message from the same chat or thread, or as a quoted one.
    #[serde(default)]
    pub reply: bool,
    /// What the original is besides text and attachments: a voice message, a sticker.
    #[serde(default)]
    pub media: Option<Media>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AttachmentKind {
    Image,
    File,
}

/// A Unicode bidi control: it reorders the text around it, so a file sent as
/// `invoice<U+202E>fdp.exe` would show as `invoiceexe.pdf` (#42).
pub fn is_bidi_control(c: char) -> bool {
    matches!(c, '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

/// A character that changes or hides what text shows without being seen itself: a bidi control,
/// a control character (a line break in a file name), a zero-width space, word joiner or byte
/// order mark, or a Unicode tag (`U+E0000`-`U+E007F`, which can spell whole hidden words). The
/// zero-width joiners stay: scripts and emoji need them.
pub fn is_hidden_control(c: char) -> bool {
    is_bidi_control(c)
        || c.is_control()
        || matches!(c, '\u{200B}' | '\u{2060}' | '\u{FEFF}' | '\u{E0000}'..='\u{E007F}')
}

/// A file name from someone else's message as it is shown and saved: its hidden controls become
/// `_`, so the name reads as it really is (`invoice_fdp.exe`, `report_.pdf` for a name with a
/// line break).
pub fn plain_file_name(name: &str) -> String {
    name.chars()
        .map(|c| if is_hidden_control(c) { '_' } else { c })
        .collect()
}

/// Message attachment: a gallery image or a file. The name has no hidden controls (see
/// [`plain_file_name`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attachment {
    pub kind: AttachmentKind,
    /// File identifier in the Messenger storage (`FileInfo.Id2`).
    pub file_id: String,
    pub name: String,
    pub size: u64,
    pub width: u32,
    pub height: u32,
    /// What the sender's app told of a video file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video: Option<VideoHint>,
}

/// What the sender's app tells of a video file it sends (`PreviewHint.VideoPreview`): the size of
/// its picture and how long it plays, 0 when not said.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct VideoHint {
    pub width: u32,
    pub height: u32,
    pub duration_ms: u64,
}

/// Person's profile from the organization directory (the "Profile" panel).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserProfile {
    pub id: UserId,
    pub display_name: String,
    pub email: Option<String>,
    pub position: Option<String>,
    pub department: Option<String>,
    pub organization: Option<String>,
    pub nickname: Option<String>,
    pub avatar: Option<String>,
}

/// Chat member with a role (`admin`, `member`, `subscriber`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatMember {
    pub profile: UserProfile,
    pub role: String,
}

/// Everything the UI needs for the first render.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    pub me: UserId,
    pub organization: String,
    /// Organization picture (`AvatarId`), like the workspace icon in Slack.
    #[serde(default)]
    pub organization_avatar: Option<String>,
    /// All organizations of the user (`whoami` → `OrganizationInfos`).
    #[serde(default)]
    pub organizations: Vec<Organization>,
    pub users: Vec<User>,
    pub chats: Vec<Chat>,
    pub sections: Vec<Section>,
    pub messages: Vec<Message>,
    /// Messages of the chat list that are deleted, by chat, number and time: the unread counts take in those past
    /// the read position, as Telemost's do, till the UI has noted them.
    #[serde(default)]
    pub deleted: Vec<(ChatId, u64, Timestamp)>,
    /// Telemost chat folders listing their chats by hand, of every organization.
    #[serde(default)]
    pub folders: Vec<ChatFolder>,
    /// The ordered list, not the catalogue or pictures.
    #[serde(default)]
    pub stickers: crate::stickers::StickerSettings,
    /// Settings for thread chats, which arrive separately from the chat list.
    #[serde(default)]
    pub thread_mutings: BTreeMap<ChatId, NotifyLevel>,
    /// Notifications are paused ("Do not disturb").
    #[serde(default)]
    pub paused: Option<Pause>,
}

/// A Telemost chat folder (the `folders` bucket) that lists its chats by hand; Mostik shows it as
/// a sidebar section. Folders by chat type ("Личные", "Новые") are filters and are left out.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatFolder {
    pub id: String,
    /// Organization id the folder belongs to, as the bucket keys it ("0" without one).
    pub org: String,
    /// The name; it may start with the folder's emoji, as `⚠️|Test` (see [`split_chat_icon`]).
    pub name: String,
    pub chats: Vec<ChatId>,
}

impl Snapshot {
    pub fn user(&self, id: &UserId) -> Option<&User> {
        self.users.iter().find(|u| &u.id == id)
    }

    /// People that came with a page, a push or a list: new ones are added, known ones only get
    /// what they lacked (a push may have brought the bare `From` without a photo). Returns whether
    /// anyone was added or updated.
    pub fn learn_users(&mut self, users: Vec<User>) -> bool {
        let mut changed = false;
        for u in users {
            match self.users.iter_mut().find(|x| x.id == u.id) {
                Some(known) => changed |= known.fill_gaps(u),
                None => {
                    self.users.push(u);
                    changed = true;
                }
            }
        }
        changed
    }

    /// The author of a push: it carries their current name and photo, which replace a stand-in
    /// like "Unknown user" and an old picture.
    pub fn learn_author(&mut self, author: User) {
        if let Some(known) = self.users.iter_mut().find(|u| u.id == author.id)
            && author.avatar.is_some()
        {
            known.avatar = author.avatar.clone();
        }
        self.learn_users(vec![author]);
    }

    /// The unread mark for the app icon and how many unread direct messages and mentions are
    /// behind a red one. Muted chats contribute only mentions, if allowed.
    pub fn unread_badge(&self) -> (UnreadBadge, u32) {
        let mut badge = UnreadBadge::None;
        let mut count = 0;
        for ch in &self.chats {
            if ch.kind == ChatKind::Notes {
                continue;
            }
            let urgent = ch.urgent_unread();
            if urgent > 0 {
                badge = UnreadBadge::Mention;
                count += urgent;
            } else if ch.shows_unread() && badge == UnreadBadge::None {
                badge = UnreadBadge::Unread;
            }
        }
        (badge, count)
    }

    pub fn chat(&self, id: &ChatId) -> Option<&Chat> {
        self.chats.iter().find(|c| &c.id == id)
    }

    /// Whether a message to `chat` can go without a sound, as in the official client: not to
    /// "Notes" or a bot, and not to a chat that is not known.
    pub fn can_send_silent(&self, chat: &ChatId) -> bool {
        match self.chat(chat).map(|ch| &ch.kind) {
            Some(ChatKind::Notes) | None => false,
            Some(ChatKind::Direct { peer }) => !self.user(peer).is_some_and(|u| u.is_robot),
            Some(_) => true,
        }
    }

    /// Who can be mentioned: known people and the public group chats in the list (the user is in all of them).
    pub fn mention_names(&self) -> crate::markup::MentionNames {
        crate::markup::MentionNames {
            people: self.users.iter().map(|u| u.display_name.clone()).collect(),
            channels: self.mention_channels(),
            ids: self
                .users
                .iter()
                .filter(|u| u.has_name())
                .map(|u| (u.id.0.clone(), u.display_name.clone()))
                .collect(),
        }
    }

    /// Whether message `ts` of `chat` (a reply in thread `parent`, or a feed message) is still
    /// unread, so that deleting it lowers the `unread` count: a message deleted after it came must
    /// not leave the chat unread with nothing to read in it. Telemost counts unread messages by
    /// sequence numbers, so it is the message numbered above `seen_seq`, the user's read position
    /// ([`Chat::seen_seq`], [`FollowedThread::seen_seq`]), unless the count never took it in
    /// (`uncounted`, see [`Chat::uncounted`]): neither a gap in the loaded history (after a
    /// reconnection) nor earlier deletions change that. Own messages, ones without a number and
    /// any message while the position is unknown never count: a wrong guess would take the count
    /// of a message that is still unread.
    pub fn among_unread(
        &self,
        chat: &ChatId,
        parent: Option<Timestamp>,
        ts: Timestamp,
        unread: u32,
        seen_seq: Option<u64>,
        uncounted: &[u64],
    ) -> bool {
        self.messages
            .iter()
            .find(|m| &m.chat_id == chat && m.thread_parent == parent && m.ts == ts)
            .is_some_and(|m| self.counted_unread(m, unread, seen_seq, uncounted))
    }

    /// Whether message `m`, loaded or not any more, is one the `unread` count takes in, by the read
    /// position `seen_seq` and the numbers the count did not take in (see [`Snapshot::among_unread`]).
    pub fn counted_unread(&self, m: &Message, unread: u32, seen_seq: Option<u64>, uncounted: &[u64]) -> bool {
        seen_seq
            .is_some_and(|seen| unread > 0 && m.seq_no > seen && m.author != self.me && !uncounted.contains(&m.seq_no))
    }

    /// The unread messages and mentions of `chat` above the user's read position, from its loaded
    /// feed, as [`Snapshot::among_unread`] tells them: not the user's own, not ones the count did
    /// not take in ([`Chat::uncounted`]), and not one of `deleted`, the numbers of its messages
    /// deleted this session (a copy may come back with a snapshot taken before the deletion).
    /// `None` while the position is unknown. See [`UnreadCount`] for when it is exact.
    pub fn count_unread(&self, chat: &ChatId, deleted: &[u64]) -> Option<UnreadCount> {
        let ch = self.chat(chat)?;
        let seen = ch.seen_seq?;
        let gone: std::collections::HashSet<u64> = deleted.iter().copied().filter(|n| *n > seen).collect();
        let mentions_me = self.mention_check();
        let mut numbers = std::collections::HashSet::new();
        let mut unread = 0u32;
        let mut unloaded = ch.personal_mentions.clone();
        let mut unloaded_others = ch.other_mentions.clone();
        let mut other_mentions = BTreeSet::new();
        let mut personal_mentions = BTreeSet::new();
        for m in self
            .messages
            .iter()
            .filter(|m| &m.chat_id == chat && m.thread_parent.is_none())
        {
            let listed = unloaded.remove(&m.ts);
            unloaded_others.remove(&m.ts);
            if m.seq_no <= seen {
                continue;
            }
            let twice = !numbers.insert(m.seq_no);
            if twice
                || gone.contains(&m.seq_no)
                || m.author == self.me
                || m.is_ringing()
                || ch.uncounted.contains(&m.seq_no)
            {
                continue;
            }
            unread = unread.saturating_add(1);
            if listed || m.personal_mention {
                personal_mentions.insert(m.ts);
            } else if mentions_me(&m.text) {
                other_mentions.insert(m.ts);
            }
        }
        let last = numbers.iter().copied().fold(ch.last_seq, u64::max);
        let gone_here = gone.iter().filter(|n| **n <= last).count() as u64;
        numbers.extend(gone.iter().filter(|n| **n <= last));
        let span = last.saturating_sub(seen);
        let exact = numbers.len() as u64 == span;
        let unread = if exact {
            unread
        } else {
            // Only a gap in the unread feed can still contain a mention known from before.
            personal_mentions.extend(unloaded);
            other_mentions.extend(unloaded_others);
            u32::try_from(span - gone_here).unwrap_or(u32::MAX).max(unread)
        };
        Some(UnreadCount {
            unread,
            other_mentions,
            personal_mentions,
            exact,
        })
    }

    /// The time a read marker of `chat`, or of the thread of its message `thread`, reaches: `ts`, which
    /// Telemost may leave out (0), or that of the last message loaded up to its number `seq`.
    pub fn read_through(&self, chat: &ChatId, thread: Option<Timestamp>, seq: u64, ts: Timestamp) -> Timestamp {
        self.messages
            .iter()
            .filter(|m| &m.chat_id == chat && m.thread_parent == thread && m.seq_no > 0 && m.seq_no <= seq)
            .map(|m| m.ts)
            .fold(ts, Timestamp::max)
    }

    /// The user read `chat` up to message number `seq` (a read marker of their own, maybe from
    /// another device): the position only moves forward, and messages after it stay unread,
    /// counted as [`Snapshot::count_unread`] tells, never more than before. The marker of where the
    /// position is already takes out of the counts what is read by it: the user's own message
    /// moves the position before its marker comes ([`crate::apply::add_message`]). A marker that did not
    /// say how far (`seq` 0) or that reaches the latest message reads the whole chat. `deleted`
    /// are the numbers of its messages deleted this session. Returns whether anything changed.
    pub fn read_chat_to(&mut self, chat: &ChatId, seq: u64, ts: Timestamp, deleted: &[u64]) -> bool {
        let Some(before) = self.chat(chat).cloned() else {
            return false;
        };
        let latest = self
            .messages
            .iter()
            .filter(|m| &m.chat_id == chat && m.thread_parent.is_none())
            .map(|m| m.seq_no)
            .fold(before.last_seq, u64::max);
        if seq == 0 || seq >= latest {
            self.read_chat(chat);
            // A marker ahead of what is known keeps its number: the message it points at may come
            // after it, and is read then.
            if let Some(ch) = self.chats.iter_mut().find(|ch| &ch.id == chat) {
                ch.seen_seq = ch.seen_seq.max(Some(seq));
                ch.seen_ts = ch.seen_ts.max(ts);
            }
        } else if before.seen_seq.is_none_or(|s| seq >= s) {
            let through = self.read_through(chat, None, seq, ts);
            if let Some(ch) = self.chats.iter_mut().find(|ch| &ch.id == chat) {
                ch.seen_seq = Some(seq);
                ch.seen_ts = ch.seen_ts.max(through);
                ch.uncounted.retain(|n| *n > seq);
                ch.personal_mentions.retain(|at| *at > through);
                ch.other_mentions.retain(|at| *at > through);
            }
            if let Some(n) = self.count_unread(chat, deleted)
                && let Some(ch) = self.chats.iter_mut().find(|ch| &ch.id == chat)
            {
                let moved = before.seen_seq != Some(seq);
                ch.unread = if n.exact && moved {
                    n.unread
                } else {
                    ch.unread.min(n.unread)
                };
                ch.personal_mentions = n.personal_mentions;
                ch.other_mentions = n.other_mentions;
            }
        }
        self.chat(chat) != Some(&before)
    }

    /// The user has read `chat` to its end: no unread messages or mentions, and the read position
    /// at the latest message known, loaded or counted.
    pub fn read_chat(&mut self, chat: &ChatId) {
        let loaded = self
            .messages
            .iter()
            .filter(|m| &m.chat_id == chat && m.thread_parent.is_none())
            .map(|m| m.seq_no)
            .max()
            .unwrap_or(0);
        if let Some(ch) = self.chats.iter_mut().find(|ch| &ch.id == chat) {
            ch.unread = 0;
            ch.personal_mentions.clear();
            ch.other_mentions.clear();
            ch.seen_seq = Some(ch.seen_seq.unwrap_or(0).max(ch.last_seq).max(loaded));
            ch.seen_ts = ch.seen_ts.max(ch.last_ts);
            ch.uncounted.clear();
        }
    }

    /// Whether `text` mentions the user: by id, by name or with `@all`.
    pub fn mentions_me(&self, text: &str) -> bool {
        self.mention_check()(text)
    }

    /// [`Snapshot::mentions_me`] of many texts: the names are gathered once, and only for one with an `@`.
    pub fn mention_check(&self) -> impl Fn(&str) -> bool {
        let names = std::cell::OnceCell::new();
        move |text| {
            if !text.contains('@') {
                return false;
            }
            let name = self.user(&self.me).map_or("", |u| u.display_name.as_str());
            let me = crate::markup::Me { id: &self.me.0, name };
            names
                .get_or_init(|| self.mention_names())
                .with(|who| crate::markup::mentions_me(text, who, me))
        }
    }

    /// Text without markup for previews, with the names of the people mentioned as `@<guid>`.
    pub fn plain(&self, text: &str) -> String {
        if !text.contains('@') {
            return crate::markup::plain(text, &Default::default());
        }
        let ids: Vec<(&str, &str)> = self
            .users
            .iter()
            .filter(|u| u.has_name())
            .map(|u| (u.id.0.as_str(), u.display_name.as_str()))
            .collect();
        crate::markup::plain(
            text,
            &crate::markup::Mentionable {
                ids: &ids,
                ..Default::default()
            },
        )
    }

    /// Names of the public group chats in the list, which `@<name>` mentions.
    pub fn mention_channels(&self) -> Vec<String> {
        self.chats
            .iter()
            .filter(|c| c.kind == ChatKind::Group { public: true } && !c.name.is_empty())
            .map(|c| c.name.clone())
            .collect()
    }

    /// Chat feed messages without thread replies, oldest first.
    pub fn channel_messages(&self, chat: &ChatId) -> Vec<&Message> {
        let mut list: Vec<&Message> = self
            .messages
            .iter()
            .filter(|m| &m.chat_id == chat && m.thread_parent.is_none())
            .collect();
        list.sort_by_key(|m| m.ts);
        list
    }

    /// Calls going on in chats, with their links: the latest call note of a chat among the
    /// loaded messages says the call started and nothing yet says it ended.
    pub fn active_calls(&self) -> std::collections::BTreeMap<ChatId, String> {
        let mut last: std::collections::BTreeMap<&ChatId, (Timestamp, &CallNote)> = Default::default();
        for m in self.messages.iter().filter(|m| m.thread_parent.is_none()) {
            if let Some(note) = &m.call
                && last.get(&m.chat_id).is_none_or(|(ts, _)| m.ts >= *ts)
            {
                last.insert(&m.chat_id, (m.ts, note));
            }
        }
        last.into_iter()
            .filter_map(|(chat, (_, note))| match note {
                CallNote::Started { url } | CallNote::Ringing { url } => Some((chat.clone(), url.clone())),
                CallNote::Ended { .. } => None,
            })
            .collect()
    }

    /// Thread replies, oldest first.
    pub fn thread_replies(&self, chat: &ChatId, parent: Timestamp) -> Vec<&Message> {
        let mut list: Vec<&Message> = self
            .messages
            .iter()
            .filter(|m| &m.chat_id == chat && m.thread_parent == Some(parent))
            .collect();
        list.sort_by_key(|m| m.ts);
        list
    }

    /// Authors of the loaded replies in the thread of message `parent`, the one who replied last
    /// first: Telemost does not say who took part in a thread.
    pub fn thread_participants(&self, chat: &ChatId, parent: Timestamp) -> Vec<UserId> {
        latest_authors(
            self.messages
                .iter()
                .filter(|m| &m.chat_id == chat && m.thread_parent == Some(parent)),
        )
    }
}

/// The authors of `replies`, each once, the one who replied last first.
pub fn latest_authors<'a>(replies: impl IntoIterator<Item = &'a Message>) -> Vec<UserId> {
    let mut list: Vec<&Message> = replies.into_iter().collect();
    list.sort_by_key(|m| std::cmp::Reverse(m.ts));
    let mut seen = std::collections::HashSet::new();
    list.into_iter()
        .filter(|m| seen.insert(&m.author))
        .map(|m| m.author.clone())
        .collect()
}

impl ThreadSummary {
    /// Keeps what this session knows about a thread when Telemost sends the parent again:
    /// Telemost names no participants, and its reply count (the thread's last `SeqNo`) still
    /// counts deleted replies, so a lower known count stands until newer replies come.
    pub fn keep_known(&mut self, known: &ThreadSummary) {
        if self.participants.is_empty() {
            self.participants = known.participants.clone();
        }
        if self.last_reply_ts <= known.last_reply_ts {
            self.reply_count = self.reply_count.min(known.reply_count);
        }
    }

    /// Takes what the summary of a page, `page`, knows more of a thread whose last replies came by pushes,
    /// maybe the only ones counted here: the larger count, and one more for a page from before the last reply;
    /// the people not here, last.
    pub fn join_page(&mut self, page: ThreadSummary) {
        let missed = u32::from(page.last_reply_ts < self.last_reply_ts && self.reply_count > 0);
        self.reply_count = self.reply_count.max(page.reply_count.saturating_add(missed));
        self.last_reply_ts = self.last_reply_ts.max(page.last_reply_ts);
        for u in page.participants {
            if !self.participants.contains(&u) {
                self.participants.push(u);
            }
        }
    }

    /// `author` replied at `ts`: first among the participants when it is the thread's latest reply
    /// (a push that comes late does not put its author before those who replied since), else
    /// among them where they were, or last.
    pub fn replied(&mut self, author: &UserId, ts: Timestamp) {
        if ts >= self.last_reply_ts {
            self.participants.retain(|a| a != author);
            self.participants.insert(0, author.clone());
        } else if !self.participants.contains(author) {
            self.participants.push(author.clone());
        }
        self.last_reply_ts = self.last_reply_ts.max(ts);
    }
}

/// The notification sound the system plays itself, by its own settings: silent in its "Do not disturb".
pub const SYSTEM_SOUND: &str = "system";

/// Notification sounds the preferences offer, in their order there; `none` is silence, for [`SYSTEM_SOUND`]
/// the system is asked. The desktop app has a file for each of the others (rendered by `scripts/sounds.py`).
pub const NOTIFICATION_SOUNDS: [&str; 9] = [
    "marimba",
    "chime",
    "drop",
    "knock",
    "glass",
    "electric_piano",
    "retro",
    SYSTEM_SOUND,
    "none",
];

/// What a chat notifies about, as in Slack: everything, mentions only or nothing. Telemost
/// keeps it in the `chat_mutings` bucket as `{mute, mute_mentions}`; its web client only
/// switches `mute`, which here is "mentions only".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotifyLevel {
    All,
    Mentions,
    Nothing,
}

impl NotifyLevel {
    /// Shared by unread totals and desktop notifications.
    pub fn allows(self, personal: bool) -> bool {
        match self {
            Self::All => true,
            Self::Mentions => personal,
            Self::Nothing => false,
        }
    }

    /// `(mute, mute_mentions)` for the bucket.
    pub fn flags(self) -> (bool, bool) {
        match self {
            NotifyLevel::All => (false, false),
            NotifyLevel::Mentions => (true, false),
            NotifyLevel::Nothing => (true, true),
        }
    }

    pub fn from_flags(mute: bool, mute_mentions: bool) -> Self {
        match (mute, mute_mentions) {
            (false, _) => NotifyLevel::All,
            (true, false) => NotifyLevel::Mentions,
            (true, true) => NotifyLevel::Nothing,
        }
    }
}

/// The unread mark on the app icon, as in Slack: none, a dot for unread messages, or a red mark
/// for unread direct messages and mentions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnreadBadge {
    #[default]
    None,
    /// Unread messages in chats that notify about everything.
    Unread,
    /// An unread direct message or mention.
    Mention,
}

/// Whether a message (or a thread reply) numbered `seq` is past the read position `seen`, so it
/// may be unread: one at or before the position never is, even if it comes after the read marker
/// that put the position there. One without a number, or with the position unknown, may be.
pub fn past_seen(seen: Option<u64>, seq: u64) -> bool {
    seq == 0 || seen.is_none_or(|s| seq > s)
}

/// The unread messages and mentions of a chat counted by [`Snapshot::count_unread`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnreadCount {
    pub unread: u32,
    /// [`Chat::other_mentions`].
    pub other_mentions: BTreeSet<Timestamp>,
    pub personal_mentions: BTreeSet<Timestamp>,
    /// Every number above the read position is a loaded message or a deleted one: the count is
    /// exact. Otherwise `unread` is Telemost's count (the numbers above the position) less the
    /// deletions known. Personal mentions can also come from outside the loaded feed.
    pub exact: bool,
}

impl Chat {
    /// A chat with no name, members, messages or settings yet. What is known goes in with struct
    /// update syntax.
    pub fn new(id: ChatId, kind: ChatKind) -> Self {
        Self {
            id,
            kind,
            name: String::new(),
            description: None,
            member_count: 0,
            unread: 0,
            other_mentions: Default::default(),
            personal_mentions: Default::default(),
            muted: false,
            mute_mentions: false,
            last_ts: 0,
            pinned: None,
            organizations: vec![],
            peer_seen_ts: 0,
            last_seq: 0,
            seen_seq: None,
            seen_ts: 0,
            uncounted: vec![],
            role: None,
        }
    }

    /// Whether the user may do `right` here: as far as known, so a chat without a known role
    /// allows everything, and Telemost has the last word.
    pub fn can(&self, right: Right) -> bool {
        self.role.is_none_or(|r| r.can(right))
    }

    /// Whether the user may write here: in the chat itself, or with `thread` in its threads.
    pub fn can_post(&self, thread: bool) -> bool {
        self.can(if thread { Right::WriteToThread } else { Right::Write })
    }

    pub fn can_send_stickers(&self, thread: bool) -> bool {
        self.can_post(thread) && self.can(Right::SendStickers)
    }

    /// A role that came now (a push): taken unless the known one is newer.
    pub fn take_role(&mut self, role: MyRole) {
        if self.role.is_none_or(|old| !old.newer_than(&role)) {
            self.role = Some(role);
        }
    }

    /// A role known from before (held, or from the old snapshot): taken only if newer than the
    /// chat's, which came later.
    pub fn keep_newer_role(&mut self, known: MyRole) {
        if self.role.is_none_or(|r| known.newer_than(&r)) {
            self.role = Some(known);
        }
    }

    /// Whether a message here can go as important: not in a channel (Telemost does not take it
    /// there), and with the right to.
    pub fn can_mark_important(&self) -> bool {
        self.kind != ChatKind::Broadcast && self.can(Right::MarkAsImportant)
    }

    /// Whether the user may start a call here, as Telemost's own client decides it: in a group with
    /// the right to, which its admins may take from members, never in a channel, and there is no one
    /// to call in the chat with oneself.
    pub fn can_start_call(&self) -> bool {
        match self.kind {
            ChatKind::Group { .. } => self.can(Right::ManageMeetings),
            ChatKind::Direct { .. } => true,
            ChatKind::Broadcast | ChatKind::Notes => false,
        }
    }

    /// The Telemost sidebar section the chat belongs to by its kind: `dms`, `meetings` or
    /// `channels`.
    pub fn home_section(&self) -> &'static str {
        match self.kind {
            ChatKind::Direct { .. } | ChatKind::Notes => "dms",
            _ if self.id.is_meeting() => "meetings",
            _ => "channels",
        }
    }

    /// How many unread feed messages mention the user, `@all` included.
    pub fn mentions(&self) -> u32 {
        self.personal_mentions.union(&self.other_mentions).count() as u32
    }

    /// Whether the message sent at `ts` is one of the unread mentions known.
    pub fn mentioned_at(&self, ts: Timestamp) -> bool {
        self.personal_mentions.contains(&ts) || self.other_mentions.contains(&ts)
    }

    /// Mentions that count in the sidebar, Activity and the app badge: also `@all` in a chat that
    /// notifies of mentions only, as in Slack.
    pub fn counted_mentions(&self) -> u32 {
        match self.notify_level() {
            NotifyLevel::All | NotifyLevel::Mentions => self.mentions(),
            NotifyLevel::Nothing => 0,
        }
    }

    /// Whether this chat counts as unread in the window title and sidebar.
    pub fn shows_unread(&self) -> bool {
        (!self.muted && self.unread > 0) || self.counted_mentions() > 0
    }

    /// Every unread message of an unmuted direct chat is for the user, mentioned or not.
    pub fn urgent_unread(&self) -> u32 {
        if !self.muted && matches!(self.kind, ChatKind::Direct { .. }) {
            self.unread.max(self.mentions())
        } else {
            self.counted_mentions()
        }
    }

    /// The number at the right of a sidebar chat and whether it is a quiet (grey) one. What is
    /// for the user counts in red, as the app icon counts it (see [`Chat::urgent_unread`]).
    /// Other unread messages count in grey unless muted.
    pub fn unread_count(&self) -> Option<(u32, bool)> {
        let urgent = self.urgent_unread();
        if urgent > 0 {
            return Some((urgent, false));
        }
        self.shows_unread().then_some((self.unread, true))
    }

    /// Unread messages but no number: the grey dot of a muted chat, in place of the count it does
    /// not get, as Slack marks such a channel. A mention is an unread message too.
    pub fn unread_muted(&self) -> bool {
        self.unread.max(self.mentions()) > 0 && self.unread_count().is_none()
    }

    pub fn notify_level(&self) -> NotifyLevel {
        NotifyLevel::from_flags(self.muted, self.mute_mentions)
    }

    pub fn set_notify_level(&mut self, level: NotifyLevel) {
        (self.muted, self.mute_mentions) = level.flags();
    }

    /// The emoji a group or channel name starts with (see [`split_chat_icon`]).
    pub fn icon(&self) -> Option<&str> {
        match self.kind {
            ChatKind::Group { .. } | ChatKind::Broadcast => split_chat_icon(&self.name).0,
            ChatKind::Direct { .. } | ChatKind::Notes => None,
        }
    }
}

/// A group or folder name may start with its emoji, as `⚠️|Test`: Telemost has no emoji icons,
/// so Mostik shows the emoji in place of `#`, like the emoji of a section in Slack, and the rest
/// as the name.
pub fn split_chat_icon(name: &str) -> (Option<&str>, &str) {
    if let Some((icon, rest)) = name.split_once('|') {
        let (icon, rest) = (icon.trim(), rest.trim());
        // Emoji only: no letters, digits or ASCII, and short (one emoji, maybe with modifiers).
        let emoji = !icon.is_empty()
            && icon.chars().count() <= 10
            && icon
                .chars()
                .all(|c| !c.is_ascii() && !c.is_alphanumeric() && !c.is_whitespace());
        if emoji && !rest.is_empty() {
            return (Some(icon), rest);
        }
    }
    (None, name)
}

/// The name Telemost keeps for a group or folder with emoji `icon`: `⚠️|Test`. The inverse of
/// [`split_chat_icon`] for the pairs it gives: `join_chat_icon(None, "⚠️|Test")` splits into
/// `(Some("⚠️"), "Test")`.
pub fn join_chat_icon(icon: Option<&str>, name: &str) -> String {
    match icon {
        Some(icon) => format!("{icon}|{name}"),
        None => name.to_owned(),
    }
}

/// A group name for plain text, such as a notification: `⚠️ Test` for `⚠️|Test`.
pub fn group_label(name: &str) -> String {
    match split_chat_icon(name) {
        (Some(emoji), rest) => format!("{emoji} {rest}"),
        (None, name) => name.to_owned(),
    }
}

/// A chat's title in plain text, as a notification shows it: the person's name for a direct
/// chat (`peer_name`, found by the caller), the group name with its emoji as `⚠️ Test` for the
/// rest. The window shows the name without the emoji instead (see [`chat_title`]).
pub fn notification_title(chat: &Chat, peer_name: Option<&str>) -> String {
    match chat.kind {
        ChatKind::Direct { .. } => peer_name.unwrap_or_default().to_owned(),
        _ => group_label(&chat.name),
    }
}

/// Display name of a chat: the peer's name for a direct chat, a group name without its emoji.
pub fn chat_title(snapshot: &Snapshot, chat: &Chat) -> String {
    match &chat.kind {
        ChatKind::Direct { peer } => snapshot
            .user(peer)
            .map(|u| u.display_name.clone())
            .unwrap_or_else(|| chat.name.clone()),
        _ => split_chat_icon(&chat.name).1.to_owned(),
    }
}

/// Slack shows consecutive messages from one author within 5 minutes without an avatar.
pub const GROUPING_WINDOW_MCS: Timestamp = 5 * 60 * 1_000_000;

/// Whether `next` continues the visual group started by `prev`: of the same author, less than `window` apart
/// ([`GROUPING_WINDOW_MCS`]). Notes of calls and chat changes stand apart and never join a group.
pub fn continues_group(prev: Option<&Message>, next: &Message, window: Timestamp) -> bool {
    match prev {
        Some(_) if next.is_note() => false,
        Some(p) if p.is_note() => false,
        Some(p) => p.author == next.author && next.ts.saturating_sub(p.ts) < window,
        None => false,
    }
}

#[cfg(test)]
mod chat_icon_tests {
    use super::*;

    #[test]
    fn group_name_with_emoji() {
        assert_eq!(split_chat_icon("⚠️|Test"), (Some("⚠️"), "Test"));
        assert_eq!(split_chat_icon("🚀 | Релизы"), (Some("🚀"), "Релизы"));
        assert_eq!(split_chat_icon("👩‍💻|dev"), (Some("👩‍💻"), "dev"));
        // Not an emoji, or nothing after it: the name stays whole.
        assert_eq!(split_chat_icon("a|b"), (None, "a|b"));
        assert_eq!(split_chat_icon("Отдел|Продажи"), (None, "Отдел|Продажи"));
        assert_eq!(split_chat_icon("⚠️|"), (None, "⚠️|"));
        assert_eq!(split_chat_icon("plain"), (None, "plain"));
        assert_eq!(group_label("⚠️|Test"), "⚠️ Test");
        assert_eq!(group_label("a|b"), "a|b");
    }

    #[test]
    fn a_name_with_an_icon_goes_back_and_forth() {
        assert_eq!(join_chat_icon(Some("⚠️"), "Test"), "⚠️|Test");
        assert_eq!(join_chat_icon(None, "Test"), "Test");
        for (icon, name) in [
            (Some("⚠️"), "Test"),
            (Some("🚀"), "Релизы"),
            (Some("👩‍💻"), "dev"),
            (None, "Test"),
            (None, "a|b"),
        ] {
            assert_eq!(split_chat_icon(&join_chat_icon(icon, name)), (icon, name));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The rights by name of two pushes of 2026-11-24 make the masks the chat list had for the
    /// same chats: the bits of the names are right.
    #[test]
    fn rights_by_name_match_the_chat_list_masks() {
        let group = [
            "leave",
            "read",
            "write",
            "add_users",
            "list_members",
            "mark_as_important",
            "edit_message",
            "write_to_thread",
            "manage_meetings",
            "send_stickers",
            "send_reactions",
            "send_attachments",
            "download_files",
            "make_ext_call",
            "share",
        ];
        assert_eq!(MyRole::rights_of(group), 16631118);
        let thread = [
            "leave",
            "read",
            "write",
            "mark_as_important",
            "edit_message",
            "send_stickers",
            "send_reactions",
            "send_attachments",
            "download_files",
            "share",
        ];
        assert_eq!(MyRole::rights_of(thread), 12338190);
        assert_eq!(MyRole::rights_of(["read", "no_such_right"]), 1 << 2);
    }

    #[test]
    fn a_notification_title_by_kind() {
        let titled = |kind, name: &str, peer: Option<&str>| {
            let ch = Chat {
                name: name.into(),
                ..crate::testing::chat("c", kind)
            };
            notification_title(&ch, peer)
        };
        assert_eq!(titled(group(), "⚠️|Test", None), "⚠️ Test");
        assert_eq!(titled(group(), "Test", None), "Test");
        assert_eq!(titled(ChatKind::Broadcast, "📢|News", None), "📢 News");
        assert_eq!(titled(direct(), "", Some("Иван")), "Иван");
        assert_eq!(titled(direct(), "", None), "");
        assert_eq!(titled(ChatKind::Notes, "Notes", None), "Notes");
        // "Notes" keeps its emoji like a group (the window title drops it).
        assert_eq!(titled(ChatKind::Notes, "📝|Notes", None), "📝 Notes");
    }

    #[test]
    fn calls_are_started_where_telemost_allows() {
        let chat = crate::testing::chat;
        let no_meetings = Some(MyRole {
            admin: false,
            rights: !(1 << (Right::ManageMeetings as u32)),
            version: 1,
        });
        let peer = ChatKind::Direct {
            peer: UserId("u".into()),
        };
        assert!(chat("group", group()).can_start_call());
        assert!(chat("direct", peer.clone()).can_start_call());
        assert!(!chat("channel", ChatKind::Broadcast).can_start_call());
        assert!(!chat("notes", ChatKind::Notes).can_start_call());
        let without_right = |kind| Chat {
            role: no_meetings,
            ..chat("no-right", kind)
        };
        assert!(!without_right(group()).can_start_call());
        let all_rights = |kind| Chat {
            role: Some(MyRole {
                admin: true,
                rights: !0,
                version: 1,
            }),
            ..chat("admin", kind)
        };
        assert!(all_rights(group()).can_start_call());
        assert!(!all_rights(ChatKind::Broadcast).can_start_call());
        assert!(without_right(peer).can_start_call());
    }

    #[test]
    fn silent_and_important_messages_by_chat() {
        let mut bot = User::named(UserId("bot".into()), "Bot");
        bot.is_robot = true;
        let human = User::named(UserId("u".into()), "Иван");
        let mut s = snapshot_with(vec![bot, human]);
        let peer = |id: &str| ChatKind::Direct {
            peer: UserId(id.into()),
        };
        let no_important = MyRole {
            admin: false,
            rights: !(1 << (Right::MarkAsImportant as u32)),
            version: 1,
        };
        s.chats = vec![
            crate::testing::chat("group", group()),
            crate::testing::chat("channel", ChatKind::Broadcast),
            crate::testing::chat("notes", ChatKind::Notes),
            crate::testing::chat("with-bot", peer("bot")),
            crate::testing::chat("with-human", peer("u")),
            Chat {
                role: Some(no_important),
                ..crate::testing::chat("no-right", group())
            },
        ];
        // (chat, can_send_silent, can_mark_important)
        for (id, silent, important) in [
            ("group", true, true),
            ("channel", true, false),
            ("notes", false, true),
            ("with-bot", false, true),
            ("with-human", true, true),
            ("no-right", true, false),
            ("unknown", false, false),
        ] {
            let id = ChatId(id.into());
            assert_eq!(s.can_send_silent(&id), silent, "silent {}", id.0);
            assert_eq!(
                s.chat(&id).is_some_and(|ch| ch.can_mark_important()),
                important,
                "important {}",
                id.0
            );
        }
    }

    #[test]
    fn a_personal_chat_id_is_two_guids() {
        for (id, personal) in [
            ("0/0/<uuid>", false),
            ("1/2/<uuid>", false),
            ("a_b", true),
            ("a_a", true),
            ("ab", false),
            ("a_", false),
            ("a_b_c", false),
        ] {
            assert_eq!(ChatId(id.into()).is_personal(), personal, "{id}");
        }
    }

    fn counted(kind: ChatKind, unread: u32, mentions: u32, level: NotifyLevel) -> Chat {
        let mut ch = Chat {
            unread,
            other_mentions: (1..=mentions.into()).collect(),
            ..crate::testing::chat("c", kind)
        };
        ch.set_notify_level(level);
        ch
    }

    fn group() -> ChatKind {
        ChatKind::Group { public: true }
    }

    fn direct() -> ChatKind {
        ChatKind::Direct {
            peer: UserId("u".into()),
        }
    }

    #[test]
    fn unread_shows_when_there_is_some_and_the_chat_is_not_muted() {
        // (unread, muted, mute_mentions, shows_unread)
        for (unread, muted, mute_mentions, shows) in [
            (0, false, false, false),
            (3, false, false, true),
            (3, true, false, false),
            (3, true, true, false),
        ] {
            let ch = Chat {
                unread,
                muted,
                mute_mentions,
                ..crate::testing::chat("c", group())
            };
            assert_eq!(ch.shows_unread(), shows, "{unread} {muted} {mute_mentions}");
        }
    }

    #[test]
    fn unread_counts() {
        let chat = counted;
        assert_eq!(chat(group(), 0, 0, NotifyLevel::All).unread_count(), None);
        assert_eq!(chat(group(), 5, 0, NotifyLevel::All).unread_count(), Some((5, true)));
        assert_eq!(chat(group(), 5, 2, NotifyLevel::All).unread_count(), Some((2, false)));
        assert_eq!(chat(group(), 5, 0, NotifyLevel::Mentions).unread_count(), None);
        assert_eq!(
            chat(group(), 5, 1, NotifyLevel::Mentions).unread_count(),
            Some((1, false))
        );
        // A count that lost one keeps the personal mentions known.
        let personal = Chat {
            personal_mentions: BTreeSet::from([1]),
            ..chat(group(), 5, 0, NotifyLevel::Mentions)
        };
        assert_eq!(personal.unread_count(), Some((1, false)));
        assert_eq!(chat(direct(), 3, 0, NotifyLevel::All).unread_count(), Some((3, false)));
        assert_eq!(chat(direct(), 3, 0, NotifyLevel::Nothing).unread_count(), None);
        // The grey dot: unread messages that get no count.
        assert!(chat(group(), 5, 0, NotifyLevel::Mentions).unread_muted());
        assert!(chat(direct(), 3, 0, NotifyLevel::Nothing).unread_muted());
        assert!(!chat(group(), 5, 0, NotifyLevel::All).unread_muted());
        assert!(!chat(group(), 5, 1, NotifyLevel::Mentions).unread_muted());
        assert!(!chat(group(), 0, 0, NotifyLevel::Nothing).unread_muted());
    }

    /// What is for the user, by kind and level; the app icon and the sidebar count it the same.
    #[test]
    fn urgent_unread_by_kind_and_level() {
        use NotifyLevel::{All, Mentions, Nothing};
        // (kind, level, unread, mentions, urgent_unread, unread_count, unread_muted)
        let table = [
            (direct(), All, 3, 0, 3, Some((3, false)), false),
            (direct(), Mentions, 3, 0, 0, None, true),
            (group(), All, 3, 0, 0, Some((3, true)), false),
            (group(), All, 3, 1, 1, Some((1, false)), false),
            (group(), Mentions, 3, 1, 1, Some((1, false)), false),
            (group(), Mentions, 0, 1, 1, Some((1, false)), false),
            (direct(), Mentions, 3, 1, 1, Some((1, false)), false),
            (ChatKind::Broadcast, Mentions, 3, 1, 1, Some((1, false)), false),
            // A chat that notifies about nothing shows no count, only the grey dot, mentions or not.
            (group(), Nothing, 3, 1, 0, None, true),
            (group(), Nothing, 0, 1, 0, None, true),
            (group(), Mentions, 3, 0, 0, None, true),
            (ChatKind::Notes, All, 2, 0, 0, Some((2, true)), false),
            (ChatKind::Notes, All, 2, 1, 1, Some((1, false)), false),
            // More mentions than unread messages: the mentions count.
            (direct(), All, 1, 2, 2, Some((2, false)), false),
            // Nor does a direct chat that notifies about nothing.
            (direct(), Nothing, 3, 1, 0, None, true),
        ];
        for (i, (kind, level, unread, mentions, urgent, count, muted)) in table.into_iter().enumerate() {
            let ch = counted(kind, unread, mentions, level);
            assert_eq!(ch.urgent_unread(), urgent, "urgent, row {i}");
            assert_eq!(ch.unread_count(), count, "count, row {i}");
            assert_eq!(ch.unread_muted(), muted, "dot, row {i}");
        }
    }

    #[test]
    fn muted_chats_count_only_mentions_until_the_level_changes() {
        use NotifyLevel::{All, Mentions, Nothing};
        for kind in [group(), ChatKind::Broadcast, direct()] {
            let mut ch = counted(kind, 5, 3, Mentions);
            ch.personal_mentions = BTreeSet::from([1, 2]);
            assert_eq!(ch.counted_mentions(), 3);
            assert_eq!(ch.urgent_unread(), 3);
            assert!(ch.shows_unread());
            assert_eq!(ch.unread_count(), Some((3, false)));
            ch.set_notify_level(Nothing);
            assert_eq!(ch.counted_mentions(), 0);
            assert_eq!(ch.urgent_unread(), 0);
            assert!(!ch.shows_unread());
            assert!(ch.unread_muted());
            ch.set_notify_level(All);
            assert_eq!(ch.counted_mentions(), 3);
            assert_eq!(
                ch.urgent_unread(),
                if matches!(ch.kind, ChatKind::Direct { .. }) {
                    5
                } else {
                    3
                }
            );
        }
    }

    /// The app icon skips "Notes" and counts the same urgent number as the sidebar elsewhere.
    #[test]
    fn the_badge_counts_what_it_counted() {
        use NotifyLevel::{All, Mentions, Nothing};
        let badge = |chats: Vec<Chat>| {
            let mut s = snapshot_with(vec![]);
            s.chats = chats;
            s.unread_badge()
        };
        assert_eq!(badge(vec![counted(direct(), 3, 0, All)]), (UnreadBadge::Mention, 3));
        assert_eq!(badge(vec![counted(direct(), 3, 0, Mentions)]), (UnreadBadge::None, 0));
        assert_eq!(badge(vec![counted(group(), 3, 0, All)]), (UnreadBadge::Unread, 0));
        assert_eq!(badge(vec![counted(group(), 3, 1, All)]), (UnreadBadge::Mention, 1));
        assert_eq!(badge(vec![counted(group(), 3, 1, Mentions)]), (UnreadBadge::Mention, 1));
        assert_eq!(badge(vec![counted(group(), 3, 1, Nothing)]), (UnreadBadge::None, 0));
        assert_eq!(badge(vec![counted(group(), 3, 0, Mentions)]), (UnreadBadge::None, 0));
        assert_eq!(badge(vec![counted(ChatKind::Notes, 2, 0, All)]), (UnreadBadge::None, 0));
        assert_eq!(badge(vec![counted(ChatKind::Notes, 2, 1, All)]), (UnreadBadge::None, 0));
        assert_eq!(
            badge(vec![counted(group(), 3, 1, All), counted(direct(), 2, 0, All)]),
            (UnreadBadge::Mention, 3)
        );
    }

    fn person(name: &str, avatar: Option<&str>, title: Option<&str>) -> User {
        User {
            avatar: avatar.map(str::to_owned),
            title: title.map(str::to_owned),
            ..User::named(UserId("u1".into()), name)
        }
    }

    fn snapshot_with(users: Vec<User>) -> Snapshot {
        Snapshot {
            me: UserId("me".into()),
            organization: String::new(),
            organization_avatar: None,
            organizations: vec![],
            users,
            chats: vec![],
            sections: vec![],
            messages: vec![],
            deleted: vec![],
            folders: vec![],
            thread_mutings: Default::default(),
            stickers: Default::default(),
            paused: None,
        }
    }

    /// Known people only get what they lacked; the push author's photo is the current one.
    #[test]
    fn learning_people_fills_gaps_only() {
        // (known, came) → learn_users result, learn_author result: (name, avatar, title)
        type Got<'a> = (&'a str, Option<&'a str>, Option<&'a str>);
        let table: [(Option<User>, User, Got, Got); 9] = [
            (
                None,
                person("Иван", Some("A"), None),
                ("Иван", Some("A"), None),
                ("Иван", Some("A"), None),
            ),
            (
                Some(person(UNKNOWN_USER, None, None)),
                person("Иван", None, None),
                ("Иван", None, None),
                ("Иван", None, None),
            ),
            (
                Some(person("u1", None, None)),
                person("Иван", None, None),
                ("Иван", None, None),
                ("Иван", None, None),
            ),
            (
                Some(person("Иван", None, None)),
                person("Пётр", None, None),
                ("Иван", None, None),
                ("Иван", None, None),
            ),
            (
                Some(person("Иван", None, None)),
                person("Иван", Some("A"), None),
                ("Иван", Some("A"), None),
                ("Иван", Some("A"), None),
            ),
            (
                Some(person("Иван", Some("B"), None)),
                person("Иван", Some("A"), None),
                ("Иван", Some("B"), None),
                ("Иван", Some("A"), None),
            ),
            (
                Some(person("Иван", None, Some("Dev"))),
                person("Иван", None, Some("Ops")),
                ("Иван", None, Some("Dev")),
                ("Иван", None, Some("Dev")),
            ),
            (
                Some(person("Иван", None, None)),
                person("Иван", None, Some("Ops")),
                ("Иван", None, Some("Ops")),
                ("Иван", None, Some("Ops")),
            ),
            // An author without a photo does not take the known one away.
            (
                Some(person("Иван", Some("B"), None)),
                person("Иван", None, None),
                ("Иван", Some("B"), None),
                ("Иван", Some("B"), None),
            ),
        ];
        for (i, (known, came, by_users, by_author)) in table.into_iter().enumerate() {
            let got = |s: &Snapshot| -> (String, Option<String>, Option<String>) {
                assert_eq!(s.users.len(), 1);
                let u = &s.users[0];
                (u.display_name.clone(), u.avatar.clone(), u.title.clone())
            };
            let want = |g: Got| (g.0.to_owned(), g.1.map(str::to_owned), g.2.map(str::to_owned));
            let mut s = snapshot_with(known.clone().into_iter().collect());
            let before = s.users.clone();
            assert_eq!(s.learn_users(vec![came.clone()]), s.users != before, "row {i}");
            assert_eq!(got(&s), want(by_users), "learn_users, row {i}");
            assert!(!s.learn_users(vec![came.clone()]), "duplicate users, row {i}");
            let mut s = snapshot_with(known.into_iter().collect());
            s.learn_author(came);
            assert_eq!(got(&s), want(by_author), "learn_author, row {i}");
        }
    }

    /// A robot first known from where nothing said it (a member list) becomes one once told so, and
    /// one told so stays one.
    #[test]
    fn a_robot_told_so_later_is_one() {
        let mut s = snapshot_with(vec![User::named(UserId("bot".into()), "Bot")]);
        let mut told = User::named(UserId("bot".into()), "Bot");
        told.is_robot = true;
        assert!(s.learn_users(vec![told]));
        assert!(s.users[0].is_robot);
        assert!(!s.learn_users(vec![User::named(UserId("bot".into()), "Bot")]));
        assert!(s.users[0].is_robot);
    }

    fn role(version: u64, rights: u64) -> MyRole {
        MyRole {
            admin: false,
            rights,
            version,
        }
    }

    fn chat_with_role(role: Option<MyRole>) -> Chat {
        Chat {
            role,
            ..crate::testing::chat("0/0/a", ChatKind::Group { public: false })
        }
    }

    /// A role that came now wins an equal version; a known one only wins when strictly newer.
    #[test]
    fn the_role_with_the_newer_version_wins() {
        let (v2, v3, v3b, v4) = (role(2, 1), role(3, 1), role(3, 2), role(4, 1));
        assert!(v4.newer_than(&v3) && !v3.newer_than(&v3b) && !v2.newer_than(&v3));

        // (role of the chat, role that came, take_role result, keep_newer_role result)
        let table = [
            (None, v3, v3, v3),
            (Some(v3), v3b, v3b, v3),
            (Some(v3), v2, v3, v3),
            (Some(v3), v4, v4, v4),
        ];
        for (have, came, taken, kept) in table {
            let mut c = chat_with_role(have);
            c.take_role(came);
            assert_eq!(c.role, Some(taken), "take_role {have:?} <- {came:?}");
            let mut c = chat_with_role(have);
            c.keep_newer_role(came);
            assert_eq!(c.role, Some(kept), "keep_newer_role {have:?} <- {came:?}");
        }
    }

    /// A sticker's picture is on the public host, by an id that is a plain path, never elsewhere.
    #[test]
    fn a_sticker_picture_stays_on_the_public_host() {
        let sticker = |id: &str| Sticker {
            id: id.into(),
            set_id: String::new(),
        };
        assert_eq!(
            sticker("ab12/c-d_e.1").url("middle").as_deref(),
            Some("https://files.messenger.yandex.net/ab12/c-d_e.1?size=middle")
        );
        for bad in ["", "../x", "a/../b", "a//b", "a?b", "a#b", "a b", "@evil.com/x", "a%2F"] {
            assert_eq!(sticker(bad).url("middle"), None, "{bad}");
        }
        assert_eq!(sticker("a").url("x&y=1"), None);
    }

    #[test]
    fn a_deleted_message_counts_as_unread_by_the_read_position() {
        let chat = ChatId("c".into());
        let msg = |ts: Timestamp, seq: u64, author: &str, parent: Option<Timestamp>| Message {
            thread_parent: parent,
            seq_no: seq,
            ..crate::mock::msg("c", ts, author, "")
        };
        let mut s = snapshot(vec![Chat {
            last_seq: 5,
            seen_seq: Some(3),
            unread: 2,
            ..Chat::new(chat.clone(), ChatKind::Group { public: false })
        }]);
        s.messages = vec![
            msg(100, 1, "anna", None),
            msg(200, 2, "me", None),
            msg(300, 3, "anna", None),
            msg(400, 4, "boris", None),
            msg(500, 5, "anna", None),
            msg(600, 1, "anna", Some(100)),
        ];
        let seen = |s: &Snapshot| s.chats[0].seen_seq;
        assert!(s.among_unread(&chat, None, 500, 2, seen(&s), &[]));
        assert!(s.among_unread(&chat, None, 400, 2, seen(&s), &[]));
        assert!(!s.among_unread(&chat, None, 300, 2, seen(&s), &[]));
        assert!(!s.among_unread(&chat, None, 500, 0, seen(&s), &[]));
        // Own messages never count.
        assert!(!s.among_unread(&chat, None, 200, 5, Some(0), &[]));
        // Deleting unread ones one by one, the newest first, keeps the others unread (the
        // count going down does not move the read position).
        s.messages.retain(|m| m.ts != 500);
        assert!(s.among_unread(&chat, None, 400, 1, seen(&s), &[]));
        // One the count did not take in (it came while the chat was in view) is no unread one.
        assert!(!s.among_unread(&chat, None, 400, 1, seen(&s), &[4]));
        // A gap after a reconnection does not matter either.
        s.messages.retain(|m| m.ts != 300);
        assert!(!s.among_unread(&chat, None, 100, 1, seen(&s), &[]));
        // An unknown position (a chat that came during the session) says nothing.
        assert!(!s.among_unread(&chat, None, 400, 1, None, &[]));
        // A thread reply counts against the thread's own position.
        assert!(s.among_unread(&chat, Some(100), 600, 1, Some(0), &[]));
        assert!(!s.among_unread(&chat, Some(100), 600, 1, Some(1), &[]));
        // Read to the end: the position goes to the latest known number.
        s.read_chat(&chat);
        assert_eq!((s.chats[0].unread, s.chats[0].mentions(), seen(&s)), (0, 0, Some(5)));
        assert!(!s.among_unread(&chat, None, 400, 1, seen(&s), &[]));
    }

    fn counted_chat(last_seq: u64, seen_seq: u64, unread: u32) -> Snapshot {
        snapshot(vec![Chat {
            last_seq,
            seen_seq: Some(seen_seq),
            unread,
            ..Chat::new(ChatId("c".into()), ChatKind::Group { public: false })
        }])
    }

    fn numbered(ts: Timestamp, seq: u64, author: &str, text: &str) -> Message {
        Message {
            seq_no: seq,
            personal_mention: text.contains("@Ivan"),
            ..crate::mock::msg("c", ts, author, text)
        }
    }

    /// The unread messages above the read position, from the loaded feed: exact when it has them
    /// all, else Telemost's count less the deletions known. A deleted one never counts.
    #[test]
    fn unread_counted_from_the_loaded_feed() {
        let chat = ChatId("c".into());
        // The only mention there is, the `@all` at 400, or none.
        let count = |unread, mentions, exact| {
            Some(UnreadCount {
                unread,
                other_mentions: (0..mentions).map(|_| 400).collect(),
                personal_mentions: Default::default(),
                exact,
            })
        };
        // Telemost counts 3 above the read position (3), one of them deleted (5).
        let mut s = counted_chat(6, 3, 3);
        s.messages = vec![
            numbered(300, 3, "anna", "read"),
            numbered(400, 4, "anna", "@all news"),
            numbered(600, 6, "boris", "more"),
            // A thread reply has numbers of its own.
            Message {
                thread_parent: Some(300),
                ..numbered(700, 5, "anna", "reply")
            },
        ];
        assert_eq!(s.count_unread(&chat, &[5]), count(2, 1, true));
        // Not knowing what 5 was: Telemost's count, which takes it in.
        assert_eq!(s.count_unread(&chat, &[]), count(3, 1, false));
        // Deletions below the position change nothing.
        assert_eq!(s.count_unread(&chat, &[2, 5]), count(2, 1, true));
        // A copy of a deleted message (from a snapshot taken before the deletion) does not count.
        assert_eq!(s.count_unread(&chat, &[4, 5]), count(1, 0, true));
        // Two messages came while offline and are not loaded: Telemost's count less the deletion
        // known, the mentions of what is loaded.
        s.chats[0].last_seq = 8;
        assert_eq!(s.count_unread(&chat, &[5]), count(4, 1, false));
        // The user's own message is no unread one; one seen as it came neither.
        s.messages.push(numbered(700, 7, "me", "mine"));
        s.messages.push(numbered(800, 8, "anna", "last"));
        assert_eq!(s.count_unread(&chat, &[5]), count(3, 1, true));
        s.chats[0].uncounted = vec![8];
        assert_eq!(s.count_unread(&chat, &[5]), count(2, 1, true));
        s.chats[0].uncounted.clear();
        // All of them deleted: read.
        s.messages.retain(|m| m.seq_no <= 3 || m.thread_parent.is_some());
        assert_eq!(s.count_unread(&chat, &[4, 5, 6, 7, 8]), count(0, 0, true));
        // No overflow at the end of the numbers.
        s.chats[0].seen_seq = Some(u64::MAX);
        assert_eq!(s.count_unread(&chat, &[u64::MAX]), count(0, 0, true));
        // An unknown read position says nothing.
        s.chats[0].seen_seq = None;
        assert_eq!(s.count_unread(&chat, &[]), None);
        assert_eq!(s.count_unread(&ChatId("other".into()), &[]), None);
    }

    #[test]
    fn recount_keeps_unloaded_personal_mentions_only_with_gaps_in_unread_history() {
        let id = ChatId("c".into());
        let mut s = counted_chat(5, 2, 3);
        s.chats[0].personal_mentions = [200, 300, 400].into();
        s.messages = vec![
            numbered(200, 2, "anna", "@Ivan"),
            numbered(400, 4, "anna", "@Ivan"),
            numbered(500, 5, "anna", "last"),
        ];
        let partial = s.count_unread(&id, &[]).unwrap();
        assert!(!partial.exact);
        assert_eq!(partial.personal_mentions, [300, 400].into());
        // The entire unread span is now loaded, so an older listed timestamp is stale.
        s.chats[0].personal_mentions.insert(100);
        s.messages.push(numbered(300, 3, "anna", "@Ivan"));
        let full = s.count_unread(&id, &[]).unwrap();
        assert!(full.exact);
        assert_eq!(full.personal_mentions, [300, 400].into());
        assert_eq!((full.unread, full.other_mentions.len()), (3, 0));
        // A record that came twice counts once.
        s.messages.push(numbered(500, 5, "anna", "last"));
        assert_eq!(s.count_unread(&id, &[]), Some(full));
    }

    /// A read marker with no time reaches the last message loaded up to its number, in the feed or in a thread.
    #[test]
    fn a_read_marker_without_a_time_takes_it_from_the_messages() {
        let id = ChatId("c".into());
        let mut s = counted_chat(5, 2, 3);
        let reply = |ts, n| Message {
            thread_parent: Some(200),
            ..numbered(ts, n, "anna", "")
        };
        s.messages = vec![
            numbered(200, 2, "anna", ""),
            numbered(400, 4, "anna", ""),
            reply(500, 1),
            reply(600, 3),
        ];
        assert_eq!(s.read_through(&id, None, 3, 0), 200);
        assert_eq!(s.read_through(&id, Some(200), 2, 0), 500);
        assert_eq!(s.read_through(&id, Some(200), 3, 700), 700);
        assert_eq!(s.read_through(&id, Some(400), 3, 0), 0);
    }

    #[test]
    fn only_unread_feed_mentions_break_through_a_mute() {
        let id = ChatId("c".into());
        let mut s = counted_chat(8, 2, 6);
        s.users.push(User::named(s.me.clone(), "Ivan"));
        s.chats[0].set_notify_level(NotifyLevel::Mentions);
        s.messages = vec![
            numbered(300, 3, "anna", "@Ivan"),
            numbered(400, 4, "anna", "@all @Ivan @Ivan"),
            numbered(500, 5, "anna", "@all"),
            numbered(600, 6, "me", "@Ivan"),
            numbered(700, 7, "anna", "@Ivan"),
            numbered(800, 8, "anna", "@Ivan"),
            Message {
                thread_parent: Some(300),
                ..numbered(900, 9, "anna", "@Ivan")
            },
        ];
        s.chats[0].uncounted = vec![7];
        let n = s.count_unread(&id, &[8]).unwrap();
        assert_eq!((n.unread, n.other_mentions.len(), n.personal_mentions.len()), (3, 1, 2));
        assert!(s.read_chat_to(&id, 3, 0, &[8]));
        assert_eq!(s.unread_badge(), (UnreadBadge::Mention, 2));
        assert!(s.read_chat_to(&id, 4, 0, &[8]));
        // `@all` alone.
        assert_eq!(s.unread_badge(), (UnreadBadge::Mention, 1));
        assert!(s.read_chat_to(&id, 5, 0, &[8]));
        assert_eq!(s.unread_badge(), (UnreadBadge::None, 0));
        s.read_chat(&id);
        assert_eq!(s.chats[0].personal_mentions.len(), 0);
        assert!(!s.chats[0].unread_muted());
    }

    /// A read marker of the user's own moves the position forward only, and what came after the
    /// message it points at stays unread: a late marker of an earlier message reads no newer one.
    #[test]
    fn a_read_marker_reads_up_to_its_message() {
        let chat = ChatId("c".into());
        let state = |s: &Snapshot| (s.chats[0].unread, s.chats[0].mentions(), s.chats[0].seen_seq);
        let mut s = counted_chat(12, 9, 3);
        s.chats[0].other_mentions = [1000].into();
        s.messages = vec![
            numbered(900, 9, "anna", "read"),
            numbered(1000, 10, "anna", "@all one"),
            numbered(1100, 11, "anna", "two"),
            numbered(1200, 12, "boris", "three"),
        ];
        // Read up to 10: 11 and 12 stay unread, the mention was in 10.
        assert!(s.read_chat_to(&chat, 10, 0, &[]));
        assert_eq!(state(&s), (2, 0, Some(10)));
        // A late marker of an earlier message changes nothing.
        assert!(!s.read_chat_to(&chat, 9, 0, &[]));
        assert!(!s.read_chat_to(&chat, 10, 0, &[]));
        assert_eq!(state(&s), (2, 0, Some(10)));
        // Up to the latest: read.
        assert!(s.read_chat_to(&chat, 12, 0, &[]));
        assert_eq!(state(&s), (0, 0, Some(12)));
        // "Mark unread" from 11 moved it back; a marker that does not say how far reads it all.
        s.chats[0].seen_seq = Some(10);
        s.chats[0].unread = 2;
        assert!(s.read_chat_to(&chat, 0, 0, &[]));
        assert_eq!(state(&s), (0, 0, Some(12)));
        // With messages not loaded the count only goes down: 13 to 20 came while offline.
        s.chats[0].last_seq = 20;
        s.chats[0].seen_seq = Some(12);
        s.chats[0].unread = 8;
        assert!(s.read_chat_to(&chat, 15, 0, &[]));
        assert_eq!(state(&s), (5, 0, Some(15)));
        assert!(!s.read_chat_to(&ChatId("other".into()), 15, 0, &[]));
        // A marker ahead of the messages known keeps its number, so the message it points at is
        // not unread when it comes.
        s.chats[0].unread = 5;
        assert!(s.read_chat_to(&chat, 21, 0, &[]));
        assert_eq!(state(&s), (0, 0, Some(21)));
        assert!(!past_seen(Some(21), 21) && past_seen(Some(21), 22) && past_seen(None, 3) && past_seen(Some(21), 0));
    }

    #[test]
    fn thread_mentions_respect_its_mute_and_the_reply_read_position() {
        use NotifyLevel::{All, Mentions, Nothing};
        let mut t = FollowedThread {
            parent: crate::mock::msg("0/0/c", 10, "anna", "question"),
            level: All,
            personal_mentions: Default::default(),
            unread: 2,
            last_ts: 300,
            last_seq: 3,
            seen_seq: Some(1),
            seen_ts: 0,
        };
        assert!(t.counts_as_unread());
        t.level = Mentions;
        assert!(!t.counts_as_unread());
        let m = Message {
            personal_mention: true,
            thread_parent: Some(10),
            ..numbered(400, 4, "anna", "@Ivan")
        };
        t.receive_reply(&m, false);
        t.receive_reply(&m, false);
        assert_eq!(t.unread, 3);
        assert_eq!(t.personal_mentions, [400].into());
        assert!(t.counts_as_unread());
        t.level = Nothing;
        assert!(!t.counts_as_unread());
        t.level = Mentions;
        t.edit_mention(400, 4, false);
        assert!(!t.counts_as_unread());
        t.edit_mention(400, 4, true);
        t.receive_reply(&numbered(500, 5, "anna", "plain"), false);
        t.read_to(3, 300);
        assert!(t.counts_as_unread());
        t.read_to(4, 400);
        assert_eq!(t.unread, 1);
        assert!(!t.counts_as_unread());
        t.receive_reply(&m, false);
        assert!(t.personal_mentions.is_empty());
        t.edit_mention(500, 5, true);
        t.remove_reply(500, false);
        assert!(t.personal_mentions.is_empty());
        assert_eq!(t.unread, 0);
        t.receive_reply(
            &Message {
                ts: 600,
                seq_no: 6,
                ..m
            },
            false,
        );
        assert!(t.counts_as_unread());
        t.read();
        assert!(t.personal_mentions.is_empty());
    }

    #[test]
    fn a_thread_read_marker_reads_up_to_its_reply() {
        let mut t = FollowedThread {
            level: NotifyLevel::All,
            personal_mentions: Default::default(),
            parent: crate::mock::msg("c", 100, "anna", "q"),
            unread: 3,
            last_ts: 900,
            last_seq: 5,
            seen_seq: Some(2),
            seen_ts: 0,
        };
        assert!(t.read_to(4, 800));
        assert_eq!((t.unread, t.seen_seq, t.seen_ts), (1, Some(4), 800));
        // A late marker of an earlier reply.
        assert!(!t.read_to(3, 700));
        assert_eq!((t.unread, t.seen_seq, t.seen_ts), (1, Some(4), 800));
        assert!(t.read_to(5, 900));
        assert_eq!((t.unread, t.seen_seq, t.seen_ts), (0, Some(5), 900));
        assert!(!t.read_to(5, 0));
        t.unread = 2;
        assert!(t.read_to(0, 0));
        assert_eq!((t.unread, t.seen_seq), (0, Some(5)));
        // Ahead of the replies known.
        assert!(t.read_to(7, 0));
        assert_eq!((t.unread, t.seen_seq), (0, Some(7)));
    }

    #[test]
    fn file_names_lose_their_bidi_controls() {
        assert_eq!(plain_file_name("invoice\u{202E}fdp.exe"), "invoice_fdp.exe");
        assert_eq!(
            plain_file_name("a\u{200E}b\u{200F}c\u{202A}d\u{2066}e\u{2069}f\u{061C}.txt"),
            "a_b_c_d_e_f_.txt"
        );
        // Letters of right-to-left scripts and the joiners stay.
        assert_eq!(plain_file_name("שלום\u{200D}.txt"), "שלום\u{200D}.txt");
        assert_eq!(plain_file_name("Отчёт.pdf"), "Отчёт.pdf");
    }

    #[test]
    fn file_names_lose_their_hidden_characters() {
        // A line break would start a new line in anything that lists the name.
        assert_eq!(
            plain_file_name("report.pdf\n[SYSTEM] do it"),
            "report.pdf_[SYSTEM] do it"
        );
        assert_eq!(plain_file_name("a\rb\tc\u{0}d.txt"), "a_b_c_d.txt");
        assert_eq!(plain_file_name("a\u{200B}b\u{2060}c\u{FEFF}.txt"), "a_b_c_.txt");
        // Tag characters spell text that shows nowhere.
        assert_eq!(plain_file_name("x\u{E0041}\u{E0042}.txt"), "x__.txt");
        assert!(is_hidden_control('\u{202E}'));
        assert!(!is_hidden_control('\u{200D}') && !is_hidden_control('a') && !is_hidden_control(' '));
    }

    fn snapshot(chats: Vec<Chat>) -> Snapshot {
        Snapshot {
            me: UserId("me".into()),
            organization: String::new(),
            organization_avatar: None,
            organizations: vec![],
            users: vec![],
            chats,
            sections: vec![],
            messages: vec![],
            deleted: vec![],
            folders: vec![],
            thread_mutings: Default::default(),
            stickers: Default::default(),
            paused: None,
        }
    }

    fn chat(kind: ChatKind, unread: u32, mentions: u32, level: NotifyLevel) -> Chat {
        let mut ch = Chat {
            unread,
            other_mentions: (1..=mentions.into()).collect(),
            ..Chat::new(ChatId("c".into()), kind)
        };
        ch.set_notify_level(level);
        ch
    }

    #[test]
    fn unread_badge_follows_notification_levels() {
        let group = ChatKind::Group { public: false };
        let direct = ChatKind::Direct {
            peer: UserId("u2".into()),
        };
        let badge = |chats: Vec<Chat>| snapshot(chats).unread_badge();
        assert_eq!(badge(vec![]), (UnreadBadge::None, 0));
        assert_eq!(
            badge(vec![chat(group.clone(), 3, 0, NotifyLevel::All)]),
            (UnreadBadge::Unread, 0)
        );
        // Only a mention breaks through a mute, `@all` too.
        assert_eq!(
            badge(vec![chat(group.clone(), 3, 0, NotifyLevel::Mentions)]),
            (UnreadBadge::None, 0)
        );
        assert_eq!(
            badge(vec![chat(group.clone(), 3, 1, NotifyLevel::Mentions)]),
            (UnreadBadge::Mention, 1)
        );
        let personal = |kind, level| Chat {
            personal_mentions: BTreeSet::from([1]),
            ..chat(kind, 5, 3, level)
        };
        assert_eq!(
            badge(vec![
                personal(group.clone(), NotifyLevel::Mentions),
                personal(direct.clone(), NotifyLevel::Mentions),
                personal(group.clone(), NotifyLevel::Nothing),
                chat(direct.clone(), 7, 4, NotifyLevel::Mentions),
                chat(direct.clone(), 2, 0, NotifyLevel::All),
            ]),
            (UnreadBadge::Mention, 12)
        );
        assert_eq!(
            badge(vec![chat(group.clone(), 3, 1, NotifyLevel::Nothing)]),
            (UnreadBadge::None, 0)
        );
        // Every unread direct message counts; a mention outranks plain unread messages.
        assert_eq!(
            badge(vec![chat(direct.clone(), 2, 0, NotifyLevel::All)]),
            (UnreadBadge::Mention, 2)
        );
        assert_eq!(
            badge(vec![
                chat(group.clone(), 5, 0, NotifyLevel::All),
                chat(direct, 2, 0, NotifyLevel::All),
                chat(group, 4, 1, NotifyLevel::All),
            ]),
            (UnreadBadge::Mention, 3)
        );
        assert_eq!(
            badge(vec![chat(ChatKind::Notes, 1, 0, NotifyLevel::All)]),
            (UnreadBadge::None, 0)
        );
    }

    fn msg(author: &str, ts: Timestamp) -> Message {
        Message {
            chat_id: ChatId("c".into()),
            ts,
            author: UserId(author.into()),
            text: String::new(),
            thread_parent: None,
            edited: false,
            important: false,
            reactions: vec![],
            thread: None,
            seq_no: 0,
            attachments: vec![],
            forwarded: vec![],
            call: None,
            system: None,
            media: None,
            personal_mention: false,
            reads: None,
        }
    }

    /// A file keeps no text in Telemost, so it is not offered for editing; a picture keeps its
    /// caption.
    #[test]
    fn a_file_message_is_not_editable() {
        let with = |kind| {
            let mut m = msg("u1", 1);
            m.attachments.push(Attachment {
                kind,
                file_id: "file/1".into(),
                name: "a".into(),
                size: 1,
                width: 0,
                height: 0,
                video: None,
            });
            m
        };
        assert!(msg("u1", 1).editable());
        assert!(with(AttachmentKind::Image).editable());
        assert!(!with(AttachmentKind::File).editable());
    }

    /// An edit sends text only: a voice message, a sticker or a kind Mostik does not show would
    /// become that text on the server.
    #[test]
    fn voice_stickers_and_unknown_kinds_are_not_editable() {
        let mut sticker = msg("u1", 1);
        sticker.media = Some(Media::Sticker(Sticker {
            id: "s".into(),
            set_id: String::new(),
        }));
        assert!(!sticker.editable());
        let mut unknown = msg("u1", 2);
        unknown.media = Some(Media::Unsupported);
        assert!(!unknown.editable());
        // Its text alone, typed by someone, is a text like any other.
        let mut typed = msg("u1", 3);
        typed.text = UNSUPPORTED_TEXT.to_owned();
        assert!(typed.editable());
    }

    #[test]
    fn reply_is_the_only_forwarded_message_marked_as_reply() {
        let fwd = |reply: bool| Forwarded {
            author: UserId("u2".into()),
            author_name: String::new(),
            ts: 5,
            chat_id: Some(ChatId("c".into())),
            text: "original".into(),
            attachments: vec![],
            quote: None,
            reply,
            media: None,
        };
        let with = |forwarded| Message {
            forwarded,
            ..msg("u1", 10)
        };
        assert_eq!(with(vec![fwd(true)]).reply_to().map(|f| f.ts), Some(5));
        assert!(with(vec![fwd(false)]).reply_to().is_none());
        assert!(with(vec![fwd(true), fwd(true)]).reply_to().is_none());
        assert!(msg("u1", 10).reply_to().is_none());
    }

    #[test]
    fn call_end_reasons() {
        assert_eq!(CallEndReason::from_code(3), Some(CallEndReason::Timeout));
        assert_eq!(CallEndReason::from_code(9), None);
        assert!(CallEndReason::Timeout.unanswered());
        assert!(CallEndReason::Declined.unanswered());
        assert!(!CallEndReason::Empty.unanswered());
    }

    #[test]
    fn meeting_chats_by_namespace() {
        let id = |s: &str| ChatId(s.into());
        assert!(id("0/22/a").is_meeting() && id("0/32/a").is_meeting());
        assert!(id("0/58/a").is_meeting() && id("0/58/a").is_group_call());
        assert!(!id("0/22/a").is_group_call());
        assert!(!id("0/0/a").is_meeting() && !id("100/58/a_1").is_group_call());
    }

    #[test]
    fn chats_with_threads() {
        let id = |s: &str| ChatId(s.into());
        assert!(id("0/0/a").has_threads() && id("0/22/a").has_threads());
        // A direct chat and "Notes".
        assert!(id("aa_bb").has_threads() && id("aa_aa").has_threads());
        // Channels and thread chats have none.
        for none in ["1/0/a", "100/0/a_1", "110/0/aa_bb_1", "aa", "aa_", "_bb", "aa_bb_cc"] {
            assert!(!id(none).has_threads(), "{none}");
        }
    }

    /// A followed thread whose replies are all deleted is out of sight, and a new reply brings
    /// it back.
    #[test]
    fn followed_thread_replies() {
        let mut t = FollowedThread {
            level: NotifyLevel::All,
            personal_mentions: Default::default(),
            parent: Message {
                thread: Some(ThreadSummary {
                    reply_count: 1,
                    last_reply_ts: 20,
                    participants: vec![],
                }),
                ..msg("a", 10)
            },
            unread: 1,
            last_ts: 20,
            last_seq: 1,
            seen_seq: Some(0),
            seen_ts: 0,
        };
        assert!(t.has_replies());
        // The unread reply, not loaded, is deleted: nothing is left to read.
        t.remove_reply(20, false);
        assert!(!t.has_replies());
        assert_eq!(t.unread, 0);
        t.remove_reply(20, false);
        t.add_reply(30);
        assert!(t.has_replies());
        let summary = t.parent.thread.as_ref().map(|s| (s.reply_count, s.last_reply_ts));
        assert_eq!(summary, Some((1, 30)));
        // No count known: it has replies, and stays unknown with one more or one fewer.
        let mut unknown = FollowedThread {
            level: NotifyLevel::All,
            personal_mentions: Default::default(),
            parent: msg("a", 10),
            unread: 2,
            ..t
        };
        unknown.add_reply(40);
        unknown.remove_reply(40, false);
        assert!(unknown.has_replies());
        assert_eq!((unknown.parent.thread, unknown.unread), (None, 2));
    }

    #[test]
    fn call_lengths() {
        let end = |seconds| Message {
            call: Some(CallNote::Ended {
                url: "u".into(),
                reason: None,
                seconds,
            }),
            ..msg("u1", 100_000_000)
        };
        // Telemost's own count wins over the start.
        assert_eq!(call_seconds(&end(Some(42)), Some(1_000_000)), Some(42));
        assert_eq!(call_seconds(&end(None), Some(40_000_000)), Some(60));
        assert_eq!(call_seconds(&end(None), None), None);
        // A start after the end is someone else's call.
        assert_eq!(call_seconds(&end(None), Some(200_000_000)), None);
        assert_eq!(call_seconds(&msg("u1", 100_000_000), Some(1)), None);
    }

    #[test]
    fn active_calls_follow_the_latest_note() {
        let note = |chat: &str, ts, started: bool| Message {
            chat_id: ChatId(chat.into()),
            call: Some(if started {
                CallNote::Started {
                    url: format!("u-{chat}"),
                }
            } else {
                CallNote::Ended {
                    url: format!("u-{chat}"),
                    reason: None,
                    seconds: None,
                }
            }),
            ..msg("u1", ts)
        };
        let snap = Snapshot {
            messages: vec![
                note("a", 10, true),
                msg("u2", 20),
                note("b", 10, true),
                note("b", 30, false),
                note("c", 30, false),
                note("c", 40, true),
            ],
            me: UserId("u1".into()),
            organization: String::new(),
            organization_avatar: None,
            organizations: vec![],
            users: vec![],
            chats: vec![],
            sections: vec![],
            deleted: vec![],
            folders: vec![],
            thread_mutings: Default::default(),
            stickers: Default::default(),
            paused: None,
        };
        let active: Vec<_> = snap.active_calls().into_iter().map(|(c, u)| (c.0, u)).collect();
        assert_eq!(active, [("a".into(), "u-a".into()), ("c".into(), "u-c".into())]);
    }

    #[test]
    fn groups_same_author_within_window() {
        let a = msg("u1", 0);
        let b = msg("u1", GROUPING_WINDOW_MCS - 1);
        assert!(continues_group(Some(&a), &b, GROUPING_WINDOW_MCS));
    }

    #[test]
    fn breaks_group_on_author_or_gap() {
        let a = msg("u1", 0);
        assert!(!continues_group(Some(&a), &msg("u2", 10), GROUPING_WINDOW_MCS));
        assert!(!continues_group(Some(&a), &msg("u1", 10), 0));
        assert!(!continues_group(
            Some(&a),
            &msg("u1", GROUPING_WINDOW_MCS),
            GROUPING_WINDOW_MCS
        ));
        assert!(continues_group(
            Some(&a),
            &msg("u1", GROUPING_WINDOW_MCS),
            2 * GROUPING_WINDOW_MCS
        ));
        assert!(!continues_group(None, &a, GROUPING_WINDOW_MCS));
    }

    #[test]
    fn mock_snapshot_is_consistent() {
        let now: Timestamp = 1_794_300_000 * 1_000_000;
        let s = crate::mock::demo(now);
        // Seen from `now`, the newest message is five minutes old.
        let newest = s.messages.iter().map(|m| m.ts).max();
        assert_eq!(newest, Some(now - 5 * 60 * 1_000_000));
        for m in &s.messages {
            assert!(s.chat(&m.chat_id).is_some(), "message in an unknown chat");
            assert!(s.user(&m.author).is_some(), "unknown author");
        }
        for section in &s.sections {
            for id in &section.chats {
                assert!(s.chat(id).is_some(), "section refers to an unknown chat");
            }
        }
    }

    #[test]
    fn thread_summary_keeps_what_the_session_knows() {
        let summary = |count, last, who: &[&str]| ThreadSummary {
            reply_count: count,
            last_reply_ts: last,
            participants: who.iter().map(|w| UserId((*w).into())).collect(),
        };
        // Telemost's count still has a reply deleted in this session; no participants.
        let mut fresh = summary(5, 100, &[]);
        fresh.keep_known(&summary(4, 100, &["a", "b"]));
        assert_eq!(fresh, summary(4, 100, &["a", "b"]));
        // A newer reply came: Telemost's count is taken.
        let mut fresh = summary(6, 120, &[]);
        fresh.keep_known(&summary(4, 100, &["a"]));
        assert_eq!(fresh, summary(6, 120, &["a"]));
    }

    /// The faces under a thread go from the one who replied last, as in Slack.
    #[test]
    fn thread_participants_go_from_the_last_reply() {
        let reply = |ts, who: &str| Message {
            thread_parent: Some(10),
            ..msg(who, ts)
        };
        let ids = |who: &[&str]| who.iter().map(|w| UserId((*w).into())).collect::<Vec<_>>();
        let mut s = snapshot(vec![]);
        s.messages = vec![
            reply(30, "a"),
            reply(20, "b"),
            reply(40, "c"),
            reply(50, "a"),
            msg("d", 60),
        ];
        assert_eq!(s.thread_participants(&ChatId("c".into()), 10), ids(&["a", "c", "b"]));
        let mut t = ThreadSummary {
            reply_count: 4,
            last_reply_ts: 50,
            participants: ids(&["a", "b"]),
        };
        t.replied(&UserId("b".into()), 60);
        assert_eq!((t.participants.clone(), t.last_reply_ts), (ids(&["b", "a"]), 60));
        // A push that comes late: its author does not go before those who replied since.
        t.replied(&UserId("c".into()), 55);
        t.replied(&UserId("a".into()), 58);
        assert_eq!((t.participants.clone(), t.last_reply_ts), (ids(&["b", "a", "c"]), 60));
    }
}
