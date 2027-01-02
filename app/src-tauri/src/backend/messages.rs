//! History pages and what is done to messages: sending, editing, deleting, reactions, read
//! markers, pins and forwarding.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use mostik_core::{ChatId, Message, Timestamp};
use mostik_ipc::cmd::{
    self, Args, ChatArgs, EditArgs, ForwardArgs, HistoryArgs, ImportantArgs, MsgArgs, Out, PinArgs, ReactionArgs,
    ReadArgs, SendArgs, UnreadArgs,
};
use mostik_ipc::{Audience, HistoryPage, Reacted, Seen, Sent, SentText, Unsent};
use mostik_yandex::convert::{self, LiveEvent};
use mostik_yandex::diag::id_pattern;
use mostik_yandex::web::WebClient;
use mostik_yandex::wire::{self, HistoryRequest, request_id};
use mostik_yandex::xiva_client::XivaError;
use serde_json::{Value, json};
use tauri::AppHandle;

use super::calls::note_calls;
use super::events::unnamed_mentions;
use super::files::prefetch_previews;
use super::{
    AppState, Live, emit_live, fill_profiles, live, not_returned, note_files, push, sending_options, target_chat,
};

/// History page sizes. A page of 50 takes the server 0.5–1.5 s in a busy channel and 20 about
/// 0.1–0.3 s, so a chat opens with a short page; older pages and threads take more at once.
const FIRST_PAGE: u32 = 20;
const OLDER_PAGE: u32 = 40;
const THREAD_PAGE: u32 = 50;
/// Seconds a history page may take: twice that with the repeat, about what one wait used to be.
pub(super) const HISTORY_TIMEOUT_S: u64 = 12;

/// History page: the latest messages before `before` (exclusive), or with `after` the first ones
/// after it. The page comes back at once; directory profiles of its new authors follow as
/// [`LiveEvent::Users`], those of a spare page come with it.
#[tauri::command]
pub async fn history(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    args: Args<cmd::History>,
) -> Result<Out<cmd::History>, String> {
    let HistoryArgs {
        chat_id: ChatId(chat_id),
        before,
        after,
        thread,
        limit,
        spare,
    } = args;
    // What can wait waits while Telemost wants fewer requests, whoever it refused.
    if spare && let Some(left) = WebClient::throttled() {
        return Err(held_back(left));
    }
    let session = state.session.current();
    let live = live(&state).await?;
    let target = target_chat(&chat_id, thread)?;
    let span = after.map_or(Span::Before(before), Span::After);
    let page = match (thread, span) {
        (Some(_), _) => THREAD_PAGE,
        (None, Span::Before(None)) => FIRST_PAGE,
        (None, _) => OLDER_PAGE,
    };
    // A smaller page when asked, never a larger one.
    let limit = limit.map_or(page, |l| l.clamp(1, page));
    let started = std::time::Instant::now();
    let (live, body) = if spare {
        spare_page(&state, live, &target, limit, span, session).await?
    } else {
        history_page(&state, live, &target, limit, span).await?
    };
    if thread.is_some() {
        check_thread_page(&body, &target)?;
    }
    // One message looked for (see `HistoryArgs::limit`): an answer with an error does not say it is
    // gone.
    if limit == 1 && convert::reports_error(&body) {
        return Err(not_returned("the message", &body));
    }
    if thread.is_none() {
        check_chat_page(&body)?;
    }
    let times = convert::record_times(&body);
    let raw = body
        .pointer("/Chats/0/Messages")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    let mut data = convert::from_history(&body, Some(&live.me));
    if thread.is_some() {
        // Not Telemost's notes in the thread's chat: they are no replies.
        data.messages.retain(|m| m.thread_parent == thread);
    }
    let mut users = data.users;
    if spare {
        authors_only(&mut users, &data.messages);
    } else {
        users.extend(unnamed_mentions(&data.messages, &users));
    }
    let mut unknown = Vec::new();
    if let Ok(mut sh) = live.shared.lock() {
        if span == Span::Before(None) && thread.is_none() {
            for (chat, at) in data.last {
                sh.advance_last(chat, at);
            }
        }
        unknown = page_people(&mut users, &sh.names);
        // Recorded right away, so the next page does not ask the directory for the same people. Not
        // from a spare page: the UI may not take it, and the people would come with no page after.
        if !spare {
            sh.learn_names(&unknown);
        }
    }
    eprintln!(
        "history {}: {} of {limit} records, {} messages, {} new authors, {} ms",
        id_pattern(&chat_id),
        raw,
        data.messages.len(),
        unknown.len(),
        started.elapsed().as_millis()
    );
    if spare {
        fill_spare(&state, &live, session, &unknown, &mut users).await;
    } else if !unknown.is_empty() {
        let mut profiles = unknown;
        let live = live.clone();
        tauri::async_runtime::spawn(async move {
            fill_profiles(&live.web, &mut profiles).await;
            let Ok(mut sh) = live.shared.lock() else { return };
            sh.learn_names(&profiles);
            emit_live(&app, sh.connection, LiveEvent::Users { users: profiles });
        });
    }
    // Only the authors of a spare page are looked at: its messages are not shown, their previews and
    // files are of no use.
    if !spare {
        prefetch_previews(live.clone(), &data.messages);
        note_files(&state, &live, &data.messages);
        note_calls(&state, session, &live.me, &data.messages, false);
    }
    let peer_seen = match thread {
        None => data.chats.first().map_or(0, |c| c.peer_seen_ts),
        Some(_) => 0,
    };
    let replies = thread.and_then(|_| convert::thread_total(&body));
    Ok(HistoryPage {
        messages: data.messages,
        users,
        more: more_records(span, raw, &times, limit),
        oldest: times.iter().copied().min(),
        newest: times.iter().copied().max(),
        peer_seen,
        replies,
        deleted: deleted_of(data.deleted, &target),
        sent: convert::own_payloads(&body, &live.me),
    })
}

