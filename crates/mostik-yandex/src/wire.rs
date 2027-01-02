//! WS request bodies in the web client format (protobuf JSON, PascalCase fields).
//!
//! Only what was confirmed by studying the web client is here.

use serde::Serialize;
use serde_json::{Value, json};
use uuid::Uuid;

/// Fresh `RequestId` for a WS request.
pub fn request_id() -> String {
    Uuid::new_v4().to_string()
}

/// `history` request. Without `chat_id` it returns the chat list.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct HistoryRequest {
    pub request_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chat_id: Option<String>,
    pub limit: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_timestamp: Option<u64>,
    /// Always 0, as the web client sends it.
    pub offset: u32,
}

impl HistoryRequest {
    /// The last `limit` messages of a chat before `before` (exclusive).
    pub fn page(chat_id: &str, limit: u32, before: Option<u64>) -> Self {
        Self {
            request_id: request_id(),
            chat_id: Some(chat_id.to_owned()),
            limit,
            max_timestamp: before,
            offset: 0,
        }
    }

    /// The first `limit` messages of a chat after `after` (exclusive), behind the last one at or
    /// before it, as the web client asks for the messages below a place: the page of `limit + 1`
    /// ends `limit` messages after `after`. With fewer messages after it, the page is the chat's
    /// latest `limit + 1`; with none before it, just the first `limit`.
    pub fn page_after(chat_id: &str, limit: u32, after: u64) -> Self {
        Self {
            request_id: request_id(),
            chat_id: Some(chat_id.to_owned()),
            limit: limit.saturating_add(1),
            max_timestamp: Some(after.saturating_add(1)),
            offset: limit,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct ClientTransportId {
    pub xiva_subscription_id: String,
}

/// `push` request: sends any `ClientMessage`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct PushRequest {
    pub request_id: String,
    pub client_transport_id: ClientTransportId,
    pub user_agent: String,
    pub client_message: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub meta: Option<Value>,
}

impl PushRequest {
    pub fn new(subscription_id: &str, user_agent: &str, client_message: Value) -> Self {
        Self {
            request_id: request_id(),
            client_transport_id: ClientTransportId {
                xiva_subscription_id: subscription_id.to_owned(),
            },
            user_agent: user_agent.to_owned(),
            client_message,
            meta: None,
        }
    }

    /// The web client takes `Meta.Origin` from the numeric `serviceId`.
    pub fn with_origin(mut self, service_id: Option<&str>) -> Self {
        if let Some(origin) = service_id.and_then(|s| s.parse::<u64>().ok()) {
            self.meta = Some(json!({ "Origin": origin }));
        }
        self
    }
}

/// Web client `ReactionAction`: `REMOVE = 1`, `REPLACE = 2`.
const REACTION_REMOVE: u32 = 1;
const REACTION_REPLACE: u32 = 2;

/// Puts (`add = true`) or removes a reaction of type `kind` (ID `1001xx`).
pub fn reaction(chat_id: &str, ts: u64, kind: u64, add: bool) -> Value {
    let action = if add { REACTION_REPLACE } else { REACTION_REMOVE };
    json!({ "Reaction": { "ChatId": chat_id, "Timestamp": ts, "Type": kind, "Action": action } })
}

/// "Important" flag: `ImportanceFlag` 1 sets it, 2 clears it.
pub fn importance(chat_id: &str, ts: u64, important: bool) -> Value {
    json!({ "UpdateFields": { "ChatId": chat_id, "Timestamp": ts, "ImportanceFlag": if important { 1 } else { 2 } } })
}

/// What [`list_reactions`] asks for: the web client's `ListReactionsMode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListMode {
    /// Who reacted (`ONLY_REACTIONS`).
    Reactions = 0,
    /// Who read it (`ONLY_READ_TIMESTAMPS`).
    Reads = 1,
}

/// Xiva `list_reactions`: a page of up to `limit` people who reacted to or read message `ts` of
/// `chat_id`, newest first; the next page is the one before the time of the last of them
/// (`MaxTimestamp`). The answer has `UserReactions [{UserInfo, Type, Timestamp}]` and `UserReads
/// [{UserInfo, Timestamp}]`.
pub fn list_reactions(chat_id: &str, ts: u64, limit: u32, before: Option<u64>, mode: ListMode) -> Value {
    let mut v = json!({
        "RequestId": request_id(),
        "ChatId": chat_id,
        "Timestamp": ts,
        "Limit": limit,
        "Mode": mode as u32,
    });
    if let Some(before) = before {
        v["MaxTimestamp"] = json!(before);
    }
    v
}

/// Marks the chat as read up to message `ts` with number `seq_no`.
pub fn seen_marker(chat_id: &str, ts: u64, seq_no: u64) -> Value {
    json!({ "SeenMarker": { "ChatId": chat_id, "Timestamp": ts, "SeqNo": seq_no } })
}

/// Chat list, as the web client asks for it: `requestHistory({Limit: 1, ChatDataFilter: {}, MinTimestamp})`.
pub fn chat_list(min_timestamp: u64) -> Value {
    json!({ "RequestId": request_id(), "Limit": 1, "ChatDataFilter": {}, "MinTimestamp": min_timestamp })
}

/// Threads, as the web client asks for them: `requestHistory({Threads: true, Limit: 0, ChatDataFilter: {}, MinTimestamp})`.
pub fn thread_list(min_timestamp: u64) -> Value {
    json!({ "RequestId": request_id(), "Threads": true, "Limit": 0, "ChatDataFilter": {}, "MinTimestamp": min_timestamp })
}

/// New text message. `payload_id` is a client UUID that deduplicates retries.
pub fn plain_text(chat_id: &str, payload_id: &str, text: &str) -> Value {
    let mut plain = json!({
        "ChatId": chat_id,
        "PayloadId": payload_id,
        "Text": { "MessageText": text },
    });
    mention(&mut plain, text);
    json!({ "Plain": plain })
}

/// The people mentioned as `@<guid>` in `text` go into `MentionedUserIds` of `plain`, as the web
/// client sends them: Telemost notifies them, counts the mention and returns their names in
/// `MentionedUsers`. A list left from an earlier text goes when nobody is mentioned now.
pub(crate) fn mention(plain: &mut Value, text: &str) {
    let mentioned = mostik_core::markup::mentioned_ids(text);
    match plain.as_object_mut() {
        Some(o) if mentioned.is_empty() => {
            o.remove("MentionedUserIds");
        }
        Some(o) => {
            o.insert("MentionedUserIds".into(), json!(mentioned));
        }
        None => {}
    }
}

pub use mostik_core::split::{MESSAGE_LIMIT, TEXT_MAX};

/// How the members learn of a new message: the web client's `NotificationBehaviour`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Notify {
    /// As each member's settings say (`DEFAULT`, left out).
    Default,
    /// A notification without a sound (`MUTED`): the "Without sound" button of the field.
    Muted,
    /// No notification at all (`SILENT`): the later parts of a long message.
    Silent,
}

