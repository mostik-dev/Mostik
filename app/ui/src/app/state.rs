//! Window state shared by all components (`Ctx`) and the types it holds, with the helpers around
//! it: the native menu check, the stored widths and drafts, the settings put on the document.

use std::collections::{HashMap, HashSet, VecDeque};

use leptos::__reexports::send_wrapper::SendWrapper;
use leptos::ev;
use leptos::prelude::*;
use leptos::task::spawn_local;
use mostik_core::scheduled::ScheduledMessage;
use mostik_core::*;
use wasm_bindgen::JsCast;
use wasm_bindgen::closure::Closure;

use crate::i18n::Lang;
#[cfg(feature = "demo")]
use crate::ops;
use crate::settings::{Settings, Titlebar};
use crate::{bridge, folders, hidden, order, storage, time};

use super::preferences::PrefTab;

/// Where a message is written: a chat, and the parent of the thread for a thread reply.
pub type Place = (ChatId, Option<Timestamp>);

/// Window state shared by all components.
#[derive(Clone, Copy)]
pub struct Ctx {
    pub snap: RwSignal<Snapshot>,
    pub current: RwSignal<ChatId>,
    /// What lies over the current chat on the right, bottom first (see [`Pane`]). The ops change it
    /// (see `ops::nav`); `thread`, `profile` and `details` say what it shows.
    pub panes: RwSignal<Vec<Pane>>,
    /// How many of [`Ctx::panes`], from the bottom, were there as the user chose the page of the Home view
    /// shown (`ops::show_page`): the page goes over them where there is no room for both.
    pub panes_under: RwSignal<usize>,
    /// The current chat's thread: in the right pane, or under a profile or the details over it.
    pub thread: Memo<Option<Timestamp>>,
    pub collapsed: RwSignal<HashSet<String>>,
    /// "Find a conversation" above the sidebar sections: while it has text, the sections show
    /// only the conversations whose name has it.
    pub sb_query: RwSignal<String>,
    pub about: RwSignal<bool>,
    /// The "Report a bug" dialog is open.
    pub bug_report: RwSignal<bool>,
    /// "Invite" in the call window of a call with no group chat the user adds people to: the people
    /// picked get a direct message with the link.
    pub call_invite: RwSignal<Option<CallInvite>>,
    /// The target of a captioned meeting link, pending a click on Join.
    pub confirm_meeting: RwSignal<Option<String>>,
    /// The chat of a link the user is not in, offered to join.
    pub join_link: RwSignal<Option<crate::ops::JoinOffer>>,
    /// New version of Mostik: the "Update" button in the top bar.
    pub update: RwSignal<bridge::UpdateStatus>,
    /// `true` means data from Telemost (in Tauri), `false` means demo data in a browser.
    pub live: bool,
    pub phase: RwSignal<Phase>,
    pub online: RwSignal<bool>,
    pub(super) typing: super::typing::Typing,
    pub last_typing: RwSignal<f64>,
    pub exhausted: RwSignal<HashSet<ChatId>>,
    /// Chats an older history page is being loaded for.
    pub loading_older: RwSignal<std::collections::HashSet<ChatId>>,
    /// Which replies of the threads opened are loaded, and which of them the pane shows.
    pub thread_pages: RwSignal<HashMap<crate::ops::Thread, crate::ops::ThreadPages>>,
    /// Who replied in the threads of the feed, as pages of their latest replies told
    /// ([`crate::ops::want_faces`]).
    pub found_faces: RwSignal<HashMap<crate::ops::Thread, crate::ops::FoundFaces>>,
    /// The loaded replies of the threads of the chat open, by the parent ([`crate::ops::reply_index`]).
    pub reply_index: Memo<HashMap<Timestamp, Vec<crate::ops::Reply>>>,
    /// The open thread whose pane is to go to where it is to show ([`crate::ops::thread_spot`]), the
    /// replies being there now.
    pub thread_place: RwSignal<Option<crate::ops::Thread>>,
    /// Where the new messages of the open chat and thread started, read since ([`crate::ops::new_mark`]).
    pub fresh: RwSignal<HashMap<(ChatId, Option<Timestamp>), crate::ops::Mark>>,
    /// The feeds whose line "New" is fading out: read and seen a moment ago (`ops::unread::fade_seen_new`).
    pub new_fading: RwSignal<HashMap<(ChatId, Option<Timestamp>), crate::ops::Fade>>,
    /// The stretch of history a jump to a date has opened in place of the latest messages.
    pub detached: RwSignal<Option<Detached>>,
    /// A newer page of the stretch is being loaded.
    pub loading_newer: RwSignal<bool>,
    /// The chat whose history a jump to a date is asking for.
    pub jumping: RwSignal<Option<ChatId>>,
    /// Where the message list of a chat is to scroll once it has what is asked for.
    pub place: RwSignal<Option<(ChatId, ListPlace)>>,
    /// "Jump to a specific date": the calendar, opened on the month of this time.
    pub date_picker: RwSignal<Option<Timestamp>>,
    pub editing: RwSignal<Option<Message>>,
    /// Whether the edit was opened in the thread pane: a thread's parent shows both in the chat
    /// and on top of the pane, and only one of them opens the editor.
    pub editing_in_thread: RwSignal<bool>,
    /// The messages whose edit is on its way, with the text it saves as the editor showed it: another editor of the
    /// message opens with it ([`crate::ops::edit_text`]).
    pub saving_edits: RwSignal<HashMap<(ChatId, Timestamp), String>>,
    pub confirm_delete: RwSignal<Option<Message>>,
    /// Channel the user is about to leave from the sidebar menu: waits for confirmation.
    pub confirm_leave: RwSignal<Option<ChatId>>,
    /// The message whose reaction picker is open, and whether in the thread pane: a thread's parent is also in the feed.
    pub picker: RwSignal<Option<(ChatId, Timestamp, bool)>>,
    /// Where to open the reaction picker: the top right corner of the clicked button.
    pub picker_at: RwSignal<(f64, f64)>,
    /// Right-click menu (as in Slack, at the cursor).
    pub ctx_menu: RwSignal<Option<CtxMenu>>,
    pub error: RwSignal<Option<String>>,
    pub notice: RwSignal<Option<String>>,
    /// Download cards at the bottom right, oldest first (see `downloads.rs`).
    pub downloads: RwSignal<Vec<super::downloads::Download>>,
    /// Changes as a message field comes or goes: the download cards stand above the fields.
    pub fields: RwSignal<u32>,
    /// The image viewer, when open: the pictures it pages through and the one shown.
    pub lightbox: RwSignal<Option<super::viewer::Gallery>>,
    pub me_menu: RwSignal<bool>,
    /// Selected organization (if there are several): the sidebar shows its chats and direct messages.
    pub org: RwSignal<Option<u64>>,
    /// Chat navigation history for the "Back" and "Forward" buttons.
    pub nav_back: RwSignal<Vec<ChatId>>,
    pub nav_forward: RwSignal<Vec<ChatId>>,
    /// Recently opened chats, for the "History" button.
    pub recent: RwSignal<Vec<ChatId>>,
    /// Message reached from search or a link: scroll to it and highlight it.
    pub highlight: RwSignal<Option<(ChatId, Timestamp)>>,
    /// Chats the user marked unread here, each with its "Mark unread" actions: they stay
    /// unread until the user comes back to one (selects it, or returns to it from a page of the Home
    /// view) or marks it read. Nothing reads them meanwhile: not the chat in front, not a read marker
    /// of the user's own (a late one of a read from before, or a read on another device).
    pub kept_unread: RwSignal<crate::ops::KeptUnread>,
    /// Message being forwarded (the "Forward message" dialog).
    pub forwarding: RwSignal<Option<Message>>,
    /// The last message the user began to send from this window outside the queue to a feed or thread on
    /// screen (see `ops::sent_aside`): that goes to the bottom as it goes, as for one sent from the field.
    pub sent_aside: RwSignal<Option<crate::ops::Aside>>,
    /// The tab of the chat header that is open.
    pub chat_tab: RwSignal<ChatTab>,
    /// The window's width, in pixels.
    pub win_w: RwSignal<f64>,
    /// The views keep their size while a video is full screen and a moment after (see `screen_hold`):
    /// what they show then is not where the user is, nor in sight.
    pub screen_held: RwSignal<bool>,
    /// The width of the thread or profile pane ([`pane_width`]); `None` when it takes the whole
    /// column in place of the chat.
    pub pane_w: Memo<Option<f64>>,
    /// The thread or profile pane is open and takes the whole column in place of the chat (a
    /// window too narrow for both): the chat's messages are out of sight. The layout shows it so,
    /// and the chat is not read meanwhile.
    pub pane_full: Memo<bool>,
    /// The thread or profile pane is open and has no room beside the page of the Home view the user went
    /// to after it: it does not show, nor is it read, until they are back in the chat.
    pub pane_under: Memo<bool>,
    /// The "Browse channels" dialog.
    pub browsing: RwSignal<bool>,
    pub settings: RwSignal<Settings>,
    /// The title bar mode the running window was created with, once the backend has told it.
    pub window_frame: RwSignal<Option<Titlebar>>,
    /// The title bar mode chosen could not be saved for the next start.
    pub frame_unsaved: RwSignal<bool>,
    pub status_dialog: RwSignal<bool>,
    /// Files attached to each composer (picked in the dialog, dropped or pasted), by chat and the
    /// thread's parent (`None` for the chat's own field): a file attached in one chat or thread
    /// never goes to another.
    pub pending_files: RwSignal<std::collections::HashMap<Place, Vec<bridge::PendingFile>>>,
    /// One worker sends the text parts of each field in order, across composer rebuilds.
    pub sending: RwSignal<HashSet<super::drafts::DraftKey>>,
    /// Plugin commands still running, even if their composer has been rebuilt.
    pub running_commands: RwSignal<HashSet<super::drafts::DraftKey>>,
    /// Pending messages and failed sends, shown in the feed until they are sent.
    pub outbox: RwSignal<Vec<crate::ops::Outgoing>>,
    pub new_message: RwSignal<bool>,
    /// The "Create a channel" dialog.
    pub creating_channel: RwSignal<Option<NewChannel>>,
    /// The chat's details dialog, hidden while a profile opened from it is over it.
    pub details: Memo<Option<DetailsTab>>,
    /// What is selected in the rail and sidebar: home, direct messages or "Drafts & sent".
    pub view: RwSignal<ViewMode>,
    /// What every message field has not sent yet: text, caret and reply (see [`super::drafts`]).
    pub drafts: RwSignal<super::drafts::Drafts>,
    /// The profile the right pane shows (over the thread, if one is open) and the loaded profiles.
    pub profile: Memo<Option<UserId>>,
    pub profiles: RwSignal<std::collections::HashMap<UserId, UserProfile>>,
    pub pref_tab: RwSignal<PrefTab>,
    /// The plugin whose page Preferences open at, with the chats that may be of use to its agent.
    pub hinted: RwSignal<Option<String>>,
    /// Widths the user drags with the mouse (as in Slack), in pixels.
    pub sidebar_w: RwSignal<f64>,
    pub thread_w: RwSignal<f64>,
    pub dragging: RwSignal<Option<Drag>>,
    /// Custom chat order in the sidebar sections, kept between runs.
    pub chat_order: RwSignal<order::ChatOrder>,
    /// A sidebar chat being dragged to a new place.
    pub chat_drag: RwSignal<Option<ChatDrag>>,
    /// A sidebar section being dragged to a new place.
    pub section_drag: RwSignal<Option<SectionDrag>>,
    pub prefs: RwSignal<bool>,
    pub search: RwSignal<String>,
    /// Time in ms for visible clocks and countdowns.
    pub now: RwSignal<f64>,
    /// The call window that is open now, shown at the bottom of the sidebar like a Slack huddle.
    pub call: RwSignal<Option<bridge::CallInfo>>,
    /// A call ringing for the user: the incoming call dialog shows while it is set.
    pub ring: RwSignal<Option<bridge::Ring>>,
    /// Calls going on in chats, with the meeting links.
    pub active_calls: Memo<std::collections::BTreeMap<ChatId, String>>,
    pub call_activity: RwSignal<std::collections::HashMap<ChatId, crate::ops::call_activity::CallActivity>>,
    /// Followed threads with their unread replies, newest first.
    pub threads: RwSignal<Vec<FollowedThread>>,
    /// The latest messages removed as deleted, so a deletion is counted once (see `ops::snapshot::remove`).
    pub deleted: RwSignal<VecDeque<(ChatId, Timestamp)>>,
    /// The latest message outside the loaded history of its chat that a push changed (an edit of
    /// an old message, its reactions): the feed has no copy to change, and a copy asked for alone
    /// (a pinned one) is asked for again.
    pub older_changed: RwSignal<Option<(ChatId, Timestamp)>>,
    /// The chat or the thread open has come to be held unread till the line "New" is in view, maybe with
    /// nothing in it changed: the lists look whether it is.
    pub line_awaited: Trigger,
    /// Where the loaded history of a chat starts has moved (see `ops::in_history`).
    pub history_moved: Trigger,
    /// Chats hidden from the sidebar with "×", kept between runs.
    pub hidden: RwSignal<hidden::Hidden>,
    /// Chats opened from "Find a conversation", shown whatever the sidebar filter, kept between runs.
    pub kept: RwSignal<hidden::Kept>,
    /// Own sidebar sections: the Telemost chat folders of the current organization.
    pub folders: Memo<folders::Folders>,
    pub(crate) folder_edits: RwSignal<crate::ops::FolderEdits>,
    /// The sidebar sections: the Telemost ones with the folders.
    pub sections: Memo<Vec<Section>>,
    /// The current organization (see `org::current_org`): what depends on it does not follow
    /// every change of the snapshot.
    pub org_now: Memo<Option<Organization>>,
    /// The "New section" / "Rename section" dialog.
    pub folder_edit: RwSignal<Option<FolderEdit>>,
    /// Custom emoji of the user's organizations.
    pub custom: RwSignal<Vec<mostik_core::custom_emoji::EmojiSet>>,
    /// The "Add custom emoji" dialog, opened from the emoji picker as in Slack.
    pub adding_emoji: RwSignal<bool>,
    pub sticker_catalog: RwSignal<crate::ops::stickers::Catalog>,
    pub sticker_preview: RwSignal<Option<String>>,
    /// The own message whose readers and reactions the "Who read it" window shows.
    pub audience: RwSignal<Option<Message>>,
    /// The voice message playing or paused.
    pub voice: RwSignal<Option<super::voice::VoiceNow>>,
    /// Ticks while a voice message plays, to move its player on.
    pub voice_clock: RwSignal<f64>,
    /// The voice message being recorded, and for which field.
    pub recording: RwSignal<Option<crate::ops::Recording>>,
    /// Recorded voice messages waiting in their fields to be sent.
    pub pending_voice: RwSignal<std::collections::HashMap<super::drafts::DraftKey, mostik_ipc::RecordedVoice>>,
    /// The installed plugins, as the backend last told.
    pub plugins: RwSignal<bridge::PluginsState>,
    /// The look of the messages, once the plugin the user turned on for it has told ([`super::look`]); without one, it is
    /// Mostik's own.
    pub look: RwSignal<super::asked::Got<std::sync::Arc<bridge::Look>>>,
    /// What is behind them ([`super::backdrop`]).
    pub backdrop: RwSignal<super::asked::Got<super::backdrop::Backdrop>>,
    /// The colours of the theme on the page, for the plugins of these: read once one is turned on.
    pub theme: RwSignal<Option<bridge::scene::Theme>>,
    /// The system asks for less motion.
    pub calm: RwSignal<bool>,
    /// Whether the pictures and videos of messages are shown in the feed: followed on its own, so that no other setting builds
    /// them anew.
    pub inline_media: Memo<bool>,
    /// The plugin whose own chat [`ViewMode::PluginChat`] shows, and how many times a plugin's chat
    /// changed: what shows one reads it again.
    pub plugin_chat: RwSignal<Option<String>>,
    pub plugin_chat_news: RwSignal<u64>,
    /// The pieces of agents' answers come for the plugin chat that is open, for it to take.
    pub plugin_stream: RwSignal<Vec<crate::ops::Piece>>,
    /// What is typed in the plugins' chats and has not gone, for this session.
    pub plugin_drafts: RwSignal<super::plugin_drafts::PluginDrafts>,
    /// The backend has told the plugins (always so in the browser demo, which has none): until
    /// then a `/command` is not sent as text, it may be a plugin's.
    pub plugins_known: RwSignal<bool>,
    /// Texts plugins offer for the message fields, at most one per field and plugin; in memory only.
    pub offers: RwSignal<Vec<crate::ops::Offer>>,
    /// What Telemost has scheduled to send later (see `ops::scheduled`).
    pub scheduled: RwSignal<crate::ops::scheduled::Scheduled>,
    /// The dialog of a custom time to send at, and what for.
    pub schedule_pick: RwSignal<Option<SchedulePick>>,
    /// The scheduled message whose text is being changed, and the one about to be deleted.
    pub scheduled_edit: RwSignal<Option<ScheduledMessage>>,
    pub scheduled_delete: RwSignal<Option<ScheduledMessage>>,
    /// The tab "Drafts & sent" shows.
    pub drafts_tab: RwSignal<DraftsTab>,
}

