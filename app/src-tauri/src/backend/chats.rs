//! Chats and people: profiles, direct chats, search, channels and their members, the synced chat
//! settings (notifications, folders, stars), browsing and joining public channels.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use mostik_core::{Chat, ChatId, ChatKind, Message, NotifyLevel, Timestamp, User, UserId};
use mostik_ipc::cmd::{
    self, Args, ChatArgs, ChatLinkArgs, CreateChannelArgs, DirectorySearchArgs, FoldersArgs, GuidArgs, JoinLinkedArgs,
    MembersArgs, MessageSearchArgs, NotifyLevelArgs, Out, PeopleSearchArgs, SearchFilter, StarArgs, UpdateChatArgs,
};
use mostik_ipc::{ChatDetails, DirectoryHits, FoundMessages, LinkAnswer, LinkedChat};
use mostik_yandex::clock;
use mostik_yandex::web::{WebClient, WebError};
use mostik_yandex::wire::HistoryRequest;
use mostik_yandex::{convert, stickers};
use reqwest::StatusCode;
use serde_json::{Value, json};
use tauri::{AppHandle, Manager};

use super::{AppState, Live, Shared, fill_profiles, live, note_files, rpc, rpc_ok, service, web_error};

/// A person's profile for the "Profile" panel.
#[tauri::command]
pub async fn user_profile(
    state: tauri::State<'_, AppState>,
    args: Args<cmd::UserProfile>,
) -> Result<Out<cmd::UserProfile>, String> {
    let GuidArgs { guid: UserId(guid) } = args;
    let live = live(&state).await?;
    let mut web = live.web.clone_light();
    let v = web
        .rpc("get_users_data", json!({ "guids": [guid] }))
        .await
        .map_err(|e| e.to_string())?;
    convert::profiles(&v)
        .into_iter()
        .next()
        .ok_or_else(|| "profile not found".to_owned())
}

/// Direct chat with a person: existing or new (`create_private_chat` is idempotent), with the
/// person's name and photo from the directory: a new chat and its peer are not in the UI's list yet.
#[tauri::command]
pub async fn open_dm(state: tauri::State<'_, AppState>, args: Args<cmd::OpenDm>) -> Result<Out<cmd::OpenDm>, String> {
    let GuidArgs { guid: UserId(guid) } = args;
    let live = live(&state).await?;
    let mut web = live.web.clone_light();
    let v = web
        .rpc("create_private_chat", json!({ "guid": guid }))
        .await
        .map_err(|e| e.to_string())?;
    let id = v
        .pointer("/data/chat/chat_id")
        .and_then(Value::as_str)
        .ok_or_else(|| format!("Telemost did not open the chat: {:?}", v.pointer("/data/code")))?;
    let chat = Chat {
        member_count: 2,
        ..Chat::new(ChatId(id.to_owned()), convert::chat_kind(id, Some(&live.me), false))
    };
    let peer = match &chat.kind {
        ChatKind::Direct { peer } => peer.clone(),
        _ => live.me.clone(),
    };
    let mut users = [User::named(peer, "")];
    fill_profiles(&live.web, &mut users).await;
    let [mut peer] = users;
    if let Ok(mut sh) = live.shared.lock() {
        if !peer.has_name()
            && let Some(name) = sh.names.get(&peer.id.0)
        {
            peer.display_name = name.clone();
        }
        // A chat without a name is not recorded: the `StateSync` about it or its first message
        // fetches it again, and the name with it, for the list and the notifications.
        if peer.has_name() {
            sh.learn_names([&peer]);
            let title = mostik_core::notification_title(&chat, Some(&peer.display_name));
            sh.note_chat(&chat, title);
        }
    }
    if !peer.has_name() {
        peer.display_name = mostik_core::UNKNOWN_USER.into();
    }
    Ok(mostik_ipc::DirectChat { chat, peer })
}

/// How long the chat list waits for Telemost to tell whether the groups it does not tell of are
/// open: it is asked while the profiles are filled, and the connection is not in place meanwhile.
const VISIBILITY_TIME: Duration = Duration::from_secs(3);

/// Whether groups are open, as Telemost told it in session `generation` of account `me`: the chat
/// list may not tell it (see [`convert::visibility`]), and a connection again takes it from here.
#[derive(Default)]
pub(super) struct KnownVisibility {
    generation: u64,
    me: String,
    open: BTreeMap<ChatId, bool>,
}

impl KnownVisibility {
    /// What is known for session `generation` of account `me`; nothing for another.
    fn of(&mut self, generation: u64, me: &UserId) -> Option<&mut BTreeMap<ChatId, bool>> {
        (self.generation == generation && self.me == me.0).then_some(&mut self.open)
    }
}

/// A connection of account `me` in session `generation` begins: what is known goes on for the same
/// session and account and starts afresh for another, unless the session has ended.
pub(super) fn begin_visibility(state: &AppState, generation: u64, me: &UserId) {
    if !state.session.is_current(generation) {
        return;
    }
    if let Ok(mut known) = state.visibility.lock()
        && known.of(generation, me).is_none()
    {
        *known = KnownVisibility {
            generation,
            me: me.0.clone(),
            open: BTreeMap::new(),
        };
    }
}

/// Whether group `id` is open, as known in session `generation` of account `me`.
#[cfg(test)]
pub(super) fn known_visibility(state: &AppState, generation: u64, me: &UserId, id: &ChatId) -> Option<bool> {
    let mut known = state.visibility.lock().ok()?;
    known.of(generation, me)?.get(id).copied()
}

/// Notes whether groups are open, as Telemost told it in session `generation` of account `me`
/// (taken before asking): an answer that comes after the session or the account changed is of
/// no use and changes nothing.
pub(super) fn remember_visibility(
    state: &AppState,
    generation: u64,
    me: &UserId,
    told: impl IntoIterator<Item = (ChatId, bool)>,
) {
    if !state.session.is_current(generation) {
        return;
    }
    if let Ok(mut known) = state.visibility.lock()
        && let Some(open) = known.of(generation, me)
    {
        open.extend(told);
    }
}

/// The start of settling whether the groups of the chat list `data` are open: a connection of
/// account `me` (when known) in session `generation` notes what the list tells and takes out the
/// groups it does not tell of (`HistoryData::visibility_unknown`) to ask about
/// ([`ask_visibility_briefly`]) and give to [`settle_visibility`], but the `service` chats.
pub(super) fn listed_visibility(
    state: &AppState,
    generation: u64,
    me: Option<&UserId>,
    data: &mut convert::HistoryData,
    service: &[ChatId],
) -> BTreeSet<ChatId> {
    let mut unknown = std::mem::take(&mut data.visibility_unknown);
    if let Some(me) = me {
        begin_visibility(state, generation, me);
        let told = data
            .chats
            .iter()
            .filter(|ch| !unknown.contains(&ch.id) && !ch.id.is_meeting());
        let told = told.filter_map(|ch| match ch.kind {
            ChatKind::Group { public } => Some((ch.id.clone(), public)),
            _ => None,
        });
        remember_visibility(state, generation, me, told.collect::<Vec<_>>());
    }
    // A service chat is not shown: not asked about.
    for id in service {
        unknown.remove(id);
    }
    unknown
}

/// What Telemost tells of whether the groups `unknown` are open, asked once unless it wants fewer
/// requests, for [`VISIBILITY_TIME`] at most; nothing when there is nothing to ask.
pub(super) async fn ask_visibility_briefly(web: &mut WebClient, unknown: &BTreeSet<ChatId>) -> Vec<(ChatId, bool)> {
    if unknown.is_empty() || WebClient::throttled().is_some() {
        return vec![];
    }
    match tokio::time::timeout(VISIBILITY_TIME, ask_visibility(web, unknown)).await {
        Ok(Ok(told)) => told,
        Ok(Err(e)) => {
            eprintln!("chat visibility: {e}");
            vec![]
        }
        Err(_) => {
            eprintln!("chat visibility: no answer in {} s", VISIBILITY_TIME.as_secs());
            vec![]
        }
    }
}

/// Asks Telemost once whether the groups `unknown` are open: what it tells of them. Without a token
/// (the connection got none yet), it is asked for first.
async fn ask_visibility(web: &mut WebClient, unknown: &BTreeSet<ChatId>) -> Result<Vec<(ChatId, bool)>, String> {
    if !web.has_token() {
        web.fetch_token().await.map_err(|e| e.to_string())?;
    }
    let ids: Vec<&str> = unknown.iter().map(|id| id.0.as_str()).collect();
    let args = json!({ "chat_ids": ids, "dont_fill_chat_members": true });
    let v = web
        .rpc_unrepeated("get_chats_info", args)
        .await
        .map_err(|e| e.to_string())?;
    rpc_ok(&v)?;
    Ok(convert::visibility(&v, unknown))
}

