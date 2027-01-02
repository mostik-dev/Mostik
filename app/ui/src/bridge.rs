//! Tauri command calls and event subscriptions. Without Tauri (in a browser) the UI runs on demo data.

pub use mostik_core::event::LiveEvent;
use mostik_core::scheduled::{ScheduledHint, ScheduledMessage};
use mostik_core::stickers::{StickerList, StickerPack};
use mostik_core::{ChatId, Message, Timestamp, UnreadBadge, UserId};
use mostik_ipc::cmd::{self, Command};
pub use mostik_ipc::cmd::{ChatLinkArgs, PluginGive, ReplyRef, SearchFilter, SendOptions};
pub use mostik_ipc::plugins::{
    AccessAsk, AccessHint, ActionDecl, AgentAsk, AnswerState, AuditEntry, Backdrop, CatalogPlugin, ChatGrant,
    ChatRight, Look, MAX_GRANT_CHATS, MAX_GRANT_HOURS, MAX_PREFIX, MAX_SECTIONS, Outgoing, OutgoingAnswer, Permission,
    PluginChat, PluginEvent, PluginInfo, PluginPost, PluginTool, PluginToolParam, PluginsState, PostAuthor, PostPart,
    RequestsLimit, Scene, SectionGrant, SectionRef, Slash, Writes, cleaned, look, may_read_all, scene, slash,
};
pub use mostik_ipc::{
    Audience, Boot, CallAction, CallInfo, CallRequest, ChatDetails, DownloadProgress, Dropped, FoundMessages,
    HistoryPage, OpenTarget, PendingFile, Ring, Sent, Threads, UpdateStatus, UploadProgress, VoiceEnded,
};
use serde::de::DeserializeOwned;
use wasm_bindgen::prelude::*;

use crate::i18n::Lang;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_namespace = ["window", "__TAURI__", "core"], js_name = invoke, catch)]
    async fn tauri_invoke(cmd: &str, args: JsValue) -> Result<JsValue, JsValue>;

    /// `invoke` with options: raw bytes as the arguments and request headers.
    #[wasm_bindgen(js_namespace = ["window", "__TAURI__", "core"], js_name = invoke, catch)]
    async fn tauri_invoke_with(cmd: &str, args: JsValue, options: JsValue) -> Result<JsValue, JsValue>;

    #[wasm_bindgen(js_namespace = ["window", "__TAURI__", "event"], js_name = listen, catch)]
    async fn tauri_listen(event: &str, handler: &Closure<dyn FnMut(JsValue)>) -> Result<JsValue, JsValue>;
}

/// Whether the UI runs inside Tauri (otherwise it is the browser demo).
pub fn available() -> bool {
    js_sys::Reflect::has(&js_sys::global(), &JsValue::from_str("__TAURI__")).unwrap_or(false)
}

/// Calls command `C`: its arguments go as its one parameter, [`cmd::ARGS`]. Arguments that
/// serialize to null or undefined (today only `()`, a command without arguments) are left out,
/// so such a command gets `{}`.
async fn call<C: Command>(args: C::Args) -> Result<C::Out, String> {
    let params = js_sys::Object::new();
    let args = serde_wasm_bindgen::to_value(&args).map_err(|e| e.to_string())?;
    if !args.is_undefined() && !args.is_null() {
        js_sys::Reflect::set(&params, &cmd::ARGS.into(), &args).map_err(|e| format!("{e:?}"))?;
    }
    invoke(C::NAME, params.into()).await
}

/// The arguments of a command about a whole chat.
fn chat_args(chat_id: &str) -> cmd::ChatArgs {
    cmd::ChatArgs {
        chat_id: ChatId(chat_id.into()),
    }
}

async fn invoke<T: DeserializeOwned>(cmd: &str, args: JsValue) -> Result<T, String> {
    // In the browser demo there is no backend: an error instead of a JS exception that kills the UI.
    if !available() {
        return Err(format!("{cmd}: no Tauri backend"));
    }
    let value = tauri_invoke(cmd, args)
        .await
        .map_err(|e| e.as_string().unwrap_or_else(|| format!("{e:?}")))?;
    serde_wasm_bindgen::from_value(value).map_err(|e| format!("{cmd}: {e}"))
}

/// Subscribes to a backend event for the whole lifetime of the window.
pub async fn listen<T: DeserializeOwned + 'static>(event: &str, mut handler: impl FnMut(T) + 'static) {
    let closure = Closure::<dyn FnMut(JsValue)>::new(move |e: JsValue| {
        let payload = js_sys::Reflect::get(&e, &JsValue::from_str("payload")).unwrap_or(JsValue::NULL);
        match serde_wasm_bindgen::from_value::<T>(payload) {
            Ok(v) => handler(v),
            Err(err) => leptos::logging::warn!("event not parsed: {err}"),
        }
    });
    if let Err(e) = tauri_listen(event, &closure).await {
        leptos::logging::warn!("listen {event}: {e:?}");
    }
    closure.forget();
}

pub const EVENT: &str = "mostik://event";
/// The backend has connected again by itself: [`Boot::Ready`] with the fresh snapshot. Or it has not, this
/// time: [`Boot::Connecting`].
pub const SNAPSHOT_EVENT: &str = "mostik://snapshot";
/// The session expired while the app was running: show the login screen with this reason.
pub const SIGNED_OUT_EVENT: &str = "mostik://signed_out";
/// The current call changed: [`CallInfo`] or `null`.
pub const CALL_EVENT: &str = "mostik://call";
/// A button of the meeting page asks for the chat of the call or to add people: [`CallRequest`].
pub const CALL_ACTION_EVENT: &str = "mostik://call-action";
/// The call ringing for the user changed: [`Ring`] or `null`.
pub const RING_EVENT: &str = "mostik://ring";

/// A new [`UpdateStatus`]: an update was found or is being installed.
pub const UPDATE_EVENT: &str = "mostik://update";
/// How far the upload of a file of a sending has got: [`UploadProgress`].
pub const UPLOAD_EVENT: &str = "mostik://upload";
/// How far a [`save_file`] has got: [`DownloadProgress`].
pub const DOWNLOAD_EVENT: &str = "mostik://download";

pub async fn bootstrap() -> Result<Boot, String> {
    call::<cmd::Bootstrap>(()).await
}

pub async fn connect_now() -> Result<(), String> {
    call::<cmd::ConnectNow>(()).await
}

pub async fn login() -> Result<Boot, String> {
    call::<cmd::Login>(()).await
}

pub async fn logout() -> Result<(), String> {
    call::<cmd::Logout>(()).await
}

pub async fn update_status() -> Result<UpdateStatus, String> {
    call::<cmd::UpdateStatus>(()).await
}