/// The tabs of "Drafts & sent", as in Slack.
#[derive(Clone, Copy, PartialEq)]
pub enum DraftsTab {
    Drafts,
    Scheduled,
    Sent,
}

impl DraftsTab {
    /// The tab shown: with scheduling not offered (turned off, offline) "Scheduled" is gone, and
    /// Drafts shows instead.
    pub fn shown(self, scheduling: bool) -> Self {
        match self {
            Self::Scheduled if !scheduling => Self::Drafts,
            tab => tab,
        }
    }
}

/// What a custom time to send at is picked for.
#[derive(Clone, PartialEq)]
pub enum SchedulePick {
    /// What the field of the chat has.
    Field(ChatId),
    /// A message scheduled already.
    Move(ScheduledMessage),
}

/// A stretch of a chat's history away from its latest messages, opened by a jump to a date (see
/// `ops::jump_to_date`): the feed shows it alone, up to `to`, and loads newer pages below it until
/// it meets the latest messages, or "Jump to recent" takes the feed back to them.
#[derive(Clone, Debug, PartialEq)]
pub struct Detached {
    pub chat: ChatId,
    /// The newest record of the stretch: the next newer page goes on after it.
    pub to: Timestamp,
}

/// Where the message list is to scroll.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ListPlace {
    /// The top: the start of the chat.
    Top,
    /// The day of this message at the top of the view, as after a jump to a date in Slack.
    Day(Timestamp),
    /// The bottom, with the latest messages.
    Bottom,
    /// This message this far below the top of the view: where the user left the chat.
    At(Timestamp, f64),
}

