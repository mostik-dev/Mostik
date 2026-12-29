//! Scheduled messages ("Send later"): Telemost keeps them and sends each at its time, with Mostik
//! closed too. The requests are in `mostik_yandex::scheduled`.

use mostik_core::scheduled::{ScheduledHint, ScheduledId, ScheduledMessage};
use mostik_core::{ChatId, Timestamp, UserId};
use mostik_ipc::cmd::{
    self, Args, AttemptArgs, AttemptNow, ChatArgs, Out, ScheduleArgs, ScheduledArgs, UpdateScheduledArgs,
};
use mostik_yandex::scheduled::{self as sched, Full, Sent};
use mostik_yandex::wire::{self, request_id};
use serde_json::Value;

use super::messages::split_text;
use super::{AppState, Live, live, not_returned, rpc, sending_options};

/// Whether the organization schedules messages: off only when the page says so. A page that does
/// not say leaves it to Telemost, which refuses if it does not.
fn enabled(live: &Live) -> bool {
    live.scheduling != Some(false)
}

/// An answer of Telemost to a change: the refusal for too many in the UI's terms, any other as
/// [`rpc`] has it.
async fn call(live: &Live, method: &str, params: Value) -> Result<Value, String> {
    let reply = live
        .web
        .clone_light()
        .rpc(method, params)
        .await
        .map_err(|e| e.to_string())?;
    answer(reply)
}

fn answer(reply: Value) -> Result<Value, String> {
    let limit = |n: Option<u64>| n.map(|n| n.to_string()).unwrap_or_default();
    match sched::full(&reply) {
        Some(Full::Chat(n)) => Err(format!("{}{}", cmd::SCHEDULED_CHAT_FULL, limit(n))),
        Some(Full::User(n)) => Err(format!("{}{}", cmd::SCHEDULED_USER_FULL, limit(n))),
        None => super::rpc_ok(&reply).map(|()| reply),
    }
}

/// The message of `chat_id` scheduled with `payload_id`, if Telemost has it; an error when its
/// list could not be read or did not tell.
async fn taken(live: &Live, chat_id: &str, payload_id: &str) -> Result<Option<ScheduledMessage>, String> {
    let list = rpc(live, sched::LIST, sched::of_chat(chat_id)).await?;
    match sched::find_sent(&list, payload_id) {
        Sent::Found(m) => Ok(Some(m)),
        Sent::Missing => Ok(None),
        Sent::NotRead => Err(not_returned("the scheduled messages", &list)),
    }
}

/// The request that moves `m`, found from an earlier attempt, to `send_at`: the time picked last is
/// the one meant. `None` when it goes then already.
fn moved(m: &ScheduledMessage, send_at: Timestamp) -> Option<Result<Value, String>> {
    (m.send_at / 1000 != send_at / 1000)
        .then(|| sched::reschedule(&m.id, send_at).ok_or_else(|| cmd::SCHEDULED_GONE.to_owned()))
}

/// An earlier attempt found scheduled with `text` goes at `send_at`. Its text is looked at again
/// in the answer: it may have been changed in "Scheduled" since the list was read.
async fn at_time(live: &Live, m: ScheduledMessage, text: &str, send_at: Timestamp) -> Result<ScheduledMessage, String> {
    let Some(params) = moved(&m, send_at) else {
        return Ok(m);
    };
    still(answered(&call(live, sched::UPDATE, params?).await?)?, text)
}

/// `m` as moved, if it still has `text`.
fn still(m: ScheduledMessage, text: &str) -> Result<ScheduledMessage, String> {
    if text_taken(&m, text) {
        Ok(m)
    } else {
        Err(cmd::SCHEDULE_CHANGED.to_owned())
    }
}

/// What the answer to a create tells.
#[derive(Debug, PartialEq)]
enum Created {
    Taken(ScheduledMessage),
    Refused(String),
    /// Telemost may have taken it or not (no answer, a server failing on its way, an answer of
    /// success not read): why.
    Unsure(String),
}

