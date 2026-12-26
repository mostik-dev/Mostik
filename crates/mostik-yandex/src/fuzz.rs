//! Property tests of the parsers of what the server sends: any bytes as a frame, and answers of the
//! known shapes with parts of them replaced, moved or taken out. The seed is fixed, so a run repeats
//! and CI does not fail by chance; more or other cases:
//! `PROPTEST_CASES=100000 PROPTEST_RNG_SEED=7 cargo test -p mostik-yandex fuzz`.

use mostik_core::mock::HOSTILE_TEXT;
use mostik_core::{Snapshot, User, UserId, is_hidden_control};
use proptest::prelude::*;
use proptest::sample::Index;
use proptest::test_runner::RngSeed;
use serde_json::{Value, json};

use crate::convert::{self, MAX_SAFE_INTEGER};
use crate::xiva::{self, Frame, Meta, PROTOBUF_VERSION, PROTOCOL_VERSION};
use crate::{diag, media, scheduled, session};

pub(crate) fn config() -> ProptestConfig {
    let env = ProptestConfig::default();
    ProptestConfig {
        rng_seed: match env.rng_seed {
            RngSeed::Random => RngSeed::Fixed(1),
            set => set,
        },
        failure_persistence: None,
        ..env
    }
}

pub(crate) fn hostile() -> impl Strategy<Value = String> {
    let piece = prop_oneof![
        3 => prop::sample::select(HOSTILE_TEXT).prop_map(str::to_owned),
        1 => any::<String>(),
    ];
    prop::collection::vec(piece, 0..4).prop_map(|pieces| pieces.concat())
}

const ME: &str = "01234567-89ab-cdef-0123-456789abcdef";
const ADA: &str = "11234567-89ab-cdef-0123-456789abcdef";
const GROUP: &str = "0/0/21234567-89ab-cdef-0123-456789abcdef";
const THREAD: &str = "100/0/21234567-89ab-cdef-0123-456789abcdef_1700000000000001";

/// A message with every part the parsers read.
fn message() -> Value {
    let user = json!({"Guid": ADA, "DisplayName": "Ada", "AvatarId": "a/b", "IsRobot": false});
    let file = json!({"Id2": "file/1", "Id": "1", "Name": "a.png", "Size": 10});
    let plain = json!({
        "ChatId": THREAD, "Timestamp": 1_700_000_000_000_002u64, "PayloadId": "p", "IsImportant": true,
        "Text": {"MessageText": "hello"},
        "Gallery": {"Text": "caption", "Items": [{"Image": {"FileInfo": file, "Width": 1, "Height": 2}}]},
        "Image": {"FileInfo": file, "Width": 1, "Height": 2},
        "MiscFile": {"FileInfo": file, "PreviewHint": {"VideoPreview": {"Width": 1, "Height": 2, "DurationMs": "3"}}},
        "Voice": {"FileInfo": file, "Duration": 5, "Waveform": "AAEC", "Text": "words", "WasRecognized": true},
        "ForwardedMessageStyles": [{"Quote": "quote"}],
    });
    json!({
        "ServerMessageInfo": {"Timestamp": 1_700_000_000_000_002u64, "SeqNo": 3, "Version": 2, "From": user,
                              "Deleted": false, "ThreadState": {"LastSeqNo": 2, "LastTsMcs": 5}},
        "ClientMessage": {"Plain": plain, "NotificationBehaviour": 3},
        "ForwardedMessages": [{"Payload": plain, "ServerMessageInfo": {"Timestamp": 1, "From": user}}],
        "MentionedUsers": [user],
        "Reactions": [{"Type": 100_102, "Count": 2}],
        "RecentUserReactions": [{"Type": 100_102, "UserInfo": user}],
        "ShowReadsCount": true, "ReadsCount": 2, "SeenByPartnerMcs": 4,
        "RecentUserReads": [{"UserInfo": user}],
    })
}

