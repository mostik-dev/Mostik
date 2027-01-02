//! Mapping of protocol responses to the `mostik-core` domain model.
//!
//! Parsing tolerates missing fields: the protocol is undocumented.
//! The `ChatId` patterns were confirmed on a live session.

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};

use mostik_core::*;
use serde_json::{Value, json};

fn s<'a>(v: &'a Value, path: &[&str]) -> Option<&'a str> {
    path.iter().try_fold(v, |v, k| v.get(*k))?.as_str()
}

fn n(v: &Value, path: &[&str]) -> Option<u64> {
    uint(path.iter().try_fold(v, |v, k| v.get(*k))?)
}

/// The largest integer JavaScript holds exactly (`Number.MAX_SAFE_INTEGER`).
pub const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;

/// A whole number from a response, at most [`MAX_SAFE_INTEGER`]: the UI reads integers as
/// JavaScript numbers, and one larger value would fail the whole object it is in (an event, a
/// history page, the snapshot). Real times, numbers and sizes are far below it; a negative or
/// fractional one becomes 0 or is rounded down.
pub fn uint(v: &Value) -> Option<u64> {
    let x = v.as_u64().or_else(|| v.as_f64().map(|f| f as u64))?;
    Some(x.min(MAX_SAFE_INTEGER))
}

/// A count from a response as `u32`: one too large stops at `u32::MAX` rather than wrapping
/// around to a small number.
pub fn count32(x: u64) -> u32 {
    u32::try_from(x).unwrap_or(u32::MAX)
}

/// Thread chat for message `ts` of chat `chat_id`: a group `0/<ns>/<uuid>` →
/// `100/<ns>/<uuid>_<ts>`, a personal chat `<guid>_<guid>` (direct or "Notes") →
/// `110/0/<guid>_<guid>_<ts>`. Verified on a live session on 2026-11-27 (direct chats by the web
/// client, "Notes" by `mostik-selftest --notes-thread`); channels have no threads. Which chats
/// have them is [`ChatId::has_threads`].
pub fn thread_chat_id(chat_id: &str, ts: Timestamp) -> Option<String> {
    ChatId(chat_id.to_owned()).thread_id(ts).map(|id| id.0)
}

/// Inverse of [`thread_chat_id`]: `(parent chat, time of the parent message)`.
fn thread_parent(thread_id: &str) -> Option<(String, Timestamp)> {
    let (chat, ts) = ChatId(thread_id.to_owned()).thread_of()?;
    // A time the UI could not hold exactly is not a time.
    (ts <= MAX_SAFE_INTEGER).then_some((chat.0, ts))
}

/// Chat kind by its ID: `<guid>_<guid>` is direct, `1/…` is a channel, everything else is a group.
pub fn chat_kind(chat_id: &str, me: Option<&UserId>, is_public: bool) -> ChatKind {
    if !chat_id.contains('/')
        && let Some((a, b)) = chat_id.split_once('_')
    {
        let me = me.map(|u| u.0.as_str());
        if a == b && Some(a) == me {
            return ChatKind::Notes;
        }
        let peer = if Some(a) == me { b } else { a };
        return ChatKind::Direct {
            peer: UserId(peer.to_owned()),
        };
    }
    if chat_id.starts_with("1/") {
        return ChatKind::Broadcast;
    }
    ChatKind::Group { public: is_public }
}

// More than the reaction palette and the recent names a tooltip can show.
const MAX_REACTION_TYPES: usize = 128;
const MAX_RECENT_REACTIONS: usize = 512;

fn recent_reactions(sm: &Value) -> impl Iterator<Item = &Value> {
    sm.get("RecentUserReactions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
}

fn reactions(sm: &Value, me: Option<&UserId>) -> Vec<Reaction> {
    // Index the aggregates in their display order. Each recent user goes into at most one list.
    let mut index = BTreeMap::new();
    let mut out = Vec::new();
    for r in sm.get("Reactions").and_then(Value::as_array).into_iter().flatten() {
        let Some(kind) = n(r, &["Type"]) else { continue };
        let count = count32(n(r, &["Count"]).unwrap_or(0));
        if count == 0 || index.contains_key(&kind) {
            continue;
        }
        index.insert(kind, out.len());
        out.push(Reaction {
            kind,
            emoji: crate::reactions::emoji(kind).to_owned(),
            count,
            mine: false,
            users: Vec::new(),
        });
        if out.len() == MAX_REACTION_TYPES {
            break;
        }
    }
    // A reaction outside the tooltip sample still decides whether clicking removes it.
    for (position, r) in recent_reactions(sm).enumerate() {
        if position >= MAX_RECENT_REACTIONS && me.is_none() {
            break;
        }
        if let Some(i) = n(r, &["Type"]).and_then(|kind| index.get(&kind))
            && let Some(who) = s(r, &["UserInfo", "Guid"])
        {
            let reaction = &mut out[*i];
            reaction.mine |= me.is_some_and(|me| me.0 == who);
            if position < MAX_RECENT_REACTIONS {
                reaction.users.push(UserId(who.to_owned()));
            }
        }
    }
    out
}

/// Read counters of one of the user's own messages: `ShowReadsCount`, `ReadsCount`,
/// `RecentUserReads` and `SeenByPartnerMcs`, next to `ServerMessageInfo` of a message or at the
/// top of someone's `SeenMarker` push. Without `ShowReadsCount` nothing is known: the same
/// message comes with it and without (the echo of a sent message has none).
fn reads(sm: &Value) -> Option<Reads> {
    if sm.get("ShowReadsCount").and_then(Value::as_bool) != Some(true) {
        return None;
    }
    Some(Reads {
        count: count32(n(sm, &["ReadsCount"]).unwrap_or(0)),
        recent: sm
            .get("RecentUserReads")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|r| s(r, &["UserInfo", "Guid"]))
            .map(|g| UserId(g.to_owned()))
            .collect(),
        peer_seen: n(sm, &["SeenByPartnerMcs"]).filter(|t| *t > 0),
    })
}

/// A page of Xiva `list_reactions`.
#[derive(Debug, Default, PartialEq)]
pub struct AudiencePage {
    /// Who read the message and when (`UserReads [{UserInfo, Timestamp}]`).
    pub reads: Vec<(User, Timestamp)>,
    /// Who reacted, with what and when (`UserReactions [{UserInfo, Type, Timestamp}]`).
    pub reactions: Vec<(User, u64, Timestamp)>,
    /// How long each list was and where it ended, the entries left out above counted too: what the
    /// next page goes on from.
    pub reads_end: PageEnd,
    pub reactions_end: PageEnd,
}

#[derive(Debug, Default, PartialEq)]
pub struct PageEnd {
    pub entries: usize,
    /// The time of the last entry.
    pub last: Option<Timestamp>,
}

/// A page of Xiva `list_reactions`; empty lists are left out of the answer.
pub fn audience(v: &Value) -> AudiencePage {
    let list = |key: &str| v.get(key).and_then(Value::as_array).into_iter().flatten();
    let end = |key: &str| PageEnd {
        entries: list(key).count(),
        last: list(key).last().and_then(|r| n(r, &["Timestamp"])),
    };
    let reads = list("UserReads")
        .filter_map(|r| {
            Some((
                r.get("UserInfo").and_then(user_from)?,
                n(r, &["Timestamp"]).unwrap_or(0),
            ))
        })
        .collect();
    let reactions = list("UserReactions")
        .filter_map(|r| {
            let user = r.get("UserInfo").and_then(user_from)?;
            Some((user, n(r, &["Type"])?, n(r, &["Timestamp"]).unwrap_or(0)))
        })
        .collect();
    AudiencePage {
        reads,
        reactions,
        reads_end: end("UserReads"),
        reactions_end: end("UserReactions"),
    }
}

/// People from `RecentUserReactions`, with the names the UI shows in the reaction tooltip.
fn reaction_authors(sm: &Value) -> Vec<User> {
    recent_reactions(sm)
        .take(MAX_RECENT_REACTIONS)
        .filter_map(|r| r.get("UserInfo").and_then(user_from))
        .collect()
}

/// The server lists unread personal mentions separately on each chat and thread.
fn mention_times(chat: &Value) -> std::collections::BTreeSet<Timestamp> {
    chat.get("MentionTsMcs")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(uint)
        .filter(|ts| *ts > 0)
        .collect()
}

/// People the message names: those it mentions (`MentionedUsers`, which Telemost adds next to
/// `ClientMessage`), so `@<guid>` in the text can show their names, and those a note about the
/// chat's members adds or removes.
fn mentioned_users(sm: &Value) -> Vec<User> {
    let diff = sm
        .pointer("/ClientMessage/SystemMessage/ParticipantsChangedDiff")
        .or_else(|| sm.pointer("/ClientMessage/SystemMessage/ParticipantsChangedDiffV2"));
    let members = ["AddedUsers", "RemovedUsers"]
        .into_iter()
        .filter_map(|key| diff?.get(key)?.as_array());
    sm.get("MentionedUsers")
        .and_then(Value::as_array)
        .into_iter()
        .chain(members)
        .flatten()
        .filter_map(user_from)
        .collect()
}

/// `Plain` fields that a deleted message still has.
const PLAIN_SERVICE_KEYS: &[&str] = &["ChatId", "Timestamp", "PayloadId"];

/// `Plain` without content: this is how the web client deletes a message.
fn is_deletion(plain: &Value) -> bool {
    plain
        .as_object()
        .is_some_and(|o| o.keys().all(|k| PLAIN_SERVICE_KEYS.contains(&k.as_str())))
}

fn attachment(kind: AttachmentKind, v: &Value) -> Option<Attachment> {
    let info = v.get("FileInfo")?;
    let file_id = s(info, &["Id2"]).or_else(|| s(info, &["Id"]))?.to_owned();
    Some(Attachment {
        kind,
        file_id,
        // Shown in the card and the Files tab, and the name a download is saved under (#42).
        name: plain_file_name(s(info, &["Name"]).unwrap_or("file")),
        size: n(info, &["Size"]).unwrap_or(0),
        width: count32(n(v, &["Width"]).unwrap_or(0)),
        height: count32(n(v, &["Height"]).unwrap_or(0)),
        video: (kind == AttachmentKind::File).then(|| video_hint(v)).flatten(),
    })
}

/// The longest video the hint of a file may say: a day.
const MAX_VIDEO_MS: u64 = 24 * 60 * 60 * 1000;

/// `MiscFile.PreviewHint.VideoPreview` of a file, as the web client reads it: the size of the
/// picture and the length. Its `BlurHash` (a ThumbHash in fact) is not used.
fn video_hint(file: &Value) -> Option<VideoHint> {
    // Only a hint that is one: `null` or anything else does not make a file a video.
    let hint = file.pointer("/PreviewHint/VideoPreview").filter(|h| h.is_object())?;
    Some(VideoHint {
        width: count32(n(hint, &["Width"]).unwrap_or(0)),
        height: count32(n(hint, &["Height"]).unwrap_or(0)),
        // A 64-bit number may come as a string, as protobuf JSON writes one.
        duration_ms: n(hint, &["DurationMs"])
            .or_else(|| s(hint, &["DurationMs"])?.parse().ok())
            .unwrap_or(0)
            .min(MAX_VIDEO_MS),
    })
}

/// Attachments of a `Plain`: gallery images, a single image, a file.
fn attachments(plain: &Value) -> Vec<Attachment> {
    let mut out: Vec<Attachment> = plain
        .pointer("/Gallery/Items")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|item| attachment(AttachmentKind::Image, item.get("Image")?))
        .collect();
    if let Some(img) = plain.get("Image").and_then(|i| attachment(AttachmentKind::Image, i)) {
        out.push(img);
    }
    if let Some(file) = plain.get("MiscFile").and_then(|f| attachment(AttachmentKind::File, f)) {
        out.push(file);
    }
    out
}

/// What a `Plain` is besides text and attachments: a voice message
/// (`Voice {FileInfo, Duration, Waveform, Text, WasRecognized}`, the duration in milliseconds) or a
/// sticker (`Sticker {Id, SetId}`).
fn media(plain: &Value) -> Option<Media> {
    if let Some(sticker) = plain.get("Sticker") {
        return Some(sticker_of(sticker).unwrap_or(Media::Unsupported));
    }
    let voice = plain.get("Voice")?;
    Some(voice_of(voice).unwrap_or(Media::Unsupported))
}

fn sticker_of(sticker: &Value) -> Option<Media> {
    Some(Media::Sticker(Sticker {
        id: s(sticker, &["Id"])?.to_owned(),
        set_id: s(sticker, &["SetId"]).unwrap_or_default().to_owned(),
    }))
}

fn voice_of(voice: &Value) -> Option<Media> {
    let info = voice.get("FileInfo")?;
    let file_id = s(info, &["Id2"]).or_else(|| s(info, &["Id"]))?.to_owned();
    Some(Media::Voice(Voice {
        file_id,
        // Held to a day: Telemost sends minutes, a hand-made message may send anything.
        duration_ms: n(voice, &["Duration"]).unwrap_or(0).min(MAX_VOICE_MS),
        waveform: s(voice, &["Waveform"]).map(waveform).unwrap_or_default(),
        text: s(voice, &["Text"]).unwrap_or_default().trim().to_owned(),
        recognized: voice.get("WasRecognized").and_then(Value::as_bool).unwrap_or(false),
    }))
}

/// Whether a `Plain` is of a kind Mostik does not show yet: not a text, a picture, a file, a
/// sticker or a voice message, but something of its own (a poll, an object), also when it answers
/// another message. A forward without a comment has only the keys any message has (the desktop
/// client adds its `CustomPayload`, a string) and is not one.
fn unknown_kind(plain: &Value) -> bool {
    const KNOWN: [&str; 6] = ["Text", "Gallery", "Image", "MiscFile", "Sticker", "Voice"];
    const OF_ANY: [&str; 9] = [
        "ChatId",
        "PayloadId",
        "Timestamp",
        "IsImportant",
        "MentionedUserIds",
        "ForwardedMessageStyles",
        "ForwardedMessageRefs",
        "CustomPayload",
        "UrlPreviewDisabled",
    ];
    plain.as_object().is_some_and(|o| {
        !o.keys().any(|k| KNOWN.contains(&k.as_str()))
            && o.iter().any(|(k, v)| v.is_object() && !OF_ANY.contains(&k.as_str()))
    })
}

/// The longest voice message taken: a day.
const MAX_VOICE_MS: u64 = 24 * 60 * 60 * 1000;

/// The most loudness levels a voice message keeps: enough bars for ten minutes.
const MAX_LEVELS: usize = 1200;

/// Loudness levels (0 to 15) of `Voice.Waveform`: two to a byte, the high half first. The bytes
/// come in base64, as JSON carries bytes; a string that is not base64 is read a byte per
/// character, as the web client reads it.
fn waveform(text: &str) -> Vec<u8> {
    let bytes = base64(text).unwrap_or_else(|| text.chars().map(|c| u8::try_from(c).unwrap_or(u8::MAX)).collect());
    bytes.iter().flat_map(|b| [b >> 4, b & 0x0F]).take(MAX_LEVELS).collect()
}

/// Whether the text of a message was edited, by its `ServerMessageInfo`. As in the web client,
/// by `Version`, which an edit raises: marking a message important or not sets
/// `LastEditTimestamp` but leaves `Version` at 1. Without `Version`, by the time of the change.
fn edited(info: &Value) -> bool {
    n(info, &["Version"]).map_or_else(|| info.get("LastEditTimestamp").is_some(), |v| v > 1)
}

/// Whether a message was changed after it was sent: edited, marked important or not.
fn changed(info: &Value) -> bool {
    edited(info) || info.get("LastEditTimestamp").is_some()
}

/// Feed text of a `Plain`. For images and files it is the caption (may be empty).
fn plain_text(plain: &Value, media: Option<&Media>) -> String {
    if let Some(t) = s(plain, &["Text", "MessageText"]) {
        return t.to_owned();
    }
    if let Some(t) = s(plain, &["Gallery", "Text"]) {
        return t.to_owned();
    }
    if plain.get("Gallery").is_some() || plain.get("Image").is_some() || plain.get("MiscFile").is_some() {
        return String::new();
    }
    // Shown as a picture or a player with its text (see [`media`]); one that cannot be read, as a
    // kind not supported.
    if !matches!(media, None | Some(Media::Unsupported)) {
        return String::new();
    }
    mostik_core::UNSUPPORTED_TEXT.to_owned()
}

fn user_from(v: &Value) -> Option<User> {
    let guid = s(v, &["Guid"])?;
    let name = s(v, &["DisplayName"]).or_else(|| s(v, &["PublicName"])).unwrap_or(guid);
    Some(User {
        is_robot: v.get("IsRobot").and_then(Value::as_bool).unwrap_or(false),
        avatar: s(v, &["AvatarId"]).filter(|a| !a.is_empty()).map(str::to_owned),
        ..User::named(UserId(guid.to_owned()), name)
    })
}

/// Takes `u` into `users`: what one record of a person lacks another may have.
fn learn(users: &mut BTreeMap<String, User>, u: User) {
    match users.entry(u.id.0.clone()) {
        Entry::Occupied(mut known) => {
            known.get_mut().fill_gaps(u);
        }
        Entry::Vacant(place) => {
            place.insert(u);
        }
    }
}

/// Message from a `ServerMessage` (history) or a push body: both have the same structure.
enum Parsed {
    Message(Box<Message>),
    Deleted {
        chat_id: ChatId,
        ts: Timestamp,
        /// For a thread reply, the time of the parent message.
        thread_parent: Option<Timestamp>,
    },
    /// A service message or a system one the feed does not show.
    Skip,
}

fn parse_server_message(sm: &Value, chat_hint: Option<&str>, me: Option<&UserId>) -> Parsed {
    let info = &sm["ServerMessageInfo"];
    let Some(plain) = sm.pointer("/ClientMessage/Plain") else {
        return call_note(sm)
            .or_else(|| chat_note(sm))
            .map_or(Parsed::Skip, |m| Parsed::Message(Box::new(m)));
    };
    let Some(chat) = s(plain, &["ChatId"]).or(chat_hint) else {
        return Parsed::Skip;
    };
    let Some(ts) = n(info, &["Timestamp"]).or_else(|| n(plain, &["Timestamp"])) else {
        return Parsed::Skip;
    };
    // A thread reply comes from the thread chat: attach it to the parent message.
    let (chat_id, parent) = match thread_parent(chat) {
        Some((p, pts)) => (ChatId(p), Some(pts)),
        None => (ChatId(chat.to_owned()), None),
    };
    let forwarded = forwarded(sm);
    // A kind not known is kept from editing; a forward without a comment is not one, unless it
    // has nothing at all (then it is not a forward either).
    let media = media(plain).or_else(|| {
        let has_content = s(plain, &["Text", "MessageText"]).is_some()
            || ["Gallery", "Image", "MiscFile"]
                .iter()
                .any(|key| plain.get(key).is_some());
        (unknown_kind(plain) || (forwarded.is_empty() && !has_content)).then_some(Media::Unsupported)
    });
    let unsupported = media == Some(Media::Unsupported);
    if (is_deletion(plain) && forwarded.is_empty()) || info.get("Deleted").and_then(Value::as_bool) == Some(true) {
        return Parsed::Deleted {
            chat_id,
            ts,
            thread_parent: parent,
        };
    }
    let thread = n(info, &["ThreadState", "LastSeqNo"])
        .filter(|c| *c > 0)
        .map(|count| ThreadSummary {
            reply_count: count32(count),
            last_reply_ts: n(info, &["ThreadState", "LastTsMcs"]).unwrap_or(ts),
            participants: vec![],
        });
    Parsed::Message(Box::new(Message {
        chat_id,
        ts,
        author: UserId(s(info, &["From", "Guid"]).unwrap_or_default().to_owned()),
        // A forward without a comment has no text of its own (not "this type is not supported");
        // a reply's text is its `Text`, or the caption of the pictures it carries.
        text: if forwarded.is_empty()
            || unsupported
            || plain.get("Text").is_some()
            || s(plain, &["Gallery", "Text"]).is_some()
        {
            plain_text(plain, media.as_ref())
        } else {
            String::new()
        },
        // ParticipantsChangedDiff also contributes names to mentioned_users, but never a mention.
        personal_mention: me.is_some_and(|me| {
            sm.get("MentionedUsers")
                .and_then(Value::as_array)
                .is_some_and(|users| users.iter().any(|u| s(u, &["Guid"]) == Some(me.0.as_str())))
        }),
        thread_parent: parent,
        edited: edited(info),
        important: plain.get("IsImportant").and_then(Value::as_bool).unwrap_or(false),
        reactions: reactions(sm, me),
        thread,
        seq_no: n(info, &["SeqNo"]).unwrap_or(0),
        attachments: attachments(plain),
        forwarded,
        call: None,
        system: None,
        media,
        reads: reads(sm),
    }))
}

/// Telemost's note about a call in the chat:
/// - `SystemMessage{ChatId, MeetingStartedMessage | MeetingEndedMessage: {MeetingId}}` for a
///   group call, `PersonalMeetingEndedMessage: {MeetingId, CallType, Reason, DurationSeconds}`
///   for a direct one; the author is whoever started or ended the call;
/// - `SystemMessage{ChatId, ChatCreatedInfo}` in a group call chat (`0/58/…`): the chat is made
///   for a call, so its creation is the start of its first call, which has no start note and
///   no link until it ends;
/// - `MeetingCallingMessage{IncomingCall: {MeetingInfo: {ChatId, MeetingId, CreateTimestamp}}}`:
///   a direct call ringing. It repeats every 5 s while the call rings and history never has it;
///   all repeats become one note at the meeting's creation time, without a sequence number.
fn call_note(sm: &Value) -> Option<Message> {
    #[derive(Clone, Copy)]
    enum Kind {
        Started,
        Ringing,
        Ended,
        /// The end of a direct call, which always has a reason.
        PersonalEnded,
    }
    let info = &sm["ServerMessageInfo"];
    let (chat, ts, kind, meeting) = if let Some(sys) = sm.pointer("/ClientMessage/SystemMessage") {
        let chat = s(sys, &["ChatId"])?;
        let ts = n(info, &["Timestamp"])?;
        if sys.get("ChatCreatedInfo").is_some() && ChatId(chat.to_owned()).is_group_call() {
            return Some(Message {
                call: Some(CallNote::Started { url: String::new() }),
                ..system_note(chat, ts, info)
            });
        }
        let (kind, meeting) = [
            ("MeetingStartedMessage", Kind::Started),
            ("PersonalMeetingStartedMessage", Kind::Started),
            ("MeetingEndedMessage", Kind::Ended),
            ("PersonalMeetingEndedMessage", Kind::PersonalEnded),
        ]
        .into_iter()
        .find_map(|(name, kind)| sys.get(name).map(|m| (kind, m)))?;
        (chat, ts, kind, meeting)
    } else {
        let meeting = sm.pointer("/ClientMessage/MeetingCallingMessage/IncomingCall/MeetingInfo")?;
        (
            s(meeting, &["ChatId"])?,
            n(meeting, &["CreateTimestamp"])?,
            Kind::Ringing,
            meeting,
        )
    };
    let url = meeting_url(s(meeting, &["MeetingId"])?);
    let seconds = n(meeting, &["DurationSeconds"]);
    Some(Message {
        call: Some(match kind {
            Kind::Started => CallNote::Started { url },
            Kind::Ringing => CallNote::Ringing { url },
            Kind::Ended => CallNote::Ended {
                url,
                reason: None,
                seconds,
            },
            // Zero is left out of the JSON: no `Reason` is 0, "declined" (the web client reads
            // it as `Reason || 0` too).
            Kind::PersonalEnded => CallNote::Ended {
                url,
                reason: CallEndReason::from_code(n(meeting, &["Reason"]).unwrap_or(0)),
                seconds,
            },
        }),
        ..system_note(chat, ts, info)
    })
}