/// Gives the groups among `chats` whose list did not tell whether they are open (`unknown`) what
/// Telemost `told` now, or else what is known in session `generation` of account `me`; the rest
/// stay closed. What it told is noted for later connections.
pub(super) fn settle_visibility(
    state: &AppState,
    generation: u64,
    me: Option<&UserId>,
    told: Vec<(ChatId, bool)>,
    unknown: &BTreeSet<ChatId>,
    chats: &mut [Chat],
) {
    let mut open = BTreeMap::new();
    if let Some(me) = me {
        remember_visibility(state, generation, me, told.iter().cloned());
        if let Ok(mut known) = state.visibility.lock()
            && let Some(known) = known.of(generation, me)
        {
            open.extend(
                known
                    .iter()
                    .filter(|(id, _)| unknown.contains(*id))
                    .map(|(id, o)| (id.clone(), *o)),
            );
        }
    }
    open.extend(told);
    for ch in chats.iter_mut().filter(|ch| unknown.contains(&ch.id)) {
        if let (Some(open), ChatKind::Group { public }) = (open.get(&ch.id), &mut ch.kind) {
            *public = *open;
        }
    }
}

/// Group details from `get_chats_info` (`{chat_ids: [...]}`).
pub(super) async fn chat_info_raw(live: &Live, chat_id: &str) -> Result<Value, String> {
    let v = rpc(live, "get_chats_info", json!({ "chat_ids": [chat_id] })).await?;
    v.pointer("/data/chats/0")
        .cloned()
        .ok_or_else(|| "Telemost did not return the chat details".to_owned())
}

/// Current chat version: Telemost rejects changes without it.
async fn chat_version(live: &Live, chat_id: &str) -> Result<u64, String> {
    chat_info_raw(live, chat_id)
        .await?
        .get("version")
        .and_then(Value::as_u64)
        .ok_or_else(|| "could not get the chat version".to_owned())
}

/// [`ChatDetails`] from a `get_chats_info` item. The user's role is the one it names: in its
/// `chat_member` first, as the web client reads it, then its own. Rights with no role named say
/// nothing of it: "", and the UI goes by the chat list.
fn chat_details_from(info: &Value) -> ChatDetails {
    let text = |k: &str| info.get(k).and_then(Value::as_str).unwrap_or_default().to_owned();
    fn named(v: Option<&Value>) -> Option<&str> {
        v.and_then(Value::as_str).filter(|r| !r.is_empty())
    }
    let role = named(info.pointer("/chat_member/role"))
        .or_else(|| named(info.get("role")))
        .unwrap_or_default()
        .to_owned();
    ChatDetails {
        name: text("name"),
        description: text("description"),
        role,
        member_count: info.get("members_count").and_then(convert::uint).unwrap_or(0),
    }
}

#[tauri::command]
pub async fn chat_details(
    state: tauri::State<'_, AppState>,
    args: Args<cmd::ChatDetails>,
) -> Result<Out<cmd::ChatDetails>, String> {
    let ChatArgs {
        chat_id: ChatId(chat_id),
    } = args;
    let live = live(&state).await?;
    Ok(chat_details_from(&chat_info_raw(&live, &chat_id).await?))
}

/// The chat a Telemost link names (`get_chats_info` by its ID, invite hash or alias, as the web
/// client asks), as the user may see it, for opening the link in Mostik.
#[tauri::command]
pub async fn chat_by_link(
    state: tauri::State<'_, AppState>,
    args: Args<cmd::ChatByLink>,
) -> Result<Out<cmd::ChatByLink>, String> {
    let params = match &args {
        ChatLinkArgs::Id(ChatId(id)) => json!({ "chat_ids": [id] }),
        ChatLinkArgs::InviteHash(hash) => json!({ "invite_hash": hash }),
        ChatLinkArgs::Alias(alias) => json!({ "alias": alias }),
    };
    let live = live(&state).await?;
    let reply = live.web.clone_light().rpc("get_chats_info", params).await;
    let mut answer = linked_chat(reply, &live.me, &args)?;
    if let LinkAnswer::Found(linked) = &mut answer {
        linked.connection = connection_of(&live);
        // A chat the user is in that Mostik did not know of goes into the list with its people.
        if linked.member {
            linked.users = super::events::peer_of(&live, &linked.chat).await;
            note_chat(&live, &linked.chat);
        }
    }
    Ok(answer)
}

/// The number of connection `live` (see [`Shared::connection`]).
fn connection_of(live: &Live) -> u64 {
    live.shared.lock().map_or(0, |sh| sh.connection)
}

/// The chat of a `get_chats_info` answer for link `asked` ([`chat_by_link`]), checked as the web
/// client checks it: the chat of an ID is that chat, that of an invite hash has that hash. The
/// user is in a direct chat Telemost shows them, and in a group or channel by their role. The user may join a
/// public chat they have the `join` right in, by Telemost's invite hash of it, as the web client's
/// "Join" does; by a link with its invite hash, any chat they have it in: a closed group stays
/// closed to a link by its ID. A refusal or no chat is [`LinkAnswer::Unavailable`]. An answer
/// Mostik does not read (a join wall, a refusal of an invite it does not know, a chat the user is
/// neither in nor may join) is [`LinkAnswer::Elsewhere`]. Only a failure to ask is an error.
fn linked_chat(reply: Result<Value, WebError>, me: &UserId, asked: &ChatLinkArgs) -> Result<LinkAnswer, String> {
    let invite = match asked {
        ChatLinkArgs::InviteHash(hash) => Some(hash),
        ChatLinkArgs::Id(_) | ChatLinkArgs::Alias(_) => None,
    };
    // What the web client would show and Mostik does not, for an invite.
    let unread = if invite.is_some() {
        LinkAnswer::Elsewhere { chat_id: None }
    } else {
        LinkAnswer::Unavailable
    };
    let v = match reply {
        Ok(v) => v,
        Err(WebError::NotFound { .. }) => return Ok(LinkAnswer::Unavailable),
        Err(WebError::InvalidRpcBody { status, .. }) if matches!(status.as_u16(), 403 | 404) => {
            return Ok(LinkAnswer::Unavailable);
        }
        Err(e) => return Err(e.to_string()),
    };
    if v.pointer("/data/code").and_then(Value::as_str) == Some("joinwall_is_enabled") {
        let chat_id = v.pointer("/data/chat_info/chat_id").and_then(Value::as_str);
        return Ok(LinkAnswer::Elsewhere {
            chat_id: chat_id.map(|id| ChatId(id.to_owned())),
        });
    }
    if rpc_ok(&v).is_err() {
        return Ok(unread);
    }
    let Some(info) = v.pointer("/data/chats/0") else {
        return Ok(LinkAnswer::Unavailable);
    };
    let Some(chat) = convert::chat_from_info(info, Some(me)) else {
        return Ok(unread);
    };
    let hash = info.get("invite_hash").and_then(Value::as_str);
    let named = match asked {
        ChatLinkArgs::Id(id) => chat.id == *id,
        ChatLinkArgs::InviteHash(asked) => hash == Some(asked.as_str()),
        ChatLinkArgs::Alias(_) => true,
    };
    if !named || service::is_service_chat(&chat) {
        return Ok(LinkAnswer::Unavailable);
    }
    let may_join = convert::info_has_right(info, "join");
    // A direct chat Telemost shows the user is theirs; in a group or channel, their role says.
    let member = match &chat.kind {
        ChatKind::Direct { .. } | ChatKind::Notes => true,
        ChatKind::Group { .. } | ChatKind::Broadcast => convert::info_in_chat(info),
    };
    let joinable = !member && may_join && (invite.is_some() || convert::info_public(info).unwrap_or(false));
    if !member && !joinable {
        return Ok(LinkAnswer::Elsewhere { chat_id: Some(chat.id) });
    }
    // The link's own, or Telemost's of a public chat.
    let invite_hash = match invite {
        Some(asked) => Some(asked.clone()),
        None => hash.filter(|h| joinable && !h.is_empty()).map(str::to_owned),
    };
    Ok(LinkAnswer::Found(Box::new(LinkedChat {
        chat,
        member,
        users: vec![],
        joinable,
        invite_hash,
        connection: 0,
    })))
}

/// People search for invitations. Without `chat_id` the search is relative to the notes chat.
#[tauri::command]
pub async fn search_people(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    args: Args<cmd::SearchPeople>,
) -> Result<Out<cmd::SearchPeople>, String> {
    let PeopleSearchArgs { query, chat_id } = args;
    let live = live(&state).await?;
    let chat = chat_id.map_or_else(|| convert::notes_chat_id(&live.me).0, |c| c.0);
    let mut web = live.web.clone_light();
    let v = web
        .rpc(
            "get_members_and_contacts_suggest",
            json!({ "query": query, "chat_id": chat, "limit": 20 }),
        )
        .await
        .map_err(|e| web_error(&app, e))?;
    rpc_ok(&v)?;
    Ok(convert::profiles(&v))
}