pub async fn set_auto_update(enabled: bool) -> Result<(), String> {
    call::<cmd::SetAutoUpdate>(cmd::AutoUpdateArgs { enabled }).await
}

/// Checks for a new version now.
pub async fn check_update() -> Result<UpdateStatus, String> {
    call::<cmd::CheckUpdate>(()).await
}

/// Installs the found update and restarts the app; returns only on failure.
pub async fn install_update() -> Result<(), String> {
    call::<cmd::InstallUpdate>(()).await
}

/// Which messages of a chat or thread a history page holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    /// The latest ones.
    Latest,
    /// The latest ones before this time (exclusive).
    Before(Timestamp),
    /// The first ones after this time (exclusive), behind the last one at or before it: a page
    /// going towards the present, from a date jumped to.
    After(Timestamp),
}

/// A history page; `limit` makes it shorter than the app's page, `spare` says it can wait (see
/// [`cmd::HistoryArgs`]).
pub async fn history(
    chat_id: &str,
    page: Page,
    thread: Option<Timestamp>,
    limit: Option<u32>,
    spare: bool,
) -> Result<HistoryPage, String> {
    let (before, after) = match page {
        Page::Latest => (None, None),
        Page::Before(ts) => (Some(ts), None),
        Page::After(ts) => (None, Some(ts)),
    };
    let args = cmd::HistoryArgs {
        chat_id: ChatId(chat_id.into()),
        before,
        after,
        thread,
        limit,
        spare,
    };
    call::<cmd::History>(args).await
}

/// Chat `chat_id` is read up to its message `up_to` (time and number); with `None` ("Mark as read")
/// up to its latest message the backend knows of.
pub async fn mark_read(chat_id: &str, up_to: Option<(Timestamp, u64)>) -> Result<(), String> {
    let args = cmd::ReadArgs {
        chat_id: ChatId(chat_id.into()),
        up_to: up_to.map(|(ts, seq_no)| cmd::ReadMark { ts, seq_no }),
    };
    call::<cmd::MarkRead>(args).await
}

pub async fn followed_threads() -> Result<Threads, String> {
    call::<cmd::FollowedThreads>(()).await
}

pub async fn mark_thread_read(chat_id: &str, parent: Timestamp, ts: Timestamp, seq_no: u64) -> Result<(), String> {
    let args = cmd::ThreadReadArgs {
        chat_id: ChatId(chat_id.into()),
        parent,
        ts,
        seq_no,
    };
    call::<cmd::MarkThreadRead>(args).await
}

/// Sends a text message; a text longer than Telemost takes goes as several messages, in order.
pub async fn send_message(
    send: cmd::TextSend,
    chat_id: &str,
    text: &str,
    thread: Option<Timestamp>,
    reply: Option<ReplyRef>,
    options: cmd::SendOptions,
) -> Result<mostik_ipc::SentText, String> {
    let args = cmd::SendArgs {
        send: Some(send),
        chat_id: ChatId(chat_id.into()),
        text: text.into(),
        thread,
        reply,
        options,
    };
    call::<cmd::SendMessage>(args).await
}

pub async fn send_sticker(args: cmd::SendStickerArgs) -> Result<Sent, String> {
    call::<cmd::SendSticker>(args).await
}

pub async fn sticker_packs(ids: Vec<String>) -> Result<Vec<StickerPack>, String> {
    call::<cmd::StickerPacks>(ids).await
}

pub async fn get_sticker_list() -> Result<Option<StickerList>, String> {
    call::<cmd::GetStickerList>(()).await
}

pub async fn set_sticker_pack(id: String, add: bool) -> Result<StickerList, String> {
    call::<cmd::SetStickerPack>(cmd::StickerPackArgs { id, add }).await
}

pub async fn edit_message(m: &Message, text: &str, whole: bool) -> Result<(), String> {
    let args = cmd::EditArgs {
        chat_id: m.chat_id.clone(),
        ts: m.ts,
        text: text.into(),
        thread: m.thread_parent,
        whole,
    };
    call::<cmd::EditMessage>(args).await
}

pub async fn delete_message(m: &Message) -> Result<(), String> {
    let args = cmd::MsgArgs {
        chat_id: m.chat_id.clone(),
        ts: m.ts,
        thread: m.thread_parent,
    };
    call::<cmd::DeleteMessage>(args).await
}

pub async fn set_reaction(m: &Message, kind: u64, add: bool) -> Result<(), String> {
    let args = cmd::ReactionArgs {
        chat_id: m.chat_id.clone(),
        ts: m.ts,
        kind,
        add,
        thread: m.thread_parent,
    };
    call::<cmd::SetReaction>(args).await
}

pub async fn set_important(m: &Message, important: bool) -> Result<(), String> {
    let args = cmd::ImportantArgs {
        chat_id: m.chat_id.clone(),
        ts: m.ts,
        important,
        thread: m.thread_parent,
    };
    call::<cmd::SetImportant>(args).await
}

pub async fn typing(chat_id: &str) -> Result<(), String> {
    call::<cmd::Typing>(chat_args(chat_id)).await
}

/// Downloads an attachment to "Downloads", as download `download`; returns the path.
pub async fn save_file(file_id: &str, name: &str, download: u64) -> Result<String, String> {
    let args = cmd::SaveArgs {
        file_id: file_id.into(),
        name: name.into(),
        download,
    };
    call::<cmd::SaveFile>(args).await
}

/// Stops [`save_file`] `download`, also one that has not begun yet.
pub async fn cancel_download(download: u64) -> Result<(), String> {
    call::<cmd::CancelDownload>(cmd::DownloadArgs { download }).await
}

/// Shows attachment `file_id` named `name`, saved by [`save_file`], in the file manager.
pub async fn show_saved_file(file_id: &str, name: &str) -> Result<(), String> {
    let args = cmd::FileArgs {
        file_id: file_id.into(),
        name: name.into(),
    };
    call::<cmd::ShowSavedFile>(args).await
}

/// The address video attachment `file_id` named `name` plays from in a `<video>`.
pub async fn video_address(file_id: &str, name: &str) -> Result<String, String> {
    let args = cmd::FileArgs {
        file_id: file_id.into(),
        name: name.into(),
    };
    call::<cmd::VideoAddress>(args).await
}

/// Attachment URL for `<img>`: the backend serves it over the `mostikfile` scheme.
pub fn file_url(file_id: &str, size: Option<&str>) -> String {
    attachment_url("remote", file_id, size)
}