/// What the section name dialog does.
#[derive(Clone, PartialEq)]
pub enum FolderEdit {
    /// Creates a section, moving the chat into it.
    New(Option<ChatId>),
    Rename(String),
}

/// A sidebar chat held with the mouse button.
#[derive(Clone, PartialEq)]
pub struct ChatDrag {
    pub section: String,
    pub chat: ChatId,
    /// Where the button went down.
    pub from: (f64, f64),
    /// The pointer moved far enough: it is a drag, not a click.
    pub active: bool,
    /// Where the chat would go.
    pub target: Option<DropAt>,
    /// Already dropped: the click that follows the button release must not open the chat.
    pub dropped: bool,
}

/// Drop place of a dragged chat: a section and, among its rows, next to this chat (after it with
/// `true`); an empty section has no rows.
#[derive(Clone, PartialEq)]
pub struct DropAt {
    pub section: String,
    pub anchor: Option<(ChatId, bool)>,
}

/// A sidebar section held with the mouse button.
#[derive(Clone, PartialEq)]
pub struct SectionDrag {
    pub section: String,
    /// Where the button went down.
    pub from: (f64, f64),
    /// The pointer moved far enough: it is a drag, not a click.
    pub active: bool,
    /// Where the section would go.
    pub target: Option<SectionDrop>,
    /// Already dropped: the click that follows the button release must not fold the section.
    pub dropped: bool,
}