/// Most messages a search brings: Telemost gives one page, newest first, as long as asked.
const FOUND_MAX: u32 = 100;

/// Message search (HTTP RPC `search`). With organization `org`, one request covers all its chats
/// (checked on 2026-11-22: without `organization_id` the search finds almost nothing, without
/// `chat_id` it covers every chat); without one, the given chats are asked one by one, at most 20.
/// The filter goes as the web client's `messages_filter`.
#[tauri::command]
pub async fn search_messages(
    state: tauri::State<'_, AppState>,
    args: Args<cmd::SearchMessages>,
) -> Result<Out<cmd::SearchMessages>, String> {
    let MessageSearchArgs {
        query,
        chat_ids,
        org,
        filter,
    } = args;
    let live = live(&state).await?;
    let mut params = json!({ "query": query, "entities": ["messages"] });
    if let Some(f) = messages_filter(&filter) {
        params["messages_filter"] = f;
    }
    let jobs: Vec<Value> = match org {
        Some(org) => {
            let mut p = params.clone();
            p["limit"] = json!(FOUND_MAX);
            p["organization_id"] = json!(org);
            vec![p]
        }
        None => chat_ids
            .into_iter()
            .take(20)
            .map(|ChatId(chat)| {
                let mut p = params.clone();
                p["limit"] = json!(10);
                p["chat_id"] = json!(chat);
                p
            })
            .collect(),
    };
    let jobs = jobs.into_iter().map(|p| rpc(&live, "search", p));
    let mut found = search_results(futures_util::future::join_all(jobs).await, &live.me);
    if query.trim().is_empty() {
        drop_deleted(&live, &mut found.messages).await;
    }
    note_files(&state, &live, &found.messages);
    Ok(found)
}

/// Keep successful replies when searching chat by chat, but report an incomplete search.
fn search_results(replies: Vec<Result<Value, String>>, me: &UserId) -> FoundMessages {
    let mut found = FoundMessages::default();
    for reply in replies {
        let v = match reply {
            Ok(v) => v,
            Err(e) => {
                found.error.get_or_insert(e);
                continue;
            }
        };
        let (m, u) = convert::search_messages(&v, Some(me));
        found.messages.extend(m);
        for x in u {
            match found.users.iter_mut().find(|y| y.id == x.id) {
                Some(known) => {
                    known.fill_gaps(x);
                }
                None => found.users.push(x),
            }
        }
    }
    found
}

/// How many chats are asked at the same time to check what a search found: the answers of a hundred at
/// once come too late to count, and hold up all else on the connection.
const CHECKED_AT_ONCE: usize = 8;

/// How long a search waits for the check of what it found: what is not checked by then stays.
const CHECK_TIMEOUT: Duration = Duration::from_secs(15);

/// How many messages of a chat are asked for to check what a search found in it.
const CHECKED_PAGE: u32 = 50;

/// Leaves out the messages that are deleted. Asked for a filter alone ("mine", "important" with no
/// words), Telemost still lists deleted messages (seen on 2026-11-22; words find none of them), so
/// each chat's history is asked for the messages up to the newest one found there. One older
/// than that page, or in a chat whose history did not come (in time), stays.
async fn drop_deleted(live: &Live, messages: &mut Vec<Message>) {
    let mut newest: BTreeMap<String, Timestamp> = BTreeMap::new();
    for m in messages.iter() {
        if let Ok(chat) = super::target_chat(&m.chat_id.0, m.thread_parent) {
            let ts = newest.entry(chat).or_default();
            *ts = (*ts).max(m.ts);
        }
    }
    let pages = newest.into_iter().map(|(chat, ts)| async move {
        let page = live
            .xiva
            .call(
                "history",
                &HistoryRequest::page(&chat, CHECKED_PAGE, Some(ts + 1)),
                super::messages::HISTORY_TIMEOUT_S,
            )
            .await
            .ok()
            // One with an error does not tell what is there: nothing is dropped by it.
            .filter(|body| body.get("Chats").is_some() && !convert::reports_error(body))?;
        let records = page
            .pointer("/Chats/0/Messages")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        // A page shorter than asked for goes back to the start of the chat.
        let from = match records >= CHECKED_PAGE as usize {
            true => convert::oldest_record(&page).unwrap_or(Timestamp::MAX),
            false => 0,
        };
        let kept: BTreeSet<Timestamp> = convert::from_history(&page, Some(&live.me))
            .messages
            .iter()
            .map(|m| m.ts)
            .collect();
        Some((chat, (from, kept)))
    });
    let checked: BTreeMap<String, (Timestamp, BTreeSet<Timestamp>)> = futures_util::stream::iter(pages)
        .buffer_unordered(CHECKED_AT_ONCE)
        .filter_map(std::future::ready)
        .take_until(tokio::time::sleep(CHECK_TIMEOUT))
        .collect()
        .await;
    messages.retain(|m| {
        let Ok(chat) = super::target_chat(&m.chat_id.0, m.thread_parent) else {
            return true;
        };
        match checked.get(&chat) {
            Some((from, kept)) if m.ts >= *from => kept.contains(&m.ts),
            _ => true,
        }
    });
}

/// The web client's `messages_filter`: `{sender: guid, is_important: true}`, or nothing.
fn messages_filter(filter: &SearchFilter) -> Option<Value> {
    if filter.is_empty() {
        return None;
    }
    let mut f = json!({});
    if let Some(UserId(sender)) = &filter.sender {
        f["sender"] = json!(sender);
    }
    if filter.important {
        f["is_important"] = json!(true);
    }
    Some(f)
}

/// "Find a conversation" beyond the user's list: the public channels and people of organization
/// `org` whose name has the query (the global `search`), and the public channels Telemost
/// recommends that have it in their name (`get_recommended_chats`): the search may leave out
/// the channels the user is not in.
#[tauri::command]
pub async fn search_directory(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    args: Args<cmd::SearchDirectory>,
) -> Result<Out<cmd::SearchDirectory>, String> {
    let DirectorySearchArgs { query, org } = args;
    let live = live(&state).await?;
    let org = org.or_else(|| live.shared.lock().ok().and_then(|sh| sh.orgs.first().copied()));
    let Some(org) = org else {
        return Ok(DirectoryHits {
            chats: vec![],
            people: vec![],
        });
    };
    let (mut web, mut web2) = (live.web.clone_light(), live.web.clone_light());
    let (found, recommended) = futures_util::future::join(
        web.rpc(
            "search",
            json!({ "query": query, "limit": 20, "entities": ["chats", "users"], "organization_id": org }),
        ),
        web2.rpc("get_recommended_chats", json!({ "limit": 50 })),
    )
    .await;
    let found = found.map_err(|e| web_error(&app, e))?;
    rpc_ok(&found)?;
    let needle = query.trim().to_lowercase();
    let recommended = recommended.ok().filter(|v| rpc_ok(v).is_ok());
    let named = |c: &&Value| {
        c.get("name")
            .and_then(Value::as_str)
            .is_some_and(|n| n.to_lowercase().contains(&needle))
    };
    let mut chats: Vec<Chat> = Vec::new();
    let candidates = convert::search_items(&found, "chats").chain(
        recommended
            .iter()
            .flat_map(|v| v.pointer("/data/chats").and_then(Value::as_array).into_iter().flatten())
            .filter(named),
    );
    for chat in candidates.filter_map(|c| rpc_chat(c, &live.me)) {
        let in_org = chat.organizations.is_empty() || chat.organizations.contains(&org);
        if chat.kind == (ChatKind::Group { public: true })
            && in_org
            && !service::is_service_chat(&chat)
            && !chats.iter().any(|c| c.id == chat.id)
        {
            chats.push(chat);
        }
    }
    let mut people: Vec<User> = Vec::new();
    for p in convert::search_items(&found, "users").filter_map(convert::profile) {
        if p.id != live.me && !p.display_name.is_empty() && !people.iter().any(|u| u.id == p.id) {
            people.push(User {
                title: p.position,
                avatar: p.avatar,
                ..User::named(p.id, p.display_name)
            });
        }
    }
    // The search gives no photos: the directory does.
    fill_profiles(&live.web, &mut people).await;
    Ok(DirectoryHits { chats, people })
}