fn attachment_url(route: &str, id: &str, size: Option<&str>) -> String {
    let id = mostik_core::links::encode(id);
    let windows = cfg!(target_arch = "wasm32")
        .then(web_sys::window)
        .flatten()
        .and_then(|w| w.navigator().user_agent().ok())
        .is_some_and(|ua| ua.contains("Windows"));
    let base = if windows {
        "http://mostikfile.localhost"
    } else {
        "mostikfile://localhost"
    };
    match size {
        Some(s) => format!("{base}/{route}/{id}?size={s}"),
        None => format!("{base}/{route}/{id}"),
    }
}

/// Passes to the backend what affects notifications and the tray.
pub async fn set_preferences(s: &crate::settings::Settings) -> Result<(), String> {
    use crate::settings::{NotifyMode, Titlebar, TrayIcon};
    let notify = match s.notify {
        NotifyMode::All => cmd::NotifyMode::All,
        NotifyMode::DirectAndMentions => cmd::NotifyMode::Direct,
        NotifyMode::Nothing => cmd::NotifyMode::Nothing,
    };
    let args = cmd::PrefsArgs {
        notify,
        preview: s.notify_preview,
        lang: s.lang.code().into(),
        sound: s.sound.clone(),
        tray_icon: match s.tray_icon {
            TrayIcon::White => cmd::TrayIcon::White,
            TrayIcon::App => cmd::TrayIcon::App,
        },
        spell_check: s.spell_check,
        close_to_tray: s.close_to_tray,
        titlebar: match s.titlebar {
            Titlebar::System => cmd::Titlebar::System,
            Titlebar::Custom => cmd::Titlebar::Custom,
        },
    };
    call::<cmd::SetPreferences>(args).await
}

/// The title bar mode the running window was created with.
pub async fn window_frame() -> Result<crate::settings::Titlebar, String> {
    use crate::settings::Titlebar;
    let frame = call::<cmd::WindowFrame>(()).await?;
    Ok(match frame {
        cmd::Titlebar::System => Titlebar::System,
        cmd::Titlebar::Custom => Titlebar::Custom,
    })
}

async fn window_command(cmd: &str) -> Result<(), String> {
    if !available() {
        return Err(format!("{cmd}: no Tauri backend"));
    }
    let args = js_sys::Object::new();
    tauri_invoke(cmd, args.into())
        .await
        .map(|_| ())
        .map_err(|e| e.as_string().unwrap_or_else(|| format!("{e:?}")))
}

pub async fn window_minimize() -> Result<(), String> {
    window_command("plugin:window|minimize").await
}

pub async fn window_toggle_maximize() -> Result<(), String> {
    window_command("plugin:window|toggle_maximize").await
}

pub async fn window_close() -> Result<(), String> {
    window_command("plugin:window|close").await
}

pub async fn window_is_maximized() -> Result<bool, String> {
    if !available() {
        return Err("is_maximized: no Tauri backend".into());
    }
    let args = js_sys::Object::new();
    let value = tauri_invoke("plugin:window|is_maximized", args.into())
        .await
        .map_err(|e| e.as_string().unwrap_or_else(|| format!("{e:?}")))?;
    value.as_bool().ok_or_else(|| "is_maximized: not a boolean".into())
}

/// Who read own message `m` and who reacted to it.
pub async fn message_audience(m: &Message) -> Result<Audience, String> {
    call::<cmd::MessageAudience>(cmd::MsgArgs {
        chat_id: m.chat_id.clone(),
        ts: m.ts,
        thread: m.thread_parent,
    })
    .await
}

/// A voice message played to its end, or that could not play: [`VoiceEnded`].
pub const VOICE_EVENT: &str = "mostik://voice";

/// Plays voice message `file_id` of `duration_ms` (as the message says) from `from_ms`, stopping
/// the one playing; returns its length in milliseconds.
pub async fn play_voice(file_id: &str, from_ms: u64, duration_ms: u64) -> Result<u64, String> {
    call::<cmd::PlayVoice>(cmd::VoiceArgs {
        file_id: file_id.into(),
        from_ms,
        duration_ms,
    })
    .await
}

/// Stops the voice message playing; returns where it stopped, in milliseconds.
pub async fn stop_voice() -> Result<Option<u64>, String> {
    call::<cmd::StopVoice>(()).await
}

/// The loudness of the voice message being recorded: [`mostik_ipc::RecordingLevel`].
pub const RECORDING_EVENT: &str = "mostik://recording";
/// The recording reached Telemost's ten minutes: it is to be stopped.
pub const RECORDING_LIMIT_EVENT: &str = "mostik://recording-limit";

/// Starts recording a voice message from the microphone.
pub async fn start_recording() -> Result<(), String> {
    call::<cmd::StartRecording>(()).await
}

/// Stops the recording; the backend keeps it for listening (`rec:<id>`) and sending.
pub async fn stop_recording() -> Result<Option<mostik_ipc::RecordedVoice>, String> {
    call::<cmd::StopRecording>(()).await
}

/// Stops the recording and throws it away.
pub async fn cancel_recording() -> Result<(), String> {
    call::<cmd::CancelRecording>(()).await
}

/// Forgets a kept recording that will not be sent.
pub async fn discard_recording(id: u64) -> Result<(), String> {
    call::<cmd::DiscardRecording>(id).await
}

/// Uploads a kept recording and sends it as a voice message.
pub async fn send_voice(args: cmd::SendVoiceArgs) -> Result<mostik_ipc::SentVoice, String> {
    call::<cmd::SendVoice>(args).await
}

/// Application window title (document.title does not affect the window in WebKitGTK).
pub async fn set_window_title(title: &str) -> Result<(), String> {
    call::<cmd::SetWindowTitle>(cmd::TitleArgs { title: title.into() }).await
}

/// The unread mark on the tray icon, the taskbar button or the Dock icon.
pub async fn set_unread_badge(badge: UnreadBadge, count: u32) -> Result<(), String> {
    call::<cmd::SetUnreadBadge>(cmd::BadgeArgs { badge, count }).await
}

/// Window zoom: in the app it is the webview zoom, like Ctrl+= in Slack.
/// Whether each word is spelled right (see [`crate::spelling`]).
pub async fn check_spelling(words: Vec<String>) -> Result<Vec<bool>, String> {
    call::<cmd::CheckSpelling>(cmd::WordsArgs { words }).await
}

/// Corrections for a misspelled word.
pub async fn spelling_suggestions(word: String) -> Result<Vec<String>, String> {
    call::<cmd::SpellingSuggestions>(cmd::WordArgs { word }).await
}

/// Adds a word to the user's own dictionary.
pub async fn learn_spelling(word: String) -> Result<(), String> {
    call::<cmd::LearnSpelling>(cmd::WordArgs { word }).await
}