/// A new message from [`plain_text`], [`reply`] or [`gallery`] with how it notifies
/// (`NotificationBehaviour`, next to `Plain`) and marked important or not (`Plain.IsImportant`),
/// as the web client sends it.
pub fn with_options(mut msg: Value, notify: Notify, important: bool) -> Value {
    if important {
        msg["Plain"]["IsImportant"] = json!(true);
    }
    match notify {
        Notify::Default => {}
        Notify::Muted => msg["NotificationBehaviour"] = json!(3),
        Notify::Silent => msg["NotificationBehaviour"] = json!(1),
    }
    msg
}

/// Reply to message `source_ts` of chat `source_chat`, as the web client sends it: the original as
/// the only forwarded message from the same chat (a thread chat for a thread reply). A quoted
/// fragment goes into `ForwardedMessageStyles[0].Quote`.
pub fn reply(
    chat_id: &str,
    payload_id: &str,
    text: &str,
    source_chat: &str,
    source_ts: u64,
    quote: Option<&str>,
) -> Value {
    with_reply(plain_text(chat_id, payload_id, text), source_chat, source_ts, quote)
}

/// A sticker is the entire content of Plain. Telemost web 3.12.6 sends no Text or uploaded file.
pub fn sticker(chat_id: &str, payload_id: &str, sticker: &mostik_core::Sticker) -> Option<Value> {
    sticker.sendable().then(|| {
        json!({"Plain": {
            "ChatId": chat_id,
            "PayloadId": payload_id,
            "Sticker": { "Id": sticker.id, "SetId": sticker.set_id }
        }})
    })
}