/// Of the deleted messages of an answer those of chat `target`, by number and time: a number is of its chat only.
fn deleted_of(deleted: Vec<(ChatId, u64, Timestamp)>, target: &str) -> Vec<(u64, Timestamp)> {
    let here = deleted.into_iter().filter(|(chat, ..)| chat.0 == target);
    here.map(|(_, seq, ts)| (seq, ts)).collect()
}

/// Of the people of a spare page, only who wrote its `messages`: the others are left to the pages
/// that show them, with their directory records.
fn authors_only(users: &mut Vec<mostik_core::User>, messages: &[Message]) {
    users.retain(|u| messages.iter().any(|m| m.author == u.id));
}

/// The error of a spare page not asked for: Telemost wants fewer requests for `left` yet.
fn held_back(left: Duration) -> String {
    format!("{}{}", cmd::HELD_BACK, left.as_secs().max(1))
}

/// A spare page ([`HistoryArgs::spare`]): asked once over connection `live`, sent only while Telemost
/// wants no fewer requests and session `session` goes on. Not asked again after a failure, nor over
/// another connection: a request it would cost goes beyond what the UI counted.
async fn spare_page(
    state: &AppState,
    live: Arc<Live>,
    target: &str,
    limit: u32,
    span: Span,
    session: u64,
) -> Result<(Arc<Live>, Value), String> {
    let goes = || WebClient::throttled().is_none() && state.session.is_current(session);
    let body = match live
        .xiva
        .call_while("history", &span.request(target, limit), HISTORY_TIMEOUT_S, goes)
        .await
    {
        Ok(body) => body,
        Err(XivaError::Withdrawn) => {
            return Err(WebClient::throttled().map_or_else(|| cmd::CONNECTION_CLOSED.to_owned(), held_back));
        }
        Err(e) => return Err(e.to_string()),
    };
    if !state.session.is_current(session) {
        return Err(cmd::CONNECTION_CLOSED.to_owned());
    }
    if body.get("Chats").is_none() {
        return Err(not_returned("the history", &body));
    }
    Ok((live, body))
}

/// The people of a page, `users`, as the UI gets them, and those of them to ask the directory
/// about: the ones not known by name (`names`). The UI gets them all, known or not: it may not have
/// taken an earlier page with them. Not a stand-in for someone known by name: it says nothing new.
fn page_people(users: &mut Vec<mostik_core::User>, names: &BTreeMap<String, String>) -> Vec<mostik_core::User> {
    let unknown = users.iter().filter(|u| !names.contains_key(&u.id.0)).cloned().collect();
    users.retain(|u| u.has_name() || !names.contains_key(&u.id.0));
    unknown
}

/// The directory records of `unknown`, the authors of a spare page not known by name, asked for once
/// with the page itself, while Telemost wants no fewer requests and session `session` goes on: at
/// most one request, not repeated, and only with the token the connection has. They fill in
/// `users`, the people the page brings; the names are not recorded (see [`history`]).
async fn fill_spare(
    state: &AppState,
    live: &Live,
    session: u64,
    unknown: &[mostik_core::User],
    users: &mut [mostik_core::User],
) {
    if unknown.is_empty() || WebClient::throttled().is_some() || !state.session.is_current(session) {
        return;
    }
    let guids: Vec<&str> = unknown
        .iter()
        .take(convert::PROFILES_PER_REQUEST)
        .map(|u| u.id.0.as_str())
        .collect();
    let mut web = live.web.clone_light();
    match web.rpc_unrepeated("get_users_data", json!({ "guids": guids })).await {
        Ok(v) if state.session.is_current(session) => {
            super::apply_profiles(users, &convert::profiles(&v));
        }
        Ok(_) => {}
        Err(e) => eprintln!("spare page profiles: {e}"),
    }
}

/// Whether `body` is a page of thread `target`: only then do its records say which replies there
/// are. Taken for an empty page, any other answer would end the thread and drop the replies loaded.
/// A page with no thread in it, or with no messages, is an empty one.
fn check_thread_page(body: &Value, target: &str) -> Result<(), String> {
    let valid = match body.get("Chats").and_then(Value::as_array).map(Vec::as_slice) {
        Some([]) => true,
        Some([chat]) => {
            chat.get("ChatId").and_then(Value::as_str) == Some(target)
                && match chat.get("Messages") {
                    None | Some(Value::Null) => true,
                    Some(Value::Array(records)) => records.iter().all(|r| convert::is_thread_record(r, target)),
                    Some(_) => false,
                }
        }
        _ => false,
    };
    if valid && !convert::reports_error(body) {
        return Ok(());
    }
    Err(not_returned("the thread", body))
}