/// Pushes and answers of the shapes the parsers know.
fn samples() -> Vec<Value> {
    let push = |client: Value| {
        json!({"ServerMessage": {"ClientMessage": client,
            "ServerMessageInfo": {"Timestamp": 5, "From": {"Guid": ADA, "DisplayName": "Ada"}}}})
    };
    let note = |kind: &str, what: Value| {
        let mut note = json!({"SystemMessage": {"ChatId": GROUP}});
        note["SystemMessage"][kind] = what;
        push(note)
    };
    let call = json!({"MeetingId": "123", "DurationSeconds": 5, "Reason": 1});
    let users = json!([{"Guid": ADA, "DisplayName": "Ada"}]);
    let info = json!({"chat_id": GROUP, "name": "dev", "description": "d", "public": true, "members_count": 3,
        "organization_ids": [1], "invite_hash": "h", "role": "admin", "role_version": 1,
        "rights": ["read", "write", "join"], "chat_member": {"role": "admin", "rights": ["read"], "version": 2}});
    let person = json!({"guid": ADA, "display_name": "Ada", "email": "a@example.org", "role": "admin", "nickname": "ada",
        "avatar_id": "a", "employee_info": {"position": "p", "department": {"name": "d"}},
        "employees_info": [{"organization_name": "o"}]});
    let folders = json!({"1": {"custom_folders": [{"id": "f", "name": "F", "included_chat_ids": [GROUP],
        "included_type_ids": [], "pinned_chat_ids": [GROUP]}], "main_folder": {}}});
    let chat = |id: &str| {
        json!({"ChatId": id, "PartnerInfo": {"Guid": ADA, "DisplayName": "Ada"},
            "ChatInfo": {"Name": "dev", "Description": "d", "IsPublic": true, "MemberCount": 3, "OrganizationIds": [1]},
            "LastSeqNo": 10, "LastSeenByMeSeqNo": 7, "LastSeenByMeTsMcs": 4, "LastSeenTsMcs": 4, "LastTsMcs": 5,
            "Muted": true, "MentionTsMcs": [1], "MyRole": {"Role": 2, "Rights": 7, "Version": 1},
            "PinnedMessageInfo": {"PinnedMessageTs": 3},
            "Counters": {"TotalMessageCount": 9, "HiddenMessageCount": 1},
            "ThreadParentMessage": message(), "Messages": [{"ServerMessage": message()}]})
    };
    let status = json!({"Availability": 2, "Duration": 60, "CustomStatus": {"Emoji": "📞", "Text": "In meeting",
        "IconName": "telemost", "Localizations": {"en": "In meeting"}}});
    let planned = json!({"id": 1, "status": "SCHEDULED", "send_at": 1_800_000_000_000u64,
        "message_payload": message(), "client_view": message()});
    vec![
        json!({"ServerMessage": message()}),
        json!({"Chats": [chat(GROUP), chat(THREAD), chat(&format!("{ME}_{ADA}")), chat(&format!("{ME}_{ME}"))]}),
        push(json!({"Typing": {"ChatId": GROUP}})),
        push(json!({"Heartbeat": {}})),
        push(json!({"UserStatus": status})),
        push(json!({"Reaction": {"ChatId": THREAD, "Timestamp": 3}})),
        push(json!({"SeenMarker": {"ChatId": THREAD, "Timestamp": 3, "SeqNo": 2}})),
        note("ChatInfoDiff", json!({"PinnedMessageTimestamps": [3]})),
        note("ChatCreatedInfo", json!({"InitialInfo": {"Name": "dev"}})),
        note(
            "ParticipantsChangedDiff",
            json!({"AddedUsers": users, "RemovedUsers": users}),
        ),
        note("UserAction", json!(1)),
        note("MeetingStartedMessage", call.clone()),
        note("PersonalMeetingEndedMessage", call),
        push(
            json!({"MeetingCallingMessage": {"RingingId": "r", "IncomingCall": {"MeetingInfo":
            {"ChatId": GROUP, "MeetingId": "123", "CreateTimestamp": 5}}}}),
        ),
        push(json!({"MeetingCallingMessage": {"RingingId": "r", "RingingEnded": {}}})),
        json!({"CurrentTime": 9, "LastMessage": {"ServerMessageInfo": {"Timestamp": 1}},
            "LastMessages": [{"ServerMessageInfo": {"Timestamp": 1, "From": {"Guid": ME}},
                              "ClientMessage": {"UserStatus": status}}]}),
        json!({"UserReads": [{"UserInfo": users[0], "Timestamp": 1}],
            "UserReactions": [{"UserInfo": users[0], "Type": 1, "Timestamp": 1}]}),
        json!({"data": {"users": [person], "chats": [info],
            "messages": {"items": [{"data": message()}]},
            "code": "chat_limit_exceeded", "limit": 5, "limits": {"chat": {"used": 1, "limit": 2}, "user": {"used": 1}},
            "next_send_at": 1, "has_failed": false, "items": [planned],
            "buckets": [{"bucket_name": "folders", "bucket_value": folders},
                        {"bucket_name": "status", "bucket_value": {"mute_mode": 1, "mute_deadline": 5}},
                        {"bucket_name": "chat_mutings", "bucket_value": {GROUP: {"mute": true, "mute_mentions": true}}},
                        {"bucket_name": "pinned_chats", "bucket_value": {"pinned_chats": [GROUP]}}]}}),
    ]
}