/// The answer to a create: its HTTP status and body, or why none came.
fn created(answer_of: Result<(u16, Value), String>) -> Created {
    match answer_of {
        Ok((status, reply)) if status < 500 => match answer(reply).map(|reply| answered(&reply)) {
            Err(refused) => Created::Refused(refused),
            Ok(Ok(m)) => Created::Taken(m),
            Ok(Err(not_read)) => Created::Unsure(not_read),
        },
        Ok((status, reply)) => Created::Unsure(format!("{status}: {reply}")),
        Err(e) => Created::Unsure(e),
    }
}

/// Whether Telemost took the new text: it may answer with the message as it was.
fn text_taken(changed: &ScheduledMessage, wanted: &str) -> bool {
    changed.text.trim() == wanted.trim()
}

/// Refuses a command the UI gave as `owner` when the connection is of another account: one
/// restored for someone else before the UI has heard of it.
fn same_account(me: &UserId, owner: &UserId) -> Result<(), String> {
    if me == owner {
        Ok(())
    } else {
        Err(cmd::SCHEDULE_OTHER_ACCOUNT.to_owned())
    }
}

/// What an earlier attempt, looked for in the chat's list, means for the one asked for again.
#[derive(Debug, PartialEq)]
enum Earlier {
    /// Found with the text asked for: it is the one.
    Found(ScheduledMessage),
    /// Found, but one of the two was changed since: it is not this message.
    Changed,
    /// Not there, and the time it was for has gone by: it may have been sent.
    MaybeSent,
    /// Not there: it was never taken.
    Missing,
}

/// `found` is the attempt as the list has it; `text` the text asked for, none for a message changed
/// since the attempt: whatever is found is not it. `first_at` is the time the attempt was for.
fn earlier(found: Option<ScheduledMessage>, text: Option<&str>, first_at: Timestamp, now: Timestamp) -> Earlier {
    match found {
        Some(m) if text.is_some_and(|text| text_taken(&m, text)) => Earlier::Found(m),
        Some(_) => Earlier::Changed,
        None if first_at <= now => Earlier::MaybeSent,
        None => Earlier::Missing,
    }
}

/// Refuses a change while the organization has scheduling off.
fn on(live: &Live) -> Result<(), String> {
    if enabled(live) {
        Ok(())
    } else {
        Err(cmd::SCHEDULING_OFF.to_owned())
    }
}

#[tauri::command]
pub async fn scheduling_enabled(state: tauri::State<'_, AppState>) -> Result<Out<cmd::SchedulingEnabled>, String> {
    let live = live(&state).await?;
    Ok(enabled(&live))
}

/// The item an answer brings, as the UI shows it.
fn answered(reply: &Value) -> Result<ScheduledMessage, String> {
    sched::answered_item(reply)
        .and_then(sched::parse_item)
        .ok_or_else(|| not_returned("the scheduled message", reply))
}

/// The id as a request takes it.
fn by_id(id: &ScheduledId) -> Result<Value, String> {
    sched::by_id(id).ok_or_else(|| cmd::SCHEDULED_GONE.to_owned())
}