/// Whether `body` is a page of a chat's history. An error with no records says nothing of the
/// history: taken for a page, it would end the history, and a latest page would let the chat be read
/// up to messages never shown.
pub(super) fn check_chat_page(body: &Value) -> Result<(), String> {
    let records = body
        .pointer("/Chats/0/Messages")
        .and_then(Value::as_array)
        .is_some_and(|m| !m.is_empty());
    if convert::reports_error(body) && !records {
        return Err(not_returned("the history", body));
    }
    Ok(())
}

/// Which records of a chat a history page holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Span {
    /// The latest ones before this time (exclusive), the latest of all with `None`.
    Before(Option<Timestamp>),
    /// The first ones after this time (exclusive), behind the last one at or before it.
    After(Timestamp),
}

impl Span {
    fn request(self, target: &str, limit: u32) -> HistoryRequest {
        match self {
            Span::Before(before) => HistoryRequest::page(target, limit, before),
            Span::After(after) => HistoryRequest::page_after(target, limit, after),
        }
    }
}

/// Whether the server may have more records past a page of `raw` records at `times`, asked for
/// `limit` at a time: older ones for [`Span::Before`], newer for [`Span::After`]. Towards the
/// present the page is full while `limit` of its records come after the time asked for: short of
/// that the server fills it with earlier ones, as it ends with the latest record.
fn more_records(span: Span, raw: usize, times: &[Timestamp], limit: u32) -> bool {
    match span {
        Span::Before(_) => raw >= limit as usize,
        Span::After(after) => times.iter().filter(|&&t| t > after).count() >= limit as usize,
    }
}

/// One history page. Reading is safe to repeat, so a slow answer is asked for once more, and
/// a connection that closed meanwhile is waited for and asked again. Returns the connection
/// that answered.
pub(super) async fn history_page(
    state: &AppState,
    mut live: Arc<Live>,
    target: &str,
    limit: u32,
    span: Span,
) -> Result<(Arc<Live>, Value), String> {
    let mut retried = false;
    loop {
        let result = live
            .xiva
            .call("history", &span.request(target, limit), HISTORY_TIMEOUT_S)
            .await;
        let err = match result {
            Ok(body) if body.get("Chats").is_some() => return Ok((live, body)),
            // Not a page: an error answer must not read as the end of the history.
            Ok(body) => return Err(not_returned("the history", &body)),
            Err(e) => e,
        };
        if retried || !matches!(err, XivaError::Timeout(..) | XivaError::Closed) {
            return Err(err.to_string());
        }
        eprintln!("history {}: {err}, asking again", id_pattern(target));
        retried = true;
        // After a close the reconnection brings a new connection; wait for it a little.
        for _ in 0..20 {
            match self::live(state).await {
                Ok(l) if !l.xiva.is_closed() => {
                    live = l;
                    break;
                }
                _ => tokio::time::sleep(Duration::from_millis(500)).await,
            }
        }
    }
}

/// Telemost hears that the chat is read: up to the message the UI says the user has seen, or with
/// none given ("Mark as read") up to the latest one known here. Not the latest one for a read the UI
/// decided on: one may have come meanwhile that the user has not seen.
#[tauri::command]
pub async fn mark_read(
    state: tauri::State<'_, AppState>,
    args: Args<cmd::MarkRead>,
) -> Result<Out<cmd::MarkRead>, String> {
    let ReadArgs {
        chat_id: ChatId(chat_id),
        up_to,
    } = args;
    let live = live(&state).await?;
    let Some((ts, seq)) = live.shared.lock().ok().and_then(|mut sh| {
        let last = sh.last.get(&chat_id).copied();
        let mark = read_mark(
            up_to.map(|m| (m.ts, m.seq_no)),
            last,
            sh.seen_sent.get(&chat_id).copied(),
        )?;
        sh.seen_sent.insert(chat_id.clone(), mark);
        Some(mark)
    }) else {
        return Ok(());
    };
    super::notify::dismiss_read_chat(&chat_id, ts, seq);
    let sent = push(&live, wire::seen_marker(&chat_id, ts, seq)).await.map(|_| ());
    if sent.is_err()
        && let Ok(mut sh) = live.shared.lock()
        && sh.seen_sent.get(&chat_id) == Some(&(ts, seq))
    {
        sh.seen_sent.remove(&chat_id);
    }
    sent
}

/// Where a read marker goes: up to `up_to`, the message the UI says is seen, or without it up to `last`,
/// the latest message known. `None` when there is no such message, or a marker sent already (`sent`)
/// reaches it.
fn read_mark(
    up_to: Option<(Timestamp, u64)>,
    last: Option<(Timestamp, u64)>,
    sent: Option<(Timestamp, u64)>,
) -> Option<(Timestamp, u64)> {
    let mark = up_to.or(last).filter(|&(ts, seq)| ts > 0 && seq > 0)?;
    (!sent.is_some_and(|(ts, seq)| ts >= mark.0 && seq >= mark.1)).then_some(mark)
}