/// The contents of `StateSync` pushes, which come in base64.
fn syncs() -> Vec<Value> {
    let bucket =
        |name: &str, value: Value| json!({"type": "user_bucket", "data": {"bucket_name": name, "bucket_value": value}});
    let chat = |kind: &str| {
        json!({"type": kind, "data": {"chat_id": GROUP, "thread_id": THREAD, "chat": {"chat_id": GROUP}, "name": "n",
            "description": "d", "members_count": 3, "chat_member": {"role": "admin", "rights": ["read"], "version": 1}}})
    };
    vec![
        chat("you_added"),
        chat("you_removed"),
        chat("chat_info_changed"),
        chat("roles_changed"),
        chat("you_added_to_thread"),
        chat("you_removed_from_thread"),
        chat("members_changed_v2"),
        json!({"type": "meeting_updated", "data": {"chat_id": GROUP, "meeting_id": "1", "create_timestamp": 5,
            "participants_count": 2, "status": 2, "version": 9}}),
        bucket(
            "folders",
            json!({"1": {"custom_folders": [{"id": "f", "name": "F", "included_chat_ids": [GROUP]}]}}),
        ),
        bucket("pinned_chats", json!({"pinned_chats": [GROUP]})),
        bucket("chat_mutings", json!({GROUP: {"mute": true, "mute_mentions": false}})),
        bucket("status", json!({"mute_mode": 1, "mute_deadline": 5})),
    ]
}

/// Any JSON, small, with the numbers and strings most likely to break something.
fn junk() -> impl Strategy<Value = Value> {
    let leaf = prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::from),
        any::<u64>().prop_map(Value::from),
        any::<i64>().prop_map(Value::from),
        any::<f64>().prop_map(Value::from),
        prop::sample::select(vec![0, 1, MAX_SAFE_INTEGER, MAX_SAFE_INTEGER + 1, u64::MAX]).prop_map(Value::from),
        prop::sample::select(vec![
            "",
            "/",
            "_",
            "0/0/",
            "1/x",
            "_5",
            "100/0/x_",
            "18446744073709551616",
            "../..",
            "="
        ])
        .prop_map(Value::from),
        prop::sample::select(vec![ME, ADA, GROUP, THREAD]).prop_map(Value::from),
        hostile().prop_map(Value::from),
    ];
    leaf.prop_recursive(3, 12, 4, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..4).prop_map(Value::from),
            prop::collection::vec((hostile(), inner), 0..4).prop_map(|items| items.into_iter().collect()),
        ]
    })
}