/// An empty message of Telemost's in `chat` at `ts`, from whoever `info` says it is from.
fn system_note(chat: &str, ts: Timestamp, info: &Value) -> Message {
    Message {
        chat_id: ChatId(chat.to_owned()),
        ts,
        author: UserId(s(info, &["From", "Guid"]).unwrap_or_default().to_owned()),
        text: String::new(),
        thread_parent: None,
        edited: false,
        important: false,
        reactions: vec![],
        thread: None,
        seq_no: n(info, &["SeqNo"]).unwrap_or(0),
        attachments: vec![],
        forwarded: vec![],
        call: None,
        system: None,
        media: None,
        personal_mention: false,
        reads: None,
    }
}

/// Telemost's note about a change of the chat, `SystemMessage{ChatId, …}` by whoever made it:
/// - `ChatCreatedInfo: {InitialInfo: {Name, Description}}`: created the chat (in a group call
///   chat it is the start of the call, see [`call_note`]);
/// - `ParticipantsChangedDiff` (or `…V2`, which may also list groups and departments):
///   `{AddedUsers, RemovedUsers}` of `UserInfo`s;
/// - `UserAction`: 0 left the chat, 1 joined it, 2 joined it by an invite link.
///
/// Other system messages (renames, generic texts) stay out of the feed.
fn chat_note(sm: &Value) -> Option<Message> {
    let sys = sm.pointer("/ClientMessage/SystemMessage")?;
    let info = &sm["ServerMessageInfo"];
    let note = if let Some(created) = sys.get("ChatCreatedInfo") {
        SystemNote::Created {
            name: s(created, &["InitialInfo", "Name"]).unwrap_or_default().to_owned(),
        }
    } else if let Some(diff) = sys
        .get("ParticipantsChangedDiff")
        .or_else(|| sys.get("ParticipantsChangedDiffV2"))
    {
        let guids = |key: &str| -> Vec<UserId> {
            diff.get(key)
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|u| s(u, &["Guid"]))
                .map(|g| UserId(g.to_owned()))
                .collect()
        };
        let (added, removed) = (guids("AddedUsers"), guids("RemovedUsers"));
        if added.is_empty() && removed.is_empty() {
            return None;
        }
        SystemNote::Members { added, removed }
    } else {
        match n(sys, &["UserAction"])? {
            0 => SystemNote::Left,
            1 | 2 => SystemNote::Joined,
            _ => return None,
        }
    };
    Some(Message {
        system: Some(note),
        media: None,
        reads: None,
        ..system_note(s(sys, &["ChatId"])?, n(info, &["Timestamp"])?, info)
    })
}

/// A push about a direct call ringing for the user:
/// `MeetingCallingMessage{RingingId, IncomingCall | RingingEnded}`. The call itself (chat, link,
/// caller) comes from [`from_push`] as a `Ringing` note.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ringing {
    /// The call rings; it repeats every 5 s.
    Incoming { id: String, meeting_id: String },
    /// It stopped ringing: the caller hung up, someone answered (maybe on another device), or
    /// nobody did in time.
    Ended { id: String },
}

pub fn ringing(body: &Value) -> Option<Ringing> {
    let sm = body.get("ServerMessage").unwrap_or(body);
    let calling = sm.pointer("/ClientMessage/MeetingCallingMessage")?;
    let id = s(calling, &["RingingId"])?.to_owned();
    if calling.get("IncomingCall").is_some() {
        Some(Ringing::Incoming {
            id,
            meeting_id: s(calling, &["IncomingCall", "MeetingInfo", "MeetingId"])?.to_owned(),
        })
    } else if calling.get("RingingEnded").is_some() {
        Some(Ringing::Ended { id })
    } else {
        None
    }
}

/// A meeting link from a `MeetingId`, which is either the link itself or the bare meeting number.
pub fn meeting_url(id: &str) -> String {
    if id.starts_with("https://") {
        id.to_owned()
    } else {
        format!("https://telemost.360.yandex.ru/j/{id}")
    }
}

/// The meeting number for comparing identifiers and links that refer to the same room.
pub fn meeting_id(meeting: &str) -> String {
    reqwest::Url::parse(meeting)
        .ok()
        .and_then(|u| u.path_segments()?.rfind(|s| !s.is_empty()).map(str::to_owned))
        .unwrap_or_else(|| meeting.to_owned())
}

/// Forwarded messages: `ForwardedMessages[]{Payload (like Plain), ServerMessageInfo{From, Timestamp}}`.
/// The quoted fragment of the `i`-th one is `Plain.ForwardedMessageStyles[i].Quote`. As in the web
/// client, a reply is the only forwarded message from the message's own chat (the thread chat for a
/// thread reply) or a quoted one.
fn forwarded(sm: &Value) -> Vec<Forwarded> {
    let list = sm
        .get("ForwardedMessages")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let plain = sm.pointer("/ClientMessage/Plain");
    let own_chat = plain.and_then(|p| s(p, &["ChatId"]));
    list.iter()
        .enumerate()
        .filter_map(|(i, f)| {
            let payload = f.get("Payload")?;
            let info = &f["ServerMessageInfo"];
            let chat = s(payload, &["ChatId"]);
            let quote = plain
                .and_then(|p| p.pointer(&format!("/ForwardedMessageStyles/{i}/Quote")))
                .and_then(Value::as_str)
                .filter(|q| !q.trim().is_empty())
                .map(str::to_owned);
            let gone = is_deletion(payload) || info.get("Deleted").and_then(Value::as_bool) == Some(true);
            let media = media(payload).filter(|_| !gone);
            Some(Forwarded {
                author: UserId(s(info, &["From", "Guid"]).unwrap_or_default().to_owned()),
                author_name: s(info, &["From", "DisplayName"]).unwrap_or_default().to_owned(),
                ts: n(info, &["Timestamp"])
                    .or_else(|| n(payload, &["Timestamp"]))
                    .unwrap_or(0),
                chat_id: chat.map(|c| ChatId(c.to_owned())),
                text: if gone {
                    String::new()
                } else {
                    plain_text(payload, media.as_ref())
                },
                attachments: if gone { vec![] } else { attachments(payload) },
                media,
                reply: list.len() == 1 && (quote.is_some() || (chat.is_some() && chat == own_chat)),
                quote,
            })
        })
        .collect()
}

/// Parsed `history` response.
#[derive(Debug, Default)]
pub struct HistoryData {
    pub chats: Vec<Chat>,
    pub users: Vec<User>,
    pub messages: Vec<Message>,
    /// The last `(Timestamp, SeqNo)` of every chat, for read markers.
    pub last: BTreeMap<String, (Timestamp, u64)>,
    /// How the senders of these messages wanted the members told of them, by `(chat, time)`; only
    /// the ones other than [`Alert::Default`].
    pub alerts: BTreeMap<(String, Timestamp), Alert>,
    /// The groups whose `ChatInfo` does not say whether they are open (`IsPublic`): taken for
    /// closed, they are asked about with `get_chats_info`.
    pub visibility_unknown: BTreeSet<ChatId>,
    /// The deleted messages among the records, by number and time: those of a chat's feed, or the replies of
    /// a thread's page.
    pub deleted: Vec<(ChatId, u64, Timestamp)>,
}

/// The times of the records of a `history` page. Deleted messages and service records count
/// too: the feed leaves them out, but the next page must start before (or after) them.
pub fn record_times(v: &Value) -> Vec<Timestamp> {
    v.pointer("/Chats/0/Messages")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|item| record_time(item.get("ServerMessage").unwrap_or(item)))
        .collect()
}

fn record_time(sm: &Value) -> Option<Timestamp> {
    n(sm, &["ServerMessageInfo", "Timestamp"]).or_else(|| n(sm, &["ClientMessage", "Plain", "Timestamp"]))
}

/// Whether record `item` of a `history` page is one of thread `thread`, as [`from_history`] reads it: a
/// reply, a deleted one, or a message of a kind the feed does not show. A record that names another
/// chat is not, nor one with no time or with no message in it (only how it notifies, say): passed
/// over, it would read as a reply gone.
pub fn is_thread_record(item: &Value, thread: &str) -> bool {
    let sm = item.get("ServerMessage").unwrap_or(item);
    let Some(kinds) = sm.get("ClientMessage").and_then(Value::as_object) else {
        return false;
    };
    // The chats the record is of, whether the parser gets to them or not; not those of the messages
    // it forwards or quotes.
    let ringing = sm.pointer("/ClientMessage/MeetingCallingMessage/IncomingCall/MeetingInfo/ChatId");
    let mut owners = kinds.values().filter_map(|kind| kind.get("ChatId")).chain(ringing);
    if !owners.all(|chat| chat.as_str() == Some(thread)) {
        return false;
    }
    let here = |chat_id: &ChatId, parent: Option<Timestamp>| {
        // Telemost's notes name the thread's chat itself.
        (parent.is_none() && chat_id.0 == thread)
            || thread_parent(thread).is_some_and(|(chat, ts)| chat_id.0 == chat && parent == Some(ts))
    };
    let known = match parse_server_message(sm, Some(thread), None) {
        Parsed::Message(m) => here(&m.chat_id, m.thread_parent),
        Parsed::Deleted {
            chat_id, thread_parent, ..
        } => here(&chat_id, thread_parent),
        Parsed::Skip => kinds.iter().any(|(kind, v)| kind.ends_with("Message") && v.is_object()),
    };
    known && record_time(sm).is_some_and(|ts| ts > 0)
}

/// The time of the oldest record of a `history` page (see [`record_times`]).
pub fn oldest_record(v: &Value) -> Option<Timestamp> {
    record_times(v).into_iter().min()
}

/// The chat of a push that says it has changed and not in what: an empty `ChatInfoDiff`. Its message unpinned
/// comes so (empty lists are left out), but other changes too, as its public address set.
pub fn unnamed_change(body: &Value) -> Option<&str> {
    let sm = body.get("ServerMessage").unwrap_or(body);
    let sys = sm.pointer("/ClientMessage/SystemMessage")?;
    let diff = sys.get("ChatInfoDiff")?.as_object()?;
    s(sys, &["ChatId"]).filter(|_| diff.is_empty())
}

/// The message pinned in chat `chat`, or none, by a `history` answer; `None` when it does not tell.
pub fn pinned_in(v: &Value, chat: &str) -> Option<Option<Timestamp>> {
    let chats = v.get("Chats")?.as_array()?;
    let info = chats
        .iter()
        .find(|c| s(c, &["ChatId"]) == Some(chat))?
        .get("PinnedMessageInfo")?
        .as_object()?;
    Some(info.get("PinnedMessageTs").and_then(uint).filter(|ts| *ts > 0))
}

/// The `PayloadId`s of the messages of `me` among the records of a `history` page.
pub fn own_payloads(v: &Value, me: &UserId) -> Vec<String> {
    let records = v.pointer("/Chats/0/Messages").and_then(Value::as_array);
    let own = |item: &Value| {
        let sm = item.get("ServerMessage").unwrap_or(item);
        let from = s(sm, &["ServerMessageInfo", "From", "Guid"])?;
        let payload = s(sm, &["ClientMessage", "Plain", "PayloadId"])?;
        (from == me.0).then(|| payload.to_owned())
    };
    records.into_iter().flatten().filter_map(own).collect()
}

/// Parses the response of the `history` WS method.
pub fn from_history(v: &Value, me: Option<&UserId>) -> HistoryData {
    let mut users: BTreeMap<String, User> = BTreeMap::new();
    let mut out = HistoryData::default();
    for chat in v.get("Chats").and_then(Value::as_array).into_iter().flatten() {
        let Some(id) = s(chat, &["ChatId"]) else { continue };
        let chat_id = ChatId(id.to_owned());
        // The peer of a direct chat, even when none of the chat's messages is theirs.
        if let Some(u) = chat.get("PartnerInfo").and_then(user_from) {
            learn(&mut users, u);
        }
        let mut last_ts = n(chat, &["LastTsMcs"]).unwrap_or(0);
        let thread = thread_parent(id).map(|(_, parent)| parent);
        for item in chat.get("Messages").and_then(Value::as_array).into_iter().flatten() {
            let sm = item.get("ServerMessage").unwrap_or(item);
            if let Some(u) = sm.pointer("/ServerMessageInfo/From").and_then(user_from) {
                learn(&mut users, u);
            }
            for read in sm
                .get("RecentUserReads")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                if let Some(u) = read.get("UserInfo").and_then(user_from) {
                    learn(&mut users, u);
                }
            }
            for u in reaction_authors(sm).into_iter().chain(mentioned_users(sm)) {
                learn(&mut users, u);
            }
            match parse_server_message(sm, Some(id), me) {
                Parsed::Message(m) => {
                    last_ts = last_ts.max(m.ts);
                    let alert = Alert::from_code(n(sm, &["ClientMessage", "NotificationBehaviour"]).unwrap_or(0));
                    if alert != Alert::Default {
                        out.alerts.insert((id.to_owned(), m.ts), alert);
                    }
                    out.messages.push(*m);
                }
                Parsed::Deleted {
                    ts, thread_parent: of, ..
                } if of == thread => {
                    let seq = n(sm, &["ServerMessageInfo", "SeqNo"]).filter(|seq| *seq > 0);
                    out.deleted.extend(seq.map(|seq| (chat_id.clone(), seq, ts)));
                }
                Parsed::Deleted { .. } | Parsed::Skip => {}
            }
        }
        out.last
            .insert(id.to_owned(), (last_ts, n(chat, &["LastSeqNo"]).unwrap_or(0)));
        let info = &chat["ChatInfo"];
        let seen = n(chat, &["LastSeenByMeSeqNo"]).unwrap_or(0);
        let unread = n(chat, &["LastSeqNo"]).unwrap_or(0).saturating_sub(seen);
        let public = info.get("IsPublic").and_then(Value::as_bool);
        let kind = chat_kind(id, me, public.unwrap_or(false));
        if public.is_none() && matches!(kind, ChatKind::Group { .. }) && !chat_id.is_meeting() {
            out.visibility_unknown.insert(chat_id.clone());
        }
        out.chats.push(Chat {
            name: s(info, &["Name"]).unwrap_or_default().to_owned(),
            description: s(info, &["Description"]).filter(|d| !d.is_empty()).map(str::to_owned),
            member_count: count32(n(info, &["MemberCount"]).unwrap_or(0)),
            unread: count32(unread.min(999)),
            personal_mentions: mention_times(chat),
            muted: chat.get("Muted").and_then(Value::as_bool).unwrap_or(false),
            last_ts,
            peer_seen_ts: n(chat, &["LastSeenTsMcs"]).unwrap_or(0),
            last_seq: n(chat, &["LastSeqNo"]).unwrap_or(0),
            seen_seq: Some(seen),
            seen_ts: n(chat, &["LastSeenByMeTsMcs"]).unwrap_or(0),
            pinned: n(chat, &["PinnedMessageInfo", "PinnedMessageTs"]).filter(|ts| *ts > 0),
            organizations: info
                .get("OrganizationIds")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(uint)
                .collect(),
            role: chat.get("MyRole").and_then(my_role),
            ..Chat::new(chat_id, kind)
        });
    }
    out.users = users.into_values().collect();
    out
}

/// The user's role in a chat of the chat list: `MyRole {Role, Rights, Version}`, `Role` 1 for
/// a member and 2 for an admin, none for a channel's subscriber. Without `Rights` nothing is
/// known.
fn my_role(v: &Value) -> Option<MyRole> {
    Some(MyRole {
        admin: n(v, &["Role"]) == Some(2),
        rights: n(v, &["Rights"])?,
        version: n(v, &["Version"]).unwrap_or(0),
    })
}

/// The user's role from the `chat_member` of a `roles_changed` push:
/// `{role: "member" | "admin", rights: ["leave", "read", …], version}`.
fn chat_member_role(v: &Value) -> Option<MyRole> {
    named_role(v, "version")
}

/// The user's role in a chat that came over HTTP (`get_chats_info`, `activate_chat`), read as the
/// web client does: its `chat_member`, else its own `rights`, `role` and `role_version`. Without
/// them nothing is known.
pub fn info_role(info: &Value) -> Option<MyRole> {
    info.get("chat_member")
        .and_then(chat_member_role)
        .or_else(|| named_role(info, "role_version"))
}

/// Whether the user has the right Telemost names `name` in a chat that came over HTTP, as the web
/// client reads it: such as `join`, which [`mostik_core::Right`] has no bit for. The rights of the
/// chat's `chat_member` when there is one (none without its `rights`), else its own `rights`.
pub fn info_has_right(info: &Value, name: &str) -> bool {
    let rights = match info_member(info) {
        Some(member) => member.get("rights"),
        None => info.get("rights"),
    };
    rights
        .and_then(Value::as_array)
        .is_some_and(|rights| rights.iter().any(|r| r == name))
}

/// The `chat_member` of a chat that came over HTTP: the user's relation to it, which the web client
/// reads before the chat's own `rights` and `role`.
pub fn info_member(info: &Value) -> Option<&Value> {
    info.get("chat_member").filter(|m| m.is_object())
}

/// Whether the user is in a group or channel that came over HTTP, by their role as the web client
/// reads it: that of its `chat_member`, else its own `role`. A subscriber (of a channel), member,
/// admin or owner is in it; one gone, or without a role, is not.
pub fn info_in_chat(info: &Value) -> bool {
    let role = match info_member(info) {
        Some(member) => member.get("role"),
        None => info.get("role"),
    };
    matches!(
        role.and_then(Value::as_str),
        Some("subscriber" | "member" | "admin" | "owner")
    )
}

/// A role with its rights by name, its version under `version`.
fn named_role(v: &Value, version: &str) -> Option<MyRole> {
    let names = v.get("rights")?.as_array()?;
    Some(MyRole {
        admin: s(v, &["role"]) == Some("admin"),
        rights: MyRole::rights_of(names.iter().filter_map(Value::as_str)),
        version: n(v, &[version]).unwrap_or(0),
    })
}

/// Found messages from the HTTP RPC `search` response with `entities: ["messages"]`:
/// `data.messages.items[].data` is a regular `ServerMessage`. Returns the messages and their authors.
pub fn search_messages(v: &Value, me: Option<&UserId>) -> (Vec<Message>, Vec<User>) {
    let mut users: BTreeMap<String, User> = BTreeMap::new();
    let mut out = Vec::new();
    for item in v
        .pointer("/data/messages/items")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(sm) = item.get("data") else { continue };
        if let Some(u) = sm.pointer("/ServerMessageInfo/From").and_then(user_from) {
            learn(&mut users, u);
        }
        for u in reaction_authors(sm).into_iter().chain(mentioned_users(sm)) {
            learn(&mut users, u);
        }
        if let Parsed::Message(m) = parse_server_message(sm, None, me) {
            out.push(*m);
        }
    }
    (out, users.into_values().collect())
}

/// How many messages chat `chat` of a `history` answer has without the deleted ones, by its counters.
fn undeleted(chat: &Value) -> Option<u64> {
    let total = n(chat, &["Counters", "TotalMessageCount"])?;
    Some(total.saturating_sub(n(chat, &["Counters", "HiddenMessageCount"]).unwrap_or(0)))
}

/// How many replies the thread of a `history` page has in all, without the deleted ones. None with no
/// counters of its chat: the number of its last reply counts the deleted ones too.
pub fn thread_total(v: &Value) -> Option<u32> {
    undeleted(v.pointer("/Chats/0")?).map(count32)
}

/// Followed threads from `history` with `Threads: true`: every item is a thread chat
/// (`100/<ns>/<uuid>_<ts>`) with its `ThreadParentMessage` and read counters. Returns the
/// threads, newest reply first, and the people they mention.
pub fn followed_threads(v: &Value, me: Option<&UserId>) -> (Vec<FollowedThread>, Vec<User>) {
    let mut users: BTreeMap<String, User> = BTreeMap::new();
    let mut out = Vec::new();
    for chat in v.get("Chats").and_then(Value::as_array).into_iter().flatten() {
        let Some((parent_chat, parent_ts)) = s(chat, &["ChatId"]).and_then(thread_parent) else {
            continue;
        };
        let Some(sm) = chat.get("ThreadParentMessage") else {
            continue;
        };
        let from = sm.pointer("/ServerMessageInfo/From").and_then(user_from);
        for u in from.into_iter().chain(mentioned_users(sm)) {
            learn(&mut users, u);
        }
        let Parsed::Message(mut parent) = parse_server_message(sm, Some(&parent_chat), me) else {
            continue;
        };
        // The parent lives in the chat itself, whatever `Plain.ChatId` says.
        parent.chat_id = ChatId(parent_chat);
        parent.ts = parent_ts;
        // `ThreadState` counts the deleted replies too; the thread chat's counters tell them
        // apart. A thread whose replies are all deleted stays, with none: Telemost still has the
        // user follow it ([`FollowedThread::has_replies`]).
        let replies = undeleted(chat);
        if let Some(replies) = replies {
            parent
                .thread
                .get_or_insert(ThreadSummary {
                    reply_count: 0,
                    last_reply_ts: n(chat, &["LastTsMcs"]).unwrap_or(parent_ts),
                    participants: vec![],
                })
                .reply_count = count32(replies);
        }
        let last_seq = n(chat, &["LastSeqNo"]).unwrap_or(0);
        let unread = last_seq.saturating_sub(n(chat, &["LastSeenByMeSeqNo"]).unwrap_or(0));
        out.push(FollowedThread {
            level: NotifyLevel::from_flags(chat["Muted"].as_bool().unwrap_or(false), false),
            personal_mentions: mention_times(chat),
            unread: count32(replies.map_or(unread, |r| unread.min(r))),
            last_ts: n(chat, &["LastTsMcs"]).unwrap_or(parent_ts),
            last_seq,
            seen_seq: Some(n(chat, &["LastSeenByMeSeqNo"]).unwrap_or(0)),
            seen_ts: n(chat, &["LastSeenByMeTsMcs"]).unwrap_or(0),
            parent: *parent,
        });
    }
    out.sort_by_key(|t| std::cmp::Reverse(t.last_ts));
    (out, users.into_values().collect())
}