/// Telemost is to send a text at `send_at`, as `send_message` sends it now: with its mentions and
/// options and the message it replies to. A text that would go as several messages is refused:
/// their order at one time is Telemost's to choose. Not in a thread: the web client offers it
/// nowhere but in a chat.
///
/// Nothing tells that a create is the same as one before, so it is never repeated blindly: when
/// it is not known whether Telemost took it (no answer, a server failing on its way, an answer not
/// read) the chat's list is looked in for the message's payload id, and so it is before an attempt
/// the UI marks `taken_for`. One found goes at the time asked for now, if it still has this text
/// ([`cmd::SCHEDULE_CHANGED`] otherwise); one not found whose time has gone by may have been sent,
/// and is not asked for again ([`cmd::SCHEDULE_MAYBE_SENT`]). A message `changed` since goes under an id of
/// its own, once the earlier one is known not to be there ([`cmd::SCHEDULE_NEVER_TAKEN`]). When the list
/// cannot tell, the failure says so ([`cmd::SCHEDULE_UNCERTAIN`]).
#[tauri::command]
pub async fn schedule_message(
    state: tauri::State<'_, AppState>,
    args: Args<cmd::ScheduleMessage>,
) -> Result<Out<cmd::ScheduleMessage>, String> {
    let ScheduleArgs {
        owner,
        send,
        chat_id: ChatId(chat_id),
        text,
        send_at,
        reply,
        options,
        taken_for,
        changed,
    } = args;
    let live = live(&state).await?;
    same_account(&live.me, &owner)?;
    on(&live)?;
    let parts = split_text(&live, &text);
    let [part] = parts.as_slice() else {
        return Err(cmd::SCHEDULE_TOO_LONG.to_owned());
    };
    let payload_id = send.as_ref().map_or_else(request_id, |send| send.payload(0));
    let uncertain = |e: &dyn std::fmt::Display| format!("{}{e}", cmd::SCHEDULE_UNCERTAIN);
    if let Some(first_at) = taken_for {
        let found = taken(&live, &chat_id, &payload_id).await.map_err(|e| uncertain(&e))?;
        let same = (!changed).then_some(part.as_str());
        match earlier(found, same, first_at, mostik_yandex::clock::now_mcs()) {
            Earlier::Found(m) => return at_time(&live, m, part, send_at).await,
            Earlier::Changed => return Err(cmd::SCHEDULE_CHANGED.to_owned()),
            Earlier::MaybeSent => return Err(cmd::SCHEDULE_MAYBE_SENT.to_owned()),
            // Another message under the id of this one could not be told from it afterwards.
            Earlier::Missing if changed => return Err(cmd::SCHEDULE_NEVER_TAKEN.to_owned()),
            Earlier::Missing => {}
        }
    }
    let (notify, important) = sending_options(options, true);
    let msg = match &reply {
        Some(r) => wire::reply(&chat_id, &payload_id, part, &chat_id, r.ts, r.quote.as_deref()),
        None => wire::plain_text(&chat_id, &payload_id, part),
    };
    let msg = wire::with_options(msg, notify, important);
    let body = sched::create(send_at, sched::payload(msg, live.service_id.as_deref()));
    let answer_of = live.web.clone_light().rpc_with_status(sched::CREATE, body).await;
    let why = match created(
        answer_of
            .map(|(status, reply)| (status.as_u16(), reply))
            .map_err(|e| e.to_string()),
    ) {
        Created::Taken(m) => return Ok(m),
        Created::Refused(why) => return Err(why),
        Created::Unsure(why) => why,
    };
    // Telemost may have taken it all the same; a list without it says it did not.
    match taken(&live, &chat_id, &payload_id).await {
        Ok(found) => match earlier(found, Some(part), send_at, 0) {
            Earlier::Found(m) => Ok(m),
            Earlier::Changed => Err(cmd::SCHEDULE_CHANGED.to_owned()),
            Earlier::MaybeSent | Earlier::Missing => Err(why),
        },
        Err(_) => Err(uncertain(&why)),
    }
}

#[tauri::command]
pub async fn scheduled_list(
    state: tauri::State<'_, AppState>,
    args: Args<cmd::ScheduledList>,
) -> Result<Out<cmd::ScheduledList>, String> {
    let ChatArgs {
        chat_id: ChatId(chat_id),
    } = args;
    let live = live(&state).await?;
    if !enabled(&live) {
        return Ok(vec![]);
    }
    let reply = rpc(&live, sched::LIST, sched::of_chat(&chat_id)).await?;
    sched::parse_list(&reply).ok_or_else(|| not_returned("the scheduled messages", &reply))
}

/// How many are scheduled in the chat; with scheduling off, nothing is asked.
#[tauri::command]
pub async fn scheduled_summary(
    state: tauri::State<'_, AppState>,
    args: Args<cmd::ScheduledSummary>,
) -> Result<Out<cmd::ScheduledSummary>, String> {
    let ChatArgs {
        chat_id: ChatId(chat_id),
    } = args;
    let live = live(&state).await?;
    if !enabled(&live) {
        return Ok(ScheduledHint::default());
    }
    let reply = rpc(&live, sched::HINT, sched::of_chat(&chat_id)).await?;
    sched::parse_hint(&reply).ok_or_else(|| not_returned("the scheduled messages", &reply))
}