pub async fn set_zoom(percent: u32) -> Result<(), String> {
    let args = cmd::ZoomArgs {
        scale: f64::from(percent) / 100.0,
    };
    call::<cmd::SetZoom>(args).await
}

pub async fn user_profile(guid: &str) -> Result<mostik_core::UserProfile, String> {
    call::<cmd::UserProfile>(cmd::GuidArgs {
        guid: UserId(guid.into()),
    })
    .await
}

pub async fn open_dm(guid: &str) -> Result<mostik_ipc::DirectChat, String> {
    call::<cmd::OpenDm>(cmd::GuidArgs {
        guid: UserId(guid.into()),
    })
    .await
}

/// Public channels and people of organization `org` whose name has `query`, beyond the user's list.
pub async fn search_directory(query: &str, org: Option<u64>) -> Result<mostik_ipc::DirectoryHits, String> {
    let args = cmd::DirectorySearchArgs {
        query: query.into(),
        org,
    };
    call::<cmd::SearchDirectory>(args).await
}

pub async fn search_people(query: &str, chat_id: Option<&str>) -> Result<Vec<mostik_core::UserProfile>, String> {
    let args = cmd::PeopleSearchArgs {
        query: query.into(),
        chat_id: chat_id.map(|c| ChatId(c.into())),
    };
    call::<cmd::SearchPeople>(args).await
}

pub async fn create_channel(
    name: &str,
    description: &str,
    members: Vec<String>,
    public: bool,
) -> Result<mostik_core::Chat, String> {
    let args = cmd::CreateChannelArgs {
        name: name.into(),
        description: description.into(),
        members: members.into_iter().map(UserId).collect(),
        public,
    };
    call::<cmd::CreateChannel>(args).await
}

pub async fn chat_members(chat_id: &str) -> Result<Vec<mostik_core::ChatMember>, String> {
    call::<cmd::ChatMembers>(chat_args(chat_id)).await
}

pub async fn change_members(chat_id: &str, guids: Vec<String>, add: bool) -> Result<(), String> {
    let args = cmd::MembersArgs {
        chat_id: ChatId(chat_id.into()),
        guids: guids.into_iter().map(UserId).collect(),
        add,
    };
    call::<cmd::ChangeMembers>(args).await
}

pub async fn update_chat(chat_id: &str, name: &str, description: &str) -> Result<ChatDetails, String> {
    let args = cmd::UpdateChatArgs {
        chat_id: ChatId(chat_id.into()),
        name: name.into(),
        description: description.into(),
    };
    call::<cmd::UpdateChat>(args).await
}

pub async fn leave_chat(chat_id: &str) -> Result<(), String> {
    call::<cmd::LeaveChat>(chat_args(chat_id)).await
}

pub async fn chat_details(chat_id: &str) -> Result<ChatDetails, String> {
    call::<cmd::ChatDetails>(chat_args(chat_id)).await
}

/// What Telemost says of the chat a link names, as far as the user may see it.
pub async fn chat_by_link(name: ChatLinkArgs) -> Result<mostik_ipc::LinkAnswer, String> {
    call::<cmd::ChatByLink>(name).await
}

pub const FILES_EVENT: &str = "mostik://files";
/// Files are dragged over the window: where, in logical pixels of the window; `None` when the drag ends.
pub const DRAG_EVENT: &str = "mostik://drag";

/// The custom emoji sets changed.
pub const EMOJI_EVENT: &str = "mostik://emoji";
/// The backend showed a notification: play the sound.
/// The user clicked a message notification: open that message.
pub const OPEN_EVENT: &str = "mostik://open";

/// Revokes a file selection.
pub async fn forget_file(path: &str) -> Result<(), String> {
    call::<cmd::ForgetFile>(cmd::PathArgs { path: path.into() }).await
}

pub async fn pick_files() -> Result<mostik_ipc::PickedFiles, String> {
    call::<cmd::PickFiles>(()).await
}

/// Hands the contents of a pasted or dropped file to the app, which keeps it to be sent like a
/// picked one. The bytes go as they are, not as JSON: the one command that does not go through
/// [`call`] with an argument struct, since a large file would not fit JSON well.
pub async fn keep_file(name: &str, data: &js_sys::ArrayBuffer) -> Result<PendingFile, String> {
    if !available() {
        return Err(format!("{}: no Tauri backend", cmd::KeepFile::NAME));
    }
    let headers = js_sys::Object::new();
    let name = js_sys::encode_uri_component(name);
    js_sys::Reflect::set(&headers, &"x-file-name".into(), &name).map_err(|e| format!("{e:?}"))?;
    let options = js_sys::Object::new();
    js_sys::Reflect::set(&options, &"headers".into(), &headers).map_err(|e| format!("{e:?}"))?;
    let body = js_sys::Uint8Array::new(data);
    let value = tauri_invoke_with(cmd::KeepFile::NAME, body.into(), options.into())
        .await
        .map_err(|e| e.as_string().unwrap_or_else(|| format!("{e:?}")))?;
    serde_wasm_bindgen::from_value(value).map_err(|e| format!("{}: {e}", cmd::KeepFile::NAME))
}

/// Uploads and sends files; with `upload` their progress comes as [`UPLOAD_EVENT`] and
/// [`cancel_upload`] may stop one.
pub async fn send_files(
    chat_id: &str,
    thread: Option<Timestamp>,
    paths: Vec<String>,
    text: &str,
    upload: Option<&str>,
    options: cmd::SendOptions,
) -> Result<mostik_ipc::SentFiles, String> {
    let args = cmd::SendFilesArgs {
        chat_id: ChatId(chat_id.into()),
        thread,
        paths,
        text: text.into(),
        upload: upload.map(str::to_owned),
        options,
    };
    call::<cmd::SendFiles>(args).await
}

/// Stops a file, or forgets the retry state of a failed sending removed by the user.
pub async fn cancel_upload(upload: &str, path: Option<&str>) -> Result<(), String> {
    let args = cmd::UploadFileArgs {
        upload: upload.into(),
        path: path.map(str::to_owned),
    };
    call::<cmd::CancelUpload>(args).await
}

pub async fn presence(guids: Vec<String>) -> Result<cmd::PresenceAnswer, String> {
    let args = cmd::GuidsArgs {
        guids: guids.into_iter().map(UserId).collect(),
    };
    call::<cmd::Presence>(args).await
}

pub async fn set_status(availability: u64, emoji: &str, text: &str, duration: Option<u64>) -> Result<(), String> {
    let args = cmd::StatusArgs {
        availability,
        emoji: emoji.into(),
        text: text.into(),
        duration,
    };
    call::<cmd::SetStatus>(args).await
}