/// New group (a channel in Slack terms). You are a member and the admin.
#[tauri::command]
pub async fn create_channel(
    state: tauri::State<'_, AppState>,
    args: Args<cmd::CreateChannel>,
) -> Result<Out<cmd::CreateChannel>, String> {
    let CreateChannelArgs {
        name,
        description,
        members,
        public,
    } = args;
    // Of the session asked in: an answer that comes after it ended is not remembered.
    let generation = state.session.current();
    let live = live(&state).await?;
    let mut all = vec![live.me.0.clone()];
    all.extend(members.into_iter().map(|m| m.0).filter(|m| m != &live.me.0));
    let v = rpc(
        &live,
        "create_chat",
        json!({ "name": name, "members": all, "channel": false, "public": public }),
    )
    .await?;
    let id = v
        .pointer("/data/chat_id")
        .and_then(Value::as_str)
        .ok_or("Telemost did not return the chat ID")?
        .to_owned();
    // Known at once: the `StateSync` about the new chat does not fetch it again.
    if let Ok(mut sh) = live.shared.lock() {
        sh.titles
            .entry(id.clone())
            .or_insert_with(|| mostik_core::group_label(&name));
    }
    // Description and visibility go through `set_chat_info`, as in the web client (field `public`).
    // The channel is there whether they are taken or not: an error would have the user make another one.
    let mut told_all = true;
    if !description.trim().is_empty() || public {
        let version = v.pointer("/data/version").and_then(Value::as_u64).unwrap_or(0);
        let set = rpc(
            &live,
            "set_chat_info",
            json!({ "chat_id": id, "version": version, "name": name, "description": description, "public": public }),
        );
        if let Err(e) = set.await {
            eprintln!("channel created, but its description and visibility were not saved: {e}");
            told_all = false;
        }
    }
    // Name and description as the server saved them.
    let info = chat_info_raw(&live, &id).await.unwrap_or(Value::Null);
    let server_name = info
        .get("name")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or(name);
    let server_desc = info
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or(if told_all { &description } else { "" })
        .to_owned();
    let told = convert::info_public(&info);
    if let Some(open) = told {
        remember_visibility(&state, generation, &live.me, [(ChatId(id.clone()), open)]);
    }
    // With no answer now, what Telemost took is as it was asked for.
    let server_public = told.unwrap_or(told_all && public);
    if public && !server_public {
        eprintln!("channel created, but Telemost did not make it public");
    }
    let chat = Chat {
        name: server_name,
        description: (!server_desc.trim().is_empty()).then_some(server_desc),
        member_count: info
            .get("members_count")
            .and_then(Value::as_u64)
            .map_or(convert::count32(all.len() as u64), convert::count32),
        last_ts: clock::now_mcs(),
        ..Chat::new(ChatId(id), ChatKind::Group { public: server_public })
    };
    note_chat(&live, &chat);
    Ok(chat)
}

#[tauri::command]
pub async fn chat_members(
    state: tauri::State<'_, AppState>,
    args: Args<cmd::ChatMembers>,
) -> Result<Out<cmd::ChatMembers>, String> {
    let ChatArgs {
        chat_id: ChatId(chat_id),
    } = args;
    let live = live(&state).await?;
    let v = rpc(&live, "get_chat_members", json!({ "chat_id": chat_id, "limit": 200 })).await?;
    Ok(convert::members(&v))
}

/// Adds (`add = true`) or removes members.
#[tauri::command]
pub async fn change_members(
    state: tauri::State<'_, AppState>,
    args: Args<cmd::ChangeMembers>,
) -> Result<Out<cmd::ChangeMembers>, String> {
    let MembersArgs {
        chat_id: ChatId(chat_id),
        guids,
        add,
    } = args;
    let live = live(&state).await?;
    let version = chat_version(&live, &chat_id).await?;
    let users = if add {
        json!({ "add": guids })
    } else {
        json!({ "remove": guids })
    };
    rpc(
        &live,
        "change_chat_members",
        json!({ "chat_id": chat_id, "version": version, "users": users, "role": "member" }),
    )
    .await
    .map(drop)
}

#[tauri::command]
pub async fn update_chat(
    state: tauri::State<'_, AppState>,
    args: Args<cmd::UpdateChat>,
) -> Result<Out<cmd::UpdateChat>, String> {
    let UpdateChatArgs {
        chat_id: ChatId(chat_id),
        name,
        description,
    } = args;
    let live = live(&state).await?;
    // Pass the visibility as is: without the `public` field the server may make a public channel private.
    let current = chat_info_raw(&live, &chat_id).await?;
    let version = current
        .get("version")
        .and_then(Value::as_u64)
        .ok_or("could not get the chat version")?;
    let public = convert::info_public(&current).unwrap_or(false);
    rpc(
        &live,
        "set_chat_info",
        json!({ "chat_id": chat_id, "version": version, "name": name, "description": description, "public": public }),
    )
    .await?;
    // Return what the server actually saved: that is what the UI shows.
    Ok(chat_details_from(&chat_info_raw(&live, &chat_id).await?))
}

#[tauri::command]
pub async fn leave_chat(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    args: Args<cmd::LeaveChat>,
) -> Result<Out<cmd::LeaveChat>, String> {
    let ChatArgs {
        chat_id: ChatId(chat_id),
    } = args;
    let live = live(&state).await?;
    let version = chat_version(&live, &chat_id).await?;
    rpc(&live, "leave", json!({ "chat_id": chat_id, "version": version })).await?;
    if let Ok(mut sh) = live.shared.lock() {
        sh.forget_title(&chat_id);
    }
    super::plugins::forget_chat(&app, &chat_id);
    Ok(())
}

/// A chat joined or created after the start (see [`Shared::note_chat`](super::Shared::note_chat)).
fn note_chat(live: &Live, chat: &Chat) {
    if let Ok(mut sh) = live.shared.lock() {
        sh.note_chat(chat, mostik_core::notification_title(chat, None));
    }
}

enum BucketError {
    Web(WebError),
    Refused { reason: String, status: Option<StatusCode> },
    Contended,
}

impl From<BucketError> for String {
    fn from(error: BucketError) -> Self {
        match error {
            BucketError::Web(e) => e.to_string(),
            BucketError::Refused { reason, .. } => reason,
            BucketError::Contended => {
                "Telemost did not accept the setting: it is being changed on another device at the same time".into()
            }
        }
    }
}

fn folder_save_error(error: BucketError) -> String {
    match error {
        BucketError::Contended => cmd::FOLDERS_STALE.into(),
        BucketError::Web(ref e)
            if matches!(e, WebError::TooMany { .. } | WebError::Unauthorized)
                || matches!(e, WebError::Http(http) if !http.is_builder())
                || e.is_transient() =>
        {
            eprintln!("saving chat folders: {e}");
            cmd::FOLDERS_RETRY.into()
        }
        BucketError::Refused {
            reason,
            status: Some(status),
        } if status.is_server_error() => {
            eprintln!("saving chat folders: HTTP {status}, {reason}");
            cmd::FOLDERS_RETRY.into()
        }
        other => other.into(),
    }
}

/// Reads a synced setting and its version, applies `change` and writes the bucket back whole.
/// Retries on a version conflict.
/// If the edit declines the current base, returns that fresh value without a write.
async fn update_bucket(
    live: &Live,
    name: &str,
    change: impl Fn(&mut Value, Option<u64>) -> bool,
) -> Result<(Value, bool), BucketError> {
    let mut web = live.web.clone_light();
    for _ in 0..3 {
        let v = web.buckets().await.map_err(BucketError::Web)?;
        rpc_ok(&v).map_err(|reason| BucketError::Refused { reason, status: None })?;
        let bucket = convert::bucket(&v, name);
        let mut value = bucket
            .and_then(|b| b.get("bucket_value"))
            .cloned()
            .filter(Value::is_object)
            .unwrap_or_else(|| json!({}));
        let version = bucket.and_then(|b| b.get("version")).and_then(Value::as_u64);
        if !change(&mut value, version) {
            return Ok((value, false));
        }
        let (status, reply) = web
            .rpc_with_status(
                "set_bucket",
                json!({ "bucket_name": name, "bucket_value": value, "version": version.unwrap_or(0) }),
            )
            .await
            .map_err(BucketError::Web)?;
        if bucket_write_conflicted(status, &reply)? {
            continue;
        }
        return Ok((value, true));
    }
    Err(BucketError::Contended)
}

#[tauri::command]
pub async fn sticker_packs(
    state: tauri::State<'_, AppState>,
    args: Args<cmd::StickerPacks>,
) -> Result<Out<cmd::StickerPacks>, String> {
    let live = live(&state).await?;
    live.web.sticker_packs(&args).await.map_err(|e| e.to_string())
}

async fn read_sticker_list(live: &Live) -> Result<Out<cmd::GetStickerList>, String> {
    let buckets = live.web.clone_light().buckets().await.map_err(|e| e.to_string())?;
    rpc_ok(&buckets)?;
    stickers::from_buckets(&buckets).map_err(String::from)
}