/// A new time, or a new text: the text goes in the message's payload as Telemost keeps it, with
/// its marks and the message it replies to, so the payload is read first. The web client never
/// changes a text, so whether Telemost takes a new payload is not confirmed.
#[tauri::command]
pub async fn update_scheduled(
    state: tauri::State<'_, AppState>,
    args: Args<cmd::UpdateScheduled>,
) -> Result<Out<cmd::UpdateScheduled>, String> {
    let UpdateScheduledArgs {
        owner,
        chat_id: ChatId(chat_id),
        id,
        send_at,
        text,
    } = args;
    let live = live(&state).await?;
    same_account(&live.me, &owner)?;
    on(&live)?;
    let gone = || cmd::SCHEDULED_GONE.to_owned();
    let wanted = text.clone();
    let params = match (send_at, text) {
        (Some(at), None) => sched::reschedule(&id, at).ok_or_else(gone)?,
        (None, Some(text)) => {
            if mostik_core::split::utf16_len(&text) > wire::MESSAGE_LIMIT {
                return Err(cmd::SCHEDULE_TOO_LONG.to_owned());
            }
            let list = rpc(&live, sched::LIST, sched::of_chat(&chat_id)).await?;
            let payload = sched::find_item(&list, &id)
                .and_then(sched::item_payload)
                .ok_or_else(gone)?;
            let changed = sched::with_text(payload, &text)
                .ok_or_else(|| "only the text of a message without attachments changes here".to_owned())?;
            sched::rewrite(&id, changed).ok_or_else(gone)?
        }
        _ => return Err("either a time or a text changes".to_owned()),
    };
    let changed = answered(&call(&live, sched::UPDATE, params).await?)?;
    // Telemost may answer with the message as it was: a text not taken is no success.
    match wanted {
        Some(text) if !text_taken(&changed, &text) => Err(cmd::SCHEDULED_TEXT_KEPT.to_owned()),
        _ => Ok(changed),
    }
}

#[tauri::command]
pub async fn delete_scheduled(
    state: tauri::State<'_, AppState>,
    args: Args<cmd::DeleteScheduled>,
) -> Result<Out<cmd::DeleteScheduled>, String> {
    let ScheduledArgs { owner, id, .. } = args;
    let live = live(&state).await?;
    same_account(&live.me, &owner)?;
    on(&live)?;
    call(&live, sched::DELETE, by_id(&id)?).await.map(|_| ())
}

#[tauri::command]
pub async fn send_scheduled_now(
    state: tauri::State<'_, AppState>,
    args: Args<cmd::SendScheduledNow>,
) -> Result<Out<cmd::SendScheduledNow>, String> {
    let ScheduledArgs { owner, id, .. } = args;
    let live = live(&state).await?;
    same_account(&live.me, &owner)?;
    on(&live)?;
    call(&live, sched::SEND_NOW, by_id(&id)?).await.map(|_| ())
}