/// Drop place of a dragged section: next to another section, after it with `after`.
#[derive(Clone, PartialEq)]
pub struct SectionDrop {
    pub section: String,
    pub after: bool,
}

/// Where "Create a channel" was started: from one's own section, the new channel goes into it.
#[derive(Clone, Default, PartialEq)]
pub struct NewChannel {
    pub folder: Option<String>,
}

/// Open right-click menu: the point that was clicked and what for.
#[derive(Clone)]
pub struct CtxMenu {
    pub x: f64,
    pub y: f64,
    pub target: CtxTarget,
}

#[derive(Clone)]
pub enum CtxTarget {
    Message {
        msg: Box<Message>,
        mine: bool,
        /// Text selected in the message when the menu opened: "Quote selection" sends it.
        quote: Option<String>,
        /// The menu is of the message's row in the thread pane.
        in_thread: bool,
    },
    Chat(ChatId),
    /// The "⋮" menu in a channel header.
    ChatHeader(ChatId),
    /// "Sidebar settings" menu at the organization name.
    SidebarPrefs,
    /// A person: right click on an author's name or avatar.
    User(UserId),
    /// Sidebar section header.
    Section(String),
    /// Organization menu: the name in the sidebar header.
    Workspace,
    /// Organization switcher: the tile in the rail.
    Organizations,
    /// "Add channels": create or browse.
    AddChannels,
    /// "Jump to…": the menu of the day pill whose day starts with this message.
    DayJump(Timestamp),
    /// "Send later": the arrow next to Send in the field of the chat.
    SendLater(ChatId),
    /// A misspelled word of a message field, at text offsets `at` of its text `was`, and its
    /// corrections (#99).
    Spelling {
        field: crate::compose::Field,
        word: String,
        was: String,
        at: (u32, u32),
        fixes: Vec<String>,
    },
}

