//! Chats and people: profiles, direct chats, search, channels and their members, the synced chat
//! settings (notifications, folders, stars), browsing and joining public channels.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use mostik_core::{Chat, ChatId, ChatKind, Message, NotifyLevel, Timestamp, User, UserId};
use mostik_ipc::cmd::{
    self, Args, ChatArgs, CreateChannelArgs, DirectorySearchArgs, FoldersArgs, GuidArgs, MembersArgs,
    MessageSearchArgs, NotifyLevelArgs, Out, PeopleSearchArgs, SearchFilter, StarArgs, UpdateChatArgs,
};
use mostik_ipc::{ChatDetails, DirectoryHits, FoundMessages};
use mostik_yandex::clock;
use mostik_yandex::convert;
use mostik_yandex::wire::HistoryRequest;
use serde_json::{Value, json};
use tauri::{AppHandle, Manager};

use super::{AppState, Live, fill_profiles, live, note_files, rpc, rpc_ok, service, web_error};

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

/// [`ChatDetails`] from a `get_chats_info` item.
fn chat_details_from(info: &Value) -> ChatDetails {
    let text = |k: &str| info.get(k).and_then(Value::as_str).unwrap_or_default().to_owned();
    ChatDetails {
        name: text("name"),
        description: text("description"),
        role: text("role"),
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
    let jobs = jobs.into_iter().map(|p| {
        let mut web = live.web.clone_light();
        async move { web.rpc("search", p).await.ok().filter(|v| rpc_ok(v).is_ok()) }
    });
    let (mut messages, mut users) = (Vec::new(), Vec::new());
    for v in futures_util::future::join_all(jobs).await.into_iter().flatten() {
        let (m, u) = convert::search_messages(&v, Some(&live.me));
        messages.extend(m);
        for x in u {
            if !users.iter().any(|y: &User| y.id == x.id) {
                users.push(x);
            }
        }
    }
    if query.trim().is_empty() {
        drop_deleted(&live, &mut messages).await;
    }
    note_files(&state, &live.me, &messages);
    Ok(FoundMessages { messages, users })
}

/// How many messages of a chat are asked for to check what a search found in it.
const CHECKED_PAGE: u32 = 50;

/// Leaves out the messages that are deleted. Asked for a filter alone ("mine", "important" with no
/// words), Telemost still lists deleted messages (seen on 2026-11-22; words find none of them), so
/// each chat's history is asked for the messages up to the newest one found there. One older
/// than that page, or in a chat whose history did not come, stays.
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
            .filter(|body| body.get("Chats").is_some())?;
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
    let checked: BTreeMap<String, (Timestamp, BTreeSet<Timestamp>)> = futures_util::future::join_all(pages)
        .await
        .into_iter()
        .flatten()
        .collect();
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
        sh.titles.entry(id.clone()).or_insert_with(|| {
            let chat = Chat {
                name: name.clone(),
                ..Chat::new(ChatId(id.clone()), ChatKind::Group { public })
            };
            mostik_core::notification_title(&chat, None)
        });
    }
    // Description and visibility go through `set_chat_info`, as in the web client (field `public`).
    if !description.trim().is_empty() || public {
        let version = v.pointer("/data/version").and_then(Value::as_u64).unwrap_or(0);
        rpc(
            &live,
            "set_chat_info",
            json!({ "chat_id": id, "version": version, "name": name, "description": description, "public": public }),
        )
        .await?;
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
        .unwrap_or(&description)
        .to_owned();
    let server_public = info.get("public").and_then(Value::as_bool).unwrap_or(false);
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
    let public = current.get("public").and_then(Value::as_bool).unwrap_or(false);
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

/// Changes a synced setting (`set_bucket`): reads the current value and version,
/// applies `change` and writes it back whole. Retries on a version conflict.
async fn update_bucket(live: &Live, name: &str, change: impl Fn(&mut Value)) -> Result<Value, String> {
    let mut web = live.web.clone_light();
    for _ in 0..3 {
        let v = web.buckets().await.map_err(|e| e.to_string())?;
        rpc_ok(&v)?;
        let bucket = convert::bucket(&v, name);
        let mut value = bucket
            .and_then(|b| b.get("bucket_value"))
            .cloned()
            .filter(Value::is_object)
            .unwrap_or_else(|| json!({}));
        let version = bucket
            .and_then(|b| b.get("version"))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        change(&mut value);
        let r = web
            .rpc(
                "set_bucket",
                json!({ "bucket_name": name, "bucket_value": value, "version": version }),
            )
            .await
            .map_err(|e| e.to_string())?;
        if r.pointer("/data/code").and_then(Value::as_str) == Some("object_version_is_mismatch") {
            continue;
        }
        rpc_ok(&r)?;
        return Ok(value);
    }
    Err("Telemost did not accept the setting: it is being changed on another device at the same time".into())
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
    update_bucket(live, "chat_mutings", move |v| {
        v[&id] = json!({ "mute": mute, "mute_mentions": mute_mentions })
    })
    .await
    .map(drop)
}

/// Writes the organization's chat folders (the sidebar sections) into Telemost.
/// Returns the folders of every organization as they now are.
#[tauri::command]
pub async fn save_chat_folders(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    args: Args<cmd::SaveChatFolders>,
) -> Result<Out<cmd::SaveChatFolders>, String> {
    let FoldersArgs { org, folders } = args;
    // One at a time: the answer of an earlier save does not come after that of a later one.
    static SAVING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _one = SAVING.lock().await;
    let live = live(&state).await?;
    // Looked at before: the change comes back as an event, which may be here first.
    let moved = super::plugins::chats_moved(&live, &org, &folders);
    let value = update_bucket(&live, "folders", move |v| convert::put_chat_folders(v, &org, &folders)).await?;
    let now = convert::chat_folders(&value);
    if let Ok(mut sh) = live.shared.lock() {
        let before = sh.folders.replace(now.clone());
        super::plugins::note_folders(&app, before.as_deref(), &now);
    }
    super::plugins::note_moved(&app, moved);
    Ok(now)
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
    let value = update_bucket(&live, "pinned_chats", move |v| {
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
    let public = v.get("public").and_then(Value::as_bool).unwrap_or(false)
        || v.get("invite_hash")
            .and_then(Value::as_str)
            .is_some_and(|h| !h.is_empty());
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
    let live = live(&state).await?;
    let v = rpc(&live, "activate_chat", json!({ "chat_id": chat_id })).await?;
    let chat = v
        .pointer("/data/chat")
        .and_then(|c| rpc_chat(c, &live.me))
        .ok_or_else(|| "Telemost did not return the chat".to_owned())?;
    note_chat(&live, &chat);
    Ok(chat)
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