/// The file name of a voice message, as the web client uploads it.
pub const VOICE_NAME: &str = "voice.ogg";

/// A voice message: the uploaded file (`file_id` from `voice_upload`, `size` bytes), its length and the
/// loudness of its bars. As the web client 3.12.6 sends one its own speech recognition did not read:
/// `WasRecognized` false and no text, so Telemost makes the text.
pub fn voice(chat_id: &str, payload_id: &str, file_id: &str, size: usize, duration_ms: u64, levels: &[u8]) -> Value {
    json!({"Plain": {
        "ChatId": chat_id,
        "PayloadId": payload_id,
        "Voice": {
            "FileInfo": file_info(file_id, VOICE_NAME, size),
            "Duration": duration_ms,
            "Waveform": waveform(levels),
            "Text": "",
            "WasRecognized": false,
            "DisableRecognition": false,
        }
    }})
}

/// `Voice.Waveform`: loudness levels 0 to 15, two to a byte, the high half first, in base64, as the
/// web client writes it (and `convert` reads it).
pub fn waveform(levels: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let bytes: Vec<u8> = levels
        .chunks(2)
        .map(|pair| (pair[0].min(15) << 4) | pair.get(1).map_or(0, |l| (*l).min(15)))
        .collect();
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, b)| n | u32::from(*b) << (16 - 8 * i));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(char::from(ABC[(n >> (18 - 6 * i) & 63) as usize]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// Attach the same reply (and optional quote) to text or a sticker.
pub fn with_reply(mut msg: Value, source_chat: &str, source_ts: u64, quote: Option<&str>) -> Value {
    msg["Plain"]["ForwardedMessageRefs"] = json!([{ "ChatId": source_chat, "Timestamp": source_ts }]);
    if let Some(q) = quote.map(str::trim).filter(|q| !q.is_empty()) {
        msg["Plain"]["ForwardedMessageStyles"] = json!([{ "Quote": q }]);
    }
    msg
}

/// Message `source_ts` of chat `source_chat` forwarded with a comment, which may be empty.
pub fn forward(chat_id: &str, payload_id: &str, source_chat: &str, source_ts: u64, text: &str) -> Value {
    let mut plain = json!({
        "ChatId": chat_id,
        "PayloadId": payload_id,
        "ForwardedMessageRefs": [{ "ChatId": source_chat, "Timestamp": source_ts }],
    });
    let text = text.trim();
    if !text.is_empty() {
        plain["Text"] = json!({ "MessageText": text });
        mention(&mut plain, text);
    }
    json!({ "Plain": plain })
}

/// Edit: the same `Plain`, but with the `Timestamp` of the original message.
pub fn edit_text(chat_id: &str, ts: u64, payload_id: &str, text: &str) -> Value {
    let mut msg = plain_text(chat_id, payload_id, text);
    msg["Plain"]["Timestamp"] = json!(ts);
    msg
}

/// Edit of a message with more than text (a gallery, a file, forwarded messages): the whole
/// original `Plain` with the new text, as the web client sends it. A `Plain` with only `Text`
/// would turn such a message into plain text and drop its images and files.
pub fn edit_whole(original: &Value, chat_id: &str, ts: u64, text: &str) -> Option<Value> {
    let mut plain = Value::Object(original.as_object()?.clone());
    plain["ChatId"] = json!(chat_id);
    plain["Timestamp"] = json!(ts);
    if let Some(gallery) = plain.get_mut("Gallery") {
        gallery.as_object_mut()?.insert("Text".into(), json!(text));
    } else {
        plain["Text"] = json!({ "MessageText": text });
    }
    mention(&mut plain, text);
    Some(json!({ "Plain": plain }))
}

/// `FileInfo` of an uploaded file: `file_id` is what the upload returned.
pub fn file_info(file_id: &str, name: &str, size: usize) -> Value {
    json!({ "Id2": file_id, "Name": name, "Size": size })
}

/// [`file_info`] of a file sent through Yandex Disk: `Source` 1, the web client's `FileSource.DISK`.
pub fn disk_file_info(file_id: &str, name: &str, size: u64) -> Value {
    json!({ "Id2": file_id, "Name": name, "Size": size, "Source": 1 })
}

/// A message of a file to chat `target` (`PayloadId` `payload`): its [`file_info`] (or
/// [`disk_file_info`]), and the `PreviewHint` of a video when known, as the web client writes it.
pub fn file_message(target: &str, payload: &str, info: Value, hint: Option<Value>) -> Value {
    let mut file = json!({ "FileInfo": info });
    if let Some(hint) = hint {
        file["PreviewHint"] = hint;
    }
    json!({ "Plain": { "ChatId": target, "PayloadId": payload, "MiscFile": file } })
}

/// Gallery item: an uploaded image of `width` × `height` pixels with its [`file_info`].
pub fn gallery_image(width: u64, height: u64, info: Value) -> Value {
    json!({ "Image": { "Width": width, "Height": height, "FileInfo": info } })
}

/// Images (from [`gallery_image`]) with a caption, as one message. `payload_id` is the one
/// the images were uploaded with. People mentioned in the caption are notified as in a text.
pub fn gallery(chat_id: &str, payload_id: &str, items: Vec<Value>, text: &str) -> Value {
    let mut plain = json!({ "ChatId": chat_id, "PayloadId": payload_id, "Gallery": { "Items": items, "Text": text } });
    mention(&mut plain, text);
    json!({ "Plain": plain })
}

/// Delete: `Plain` with only `ChatId` and `Timestamp`.
pub fn delete(chat_id: &str, ts: u64) -> Value {
    json!({ "Plain": { "ChatId": chat_id, "Timestamp": ts } })
}

/// Typing indicator.
pub fn typing(chat_id: &str) -> Value {
    json!({ "Typing": { "ChatId": chat_id } })
}

/// Tells Telemost that a call rings on this device (`NotifyRinging`), as the web client does when
/// it shows an incoming call.
pub fn notify_ringing(ringing_id: &str) -> Value {
    json!({ "MeetingCallingMessage": { "RingingId": ringing_id, "NotifyRinging": {} } })
}

/// Why the user stopped a call ringing: Telemost's `EndRingingReason`.
#[derive(Debug, Clone, Copy)]
pub enum EndRinging {
    Accepted = 0,
    Declined = 1,
}

/// Stops a call ringing on all the user's devices: accepted or declined (`EndRinging`; the
/// supported feature 0 is `END_ACTION`).
pub fn end_ringing(ringing_id: &str, reason: EndRinging) -> Value {
    json!({ "MeetingCallingMessage": { "RingingId": ringing_id,
        "EndRinging": { "Reason": reason as u8, "SupportedFeatures": [0] } } })
}

/// Parameters of `end_personal_meeting`: the user hangs up a call with a person, which ends it for
/// everyone in it. Pass the server's `meeting_id` (the full meeting link) unchanged.
pub fn end_personal_meeting(meeting_id: &str) -> Value {
    json!({ "meeting_id": meeting_id, "action": "user", "details": "" })
}

#[cfg(test)]
mod tests {
    /// A voice message as the web client sends it, its bars readable back, an odd count too.
    #[test]
    fn a_voice_message_as_the_web_client_sends_it() {
        let msg = voice("c", "p", "f1", 1234, 3456, &[15, 0, 7, 8, 1]);
        assert_eq!(
            msg,
            json!({"Plain": {"ChatId": "c", "PayloadId": "p", "Voice": {
                "FileInfo": {"Id2": "f1", "Name": "voice.ogg", "Size": 1234},
                "Duration": 3456, "Waveform": "8HgQ", "Text": "", "WasRecognized": false,
                "DisableRecognition": false
            }}})
        );
        // As the web client's encoder: [15,0,7,8,1] → bytes F0 78 10 → "8HgQ".
        assert_eq!(waveform(&[]), "");
        assert_eq!(waveform(&[1, 2]), "Eg==");
        assert_eq!(waveform(&[1, 2, 3, 4]), "EjQ=");
        assert_eq!(waveform(&[20, 20]), "/w==");
    }

    #[test]
    fn a_file_message_says_where_the_file_is_and_what_a_video_is() {
        let hint = json!({"VideoPreview": {"Width": 540, "Height": 960, "DurationMs": 30_000}});
        // Any file: its info alone.
        let plain = file_message("0/0/c", "p1", file_info("f1", "a.pdf", 10), None);
        assert_eq!(
            plain,
            json!({"Plain": {"ChatId": "0/0/c", "PayloadId": "p1",
                "MiscFile": {"FileInfo": {"Id2": "f1", "Name": "a.pdf", "Size": 10}}}})
        );
        // A video uploaded straight: the hint by its info.
        let direct = file_message("0/0/c", "p2", file_info("f2", "v.mp4", 10), Some(hint.clone()));
        assert_eq!(direct["Plain"]["MiscFile"]["PreviewHint"], hint);
        assert_eq!(direct["Plain"]["MiscFile"]["FileInfo"]["Id2"], "f2");
        assert!(direct["Plain"]["MiscFile"]["FileInfo"].get("Source").is_none());
        // Through Yandex Disk, also when a try before put it there already: its Disk id, `Source` 1.
        let disk = file_message(
            "0/0/c",
            "p3",
            disk_file_info("disk/f3", "v.mp4", 60),
            Some(hint.clone()),
        );
        assert_eq!(
            disk["Plain"]["MiscFile"],
            json!({"FileInfo": {"Id2": "disk/f3", "Name": "v.mp4", "Size": 60, "Source": 1}, "PreviewHint": hint})
        );
    }

    use super::*;

    #[test]
    fn hanging_up_sends_the_server_meeting_id_unchanged() {
        for id in ["https://telemost.360.yandex.ru/j/42", "42"] {
            assert_eq!(
                end_personal_meeting(id),
                json!({ "meeting_id": id, "action": "user", "details": "" })
            );
        }
    }

    #[test]
    fn list_reactions_pages_back_from_the_last_one() {
        let first = list_reactions("0/0/c", 5, 50, None, ListMode::Reads);
        assert_eq!(
            (first["ChatId"].clone(), first["Timestamp"].clone()),
            (json!("0/0/c"), json!(5))
        );
        assert_eq!((first["Limit"].clone(), first["Mode"].clone()), (json!(50), json!(1)));
        assert!(first.get("MaxTimestamp").is_none() && first["RequestId"].is_string());
        let next = list_reactions("0/0/c", 5, 50, Some(77), ListMode::Reactions);
        assert_eq!(
            (next["MaxTimestamp"].clone(), next["Mode"].clone()),
            (json!(77), json!(0))
        );
    }

    /// As the web client sends them: `NotificationBehaviour` next to `Plain`, `IsImportant` in it.
    #[test]
    fn options_go_where_the_web_client_puts_them() {
        let plain = || plain_text("c1", "p1", "hi");
        assert_eq!(with_options(plain(), Notify::Default, false), plain());
        let muted = with_options(plain(), Notify::Muted, true);
        assert_eq!(muted["NotificationBehaviour"], 3);
        assert_eq!(muted["Plain"]["IsImportant"], true);
        assert_eq!(muted["Plain"]["Text"]["MessageText"], "hi");
        let silent = with_options(gallery("c1", "p1", vec![], "x"), Notify::Silent, false);
        assert_eq!(silent["NotificationBehaviour"], 1);
        assert!(silent["Plain"].get("IsImportant").is_none());
    }

    #[test]
    fn ringing_answers_carry_the_ringing_id() {
        assert_eq!(
            end_ringing("r1", EndRinging::Declined),
            json!({"MeetingCallingMessage": {"RingingId": "r1",
                "EndRinging": {"Reason": 1, "SupportedFeatures": [0]}}})
        );
        assert_eq!(
            end_ringing("r1", EndRinging::Accepted)["MeetingCallingMessage"]["EndRinging"]["Reason"],
            0
        );
        assert_eq!(
            notify_ringing("r1"),
            json!({"MeetingCallingMessage": {"RingingId": "r1", "NotifyRinging": {}}})
        );
    }

    #[test]
    fn history_page_omits_empty_fields() {
        let mut req = HistoryRequest::page("0/0/abc", 50, Some(1_700_000_000_000_000));
        req.request_id = "r".into();
        assert_eq!(
            serde_json::to_value(&req).unwrap(),
            json!({"RequestId": "r", "ChatId": "0/0/abc", "Limit": 50, "MaxTimestamp": 1_700_000_000_000_000u64, "Offset": 0})
        );
    }

    #[test]
    fn page_after_ends_limit_messages_past_the_time() {
        let mut req = HistoryRequest::page_after("0/0/abc", 40, 1_700_000_000_000_000);
        req.request_id = "r".into();
        assert_eq!(
            serde_json::to_value(&req).unwrap(),
            json!({"RequestId": "r", "ChatId": "0/0/abc", "Limit": 41, "MaxTimestamp": 1_700_000_000_000_001u64, "Offset": 40})
        );
        // The very beginning: nothing at or before 0.
        assert_eq!(HistoryRequest::page_after("c", 40, 0).max_timestamp, Some(1));
    }

    #[test]
    fn plain_edit_delete_shapes() {
        let id = "aaaa0001-0000-4000-8000-000000000001";
        let text = format!("@{id} hello");
        let send = plain_text("c", "p", &text);
        assert_eq!(
            send,
            json!({"Plain": {"ChatId": "c", "PayloadId": "p", "Text": {"MessageText": text}, "MentionedUserIds": [id]}})
        );
        let edit = edit_text("c", 42, "p", "edited");
        assert_eq!(edit["Plain"]["Timestamp"], 42);
        assert!(edit["Plain"].get("MentionedUserIds").is_none());
        assert_eq!(edit_text("c", 42, "p", &text)["Plain"]["MentionedUserIds"], json!([id]));
        assert_eq!(delete("c", 42), json!({"Plain": {"ChatId": "c", "Timestamp": 42}}));
    }

    /// A mention in a picture's caption notifies as in a text: the official client counts it by
    /// `MentionedUserIds`, not by the text.
    #[test]
    fn a_gallery_caption_names_the_people_it_mentions() {
        let id = "aaaa0001-0000-4000-8000-000000000001";
        let item = gallery_image(1, 1, file_info("f", "a.png", 1));
        let sent = gallery("c", "p", vec![item.clone()], &format!("look @{id}"));
        assert_eq!(sent["Plain"]["MentionedUserIds"], json!([id]));
        assert_eq!(sent["Plain"]["Gallery"]["Text"], json!(format!("look @{id}")));
        assert!(
            gallery("c", "p", vec![item], "look")["Plain"]
                .get("MentionedUserIds")
                .is_none()
        );
        // So does the comment of a forward.
        let fwd = forward("c", "p", "src", 7, &format!(" fyi @{id} "));
        assert_eq!(
            fwd,
            json!({"Plain": {"ChatId": "c", "PayloadId": "p",
                "ForwardedMessageRefs": [{"ChatId": "src", "Timestamp": 7}],
                "Text": {"MessageText": format!("fyi @{id}")}, "MentionedUserIds": [id]}})
        );
        assert!(forward("c", "p", "src", 7, " ")["Plain"].get("Text").is_none());
    }

    #[test]
    fn reply_and_quote_shapes() {
        assert_eq!(
            reply("c", "p", "sure", "c", 42, None),
            json!({"Plain": {"ChatId": "c", "PayloadId": "p", "Text": {"MessageText": "sure"},
                "ForwardedMessageRefs": [{"ChatId": "c", "Timestamp": 42}]}})
        );
        assert_eq!(
            reply("c", "p", "sure", "c", 42, Some("  ")),
            reply("c", "p", "sure", "c", 42, None)
        );
        let quote = reply("100/0/u_1", "p", "why?", "100/0/u_1", 42, Some(" this **part** "));
        assert_eq!(
            quote["Plain"]["ForwardedMessageStyles"],
            json!([{"Quote": "this **part**"}])
        );
        assert_eq!(quote["Plain"]["ForwardedMessageRefs"][0]["ChatId"], "100/0/u_1");
        // Editing a reply resends the whole message: the reference and the quote stay.
        let edit = edit_whole(&quote["Plain"], "100/0/u_1", 7, "edited").unwrap();
        assert_eq!(
            edit["Plain"]["ForwardedMessageStyles"],
            quote["Plain"]["ForwardedMessageStyles"]
        );
        assert_eq!(
            edit["Plain"]["ForwardedMessageRefs"],
            quote["Plain"]["ForwardedMessageRefs"]
        );
    }

    #[test]
    fn whole_edit_refuses_malformed_messages() {
        for invalid in [json!("x"), json!(1), json!([]), Value::Null] {
            assert!(edit_whole(&invalid, "c", 1, "new").is_none());
            assert!(edit_whole(&json!({"Gallery": invalid}), "c", 1, "new").is_none());
        }
    }

    #[test]
    fn whole_edit_keeps_the_gallery_and_the_files() {
        let items =
            json!([{"Image": {"FileInfo": {"Id2": "file/x", "Name": "a.png", "Size": 3}, "Width": 1, "Height": 1}}]);
        let image = gallery_image(1, 1, file_info("file/x", "a.png", 3));
        assert_eq!(json!([image]), items);
        assert_eq!(
            gallery("c", "p", vec![image], "old")["Plain"],
            json!({"ChatId": "c", "PayloadId": "p", "Gallery": {"Items": items, "Text": "old"}})
        );
        let gallery = json!({"ChatId": "c", "PayloadId": "p", "Gallery": {"Items": items, "Text": "old"},
            "MentionedUserIds": ["gone"]});
        let edit = edit_whole(&gallery, "c", 42, "new").unwrap();
        assert_eq!(
            edit,
            json!({"Plain": {"ChatId": "c", "PayloadId": "p", "Timestamp": 42, "Gallery": {"Items": items, "Text": "new"}}})
        );
        let id = "aaaa0001-0000-4000-8000-000000000001";
        let forward = json!({"ChatId": "c", "ForwardedMessages": [{"x": 1}], "Text": {"MessageText": "old"}});
        let edit = edit_whole(&forward, "c", 7, &format!("@{id}")).unwrap();
        assert_eq!(edit["Plain"]["ForwardedMessages"], json!([{"x": 1}]));
        assert_eq!(edit["Plain"]["Text"]["MessageText"], format!("@{id}"));
        assert_eq!(edit["Plain"]["MentionedUserIds"], json!([id]));
    }

    #[test]
    fn write_actions_shapes() {
        assert_eq!(reaction("c", 5, 100102, true)["Reaction"]["Action"], 2);
        assert_eq!(reaction("c", 5, 100102, false)["Reaction"]["Action"], 1);
        assert_eq!(importance("c", 5, false)["UpdateFields"]["ImportanceFlag"], 2);
        assert_eq!(
            seen_marker("c", 5, 9),
            json!({"SeenMarker": {"ChatId": "c", "Timestamp": 5, "SeqNo": 9}})
        );
        assert_eq!(chat_list(0)["ChatDataFilter"], json!({}));
        let push = PushRequest::new("s", "UA", typing("c")).with_origin(Some("123"));
        assert_eq!(push.meta, Some(json!({"Origin": 123})));
        assert_eq!(
            PushRequest::new("s", "UA", typing("c")).with_origin(Some("abc")).meta,
            None
        );
    }

    #[test]
    fn push_request_wraps_message() {
        let mut req = PushRequest::new("sub", "UA", typing("c"));
        req.request_id = "r".into();
        assert_eq!(
            serde_json::to_value(&req).unwrap(),
            json!({"RequestId": "r", "ClientTransportId": {"XivaSubscriptionId": "sub"}, "UserAgent": "UA", "ClientMessage": {"Typing": {"ChatId": "c"}}})
        );
    }
}