#[tauri::command]
pub async fn get_sticker_list(state: tauri::State<'_, AppState>) -> Result<Out<cmd::GetStickerList>, String> {
    let live = live(&state).await?;
    read_sticker_list(&live).await
}

/// Change membership only. A concurrent edit gets a fresh base on every attempt.
#[tauri::command]
pub async fn set_sticker_pack(
    state: tauri::State<'_, AppState>,
    args: Args<cmd::SetStickerPack>,
) -> Result<Out<cmd::SetStickerPack>, String> {
    let live = live(&state).await?;
    if !mostik_core::stickers::valid_pack_id(&args.id)
        || live
            .web
            .page
            .as_ref()
            .is_some_and(|p| p.stickers.disabled || p.stickers.override_ids.is_some())
    {
        return Err(cmd::REQUEST_REJECTED.into());
    }
    update_bucket(&live, stickers::BUCKET, |v, version| {
        stickers::edit_sticker_list(v, version, &args.id, args.add)
    })
    .await?;
    // Do not guess the new version or overwrite a newer push with the local edit.
    let now = read_sticker_list(&live).await?.ok_or(cmd::REQUEST_REJECTED)?;
    if now.ids.contains(&args.id) != args.add {
        return Err(cmd::REQUEST_REJECTED.into());
    }
    Ok(now)
}

/// A version conflict allows another read of the bucket. Other server errors leave the
/// outcome uncertain and let the caller decide when to try the edit again.
fn bucket_write_conflicted(status: StatusCode, reply: &Value) -> Result<bool, BucketError> {
    if reply.pointer("/data/code").and_then(Value::as_str) == Some("object_version_is_mismatch") {
        return Ok(true);
    }
    rpc_ok(reply).map_err(|reason| BucketError::Refused {
        reason,
        status: Some(status),
    })?;
    Ok(false)
}

/// What a chat notifies about (the `chat_mutings` bucket).
#[tauri::command]
pub async fn set_notify_level(
    state: tauri::State<'_, AppState>,
    args: Args<cmd::SetNotifyLevel>,
) -> Result<Out<cmd::SetNotifyLevel>, String> {
    let NotifyLevelArgs {
        chat_id: ChatId(chat_id),
        level,
    } = args;
    let live = live(&state).await?;
    put_notify_level(&live, &chat_id, level).await?;
    if let Ok(mut sh) = live.shared.lock() {
        if level == NotifyLevel::All {
            sh.muted.remove(&chat_id);
        } else {
            sh.muted.insert(chat_id, level);
        }
    }
    Ok(())
}

/// Writes what chat `chat_id` notifies about into the `chat_mutings` bucket.
pub(super) async fn put_notify_level(live: &Live, chat_id: &str, level: NotifyLevel) -> Result<(), String> {
    let id = chat_id.to_owned();
    let (mute, mute_mentions) = level.flags();
    update_bucket(live, "chat_mutings", move |v, _| {
        v[&id] = json!({ "mute": mute, "mute_mentions": mute_mentions });
        true
    })
    .await
    .map(drop)
    .map_err(String::from)
}

/// Writes the organization's chat folders (the sidebar sections) into Telemost.
/// Returns the organization's current folders if the editor was stale.
#[tauri::command]
pub async fn save_chat_folders(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    args: Args<cmd::SaveChatFolders>,
) -> Result<Out<cmd::SaveChatFolders>, String> {
    let FoldersArgs { org, base, folders } = args;
    // One at a time: the answer of an earlier save does not come after that of a later one.
    static SAVING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _one = SAVING.lock().await;
    let live = live(&state).await?;
    // Looked at before: the change comes back as an event, which may be here first.
    let moved = super::plugins::chats_moved(&live, &org, &folders);
    let (value, saved) = update_bucket(&live, "folders", |v, _| edit_folders(v, &org, &base, &folders))
        .await
        .map_err(folder_save_error)?;
    let now = convert::chat_folders(&value);
    if let Ok(mut sh) = live.shared.lock() {
        let before = sh.folders.replace(now.clone());
        super::plugins::note_folders(&app, before.as_deref(), &now);
    }
    if saved {
        super::plugins::note_moved(&app, moved);
    }
    Ok(cmd::FolderSave {
        folders: now.into_iter().filter(|f| f.org == org).collect(),
        stale: !saved,
    })
}

fn edit_folders(
    value: &mut Value,
    org: &str,
    base: &[mostik_core::ChatFolder],
    folders: &[mostik_core::ChatFolder],
) -> bool {
    if !convert::chat_folders(value)
        .into_iter()
        .filter(|f| f.org == org)
        .eq(base.iter().cloned())
    {
        return false;
    }
    convert::put_chat_folders(value, org, folders);
    true
}

/// How many times the sections are asked for again, and how long after each other.
const FOLDER_TRIES: u32 = 5;
const FOLDER_PAUSE: Duration = Duration::from_secs(20);

/// Asks for the sidebar sections again when they did not come with the connection: what plugins have in
/// them waits for that.
pub(super) fn learn_folders(app: &AppHandle, generation: u64, live: &Arc<Live>) {
    let unknown = |live: &Live| live.shared.lock().is_ok_and(|sh| sh.folders.is_none());
    if !unknown(live) {
        return;
    }
    let (app, live) = (app.clone(), live.clone());
    tauri::async_runtime::spawn(async move {
        for _ in 0..FOLDER_TRIES {
            tokio::time::sleep(FOLDER_PAUSE).await;
            let current = app.state::<AppState>().session.is_current(generation);
            // Learned for plugins given chats by sections alone: without one, nothing is asked.
            if !current || live.xiva.is_closed() || !unknown(&live) || !super::plugins::may_have_sections(&app) {
                return;
            }
            let Ok(buckets) = live.web.clone_light().buckets().await else {
                continue;
            };
            let value = convert::bucket(&buckets, "folders").map(|b| &b["bucket_value"]);
            let Some(value) = value.filter(|v| v.is_object()) else {
                return;
            };
            let folders = convert::chat_folders(value);
            if let Ok(mut sh) = live.shared.lock()
                && sh.folders.is_none()
            {
                sh.folders = Some(folders.clone());
                super::plugins::note_folders(&app, None, &folders);
            }
            return;
        }
    });
}

/// "Star" / "Unstar" (the `pinned_chats` bucket). Returns the new list.
#[tauri::command]
pub async fn set_starred(
    state: tauri::State<'_, AppState>,
    args: Args<cmd::SetStarred>,
) -> Result<Out<cmd::SetStarred>, String> {
    let StarArgs {
        chat_id: ChatId(chat_id),
        starred,
    } = args;
    let live = live(&state).await?;
    let (value, _) = update_bucket(&live, "pinned_chats", move |v, _| {
        let mut list: Vec<Value> = v
            .get("pinned_chats")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        list.retain(|x| x.as_str() != Some(chat_id.as_str()));
        if starred {
            list.push(json!(chat_id));
        }
        v["pinned_chats"] = json!(list);
        true
    })
    .await?;
    Ok(value["pinned_chats"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(|id| ChatId(id.to_owned()))
        .collect())
}

/// Group from an HTTP RPC response (`get_recommended_chats`, `activate_chat`).
fn rpc_chat(v: &Value, me: &UserId) -> Option<Chat> {
    let id = v.get("chat_id")?.as_str()?;
    // Without the flag, a chat with an invite hash is open ([`convert::info_public`]).
    let public = convert::info_public(v).unwrap_or(false);
    Some(Chat {
        name: v.get("name").and_then(Value::as_str).unwrap_or_default().to_owned(),
        description: v
            .get("description")
            .and_then(Value::as_str)
            .filter(|d| !d.is_empty())
            .map(str::to_owned),
        member_count: convert::count32(v.get("members_count").and_then(Value::as_u64).unwrap_or(0)),
        organizations: v
            .get("organization_ids")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(convert::uint)
            .collect(),
        role: convert::info_role(v),
        ..Chat::new(ChatId(id.to_owned()), convert::chat_kind(id, Some(me), public))
    })
}

/// "Browse channels": public groups recommended by Telemost.
#[tauri::command]
pub async fn recommended_chats(state: tauri::State<'_, AppState>) -> Result<Out<cmd::RecommendedChats>, String> {
    let live = live(&state).await?;
    let v = rpc(&live, "get_recommended_chats", json!({ "limit": 50 })).await?;
    Ok(v.pointer("/data/chats")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|c| rpc_chat(c, &live.me))
        .filter(|c| !service::is_service_chat(c))
        .collect())
}