/// Sends a text message; with `reply`, a reply to a message of the same chat or thread. A text
/// longer than [`wire::MESSAGE_LIMIT`] goes as several messages, one after another, as the web
/// client sends it (see [`super::sending_options`]): the reply and the options go with the first.
/// When a later part does not go, the ones that went are returned with the rest.
#[tauri::command]
pub async fn send_message(
    state: tauri::State<'_, AppState>,
    args: Args<cmd::SendMessage>,
) -> Result<Out<cmd::SendMessage>, String> {
    let SendArgs {
        send,
        chat_id: ChatId(chat_id),
        text,
        thread,
        reply,
        options,
    } = args;
    if mostik_core::split::utf16_len(&text) > wire::TEXT_MAX {
        return Err(cmd::MESSAGE_TOO_LONG.to_owned());
    }
    let live = live(&state).await?;
    let target = target_chat(&chat_id, thread)?;
    let parts = split_text(&live, &text);
    let mut messages = Vec::with_capacity(parts.len());
    for (i, part) in parts.iter().enumerate() {
        let payload = send.as_ref().map_or_else(request_id, |send| send.payload(i));
        let msg = match (&reply, i) {
            (Some(r), 0) => wire::reply(&target, &payload, part, &target, r.ts, r.quote.as_deref()),
            _ => wire::plain_text(&target, &payload, part),
        };
        let (notify, important) = sending_options(options, i == 0 && !options.follows);
        let sent = match push(&live, wire::with_options(msg, notify, important))
            .await
            .and_then(|r| sent_from_reply(&r))
        {
            Ok(sent) => sent,
            // What has gone stays: the feed has it from the pushes.
            Err(why) if i > 0 => {
                let unsent = Unsent {
                    text: parts[i..].join("\n"),
                    why,
                };
                return Ok(SentText {
                    messages,
                    unsent: Some(unsent),
                });
            }
            Err(e) => return Err(e),
        };
        messages.push(Message {
            chat_id: ChatId(chat_id.clone()),
            ts: sent.ts,
            author: live.me.clone(),
            text: part.clone(),
            thread_parent: thread,
            edited: false,
            important,
            reactions: vec![],
            thread: None,
            seq_no: sent.seq_no,
            attachments: vec![],
            forwarded: vec![],
            call: None,
            system: None,
            media: None,
            personal_mention: false,
            reads: None,
        });
    }
    Ok(SentText { messages, unsent: None })
}

/// `text` in the parts it goes in (see [`mostik_core::split::split_long`]), keeping whole the
/// mentions of the people and chats known by name.
pub(super) fn split_text(live: &Live, text: &str) -> Vec<String> {
    let split = |who: &mostik_core::markup::Mentionable| mostik_core::split::split_long(text, wire::MESSAGE_LIMIT, who);
    match live.shared.lock() {
        Ok(sh) => super::notify::with_names(&sh, split),
        Err(_) => split(&mostik_core::markup::Mentionable::default()),
    }
}

/// The picture is already on Telemost. Only its ids go through the ordinary push transport.
#[tauri::command]
pub async fn send_sticker(
    state: tauri::State<'_, AppState>,
    args: Args<cmd::SendSticker>,
) -> Result<Out<cmd::SendSticker>, String> {
    let target = target_chat(&args.chat_id.0, args.thread)?;
    let mut msg = wire::sticker(&target, &args.send.payload(0), &args.sticker).ok_or("invalid sticker")?;
    if let Some(reply) = args.reply {
        msg = wire::with_reply(msg, &target, reply.ts, reply.quote.as_deref());
    }
    let live = live(&state).await?;
    if live.web.page.as_ref().is_some_and(|p| p.stickers.disabled) {
        return Err(cmd::REQUEST_REJECTED.into());
    }
    sent_from_reply(&push(&live, msg).await?)
}

/// Uploads recorded voice message `recording` to Telemost and sends it, as the web client does: the file
/// to `voice_upload`, then the message with its length and bars. The recording is forgotten once sent.
#[tauri::command]
pub async fn send_voice(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    args: Args<cmd::SendVoice>,
) -> Result<Out<cmd::SendVoice>, String> {
    let target = target_chat(&args.chat_id.0, args.thread)?;
    let recording =
        super::voice::recording(state.session.current(), args.recording).ok_or("the recording is not kept any more")?;
    let live = live(&state).await?;
    let mut web = live.web.clone_light();
    let bytes = bytes::Bytes::from(recording.ogg.clone());
    let file_id = web
        .upload_voice(&target, bytes)
        .await
        .map_err(|e| super::web_error(&app, e))?;
    let mut msg = wire::voice(
        &target,
        &args.send.payload(0),
        &file_id,
        recording.ogg.len(),
        recording.duration_ms,
        &recording.levels,
    );
    if let Some(reply) = args.reply {
        msg = wire::with_reply(msg, &target, reply.ts, reply.quote.as_deref());
    }
    let (notify, important) = sending_options(args.options, !args.options.follows);
    let msg = wire::with_options(msg, notify, important);
    let sent = sent_from_reply(&push(&live, msg).await?)?;
    super::voice::forget_recording(args.recording);
    Ok(mostik_ipc::SentVoice {
        ts: sent.ts,
        seq_no: sent.seq_no,
        file_id,
    })
}