/// Shows an example of a notification with sound `id`.
pub async fn test_notification(id: &str) -> Result<(), String> {
    call::<cmd::TestNotification>(cmd::SoundArgs { id: id.into() }).await
}

pub async fn open_yandex_id() -> Result<(), String> {
    call::<cmd::OpenYandexId>(()).await
}

/// "Report a bug": the address of a new GitHub issue with the version and system filled in.
pub async fn bug_report() -> Result<String, String> {
    call::<cmd::BugReport>(()).await
}

pub async fn open_url(url: &str) -> Result<(), String> {
    call::<cmd::OpenUrl>(cmd::UrlArgs { url: url.into() }).await
}

/// Server-side message search in the listed chats.
/// Messages with `query` that pass `filter`: in all the chats of organization `org` at once, or,
/// without one, in each of `chat_ids`.
pub async fn search_messages(
    query: &str,
    chat_ids: Vec<String>,
    org: Option<u64>,
    filter: SearchFilter,
) -> FoundMessages {
    let args = cmd::MessageSearchArgs {
        query: query.into(),
        chat_ids: chat_ids.into_iter().map(ChatId).collect(),
        org,
        filter,
    };
    // A failed command and a failed search in just one chat both leave an incomplete result.
    call::<cmd::SearchMessages>(args)
        .await
        .unwrap_or_else(|e| FoundMessages {
            error: Some(e),
            ..Default::default()
        })
}

pub async fn set_notify_level(chat_id: &str, level: mostik_core::NotifyLevel) -> Result<(), String> {
    let args = cmd::NotifyLevelArgs {
        chat_id: ChatId(chat_id.into()),
        level,
    };
    call::<cmd::SetNotifyLevel>(args).await
}

/// Writes the organization's chat folders if the edited list is still current.
pub async fn save_chat_folders(
    org: &str,
    base: &[mostik_core::ChatFolder],
    folders: &[mostik_core::ChatFolder],
) -> Result<cmd::FolderSave, String> {
    let args = cmd::FoldersArgs {
        org: org.into(),
        base: base.to_vec(),
        folders: folders.to_vec(),
    };
    call::<cmd::SaveChatFolders>(args).await
}

/// Returns the new list of starred chats.
pub async fn set_starred(chat_id: &str, starred: bool) -> Result<Vec<ChatId>, String> {
    let args = cmd::StarArgs {
        chat_id: ChatId(chat_id.into()),
        starred,
    };
    call::<cmd::SetStarred>(args).await
}

pub async fn mark_unread(chat_id: &str, ts: Timestamp, seq_no: u64) -> Result<(), String> {
    let args = cmd::UnreadArgs {
        chat_id: ChatId(chat_id.into()),
        ts,
        seq_no,
    };
    call::<cmd::MarkUnread>(args).await
}

pub async fn pin_message(chat_id: &str, ts: Option<Timestamp>) -> Result<(), String> {
    let args = cmd::PinArgs {
        chat_id: ChatId(chat_id.into()),
        ts,
    };
    call::<cmd::PinMessage>(args).await
}

pub async fn forward_message(m: &Message, to_chat: &str, text: &str, payload_id: String) -> Result<Sent, String> {
    let args = cmd::ForwardArgs {
        from_chat: m.chat_id.clone(),
        ts: m.ts,
        thread: m.thread_parent,
        to_chat: ChatId(to_chat.into()),
        text: text.into(),
        payload_id,
    };
    call::<cmd::ForwardMessage>(args).await
}

/// Whether the organization has scheduled messages, as this connection's page says.
pub async fn scheduling_enabled() -> Result<bool, String> {
    call::<cmd::SchedulingEnabled>(()).await
}

/// Telemost is to send `args.text` to the chat at `args.send_at`, with the reply and options of
/// the field.
pub async fn schedule_message(args: cmd::ScheduleArgs) -> Result<ScheduledMessage, String> {
    call::<cmd::ScheduleMessage>(args).await
}

pub async fn scheduled_list(chat_id: &ChatId) -> Result<Vec<ScheduledMessage>, String> {
    call::<cmd::ScheduledList>(chat_args(&chat_id.0)).await
}

pub async fn scheduled_summary(chat_id: &ChatId) -> Result<ScheduledHint, String> {
    call::<cmd::ScheduledSummary>(chat_args(&chat_id.0)).await
}

/// Moves a scheduled message to `send_at`, or gives it a new `text`.
pub async fn update_scheduled(
    owner: &UserId,
    m: &ScheduledMessage,
    send_at: Option<Timestamp>,
    text: Option<String>,
) -> Result<ScheduledMessage, String> {
    let args = cmd::UpdateScheduledArgs {
        owner: owner.clone(),
        chat_id: m.chat_id.clone(),
        id: m.id.clone(),
        send_at,
        text,
    };
    call::<cmd::UpdateScheduled>(args).await
}

fn scheduled_args(owner: &UserId, m: &ScheduledMessage) -> cmd::ScheduledArgs {
    cmd::ScheduledArgs {
        owner: owner.clone(),
        chat_id: m.chat_id.clone(),
        id: m.id.clone(),
    }
}

pub async fn delete_scheduled(owner: &UserId, m: &ScheduledMessage) -> Result<(), String> {
    call::<cmd::DeleteScheduled>(scheduled_args(owner, m)).await
}

pub async fn send_attempt_now(args: cmd::AttemptArgs) -> Result<cmd::AttemptNow, String> {
    call::<cmd::SendAttemptNow>(args).await
}

pub async fn send_scheduled_now(owner: &UserId, m: &ScheduledMessage) -> Result<(), String> {
    call::<cmd::SendScheduledNow>(scheduled_args(owner, m)).await
}

/// `url` joins a call already going on in the chat instead of starting one.
pub async fn start_call(chat_id: &str, label: &str, url: Option<&str>) -> Result<(), String> {
    let args = cmd::StartCallArgs {
        chat_id: ChatId(chat_id.into()),
        label: label.into(),
        url: url.map(Into::into),
    };
    call::<cmd::StartCall>(args).await
}

pub async fn focus_call() -> Result<(), String> {
    call::<cmd::FocusCall>(()).await
}

pub async fn leave_call() -> Result<(), String> {
    call::<cmd::LeaveCall>(()).await
}

pub async fn ring_info() -> Result<Option<Ring>, String> {
    call::<cmd::RingInfo>(()).await
}

/// "Accept" or "Decline" in the incoming call dialog.
pub async fn answer_ring(accept: bool) -> Result<(), String> {
    call::<cmd::AnswerRing>(cmd::AnswerArgs { accept }).await
}

pub async fn current_call() -> Result<Option<CallInfo>, String> {
    call::<cmd::CurrentCall>(()).await
}