/// Joins a public group (`activate_chat`, as in the web client).
#[tauri::command]
pub async fn join_chat(
    state: tauri::State<'_, AppState>,
    args: Args<cmd::JoinChat>,
) -> Result<Out<cmd::JoinChat>, String> {
    let ChatArgs {
        chat_id: ChatId(chat_id),
    } = args;
    // Of the session asked in: an answer that comes after it ended is not remembered.
    let generation = state.session.current();
    let live = live(&state).await?;
    let v = rpc(&live, "activate_chat", json!({ "chat_id": chat_id })).await?;
    let info = v.pointer("/data/chat");
    let chat = info
        .and_then(|c| rpc_chat(c, &live.me))
        .ok_or_else(|| "Telemost did not return the chat".to_owned())?;
    // Known for the chat lists of later connections, which may not tell it.
    if let (ChatKind::Group { .. }, Some(open)) = (&chat.kind, info.and_then(convert::info_public)) {
        remember_visibility(&state, generation, &live.me, [(chat.id.clone(), open)]);
    }
    note_chat(&live, &chat);
    Ok(chat)
}

/// Joins the chat of a link the user asked to join ([`chat_by_link`]): by its invite hash
/// (`invite`), as the web client does and as Telemost lets a non-member in, or else
/// (`activate_chat`) as a public chat. Only over the connection the chat was found over, which is
/// still the one when the answer comes ([`joined_answer`]).
#[tauri::command]
pub async fn join_linked(
    state: tauri::State<'_, AppState>,
    args: Args<cmd::JoinLinked>,
) -> Result<Out<cmd::JoinLinked>, String> {
    let JoinLinkedArgs {
        chat_id: ChatId(chat_id),
        invite_hash,
        connection,
    } = args;
    let live = live(&state).await?;
    // Another connection, maybe of another account: the offer was of the one before.
    if connection_of(&live) != connection {
        return Ok(None);
    }
    let left = live.shared.lock().map(|sh| sh.departures(&chat_id)).unwrap_or(0);
    let v = match invite_hash {
        Some(hash) => rpc(&live, "invite", json!({ "invite": hash })).await?,
        None => rpc(&live, "activate_chat", json!({ "chat_id": chat_id })).await?,
    };
    let now = live_now(&state).await.map(|l| connection_of(&l));
    let Ok(mut sh) = live.shared.lock() else {
        return Ok(None);
    };
    joined_answer(&v, &live.me, &chat_id, connection, now, &mut sh, left)
}

/// The connection the backend works over now, if any.
async fn live_now(state: &AppState) -> Option<Arc<Live>> {
    state.live.lock().await.clone()
}

/// What answer `v` to joining chat `expected` over connection `asked` means, now that the
/// connection is `now`: the chat, noted in `sh`, if it is still the connection and the user has
/// not left the chat since they asked (`left` times by then). Another connection gives its own
/// snapshot, which says whether the user is in the chat, and a chat left again is old: `None`.
fn joined_answer(
    v: &Value,
    me: &UserId,
    expected: &str,
    asked: u64,
    now: Option<u64>,
    sh: &mut Shared,
    left: u64,
) -> Result<Option<Chat>, String> {
    let chat = joined_chat(v, me, expected).ok_or_else(|| "Telemost did not return the chat".to_owned())?;
    if now != Some(asked) || sh.connection != asked {
        return Ok(None);
    }
    let title = mostik_core::notification_title(&chat, None);
    Ok(sh.note_joined(&chat, title, left).then_some(chat))
}