impl CtxMenu {
    /// The message the menu is of: its chat and time.
    pub(super) fn message(&self) -> Option<(ChatId, Timestamp)> {
        match &self.target {
            CtxTarget::Message { msg, .. } => Some((msg.chat_id.clone(), msg.ts)),
            _ => None,
        }
    }

    pub(super) fn is_chat(&self, id: &ChatId) -> bool {
        matches!(&self.target, CtxTarget::Chat(chat) if chat == id)
    }
}

/// A right click that needs the system editing menu rather than the UI menu:
/// in a text field, on selected text, on a link or an image. Slack works the same way.
pub(super) fn wants_native_menu(e: &ev::MouseEvent) -> bool {
    let selected = window()
        .get_selection()
        .ok()
        .flatten()
        .is_some_and(|s| !s.is_collapsed());
    let editable = e
        .target()
        .and_then(|t| wasm_bindgen::JsCast::dyn_into::<web_sys::Element>(t).ok())
        .and_then(|el| {
            el.closest("input, textarea, [contenteditable], a[href], .images img, .viewer img")
                .ok()
                .flatten()
        })
        .is_some();
    selected || editable
}

/// Text selected within the text of message `ts` (one message, not a forwarded one inside it):
/// what "Quote selection" quotes.
pub(super) fn selected_in_message(ts: Timestamp) -> Option<String> {
    let sel = window().get_selection().ok().flatten()?;
    if sel.is_collapsed() {
        return None;
    }
    let text_of = |node: Option<web_sys::Node>| -> Option<web_sys::Element> {
        let node = node?;
        let el = match node.dyn_ref::<web_sys::Element>() {
            Some(el) => el.clone(),
            None => node.parent_element()?,
        };
        let text = el.closest(".msg-text").ok().flatten()?;
        let row = text.closest(".msg").ok().flatten()?;
        let own = text.closest(".fwd, .reply-ref").ok().flatten().is_none();
        (own && row.get_attribute("data-ts") == Some(ts.to_string())).then_some(text)
    };
    let start = text_of(sel.anchor_node())?;
    let end = text_of(sel.focus_node())?;
    if !start.is_same_node(Some(&end)) {
        return None;
    }
    let quote = String::from(sel.to_string()).trim().to_owned();
    (!quote.is_empty()).then_some(quote)
}