/// Puts `url`, the link of the open call, in the clipboard, from the backend.
pub async fn copy_call_link(url: &str) -> Result<(), String> {
    call::<cmd::CopyCallLink>(cmd::UrlArgs { url: url.into() }).await
}

pub async fn recommended_chats() -> Result<Vec<mostik_core::Chat>, String> {
    call::<cmd::RecommendedChats>(()).await
}

pub async fn join_chat(chat_id: &str) -> Result<mostik_core::Chat, String> {
    call::<cmd::JoinChat>(chat_args(chat_id)).await
}

/// Joins the chat of a link the user asked to join, by its invite hash if there is one.
pub async fn join_linked(
    chat_id: ChatId,
    invite_hash: Option<String>,
    connection: u64,
) -> Result<Option<mostik_core::Chat>, String> {
    call::<cmd::JoinLinked>(cmd::JoinLinkedArgs {
        chat_id,
        invite_hash,
        connection,
    })
    .await
}

/// Custom emoji sets of the user's organizations (from the disk cache until the chats are read).
pub async fn custom_emoji() -> Result<Vec<mostik_core::custom_emoji::EmojiSet>, String> {
    call::<cmd::CustomEmoji>(()).await
}

/// Picks an image for a new custom emoji.
pub async fn pick_emoji_image() -> Result<mostik_ipc::PickedFiles, String> {
    call::<cmd::PickEmojiImage>(()).await
}

/// Adds a custom emoji to the service chat of organization `org`; returns the new sets.
pub async fn add_custom_emoji(
    path: &str,
    name: &str,
    org: Option<u64>,
) -> Result<Vec<mostik_core::custom_emoji::EmojiSet>, String> {
    let args = cmd::NewEmoji {
        path: path.into(),
        name: name.into(),
        org,
    };
    call::<cmd::AddCustomEmoji>(args).await
}

/// Deletes an own custom emoji; returns the new sets.
pub async fn delete_custom_emoji(
    chat_id: &str,
    ts: Timestamp,
) -> Result<Vec<mostik_core::custom_emoji::EmojiSet>, String> {
    let args = cmd::DeleteEmojiArgs {
        chat_id: ChatId(chat_id.into()),
        ts,
    };
    call::<cmd::DeleteCustomEmoji>(args).await
}

/// News of the plugins: [`PluginEvent`].
pub const PLUGINS_EVENT: &str = "mostik://plugins";

/// The installed plugins.
pub async fn plugins() -> Result<PluginsState, String> {
    call::<cmd::Plugins>(()).await
}

/// Installs a plugin the user picks and approves in windows of the system; returns the plugins.
pub async fn install_plugin() -> Result<PluginsState, String> {
    call::<cmd::InstallPlugin>(()).await
}

/// Mostik's catalog of reviewed plugins, in the plugins returned: read again in the background when
/// `refresh`, or when the backend finds it old; what comes is news of the plugins.
pub async fn plugin_catalog(refresh: bool) -> Result<PluginsState, String> {
    call::<cmd::PluginCatalog>(cmd::CatalogArgs { refresh }).await
}

/// Installs plugin `id` from the catalog, or updates it to the newest version there, once the user
/// approves it in a window of the system; returns the plugins.
pub async fn install_from_catalog(id: &str) -> Result<PluginsState, String> {
    call::<cmd::InstallFromCatalog>(cmd::PluginIdArgs { id: id.into() }).await
}

/// Turns plugin `id` off, or on once the user approves it again; returns the plugins.
pub async fn set_plugin_enabled(id: &str, enabled: bool) -> Result<PluginsState, String> {
    let args = cmd::PluginToggleArgs { id: id.into(), enabled };
    call::<cmd::SetPluginEnabled>(args).await
}

/// Turns switch `setting` of plugin `id`'s section of Preferences on or off; returns the plugins.
pub async fn set_plugin_setting(id: &str, setting: &str, on: bool) -> Result<PluginsState, String> {
    let args = cmd::PluginSettingArgs {
        id: id.into(),
        setting: setting.into(),
        on,
    };
    call::<cmd::SetPluginSetting>(args).await
}

/// Picks value `choice` of plugin `id`'s setting `setting` that is a choice; returns the plugins.
pub async fn set_plugin_choice(id: &str, setting: &str, choice: &str) -> Result<PluginsState, String> {
    let args = cmd::PluginChoiceArgs {
        id: id.into(),
        setting: setting.into(),
        choice: choice.into(),
    };
    call::<cmd::SetPluginChoice>(args).await
}

/// Removes plugin `id` with its data, once the user agrees; returns the plugins.
pub async fn remove_plugin(id: &str) -> Result<PluginsState, String> {
    call::<cmd::RemovePlugin>(cmd::PluginIdArgs { id: id.into() }).await
}

/// Gives plugin `id` `rights` in `chats` and `sections` for `hours`, once the user agrees; returns the
/// plugins.
/// `ask`: the request of an agent it answers.
pub async fn grant_plugin_chats(id: &str, gives: Vec<PluginGive>, ask: Option<u64>) -> Result<PluginsState, String> {
    let args = cmd::PluginGrantArgs {
        id: id.into(),
        gives,
        ask,
    };
    call::<cmd::GrantPluginChats>(args).await
}

/// Ends the access of plugin `id` to `chats` and `sections`, or all of it when none is named: reading or
/// writing alone where `writes` says; returns the plugins.
pub async fn revoke_plugin_chats(
    id: &str,
    chats: Vec<ChatId>,
    sections: Vec<SectionRef>,
    writes: Option<bool>,
) -> Result<PluginsState, String> {
    let args = cmd::PluginRevokeArgs {
        id: id.into(),
        chats,
        sections,
        writes,
    };
    call::<cmd::RevokePluginChats>(args).await
}

/// Lets plugin `id` into the new chats of `section`, once the user agrees, or leaves them out; returns the
/// plugins.
pub async fn answer_plugin_section(id: &str, section: SectionRef, allow: bool) -> Result<PluginsState, String> {
    let args = cmd::PluginSectionArgs {
        id: id.into(),
        section,
        allow,
    };
    call::<cmd::AnswerPluginSection>(args).await
}

/// Sets what goes before the messages of plugin `id`; returns the plugins.
pub async fn set_plugin_prefix(id: &str, prefix: &str) -> Result<PluginsState, String> {
    let args = cmd::PluginPrefixArgs {
        id: id.into(),
        prefix: prefix.into(),
    };
    call::<cmd::SetPluginPrefix>(args).await
}

/// Refuses request `number` of an agent for access; returns the plugins.
pub async fn refuse_access(number: u64) -> Result<PluginsState, String> {
    call::<cmd::RefuseAccess>(cmd::NumberArgs { number }).await
}