/// Chat `expected` of an `invite` or `activate_chat` answer: the web client reads that of `invite`
/// from the data itself, that of `activate_chat` (and the stand's `invite`) from `chat`. Another
/// chat there is none.
fn joined_chat(v: &Value, me: &UserId, expected: &str) -> Option<Chat> {
    let data = v.get("data")?;
    convert::chat_from_info(data.get("chat").unwrap_or(data), Some(me)).filter(|chat| chat.id.0 == expected)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A group the chat list does not tell of keeps the visibility told last in the same session
    /// of the same account, by the list or by Telemost; another session or account starts
    /// afresh, and a late answer of the one before changes nothing of it.
    #[test]
    fn visibility_told_before_lasts_the_session_of_the_account() {
        let state = AppState::default();
        let (me, other) = (UserId("me".into()), UserId("other".into()));
        let a = || ChatId("0/0/a".into());
        // One connection: its chat list, with `IsPublic` of the group or without, what Telemost
        // tells when asked, and the kind the group gets.
        let connect = |generation, me: Option<&UserId>, public: Option<bool>, told: Vec<(ChatId, bool)>| {
            let info = match public {
                Some(public) => serde_json::json!({"Name": "a", "IsPublic": public}),
                None => serde_json::json!({"Name": "a"}),
            };
            let list = serde_json::json!({"Chats": [{"ChatId": "0/0/a", "ChatInfo": info}]});
            let mut data = convert::from_history(&list, me);
            let unknown = listed_visibility(&state, generation, me, &mut data, &[]);
            assert_eq!(unknown.contains(&a()), public.is_none());
            settle_visibility(&state, generation, me, told, &unknown, &mut data.chats);
            data.chats[0].kind == ChatKind::Group { public: true }
        };
        let first = state.session.current();
        assert!(!connect(first, Some(&me), None, vec![]));
        assert!(connect(first, Some(&me), Some(true), vec![]));
        assert!(connect(first, Some(&me), None, vec![]));
        assert!(!connect(first, Some(&me), Some(false), vec![]));
        assert!(!connect(first, Some(&me), None, vec![]));
        // Told by Telemost when asked, or when a new chat came.
        assert!(connect(first, Some(&me), None, vec![(a(), true)]));
        assert!(connect(first, Some(&me), None, vec![]));
        remember_visibility(&state, first, &me, [(a(), false)]);
        assert!(!connect(first, Some(&me), None, vec![]));
        remember_visibility(&state, first, &me, [(a(), true)]);
        // Another session starts afresh; a late answer of the one before changes nothing.
        let second = state.session.renew();
        assert!(!connect(second, Some(&me), None, vec![]));
        remember_visibility(&state, second, &me, [(a(), true)]);
        remember_visibility(&state, first, &me, [(a(), false)]);
        assert!(connect(second, Some(&me), None, vec![]));
        // So does another account in the same session; a late answer for the account before
        // neither changes nor starts afresh what is known of this one.
        assert!(!connect(second, Some(&other), None, vec![]));
        remember_visibility(&state, second, &other, [(a(), true)]);
        remember_visibility(&state, second, &me, [(a(), false)]);
        assert!(connect(second, Some(&other), None, vec![]));
        // Without the account known, what Telemost told serves this chat list alone.
        assert!(connect(second, None, None, vec![(a(), true)]));
        assert!(!connect(second, None, None, vec![]));
    }

    /// The role named in `chat_member`, as the web client reads it, wins over the item's own; an item
    /// with only a `role` keeps it. Admins were told "only admins add people" when `chat_member` held
    /// it. Rights with no role named anywhere leave it unknown.
    #[test]
    fn chat_details_read_the_role_from_chat_member_first() {
        let role = |info: Value| chat_details_from(&info).role;
        let member = |role: &str| json!({"role": role, "rights": ["write"], "version": 1});
        assert_eq!(role(json!({"name": "T", "chat_member": member("admin")})), "admin");
        assert_eq!(
            role(json!({"role": "admin", "chat_member": member("member")})),
            "member"
        );
        assert_eq!(
            role(json!({"role": "admin", "rights": ["change"], "role_version": 2})),
            "admin"
        );
        assert_eq!(role(json!({"role": "admin"})), "admin");
        assert_eq!(
            role(json!({"role": "member", "chat_member": {"role": "admin"}})),
            "admin"
        );
        assert_eq!(role(json!({"name": "T"})), "");
        assert_eq!(role(json!({"chat_member": {"rights": ["write"]}})), "");
        assert_eq!(
            role(json!({"chat_member": {"role": "admin"}, "role": "member", "rights": ["write"]})),
            "admin"
        );
    }

    /// A join answered over another connection than the one the chat was found over, or of a chat
    /// left again meanwhile, adds nothing: the new connection's snapshot says what there is.
    #[test]
    fn a_join_applies_only_over_its_connection() {
        let me = UserId("me".into());
        let v = json!({"status": "ok", "data": {"chat": {"chat_id": "0/0/x", "name": "dev", "public": true}}});
        let mut sh = Shared {
            connection: 7,
            ..Shared::default()
        };
        assert_eq!(joined_answer(&v, &me, "0/0/x", 7, Some(8), &mut sh, 0), Ok(None));
        assert_eq!(joined_answer(&v, &me, "0/0/x", 7, None, &mut sh, 0), Ok(None));
        assert!(!sh.titles.contains_key("0/0/x"));
        sh.forget_chat("0/0/x");
        assert_eq!(joined_answer(&v, &me, "0/0/x", 7, Some(7), &mut sh, 0), Ok(None));
        let joined = joined_answer(&v, &me, "0/0/x", 7, Some(7), &mut sh, 1)
            .unwrap()
            .unwrap();
        assert_eq!(joined.id.0, "0/0/x");
        assert!(sh.titles.contains_key("0/0/x"));
        assert!(joined_answer(&v, &me, "0/0/y", 7, Some(7), &mut sh, 1).is_err());
    }

    /// The chat of an `invite` or `activate_chat` answer, wherever it comes: in the data, or under
    /// `chat`. Another chat than the one joined is none.
    #[test]
    fn join_answers_name_their_chat() {
        let me = UserId("me".into());
        let chat = json!({"chat_id": "0/0/x", "name": "dev", "public": true, "members_count": 3});
        for v in [
            json!({"status": "ok", "data": chat}),
            json!({"status": "ok", "data": {"chat": chat}}),
        ] {
            let found = joined_chat(&v, &me, "0/0/x").unwrap();
            assert_eq!(
                (found.id.0.as_str(), found.name.as_str(), found.member_count),
                ("0/0/x", "dev", 3)
            );
            assert_eq!(joined_chat(&v, &me, "0/0/y"), None);
        }
        assert_eq!(joined_chat(&json!({"status": "ok", "data": {}}), &me, "0/0/x"), None);
    }

    /// The chat of a link is checked as the web client checks it, and may be joined from the link
    /// as Telemost lets the user: a public chat by its right, a closed one only by its invite.
    #[test]
    fn linked_chats_say_how_to_join() {
        let me = UserId("me".into());
        let answer = |chat: &Value| Ok(json!({"status": "ok", "data": {"chats": [chat]}}));
        let by_id = |id: &str| ChatLinkArgs::Id(ChatId(id.into()));
        let by_hash = |hash: &str| ChatLinkArgs::InviteHash(hash.into());
        let found = |answer: LinkAnswer| match answer {
            LinkAnswer::Found(linked) => *linked,
            other => panic!("{other:?}"),
        };

        // A public chat, by its ID or alias: joined by Telemost's hash of it, as the web client does.
        let open = json!({"chat_id": "0/0/x", "name": "dev", "public": true, "invite_hash": "pub",
            "rights": ["join", "read"]});
        let linked = found(linked_chat(answer(&open), &me, &by_id("0/0/x")).unwrap());
        assert_eq!(linked.chat.kind, ChatKind::Group { public: true });
        assert_eq!((linked.member, linked.joinable), (false, true));
        assert_eq!(linked.invite_hash.as_deref(), Some("pub"));
        let alias = ChatLinkArgs::Alias("dev".into());
        let linked = found(linked_chat(answer(&open), &me, &alias).unwrap());
        assert_eq!((linked.joinable, linked.invite_hash.as_deref()), (true, Some("pub")));
        // Without a hash Telemost gave, by `activate_chat`.
        let unhashed = json!({"chat_id": "0/0/x", "name": "dev", "public": true, "rights": ["join"]});
        let linked = found(linked_chat(answer(&unhashed), &me, &by_id("0/0/x")).unwrap());
        assert_eq!((linked.joinable, linked.invite_hash), (true, None));
        // An ID link answered with another chat names none.
        assert_eq!(
            linked_chat(answer(&open), &me, &by_id("0/0/y")),
            Ok(LinkAnswer::Unavailable)
        );

        // The user is in a chat by their role, the `chat_member`'s first, as the web client reads it.
        let channel = json!({"chat_id": "1/0/z", "name": "news", "public": true, "rights": ["join"],
            "chat_member": {"role": "subscriber", "rights": ["read"], "version": 1}});
        let linked = found(linked_chat(answer(&channel), &me, &by_id("1/0/z")).unwrap());
        assert_eq!(
            (linked.member, linked.joinable, linked.invite_hash),
            (true, false, None)
        );
        let own = json!({"chat_id": "0/0/x", "name": "dev", "role": "member", "rights": ["read", "write"]});
        assert!(found(linked_chat(answer(&own), &me, &by_id("0/0/x")).unwrap()).member);
        // Gone, or without a role: not in it; may join by the right, which the `chat_member` has.
        let gone = json!({"chat_id": "1/0/z", "name": "news", "public": true, "rights": ["join"],
            "chat_member": {"role": "gone", "rights": ["join"], "version": 2}});
        let linked = found(linked_chat(answer(&gone), &me, &by_id("1/0/z")).unwrap());
        assert_eq!((linked.member, linked.joinable), (false, true));
        let bare = json!({"chat_id": "1/0/z", "name": "news", "public": true, "rights": ["join"],
            "chat_member": {"version": 1}});
        assert_eq!(
            linked_chat(answer(&bare), &me, &by_id("1/0/z")),
            Ok(LinkAnswer::Elsewhere {
                chat_id: Some(ChatId("1/0/z".into()))
            })
        );
        let channel = json!({"chat_id": "1/0/z", "name": "news", "public": true, "rights": ["join"],
            "chat_member": null});
        let linked = found(linked_chat(answer(&channel), &me, &by_id("1/0/z")).unwrap());
        assert_eq!((linked.member, linked.joinable), (false, true));
        // Without the flag a chat with an invite hash is public, as in the web client.
        let unflagged = json!({"chat_id": "0/0/u", "name": "dev", "invite_hash": "pub", "rights": ["join"]});
        let linked = found(linked_chat(answer(&unflagged), &me, &by_id("0/0/u")).unwrap());
        assert_eq!((linked.joinable, linked.invite_hash.as_deref()), (true, Some("pub")));
        // A direct chat Telemost shows the user is theirs, whatever its role says.
        let direct = json!({"chat_id": "me_peer"});
        let linked = found(linked_chat(answer(&direct), &me, &by_id("me_peer")).unwrap());
        assert!(linked.member && !linked.joinable);

        // A closed group: not by its ID, though Telemost shows its hash (the web client shows
        // what there is); by its invite, joined by it.
        let closed =
            json!({"chat_id": "0/0/y", "name": "team", "public": false, "invite_hash": "h1", "rights": ["join"]});
        assert_eq!(
            linked_chat(answer(&closed), &me, &by_id("0/0/y")),
            Ok(LinkAnswer::Elsewhere {
                chat_id: Some(ChatId("0/0/y".into()))
            })
        );
        let linked = found(linked_chat(answer(&closed), &me, &by_hash("h1")).unwrap());
        assert_eq!(linked.chat.kind, ChatKind::Group { public: false });
        assert_eq!((linked.joinable, linked.invite_hash.as_deref()), (true, Some("h1")));
        // An answer with another hash, or none, is refused.
        assert_eq!(
            linked_chat(answer(&closed), &me, &by_hash("h2")),
            Ok(LinkAnswer::Unavailable)
        );
        let no_hash = json!({"chat_id": "0/0/y", "name": "team", "rights": ["join"]});
        assert_eq!(
            linked_chat(answer(&no_hash), &me, &by_hash("h1")),
            Ok(LinkAnswer::Unavailable)
        );
        // Neither in it nor allowed to join: the web client shows what there is.
        let shut = json!({"chat_id": "0/0/x", "name": "dev", "public": true, "rights": []});
        assert_eq!(
            linked_chat(answer(&shut), &me, &by_id("0/0/x")),
            Ok(LinkAnswer::Elsewhere {
                chat_id: Some(ChatId("0/0/x".into()))
            })
        );

        // A join wall, or a refusal, of an invite: the web client shows them.
        let wall = Ok(json!({"status": "error", "data": {"code": "joinwall_is_enabled",
            "chat_info": {"chat_id": "0/0/y", "title": "team"}}}));
        assert_eq!(
            linked_chat(wall, &me, &by_hash("h1")),
            Ok(LinkAnswer::Elsewhere {
                chat_id: Some(ChatId("0/0/y".into()))
            })
        );
        let refused = || Ok(json!({"status": "error", "data": {"code": "chat_not_found"}}));
        assert_eq!(
            linked_chat(refused(), &me, &by_hash("h1")),
            Ok(LinkAnswer::Elsewhere { chat_id: None })
        );
        assert_eq!(
            linked_chat(refused(), &me, &by_id("0/0/x")),
            Ok(LinkAnswer::Unavailable)
        );

        let none = Ok(json!({"status": "ok", "data": {"chats": []}}));
        assert_eq!(linked_chat(none, &me, &by_hash("h1")), Ok(LinkAnswer::Unavailable));
        for status in [StatusCode::FORBIDDEN, StatusCode::NOT_FOUND] {
            let gone = Err(WebError::InvalidRpcBody {
                method: "get_chats_info".into(),
                status,
            });
            assert_eq!(linked_chat(gone, &me, &by_id("0/0/x")), Ok(LinkAnswer::Unavailable));
        }
        let missing = Err(WebError::NotFound {
            method: "get_chats_info".into(),
        });
        assert_eq!(linked_chat(missing, &me, &by_id("0/0/x")), Ok(LinkAnswer::Unavailable));
        let down = Err(WebError::Unavailable {
            method: "get_chats_info".into(),
            status: 503,
        });
        assert!(linked_chat(down, &me, &by_id("0/0/x")).is_err());
    }

    #[test]
    fn folder_save_reports_retryable_errors_separately_from_refusals() {
        for error in [
            WebError::Unavailable {
                method: "set_bucket".into(),
                status: 503,
            },
            WebError::TooMany {
                method: "set_bucket".into(),
                wait: Some(Duration::from_secs(30)),
            },
            WebError::Unauthorized,
        ] {
            assert_eq!(folder_save_error(BucketError::Web(error)), cmd::FOLDERS_RETRY);
        }
        let refused = json!({"status":"error","data":{"code":"access_denied"}});
        assert_eq!(
            bucket_write_conflicted(StatusCode::SERVICE_UNAVAILABLE, &refused).map_err(folder_save_error),
            Err(cmd::FOLDERS_RETRY.into())
        );
        assert_eq!(
            bucket_write_conflicted(StatusCode::FORBIDDEN, &refused).map_err(folder_save_error),
            Err(format!("{}: access_denied", cmd::REQUEST_REJECTED))
        );
        let conflict = json!({"status":"error","data":{"code":"object_version_is_mismatch"}});
        assert_eq!(
            bucket_write_conflicted(StatusCode::INTERNAL_SERVER_ERROR, &conflict).map_err(folder_save_error),
            Ok(true)
        );
        assert_eq!(folder_save_error(BucketError::Contended), cmd::FOLDERS_STALE);
    }

    #[test]
    fn folder_edits_decline_a_changed_base_without_replacing_the_list() {
        let folder = |id: &str, name: &str| json!({ "id": id, "name": name, "included_chat_ids": [] });
        let mut value = json!({
            "7": { "custom_folders": [folder("a", "Work")] },
            "8": { "custom_folders": [folder("b", "Other organization")] },
        });
        let base: Vec<_> = convert::chat_folders(&value)
            .into_iter()
            .filter(|f| f.org == "7")
            .collect();
        let mut renamed = base.clone();
        renamed[0].name = "Project".into();
        let mut first_attempt = value.clone();
        assert!(edit_folders(&mut first_attempt, "7", &base, &renamed));
        assert_eq!(first_attempt["7"]["custom_folders"][0]["name"], "Project");
        assert_eq!(first_attempt["8"], value["8"]);

        value["7"]["custom_folders"]
            .as_array_mut()
            .unwrap()
            .push(folder("c", "Also here"));
        let latest = value.clone();
        assert!(!edit_folders(&mut value, "7", &base, &renamed));
        assert_eq!(value, latest);
    }

    #[test]
    fn search_keeps_successes_and_reports_failures_even_without_hits() {
        let me = UserId("me".into());
        let error = Err("offline".to_owned());
        assert_eq!(
            search_results(vec![error.clone()], &me).error.as_deref(),
            Some("offline")
        );
        assert_eq!(search_results(vec![Ok(json!({}))], &me).error, None);
        let hit = json!({"data": {"messages": {"items": [{"data": {
            "ServerMessageInfo": {"Timestamp": 100, "From": {"Guid": "u1"}},
            "ClientMessage": {"Plain": {"ChatId": "c", "Text": {"MessageText": "hello"}}}
        }}]}}});
        let found = search_results(vec![error, Ok(hit)], &me);
        assert_eq!(found.error.as_deref(), Some("offline"));
        assert_eq!(found.messages[0].text, "hello");
    }

    /// The first record of a person may have the id alone: the name comes from another, of the same answer or
    /// of another chat's.
    #[test]
    fn a_search_names_a_person_by_any_of_the_records() {
        let hit = |from: Value| {
            json!({"data": {
                "ServerMessageInfo": {"Timestamp": 100, "From": from},
                "ClientMessage": {"Plain": {"ChatId": "c", "Text": {"MessageText": "hello"}}}
            }})
        };
        let answer = |hits: Vec<Value>| Ok(json!({"data": {"messages": {"items": hits}}}));
        let (id, full) = (
            json!({"Guid": "u1"}),
            json!({"Guid": "u1", "DisplayName": "Anna", "AvatarId": "a"}),
        );
        for replies in [
            vec![answer(vec![hit(id.clone()), hit(full.clone())])],
            vec![answer(vec![hit(id)]), answer(vec![hit(full)])],
        ] {
            let found = search_results(replies, &UserId("me".into()));
            let [anna] = found.users.as_slice() else {
                panic!("{:?}", found.users)
            };
            assert_eq!(
                (anna.display_name.as_str(), anna.avatar.as_deref()),
                ("Anna", Some("a"))
            );
        }
    }

    #[test]
    fn the_filter_goes_as_the_web_client_sends_it() {
        assert_eq!(messages_filter(&SearchFilter::default()), None);
        let f = SearchFilter {
            sender: Some(UserId("aaaa0001-0000-4000-8000-000000000001".into())),
            important: true,
        };
        assert_eq!(
            messages_filter(&f),
            Some(json!({ "sender": "aaaa0001-0000-4000-8000-000000000001", "is_important": true }))
        );
    }

    /// The groups are asked about right after the connection is made, by a web client that has
    /// no CSRF token yet: it fetches one first, and `get_chats_info` goes out with it, for the
    /// groups asked about. Run in a process of its own, pointed at a fake Telemost
    /// (`MOSTIK_STAND`, which only a debug build heeds).
    #[cfg(debug_assertions)]
    #[test]
    fn visibility_is_asked_by_a_client_without_a_token() {
        use std::io::{BufRead, BufReader, Read, Write};
        const CHILD: &str = "MOSTIK_VISIBILITY_TEST_CHILD";
        if std::env::var_os(CHILD).is_some() {
            let jar = mostik_yandex::session::CookieJar::default();
            let mut web = WebClient::new(jar, "test".into()).unwrap();
            assert!(!web.has_token());
            let asked = BTreeSet::from([ChatId("0/0/a".into()), ChatId("0/0/b".into())]);
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            let told = runtime.block_on(ask_visibility(&mut web, &asked));
            assert_eq!(told, Ok(vec![(ChatId("0/0/a".into()), true)]));
            return;
        }
        // The fake Telemost: a token at `/csrf-token/`, the answer of `get_chats_info` at `/api/`
        // to a request with that token. What came: path, token, the groups `get_chats_info` asks
        // about.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let came = Arc::new(std::sync::Mutex::new(Vec::<(String, String, Option<String>)>::new()));
        let log = came.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let path = line.split(' ').nth(1).unwrap_or_default().to_owned();
                let (mut token, mut length) = (String::new(), 0);
                loop {
                    let mut header = String::new();
                    reader.read_line(&mut header).unwrap();
                    let header = header.trim_end();
                    if header.is_empty() {
                        break;
                    }
                    let (name, value) = header.split_once(':').unwrap_or_default();
                    match name.to_ascii_lowercase().as_str() {
                        "x-csrf-token" => token = value.trim().to_owned(),
                        "content-length" => length = value.trim().parse().unwrap(),
                        _ => {}
                    }
                }
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                let body = String::from_utf8_lossy(&body);
                let asked = body
                    .contains("\"get_chats_info\"")
                    .then(|| {
                        body.split("\"chat_ids\":")
                            .nth(1)?
                            .split_inclusive(']')
                            .next()
                            .map(str::to_owned)
                    })
                    .flatten();
                let answer = match path.as_str() {
                    "/csrf-token/" => json!({ "token": "t1" }),
                    _ if token == "t1" => json!({ "status": "ok", "data": { "chats": [
                        { "chat_id": "0/0/a", "public": true },
                        // Not asked about.
                        { "chat_id": "0/0/c", "public": true },
                    ] } }),
                    _ => json!({ "status": "error", "data": { "code": "csrf_token_invalid" } }),
                }
                .to_string();
                log.lock().unwrap().push((path, token, asked));
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
                    answer.len()
                );
            }
        });
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "backend::chats::tests::visibility_is_asked_by_a_client_without_a_token",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env("MOSTIK_STAND", &base)
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.lines().any(|l| l.starts_with("test result: ok. 1 passed;")),
            "{stdout}{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            *came.lock().unwrap(),
            [
                ("/csrf-token/".to_owned(), String::new(), None),
                (
                    "/api/".to_owned(),
                    "t1".to_owned(),
                    Some(r#"["0/0/a","0/0/b"]"#.to_owned())
                ),
            ]
        );
    }
}