/// Outside the app (`scripts/ui.sh serve`, a build with the `demo` feature): the demo data,
/// with `#dev` open.
#[cfg(feature = "demo")]
pub(super) fn show_demo(c: Ctx) {
    let mut demo = mostik_core::mock::demo((js_sys::Date::now() * 1000.0) as Timestamp);
    demo.read_chat(&ChatId("dev".into()));
    c.snap.set(demo);
    c.phase.set(Phase::Ready);
    ops::load_threads(c);
    ops::open_chat(c, ChatId("dev".into()));
}

/// Closes the right-click menu.
pub(super) fn close_menus(c: Ctx) {
    c.ctx_menu.set(None);
}

#[derive(Clone, Copy, PartialEq)]
pub enum Drag {
    Sidebar,
    Thread,
}

pub(super) const RAIL_W: f64 = 70.0;
pub(super) const SIDEBAR_RANGE: (f64, f64) = (200.0, 480.0);
pub(super) const THREAD_MIN: f64 = 320.0;
pub(super) const MAIN_MIN: f64 = 380.0;

/// The width of the right pane beside the chat in a window `win_w` wide: the pane gives way to the
/// messages down to [`MAIN_MIN`], then down to [`THREAD_MIN`] itself. `None` when even that does
/// not fit (a narrow window): the pane takes the whole column in place of the chat.
pub(super) fn pane_width(win_w: f64, sidebar_w: f64, thread_w: f64) -> Option<f64> {
    // The card's margin and the two resizers.
    let room = win_w - RAIL_W - sidebar_w - 12.0;
    if room - thread_w >= MAIN_MIN {
        Some(thread_w)
    } else if room - MAIN_MIN >= THREAD_MIN {
        Some(room - MAIN_MIN)
    } else {
        None
    }
}

/// The right pane as it is laid out: see [`pane_layout`].
#[derive(Clone, Copy)]
pub(super) struct PaneLayout {
    /// Its width beside the chat ([`pane_width`]).
    pub width: Memo<Option<f64>>,
    /// It takes the whole column ([`Ctx::pane_full`]).
    pub full: Memo<bool>,
    /// A page of the Home view takes the whole column instead ([`Ctx::pane_under`]).
    pub under: Memo<bool>,
}

/// The layout of the right pane, from the panes open and those a page of the Home view was opened over
/// ([`Ctx::panes_under`]), the view and the widths (the window's, the sidebar's, the pane's): derived, so
/// it is current as soon as any of these changes, for the layout, for what is read and for a jump to a
/// message alike.
pub(super) fn pane_layout(
    panes: RwSignal<Vec<Pane>>,
    panes_under: RwSignal<usize>,
    view: RwSignal<ViewMode>,
    [win_w, sidebar_w, thread_w]: [RwSignal<f64>; 3],
) -> PaneLayout {
    let width = Memo::new(move |_| pane_width(win_w.get(), sidebar_w.get(), thread_w.get()));
    let beside = |p: &Pane| !matches!(p, Pane::Details(_));
    let open = Memo::new(move |_| panes.with(|p| p.iter().any(beside)));
    // Opened from the page itself: over it.
    let over_page = Memo::new(move |_| panes.with(|p| p.iter().skip(panes_under.get()).any(beside)));
    let under =
        Memo::new(move |_| open.get() && width.with(Option::is_none) && view.get().is_home_page() && !over_page.get());
    let full = Memo::new(move |_| open.get() && width.with(Option::is_none) && !under.get());
    PaneLayout { width, full, under }
}