/// Edits the text of a message. `whole`: the message has images, files, forwarded messages or the
/// "Important" mark, so the edit resends all of it with the new text; a text-only edit would drop them.
#[tauri::command]
pub async fn edit_message(
    state: tauri::State<'_, AppState>,
    args: Args<cmd::EditMessage>,
) -> Result<Out<cmd::EditMessage>, String> {
    let EditArgs {
        chat_id: ChatId(chat_id),
        ts,
        text,
        thread,
        whole,
    } = args;
    let live = live(&state).await?;
    let target = target_chat(&chat_id, thread)?;
    let msg = if whole {
        let original = original_plain(&live, &target, ts).await?;
        wire::edit_whole(&original, &target, ts, &text).ok_or(cmd::INVALID_ORIGINAL)?
    } else {
        wire::edit_text(&target, ts, &request_id(), &text)
    };
    push(&live, msg).await.map(|_| ())
}

/// The message pinned in chat `target` now, or none; `None` when Telemost does not tell. The latest record of
/// its history comes with it.
pub(super) async fn pinned_now(live: &Live, target: &str) -> Result<Option<Option<Timestamp>>, String> {
    let page = live
        .xiva
        .call("history", &HistoryRequest::page(target, 1, None), HISTORY_TIMEOUT_S)
        .await
        .map_err(|e| e.to_string())?;
    Ok(convert::pinned_in(&page, target).filter(|_| !convert::reports_error(&page)))
}

/// The `Plain` of message `ts` in chat `target` as Telemost keeps it, like the web client's
/// `requestMessage`: the one message before `ts + 1`.
pub(super) async fn original_plain(live: &Live, target: &str, ts: Timestamp) -> Result<Value, String> {
    let page = live
        .xiva
        .call(
            "history",
            &HistoryRequest::page(target, 1, Some(ts + 1)),
            HISTORY_TIMEOUT_S,
        )
        .await
        .map_err(|e| e.to_string())?;
    page.pointer("/Chats/0/Messages")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|m| m.get("ServerMessage").unwrap_or(m))
        .find(|m| m.pointer("/ServerMessageInfo/Timestamp").and_then(Value::as_u64) == Some(ts))
        .and_then(|m| m.pointer("/ClientMessage/Plain"))
        .cloned()
        .ok_or_else(|| "Telemost did not return the message being edited".to_owned())
}

#[tauri::command]
pub async fn delete_message(
    state: tauri::State<'_, AppState>,
    args: Args<cmd::DeleteMessage>,
) -> Result<Out<cmd::DeleteMessage>, String> {
    let MsgArgs {
        chat_id: ChatId(chat_id),
        ts,
        thread,
    } = args;
    let live = live(&state).await?;
    let target = target_chat(&chat_id, thread)?;
    push(&live, wire::delete(&target, ts)).await.map(|_| ())
}

#[tauri::command]
pub async fn set_reaction(
    state: tauri::State<'_, AppState>,
    args: Args<cmd::SetReaction>,
) -> Result<Out<cmd::SetReaction>, String> {
    let ReactionArgs {
        chat_id: ChatId(chat_id),
        ts,
        kind,
        add,
        thread,
    } = args;
    let live = live(&state).await?;
    let target = target_chat(&chat_id, thread)?;
    push(&live, wire::reaction(&target, ts, kind, add)).await.map(|_| ())
}

#[tauri::command]
pub async fn set_important(
    state: tauri::State<'_, AppState>,
    args: Args<cmd::SetImportant>,
) -> Result<Out<cmd::SetImportant>, String> {
    let ImportantArgs {
        chat_id: ChatId(chat_id),
        ts,
        important,
        thread,
    } = args;
    let live = live(&state).await?;
    let target = target_chat(&chat_id, thread)?;
    push(&live, wire::importance(&target, ts, important)).await.map(|_| ())
}

#[tauri::command]
pub async fn typing(state: tauri::State<'_, AppState>, args: Args<cmd::Typing>) -> Result<Out<cmd::Typing>, String> {
    let ChatArgs {
        chat_id: ChatId(chat_id),
    } = args;
    let live = live(&state).await?;
    push(&live, wire::typing(&chat_id)).await.map(|_| ())
}