/// UI event built from a Xiva push; the type is shared with the UI.
pub use mostik_core::event::{Alert, LiveEvent};

/// Parses the body of a `delivery` push. `None` means the event is not of interest yet.
pub fn from_push(body: &Value, me: Option<&UserId>) -> Option<LiveEvent> {
    let sm = body.get("ServerMessage").unwrap_or(body);
    let cm = sm.get("ClientMessage")?;
    if let Some(sync) = cm.get("StateSync") {
        return state_sync(sync);
    }
    if let Some(typing) = cm.get("Typing").or_else(|| cm.get("TypingEnhanced")) {
        let chat_id = ChatId(s(typing, &["ChatId"])?.to_owned());
        let user = UserId(s(sm, &["ServerMessageInfo", "From", "Guid"])?.to_owned());
        if me == Some(&user) {
            return None;
        }
        return Some(LiveEvent::Typing { chat_id, user });
    }
    let from = s(sm, &["ServerMessageInfo", "From", "Guid"]).map(|g| UserId(g.to_owned()));
    if let Some(heartbeat) = cm.get("Heartbeat") {
        heartbeat.as_object()?;
        let at_ms = match sm.pointer("/ServerMessageInfo/Timestamp") {
            Some(ts) => heartbeat_ms(ts)?,
            None => crate::clock::now_ms(),
        };
        return Some(LiveEvent::Online {
            user: from?,
            at_ms,
            online_for_secs: online_for_secs(heartbeat),
        });
    }
    if let Some(us) = cm.get("UserStatus") {
        let (availability, status) = user_status(us, sm, crate::clock::now_mcs())?;
        return Some(LiveEvent::Status(PresenceInfo {
            user: from?,
            heartbeat_ago_ms: None,
            heartbeat_at_ms: None,
            online_for_secs: None,
            heartbeat_hidden: false,
            availability,
            status,
            status_unknown: false,
            heartbeat_unknown: true,
            status_at: n(sm, &["ServerMessageInfo", "Timestamp"]),
        }));
    }
    if let Some(r) = cm.get("Reaction") {
        let chat = s(r, &["ChatId"])?;
        return Some(LiveEvent::Reactions {
            chat_id: ChatId(thread_parent(chat).map_or_else(|| chat.to_owned(), |(p, _)| p)),
            ts: n(r, &["Timestamp"])?,
            reactions: reactions(sm, me),
            users: reaction_authors(sm),
            version: n(sm, &["ReactionsVersion"]).unwrap_or(0),
        });
    }
    if let Some(seen) = cm.get("SeenMarker") {
        let chat = s(seen, &["ChatId"])?;
        let (me, from) = (me?, from?);
        // Someone else's marker carries the counters of the message it points at; a thread's
        // carries none.
        if &from != me {
            return thread_parent(chat).is_none().then(|| LiveEvent::PeerSeen {
                chat_id: ChatId(chat.to_owned()),
                user: from,
                ts: n(seen, &["Timestamp"]).unwrap_or(0),
                reads: reads(sm),
            });
        }
        // How far: messages after it stay unread, and a late marker reads no newer one.
        let (ts, seq_no) = (n(seen, &["Timestamp"]).unwrap_or(0), n(seen, &["SeqNo"]).unwrap_or(0));
        return Some(match thread_parent(chat) {
            Some((chat_id, parent)) => LiveEvent::ThreadSeen {
                chat_id: ChatId(chat_id),
                parent,
                ts,
                seq_no,
            },
            None => LiveEvent::Seen {
                chat_id: ChatId(chat.to_owned()),
                ts,
                seq_no,
            },
        });
    }
    if let Some(diff) = cm.pointer("/SystemMessage/ChatInfoDiff")
        && let Some(list) = diff.get("PinnedMessageTimestamps")
    {
        let chat = s(&cm["SystemMessage"], &["ChatId"])?;
        let ts = list.as_array().and_then(|l| l.iter().filter_map(uint).max());
        return Some(LiveEvent::Pinned {
            chat_id: ChatId(chat.to_owned()),
            ts,
        });
    }
    let changed = changed(&sm["ServerMessageInfo"]);
    match parse_server_message(sm, None, me) {
        Parsed::Message(message) => Some(LiveEvent::Upsert {
            changed,
            payload_id: if me == Some(&message.author) && !changed {
                s(cm, &["Plain", "PayloadId"]).map(str::to_owned)
            } else {
                None
            },
            author: sm.pointer("/ServerMessageInfo/From").and_then(user_from),
            mentioned: mentioned_users(sm),
            message,
            alert: Alert::from_code(n(cm, &["NotificationBehaviour"]).unwrap_or(0)),
        }),
        Parsed::Deleted {
            chat_id,
            ts,
            thread_parent,
        } => Some(LiveEvent::Deleted {
            chat_id,
            ts,
            thread_parent,
        }),
        Parsed::Skip => None,
    }
}

/// A `StateSync` push: `Data` is base64 JSON `{"type": …, "data": {…}}`, a change of the
/// user's chats, synced settings or calls. Types seen: `you_added`, `you_removed`,
/// `chat_info_changed`, `members_changed_v2`, `user_bucket`, `meeting_updated`, `roles_changed`,
/// `you_added_to_thread`, `you_removed_from_thread`, `scheduled_messages_list_changed`.
fn state_sync(sync: &Value) -> Option<LiveEvent> {
    let data: Value = serde_json::from_slice(&base64(s(sync, &["Data"])?)?).ok()?;
    let d = &data["data"];
    let chat_id = || s(d, &["chat_id"]).map(|id| ChatId(id.to_owned()));
    let text = |key: &str| s(d, &[key]).map(str::to_owned);
    let count = || n(d, &["members_count"]).map(count32);
    match s(&data, &["type"])? {
        "you_added" => Some(LiveEvent::Joined {
            chat_id: s(d, &["chat", "chat_id"])
                .map(|id| ChatId(id.to_owned()))
                .or_else(chat_id)?,
        }),
        "you_removed" => Some(LiveEvent::ChatRemoved { chat_id: chat_id()? }),
        "chat_info_changed" => Some(LiveEvent::ChatChanged {
            chat_id: chat_id()?,
            name: text("name"),
            description: text("description"),
            member_count: count(),
        }),
        // `{chat_id, version, previous_version, roles: {admin: {add, remove}}, chat_member}`:
        // `roles` are the others' changes, which the members list fetches anew when opened.
        "roles_changed" => Some(LiveEvent::RoleChanged {
            chat_id: chat_id()?,
            role: chat_member_role(d.get("chat_member")?)?,
        }),
        // `{thread_id, chat_member}`: the rights there are a thread's, the parent chat's count.
        "you_added_to_thread" => {
            let (chat, parent) = thread_parent(s(d, &["thread_id"])?)?;
            Some(LiveEvent::ThreadJoined {
                chat_id: ChatId(chat),
                parent,
            })
        }
        // `{thread_id, chat_member: {version, rights}}`: unfollowed elsewhere, or the user's only
        // reply in the thread was deleted.
        "you_removed_from_thread" => {
            let (chat, parent) = thread_parent(s(d, &["thread_id"])?)?;
            Some(LiveEvent::ThreadLeft {
                chat_id: ChatId(chat),
                parent,
            })
        }
        // `{chat_id}`, as the web client reads it: a scheduled message was added, changed, sent or
        // deleted, here or on another device.
        crate::scheduled::LIST_CHANGED => Some(LiveEvent::ScheduledChanged { chat_id: chat_id()? }),
        "members_changed_v2" => Some(LiveEvent::ChatChanged {
            chat_id: chat_id()?,
            name: None,
            description: None,
            member_count: Some(count()?),
        }),
        // `{meeting_id, chat_id, create_timestamp, participants_count, max_participants_count,
        // status, version}`, for every chat the user is in, whether or not they are in the call.
        // The version is an ordering value. Keep the whole integer without assuming a time unit.
        "meeting_updated" => Some(LiveEvent::Meeting(Meeting {
            chat_id: chat_id()?,
            url: meeting_url(s(d, &["meeting_id"])?),
            started: n(d, &["create_timestamp"])?,
            participants: count32(n(d, &["participants_count"]).unwrap_or(0)),
            ended: n(d, &["status"]) == Some(2),
            version: d["version"].as_u64(),
        })),
        "user_bucket" => {
            let value = &d["bucket_value"];
            match s(d, &["bucket_name"])? {
                crate::stickers::BUCKET => Some(LiveEvent::StickerPacks {
                    list: crate::stickers::list(d)?,
                }),
                // What is no list of folders says nothing of them.
                "folders" => value.is_object().then(|| LiveEvent::Folders {
                    folders: chat_folders(value),
                }),
                "pinned_chats" => Some(LiveEvent::Starred {
                    chats: pinned_chats(value),
                }),
                "chat_mutings" => Some(LiveEvent::Mutings {
                    chats: chat_mutings(value),
                }),
                "status" => Some(LiveEvent::Paused { pause: pause(value) }),
                _ => None,
            }
        }
        _ => None,
    }
}

/// Decodes base64, standard or URL-safe, with or without padding.
fn base64(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in text.bytes().filter(|c| !c.is_ascii_whitespace() && *c != b'=') {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return None,
        };
        acc = (acc << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Some(out)
}

/// The chats of the `pinned_chats` bucket value: `{"pinned_chats": [chat ids]}`.
fn pinned_chats(value: &Value) -> Vec<ChatId> {
    value
        .get("pinned_chats")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(|id| ChatId(id.to_owned()))
        .collect()
}

/// The notification pause of the `status` bucket value `{mute_deadline, mute_mode}`. Telemost
/// writes it itself right after each own `UserStatus`: `mute_mode` is its `NotificationMode`
/// (1: notifications off), `mute_deadline` its time plus `Duration`, in µs (0: no end). When the
/// deadline passes, nothing is sent.
fn pause(value: &Value) -> Option<Pause> {
    (n(value, &["mute_mode"]).unwrap_or(0) != 0).then(|| Pause {
        until: n(value, &["mute_deadline"]).filter(|t| *t > 0),
    })
}

/// The muted chats of the `chat_mutings` bucket value: `{"<chat id>": {mute, mute_mentions}}`.
fn chat_mutings(value: &Value) -> Vec<(ChatId, NotifyLevel)> {
    let flag = |m: &Value, key: &str| m.get(key).and_then(Value::as_bool).unwrap_or(false);
    value
        .as_object()
        .into_iter()
        .flatten()
        .map(|(id, m)| {
            (
                ChatId(id.clone()),
                NotifyLevel::from_flags(flag(m, "mute"), flag(m, "mute_mentions")),
            )
        })
        .filter(|(_, level)| *level != NotifyLevel::All)
        .collect()
}

/// A chat from a `get_chats_info` item: `{chat_id, name, description, public, members_count,
/// organization_ids}`. Counters and times are left for the messages to fill in. The flag is
/// `public` (seen 2026-11-20); reading `is_public` made every chat that came this way, such as a
/// channel just created or one the user was added to, look private.
pub fn chat_from_info(info: &Value, me: Option<&UserId>) -> Option<Chat> {
    let id = s(info, &["chat_id"])?;
    let kind = chat_kind(id, me, info_public(info).unwrap_or(false));
    // Like the history, direct chats belong to no organization: they show in all of them.
    let organizations = match kind {
        ChatKind::Direct { .. } | ChatKind::Notes => vec![],
        _ => info
            .get("organization_ids")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(uint)
            .collect(),
    };
    Some(Chat {
        name: s(info, &["name"]).unwrap_or_default().to_owned(),
        description: s(info, &["description"]).filter(|d| !d.is_empty()).map(str::to_owned),
        member_count: count32(n(info, &["members_count"]).unwrap_or(0)),
        organizations,
        role: info_role(info),
        ..Chat::new(ChatId(id.to_owned()), kind)
    })
}

/// Whether a `get_chats_info` item is an open chat (a channel too, which [`ChatKind::Broadcast`]
/// does not say), if it tells: by `public`, or `is_public` of older answers; without either, as
/// the web client reads it, a chat with an invite hash is open. `None` when it does not tell.
pub fn info_public(info: &Value) -> Option<bool> {
    ["public", "is_public"]
        .into_iter()
        .find_map(|key| info.get(key).and_then(Value::as_bool))
        .or_else(|| {
            info.get("invite_hash")
                .and_then(Value::as_str)
                .is_some_and(|h| !h.is_empty())
                .then_some(true)
        })
}

/// Whether an answer of `history` reports an error: `ErrorInfos`, as when the chat is no longer the user's, or a
/// `Status` that is not of success (`{"Status": 13, "Details": …}`). What it has of `Chats` does not tell then what is
/// not there.
pub fn reports_error(answer: &Value) -> bool {
    let errors = answer.get("ErrorInfos").and_then(Value::as_array);
    errors.is_some_and(|errors| !errors.is_empty())
        || answer.get("Status").and_then(Value::as_u64).is_some_and(|s| s > 1)
}

/// The answer of `history` to a question about chats, unless it is an error with none of them ([`reports_error`]):
/// taken for the answer, it would say that there are none.
pub fn chats_answer(answer: Value) -> Result<Value, Value> {
    let none = answer.get("Chats").and_then(Value::as_array).is_none_or(Vec::is_empty);
    if none && reports_error(&answer) {
        Err(answer)
    } else {
        Ok(answer)
    }
}

/// Whether the groups `asked` are open, by a `get_chats_info` answer (`{data: {chats: [...]}}`): only
/// those it tells of. The history may leave `IsPublic` out of the `ChatInfo` of an open channel
/// (seen 2026-12-16 on one made open after it was created), and it would show with a lock.
pub fn visibility(answer: &Value, asked: &BTreeSet<ChatId>) -> Vec<(ChatId, bool)> {
    answer
        .pointer("/data/chats")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|info| {
            let id = ChatId(s(info, &["chat_id"])?.to_owned());
            let open = info_public(info)?;
            asked.contains(&id).then_some((id, open))
        })
        .collect()
}

/// Builds the UI snapshot: "Channels", "Direct messages" and "Meeting chats" sections.
pub fn snapshot(me: User, organization: String, mut data: HistoryData) -> Snapshot {
    data.chats.sort_by_key(|c| std::cmp::Reverse(c.last_ts));
    let (mut channels, mut dms, mut meetings) = (Vec::new(), Vec::new(), Vec::new());
    // The chat with oneself, like "you" in Slack, always comes first among direct messages.
    if let Some(notes) = data.chats.iter().find(|c| c.kind == ChatKind::Notes) {
        dms.push(notes.id.clone());
    }
    for ch in data.chats.iter().filter(|ch| ch.kind != ChatKind::Notes) {
        match ch.home_section() {
            "dms" => dms.push(ch.id.clone()),
            "meetings" => meetings.push(ch.id.clone()),
            _ => channels.push(ch.id.clone()),
        }
    }
    let mut users = data.users;
    if !users.iter().any(|u| u.id == me.id) {
        users.push(me.clone());
    }
    // Direct chat peers that the history says nothing about.
    for ch in &data.chats {
        if let ChatKind::Direct { peer } = &ch.kind
            && !users.iter().any(|u| &u.id == peer)
        {
            let name = if ch.name.is_empty() { UNKNOWN_USER } else { &ch.name };
            users.push(User::named(peer.clone(), name));
        }
    }
    let section = |id: &str, title: &str, chats| Section {
        id: id.into(),
        title: title.into(),
        chats,
    };
    Snapshot {
        me: me.id,
        organization,
        organization_avatar: None,
        organizations: vec![],
        users,
        chats: data.chats,
        sections: vec![
            section("channels", "Channels", channels),
            section("dms", "Direct messages", dms),
            section("meetings", "Meeting chats", meetings),
        ],
        messages: data.messages,
        deleted: data.deleted,
        folders: vec![],
        thread_mutings: Default::default(),
        stickers: Default::default(),
        paused: None,
    }
}

/// `UserStatus` → availability and custom status (emoji and text).
fn user_status(v: &Value, message: &Value, now: Timestamp) -> Option<(Availability, Option<CustomStatus>)> {
    let availability = Availability::from_code(n(v, &["Availability"]).unwrap_or(0));
    // A subscription can replay an old message. Duration starts at the server timestamp.
    let mut until = n(v, &["Duration"]).filter(|&d| d > 0).and_then(|d| {
        let sent = n(message, &["ServerMessageInfo", "Timestamp"])?;
        sent.checked_add(d.checked_mul(1_000_000)?)
            .filter(|&t| t <= MAX_SAFE_INTEGER)
    });
    if availability == Availability::DoNotDisturb {
        if until.is_some_and(|t| t <= now) {
            return None;
        }
        // This duration belongs to the pause. The status's own deadline is unknown.
        until = None;
    }
    let status = v.get("CustomStatus").and_then(|c| {
        let emoji = s(c, &["Emoji"]).unwrap_or_default().to_owned();
        let text = s(c, &["Text"]).unwrap_or_default().to_owned();
        (!emoji.is_empty() || !text.is_empty()).then_some(CustomStatus {
            until,
            emoji,
            text,
            in_meeting: is_meeting_status(v),
        })
    });
    Some((availability, status))
}

/// Whether a `UserStatus` is the "In meeting" status that Telemost itself sets for the time of a
/// call (📞, `IconName: telemost`), and not one the user chose.
pub fn is_meeting_status(user_status: &Value) -> bool {
    let Some(c) = user_status.get("CustomStatus") else {
        return false;
    };
    s(c, &["IconName"]) == Some("telemost")
        || (s(c, &["Emoji"]) == Some("📞")
            && s(c, &["Localizations", "en"]).is_some_and(|t| t.eq_ignore_ascii_case("In meeting")))
}

/// Own raw `UserStatus` from the `subscribe` response with `MessageBodyTypes: [26]`.
pub fn own_user_status<'a>(v: &'a Value, me: &UserId) -> Option<&'a Value> {
    v.get("LastMessages")?
        .as_array()?
        .iter()
        .find(|m| s(m, &["ServerMessageInfo", "From", "Guid"]) == Some(me.0.as_str()))?
        .pointer("/ClientMessage/UserStatus")
}

/// Statuses from the `subscribe` response with `MessageBodyTypes: [26]`.
pub fn statuses_from_subscribe(v: &Value) -> Vec<PresenceInfo> {
    let now = n(v, &["CurrentTime"]).unwrap_or_else(crate::clock::now_mcs);
    v.get("LastMessages")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|m| {
            let user = UserId(s(m, &["ServerMessageInfo", "From", "Guid"])?.to_owned());
            let (availability, status) =
                user_status(m.pointer("/ClientMessage/UserStatus").unwrap_or(&Value::Null), m, now)?;
            Some(PresenceInfo {
                user,
                heartbeat_ago_ms: None,
                heartbeat_at_ms: None,
                online_for_secs: None,
                heartbeat_hidden: false,
                availability,
                status,
                status_unknown: false,
                heartbeat_unknown: true,
                status_at: n(m, &["ServerMessageInfo", "Timestamp"]),
            })
        })
        .collect()
}

/// Telemost web 3.12.6 (`app.js`, UserHeartbeatSubscriptionController) uses the same
/// timestamp and lifetime for pushes and subscriptions. Despite the name, OnlineUntil
/// is a duration in seconds. Missing or zero means the default lifetime.
fn online_for_secs(heartbeat: &Value) -> Option<u32> {
    let seconds = u32::try_from(heartbeat.get("OnlineUntil")?.as_u64()?).ok()?;
    (seconds > 0).then_some(seconds)
}

fn heartbeat_ms(timestamp: &Value) -> Option<u64> {
    let ms = uint(timestamp)?.saturating_add(500) / 1000;
    (ms > 0).then_some(ms)
}

/// The last heartbeat in a `subscribe` answer for `MessageBodyType: 2`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Heartbeat {
    Hidden,
    Empty,
    Seen {
        at_ms: u64,
        ago_ms: u64,
        online_for_secs: Option<u32>,
    },
}

pub fn heartbeat_from_subscribe(v: &Value) -> Heartbeat {
    if v.get("HeartbeatAccessGranted")
        .is_some_and(|access| access.as_bool() != Some(true))
    {
        return Heartbeat::Hidden;
    }
    let msg = &v["LastMessage"];
    let at = msg.pointer("/ServerMessageInfo/Timestamp").and_then(heartbeat_ms);
    let now = v.get("CurrentTime").and_then(heartbeat_ms);
    let Some((at_ms, now)) = at.zip(now).filter(|(at, now)| at <= now) else {
        return if v["HeartbeatAccessGranted"] == true {
            Heartbeat::Empty
        } else {
            Heartbeat::Hidden
        };
    };
    Heartbeat::Seen {
        at_ms,
        ago_ms: now - at_ms,
        online_for_secs: msg.pointer("/ClientMessage/Heartbeat").and_then(online_for_secs),
    }
}

/// `get_users_data` answers about at most this many people: the rest of a longer list is
/// silently left out (checked on 2026-11-11: 40 asked, the first 32 returned).
pub const PROFILES_PER_REQUEST: usize = 32;

/// Profiles from the HTTP RPC `get_users_data` response (`{guids: [...]}`).
pub fn profiles(v: &Value) -> Vec<UserProfile> {
    v.pointer("/data/users")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(profile)
        .collect()
}

/// A person's record of the directory, as `get_users_data` and the global `search` give it.
pub fn profile(u: &Value) -> Option<UserProfile> {
    let text = |path: &[&str]| s(u, path).filter(|x| !x.is_empty()).map(str::to_owned);
    Some(UserProfile {
        id: UserId(s(u, &["guid"])?.to_owned()),
        display_name: text(&["display_name"]).unwrap_or_default(),
        email: text(&["email"]),
        position: text(&["employee_info", "position"]),
        department: text(&["employee_info", "department", "name"]),
        organization: u
            .pointer("/employees_info/0/organization_name")
            .and_then(Value::as_str)
            .filter(|x| !x.is_empty())
            .map(str::to_owned),
        nickname: text(&["nickname"]),
        avatar: text(&["avatar_id"]),
    })
}