pub(super) fn stored_width(key: &str, default: f64) -> f64 {
    storage::get(key).and_then(|v| v.parse().ok()).unwrap_or(default)
}

pub(super) fn store_width(key: &str, value: f64) {
    storage::set(key, &format!("{value:.0}"));
}

/// The language and clock format of the strings and times built from now on.
pub(super) fn set_locale(lang: Lang, clock24: bool) {
    crate::i18n::set_current(lang);
    time::configure(lang, clock24);
}

/// The colour mode goes onto the document root.
fn apply_mode(st: &Settings) {
    if let Some(root) = document().document_element() {
        let _ = root.set_attribute("data-mode", if st.dark() { "dark" } else { "light" });
    }
}

/// What follows the system as it changes, while the owner lives: with "same as system" the colour mode, and how much
/// moves behind the messages.
pub(super) fn follow_system(c: Ctx) {
    c.calm.set(crate::settings::less_motion());
    let follow = |query: Option<web_sys::MediaQueryList>| {
        let Some(query) = query else {
            return;
        };
        let changed = Closure::<dyn Fn()>::new(move || {
            c.settings.with_untracked(apply_mode);
            if c.calm.get_untracked() != crate::settings::less_motion() {
                c.calm.set(crate::settings::less_motion());
            }
            super::painted::paint_soon(c);
            super::backdrop::play(c);
        });
        if query
            .add_event_listener_with_callback("change", changed.as_ref().unchecked_ref())
            .is_ok()
        {
            let listener = SendWrapper::new((query, changed));
            on_cleanup(move || {
                let (query, changed) = listener.take();
                let _ = query.remove_event_listener_with_callback("change", changed.as_ref().unchecked_ref());
            });
        }
    };
    follow(crate::settings::system_dark());
    follow(crate::settings::motion_query());
}

/// Language, time format, theme and colour mode go onto the document root.
pub(super) fn apply_settings(st: &Settings) {
    set_locale(st.lang, st.clock24);
    crate::keys::set_custom(&st.shortcuts);
    if let Some(root) = document().document_element() {
        let _ = root.set_attribute("lang", st.lang.code());
        let _ = root.set_attribute("data-theme", &st.theme);
        let style = wasm_bindgen::JsCast::unchecked_ref::<web_sys::HtmlElement>(&root).style();
        let _ = style.set_property(
            "--traffic-lights-left",
            &format!("{:.1}px", super::titlebar::traffic_lights_left(st.zoom)),
        );
    }
    apply_mode(st);
    // Zoom: in the app it is the webview zoom (mouse coordinates stay correct), in the demo it is CSS zoom.
    let zoom = st.zoom;
    if bridge::available() {
        spawn_local(async move {
            if let Err(e) = bridge::set_zoom(zoom).await {
                leptos::logging::warn!("zoom: {e}");
            }
        });
    } else if let Some(root) = document().document_element() {
        let style = wasm_bindgen::JsCast::unchecked_ref::<web_sys::HtmlElement>(&root).style();
        let _ = style.set_property("zoom", &format!("{zoom}%"));
    }
}

/// Enter sends the message (otherwise Ctrl+Enter, Cmd+Enter on macOS), as in "Preferences → Advanced".
pub fn enter_sends() -> bool {
    use_context::<Ctx>().is_none_or(|c| c.settings.with_untracked(|s| s.enter_sends))
}

/// What "Invite" in the call window invites to, for the dialog that picks people.
#[derive(Clone, Debug, PartialEq)]
pub struct CallInvite {
    /// The link of the call.
    pub url: String,
    /// The people not offered: the user, and the person of a call with a person, who is in it.
    pub exclude: Vec<UserId>,
    /// The call of a group chat the user is not an admin of: the dialog says why no one is added to it.
    pub not_admin: bool,
    /// The call window it is for (`CallInfo::generation`) and the session (`ops::calls::era`): no
    /// invitation goes once they change.
    pub call: u64,
    pub era: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DetailsTab {
    About,
    Members,
    /// "Members" with adding people open over it, for "Invite" in the call window.
    AddPeople,
}

/// What lies over a chat on the right, as in Slack: its thread, a person's profile, the chat's
/// details (a dialog over the window). One opened goes over those there, and closing it shows the
/// one under it again: a profile opened from the thread or from the members goes back to them.
#[derive(Clone, Debug, PartialEq)]
pub enum Pane {
    /// The thread of this message: always the bottom one.
    Thread(Timestamp),
    Profile(UserId),
    Details(DetailsTab),
}

impl Pane {
    /// The thread under `panes`, shown or not.
    pub fn thread(panes: &[Pane]) -> Option<Timestamp> {
        match panes.first() {
            Some(Pane::Thread(ts)) => Some(*ts),
            _ => None,
        }
    }