/// What is done to a part of a sample.
#[derive(Debug, Clone)]
enum Change {
    Replace(Value),
    Remove,
    /// Another part of the same sample in its place.
    Copy(Index),
}

fn pointers(v: &Value, at: &str, out: &mut Vec<String>) {
    out.push(at.to_owned());
    match v {
        Value::Array(items) => items
            .iter()
            .enumerate()
            .for_each(|(i, v)| pointers(v, &format!("{at}/{i}"), out)),
        Value::Object(items) => items.iter().for_each(|(k, v)| {
            pointers(v, &format!("{at}/{}", k.replace('~', "~0").replace('/', "~1")), out);
        }),
        _ => {}
    }
}

/// `samples`, each with a few parts changed.
fn changed(samples: Vec<Value>) -> impl Strategy<Value = Value> {
    let change = prop_oneof![
        3 => junk().prop_map(Change::Replace),
        1 => Just(Change::Remove),
        1 => any::<Index>().prop_map(Change::Copy),
    ];
    let changes = prop::collection::vec((any::<Index>(), change), 0..6);
    (prop::sample::select(samples), changes).prop_map(|(mut value, changes)| {
        for (at, change) in changes {
            let mut places = Vec::new();
            pointers(&value, "", &mut places);
            let place = at.get(&places);
            match change {
                Change::Replace(with) => *value.pointer_mut(place).expect("a part") = with,
                Change::Copy(from) => {
                    let with = value.pointer(from.get(&places).as_str()).expect("a part").clone();
                    *value.pointer_mut(place).expect("a part") = with;
                }
                Change::Remove => {
                    let Some((parent, key)) = place.rsplit_once('/') else {
                        continue;
                    };
                    match value.pointer_mut(parent).expect("a parent") {
                        Value::Array(items) => drop(items.remove(key.parse().expect("a place"))),
                        Value::Object(items) => drop(items.remove(&key.replace("~1", "/").replace("~0", "~"))),
                        _ => {}
                    }
                }
            }
        }
        value
    })
}

/// The UI reads numbers as JavaScript does: one past what that holds exactly would fail the whole
/// object it is in.
fn assert_the_ui_can_read(v: &impl serde::Serialize) {
    fn walk(v: &Value) {
        match v {
            Value::Number(n) => assert!(n.as_u64().is_none_or(|n| n <= MAX_SAFE_INTEGER), "{n}"),
            Value::Array(items) => items.iter().for_each(walk),
            Value::Object(items) => items.values().for_each(walk),
            _ => {}
        }
    }
    walk(&serde_json::to_value(v).expect("what the UI is sent"));
}