/// The records of `entity` (`chats`, `users`) a global `search` found: `data.<entity>.items[].data`,
/// a chat as `get_chats_info` gives it, a person as `get_users_data` does. The search covers an
/// organization only with `organization_id` (checked on 2026-11-15: without it, nothing).
pub fn search_items<'a>(v: &'a Value, entity: &str) -> impl Iterator<Item = &'a Value> + use<'a> {
    v.pointer(&format!("/data/{entity}/items"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|item| item.get("data"))
}

/// Own GUID from the chat list of a `history` response, for when `whoami` has failed: the chat
/// with oneself (`<me>_<me>`), otherwise the only GUID that every direct chat shares.
pub fn own_guid(history: &Value) -> Option<UserId> {
    let pairs: Vec<(&str, &str)> = history
        .get("Chats")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|c| s(c, &["ChatId"]))
        .filter(|id| !id.contains('/'))
        .filter_map(|id| id.split_once('_'))
        .filter(|(a, b)| !a.is_empty() && !b.is_empty())
        .collect();
    if let Some((a, _)) = pairs.iter().find(|(a, b)| a == b) {
        return Some(UserId((*a).to_owned()));
    }
    let (a, b) = *pairs.first()?;
    let shared: Vec<&str> = [a, b]
        .into_iter()
        .filter(|g| pairs.iter().all(|(x, y)| x == g || y == g))
        .collect();
    match shared[..] {
        [g] => Some(UserId(g.to_owned())),
        _ => None,
    }
}

/// A `whoami`-shaped answer built from one's own directory profile, for when `whoami` has failed.
pub fn whoami_from_profile(me: &UserId, profile: Option<&UserProfile>) -> Value {
    let mut info = json!({ "Guid": me.0 });
    if let Some(p) = profile {
        info["DisplayName"] = Value::from(p.display_name.as_str());
        if let Some(a) = &p.avatar {
            info["AvatarId"] = Value::from(a.as_str());
        }
        if let Some(o) = &p.organization {
            info["OrganizationInfos"] = json!([{ "OrganizationName": o }]);
        }
    }
    json!({ "UserInfo": info })
}

/// Members from the `get_chat_members` response: the same records as `get_users_data`, plus `role`.
pub fn members(v: &Value) -> Vec<ChatMember> {
    let roles: BTreeMap<String, String> = v
        .pointer("/data/users")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|u| {
            Some((
                s(u, &["guid"])?.to_owned(),
                s(u, &["role"]).unwrap_or("member").to_owned(),
            ))
        })
        .collect();
    profiles(v)
        .into_iter()
        .map(|p| {
            let role = roles.get(&p.id.0).cloned().unwrap_or_else(|| "member".into());
            ChatMember { profile: p, role }
        })
        .collect()
}

/// ID of the direct chat with oneself.
pub fn notes_chat_id(me: &UserId) -> ChatId {
    ChatId(format!("{0}_{0}", me.0))
}

/// "Notes" chat for the snapshot when the history lacks it (just created, no messages yet).
pub fn notes_chat(me: &UserId) -> Chat {
    Chat {
        member_count: 1,
        ..Chat::new(notes_chat_id(me), ChatKind::Notes)
    }
}

/// Whether a folder of the `folders` bucket is one of chat types ("Личные", "Новые", support
/// chats): a filter rather than a list of chats.
fn is_type_folder(f: &Value) -> bool {
    f.get("included_type_ids")
        .and_then(Value::as_array)
        .is_some_and(|l| !l.is_empty())
}

/// The folders listing their chats by hand from the `folders` bucket value:
/// `{"<org id>": {"custom_folders": [{id, name, included_chat_ids, …}], "main_folder": …}}`.
pub fn chat_folders(value: &Value) -> Vec<ChatFolder> {
    let Some(orgs) = value.as_object() else {
        return vec![];
    };
    orgs.iter()
        .flat_map(|(org, v)| {
            v.get("custom_folders")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter(|f| !is_type_folder(f))
                .filter_map(move |f| {
                    Some(ChatFolder {
                        id: s(f, &["id"])?.to_owned(),
                        org: org.clone(),
                        name: s(f, &["name"]).unwrap_or_default().to_owned(),
                        chats: f
                            .get("included_chat_ids")
                            .and_then(Value::as_array)
                            .into_iter()
                            .flatten()
                            .filter_map(Value::as_str)
                            .map(|id| ChatId(id.to_owned()))
                            .collect(),
                    })
                })
        })
        .collect()
}

/// Writes the organization's folders into the `folders` bucket value: they replace its folders
/// of chats in this order, keeping the fields Mostik does not know (icon, pinned chats); the
/// folders by chat type stay where they are, as do other organizations.
pub fn put_chat_folders(value: &mut Value, org: &str, folders: &[ChatFolder]) {
    if !value.is_object() {
        *value = json!({});
    }
    let entry = &mut value[org];
    if !entry.is_object() {
        *entry = json!({ "custom_folders": [], "main_folder": { "excluded_folder_ids": [] } });
    }
    let old: Vec<Value> = entry
        .get("custom_folders")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let write = |f: &ChatFolder| {
        let mut v = old
            .iter()
            .find(|o| s(o, &["id"]) == Some(f.id.as_str()) && !is_type_folder(o))
            .cloned()
            .unwrap_or_else(|| {
                json!({ "excluded_chat_ids": [], "excluded_type_ids": [], "included_type_ids": [],
                        "pinned_chat_ids": [] })
            });
        let chats: Vec<&str> = f.chats.iter().map(|c| c.0.as_str()).collect();
        if let Some(pinned) = v.get_mut("pinned_chat_ids").and_then(Value::as_array_mut) {
            pinned.retain(|p| p.as_str().is_some_and(|p| chats.contains(&p)));
        }
        v["id"] = json!(f.id);
        v["name"] = json!(f.name);
        v["included_chat_ids"] = json!(chats);
        v
    };
    let mut mine = folders.iter().map(write);
    let mut list: Vec<Value> = old
        .iter()
        .filter_map(|o| {
            if is_type_folder(o) {
                Some(o.clone())
            } else {
                mine.next()
            }
        })
        .collect();
    list.extend(mine);
    entry["custom_folders"] = json!(list);
}

/// Synced setting `name` of a `get_buckets` answer: `{bucket_name, bucket_value, version}`.
pub fn bucket<'a>(buckets: &'a Value, name: &str) -> Option<&'a Value> {
    buckets
        .pointer("/data/buckets")?
        .as_array()?
        .iter()
        .find(|b| b["bucket_name"] == name)
}

/// Whether `buckets` (`get_buckets`) has the chat folders.
pub fn has_folders(buckets: &Value) -> bool {
    bucket(buckets, "folders").is_some_and(|b| b["bucket_value"].is_object())
}

/// Applies synced settings (`get_buckets`): chat folders, pinned chats go to the "Starred"
/// section, muted chats set `Chat::muted`, a notification pause sets `Snapshot::paused`.
pub fn apply_buckets(snapshot: &mut Snapshot, buckets: &Value) {
    let value = |name: &str| bucket(buckets, name).map(|b| &b["bucket_value"]);
    if let Ok(list) = crate::stickers::from_buckets(buckets) {
        snapshot.stickers.accept_read(list);
    }
    snapshot.folders = value("folders").map(chat_folders).unwrap_or_default();
    snapshot.paused = value("status").and_then(pause);
    if let Some(mutings) = value("chat_mutings") {
        for (id, level) in chat_mutings(mutings) {
            if id.is_thread() {
                snapshot.thread_mutings.insert(id, level);
            } else if let Some(ch) = snapshot.chats.iter_mut().find(|ch| ch.id == id) {
                ch.set_notify_level(level);
            }
        }
    }
    let pinned: Vec<ChatId> = value("pinned_chats")
        .map(pinned_chats)
        .unwrap_or_default()
        .into_iter()
        .filter(|id| snapshot.chat(id).is_some())
        .collect();
    if pinned.is_empty() {
        return;
    }
    for sec in &mut snapshot.sections {
        sec.chats.retain(|id| !pinned.contains(id));
    }
    snapshot.sections.insert(
        0,
        Section {
            id: "starred".into(),
            title: "Starred".into(),
            chats: pinned,
        },
    );
}

#[cfg(test)]
pub(crate) mod tests {

    #[test]
    fn direct_chat_peer_is_named_by_partner_info() {
        let me = UserId("me".into());
        let list = json!({"Chats": [{"ChatId": "os_me", "LastSeqNo": 1,
            "PartnerInfo": {"DisplayName": "Olga Sokolova", "Guid": "os", "PublicName": "Olga Sokolova"},
            "Messages": [{"ServerMessage": {"ClientMessage": {"Plain": {"ChatId": "os_me", "Text": {"MessageText": "hi"}}},
                "ServerMessageInfo": {"From": {"DisplayName": "Me", "Guid": "me"}, "SeqNo": 1, "Timestamp": 5}}}]}]});
        let data = from_history(&list, Some(&me));
        let peer = data
            .users
            .iter()
            .find(|u| u.id.0 == "os")
            .map(|u| u.display_name.as_str());
        assert_eq!(peer, Some("Olga Sokolova"));
    }

    #[test]
    fn meeting_status_is_telemost_own() {
        let call = json!({"CustomStatus": {"Emoji": "📞", "Text": "На встрече",
            "Localizations": {"en": "In meeting", "ru": "На встрече"}, "IconName": "telemost"}});
        assert!(is_meeting_status(&call));
        let without_icon = json!({"CustomStatus": {"Emoji": "📞", "Text": "На встрече",
            "Localizations": {"en": "In meeting"}}});
        assert!(is_meeting_status(&without_icon));
        // The user's own phone status stays.
        assert!(!is_meeting_status(
            &json!({"CustomStatus": {"Emoji": "📞", "Text": "Созвоны до обеда"}})
        ));
        assert!(!is_meeting_status(&json!({"Availability": 3})));
    }

    #[test]
    fn followed_threads_with_unread() {
        let v = json!({"Chats": [
            {"ChatId": "100/0/abc_42", "LastSeqNo": 5, "LastSeenByMeSeqNo": 3, "LastSeenByMeTsMcs": 70, "LastTsMcs": 90,
             "Muted": true, "MentionTsMcs": [80,80],
             "ThreadParentMessage": {"ClientMessage": {"Plain": {"ChatId": "0/0/abc", "Text": {"MessageText": "plan"}}},
                "ServerMessageInfo": {"Timestamp": 42, "From": {"Guid": "u1", "DisplayName": "Anna"},
                    "ThreadState": {"LastSeqNo": 5, "LastTsMcs": 90}}}},
            {"ChatId": "100/0/def_7", "LastSeqNo": 2, "LastSeenByMeSeqNo": 2, "LastTsMcs": 95,
             "ThreadParentMessage": {"ClientMessage": {"Plain": {"ChatId": "0/0/def", "Text": {"MessageText": "q"}}},
                "ServerMessageInfo": {"Timestamp": 7, "From": {"Guid": "u2"}}}},
            {"ChatId": "0/0/not-a-thread", "LastSeqNo": 1}
        ]});
        let (threads, users) = followed_threads(&v, None);
        assert_eq!(threads.len(), 2);
        assert_eq!(
            (
                threads[0].parent.chat_id.0.as_str(),
                threads[0].parent.ts,
                threads[0].unread
            ),
            ("0/0/def", 7, 0)
        );
        let t = &threads[1];
        assert_eq!(
            (t.parent.chat_id.0.as_str(), t.parent.ts, t.parent.text.as_str()),
            ("0/0/abc", 42, "plan")
        );
        assert_eq!((t.unread, t.last_ts, t.last_seq), (2, 90, 5));
        assert_eq!((t.seen_seq, t.seen_ts), (Some(3), 70));
        assert_eq!(t.level, NotifyLevel::Mentions);
        assert_eq!(t.personal_mentions, [80].into());
        assert_eq!(threads[0].level, NotifyLevel::All);
        assert!(threads[0].personal_mentions.is_empty());
        assert_eq!(t.parent.thread.as_ref().map(|t| t.reply_count), Some(5));
        assert_eq!(users.len(), 2);
        let me = UserId("me".into());
        let seen = json!({"ClientMessage": {"SeenMarker": {"ChatId": "100/0/abc_42", "SeqNo": 5}}, "ServerMessageInfo": {"From": {"Guid": "me"}}});
        assert_eq!(
            from_push(&seen, Some(&me)),
            Some(LiveEvent::ThreadSeen {
                chat_id: ChatId("0/0/abc".into()),
                parent: 42,
                ts: 0,
                seq_no: 5
            })
        );
    }

    /// Deleted replies, as Telemost listed them on 2026-11-27: `ThreadState` and `LastSeqNo` still
    /// count them, the thread chat's `Counters` keep them as `HiddenMessageCount`.
    #[test]
    fn followed_threads_without_deleted_replies() {
        let thread = |id: &str, ts: u64, last: u64, seen: u64, total: u64, hidden: u64| {
            json!({"ChatId": id, "LastSeqNo": last, "LastSeenByMeSeqNo": seen, "LastTsMcs": 90,
                "Counters": {"TotalMessageCount": total, "HiddenMessageCount": hidden},
                "ThreadParentMessage": {"ClientMessage": {"Plain": {"ChatId": "0/0/abc", "Text": {"MessageText": "p"}}},
                    "ServerMessageInfo": {"Timestamp": ts, "From": {"Guid": "u1"},
                        "ThreadState": {"LastSeqNo": last, "LastTsMcs": 90}}}})
        };
        let v = json!({"Chats": [
            // Its only reply deleted unread: followed, with no replies and none unread.
            thread("100/0/abc_1", 1, 1, 0, 1, 1),
            // One of three deleted, unread ones among them.
            thread("100/0/abc_2", 2, 3, 0, 3, 1),
        ]});
        let (threads, _) = followed_threads(&v, None);
        let got: Vec<_> = threads
            .iter()
            .map(|t| {
                let count = t.parent.thread.as_ref().map(|t| t.reply_count);
                (t.parent.ts, count, t.unread, t.has_replies())
            })
            .collect();
        assert_eq!(got, [(1, Some(0), 0, false), (2, Some(2), 2, true)]);
        // A page of one thread says the same; with no counters, nothing: the number of the last
        // reply counts the deleted ones.
        let page = |chat: Value| thread_total(&json!({ "Chats": [chat] }));
        assert_eq!(page(thread("100/0/abc_2", 2, 60, 0, 60, 1)), Some(59));
        assert_eq!(page(json!({"ChatId": "100/0/abc_2", "LastSeqNo": 60})), None);
        assert_eq!(
            page(json!({"ChatId": "100/0/abc_2", "LastSeqNo": 60, "Counters": {}})),
            None
        );
        assert_eq!(thread_total(&json!({"Chats": []})), None);
    }

    /// Threads of a direct chat, as the web client showed them on 2026-11-27: the thread chat is
    /// `110/0/<direct chat>_<parent time>`; replies, read markers, `you_added_to_thread` and the
    /// list of followed threads name it.
    #[test]
    fn direct_chat_threads() {
        let dm = "aa-1_bb-2";
        let thread = "110/0/aa-1_bb-2_42";
        assert_eq!(thread_chat_id(dm, 42).as_deref(), Some(thread));
        assert_eq!(thread_parent(thread), Some((dm.into(), 42)));
        // Channels have no threads; a personal thread has a personal chat for a parent.
        assert_eq!(thread_chat_id("1/0/x", 42), None);
        for not_personal in ["110/0/aa-1_42", "110/0/0/0/x_42", "110/1/aa-1_bb-2_42"] {
            assert_eq!(thread_parent(not_personal), None, "{not_personal}");
        }
        // Telemost's ID and Mostik's "has threads" agree.
        for id in ["0/0/x", "0/22/x", dm, "aa-1_aa-1", "1/0/x", "100/0/x_1", thread] {
            assert_eq!(thread_chat_id(id, 1).is_some(), ChatId(id.into()).has_threads(), "{id}");
        }

        let me = UserId("aa-1".into());
        let reply = json!({"ClientMessage": {"Plain": {"ChatId": thread, "Text": {"MessageText": "r"}}},
                           "ServerMessageInfo": {"Timestamp": 50, "SeqNo": 1, "From": {"Guid": "bb-2"}}});
        match from_push(&reply, Some(&me)) {
            Some(LiveEvent::Upsert { message, .. }) => {
                assert_eq!((message.chat_id.0.as_str(), message.thread_parent), (dm, Some(42)));
            }
            other => panic!("{other:?}"),
        }
        let seen = |who: &str| {
            json!({"ClientMessage": {"SeenMarker": {"ChatId": thread, "Timestamp": 50, "SeqNo": 1}},
                   "ServerMessageInfo": {"Timestamp": 50, "From": {"Guid": who}}})
        };
        assert_eq!(
            from_push(&seen("aa-1"), Some(&me)),
            Some(LiveEvent::ThreadSeen {
                chat_id: ChatId(dm.into()),
                parent: 42,
                ts: 50,
                seq_no: 1
            })
        );
        // The peer's read of a thread is not a read of the chat.
        assert_eq!(from_push(&seen("bb-2"), Some(&me)), None);
        let joined = sync_push(json!({"type": "you_added_to_thread", "data": {"thread_id": thread,
            "chat_member": {"version": 3, "role": "member", "rights": ["leave", "read", "write", "pin_message"]}}}));
        assert_eq!(
            from_push(&joined, Some(&me)),
            Some(LiveEvent::ThreadJoined {
                chat_id: ChatId(dm.into()),
                parent: 42
            })
        );
        let list = json!({"Chats": [{"ChatId": thread, "LastSeqNo": 1, "LastSeenByMeSeqNo": 0, "LastTsMcs": 50,
            "ThreadParentMessage": {"ClientMessage": {"Plain": {"ChatId": dm, "Text": {"MessageText": "p"}}},
                "ServerMessageInfo": {"Timestamp": 42, "From": {"Guid": "bb-2"},
                    "ThreadState": {"LastSeqNo": 1, "LastTsMcs": 50}}}}]});
        let (threads, _) = followed_threads(&list, Some(&me));
        assert_eq!(threads.len(), 1);
        let t = &threads[0];
        assert_eq!((t.parent.chat_id.0.as_str(), t.parent.ts, t.unread), (dm, 42, 1));
    }

    /// Threads of "Notes", the chat with oneself: the web client offers none, but Telemost keeps
    /// them under the same `110/0/<chat>_<parent time>` as a direct chat's.
    #[test]
    fn notes_threads() {
        let notes = "aa-1_aa-1";
        let thread = "110/0/aa-1_aa-1_42";
        assert_eq!(thread_chat_id(notes, 42).as_deref(), Some(thread));
        assert_eq!(thread_parent(thread), Some((notes.into(), 42)));
        assert!(ChatId(notes.into()).has_threads());

        let me = UserId("aa-1".into());
        let reply = json!({"ClientMessage": {"Plain": {"ChatId": thread, "Text": {"MessageText": "r"}}},
                           "ServerMessageInfo": {"Timestamp": 50, "SeqNo": 1, "From": {"Guid": "aa-1"}}});
        match from_push(&reply, Some(&me)) {
            Some(LiveEvent::Upsert { message, .. }) => {
                assert_eq!((message.chat_id.0.as_str(), message.thread_parent), (notes, Some(42)));
            }
            other => panic!("{other:?}"),
        }
        let seen = json!({"ClientMessage": {"SeenMarker": {"ChatId": thread, "Timestamp": 50, "SeqNo": 1}},
                          "ServerMessageInfo": {"Timestamp": 50, "From": {"Guid": "aa-1"}}});
        assert_eq!(
            from_push(&seen, Some(&me)),
            Some(LiveEvent::ThreadSeen {
                chat_id: ChatId(notes.into()),
                parent: 42,
                ts: 50,
                seq_no: 1
            })
        );
    }

    /// A group just joined or found knows at once whether calls may be started there.
    #[test]
    fn role_from_chats_info() {
        let role = |info: Value| {
            let mut chat = json!({"chat_id": "0/0/x", "name": "dev"});
            chat.as_object_mut().unwrap().extend(info.as_object().unwrap().clone());
            chat_from_info(&chat, None).unwrap().role
        };
        let own = role(json!({"rights": ["read", "write"], "role": "member", "role_version": 4})).unwrap();
        assert!(own.can(Right::Write) && !own.can(Right::ManageMeetings));
        assert_eq!((own.admin, own.version), (false, 4));
        let member = json!({"rights": ["write", "manage_meetings"], "role": "admin", "version": 5});
        let named = role(json!({"rights": ["read"], "role_version": 4, "chat_member": member})).unwrap();
        assert!(named.can(Right::ManageMeetings));
        assert_eq!((named.admin, named.version), (true, 5));
        assert_eq!(role(json!({"chat_member": null})), None);
    }

    /// A right without a bit, such as `join`, is read from the same place as the role: the
    /// `chat_member` first. A channel's publicity is in the answer, not in its kind.
    #[test]
    fn rights_and_publicity_from_chats_info() {
        let joinable = json!({"chat_id": "1/0/x", "public": true, "rights": ["join", "read"]});
        assert!(info_has_right(&joinable, "join") && info_public(&joinable) == Some(true));
        let member = json!({"rights": ["join"], "chat_member": {"rights": ["read"], "version": 2}});
        assert!(!info_has_right(&member, "join"));
        // A member's rights are its own, none without them, as in the web client.
        let no_rights = json!({"rights": ["join"], "chat_member": {"version": 2}});
        assert!(!info_has_right(&no_rights, "join"));
        let not_member = json!({"rights": ["join"], "chat_member": null});
        assert!(info_has_right(&not_member, "join") && info_member(&not_member).is_none());
        assert!(!info_has_right(&json!({}), "join"));
        assert_eq!(info_public(&json!({"is_public": true})), Some(true));
        assert_eq!(info_public(&json!({})), None);
        // Without the flag, as the web client: an invite hash makes it public, the flag wins.
        assert_eq!(info_public(&json!({"invite_hash": "h"})), Some(true));
        assert_eq!(info_public(&json!({"invite_hash": "h", "public": false})), Some(false));
        assert_eq!(info_public(&json!({"invite_hash": ""})), None);
    }

    /// The user is in a chat by their role, the `chat_member`'s first, as the web client reads it.
    #[test]
    fn membership_from_chats_info() {
        for role in ["subscriber", "member", "admin", "owner"] {
            assert!(info_in_chat(&json!({"role": role})), "{role}");
            assert!(
                info_in_chat(&json!({"role": "gone", "chat_member": {"role": role}})),
                "{role}"
            );
        }
        assert!(!info_in_chat(&json!({"chat_member": {"role": "gone", "rights": []}})));
        assert!(!info_in_chat(
            &json!({"role": "member", "chat_member": {"rights": ["read"]}})
        ));
        assert!(!info_in_chat(&json!({"rights": ["join", "read"]})));
        assert!(info_in_chat(&json!({"role": "member", "chat_member": null})));
    }