/// The user sends now a text whose scheduling was never answered: if Telemost has it scheduled, it
/// is to send that one now, or the text would come twice, now and at its time. Fails with
/// [`cmd::SCHEDULE_CHANGED`], [`cmd::SCHEDULE_MAYBE_SENT`] and [`cmd::SCHEDULE_UNCERTAIN`] as
/// [`schedule_message`] does: nothing has been sent then.
#[tauri::command]
pub async fn send_attempt_now(
    state: tauri::State<'_, AppState>,
    args: Args<cmd::SendAttemptNow>,
) -> Result<Out<cmd::SendAttemptNow>, String> {
    let AttemptArgs {
        owner,
        chat_id: ChatId(chat_id),
        payload_id,
        text,
        options,
        first_at,
        changed,
    } = args;
    let live = live(&state).await?;
    same_account(&live.me, &owner)?;
    // Also with scheduling turned off since: Telemost may keep what it has.
    let found = taken(&live, &chat_id, &payload_id)
        .await
        .map_err(|e| format!("{}{e}", cmd::SCHEDULE_UNCERTAIN))?;
    let same = (!changed).then_some(text.as_str());
    match earlier(found, same, first_at, mostik_yandex::clock::now_mcs()) {
        Earlier::Found(m) if (m.silent, m.important) != (options.silent, options.important) => {
            Err(cmd::SCHEDULE_CHANGED.to_owned())
        }
        Earlier::Found(m) => Ok(match call(&live, sched::SEND_NOW, by_id(&m.id)?).await {
            Ok(_) => AttemptNow::Sent(Box::new(m)),
            Err(why) => AttemptNow::Unsure(why),
        }),
        Earlier::Changed => Err(cmd::SCHEDULE_CHANGED.to_owned()),
        Earlier::MaybeSent => Err(cmd::SCHEDULE_MAYBE_SENT.to_owned()),
        Earlier::Missing => Ok(AttemptNow::Missing),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn item(send_at_ms: u64, text: &str) -> Value {
        json!({"id": "s1", "send_at": send_at_ms, "status": "SCHEDULED", "version": 1,
            "message_payload": {"ClientMessage": {"Plain": {"ChatId": "0/0/c", "PayloadId": "p", "Text": {"MessageText": text}}}}})
    }

    fn message(send_at_ms: u64, text: &str) -> ScheduledMessage {
        sched::parse_item(&item(send_at_ms, text)).unwrap()
    }

    /// Only a refusal is sure: no answer, a server failing on its way or a success not read leave
    /// it open, and the list is looked in.
    #[test]
    fn only_a_refusal_or_a_message_read_is_sure() {
        let ok = json!({"status": "ok", "data": item(1_000, "hi")});
        assert_eq!(created(Ok((200, ok.clone()))), Created::Taken(message(1_000, "hi")));
        let refused = json!({"status": "error", "data": {"code": "bad_request"}});
        assert!(matches!(created(Ok((200, refused))), Created::Refused(_)));
        let full = json!({"status": "error", "data": {"code": "chat_limit_exceeded", "limit": 20}});
        assert_eq!(
            created(Ok((200, full))),
            Created::Refused(format!("{}20", cmd::SCHEDULED_CHAT_FULL))
        );
        assert!(matches!(created(Ok((502, ok))), Created::Unsure(_)));
        assert!(matches!(
            created(Ok((200, json!({"status": "ok", "data": {}})))),
            Created::Unsure(_)
        ));
        assert!(matches!(created(Err("timed out".into())), Created::Unsure(_)));
    }

    /// An earlier attempt found goes at the time asked for now.
    #[test]
    fn an_attempt_found_moves_to_the_time_asked_for() {
        let m = message(1_000, "hi");
        assert_eq!(moved(&m, 1_000_000), None);
        assert_eq!(moved(&m, 1_000_999), None);
        let params = moved(&m, 2_000_000).unwrap().unwrap();
        assert_eq!(params["send_at"], json!(2_000));
    }

    /// An attempt found counts only with the text asked for; one not found, its time gone by, may
    /// have been sent and is not asked for again.
    #[test]
    fn an_earlier_attempt_counts_with_its_text_and_not_after_its_time() {
        let m = message(1_000, "hi");
        let hi = Some("hi");
        assert_eq!(earlier(Some(m.clone()), hi, 1_000_000, 5), Earlier::Found(m.clone()));
        assert_eq!(earlier(Some(m.clone()), Some("hello"), 1_000_000, 5), Earlier::Changed);
        assert_eq!(earlier(None, hi, 1_000_000, 999_999), Earlier::Missing);
        assert_eq!(earlier(None, hi, 1_000_000, 1_000_000), Earlier::MaybeSent);
        // Changed in the field since, whatever its text says (#177).
        assert_eq!(earlier(Some(m), None, 1_000_000, 5), Earlier::Changed);
        assert_eq!(earlier(None, None, 1_000_000, 999_999), Earlier::Missing);
    }

    /// A move that answers with another text was changed meanwhile: no success.
    #[test]
    fn a_moved_attempt_counts_only_with_its_text() {
        assert_eq!(still(message(2_000, "hi"), "hi"), Ok(message(2_000, "hi")));
        assert_eq!(
            still(message(2_000, "changed"), "hi"),
            Err(cmd::SCHEDULE_CHANGED.to_owned())
        );
    }

    #[test]
    fn nothing_goes_as_another_account() {
        let (me, other) = (UserId("me".into()), UserId("other".into()));
        assert_eq!(same_account(&me, &me), Ok(()));
        assert_eq!(same_account(&me, &other), Err(cmd::SCHEDULE_OTHER_ACCOUNT.to_owned()));
    }

    #[test]
    fn a_text_answered_as_it_was_is_not_taken() {
        assert!(text_taken(&message(1, "new "), "new"));
        assert!(!text_taken(&message(1, "old"), "new"));
    }
}