/// "Mark unread" from message `ts` (the message itself becomes unread).
#[tauri::command]
pub async fn mark_unread(
    state: tauri::State<'_, AppState>,
    args: Args<cmd::MarkUnread>,
) -> Result<Out<cmd::MarkUnread>, String> {
    let UnreadArgs {
        chat_id: ChatId(chat_id),
        ts,
        seq_no,
    } = args;
    let live = live(&state).await?;
    // Reading the chat again must send the marker again.
    if let Ok(mut sh) = live.shared.lock() {
        sh.seen_sent.remove(&chat_id);
    }
    push(
        &live,
        json!({ "UnseenMarker": { "ChatId": chat_id, "Timestamp": ts, "SeqNo": seq_no } }),
    )
    .await
    .map(|_| ())
}

/// Pins a message in the chat (`ts`) or unpins it (`None`).
#[tauri::command]
pub async fn pin_message(
    state: tauri::State<'_, AppState>,
    args: Args<cmd::PinMessage>,
) -> Result<Out<cmd::PinMessage>, String> {
    let PinArgs {
        chat_id: ChatId(chat_id),
        ts,
    } = args;
    let live = live(&state).await?;
    let mut pin = json!({ "ChatId": chat_id });
    if let Some(ts) = ts {
        pin["Timestamp"] = json!(ts);
    }
    push(&live, json!({ "Pin": pin })).await.map(|_| ())
}

/// [`Sent`] from Telemost's answer to the push of a new message.
pub(super) fn sent_from_reply(resp: &Value) -> Result<Sent, String> {
    Ok(Sent {
        ts: resp
            .pointer("/MessageInfo/TimestampMcs")
            .and_then(convert::uint)
            .ok_or("Telemost did not return the message time")?,
        seq_no: resp.pointer("/MessageInfo/SeqNo").and_then(convert::uint).unwrap_or(0),
    })
}

/// People asked for in one `list_reactions` page, as many as the web client asks for at most.
const AUDIENCE_PAGE: u32 = 50;
/// Pages asked for one list at most: a thousand people.
const AUDIENCE_PAGES: usize = 20;

/// Who read own message `ts` and who reacted to it (Xiva `list_reactions`, page by page), newest
/// first, each person once.
#[tauri::command]
pub async fn message_audience(
    state: tauri::State<'_, AppState>,
    args: Args<cmd::MessageAudience>,
) -> Result<Out<cmd::MessageAudience>, String> {
    let MsgArgs {
        chat_id: ChatId(chat_id),
        ts,
        thread,
    } = args;
    let live = live(&state).await?;
    let target = target_chat(&chat_id, thread)?;
    let mut out = Audience::default();
    for mode in [wire::ListMode::Reads, wire::ListMode::Reactions] {
        let mut before = None;
        for _ in 0..AUDIENCE_PAGES {
            let page = wire::list_reactions(&target, ts, AUDIENCE_PAGE, before, mode);
            let v = live
                .xiva
                .call("list_reactions", &page, 20)
                .await
                .map_err(|e| e.to_string())?;
            if v.get("Status").and_then(Value::as_u64).is_some_and(|s| s != 0) {
                return Err(not_returned("who read the message", &v));
            }
            let convert::AudiencePage {
                reads,
                reactions,
                reads_end,
                reactions_end,
            } = convert::audience(&v);
            // Counted from what came, also the entries without a person in them.
            let end = match mode {
                wire::ListMode::Reads => reads_end,
                wire::ListMode::Reactions => reactions_end,
            };
            for (user, ts) in reads {
                if mode == wire::ListMode::Reads && !out.reads.iter().any(|s| s.user.id == user.id) {
                    out.reads.push(Seen { user, ts });
                }
            }
            for (user, kind, ts) in reactions {
                if mode == wire::ListMode::Reactions && !out.reactions.iter().any(|r| r.user.id == user.id) {
                    out.reactions.push(Reacted { user, kind, ts });
                }
            }
            // The page before the last entry of this one, while pages are full and move on.
            match end.last {
                Some(last) if end.entries >= AUDIENCE_PAGE as usize && before != Some(last) => before = Some(last),
                _ => break,
            }
        }
    }
    if let Ok(mut sh) = live.shared.lock() {
        let users: Vec<_> = out
            .reads
            .iter()
            .map(|s| s.user.clone())
            .chain(out.reactions.iter().map(|r| r.user.clone()))
            .collect();
        sh.learn_names(&users);
    }
    Ok(out)
}

/// Forwards message `ts` from `from_chat` (a thread reply from the thread chat) to `to_chat` with a comment.
#[tauri::command]
pub async fn forward_message(
    state: tauri::State<'_, AppState>,
    args: Args<cmd::ForwardMessage>,
) -> Result<Out<cmd::ForwardMessage>, String> {
    let ForwardArgs {
        from_chat: ChatId(from_chat),
        ts,
        thread,
        to_chat: ChatId(to_chat),
        text,
        payload_id,
    } = args;
    let live = live(&state).await?;
    let source = target_chat(&from_chat, thread)?;
    let msg = wire::forward(&to_chat, &payload_id, &source, ts, &text);
    sent_from_reply(&push(&live, msg).await?)
}

#[cfg(test)]
mod tests {