    #[test]
    fn chat_from_chats_info() {
        let me = UserId("aa".into());
        let group = json!({"chat_id": "0/0/x", "name": "dev", "description": "", "public": true,
            "members_count": 19, "organization_ids": [7]});
        let ch = chat_from_info(&group, Some(&me)).unwrap();
        assert_eq!(ch.kind, ChatKind::Group { public: true });
        assert_eq!(
            (ch.name.as_str(), ch.description.as_deref(), ch.member_count),
            ("dev", None, 19)
        );
        assert_eq!(ch.home_section(), "channels");
        assert_eq!(ch.organizations, vec![7]);
        let dm = json!({"chat_id": "bb_aa", "members_count": 2, "organization_ids": [7], "public": false});
        let ch = chat_from_info(&dm, Some(&me)).unwrap();
        assert_eq!(
            ch.kind,
            ChatKind::Direct {
                peer: UserId("bb".into())
            }
        );
        assert!(ch.organizations.is_empty());
        let private = json!({"chat_id": "0/0/y", "name": "ops", "public": false, "members_count": 3});
        assert_eq!(
            chat_from_info(&private, Some(&me)).unwrap().kind,
            ChatKind::Group { public: false }
        );
        assert_eq!(ch.home_section(), "dms");
        let meeting = json!({"chat_id": "0/22/m", "name": "Sync"});
        assert_eq!(chat_from_info(&meeting, Some(&me)).unwrap().home_section(), "meetings");
        let group_call = json!({"chat_id": "0/58/m", "name": "Group call 01.02 at 10:00"});
        assert_eq!(
            chat_from_info(&group_call, Some(&me)).unwrap().home_section(),
            "meetings"
        );
    }

    #[test]
    fn edited_by_version_not_by_importance() {
        let me = UserId("me".into());
        let push = |info: Value| {
            let m = json!({"ClientMessage": {"Plain": {"ChatId": "c", "Text": {"MessageText": "x"},
                "IsImportant": true, "PayloadId": "p"}}, "ServerMessageInfo": info});
            match from_push(&m, Some(&me)) {
                Some(LiveEvent::Upsert {
                    message,
                    changed,
                    payload_id,
                    ..
                }) => (message.edited, changed, payload_id.is_some()),
                other => panic!("{other:?}"),
            }
        };
        let from = json!({"Guid": "me"});
        // Sent: neither edited nor changed, the echo carries its payload id.
        assert_eq!(
            push(json!({"Timestamp": 7, "Version": 1, "From": from})),
            (false, false, true)
        );
        // Marked important (or not): Telemost sets the time of the change, the version stays.
        assert_eq!(
            push(json!({"Timestamp": 7, "Version": 1, "LastEditTimestamp": 9, "From": from})),
            (false, true, false)
        );
        // The text edited.
        assert_eq!(
            push(json!({"Timestamp": 7, "Version": 2, "LastEditTimestamp": 9, "From": from})),
            (true, true, false)
        );
        assert_eq!(
            push(json!({"Timestamp": 7, "Version": 2, "From": from})),
            (true, true, false)
        );
        // Without a version, by the time of the change.
        assert_eq!(
            push(json!({"Timestamp": 7, "LastEditTimestamp": 9, "From": from})),
            (true, true, false)
        );
        // The same in the history.
        let history = json!({"Chats": [{"ChatId": "0/0/c", "ChatInfo": {"Name": "c"}, "Messages": [
            {"ServerMessage": {"ClientMessage": {"Plain": {"ChatId": "0/0/c", "Text": {"MessageText": "a"}, "IsImportant": true}},
                "ServerMessageInfo": {"Timestamp": 5, "Version": 1, "LastEditTimestamp": 6, "From": {"Guid": "u1"}}}},
            {"ServerMessage": {"ClientMessage": {"Plain": {"ChatId": "0/0/c", "Text": {"MessageText": "b"}}},
                "ServerMessageInfo": {"Timestamp": 7, "Version": 3, "LastEditTimestamp": 8, "From": {"Guid": "u1"}}}}]}]});
        let data = from_history(&history, Some(&me));
        let edited: Vec<(Timestamp, bool)> = data.messages.iter().map(|m| (m.ts, m.edited)).collect();
        assert_eq!(edited, vec![(5, false), (7, true)]);
    }

    #[test]
    fn visibility_of_groups_from_chats_info() {
        let me = UserId("aa".into());
        // An open channel without `IsPublic` in the history (as Telemost sent it 2026-12-16).
        let history = json!({"Chats": [
            {"ChatId": "0/0/open", "ChatInfo": {"Name": "open", "MemberCount": 15}},
            {"ChatId": "0/0/closed", "ChatInfo": {"Name": "closed"}},
            {"ChatId": "0/0/listed", "ChatInfo": {"Name": "listed", "IsPublic": true}},
            {"ChatId": "0/0/shut", "ChatInfo": {"Name": "shut", "IsPublic": false}},
            {"ChatId": "0/22/meet", "ChatInfo": {"Name": "meet"}},
            {"ChatId": "0/58/call", "ChatInfo": {"Name": "call"}},
            {"ChatId": "1/0/news", "ChatInfo": {"Name": "news"}},
            {"ChatId": "bb_aa", "ChatInfo": {}}]});
        let data = from_history(&history, Some(&me));
        let ids = |list: &[&str]| list.iter().map(|id| ChatId((*id).into())).collect::<Vec<_>>();
        // Only the groups the list does not tell of; not meetings, channels or direct chats.
        assert_eq!(
            data.visibility_unknown,
            ids(&["0/0/open", "0/0/closed"]).into_iter().collect()
        );
        let kind = |id: &str| data.chats.iter().find(|c| c.id.0 == id).unwrap().kind.clone();
        assert_eq!(kind("0/0/listed"), ChatKind::Group { public: true });
        assert_eq!(kind("0/0/shut"), ChatKind::Group { public: false });
        assert_eq!(kind("0/0/open"), ChatKind::Group { public: false });

        let asked = ids(&["0/0/open", "0/0/closed", "0/0/gone"]).into_iter().collect();
        let told = |answer: Value| visibility(&answer, &asked);
        let answer = json!({"status": "ok", "data": {"chats": [
            {"chat_id": "0/0/open", "public": true},
            {"chat_id": "0/0/closed", "public": false},
            // Not asked about: left alone.
            {"chat_id": "0/22/meet", "public": true},
            {"chat_id": "0/0/listed", "public": false}]}});
        assert_eq!(
            told(answer),
            vec![(ChatId("0/0/open".into()), true), (ChatId("0/0/closed".into()), false)]
        );
        // An answer that says nothing of visibility, has no chats or only some, tells only what it says.
        let partial = json!({"data": {"chats": [{"chat_id": "0/0/open", "name": "open"},
            {"chat_id": "0/0/closed", "is_public": true}]}});
        assert_eq!(told(partial), vec![(ChatId("0/0/closed".into()), true)]);
        assert!(told(json!({"data": {"chats": []}})).is_empty());
    }

    #[test]
    fn links_and_numbers_of_one_meeting_compare_equal() {
        for meeting in [
            "123",
            "https://telemost.360.yandex.ru/j/123",
            "https://telemost.yandex.ru/j/123/",
            "https://telemost.360.yandex.ru/private-join/123?theme=dark#x",
        ] {
            assert_eq!(meeting_id(meeting), "123", "{meeting}");
        }
        assert_eq!(meeting_id(&meeting_url("123")), "123");
        assert_eq!(meeting_id(""), "");
    }