    /// The profile the right pane shows: the last one opened, over the thread.
    pub fn profile(panes: &[Pane]) -> Option<UserId> {
        panes.iter().rev().find_map(|p| match p {
            Pane::Profile(user) => Some(user.clone()),
            _ => None,
        })
    }

    /// The details open among `panes`, on top or under a profile opened from them.
    pub fn details(panes: &[Pane]) -> Option<DetailsTab> {
        panes.iter().rev().find_map(|p| match p {
            Pane::Details(tab) => Some(*tab),
            _ => None,
        })
    }
}

/// The tabs of the chat header, as in Slack: the messages, the pinned message, the files.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum ChatTab {
    #[default]
    Messages,
    Pins,
    Files,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ViewMode {
    Home,
    Dms,
    Drafts,
    /// Followed threads, like Slack's "Threads".
    Threads,
    /// "Mentions & reactions", like Activity in Slack.
    Activity,
    /// A plugin's own chat ([`Ctx::plugin_chat`]): Mostik's, not Telemost's.
    PluginChat,
}

impl ViewMode {
    /// A page of the home view in place of a chat: "Threads", "Drafts & sent" or a plugin's chat.
    pub fn is_home_page(self) -> bool {
        matches!(self, ViewMode::Drafts | ViewMode::Threads | ViewMode::PluginChat)
    }
}

#[derive(Clone, PartialEq)]
pub enum Phase {
    Loading(&'static str),
    Login {
        reason: Option<String>,
        retry: Option<BootRetry>,
    },
    /// There is a session, but no connection yet, for `reason`: the backend goes on connecting.
    Offline {
        reason: String,
    },
    Ready,
}

#[derive(Clone, Copy, PartialEq)]
pub enum BootRetry {
    Manual,
    Automatic,
}

pub(super) fn ctx() -> Ctx {
    expect_context::<Ctx>()
}

pub(super) fn empty_snapshot() -> Snapshot {
    Snapshot {
        me: UserId(String::new()),
        organization: String::new(),
        organization_avatar: None,
        organizations: vec![],
        users: vec![],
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

#[cfg(test)]
mod tests {
    use super::*;

    /// The tab of scheduled messages gone with scheduling, Drafts shows rather than its empty list.
    #[test]
    fn drafts_show_when_the_scheduled_tab_is_gone() {
        assert!(DraftsTab::Scheduled.shown(false) == DraftsTab::Drafts);
        assert!(DraftsTab::Scheduled.shown(true) == DraftsTab::Scheduled);
        assert!(DraftsTab::Sent.shown(false) == DraftsTab::Sent);
        assert!(DraftsTab::Drafts.shown(false) == DraftsTab::Drafts);
    }

    /// The pane keeps its width while the chat has room, narrows down to its least, then takes the
    /// chat's place.
    #[test]
    fn the_pane_gives_way_then_takes_the_chat_s_place() {
        let side = 270.0;
        let wide = RAIL_W + side + 12.0 + MAIN_MIN + 400.0;
        assert_eq!(pane_width(wide, side, 400.0), Some(400.0));
        assert_eq!(pane_width(wide - 50.0, side, 400.0), Some(350.0));
        let least = RAIL_W + side + 12.0 + MAIN_MIN + THREAD_MIN;
        assert_eq!(pane_width(least, side, 400.0), Some(THREAD_MIN));
        assert_eq!(pane_width(least - 1.0, side, 400.0), None);
    }

    /// A thread opened in a narrow window covers the chat at once: what reads the chat sees it so
    /// before anything else runs.
    #[test]
    fn a_pane_over_the_whole_column_shows_at_once() {
        let panes = RwSignal::new(Vec::new());
        let (win_w, sidebar_w, thread_w) = (RwSignal::new(700.0), RwSignal::new(270.0), RwSignal::new(400.0));
        let view = RwSignal::new(ViewMode::Home);
        let PaneLayout {
            width: pane_w,
            full: pane_full,
            ..
        } = pane_layout(panes, RwSignal::new(0), view, [win_w, sidebar_w, thread_w]);
        assert_eq!(pane_w.get_untracked(), None);
        assert!(!pane_full.get_untracked());
        panes.set(vec![Pane::Thread(42)]);
        assert!(pane_full.get_untracked());
        // A wide window has room for both.
        win_w.set(1600.0);
        assert!(!pane_full.get_untracked());
        assert_eq!(pane_w.get_untracked(), Some(400.0));
        panes.set(vec![Pane::Profile(UserId("u".into()))]);
        win_w.set(700.0);
        assert!(pane_full.get_untracked());
    }
}