/// Every parser of an answer or a push on `v`, whichever of them it is for.
fn read_all(v: &Value) {
    let me = UserId(ME.to_owned());
    for me in [Some(&me), None] {
        assert_the_ui_can_read(&convert::from_push(v, me));
        let (messages, users) = convert::search_messages(v, me);
        for attachment in messages.iter().flat_map(|m| &m.attachments) {
            assert!(!attachment.name.chars().any(is_hidden_control), "{:?}", attachment.name);
        }
        assert_the_ui_can_read(&(messages, users));
        assert_the_ui_can_read(&convert::followed_threads(v, me));
        let history = convert::from_history(v, me);
        let mut snapshot: Snapshot =
            convert::snapshot(User::named(UserId(ME.to_owned()), "Me"), String::new(), history);
        convert::apply_buckets(&mut snapshot, v);
        assert_the_ui_can_read(&snapshot);
    }
    convert::ringing(v);
    convert::audience(v);
    convert::record_times(v);
    convert::oldest_record(v);
    convert::is_thread_record(v, THREAD);
    convert::unnamed_change(v);
    convert::pinned_in(v, GROUP);
    convert::deleted_records(v);
    convert::thread_total(v);
    convert::own_user_status(v, &me);
    assert_the_ui_can_read(&convert::statuses_from_subscribe(v));
    convert::heartbeat_ago_ms(v);
    convert::own_guid(v);
    convert::visibility(v, &Default::default());
    assert_the_ui_can_read(&convert::members(v));
    for info in convert::search_items(v, "messages")
        .chain(v.pointer("/data/chats/0"))
        .chain([v])
    {
        assert_the_ui_can_read(&convert::chat_from_info(info, Some(&me)));
        convert::info_has_right(info, "join");
        convert::info_in_chat(info);
        convert::info_role(info);
        convert::profile(info);
    }
    let mut folders = convert::bucket(v, "folders").map_or(Value::Null, |b| b["bucket_value"].clone());
    let read = convert::chat_folders(&folders);
    convert::put_chat_folders(&mut folders, "1", &read);
    if let Some(list) = scheduled::parse_list(v) {
        assert_the_ui_can_read(&list);
        for item in &list {
            scheduled::by_id(&item.id).expect("the id of an item can be sent back");
            scheduled::find_item(v, &item.id)
                .and_then(scheduled::item_payload)
                .map(|p| scheduled::with_text(p, "x"));
        }
    }
    scheduled::find_sent(v, "p");
    scheduled::parse_hint(v);
    scheduled::full(v);
    diag::shape(v);
}

/// A video file in memory.
struct InMemory(Vec<u8>);

impl media::ReadAt for InMemory {
    async fn read_at(&self, at: u64, len: usize) -> Option<Vec<u8>> {
        let at = usize::try_from(at).ok()?;
        self.0.get(at..at.checked_add(len)?).map(<[u8]>::to_vec)
    }
}

/// Boxes of an MP4 file, one in another, whose sizes may be wrong.
fn boxes() -> impl Strategy<Value = Vec<u8>> {
    let kind = prop::sample::select(vec![b"moov", b"mvhd", b"trak", b"mdia", b"hdlr", b"tkhd", b"ftyp"]);
    let size = prop_oneof![8 => Just(None), 1 => prop::sample::select(vec![0, 1, 7, 8, u32::MAX]).prop_map(Some)];
    let body = prop_oneof![
        prop::collection::vec(any::<u8>(), 0..100),
        prop::collection::vec(prop::sample::select(vec![0u8, 1, 255]), 90..100),
        Just(b"\0\0\0\0\0\0\0\0vide\0\0\0\0".to_vec()),
    ];
    let one = |kind: &[u8; 4], size: Option<u32>, body: Vec<u8>| {
        let size = size.unwrap_or(body.len() as u32 + 8);
        [&size.to_be_bytes()[..], kind, &body].concat()
    };
    body.prop_recursive(4, 24, 6, move |inner| {
        prop::collection::vec((kind.clone(), size.clone(), inner), 1..6)
            .prop_map(move |items| items.into_iter().flat_map(|(k, s, b)| one(k, s, b)).collect())
    })
}