    #[test]
    fn meeting_messages_are_call_notes() {
        let push = |kind: &str, id: &str| {
            json!({"ServerMessage": {"ClientMessage": {"NotificationBehaviour": 2, "SystemMessage": {
                    "ChatId": "0/0/abc", kind: {"MeetingId": id}, "PayloadId": "p"}},
                "ServerMessageInfo": {"From": {"DisplayName": "Sergey", "Guid": "u1"}, "SeqNo": 51, "Timestamp": 7}}})
        };
        match from_push(
            &push("MeetingStartedMessage", "https://telemost.360.yandex.ru/j/123"),
            None,
        ) {
            Some(LiveEvent::Upsert { message, author, .. }) => {
                assert_eq!(message.chat_id, ChatId("0/0/abc".into()));
                assert_eq!((message.ts, message.seq_no, message.author.0.as_str()), (7, 51, "u1"));
                assert_eq!(
                    message.call,
                    Some(CallNote::Started {
                        url: "https://telemost.360.yandex.ru/j/123".into()
                    })
                );
                assert_eq!(author.map(|a| a.display_name), Some("Sergey".into()));
            }
            other => panic!("{other:?}"),
        }
        match from_push(&push("MeetingEndedMessage", "123"), None) {
            Some(LiveEvent::Upsert { message, .. }) => assert_eq!(
                message.call,
                Some(CallNote::Ended {
                    url: "https://telemost.360.yandex.ru/j/123".into(),
                    reason: None,
                    seconds: None,
                })
            ),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn read_counters_of_own_messages() {
        let me = UserId("me".into());
        let v = json!({"Chats": [{
        "ChatId": "0/0/abc", "LastSeqNo": 3, "LastSeenTsMcs": 25, "LastSeenSeqNo": 2,
        "Messages": [
            {"ServerMessage": {"ClientMessage": {"Plain": {"ChatId": "0/0/abc", "Text": {"MessageText": "a"}}},
              "ServerMessageInfo": {"Timestamp": 20, "SeqNo": 2, "From": {"Guid": "me"}},
              "ShowReadsCount": true, "ReadsCount": 5, "ReadsVersion": 113,
              "RecentUserReads": [{"UserInfo": {"Guid": "u1", "DisplayName": "Anna Smirnova"}, "Timestamp": 22},
                                  {"UserInfo": {"Guid": "u2"}, "Timestamp": 21}]}},
            // The same kind of message without `ShowReadsCount`: nothing is known.
            {"ServerMessage": {"ClientMessage": {"Plain": {"ChatId": "0/0/abc", "Text": {"MessageText": "b"}}},
              "ServerMessageInfo": {"Timestamp": 30, "SeqNo": 3, "From": {"Guid": "me"}}, "ReadsCount": 1}}
        ]}]});
        let d = from_history(&v, Some(&me));
        assert_eq!(d.chats[0].peer_seen_ts, 25);
        assert_eq!(
            d.messages[0].reads,
            Some(Reads {
                count: 5,
                recent: vec![UserId("u1".into()), UserId("u2".into())],
                peer_seen: None,
            })
        );
        assert_eq!(d.messages[1].reads, None);
        assert!(d.users.iter().any(|u| u.display_name == "Anna Smirnova"));
    }

    #[test]
    fn seen_markers_of_others_carry_read_counters() {
        let me = UserId("me".into());
        let marker = |chat: &str, from: &str| {
            json!({"ClientMessage": {"SeenMarker": {"ChatId": chat, "Timestamp": 460, "SeqNo": 55},
                        "NotificationBehaviour": 2},
                   "ServerMessageInfo": {"From": {"Guid": from}, "Timestamp": 470, "SeqNo": 77},
                   "ReadsCount": 1, "ReadsVersion": 120, "ShowReadsCount": true, "SeenByPartnerMcs": 440})
        };
        assert_eq!(
            from_push(&marker("me_peer", "peer"), Some(&me)),
            Some(LiveEvent::PeerSeen {
                chat_id: ChatId("me_peer".into()),
                user: UserId("peer".into()),
                ts: 460,
                reads: Some(Reads {
                    count: 1,
                    recent: vec![],
                    peer_seen: Some(440),
                }),
            })
        );
        // A thread has no receipts; one's own marker is a read on another device, as before, up
        // to the message it points at.
        assert_eq!(from_push(&marker("100/0/abc_42", "peer"), Some(&me)), None);
        assert_eq!(
            from_push(&marker("me_peer", "me"), Some(&me)),
            Some(LiveEvent::Seen {
                chat_id: ChatId("me_peer".into()),
                ts: 460,
                seq_no: 55
            })
        );
        assert_eq!(from_push(&marker("me_peer", "peer"), None), None);
    }

    #[test]
    fn chat_changes_are_notes() {
        let push = |sys: Value| {
            json!({"ServerMessage": {"ClientMessage": {"SystemMessage": sys},
                "ServerMessageInfo": {"From": {"DisplayName": "Anna Smirnova", "Guid": "u1"}, "SeqNo": 3, "Timestamp": 8}}})
        };
        let note = |sys: Value| match from_push(&push(sys), None) {
            Some(LiveEvent::Upsert { message, mentioned, .. }) => {
                assert_eq!(
                    (message.chat_id.0.as_str(), message.ts, message.seq_no),
                    ("0/0/abc", 8, 3)
                );
                assert_eq!(message.author.0, "u1");
                assert!(message.is_note() && message.text.is_empty());
                (
                    message.system,
                    mentioned.into_iter().map(|u| u.display_name).collect::<Vec<_>>(),
                )
            }
            other => panic!("{other:?}"),
        };
        let created = note(json!({"ChatId": "0/0/abc", "PayloadId": "p",
            "ChatCreatedInfo": {"InitialInfo": {"Name": "release", "Description": "Releases"}}}));
        assert_eq!(created.0, Some(SystemNote::Created { name: "release".into() }));
        let changed = note(json!({"ChatId": "0/0/abc", "ParticipantsChangedDiff": {
            "AddedUsers": [{"Guid": "u2", "DisplayName": "Boris Kotov"}, {"Guid": "u3", "DisplayName": "Vera Lebedeva"}],
            "RemovedUsers": [{"Guid": "u4", "DisplayName": "Gleb Orlov"}]}}));
        let id = |g: &str| UserId(g.into());
        assert_eq!(
            changed.0,
            Some(SystemNote::Members {
                added: vec![id("u2"), id("u3")],
                removed: vec![id("u4")]
            })
        );
        // Their names come along, for the line to show them.
        assert_eq!(changed.1, ["Boris Kotov", "Vera Lebedeva", "Gleb Orlov"]);
        let v2 = note(json!({"ChatId": "0/0/abc", "ParticipantsChangedDiffV2": {"RemovedUsers": [{"Guid": "u1"}]}}));
        assert_eq!(
            v2.0,
            Some(SystemNote::Members {
                added: vec![],
                removed: vec![id("u1")]
            })
        );
        // `UserAction` 0 is leaving (sent explicitly), 1 and 2 are joining.
        assert_eq!(
            note(json!({"ChatId": "0/0/abc", "UserAction": 0})).0,
            Some(SystemNote::Left)
        );
        assert_eq!(
            note(json!({"ChatId": "0/0/abc", "UserAction": 2})).0,
            Some(SystemNote::Joined)
        );
        // Groups or departments only, and system messages the feed does not show, are left out.
        let groups = push(json!({"ChatId": "0/0/abc", "ParticipantsChangedDiffV2": {"AddedGroups": [{"GroupId": 5}]}}));
        assert_eq!(from_push(&groups, None), None);
        let generic = push(json!({"ChatId": "0/0/abc", "GenericMessage": {"MessageText": "x"}}));
        assert_eq!(from_push(&generic, None), None);
    }

    #[test]
    fn direct_calls_are_call_notes() {
        let chat = "aa_bb";
        let url = "https://telemost.360.yandex.ru/j/42";
        // The ringing repeats every 5 s with `IsSilent`; every repeat is the same note.
        let ring = |silent: bool, sent: u64| {
            json!({"ClientMessage": {"IsSilent": silent, "MeetingCallingMessage": {
                    "IncomingCall": {"CallSettings": {"Mic": true}, "MeetingInfo": {"ChatId": chat,
                        "CreateTimestamp": 100, "MeetingId": url, "Version": 1}},
                    "RingingId": "r1"}, "NotificationBehaviour": 2},
                "ServerMessageInfo": {"From": {"DisplayName": "Boris", "Guid": "bb"}, "Timestamp": sent}})
        };
        for (silent, sent) in [(false, 150), (true, 5_000_150)] {
            assert_eq!(
                ringing(&ring(silent, sent)),
                Some(Ringing::Incoming {
                    id: "r1".into(),
                    meeting_id: url.into(),
                })
            );
            match from_push(&ring(silent, sent), Some(&UserId("aa".into()))) {
                Some(LiveEvent::Upsert { message, author, .. }) => {
                    assert_eq!(message.chat_id, ChatId(chat.into()));
                    assert_eq!((message.ts, message.seq_no, message.author.0.as_str()), (100, 0, "bb"));
                    assert_eq!(message.call, Some(CallNote::Ringing { url: url.into() }));
                    assert!(message.is_ringing());
                    assert_eq!(author.map(|a| a.display_name), Some("Boris".into()));
                }
                other => panic!("{other:?}"),
            }
        }
        let mut incoming = ring(false, 150);
        incoming["ClientMessage"]["MeetingCallingMessage"]["IncomingCall"]["MeetingInfo"]["MeetingId"] = json!("42");
        assert_eq!(
            ringing(&incoming),
            Some(Ringing::Incoming {
                id: "r1".into(),
                meeting_id: "42".into(),
            })
        );
        let ended = json!({"ClientMessage": {"NotificationBehaviour": 2, "SystemMessage": {"ChatId": chat,
                "IncrementUnreadCounter": true, "PayloadId": "p",
                "PersonalMeetingEndedMessage": {"CallType": 1, "MeetingId": url, "Reason": 3}}},
            "ServerMessageInfo": {"From": {"Guid": "bb"}, "SeqNo": 50, "Timestamp": 900}});
        match from_push(&ended, None) {
            Some(LiveEvent::Upsert { message, .. }) => {
                assert_eq!((message.ts, message.seq_no), (900, 50));
                assert_eq!(
                    message.call,
                    Some(CallNote::Ended {
                        url: url.into(),
                        reason: Some(CallEndReason::Timeout),
                        seconds: None,
                    })
                );
                assert!(!message.is_ringing());
            }
            other => panic!("{other:?}"),
        }
        // A declined call: Telemost leaves out the zero `Reason`.
        let declined = json!({"ClientMessage": {"SystemMessage": {"ChatId": chat, "PayloadId": "p",
                "PersonalMeetingEndedMessage": {"CallType": 1, "MeetingId": url}}},
            "ServerMessageInfo": {"From": {"Guid": "bb"}, "SeqNo": 51, "Timestamp": 990}});
        match from_push(&declined, None) {
            Some(LiveEvent::Upsert { message, .. }) => assert_eq!(
                message.call,
                Some(CallNote::Ended {
                    url: url.into(),
                    reason: Some(CallEndReason::Declined),
                    seconds: None,
                })
            ),
            other => panic!("{other:?}"),
        }
        let rang_off = json!({"ClientMessage": {"MeetingCallingMessage": {"RingingEnded": {}, "RingingId": "r1"}},
            "ServerMessageInfo": {"From": {"Guid": "11111111-1111-1111-1111-111111111111"}, "Timestamp": 950}});
        assert_eq!(from_push(&rang_off, None), None);
        assert_eq!(ringing(&rang_off), Some(Ringing::Ended { id: "r1".into() }));
        assert_eq!(ringing(&ended), None);
        // A call that was answered says how long it lasted.
        let talked = json!({"ClientMessage": {"SystemMessage": {"ChatId": chat, "PayloadId": "p",
                "PersonalMeetingEndedMessage": {"DurationSeconds": 150, "MeetingId": url, "Reason": 2}}},
            "ServerMessageInfo": {"From": {"Guid": "aa"}, "SeqNo": 52, "Timestamp": 2_000}});
        match from_push(&talked, None) {
            Some(LiveEvent::Upsert { message, .. }) => assert_eq!(
                message.call,
                Some(CallNote::Ended {
                    url: url.into(),
                    reason: Some(CallEndReason::Disconnected),
                    seconds: Some(150),
                })
            ),
            other => panic!("{other:?}"),
        }
    }

    /// A group call chat (`0/58/…`) as its history page has it: Telemost's note that the chat is
    /// temporary, the chat created by whoever started the call, the first call's end without a
    /// start, then a second call with both notes.
    #[test]
    fn group_call_chat_starts_with_its_call() {
        let url = "https://telemost.360.yandex.ru/j/555";
        let sys = |ts: u64, from: &str, body: Value| {
            let mut sys = json!({"ChatId": "0/58/g1", "PayloadId": "p"});
            for (k, v) in body.as_object().unwrap() {
                sys[k] = v.clone();
            }
            json!({"ServerMessage": {"ClientMessage": {"SystemMessage": sys},
                "ServerMessageInfo": {"From": {"Guid": from}, "Timestamp": ts}}})
        };
        let page = json!({"Chats": [{"ChatId": "0/58/g1", "LastSeqNo": 3, "Messages": [
            sys(10, "11111111-1111-1111-1111-111111111111",
                json!({"GenericMessage": {"LocKey": "meetings.extended_chat_delete_alert"}})),
            sys(11, "u1", json!({"ChatCreatedInfo": {"InitialInfo": {"Name": "Group call 01.02 at 10:00"}}})),
            sys(12, "u1", json!({"ParticipantsChangedDiff": {"AddedUsers": [{"Guid": "u2"}]}})),
            sys(500, "u1", json!({"MeetingEndedMessage": {"CallType": 1, "MeetingId": url}})),
            sys(700, "u2", json!({"MeetingStartedMessage": {"MeetingId": url}})),
            sys(900, "u2", json!({"MeetingEndedMessage": {"MeetingId": url}})),
        ]}]});
        let data = from_history(&page, None);
        let notes: Vec<(Timestamp, &str, Option<&CallNote>)> = data
            .messages
            .iter()
            .map(|m| (m.ts, m.author.0.as_str(), m.call.as_ref()))
            .collect();
        let ended = CallNote::Ended {
            url: url.into(),
            reason: None,
            seconds: None,
        };
        assert_eq!(
            notes,
            vec![
                (11, "u1", Some(&CallNote::Started { url: String::new() })),
                // People invited to the call are a line about the chat's members.
                (12, "u1", None),
                (500, "u1", Some(&ended)),
                (700, "u2", Some(&CallNote::Started { url: url.into() })),
                (900, "u2", Some(&ended)),
            ]
        );
        assert!(data.messages[1].system.is_some());
        // An ordinary group made by someone is not a call but a line about the chat.
        let made = json!({"ClientMessage": {"SystemMessage": {"ChatId": "0/0/g2", "ChatCreatedInfo": {}}},
            "ServerMessageInfo": {"From": {"Guid": "u1"}, "Timestamp": 5}});
        match from_push(&made, None) {
            Some(LiveEvent::Upsert { message, .. }) => {
                assert_eq!(message.call, None);
                assert_eq!(message.system, Some(SystemNote::Created { name: String::new() }));
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn meeting_status_is_marked() {
        let (_, st) = user_status(
            &json!({"CustomStatus": {"Emoji": "📞", "Text": "На встрече", "IconName": "telemost"}}),
            &Value::Null,
            0,
        )
        .unwrap();
        assert!(st.unwrap().in_meeting);
        let (_, st) = user_status(
            &json!({"CustomStatus": {"Emoji": "🏖", "Text": "Vacation"}}),
            &Value::Null,
            0,
        )
        .unwrap();
        assert!(!st.unwrap().in_meeting);
    }

    #[test]
    fn own_status_from_subscribe() {
        let v = json!({"LastMessages": [
            {"ClientMessage": {"UserStatus": {"Availability": 1}}, "ServerMessageInfo": {"From": {"Guid": "other"}}},
            {"ClientMessage": {"UserStatus": {"Availability": 3}}, "ServerMessageInfo": {"From": {"Guid": "me"}}}]});
        assert_eq!(own_user_status(&v, &UserId("me".into())).unwrap()["Availability"], 3);
        assert!(own_user_status(&v, &UserId("nobody".into())).is_none());
    }

    use super::*;
    use serde_json::json;

    /// A message of `chat` forwarding `refs` (`(chat, ts, text)`) with the `styles` the web client sends.
    fn with_forwards(chat: &str, refs: &[(&str, u64, &str)], styles: Value) -> Message {
        let forwarded: Vec<Value> = refs
            .iter()
            .map(|(c, ts, text)| {
                json!({"Payload": {"ChatId": c, "Text": {"MessageText": text}},
                    "ServerMessageInfo": {"From": {"Guid": "a", "DisplayName": "Anna"}, "Timestamp": ts}})
            })
            .collect();
        let sm = json!({"ClientMessage": {"Plain": {"ChatId": chat, "Text": {"MessageText": "answer"},
                "ForwardedMessageStyles": styles}},
            "ForwardedMessages": forwarded,
            "ServerMessageInfo": {"From": {"Guid": "b"}, "Timestamp": 100, "SeqNo": 3}});
        match parse_server_message(&sm, None, None) {
            Parsed::Message(m) => *m,
            _ => panic!("not a message"),
        }
    }

    #[test]
    fn replies_and_quotes_from_the_web_client() {
        let reply = with_forwards("0/0/g", &[("0/0/g", 42, "original")], json!([{}]));
        let to = reply.reply_to().expect("a reply");
        assert_eq!(
            (to.ts, to.text.as_str(), to.author_name.as_str()),
            (42, "original", "Anna")
        );
        assert_eq!(to.quote, None);
        assert_eq!(reply.text, "answer");

        let quote = with_forwards("0/0/g", &[("0/0/g", 42, "original")], json!([{"Quote": "orig"}]));
        assert_eq!(quote.reply_to().and_then(|f| f.quote.as_deref()), Some("orig"));

        // In a thread both the reply and the original are in the thread chat.
        let in_thread = with_forwards("100/0/g_7", &[("100/0/g_7", 42, "original")], json!([]));
        assert_eq!(in_thread.thread_parent, Some(7));
        assert!(in_thread.reply_to().is_some());

        // A quote from another chat is a reply too; a plain forward from another chat is not.
        let quoted = with_forwards("0/0/g", &[("0/0/other", 42, "x")], json!([{"Quote": "x"}]));
        assert!(quoted.reply_to().is_some());
        let forward = with_forwards("0/0/g", &[("0/0/other", 42, "x")], json!([{}]));
        assert!(forward.reply_to().is_none());
        assert_eq!(forward.forwarded.len(), 1);
        let two = with_forwards(
            "0/0/g",
            &[("0/0/g", 1, "a"), ("0/0/g", 2, "b")],
            json!([{}, {"Quote": "b"}]),
        );
        assert!(two.reply_to().is_none());
        assert_eq!(two.forwarded[1].quote.as_deref(), Some("b"));
    }

    #[test]
    fn a_reply_to_a_deleted_message_keeps_no_text() {
        let sm = json!({"ClientMessage": {"Plain": {"ChatId": "0/0/g", "Text": {"MessageText": "answer"}}},
            "ForwardedMessages": [{"Payload": {"ChatId": "0/0/g", "Timestamp": 42},
                "ServerMessageInfo": {"From": {"Guid": "a"}, "Timestamp": 42}}],
            "ServerMessageInfo": {"From": {"Guid": "b"}, "Timestamp": 100}});
        let Parsed::Message(m) = parse_server_message(&sm, None, None) else {
            panic!("not a message")
        };
        let to = m.reply_to().expect("a reply");
        assert!(to.text.is_empty() && to.attachments.is_empty());
    }

    #[test]
    fn a_reply_with_pictures_keeps_their_caption() {
        let sm = json!({"ClientMessage": {"Plain": {"ChatId": "0/0/g",
                "Gallery": {"Items": [{"Image": {"FileInfo": {"Id2": "disk/x1", "Name": "a.png", "Size": 3}, "Width": 8, "Height": 6}}],
                    "Text": "caption"},
                "ForwardedMessageRefs": [{"ChatId": "0/0/g", "Timestamp": 42}]}},
            "ForwardedMessages": [{"Payload": {"ChatId": "0/0/g", "Timestamp": 42, "Text": {"MessageText": "question"}},
                "ServerMessageInfo": {"From": {"Guid": "a"}, "Timestamp": 42}}],
            "ServerMessageInfo": {"From": {"Guid": "b"}, "Timestamp": 100}});
        let Parsed::Message(m) = parse_server_message(&sm, None, None) else {
            panic!("not a message")
        };
        assert!(m.reply_to().is_some());
        assert_eq!(m.text, "caption");
        assert_eq!(m.attachments.len(), 1);
    }

    #[test]
    fn own_guid_from_the_notes_chat_or_the_shared_member() {
        let chats = |ids: &[&str]| json!({ "Chats": ids.iter().map(|id| json!({ "ChatId": id })).collect::<Vec<_>>() });
        let me = Some(UserId("me".into()));
        assert_eq!(own_guid(&chats(&["0/0/g", "a_me", "me_me"])), me);
        assert_eq!(own_guid(&chats(&["a_me", "me_b", "0/0/g"])), me);
        // One direct chat says nothing about which side is ours.
        assert_eq!(own_guid(&chats(&["a_me", "0/0/g"])), None);
        assert_eq!(own_guid(&chats(&["0/0/g"])), None);
    }

    #[test]
    fn whoami_from_the_directory_profile() {
        let me = UserId("me".into());
        let profile = UserProfile {
            id: me.clone(),
            display_name: "Ivan".into(),
            email: None,
            position: None,
            department: None,
            organization: Some("Org".into()),
            nickname: None,
            avatar: Some("1/abc".into()),
        };
        let who = whoami_from_profile(&me, Some(&profile));
        assert_eq!(who.pointer("/UserInfo/Guid"), Some(&json!("me")));
        assert_eq!(who.pointer("/UserInfo/DisplayName"), Some(&json!("Ivan")));
        assert_eq!(who.pointer("/UserInfo/AvatarId"), Some(&json!("1/abc")));
        assert_eq!(
            who.pointer("/UserInfo/OrganizationInfos/0/OrganizationName"),
            Some(&json!("Org"))
        );
        assert_eq!(whoami_from_profile(&me, None), json!({ "UserInfo": { "Guid": "me" } }));
    }

    #[test]
    fn kinds_by_id() {
        let me = UserId("aa".into());
        assert_eq!(chat_kind("0/0/x-y", Some(&me), true), ChatKind::Group { public: true });
        assert_eq!(
            chat_kind("aa_bb", Some(&me), false),
            ChatKind::Direct {
                peer: UserId("bb".into())
            }
        );
        assert_eq!(
            chat_kind("bb_aa", Some(&me), false),
            ChatKind::Direct {
                peer: UserId("bb".into())
            }
        );
        assert_eq!(chat_kind("aa_aa", Some(&me), false), ChatKind::Notes);
        assert_eq!(chat_kind("1/0/x", Some(&me), true), ChatKind::Broadcast);
        assert_eq!(thread_chat_id("0/0/abc-1", 42).as_deref(), Some("100/0/abc-1_42"));
        assert_eq!(thread_chat_id("aa_bb", 42).as_deref(), Some("110/0/aa_bb_42"));
        assert_eq!(thread_parent("100/0/abc-1_42"), Some(("0/0/abc-1".into(), 42)));
        // A parent time past what the UI holds exactly is no parent.
        let at_limit = format!("100/0/abc-1_{MAX_SAFE_INTEGER}");
        assert_eq!(thread_parent(&at_limit), Some(("0/0/abc-1".into(), MAX_SAFE_INTEGER)));
        assert_eq!(thread_parent(&format!("100/0/abc-1_{}", MAX_SAFE_INTEGER + 1)), None);
        assert_eq!(count32(u64::from(u32::MAX) + 1), u32::MAX);
        assert_eq!(count32(7), 7);
        let reply = json!({"ClientMessage": {"Plain": {"ChatId": "100/0/abc_42", "Text": {"MessageText": "r"}}},
                           "ServerMessageInfo": {"Timestamp": 50, "From": {"Guid": "u1"}}});
        match from_push(&reply, None) {
            Some(LiveEvent::Upsert { message, .. }) => {
                assert_eq!(message.chat_id, ChatId("0/0/abc".into()));
                assert_eq!(message.thread_parent, Some(42));
            }
            other => panic!("{other:?}"),
        }
        let parent = json!({"ClientMessage": {"Plain": {"ChatId": "0/0/abc", "Text": {"MessageText": "p"}}},
                            "ServerMessageInfo": {"Timestamp": 42, "ThreadState": {"LastSeqNo": 3, "LastTsMcs": 60}, "From": {"Guid": "u1"}}});
        match from_push(&parent, None) {
            Some(LiveEvent::Upsert { message, .. }) => {
                let t = message.thread.expect("thread summary");
                assert_eq!((t.reply_count, t.last_reply_ts), (3, 60));
            }
            other => panic!("{other:?}"),
        }
    }

    /// `MyRole` of the chat list, with masks seen on 2026-11-24: a group member, an admin and a
    /// channel the user only reads.
    #[test]
    fn chat_list_rights() {
        let chat = |id: &str, role: Value| json!({"ChatId": id, "ChatInfo": {"Name": "x"}, "MyRole": role});
        let v = json!({"Chats": [
            chat("0/0/member", json!({"Rights": 16631118, "Role": 1, "Version": 4})),
            chat("0/0/admin", json!({"Rights": 50200542, "Role": 2, "Version": 5})),
            chat("1/0/channel", json!({"Rights": 11010052, "Version": 6})),
            chat("0/0/unknown", json!({"Role": 1})),
        ]});
        let d = from_history(&v, None);
        let [member, admin, channel, unknown] = [0, 1, 2, 3].map(|i| &d.chats[i]);
        assert_eq!(
            member.role,
            Some(MyRole {
                admin: false,
                rights: 16631118,
                version: 4
            })
        );
        assert!(member.can_post(false) && member.can_post(true) && member.can(Right::SendAttachments));
        assert!(admin.role.is_some_and(|r| r.admin) && admin.can_post(false));
        assert!(!channel.role.is_some_and(|r| r.admin));
        assert!(!channel.can_post(false) && !channel.can_post(true));
        assert!(!channel.can(Right::SendAttachments) && !channel.can(Right::MarkAsImportant));
        assert!(channel.can(Right::SendReactions) && channel.can(Right::DownloadFiles));
        // Without the rights nothing is known, and everything is offered.
        assert_eq!(unknown.role, None);
        assert!(unknown.can_post(false) && unknown.can(Right::SendAttachments));
    }

    #[test]
    fn parses_history_like_observed_schema() {
        let v = json!({"Chats": [{
            "ChatId": "0/0/abc",
            "ChatInfo": {"Name": "dev", "IsPublic": false, "MemberCount": 19, "Description": ""},
            "LastSeqNo": 10, "LastSeenByMeSeqNo": 7, "LastSeenByMeTsMcs": 4, "Muted": true, "LastTsMcs": 5,
            "Messages": [
                {"ServerMessage": {"ClientMessage": {"SystemMessage": {"ChatId": "0/0/abc"}},
                  "ServerMessageInfo": {"Timestamp": 1, "From": {"Guid": "u0"}}}},
                {"ServerMessage": {"ClientMessage": {"Plain": {"ChatId": "0/0/abc", "Timestamp": 3}},
                  "ServerMessageInfo": {"Timestamp": 3, "From": {"Guid": "u1"}}}},
                {"ServerMessage": {"ClientMessage": {"Plain": {"ChatId": "0/0/abc", "Text": {"MessageText": "hello"}}},
                  "ServerMessageInfo": {"Timestamp": 9, "SeqNo": 10, "Version": 1, "From": {"Guid": "u1", "DisplayName": "Anna"}},
                  "Reactions": [{"Type": 100102, "Count": 2}, {"Type": 100104, "Count": 0}],
                  "RecentUserReactions": [{"Type": 100102, "UserInfo": {"Guid": "me"}}],
                  "RecentUserReads": [{"UserInfo": {"Guid": "u2", "DisplayName": "Boris"}}]}}
            ]
        }]});
        let d = from_history(&v, Some(&UserId("me".into())));
        // The system record is the oldest: the next page starts before it.
        assert_eq!(oldest_record(&v), Some(1));
        assert_eq!(d.chats.len(), 1);
        let ch = &d.chats[0];
        assert_eq!((ch.unread, ch.member_count, ch.muted, ch.last_ts), (3, 19, true, 9));
        assert_eq!((ch.seen_seq, ch.seen_ts), (Some(7), 4));
        assert_eq!(ch.description, None);
        assert_eq!(
            d.messages.len(),
            1,
            "empty system and deleted messages stay out of the feed"
        );
        assert_eq!(d.messages[0].text, "hello");
        assert_eq!(d.messages[0].seq_no, 10);
        assert_eq!(
            d.messages[0].reactions,
            vec![Reaction {
                kind: 100102,
                emoji: "👍".into(),
                count: 2,
                mine: true,
                users: vec![UserId("me".into())],
            }]
        );
        // Authors, readers and the one who reacted.
        assert_eq!(d.users.len(), 4);
        assert_eq!(d.last["0/0/abc"], (9, 10));
    }

    #[test]
    fn notes_chat_goes_first_in_dms() {
        let me_id = UserId("me".into());
        let me = User {
            presence: Presence::Online,
            ..User::named(me_id.clone(), "Me")
        };
        let history = json!({"Chats": [
            {"ChatId": "me_u1", "LastTsMcs": 10},
            {"ChatId": "me_me", "LastTsMcs": 1}
        ]});
        let snap = snapshot(me, "org".into(), from_history(&history, Some(&me_id)));
        let dms = snap.sections.iter().find(|s| s.id == "dms").unwrap();
        assert_eq!(dms.chats[0], notes_chat_id(&me_id));
        assert_eq!(snap.chat(&notes_chat_id(&me_id)).unwrap().kind, ChatKind::Notes);
    }

    #[test]
    fn parses_profiles() {
        let v = json!({"status": "ok", "data": {"users": [{"guid": "g1", "display_name": "Anna", "email": "a@x.ru",
            "employee_info": {"position": "Designer", "department": {"id": "1", "name": "Product"}},
            "employees_info": [{"organization_name": "Org"}], "nickname": "", "avatar_id": "1/abc"}]}});
        let p = &profiles(&v)[0];
        assert_eq!(p.id, UserId("g1".into()));
        assert_eq!(p.position.as_deref(), Some("Designer"));
        assert_eq!(p.department.as_deref(), Some("Product"));
        assert_eq!(p.organization.as_deref(), Some("Org"));
        assert_eq!(p.nickname, None);
    }

    #[test]
    fn parses_members_with_roles() {
        let v = json!({"status": "ok", "data": {"users": [
            {"guid": "a", "display_name": "A", "role": "admin"},
            {"guid": "b", "display_name": "B"}
        ]}});
        let m = members(&v);
        assert_eq!(m.len(), 2);
        assert_eq!((m[0].role.as_str(), m[1].role.as_str()), ("admin", "member"));
    }

    #[test]
    fn gallery_attachments() {
        let v = json!({"ClientMessage": {"Plain": {"ChatId": "c", "Gallery": {"Text": "caption", "Items": [
            {"Image": {"FileInfo": {"Id2": "disk/x1", "Name": "a.png", "Size": 10}, "Width": 800, "Height": 600}},
            {"Image": {"FileInfo": {"Id2": "disk/x2", "Name": "b\u{202E}gnp.exe", "Size": 20}, "Width": 10, "Height": 10}}]}}},
            "ServerMessageInfo": {"Timestamp": 1, "From": {"Guid": "u"}}});
        match from_push(&v, None) {
            Some(LiveEvent::Upsert { message, .. }) => {
                assert_eq!(message.text, "caption");
                assert_eq!(message.attachments.len(), 2);
                assert_eq!(message.attachments[0].file_id, "disk/x1");
                assert_eq!(message.attachments[1].name, "b_gnp.exe");
                assert_eq!(
                    (message.attachments[0].width, message.attachments[0].height),
                    (800, 600)
                );
            }
            other => panic!("{other:?}"),
        }
    }

    /// The hint of a video file, as the web client sends it, comes with the file; an image or a
    /// file without one has none.
    #[test]
    fn a_video_file_keeps_its_hint() {
        let message = |file: Value| {
            let v = json!({"ClientMessage": {"Plain": {"ChatId": "c", "MiscFile": file}},
                "ServerMessageInfo": {"Timestamp": 1, "From": {"Guid": "u"}}});
            match from_push(&v, None) {
                Some(LiveEvent::Upsert { message, .. }) => message.attachments.into_iter().next().unwrap(),
                other => panic!("{other:?}"),
            }
        };
        let video = message(json!({"FileInfo": {"Id2": "disk/v1", "Name": "clip.mp4", "Size": 5000},
            "PreviewHint": {"VideoPreview": {"Width": 1920, "Height": 1080, "DurationMs": 61_500,
                "BlurHash": "AAAA"}}}));
        assert_eq!(
            video.video,
            Some(VideoHint {
                width: 1920,
                height: 1080,
                duration_ms: 61_500
            })
        );
        let as_string = message(json!({"FileInfo": {"Id2": "disk/v1", "Name": "clip.mp4"},
            "PreviewHint": {"VideoPreview": {"Width": 4, "Height": 3, "DurationMs": "1000000000000"}}}));
        assert_eq!(as_string.video.map(|v| v.duration_ms), Some(MAX_VIDEO_MS));
        let plain = message(json!({"FileInfo": {"Id2": "disk/f1", "Name": "clip.mp4"}}));
        assert_eq!(plain.video, None);
        let other_hint = message(json!({"FileInfo": {"Id2": "disk/f1", "Name": "a.pdf"}, "PreviewHint": {}}));
        assert_eq!(other_hint.video, None);
        for not_one in [json!(null), json!("video"), json!(5), json!([])] {
            let file = message(json!({"FileInfo": {"Id2": "disk/f1", "Name": "a.pdf"},
                "PreviewHint": {"VideoPreview": not_one}}));
            assert_eq!(file.video, None, "{not_one}");
        }
    }

    #[test]
    fn numbers_the_ui_cannot_hold_are_clamped() {
        assert_eq!(uint(&json!(u64::MAX)), Some(MAX_SAFE_INTEGER));
        assert_eq!(uint(&json!(1e300)), Some(MAX_SAFE_INTEGER));
        assert_eq!(uint(&json!(1_700_000_000_000_000_u64)), Some(1_700_000_000_000_000));
        assert_eq!(uint(&json!(-5)), Some(0));
        assert_eq!(uint(&json!(2.9)), Some(2));
        assert_eq!(uint(&json!("7")), None);
        let v = json!({"ClientMessage": {"Plain": {"ChatId": "c", "Gallery": {"Text": "", "Items": [
            {"Image": {"FileInfo": {"Id2": "disk/x1", "Name": "a.png", "Size": u64::MAX}, "Width": 8, "Height": 6}}]}}},
            "ServerMessageInfo": {"Timestamp": u64::MAX, "SeqNo": 1e20, "From": {"Guid": "u"}}});
        let Some(LiveEvent::Upsert { message, .. }) = from_push(&v, None) else {
            panic!("not a message")
        };
        assert_eq!((message.ts, message.seq_no), (MAX_SAFE_INTEGER, MAX_SAFE_INTEGER));
        assert_eq!(message.attachments[0].size, MAX_SAFE_INTEGER);
    }

    /// A voice message: its file, length, bars and text, with no text of its own in the feed; the
    /// same in a message that forwards it.
    #[test]
    fn a_voice_message_has_its_player() {
        let voice = json!({"FileInfo": {"Id2": "disk/v1", "Name": "voice.ogg", "Size": 9000},
            "Duration": 14_500, "Waveform": "EvA=", "Text": " hello there ", "WasRecognized": true});
        let v = json!({"ClientMessage": {"Plain": {"ChatId": "c", "Voice": voice}},
            "ServerMessageInfo": {"Timestamp": 5, "SeqNo": 1, "From": {"Guid": "u"}},
            "ForwardedMessages": [{"Payload": {"ChatId": "d", "Voice": voice},
                "ServerMessageInfo": {"Timestamp": 3, "From": {"Guid": "w"}}}]});
        let Some(LiveEvent::Upsert { message, .. }) = from_push(&v, None) else {
            panic!("not a message")
        };
        let expected = Media::Voice(Voice {
            file_id: "disk/v1".into(),
            duration_ms: 14_500,
            waveform: vec![1, 2, 15, 0],
            text: "hello there".into(),
            recognized: true,
        });
        assert_eq!(message.text, "");
        assert_eq!(message.media.as_ref(), Some(&expected));
        assert_eq!(message.forwarded[0].media.as_ref(), Some(&expected));
        assert_eq!(message.forwarded[0].text, "");
        // Bars read a byte per character when the string is not base64, as the web client does.
        assert_eq!(waveform("\u{12}\u{f0}"), [1, 2, 15, 0]);
        assert_eq!(waveform(""), Vec::<u8>::new());
    }

    /// `list_reactions`: who read the message and who reacted, as the web client reads them.
    #[test]
    fn who_read_and_reacted() {
        let v = json!({
            "UserReads": [{"UserInfo": {"Guid": "aaaa0001-0000-4000-8000-000000000001", "DisplayName": "Anna Smirnova"},
                "Timestamp": 9}, {"Timestamp": 8}],
            "UserReactions": [{"UserInfo": {"Guid": "aaaa0001-0000-4000-8000-000000000002", "DisplayName": "Boris"},
                "Type": 100_101, "Timestamp": 7}],
        });
        let AudiencePage {
            reads,
            reactions,
            reads_end,
            ..
        } = audience(&v);
        assert_eq!(reads.len(), 1);
        // The entry without a person counts for the next page.
        assert_eq!(
            reads_end,
            PageEnd {
                entries: 2,
                last: Some(8)
            }
        );
        assert_eq!((reads[0].0.display_name.as_str(), reads[0].1), ("Anna Smirnova", 9));
        assert_eq!(
            (reactions[0].0.display_name.as_str(), reactions[0].1, reactions[0].2),
            ("Boris", 100_101, 7)
        );
        // Empty lists are left out of the answer.
        assert_eq!(audience(&json!({})), AudiencePage::default());
    }

    #[test]
    fn sticker_round_trip_through_push_and_history() {
        use crate::wire;
        let item = Sticker {
            id: "st/1".into(),
            set_id: "pack".into(),
        };
        let target = "100/0/c_42";
        let msg = wire::sticker(target, "stable", &item).unwrap();
        assert_eq!(
            msg,
            json!({"Plain":{"ChatId":target,"PayloadId":"stable","Sticker":{"Id":"st/1","SetId":"pack"}}})
        );
        let quoted = wire::with_reply(msg.clone(), target, 6, Some(" example "));
        assert_eq!(
            quoted["Plain"]["ForwardedMessageRefs"],
            json!([{"ChatId":target,"Timestamp":6}])
        );
        assert_eq!(quoted["Plain"]["ForwardedMessageStyles"], json!([{"Quote":"example"}]));
        let mut sm = json!(wire::PushRequest::new("sub", "test", msg));
        sm["ServerMessageInfo"] = json!({"Timestamp":7,"SeqNo":1,"From":{"Guid":"me"}});
        let me = UserId("me".into());
        let Some(LiveEvent::Upsert { message, .. }) = from_push(&sm, Some(&me)) else {
            panic!()
        };
        assert_eq!(message.media, Some(Media::Sticker(item.clone())));
        let page = json!({"Chats":[{"ChatId":target,"Messages":[{"ServerMessage":sm}]}]});
        assert_eq!(own_payloads(&page, &me), ["stable"]);
        assert_eq!(from_history(&page, Some(&me)).messages[0].media, message.media);
        sm["ClientMessage"]["Plain"]["Sticker"]
            .as_object_mut()
            .unwrap()
            .remove("SetId");
        let Some(LiveEvent::Upsert { message, .. }) = from_push(&sm, None) else {
            panic!()
        };
        let Some(Media::Sticker(old)) = message.media else {
            panic!()
        };
        assert!(old.url("middle").is_some());
        assert!(wire::sticker(target, "id", &old).is_none());
        assert!(
            wire::sticker(
                target,
                "id",
                &Sticker {
                    id: "../bad".into(),
                    ..item
                }
            )
            .is_none()
        );
    }

    #[test]
    fn sticker_list_in_a_synced_setting() {
        let data = json!({"bucket_name":"sticker_packs","version":8,"bucket_value":{"sticker_packs":["b","a"]}});
        let push = sync_push(json!({"type":"user_bucket","data":data}));
        let Some(LiveEvent::StickerPacks { list }) = from_push(&push, None) else {
            panic!()
        };
        assert_eq!(list.version, 8);
        assert_eq!(list.ids, ["b", "a"]);
        let mut snapshot = mostik_core::mock::demo(0);
        snapshot.stickers.list = None;
        apply_buckets(&mut snapshot, &json!({"data":{"buckets":[data]}}));
        assert_eq!(snapshot.stickers.list, Some(list.clone()));
        for older in [
            json!({"bucket_name":"sticker_packs","version":4,"bucket_value":{"sticker_packs":[]}}),
            json!({"bucket_name":"sticker_packs","version":9,"bucket_value":{"sticker_packs":null}}),
        ] {
            apply_buckets(&mut snapshot, &json!({"data":{"buckets":[older]}}));
            assert_eq!(snapshot.stickers.list.as_ref(), Some(&list));
        }
    }

    /// A sticker is a picture, with no text of its own.
    #[test]
    fn a_sticker_is_a_picture() {
        let v = json!({"ClientMessage": {"Plain": {"ChatId": "c", "Sticker": {"Id": "st/1", "SetId": "pack"}}},
            "ServerMessageInfo": {"Timestamp": 5, "SeqNo": 1, "From": {"Guid": "u"}}});
        let Some(LiveEvent::Upsert { message, .. }) = from_push(&v, None) else {
            panic!("not a message")
        };
        assert_eq!(message.text, "");
        assert_eq!(
            message.media,
            Some(Media::Sticker(Sticker {
                id: "st/1".into(),
                set_id: "pack".into(),
            }))
        );
    }

    #[test]
    fn repeated_reaction_types_do_not_multiply_recent_users() {
        let mut types = vec![json!({"Type": 1, "Count": 900}); 1000];
        types.extend((2..200).map(|kind| json!({"Type": kind, "Count": 1})));
        let recent: Vec<_> = (0..900)
            .map(|i| json!({"Type": 1, "UserInfo": {"Guid": i.to_string()}}))
            .collect();
        let sm = json!({"Reactions": types, "RecentUserReactions": recent});
        let got = reactions(&sm, Some(&UserId("1".into())));
        assert_eq!(got.len(), MAX_REACTION_TYPES);
        assert!(got[0].mine);
        assert_eq!(got[0].count, 900);
        assert_eq!(got[0].users.len(), MAX_RECENT_REACTIONS);
        assert!(got[1..].iter().all(|r| r.users.is_empty() && !r.mine));
        assert_eq!(reaction_authors(&sm).len(), MAX_RECENT_REACTIONS);
        let last = UserId("899".into());
        let got = reactions(&sm, Some(&last));
        assert!(got[0].mine);
        assert!(!got[0].users.contains(&last));
        assert_eq!(got[0].users.len(), MAX_RECENT_REACTIONS);
    }

    #[test]
    fn literal_placeholder_text_is_editable() {
        for content in [
            json!({"Text": {"MessageText": UNSUPPORTED_TEXT}}),
            json!({"Gallery": {"Text": UNSUPPORTED_TEXT}}),
        ] {
            let mut v = json!({"ClientMessage": {"Plain": content}, "ServerMessageInfo": {"Timestamp": 5}});
            v["ClientMessage"]["Plain"]["ChatId"] = json!("c");
            let Some(LiveEvent::Upsert { message, .. }) = from_push(&v, None) else {
                panic!("not a message")
            };
            assert_eq!(message.text, UNSUPPORTED_TEXT);
            assert!(message.editable());
        }
    }

    /// A voice message that cannot be read, or a kind not known (a poll), shows as not supported,
    /// which also keeps it from being edited into text.
    #[test]
    fn unreadable_and_unknown_kinds_are_not_supported() {
        let quoted = json!([{"Payload": {"ChatId": "c", "Text": {"MessageText": "q"}},
            "ServerMessageInfo": {"Timestamp": 3, "From": {"Guid": "u"}}}]);
        for (plain, answers) in [
            (json!({"ChatId": "c", "Voice": {"Duration": 1000}}), false),
            (json!({"ChatId": "c", "Poll": {"Title": "?"}}), false),
            // A poll answering a message is still a poll.
            (json!({"ChatId": "c", "Poll": {"Title": "?"}}), true),
        ] {
            let mut v = json!({"ClientMessage": {"Plain": plain},
                "ServerMessageInfo": {"Timestamp": 5, "SeqNo": 1, "From": {"Guid": "u"}}});
            if answers {
                v["ForwardedMessages"] = quoted.clone();
            }
            let Some(LiveEvent::Upsert { message, .. }) = from_push(&v, None) else {
                panic!("not a message")
            };
            assert_eq!(message.text, mostik_core::UNSUPPORTED_TEXT);
            assert!(!message.editable());
        }
        // A forward without a comment is a forward, not a kind unknown: as Mostik sends it, and as
        // the desktop client does, with its `CustomPayload` and no preview.
        for plain in [
            json!({"ChatId": "c", "PayloadId": "p"}),
            json!({"ChatId": "c", "PayloadId": "p", "CustomPayload": "eyJ9", "UrlPreviewDisabled": true,
                "ForwardedMessageRefs": [{"ChatId": "c", "Timestamp": 3}]}),
        ] {
            let v = json!({"ClientMessage": {"Plain": plain},
                "ForwardedMessages": quoted.clone(),
                "ServerMessageInfo": {"Timestamp": 5, "SeqNo": 1, "From": {"Guid": "u"}}});
            let Some(LiveEvent::Upsert { message, .. }) = from_push(&v, None) else {
                panic!("not a message")
            };
            assert_eq!(message.text, "");
            assert_eq!(message.media, None);
            assert_eq!(message.forwarded.len(), 1);
        }
    }

    /// "Without sound" from another client: the members get a notification with no sound; the
    /// later parts of a long message, none.
    #[test]
    fn a_push_says_how_its_message_notifies() {
        let alert = |behaviour: Option<u64>| {
            let mut v = json!({"ClientMessage": {"Plain": {"ChatId": "c", "Text": {"MessageText": "hi"}}},
                "ServerMessageInfo": {"Timestamp": 5, "SeqNo": 1, "From": {"Guid": "u"}}});
            if let Some(b) = behaviour {
                v["ClientMessage"]["NotificationBehaviour"] = json!(b);
            }
            match from_push(&v, None) {
                Some(LiveEvent::Upsert { alert, .. }) => alert,
                other => panic!("{other:?}"),
            }
        };
        assert_eq!(alert(None), Alert::Default);
        assert_eq!(alert(Some(0)), Alert::Default);
        assert_eq!(alert(Some(1)), Alert::Silent);
        assert_eq!(alert(Some(2)), Alert::Default);
        assert_eq!(alert(Some(3)), Alert::Quiet);
    }

    /// The chat list keeps how its messages notify, for the ones that came while the connection
    /// was down (the bot of the owner's organization sends `SILENT`).
    #[test]
    fn the_chat_list_says_how_its_messages_notify() {
        let item = |chat: &str, ts: u64, behaviour: Option<u64>| {
            let mut v = json!({"ServerMessage": {"ClientMessage": {"Plain": {"ChatId": chat, "Text": {"MessageText": "hi"}}},
                "ServerMessageInfo": {"Timestamp": ts, "SeqNo": 1, "From": {"Guid": "u"}}}});
            if let Some(b) = behaviour {
                v["ServerMessage"]["ClientMessage"]["NotificationBehaviour"] = json!(b);
            }
            v
        };
        let list = json!({"Chats": [
            {"ChatId": "0/0/c", "LastSeqNo": 1, "ChatInfo": {"Name": "c"}, "Messages": [item("0/0/c", 5, Some(1))]},
            {"ChatId": "0/0/d", "LastSeqNo": 1, "ChatInfo": {"Name": "d"}, "Messages": [item("0/0/d", 6, None)]},
        ]});
        let data = from_history(&list, None);
        assert_eq!(data.messages.len(), 2);
        assert_eq!(
            data.alerts.into_iter().collect::<Vec<_>>(),
            [(("0/0/c".to_owned(), 5), Alert::Silent)]
        );
    }

    /// The chat list has the last message of each chat, deleted or not, and `LastSeqNo` counts it: a deleted
    /// one is told of, for the unread count to go without it, and, read or not, for a copy loaded before to go.
    #[test]
    fn the_chat_list_tells_of_a_last_message_deleted() {
        let chat = |id: &str, last: u64, seen: u64, deleted: bool| {
            json!({"ChatId": id, "LastSeqNo": last, "LastSeenByMeSeqNo": seen,
                "Messages": [{"ServerMessage": {"ClientMessage": {"Plain": {"ChatId": id, "Text": {"MessageText": "hi"}}},
                    "ServerMessageInfo": {"Timestamp": 50, "SeqNo": last, "Deleted": deleted, "From": {"Guid": "u"}}}}]})
        };
        let list = json!({"Chats": [
            chat("0/0/gone", 5, 2, true),
            chat("0/0/there", 3, 2, false),
            chat("0/0/read", 3, 3, true),
        ]});
        let snap = snapshot(
            User::named(UserId("me".into()), "Me"),
            String::new(),
            from_history(&list, None),
        );
        let gone = |id: &str, seq| (ChatId(id.into()), seq, 50);
        assert_eq!(snap.deleted, [gone("0/0/gone", 5), gone("0/0/read", 3)]);
    }

    #[test]
    fn presence_from_subscribe() {
        let st = json!({"LastMessages": [{"ClientMessage": {"UserStatus": {}}, "ServerMessageInfo": {"From": {"Guid": "a"}}},
                                          {"ClientMessage": {"UserStatus": {"Availability": 1}}, "ServerMessageInfo": {"From": {"Guid": "b"}}}]});
        let v = statuses_from_subscribe(&st);
        assert_eq!(
            (v[0].availability, v[1].availability),
            (Availability::Default, Availability::Away)
        );
    }

    #[test]
    fn heartbeat_times_and_lifetimes_match_across_push_and_subscribe() {
        let mut v = json!({
            "CurrentTime": 10_000_000_000u64,
            "LastMessage": {
                "ClientMessage": {"Heartbeat": {"Type": 2}},
                "ServerMessageInfo": {"From": {"Guid": "u"}, "Timestamp": 9_939_999_600u64}
            }
        });
        for (duration, online_for_secs) in [
            (json!(90), Some(90)),
            (json!(0), None),
            (json!(-1), None),
            (json!(u64::MAX), None),
            (json!("unknown"), None),
        ] {
            v["LastMessage"]["ClientMessage"]["Heartbeat"]["OnlineUntil"] = duration;
            assert_eq!(
                heartbeat_from_subscribe(&v),
                Heartbeat::Seen {
                    at_ms: 9_940_000,
                    ago_ms: 60_000,
                    online_for_secs
                }
            );
            assert_eq!(
                from_push(&v["LastMessage"], None),
                Some(LiveEvent::Online {
                    user: UserId("u".into()),
                    at_ms: 9_940_000,
                    online_for_secs
                })
            );
        }
        v["HeartbeatAccessGranted"] = json!(false);
        assert_eq!(heartbeat_from_subscribe(&v), Heartbeat::Hidden);
        v["HeartbeatAccessGranted"] = json!(true);
        for bad in [json!(null), json!(0), json!(-1), json!(u64::MAX)] {
            v["LastMessage"]["ServerMessageInfo"]["Timestamp"] = bad;
            assert_eq!(heartbeat_from_subscribe(&v), Heartbeat::Empty);
        }
        assert_eq!(
            heartbeat_from_subscribe(&json!({"CurrentTime": 10_000_000, "HeartbeatAccessGranted": true})),
            Heartbeat::Empty
        );
    }

    #[test]
    fn folders_of_chats_are_read_and_written() {
        let mut value = json!({
            "0": {"custom_folders": [{"icon": {"value": 2}, "id": "default_private",
                "included_type_ids": ["private"], "name": "Личные"}]},
            "42": {"custom_folders": [
                {"icon": {"value": 1}, "id": "default_unread", "included_type_ids": ["unread"], "name": "Новые"},
                {"id": "a", "name": "⚠️|Test", "included_chat_ids": ["0/0/x", "0/0/y"],
                 "included_type_ids": [], "pinned_chat_ids": ["0/0/y"], "icon": {"value": 7}},
                {"id": "b", "name": "old", "included_chat_ids": []}],
                "main_folder": {"excluded_folder_ids": []}}});
        let folders = chat_folders(&value);
        assert_eq!(folders.len(), 2);
        assert_eq!((folders[0].org.as_str(), folders[0].name.as_str()), ("42", "⚠️|Test"));
        assert_eq!(folders[0].chats, vec![ChatId("0/0/x".into()), ChatId("0/0/y".into())]);

        // "b" deleted, "a" renamed with "0/0/y" taken out, "c" new.
        let new = vec![
            ChatFolder {
                id: "c".into(),
                org: "42".into(),
                name: "New".into(),
                chats: vec![ChatId("0/0/z".into())],
            },
            ChatFolder {
                id: "a".into(),
                org: "42".into(),
                name: "Work".into(),
                chats: vec![ChatId("0/0/x".into())],
            },
        ];
        put_chat_folders(&mut value, "42", &new);
        let list = value["42"]["custom_folders"].as_array().unwrap();
        let ids: Vec<&str> = list.iter().map(|f| f["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["default_unread", "c", "a"]);
        assert_eq!(list[2]["icon"]["value"], 7);
        assert_eq!(list[2]["pinned_chat_ids"], json!([]));
        assert_eq!(list[1]["included_chat_ids"], json!(["0/0/z"]));
        assert_eq!(value["42"]["main_folder"], json!({"excluded_folder_ids": []}));
        assert_eq!(value["0"]["custom_folders"][0]["id"], "default_private");
        assert_eq!(
            chat_folders(&value).iter().map(|f| f.name.as_str()).collect::<Vec<_>>(),
            ["New", "Work"]
        );

        // An organization without folders yet.
        put_chat_folders(&mut value, "7", &new[..1]);
        assert_eq!(value["7"]["custom_folders"][0]["name"], "New");
    }

    #[test]
    fn only_a_mentioned_users_entry_for_me_marks_a_live_personal_mention() {
        let me = UserId("me".into());
        let mut sm = json!({
            "ClientMessage":{"Plain":{"ChatId":"0/0/c","Text":{"MessageText":"@Ivan Petrov"}}},
            "ServerMessageInfo":{"From":{"Guid":"anna"},"Timestamp":7}
        });
        let personal = |sm: &Value| {
            let Some(LiveEvent::Upsert { message, .. }) = from_push(sm, Some(&me)) else {
                panic!()
            };
            message.personal_mention
        };
        assert!(!personal(&sm));
        sm["MentionedUsers"] = json!([{"Guid":"other","DisplayName":"Ivan Petrov"}]);
        assert!(!personal(&sm));
        sm["ClientMessage"]["Plain"]["Text"]["MessageText"] = json!("@all");
        assert!(!personal(&sm));
        sm["ClientMessage"]["Plain"]["Text"]["MessageText"] = json!("@all and @me");
        sm["MentionedUsers"] = json!([{"Guid":"other"},{"Guid":"me"}]);
        assert!(personal(&sm));
        sm["ClientMessage"]["Plain"]["ChatId"] = json!("100/0/c_3");
        assert!(personal(&sm));
        sm["MentionedUsers"] = json!([]);
        sm["ClientMessage"]["SystemMessage"] = json!({"ParticipantsChangedDiff":{"AddedUsers":[{"Guid":"me"}]}});
        assert_eq!(mentioned_users(&sm)[0].id, me);
        assert!(!personal(&sm));
    }

    #[test]
    fn history_and_web_mutes_apply_to_direct_chats_and_folder_members() {
        let me = User::named(UserId("me".into()), "Me");
        let history = json!({"Chats": [
            {"ChatId": "me_anna", "LastSeqNo": 5, "LastSeenByMeSeqNo": 2, "Muted": true},
            {"ChatId": "me_boris", "LastSeqNo": 1},
            {"ChatId": "1/0/news", "LastSeqNo": 2, "MentionTsMcs": [7, 7], "Messages": [
                {"ServerMessage": {
                    "ClientMessage": {"Plain": {"ChatId": "1/0/news", "Text": {"MessageText": "@all news"}}},
                    "ServerMessageInfo": {"Timestamp": 9, "SeqNo": 2, "From": {"Guid": "anna"}}
                }}
            ]}
        ]});
        let data = from_history(&history, Some(&me.id));
        let mut snap = snapshot(me, "org".into(), data);
        let buckets = json!({"data": {"buckets": [
            {"bucket_name": "folders", "bucket_value": {"42": {"custom_folders": [
                {"id": "work", "included_chat_ids": ["me_boris", "1/0/news"]}
            ]}}},
            {"bucket_name": "chat_mutings", "bucket_value": {
                "me_boris": {"mute": true}, "1/0/news": {"mute": true},
                "110/0/me_boris_42": {"mute": true, "mute_mentions": true}
            }}
        ]}});
        apply_buckets(&mut snap, &buckets);
        assert_eq!(snap.folders[0].chats.len(), 2);
        assert_eq!(
            snap.thread_mutings[&ChatId("110/0/me_boris_42".into())],
            NotifyLevel::Nothing
        );
        for ch in &snap.chats {
            assert_eq!(ch.notify_level(), NotifyLevel::Mentions);
            assert_eq!(ch.unread_muted(), ch.id.is_personal());
        }
        let channel = ChatId("1/0/news".into());
        // The list identifies a personal mention older than the one loaded message, an @all.
        assert_eq!(snap.chat(&channel).unwrap().mentions(), 1);
        let count = snap.count_unread(&channel, &[]).unwrap();
        assert_eq!(
            (count.unread, count.other_mentions.len(), count.personal_mentions.len()),
            (2, 1, 1)
        );
        assert_eq!(snap.unread_badge(), (UnreadBadge::Mention, 1));
    }

    #[test]
    fn buckets_pin_and_mute() {
        let me = User {
            presence: Presence::Online,
            ..User::named(UserId("me".into()), "Me")
        };
        let history = json!({"Chats": [{"ChatId": "0/0/a", "ChatInfo": {"Name": "a"}}, {"ChatId": "0/0/b", "ChatInfo": {"Name": "b"}}]});
        let mut snap = snapshot(me, "org".into(), from_history(&history, None));
        let buckets = json!({"status": "ok", "data": {"buckets": [
            {"bucket_name": "pinned_chats", "bucket_value": {"pinned_chats": ["0/0/b", "0/0/missing"]}},
            {"bucket_name": "chat_mutings", "bucket_value": {"0/0/a": {"mute": true, "mute_mentions": false},
                                                              "0/0/b": {"mute": true, "mute_mentions": true}}},
            {"bucket_name": "status", "bucket_value": {"mute_deadline": 1_700_000_060_000_000_u64, "mute_mode": 1}}
        ]}});
        apply_buckets(&mut snap, &buckets);
        assert_eq!(
            snap.paused,
            Some(Pause {
                until: Some(1_700_000_060_000_000)
            })
        );
        assert_eq!(snap.sections[0].id, "starred");
        assert_eq!(snap.sections[0].chats, vec![ChatId("0/0/b".into())]);
        assert!(!snap.sections[1].chats.contains(&ChatId("0/0/b".into())));
        assert!(snap.chat(&ChatId("0/0/a".into())).unwrap().muted);
        // Telemost's web client mutes with `mute` alone: mentions still notify.
        assert_eq!(
            snap.chat(&ChatId("0/0/a".into())).unwrap().notify_level(),
            mostik_core::NotifyLevel::Mentions
        );
        assert_eq!(
            snap.chat(&ChatId("0/0/b".into())).unwrap().notify_level(),
            mostik_core::NotifyLevel::Nothing
        );
    }

    #[test]
    fn only_own_pushes_confirm_an_outgoing_payload() {
        let push = json!({"ServerMessage": {
            "ClientMessage":{"Plain":{"ChatId":"c","PayloadId":"p","Text":{"MessageText":"hi"}}},
            "ServerMessageInfo":{"From":{"Guid":"me"},"Timestamp":7}
        }});
        for (user, expected) in [("me", Some("p")), ("other", None)] {
            let Some(LiveEvent::Upsert { payload_id, .. }) = from_push(&push, Some(&UserId(user.into()))) else {
                panic!("expected a message")
            };
            assert_eq!(payload_id.as_deref(), expected);
        }
    }

    /// What was sent from here is known in a history page by its `PayloadId`, the user's own messages only.
    #[test]
    fn a_history_page_tells_the_payloads_of_own_messages() {
        let record = |from: &str, payload: &str| {
            json!({"ServerMessage": {
                "ClientMessage": {"Plain": {"ChatId": "c", "PayloadId": payload, "Text": {"MessageText": "hi"}}},
                "ServerMessageInfo": {"From": {"Guid": from}, "Timestamp": 7}}})
        };
        let mut unnamed = record("me", "gone");
        unnamed["ServerMessage"]["ClientMessage"]["Plain"]["PayloadId"] = Value::Null;
        let page = json!({"Chats": [{"ChatId": "c",
            "Messages": [record("me", "p1"), record("other", "p2"), unnamed, record("me", "p3")]}]});
        let me = UserId("me".into());
        assert_eq!(own_payloads(&page, &me), ["p1", "p3"]);
        assert!(own_payloads(&json!({"Chats": []}), &me).is_empty());
    }

    /// A pinned message names it; one unpinned comes as an empty diff, as other changes do, and what is pinned
    /// then is told by the chat's history: its pin info has no message once none is pinned.
    #[test]
    fn a_message_unpinned_elsewhere_is_a_change_not_named() {
        let push = |diff: Value| {
            json!({"ServerMessage": {
                "ClientMessage": {"SystemMessage": {"ChatId": "0/0/c", "ChatInfoDiff": diff}},
                "ServerMessageInfo": {"Timestamp": 9, "SeqNo": 4, "From": {"Guid": "u"}}}})
        };
        let pinned = push(json!({"PinnedMessageTimestamps": [7]}));
        let told = LiveEvent::Pinned {
            chat_id: ChatId("0/0/c".into()),
            ts: Some(7),
        };
        assert_eq!((from_push(&pinned, None), unnamed_change(&pinned)), (Some(told), None));
        let empty = push(json!({}));
        assert_eq!((from_push(&empty, None), unnamed_change(&empty)), (None, Some("0/0/c")));
        assert_eq!(unnamed_change(&push(json!({"Name": "renamed"}))), None);

        let history = |info: Value| {
            let mut chat = json!({"ChatId": "0/0/c", "Messages": []});
            if !info.is_null() {
                chat["PinnedMessageInfo"] = info;
            }
            pinned_in(&json!({ "Chats": [chat] }), "0/0/c")
        };
        assert_eq!(history(json!({"LastActionTsMcs": 8})), Some(None));
        assert_eq!(
            history(json!({"LastActionTsMcs": 8, "PinnedMessageTs": 7})),
            Some(Some(7))
        );
        // Not told: what is known stays.
        assert_eq!(history(Value::Null), None);
        assert_eq!(pinned_in(&json!({"Chats": []}), "0/0/c"), None);
    }

    #[test]
    fn push_events() {
        let me = UserId("me".into());
        let typing = json!({"ClientMessage": {"Typing": {"ChatId": "c"}}, "ServerMessageInfo": {"From": {"Guid": "u1"}, "Timestamp": 1}});
        assert_eq!(
            from_push(&typing, Some(&me)),
            Some(LiveEvent::Typing {
                chat_id: ChatId("c".into()),
                user: UserId("u1".into())
            })
        );
        let mine = json!({"ClientMessage": {"Typing": {"ChatId": "c"}}, "ServerMessageInfo": {"From": {"Guid": "me"}}});
        assert_eq!(from_push(&mine, Some(&me)), None);
        let new = json!({"ClientMessage": {"Plain": {"ChatId": "c", "Text": {"MessageText": "hi"}}},
                         "ServerMessageInfo": {"From": {"Guid": "u1", "DisplayName": "Anna"}, "Timestamp": 7, "SeqNo": 3}});
        match from_push(&new, Some(&me)) {
            Some(LiveEvent::Upsert { message, author, .. }) => {
                assert_eq!((message.ts, message.text.as_str(), message.seq_no), (7, "hi", 3));
                assert_eq!(author.unwrap().display_name, "Anna");
            }
            other => panic!("{other:?}"),
        }
        // Telemost names the people a message mentions as `@<guid>` in `MentionedUsers`.
        let mention = json!({"ClientMessage": {"Plain": {"ChatId": "c", "Text": {"MessageText": "@u2 look"}}},
                             "MentionedUsers": [{"Guid": "u2", "DisplayName": "Boris", "Version": 1}],
                             "ServerMessageInfo": {"From": {"Guid": "u1"}, "Timestamp": 8}});
        match from_push(&mention, Some(&me)) {
            Some(LiveEvent::Upsert { mentioned, .. }) => {
                assert_eq!(
                    mentioned
                        .iter()
                        .map(|u| (u.id.0.as_str(), u.display_name.as_str()))
                        .collect::<Vec<_>>(),
                    vec![("u2", "Boris")]
                );
            }
            other => panic!("{other:?}"),
        }
        let del = json!({"ClientMessage": {"Plain": {"ChatId": "c", "Timestamp": 7}}, "ServerMessageInfo": {"From": {"Guid": "u1"}, "Timestamp": 7}});
        assert_eq!(
            from_push(&del, Some(&me)),
            Some(LiveEvent::Deleted {
                chat_id: ChatId("c".into()),
                ts: 7,
                thread_parent: None
            })
        );
        // A deleted thread reply names its thread: the parent's reply count goes down.
        let reply = json!({"ClientMessage": {"Plain": {"ChatId": "100/0/abc_42", "Timestamp": 9}},
                           "ServerMessageInfo": {"From": {"Guid": "u1"}, "Timestamp": 9}});
        assert_eq!(
            from_push(&reply, Some(&me)),
            Some(LiveEvent::Deleted {
                chat_id: ChatId("0/0/abc".into()),
                ts: 9,
                thread_parent: Some(42)
            })
        );
        let del2 = json!({"ClientMessage": {"Plain": {"ChatId": "c", "PayloadId": "p"}}, "ServerMessageInfo": {"Deleted": true, "Timestamp": 8, "From": {"Guid": "u1"}}});
        assert_eq!(
            from_push(&del2, Some(&me)),
            Some(LiveEvent::Deleted {
                chat_id: ChatId("c".into()),
                ts: 8,
                thread_parent: None
            })
        );
        let react = json!({"ClientMessage": {"Reaction": {"ChatId": "c", "Timestamp": 7, "Type": 100102, "Action": 2}},
                           "Reactions": [{"Type": 100102, "Count": 1}], "ReactionsVersion": 5,
                           "RecentUserReactions": [{"Type": 100102, "UserInfo": {"Guid": "me"}}]});
        assert_eq!(
            from_push(&react, Some(&me)),
            Some(LiveEvent::Reactions {
                chat_id: ChatId("c".into()),
                ts: 7,
                reactions: vec![Reaction {
                    kind: 100102,
                    emoji: "👍".into(),
                    count: 1,
                    mine: true,
                    users: vec![me.clone()],
                }],
                users: vec![User::named(me.clone(), "me")],
                version: 5,
            })
        );
        let unreact =
            json!({"ClientMessage": {"Reaction": {"ChatId": "c", "Timestamp": 7, "Type": 100102, "Remove": true}}});
        assert_eq!(
            from_push(&unreact, Some(&me)),
            Some(LiveEvent::Reactions {
                chat_id: ChatId("c".into()),
                ts: 7,
                reactions: vec![],
                users: vec![],
                version: 0,
            })
        );
        let seen = json!({"ClientMessage": {"SeenMarker": {"ChatId": "c", "SeqNo": 3}}, "ServerMessageInfo": {"From": {"Guid": "me"}}});
        assert_eq!(
            from_push(&seen, Some(&me)),
            Some(LiveEvent::Seen {
                chat_id: ChatId("c".into()),
                ts: 0,
                seq_no: 3
            })
        );
        let edited = json!({"ClientMessage": {"Plain": {"ChatId": "c", "Text": {"MessageText": "x"}}}, "ServerMessageInfo": {"Timestamp": 7, "LastEditTimestamp": 9, "From": {"Guid": "u1"}}});
        assert!(matches!(from_push(&edited, Some(&me)), Some(LiveEvent::Upsert { message, .. }) if message.edited));
        let heartbeat =
            json!({"ClientMessage": {"Heartbeat": {"Type": 1}}, "ServerMessageInfo": {"From": {"Guid": "u1"}}});
        assert!(matches!(from_push(&heartbeat, Some(&me)),
            Some(LiveEvent::Online { user, at_ms, online_for_secs: None }) if user.0 == "u1" && at_ms > 0
        ));
        let status = json!({"ClientMessage": {"UserStatus": {"Availability": 3, "CustomStatus": {"Emoji": "🏖", "Text": "Vacation"}}}, "ServerMessageInfo": {"From": {"Guid": "u1"}}});
        match from_push(&status, Some(&me)) {
            Some(LiveEvent::Status(p)) => {
                assert_eq!(p.availability, Availability::DoNotDisturb);
                assert_eq!(p.status.unwrap().text, "Vacation");
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_replayed_pause_expires_even_without_a_custom_status() {
        let mut msg = json!({"ClientMessage": {"UserStatus": {
            "Availability": 3, "Duration": 60, "CustomStatus": {"Text": "Vacation"}
        }}, "ServerMessageInfo": {"From": {"Guid": "me"}, "Timestamp": 100_000_000}});
        let poll =
            |msg: &Value, now: Timestamp| statuses_from_subscribe(&json!({"CurrentTime": now, "LastMessages": [msg]}));
        let active = poll(&msg, 159_999_999);
        assert_eq!(active[0].availability, Availability::DoNotDisturb);
        assert_eq!(active[0].status.as_ref().unwrap().until, None);
        assert!(poll(&msg, 160_000_000).is_empty());
        assert_eq!(from_push(&msg, None), None);
        msg["ClientMessage"]["UserStatus"]
            .as_object_mut()
            .unwrap()
            .remove("CustomStatus");
        assert!(poll(&msg, 160_000_000).is_empty());
        msg["ClientMessage"]["UserStatus"]["Duration"] = json!(0);
        assert_eq!(poll(&msg, 160_000_000)[0].availability, Availability::DoNotDisturb);
    }

    #[test]
    fn timed_status_has_the_same_deadline_on_push_and_subscription() {
        let mut msg = json!({"ClientMessage": {"UserStatus": {"Duration": 60, "CustomStatus": {"Text": "Lunch"}}},
            "ServerMessageInfo": {"From": {"Guid": "me"}, "Timestamp": 100_000_000}});
        let Some(LiveEvent::Status(p)) = from_push(&msg, None) else {
            panic!()
        };
        assert_eq!(p.status.unwrap().until, Some(160_000_000));
        // When it was told goes with it, as with a poll.
        assert_eq!(p.status_at, Some(100_000_000));
        assert_eq!(
            statuses_from_subscribe(&json!({"LastMessages": [&msg]}))[0].status_at,
            Some(100_000_000)
        );
        let deadline = |m: &Value| {
            statuses_from_subscribe(&json!({"LastMessages": [m]}))[0]
                .status
                .as_ref()
                .unwrap()
                .until
        };
        assert_eq!(deadline(&msg), Some(160_000_000));
        msg["ClientMessage"]["UserStatus"]["Duration"] = json!(0);
        assert_eq!(deadline(&msg), None);
        msg["ClientMessage"]["UserStatus"]["Duration"] = json!(MAX_SAFE_INTEGER);
        assert_eq!(deadline(&msg), None);
    }

    /// A `StateSync` push the way the JSON one carries it: `Data` in base64.
    pub(crate) fn sync_push(data: Value) -> Value {
        const ABC: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let bytes = data.to_string().into_bytes();
        let mut text = String::new();
        for chunk in bytes.chunks(3) {
            let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
            let v = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
            for i in 0..4 {
                text.push(if i <= chunk.len() {
                    ABC[(v >> (18 - 6 * i) & 63) as usize] as char
                } else {
                    '='
                });
            }
        }
        json!({"ServerMessage": {"ClientMessage": {"StateSync": {"Data": text}},
                                 "ServerMessageInfo": {"Timestamp": 1}}})
    }

    #[test]
    fn state_sync_events() {
        let me = UserId("me".into());
        let added =
            sync_push(json!({"type": "you_added", "data": {"chat": {"chat_id": "0/0/new", "name": "Planning"}}}));
        assert_eq!(
            from_push(&added, Some(&me)),
            Some(LiveEvent::Joined {
                chat_id: ChatId("0/0/new".into())
            })
        );
        let removed = sync_push(json!({"type": "you_removed", "data": {"chat_id": "0/0/old", "version": 2}}));
        assert_eq!(
            from_push(&removed, Some(&me)),
            Some(LiveEvent::ChatRemoved {
                chat_id: ChatId("0/0/old".into())
            })
        );
        // As seen on 2026-11-24, with the names cut down; an unknown name counts for nothing.
        let roles = sync_push(
            json!({"type": "roles_changed", "data": {"chat_id": "0/0/a", "version": 9,
            "previous_version": 8, "roles": {"admin": {"add": [], "remove": []}},
            "chat_member": {"rights": ["leave", "read", "write", "pin_message"], "role": "member", "version": 9}}}),
        );
        assert_eq!(
            from_push(&roles, Some(&me)),
            Some(LiveEvent::RoleChanged {
                chat_id: ChatId("0/0/a".into()),
                role: MyRole {
                    admin: false,
                    rights: 0b1110,
                    version: 9
                }
            })
        );
        let thread = sync_push(
            json!({"type": "you_added_to_thread", "data": {"thread_id": "100/0/a_42",
            "chat_member": {"version": 3, "role": "member", "rights": ["leave", "read", "write"]}}}),
        );
        assert_eq!(
            from_push(&thread, Some(&me)),
            Some(LiveEvent::ThreadJoined {
                chat_id: ChatId("0/0/a".into()),
                parent: 42
            })
        );
        let left = sync_push(
            json!({"type": "you_removed_from_thread", "data": {"thread_id": "100/0/a_42",
            "chat_member": {"version": 4, "rights": []}}}),
        );
        assert_eq!(
            from_push(&left, Some(&me)),
            Some(LiveEvent::ThreadLeft {
                chat_id: ChatId("0/0/a".into()),
                parent: 42
            })
        );
        let scheduled = sync_push(json!({"type": "scheduled_messages_list_changed", "data": {"chat_id": "0/0/a"}}));
        assert_eq!(
            from_push(&scheduled, Some(&me)),
            Some(LiveEvent::ScheduledChanged {
                chat_id: ChatId("0/0/a".into())
            })
        );
        let members = sync_push(json!({"type": "members_changed_v2",
            "data": {"chat_id": "0/0/a", "members_count": 3, "members": {"add": ["u2"], "remove": []}}}));
        assert_eq!(
            from_push(&members, Some(&me)),
            Some(LiveEvent::ChatChanged {
                chat_id: ChatId("0/0/a".into()),
                name: None,
                description: None,
                member_count: Some(3)
            })
        );
        let renamed = sync_push(json!({"type": "chat_info_changed",
            "data": {"chat_id": "0/0/a", "name": "Design", "description": "", "members_count": 3}}));
        assert_eq!(
            from_push(&renamed, Some(&me)),
            Some(LiveEvent::ChatChanged {
                chat_id: ChatId("0/0/a".into()),
                name: Some("Design".into()),
                description: Some(String::new()),
                member_count: Some(3)
            })
        );
        let folders = sync_push(
            json!({"type": "user_bucket", "data": {"bucket_name": "folders", "version": 5,
            "bucket_value": {"0": {"custom_folders": [
                {"id": "f1", "name": "Work", "included_chat_ids": ["0/0/a"]},
                {"id": "default_private", "name": "Private", "included_type_ids": ["private"]}]}}}}),
        );
        match from_push(&folders, Some(&me)) {
            Some(LiveEvent::Folders { folders }) => {
                assert_eq!(folders.len(), 1);
                assert_eq!((folders[0].name.as_str(), folders[0].chats.len()), ("Work", 1));
            }
            other => panic!("{other:?}"),
        }
        let mutings = sync_push(json!({"type": "user_bucket", "data": {"bucket_name": "chat_mutings",
            "bucket_value": {"0/0/a": {"mute": true, "mute_mentions": true}, "0/0/b": {"mute": false}}}}));
        assert_eq!(
            from_push(&mutings, Some(&me)),
            Some(LiveEvent::Mutings {
                chats: vec![(ChatId("0/0/a".into()), NotifyLevel::Nothing)]
            })
        );
        let pinned = sync_push(json!({"type": "user_bucket", "data": {"bucket_name": "pinned_chats",
            "bucket_value": {"pinned_chats": ["0/0/b"]}}}));
        assert_eq!(
            from_push(&pinned, Some(&me)),
            Some(LiveEvent::Starred {
                chats: vec![ChatId("0/0/b".into())]
            })
        );
        let meeting = |status: u64, count: u64, version: u64| {
            json!({"type": "meeting_updated", "data": {
                "meeting_id": "https://telemost.360.yandex.ru/j/555", "chat_id": "0/58/g1",
                "create_timestamp": 1_000, "participants_count": count, "max_participants_count": 300,
                "status": status, "version": version}})
        };
        let version = MAX_SAFE_INTEGER + 1;
        let going = Meeting {
            chat_id: ChatId("0/58/g1".into()),
            url: "https://telemost.360.yandex.ru/j/555".into(),
            started: 1_000,
            participants: 3,
            ended: false,
            version: Some(version),
        };
        assert_eq!(
            from_push(&sync_push(meeting(1, 3, version)), Some(&me)),
            Some(LiveEvent::Meeting(going.clone()))
        );
        assert_eq!(
            from_push(&sync_push(meeting(2, 0, version + 1)), Some(&me)),
            Some(LiveEvent::Meeting(Meeting {
                participants: 0,
                ended: true,
                version: Some(version + 1),
                ..going.clone()
            }))
        );
        let mut unversioned = meeting(1, 3, version);
        unversioned["data"].as_object_mut().unwrap().remove("version");
        assert_eq!(
            from_push(&sync_push(unversioned), Some(&me)),
            Some(LiveEvent::Meeting(Meeting { version: None, ..going }))
        );
        // Values as Telemost wrote them for a one-minute "Do not disturb" and after it.
        let paused = sync_push(json!({"type": "user_bucket", "data": {"bucket_name": "status",
            "bucket_value": {"mute_deadline": 1_700_000_060_000_000_u64, "mute_mode": 1}}}));
        assert_eq!(
            from_push(&paused, Some(&me)),
            Some(LiveEvent::Paused {
                pause: Some(Pause {
                    until: Some(1_700_000_060_000_000)
                })
            })
        );
        let forever = sync_push(json!({"type": "user_bucket", "data": {"bucket_name": "status",
            "bucket_value": {"mute_deadline": 0, "mute_mode": 1}}}));
        assert_eq!(
            from_push(&forever, Some(&me)),
            Some(LiveEvent::Paused {
                pause: Some(Pause { until: None })
            })
        );
        let resumed = sync_push(json!({"type": "user_bucket", "data": {"bucket_name": "status",
            "bucket_value": {"mute_deadline": 0, "mute_mode": 0}}}));
        assert_eq!(from_push(&resumed, Some(&me)), Some(LiveEvent::Paused { pause: None }));
        assert_eq!(base64("aGk"), Some(b"hi".to_vec()));
        assert_eq!(base64("aGk="), Some(b"hi".to_vec()));
        assert_eq!(base64("a*"), None);
    }

    #[test]
    fn a_page_of_deleted_messages_still_has_an_oldest_record() {
        let v = json!({"Chats": [{"ChatId": "0/0/a", "Messages": [
            {"ServerMessage": {"ClientMessage": {"Plain": {"ChatId": "0/0/a", "Timestamp": 7}},
              "ServerMessageInfo": {"Timestamp": 7, "From": {"Guid": "u1"}}}},
            {"ServerMessage": {"ClientMessage": {"Plain": {"ChatId": "0/0/a", "Timestamp": 5}},
              "ServerMessageInfo": {"Timestamp": 5, "SeqNo": 3, "Deleted": true}}}]}]});
        assert!(from_history(&v, None).messages.is_empty());
        assert_eq!(oldest_record(&v), Some(5));
        // The first has no number.
        assert_eq!(from_history(&v, None).deleted, [(ChatId("0/0/a".into()), 3, 5)]);
        // A page of a thread has its deleted replies.
        let thread = json!({"Chats": [{"ChatId": "100/0/a_1", "Messages": [
            {"ServerMessage": {"ClientMessage": {"Plain": {"ChatId": "100/0/a_1", "Timestamp": 5}},
              "ServerMessageInfo": {"Timestamp": 5, "SeqNo": 2, "Deleted": true}}}]}]});
        assert_eq!(
            from_history(&thread, None).deleted,
            [(ChatId("100/0/a_1".into()), 2, 5)]
        );
        assert_eq!(
            oldest_record(&json!({"Chats": [{"ChatId": "0/0/a", "Messages": []}]})),
            None
        );
    }

    #[test]
    fn global_search_items() {
        let v = json!({"data": {
            "chats": {"items": [
                {"data": {"chat_id": "0/0/a", "name": "dev", "public": true, "members_count": 3}, "entity": "chat"},
                {"entity": "chat"}
            ], "total": 2},
            "users": {"items": [
                {"data": {"guid": "u1", "display_name": "Ann", "employee_info": {"position": "QA"}}, "type": "users_global"}
            ], "total": 1}
        }, "status": "ok"});
        let chats: Vec<&str> = search_items(&v, "chats")
            .filter_map(|c| c.get("chat_id").and_then(Value::as_str))
            .collect();
        assert_eq!(chats, ["0/0/a"]);
        let people: Vec<UserProfile> = search_items(&v, "users").filter_map(profile).collect();
        assert_eq!(people.len(), 1);
        assert_eq!(
            (people[0].display_name.as_str(), people[0].position.as_deref()),
            ("Ann", Some("QA"))
        );
        assert_eq!(search_items(&v, "groups").count(), 0);
    }
}