/// Puts away hint `number` at more chats for plugin `id`, about `chats`; returns the plugins.
pub async fn dismiss_hint(id: String, number: u64, chats: Vec<ChatId>) -> Result<PluginsState, String> {
    call::<cmd::DismissHint>(cmd::HintArgs { id, number, chats }).await
}

/// Lets the agent of question `number` in, or does not; returns the plugins.
pub async fn answer_agent(number: u64, allow: bool) -> Result<PluginsState, String> {
    call::<cmd::AnswerAgent>(cmd::LetInArgs { number, allow }).await
}

/// The user's word about message `number` an agent wrote; returns the plugins.
pub async fn answer_outgoing(number: u64, answer: OutgoingAnswer) -> Result<PluginsState, String> {
    call::<cmd::AnswerOutgoing>(cmd::OutgoingArgs { number, answer }).await
}

/// Ends the access of the AI agents let in to plugin `id`; returns the plugins.
pub async fn disconnect_agents(id: &str) -> Result<PluginsState, String> {
    call::<cmd::DisconnectAgents>(cmd::PluginIdArgs { id: id.into() }).await
}

/// Lets agents ask for access to plugin `id` again after a refusal; returns the plugins.
pub async fn allow_agents(id: &str) -> Result<PluginsState, String> {
    call::<cmd::AllowAgents>(cmd::PluginIdArgs { id: id.into() }).await
}

/// Turns the tools and prompts `keys` of plugin `id` on or off; returns the plugins.
pub async fn set_plugin_tools(id: &str, keys: Vec<String>, on: bool) -> Result<PluginsState, String> {
    let args = cmd::PluginToolsArgs {
        id: id.into(),
        keys,
        on,
    };
    call::<cmd::SetPluginTools>(args).await
}

/// How many requests to Telemost all plugins together may make; returns the plugins.
pub async fn set_requests_limit(limit: RequestsLimit) -> Result<PluginsState, String> {
    call::<cmd::SetRequestsLimit>(cmd::RequestsLimitArgs { limit }).await
}

/// Turns every plugin off and ends their grants; returns the plugins.
pub async fn disable_all_plugins() -> Result<PluginsState, String> {
    call::<cmd::DisableAllPlugins>(()).await
}

/// Takes the list of plugins changed outside Mostik as it is, after a window of the system;
/// returns the plugins.
pub async fn accept_plugins_list() -> Result<PluginsState, String> {
    call::<cmd::AcceptPluginsList>(()).await
}

/// The latest lines of the plugins' log, newest first.
pub async fn plugin_audit() -> Result<Vec<AuditEntry>, String> {
    call::<cmd::PluginAudit>(()).await
}

/// Plugin `id`'s own chat.
pub async fn plugin_chat(id: &str) -> Result<PluginChat, String> {
    call::<cmd::PluginChat>(cmd::PluginIdArgs { id: id.into() }).await
}

/// Writes `text` in plugin `id`'s own chat, in its conversation `conversation` (a new one for none, of a plugin
/// that asks agents): the plugin answers there. The chat after.
pub async fn plugin_chat_send(id: &str, text: &str, conversation: Option<&str>) -> Result<PluginChat, String> {
    let args = cmd::PluginChatSendArgs {
        id: id.into(),
        text: text.into(),
        conversation: conversation.map(Into::into),
    };
    call::<cmd::PluginChatSend>(args).await
}

/// Stops the answer coming in conversation `conversation` of plugin `id`'s chat. The chat after.
pub async fn plugin_chat_stop(id: &str, conversation: &str) -> Result<PluginChat, String> {
    let args = cmd::ConversationArgs {
        id: id.into(),
        conversation: conversation.into(),
    };
    call::<cmd::PluginChatStop>(args).await
}

/// Closes conversation `conversation` of plugin `id`'s chat. The chat after.
pub async fn plugin_chat_close(id: &str, conversation: &str) -> Result<PluginChat, String> {
    let args = cmd::ConversationArgs {
        id: id.into(),
        conversation: conversation.into(),
    };
    call::<cmd::PluginChatClose>(args).await
}

/// The thread of answer `n` of `conversation`, the one it has when there is: its key.
pub async fn plugin_chat_fork(id: &str, conversation: &str, n: u64) -> Result<String, String> {
    let args = cmd::ForkArgs {
        id: id.into(),
        conversation: conversation.into(),
        n,
    };
    call::<cmd::PluginChatFork>(args).await
}

/// The model of a conversation from its next answer; the agent's default for none. The chat after.
pub async fn plugin_chat_model(id: &str, conversation: &str, model: Option<String>) -> Result<PluginChat, String> {
    let args = cmd::ModelArgs {
        id: id.into(),
        conversation: conversation.into(),
        model,
    };
    call::<cmd::PluginChatModel>(args).await
}

/// Stops an agent's answer for a chat's field.
pub async fn stop_answer(turn: u64) -> Result<(), String> {
    call::<cmd::StopAnswer>(cmd::TurnArgs { turn }).await
}

/// Forgets a program let in as the runner of agents: it asks again.
pub async fn forget_runner(program: &str) -> Result<PluginsState, String> {
    call::<cmd::ForgetRunner>(cmd::RunnerArgs {
        program: program.into(),
    })
    .await
}

/// The user pressed button `action` of plugin `id`'s message `n` written at `ts`, as it was at revision `rev`;
/// returns the chat after.
pub async fn plugin_chat_press(id: &str, (n, ts, rev): (u64, u64, u64), action: &str) -> Result<PluginChat, String> {
    let args = cmd::PluginChatPressArgs {
        id: id.into(),
        n,
        ts,
        rev,
        action: action.into(),
    };
    call::<cmd::PluginChatPress>(args).await
}

/// The user saw plugin `id`'s chat up to message `n`; returns the plugins.
pub async fn plugin_chat_read(id: &str, conversation: Option<&str>, n: u64) -> Result<PluginsState, String> {
    let args = cmd::PluginChatReadArgs {
        id: id.into(),
        conversation: conversation.map(Into::into),
        n,
    };
    call::<cmd::PluginChatRead>(args).await
}

/// Whether the new messages of plugin `id`'s chat notify; returns the plugins.
pub async fn plugin_chat_mute(id: &str, muted: bool) -> Result<PluginsState, String> {
    call::<cmd::PluginChatMute>(cmd::PluginChatMuteArgs { id: id.into(), muted }).await
}

pub async fn plugin_chat_agent(
    id: &str,
    profile: Option<String>,
    model: Option<String>,
) -> Result<PluginsState, String> {
    call::<cmd::PluginChatAgent>(cmd::PluginChatAgentArgs {
        id: id.into(),
        profile,
        model,
    })
    .await
}