proptest! {
    #![proptest_config(config())]

    #[test]
    fn answers_and_pushes_of_any_shape_are_read(v in changed(samples())) {
        read_all(&v);
    }

    #[test]
    fn synced_changes_of_any_shape_are_read(v in changed(syncs())) {
        read_all(&convert::tests::sync_push(v));
    }

    #[test]
    fn any_json_is_read(v in junk()) {
        read_all(&v);
    }

    #[test]
    fn any_bytes_are_a_frame_or_an_error(bytes in prop::collection::vec(any::<u8>(), 0..200)) {
        let _ = xiva::decode(&bytes);
        xiva::rpc_seq(&bytes);
        diag::hex_sample(&bytes);
    }

    /// A frame broken in one place or cut short; the body of a protobuf one is never read.
    #[test]
    fn broken_frames_are_read_or_refused(
        v in changed(samples()),
        protobuf in any::<bool>(),
        broken in prop::option::of((any::<Index>(), any::<u8>())),
        end in prop::option::of(any::<Index>()),
    ) {
        let version = if protobuf { PROTOBUF_VERSION } else { PROTOCOL_VERSION };
        let mut frame = xiva::encode_push(Meta { version, ..Meta::REQUEST }, v.to_string().as_bytes());
        if let Some((at, byte)) = broken {
            let at = at.index(frame.len());
            frame[at] = byte;
        }
        if let Some(end) = end {
            frame.truncate(end.index(frame.len()));
        }
        xiva::rpc_seq(&frame);
        if let Ok(Frame::Push { body, .. } | Frame::Rpc { body, .. }) = xiva::decode(&frame) {
            convert::from_push(&body, None);
        }
    }

    /// A whole header with anything after it: a reply that cannot be read still says which request it
    /// answers, a push in protobuf is skipped.
    #[test]
    fn any_body_comes_after_a_good_header(
        body in prop_oneof![
            prop::collection::vec(any::<u8>(), 0..200),
            hostile().prop_map(String::into_bytes),
            (changed(samples()), any::<Index>()).prop_map(|(v, end)| {
                let mut json = v.to_string().into_bytes();
                json.truncate(end.index(json.len() + 1));
                json
            }),
        ],
        seq in any::<u64>(),
        method in hostile(),
        (aux, reserved) in any::<(u32, u32)>(),
    ) {
        let meta = Meta { version: PROTOCOL_VERSION, aux, reserved };
        let json = if body.is_empty() { Some(Value::Null) } else { serde_json::from_slice(&body).ok() };

        let reply = xiva::encode_reply(seq, &method, meta, &body);
        prop_assert_eq!(xiva::rpc_seq(&reply), Some(seq));
        let read = xiva::decode(&reply).ok();
        prop_assert_eq!(read, json.clone().map(|body| Frame::Rpc { seq, method, meta, body }));

        let push = xiva::encode_push(meta, &body);
        prop_assert_eq!(xiva::rpc_seq(&push), None);
        match xiva::decode(&push) {
            Ok(Frame::Push { body, .. }) => {
                convert::from_push(&body, None);
                prop_assert_eq!(Some(body), json);
            }
            other => prop_assert!(other.is_err() && json.is_none(), "{other:?}"),
        }

        let twin = xiva::encode_push(Meta { version: PROTOBUF_VERSION, ..meta }, &body);
        prop_assert_eq!(xiva::decode(&twin).ok(), Some(Frame::ProtobufTwin { event: "delivery".into() }));
    }

    #[test]
    fn the_headers_of_any_file_are_read(bytes in boxes()) {
        let size = bytes.len() as u64;
        let runtime = tokio::runtime::Builder::new_current_thread().build().expect("runtime");
        if let Some(meta) = runtime.block_on(media::video_meta(&InMemory(bytes), size)) {
            prop_assert!(meta.duration_ms.is_none_or(|ms| ms <= MAX_SAFE_INTEGER));
            meta.preview_hint();
        }
    }

    #[test]
    fn any_cookie_is_kept_for_its_hosts_only(header in hostile(), domain in hostile()) {
        let mut jar = session::CookieJar::default();
        for header in [header.clone(), format!("a={header}; Domain={domain}; Path=/; Max-Age=9")] {
            jar.set_cookie("telemost.yandex.ru", "/x/y", &header);
        }
        prop_assert!(jar.for_request("evil.example", "/x/y").is_empty());
        jar.header_for("telemost.yandex.ru", "/x/y");
    }
}

/// Nested deeper than any stack holds: refused, not read.
#[test]
fn a_frame_nested_without_end_is_refused() {
    let deep = [vec![xiva::FRAME_PUSH], vec![0x91; 1 << 20]].concat();
    assert!(xiva::decode(&deep).is_err());
    let body = "[".repeat(1 << 20);
    assert!(xiva::decode(&xiva::encode_push(Meta::REQUEST, body.as_bytes())).is_err());
}