    /// An answer may have more chats than the one asked about: their numbers are not this one's.
    #[test]
    fn the_deleted_messages_of_another_chat_are_left_out() {
        let of = |chat: &str, seq| (ChatId(chat.into()), seq, 100 * seq as Timestamp);
        assert_eq!(
            deleted_of(vec![of("a", 3), of("b", 4), of("a", 5)], "a"),
            [(3, 300), (5, 500)]
        );
    }

    /// A spare page not asked for says for how long, a second at least, as the UI reads it.
    #[test]
    fn a_spare_page_held_back_says_for_how_long() {
        assert_eq!(held_back(Duration::from_secs(7)), format!("{}7", cmd::HELD_BACK));
        assert_eq!(held_back(Duration::from_millis(300)), format!("{}1", cmd::HELD_BACK));
    }

    /// A spare page looks only for the authors of its messages: not for those who reacted, read or
    /// were mentioned.
    /// A page brings the UI all its people, also those the backend knows by name from an earlier page
    /// the UI may not have taken; the directory is asked only about the others.
    #[test]
    fn a_page_brings_its_people_known_or_not() {
        let user = |id: &str, name: &str| mostik_core::User::named(mostik_core::UserId(id.into()), name);
        let ids = |users: &[mostik_core::User]| users.iter().map(|u| u.id.0.clone()).collect::<Vec<_>>();
        let mut names = BTreeMap::new();
        let mut first = vec![user("anna", "Анна Петрова")];
        let ask = page_people(&mut first, &names);
        assert_eq!(
            (ids(&first), ids(&ask)),
            (vec!["anna".to_owned()], vec!["anna".to_owned()])
        );
        // The first page brought Anna, recorded by name; the UI did not take it (a reply came meanwhile).
        for u in &ask {
            names.insert(u.id.0.clone(), u.display_name.clone());
        }
        // The next one brings her again, with Boris, and a stand-in for Anna mentioned somewhere.
        let mut second = vec![user("anna", "Анна Петрова"), user("boris", "Борис"), user("anna", "")];
        let ask = page_people(&mut second, &names);
        assert_eq!(ids(&second), ["anna", "boris"]);
        assert_eq!(second[0].display_name, "Анна Петрова");
        assert_eq!(ids(&ask), ["boris"]);
    }

    #[test]
    fn a_spare_page_looks_for_its_authors_only() {
        let user = |id: &str| mostik_core::User::named(mostik_core::UserId(id.into()), id);
        let mut users = vec![user("anna"), user("reader"), user("boris")];
        let reply = |author: &str| crate::backend::notify::tests::msg("c", 10, author);
        authors_only(&mut users, &[reply("anna"), reply("boris")]);
        let ids: Vec<&str> = users.iter().map(|u| u.id.0.as_str()).collect();
        assert_eq!(ids, ["anna", "boris"]);
    }

    #[test]
    fn a_history_answer_with_errors_is_no_page() {
        assert!(!convert::reports_error(&json!({"Chats": []})));
        assert!(!convert::reports_error(&json!({"Chats": [], "ErrorInfos": []})));
        assert!(convert::reports_error(
            &json!({"Chats": [], "ErrorInfos": [{"Code": 1}]})
        ));
    }

    #[test]
    fn an_error_without_records_is_no_page_of_a_chat() {
        let taken = |body: Value| check_chat_page(&body).is_ok();
        let error = json!([{"Code": 1}]);
        let record = json!([{"ServerMessage": {}}]);
        // The end of a history, and an empty chat.
        assert!(taken(json!({"Chats": []})));
        assert!(taken(json!({"Chats": [{"ChatId": "c1", "Messages": []}]})));
        assert!(taken(json!({"Chats": [{"ChatId": "c1", "Messages": record}]})));
        assert!(taken(
            json!({"Chats": [{"ChatId": "c1", "Messages": record}], "ErrorInfos": error})
        ));
        assert!(!taken(json!({"Chats": [], "ErrorInfos": error})));
        assert!(!taken(
            json!({"Chats": [{"ChatId": "c1", "Messages": []}], "ErrorInfos": error})
        ));
        assert!(!taken(json!({"Chats": [{"ChatId": "c1"}], "ErrorInfos": error})));
    }

    #[test]
    fn a_read_marker_goes_up_to_the_message_seen() {
        // The UI's message, not a later one the backend knows of.
        assert_eq!(read_mark(Some((100, 10)), Some((110, 11)), None), Some((100, 10)));
        // "Mark as read": the latest known.
        assert_eq!(read_mark(None, Some((110, 11)), None), Some((110, 11)));
        assert_eq!(read_mark(None, None, None), None);
        assert_eq!(read_mark(Some((100, 0)), Some((110, 11)), None), None);
        // Sent already, or further.
        assert_eq!(read_mark(Some((100, 10)), None, Some((100, 10))), None);
        assert_eq!(read_mark(Some((100, 10)), None, Some((110, 11))), None);
        assert_eq!(read_mark(Some((110, 11)), None, Some((100, 10))), Some((110, 11)));
    }

    use super::*;