pub async fn plugin_chat_keep(id: &str, days: u8) -> Result<PluginsState, String> {
    call::<cmd::PluginChatKeep>(cmd::PluginChatKeepArgs { id: id.into(), days }).await
}

/// Runs the plugin command `text` (`/name args`) typed in `chat`, in the thread of `thread`, replying to
/// `quote` when the field had one.
pub async fn run_plugin_command(
    chat: &ChatId,
    thread: Option<Timestamp>,
    text: &str,
    quote: Option<Message>,
) -> Result<(), String> {
    let args = cmd::PluginCommandArgs {
        chat_id: chat.clone(),
        thread,
        text: text.into(),
        quote,
    };
    call::<cmd::RunPluginCommand>(args).await
}

/// Runs `action` of plugin `id` on message `m`, picked in its menu in the thread of `thread`.
pub async fn run_plugin_action(id: &str, action: &str, thread: Option<Timestamp>, m: &Message) -> Result<(), String> {
    let args = cmd::PluginActionArgs {
        id: id.into(),
        action: action.into(),
        thread,
        message: m.clone(),
    };
    call::<cmd::RunPluginAction>(args).await
}

/// How a plugin, as it was installed, draws the messages in the colours of `theme`.
pub async fn plugin_look((id, install): (String, u64), theme: scene::Theme, lang: Lang) -> Result<Look, String> {
    let lang = lang.into();
    call::<cmd::PluginLook>(cmd::PluginLookArgs {
        id,
        install,
        theme,
        lang,
    })
    .await
}

/// What a plugin, as it was installed, has behind the messages now, in the colours of `theme`; `calm` where the system
/// asks for less motion.
pub async fn plugin_backdrop(
    (id, install): (String, u64),
    theme: scene::Theme,
    calm: bool,
    lang: Lang,
) -> Result<Backdrop, String> {
    call::<cmd::PluginBackdrop>(cmd::PluginBackdropArgs {
        id,
        install,
        theme,
        calm,
        lang: lang.into(),
    })
    .await
}

/// A preview scoped to this file selection.
pub fn local_file_url(file: &PendingFile, size: Option<&str>) -> String {
    attachment_url("local", &file.path, size)
}

/// Image of a custom emoji: the backend serves it from its disk cache.
pub fn emoji_url(file_id: &str) -> String {
    attachment_url("emoji", file_id, None)
}

#[cfg(test)]
mod tests {
    use mostik_ipc::cmd;

    /// Public functions here that are not the wrapper of a JSON command, and why.
    const NOT_WRAPPERS: [(&str, &str); 6] = [
        ("listen", "subscribes to an event, calls no command"),
        (
            "keep_file",
            "sends raw bytes with cmd::KeepFile::NAME, not call::<cmd::KeepFile>",
        ),
        ("window_minimize", "calls the core window plugin directly"),
        ("window_toggle_maximize", "calls the core window plugin directly"),
        ("window_close", "calls the core window plugin directly"),
        ("window_is_maximized", "calls the core window plugin directly"),
    ];

    fn snake(ty: &str) -> String {
        let mut out = String::new();
        for (i, ch) in ty.chars().enumerate() {
            if ch.is_ascii_uppercase() && i > 0 {
                out.push('_');
            }
            out.push(ch.to_ascii_lowercase());
        }
        out
    }

    /// Each wrapper calls the command it is named after, exactly once: `typing` cannot call
    /// `call::<cmd::LeaveChat>`, which has the same arguments and result and so compiles. And
    /// every command has exactly one wrapper.
    #[test]
    fn wrappers_call_the_command_they_are_named_after() {
        // The checkout may have CRLF line ends (`core.autocrlf`).
        let src = include_str!("bridge.rs").replace("\r\n", "\n");
        let src = src.as_str();
        // Built from parts, so this test's own text is not taken for a function.
        let marker = concat!("pub async ", "fn ");
        let mut wrapped = Vec::new();
        for (at, _) in src.match_indices(marker) {
            let line_start = src[..at].rfind('\n').map_or(0, |i| i + 1);
            if line_start != at {
                continue;
            }
            let rest = &src[at + marker.len()..];
            let name_end = rest.find(|c: char| !(c.is_alphanumeric() || c == '_')).expect("name");
            let name = &rest[..name_end];
            let body_start = rest.find("{\n").expect("body");
            let body_end = body_start + rest[body_start..].find("\n}\n").expect("end of the body");
            let body: String = rest[body_start..body_end]
                .chars()
                .filter(|c| !c.is_whitespace())
                .collect();
            let calls: Vec<&str> = body
                .match_indices("call::<cmd::")
                .map(|(i, m)| {
                    let ty = &body[i + m.len()..];
                    &ty[..ty.find('>').expect("end of the command type")]
                })
                .collect();
            if let Some((_, why)) = NOT_WRAPPERS.iter().find(|(n, _)| *n == name) {
                assert!(calls.is_empty(), "{name} ({why}) calls {calls:?}");
                if name == "keep_file" {
                    // The wrapper of cmd::KeepFile, by its raw transport.
                    assert!(
                        body.contains("cmd::KeepFile::NAME"),
                        "keep_file does not use cmd::KeepFile::NAME"
                    );
                    wrapped.push(name.to_owned());
                }
                continue;
            }
            assert_eq!(calls.len(), 1, "{name}: calls {calls:?}, not exactly one command");
            assert_eq!(snake(calls[0]), name, "{name} calls cmd::{}", calls[0]);
            wrapped.push(name.to_owned());
        }
        wrapped.sort_unstable();
        let mut all: Vec<String> = cmd::ALL.iter().map(|c| c.name.to_owned()).collect();
        all.sort_unstable();
        assert_eq!(wrapped, all, "each command needs exactly one wrapper");
    }

    /// Commands are called only from their wrappers: outside the tests the file has one
    /// `call::<cmd::…>` per JSON command (all but `keep_file`) and calls `invoke` only from
    /// `call`, so a private helper cannot call another command on the side.
    #[test]
    fn commands_are_called_only_from_wrappers() {
        let src = include_str!("bridge.rs").replace("\r\n", "\n");
        let code = &src[..src.find(concat!("#[cfg(", "test)]")).expect("test module")];
        assert_eq!(code.matches("call::<cmd::").count(), cmd::ALL.len() - 1);
        let invokes = code
            .match_indices("invoke(")
            .filter(|&(i, _)| !code[..i].ends_with(|c: char| c.is_alphanumeric() || c == '_'))
            .count();
        assert_eq!(invokes, 1, "invoke( outside call");
    }
}