    #[test]
    fn a_text_or_reply_retry_uses_the_original_payload_even_after_a_partial_send() {
        let mut send = cmd::TextSend {
            id: "one".into(),
            part: 0,
        };
        let first = send.payload(0);
        let second = send.payload(1);
        assert!(uuid::Uuid::parse_str(&first).is_ok());
        assert_ne!(first, second);
        assert_eq!(send.payload(0), first);
        send.part = 1;
        assert_eq!(send.payload(0), second);
        send.id = "two".into();
        assert_ne!(send.payload(0), second);
    }

    #[test]
    fn only_a_page_of_the_thread_asked_for_is_taken() {
        let thread = "100/0/abc_42";
        let taken = |body: Value| check_thread_page(&body, thread).is_ok();
        let page = |records: Value| json!({"Chats": [{"ChatId": thread, "Messages": records}]});
        let reply = |kind: &str, chat: &str| json!({"ServerMessage": {"ClientMessage": {kind: {"ChatId": chat}}, "ServerMessageInfo": {"Timestamp": 50}}});
        assert!(taken(page(json!([
            reply("Plain", thread),
            reply("SystemMessage", thread)
        ]))));
        // A reply that names no chat is of the page's.
        let text =
            json!({"ClientMessage": {"Plain": {"Text": {"MessageText": "r"}}}, "ServerMessageInfo": {"Timestamp": 50}});
        assert!(taken(page(json!([text]))));
        // Of no kind at all: it would pass for a reply gone.
        assert!(!taken(page(json!([{"ServerMessageInfo": {"Timestamp": 50}}]))));
        // A message of a kind not shown: still a record of the thread, unless it names another chat.
        let record = |message: Value| page(json!([{"ClientMessage": message, "ServerMessageInfo": {"Timestamp": 50}}]));
        assert!(taken(record(json!({"OtherMessage": {}}))));
        assert!(taken(record(
            json!({"OtherMessage": {"ChatId": thread}, "NotificationBehaviour": 1})
        )));
        assert!(!taken(record(json!({"OtherMessage": {"ChatId": "0/0/abc"}}))));
        assert!(!taken(record(json!({"OtherMessage": {"ChatId": 5}}))));
        assert!(!taken(record(json!({"SystemMessage": {"ChatId": null}}))));
        // No message in it.
        assert!(!taken(record(json!({}))));
        assert!(!taken(record(json!({"NotificationBehaviour": 1}))));
        assert!(!taken(record(json!({"Other": {"ChatId": thread}}))));
        // A call ringing in another chat, whether the parser makes a note of it or not.
        let call = |info: Value| record(json!({"MeetingCallingMessage": {"IncomingCall": {"MeetingInfo": info}}}));
        let url = "https://telemost.360.yandex.ru/j/5";
        assert!(!taken(call(
            json!({"ChatId": "0/0/abc", "MeetingId": url, "CreateTimestamp": 50})
        )));
        assert!(!taken(call(json!({"ChatId": "0/0/abc"}))));
        assert!(!taken(call(json!({"ChatId": 5}))));
        assert!(taken(call(json!({"ChatId": thread}))));
        // Records with no time, or of another chat or thread: not one of them is passed over.
        assert!(!taken(page(json!([{}]))));
        assert!(!taken(page(json!([reply("Plain", thread), {}]))));
        assert!(!taken(page(json!([{"ServerMessageInfo": {"Timestamp": 0}}]))));
        assert!(!taken(page(json!([
            reply("Plain", thread),
            reply("Plain", "100/0/abc_43")
        ]))));
        assert!(!taken(page(json!([reply("SystemMessage", "0/0/abc")]))));
        // Valid empty pages.
        assert!(taken(json!({"Chats": []})));
        assert!(taken(json!({"Chats": [{"ChatId": thread, "Messages": []}]})));
        assert!(taken(json!({"Chats": [{"ChatId": thread}]})));
        // Malformed, of another thread, or an error.
        assert!(!taken(json!({"Chats": null})));
        assert!(!taken(json!({"Chats": {}})));
        assert!(!taken(json!({"Chats": [{"Messages": []}]})));
        assert!(!taken(json!({"Chats": [{"ChatId": thread, "Messages": "none"}]})));
        assert!(!taken(json!({"Chats": [{"ChatId": "100/0/abc_43", "Messages": []}]})));
        assert!(!taken(
            json!({"Chats": [{"ChatId": thread}], "ErrorInfos": [{"Message": "no"}]})
        ));
    }

    #[test]
    fn a_page_towards_the_present_is_full_while_limit_records_follow_the_time() {
        // The anchor at 10, then three records after it: full with a limit of 3.
        assert!(more_records(Span::After(10), 4, &[10, 11, 12, 13], 3));
        // Two after it: the server put an earlier one in front, the latest record is in.
        assert!(!more_records(Span::After(10), 4, &[8, 10, 11, 12], 3));
        // The very beginning: no anchor, the first three records.
        assert!(more_records(Span::After(0), 3, &[1, 2, 3], 3));
        assert!(!more_records(Span::After(0), 0, &[], 3));
        // Older pages count the records as before.
        assert!(more_records(Span::Before(Some(20)), 3, &[1, 2, 3], 3));
        assert!(!more_records(Span::Before(None), 2, &[1, 2], 3));
    }
}
