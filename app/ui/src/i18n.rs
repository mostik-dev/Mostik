//! UI strings in Russian and English.
//!
//! The language is chosen in "Preferences → Language & region"; the default is the system language.
//! Changing the language re-renders the whole workspace, so
//! components read strings non-reactively via [`tr`].

use mostik_core::{NotifyLevel, SystemNote, UserId};
use mostik_ipc::plugins::Permission;
use serde::{Deserialize, Serialize};

use crate::settings::{SidebarFilter, SidebarSort};

/// A piece of a note about the chat (see [`Tr::chat_note_parts`]): words, or a person it
/// adds or removes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotePart {
    Text(String),
    Person(UserId),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Lang {
    #[default]
    Ru,
    En,
}

impl Lang {
    /// System language: Russian for `ru-*`, otherwise English.
    pub fn system() -> Self {
        let lang = crate::settings::navigator()
            .and_then(|n| n.language())
            .unwrap_or_default();
        if lang.to_lowercase().starts_with("ru") {
            Lang::Ru
        } else {
            Lang::En
        }
    }

    /// Language code passed to the backend.
    pub fn code(self) -> &'static str {
        match self {
            Lang::Ru => "ru",
            Lang::En => "en",
        }
    }
}

/// The language as plugins are told of it.
impl From<Lang> for mostik_ipc::plugins::Lang {
    fn from(l: Lang) -> Self {
        match l {
            Lang::Ru => Self::Ru,
            Lang::En => Self::En,
        }
    }
}

/// All UI strings of one language.
pub struct Tr {
    pub lang: Lang,
    // Common
    pub app_name: &'static str,
    pub unofficial_client: &'static str,
    pub close: &'static str,
    pub cancel: &'static str,
    pub delete: &'static str,
    pub more: &'static str,
    pub drag_to_resize: &'static str,
    pub connecting: &'static str,
    pub finish_login: &'static str,
    pub session_store_unavailable: &'static str,
    pub session_delete_failed: &'static str,
    pub saved_session_corrupt: &'static str,
    pub saved_session_missing: &'static str,
    pub signing_out: &'static str,
    pub offline: &'static str,
    pub you_short: &'static str,
    pub someone: &'static str,
    pub user: &'static str,
    /// A mentioned person whose name is not known yet.
    pub unknown_user: &'static str,
    pub bot: &'static str,
    pub notes: &'static str,
    // Login
    pub login_button: &'static str,
    pub login_try_again: &'static str,
    /// There is a session, but no connection at the start.
    pub login_offline: &'static str,
    pub login_try_now: &'static str,
    pub login_anew: &'static str,
    pub login_note_password: &'static str,
    pub login_note_unofficial: &'static str,
    // Top bar and rail
    pub back: &'static str,
    pub forward: &'static str,
    pub history: &'static str,
    pub about: &'static str,
    pub search_chats: &'static str,
    pub search_messages: &'static str,
    pub nothing_found: &'static str,
    pub find_conversation: &'static str,
    pub clear_find: &'static str,
    pub no_conversations_found: &'static str,
    pub channels_not_joined: &'static str,
    pub your_channels: &'static str,
    pub recommended: &'static str,
    pub search_channels_ph: &'static str,
    pub join_btn: &'static str,
    pub open_btn: &'static str,
    pub joined: &'static str,
    pub err_join: &'static str,
    /// A link to a chat the user is not in: what "Join" does.
    pub link_not_joined: &'static str,
    /// A link to a chat the user cannot see, or that is gone.
    pub link_unavailable: &'static str,
    pub link_message_missing: &'static str,
    pub err_open_link: &'static str,
    pub vis_public_hint: &'static str,
    pub vis_public: &'static str,
    pub vis_private_hint: &'static str,
    pub vis_private: &'static str,
    pub visibility: &'static str,
    pub act_empty: &'static str,
    pub act_reactions: &'static str,
    pub act_threads: &'static str,
    pub act_mentions: &'static str,
    pub act_all: &'static str,
    pub rail_activity: &'static str,
    pub organizations: &'static str,
    pub switch_org: &'static str,
    pub browse_channels: &'static str,
    pub expand_all: &'static str,
    pub collapse_all: &'static str,
    pub expand_section: &'static str,
    pub collapse_section: &'static str,
    pub mark_all_read: &'static str,
    pub view_in_chat: &'static str,
    pub no_pins: &'static str,
    pub tab_pins: &'static str,
    pub tab_files: &'static str,
    pub files_search: &'static str,
    pub files_all: &'static str,
    pub files_images: &'static str,
    pub files_documents: &'static str,
    pub files_none: &'static str,
    pub files_older: &'static str,
    pub files_all_loaded: &'static str,
    pub forward_btn: &'static str,
    pub forward_comment_ph: &'static str,
    pub forward_to_ph: &'static str,
    pub err_forward: &'static str,
    pub forwarded_notice: &'static str,
    pub pinned_label: &'static str,
    pub unpin_message: &'static str,
    pub pin_message: &'static str,
    pub forward_message: &'static str,
    pub link_copied: &'static str,
    pub copy_link: &'static str,
    pub mark_unread: &'static str,
    /// After the time in its hover tip: an own message someone has read.
    pub read_mark: &'static str,
    /// Heading of a chat's notification choices in its menu.
    pub notify_label: &'static str,
    pub notify_all: &'static str,
    pub notify_mentions: &'static str,
    pub notify_nothing: &'static str,
    pub unstar: &'static str,
    pub star: &'static str,
    pub mark_as_read: &'static str,
    pub err_pin: &'static str,
    pub notice_notify_all: &'static str,
    pub notice_notify_mentions: &'static str,
    pub notice_notify_nothing: &'static str,
    pub err_settings: &'static str,
    pub err_call: &'static str,
    pub call_opening: &'static str,
    pub call_in_progress: &'static str,
    pub call_leave: &'static str,
    pub call_show_window: &'static str,
    pub call_busy: &'static str,
    pub call_no_chat: &'static str,
    pub call_link_not_copied: &'static str,
    pub call_invite_title: &'static str,
    pub call_invite_hint: &'static str,
    pub call_invite_not_admin: &'static str,
    pub call_invite_btn: &'static str,
    pub err_not_their_chat: &'static str,
    pub err_invite_too_long: &'static str,
    pub call_started: &'static str,
    pub call_incoming: &'static str,
    pub call_missed: &'static str,
    pub call_declined: &'static str,
    pub call_no_answer: &'static str,
    pub call_direct: &'static str,
    pub call_done: &'static str,
    pub ring_calling: &'static str,
    pub ring_decline: &'static str,
    pub ring_accept: &'static str,
    pub call_join: &'static str,
    pub call_join_confirm: &'static str,
    pub call_live_hint: &'static str,
    pub in_meeting: &'static str,
    pub no_history: &'static str,
    pub recent_chats: &'static str,
    pub searching: &'static str,
    pub search_people: &'static str,
    pub rail_home: &'static str,
    pub rail_dms: &'static str,
    pub profile_and_prefs: &'static str,
    // Sidebar
    pub sec_starred: &'static str,
    pub sec_channels: &'static str,
    pub sec_dms: &'static str,
    pub sec_meetings: &'static str,
    // Chat header
    pub members: &'static str,
    pub call: &'static str,
    pub call_hint: &'static str,
    pub tab_messages: &'static str,
    // Feed
    pub intro_notes_bold: &'static str,
    pub intro_notes_text: &'static str,
    pub intro_channel: &'static str,
    pub today: &'static str,
    pub yesterday: &'static str,
    /// "today" and "yesterday" inside a sentence: "today at 10:41".
    pub today_in_text: &'static str,
    pub yesterday_in_text: &'static str,
    pub tomorrow_in_text: &'static str,
    pub chat_left: &'static str,
    /// The day pill's menu, as in Slack: "Jump to…" and where to.
    pub jump_to: &'static str,
    pub jump_last_week: &'static str,
    pub jump_last_month: &'static str,
    pub jump_beginning: &'static str,
    pub jump_to_date: &'static str,
    /// The calendar of "Jump to a specific date".
    pub jump_date_title: &'static str,
    pub prev_month: &'static str,
    pub next_month: &'static str,
    /// Months as a calendar names them ("November 2026"), January first.
    pub months: [&'static str; 12],
    /// Weekdays as a calendar heads its columns, Monday first.
    pub weekdays_short: [&'static str; 7],
    /// The week in the calendar starts on Sunday.
    pub p_week_start: &'static str,
    pub p_monday: &'static str,
    pub p_sunday: &'static str,
    /// The button that takes a date jumped to back to the latest messages.
    pub jump_to_recent: &'static str,
    /// The line before the first new message.
    pub new_label: &'static str,
    pub more_unreads: &'static str,
    pub edited: &'static str,
    pub important: &'static str,
    pub add_reaction: &'static str,
    pub search_emoji: &'static str,
    pub search_reactions: &'static str,
    pub frequently_used: &'static str,
    pub all_reactions: &'static str,
    pub no_emoji_found: &'static str,
    pub pick_emoji: &'static str,
    pub emoji_btn: &'static str,
    pub mention_all_hint: &'static str,
    pub mention_channel_hint: &'static str,
    pub emoji_groups: [&'static str; 9],
    pub open_thread: &'static str,
    pub reply_in_thread: &'static str,
    pub reaction: &'static str,
    pub mark_important: &'static str,
    pub unmark_important: &'static str,
    pub download: &'static str,
    /// A video file in the feed: ▶ on its frame, and what it says when it cannot play.
    pub play_video: &'static str,
    pub video_not_played: &'static str,
    /// The player's own bar on Linux (see `app::video_bar`).
    pub video_back: &'static str,
    pub video_forward: &'static str,
    pub video_seek: &'static str,
    pub video_mute: &'static str,
    pub video_unmute: &'static str,
    pub video_volume: &'static str,
    pub video_speed: &'static str,
    pub video_full: &'static str,
    pub video_full_exit: &'static str,
    /// Image viewer: paging, zoom and rotation.
    pub prev_image: &'static str,
    pub next_image: &'static str,
    pub zoom_in: &'static str,
    pub zoom_out: &'static str,
    pub zoom_level: &'static str,
    pub rotate: &'static str,
    pub copy_text: &'static str,
    pub reply: &'static str,
    pub quote_selection: &'static str,
    pub cancel_reply: &'static str,
    pub go_to_original: &'static str,
    pub reply_deleted: &'static str,
    pub copy_name: &'static str,
    pub view_channel_details: &'static str,
    pub channel_details: &'static str,
    pub copy_menu: &'static str,
    pub copy_call_link: &'static str,
    pub view_full_profile: &'static str,
    pub edit: &'static str,
    pub delete_message: &'static str,
    pub delete_message_warning: &'static str,
    // Composer
    pub reply_placeholder: &'static str,
    pub read_only_chat: &'static str,
    pub read_only_threads: &'static str,
    pub note_placeholder: &'static str,
    pub fmt_bold: &'static str,
    pub fmt_italic: &'static str,
    pub fmt_underline: &'static str,
    pub fmt_strike: &'static str,
    pub fmt_link: &'static str,
    pub fmt_code: &'static str,
    pub fmt_code_block: &'static str,
    pub link_add: &'static str,
    pub link_edit: &'static str,
    pub link_text: &'static str,
    pub link_address: &'static str,
    pub link_remove: &'static str,
    pub send: &'static str,
    pub thread: &'static str,
    // Avatar menu
    pub active: &'static str,
    pub preferences: &'static str,
    pub report_bug: &'static str,
    // "Report a bug" dialog
    pub bug_intro: &'static str,
    pub bug_public: &'static str,
    pub bug_open: &'static str,
    pub bug_no_browser: &'static str,
    pub bug_no_link: &'static str,
    pub copy_failed: &'static str,
    // About
    pub about_title: &'static str,
    pub update_failed: &'static str,
    pub update_button: &'static str,
    pub update_download: &'static str,
    pub p_updates: &'static str,
    pub custom_emoji: &'static str,
    pub custom_emoji_hint: &'static str,
    pub add_emoji: &'static str,
    pub no_custom_emoji: &'static str,
    pub emoji_author: &'static str,
    pub emoji_taken: &'static str,
    pub emoji_delete_hint: &'static str,
    pub add_emoji_title: &'static str,
    pub emoji_upload_step: &'static str,
    pub emoji_name_step: &'static str,
    pub emoji_change_image: &'static str,
    pub emoji_name_ph: &'static str,
    pub emoji_choose_image: &'static str,
    pub emoji_image_hint: &'static str,
    pub emoji_image_too_large: &'static str,
    pub emoji_org_unverified: &'static str,
    pub file_not_selected: &'static str,
    pub folders_changed: &'static str,
    pub folders_rejected: &'static str,
    pub folders_waiting: &'static str,
    pub emoji_name_hint: &'static str,
    pub emoji_adding: &'static str,
    pub emoji_offline: &'static str,
    pub unknown_custom_emoji: &'static str,
    pub p_auto_update: &'static str,
    pub p_auto_update_hint: &'static str,
    pub update_unsupported: &'static str,
    pub up_to_date: &'static str,
    pub check_updates: &'static str,
    pub checking_updates: &'static str,
    pub about_bold: &'static str,
    pub about_trademarks: &'static str,
    pub about_protocol: &'static str,
    // Errors
    pub err_history: &'static str,
    pub err_older: &'static str,
    pub err_jump: &'static str,
    pub err_jump_message: &'static str,
    pub err_thread: &'static str,
    pub err_delete: &'static str,
    pub err_reaction: &'static str,
    pub err_important: &'static str,
    pub err_download: &'static str,
    pub err_downloads_busy: &'static str,
    pub err_call_busy: &'static str,
    pub err_call_unknown: &'static str,
    pub err_call_not_member: &'static str,
    pub err_call_in_channel: &'static str,
    pub err_call_not_loaded: &'static str,
    pub err_call_closed: &'static str,
    pub err_not_sent: &'static str,
    pub not_sent: &'static str,
    pub sending: &'static str,
    pub retry: &'static str,
    pub remove: &'static str,
    pub cancel_upload: &'static str,
    pub upload_cancelled: &'static str,
    pub upload_offline: &'static str,
    pub upload_stalled: &'static str,
    pub disk_full: &'static str,
    pub disk_bad_destination: &'static str,
    pub disk_file_too_large: &'static str,
    pub answer_too_large: &'static str,
    pub bad_answer: &'static str,
    pub no_answer: &'static str,
    pub network_failed: &'static str,
    pub session_expired: &'static str,
    pub not_returned: &'static str,
    pub request_rejected: &'static str,
    pub file_too_large: &'static str,
    pub invalid_original: &'static str,
    pub file_changed: &'static str,
    pub file_reattach: &'static str,
    pub upload_busy: &'static str,
    pub file_open_failed: &'static str,
    pub attachment_limit: &'static str,
    pub message_too_long: &'static str,
    pub only_in_app_calls: &'static str,
    /// Download cards: the kind of a file without an extension, the bar, the link to the file.
    pub file: &'static str,
    pub downloading: &'static str,
    pub show_in_folder: &'static str,
    pub err_show_file: &'static str,
    // Sidebar filter and sorting
    pub manage_sidebar: &'static str,
    pub filter_and_sort: &'static str,
    pub filter_by: &'static str,
    pub f_active: &'static str,
    pub f_unreads: &'static str,
    pub f_mentions: &'static str,
    pub f_all: &'static str,
    pub sort_by: &'static str,
    pub s_az: &'static str,
    pub s_recency: &'static str,
    pub s_custom: &'static str,
    pub reset_order: &'static str,
    pub hide_chat: &'static str,
    /// The grey dot of a muted chat with unread messages.
    pub unread_muted: &'static str,
    pub create_section: &'static str,
    pub new_section_title: &'static str,
    pub new_section_item: &'static str,
    pub rename_section: &'static str,
    pub section_options: &'static str,
    pub manage_section: &'static str,
    pub sidebar_settings: &'static str,
    pub filter: &'static str,
    pub sort: &'static str,
    pub delete_section: &'static str,
    pub move_channel: &'static str,
    pub move_chat: &'static str,
    pub move_to: &'static str,
    pub section_name: &'static str,
    pub section_name_ph: &'static str,
    pub section_emoji: &'static str,
    pub remove_emoji: &'static str,
    pub hide_muted: &'static str,
    pub show_muted: &'static str,
    pub p_home: &'static str,
    pub p_active_hint: &'static str,
    pub p_muted: &'static str,
    // Preferences
    pub p_notifications: &'static str,
    pub p_appearance: &'static str,
    pub p_messages_media: &'static str,
    pub p_language_region: &'static str,
    pub p_mark_as_read: &'static str,
    pub p_advanced: &'static str,
    pub p_accessibility: &'static str,
    pub p_zoom: &'static str,
    pub p_notify_about: &'static str,
    pub p_notify_all: &'static str,
    pub p_notify_direct: &'static str,
    pub p_notify_nothing: &'static str,
    pub p_notify_preview: &'static str,
    pub p_notify_explain: &'static str,
    pub p_example_sent: &'static str,
    pub p_status_schedule: &'static str,
    pub p_schedule_enable: &'static str,
    pub p_schedule_start: &'static str,
    pub p_schedule_end: &'static str,
    pub p_schedule_days: &'static str,
    pub p_schedule_status: &'static str,
    pub p_schedule_emoji: &'static str,
    pub p_schedule_placeholder: &'static str,
    pub p_schedule_default: &'static str,
    pub p_schedule_dnd: &'static str,
    pub p_schedule_hint: &'static str,
    pub p_schedule_no_days: &'static str,
    pub p_tray: &'static str,
    pub p_close_to_tray: &'static str,
    /// Names of [`crate::settings::TrayIcon::ALL`].
    pub tray_icon_names: [&'static str; 2],
    pub p_titlebar: &'static str,
    pub titlebar_restart: &'static str,
    pub titlebar_unsaved: &'static str,
    pub titlebar_system: &'static str,
    pub titlebar_custom: &'static str,
    pub window_minimize: &'static str,
    pub window_maximize: &'static str,
    pub window_restore: &'static str,
    pub p_color_mode: &'static str,
    pub p_mode_light: &'static str,
    pub p_mode_dark: &'static str,
    pub p_mode_system: &'static str,
    pub p_themes: &'static str,
    /// Theme group headings in Preferences → Appearance: Mostik's own themes and the classic ones.
    pub themes_own: &'static str,
    pub themes_classic: &'static str,
    /// In the section of a plugin that draws the messages, or what is behind them.
    pub p_look: &'static str,
    pub p_look_on: &'static str,
    pub p_look_hint: &'static str,
    /// `{plugin}`: whose look is on now.
    pub p_look_other: &'static str,
    /// `{}`: why.
    pub p_look_failed: &'static str,
    /// The same, while the one before is still there.
    pub p_look_kept: &'static str,
    /// Why: the page can have no styles made for it.
    pub p_look_unable: &'static str,
    pub p_backdrop: &'static str,
    pub p_backdrop_on: &'static str,
    pub p_backdrop_hint: &'static str,
    pub p_backdrop_other: &'static str,
    pub p_backdrop_failed: &'static str,
    pub p_backdrop_kept: &'static str,
    /// In the card of a plugin that has one.
    pub look_offered: &'static str,
    pub backdrop_offered: &'static str,
    pub p_inline_media: &'static str,
    pub p_inline_media_hint: &'static str,
    pub p_sticker_suggestions: &'static str,
    pub p_sticker_suggestions_hint: &'static str,
    pub p_clock: &'static str,
    pub p_clock24: &'static str,
    pub p_language: &'static str,
    pub p_language_hint: &'static str,
    pub p_spelling: &'static str,
    pub p_spell_check: &'static str,
    pub p_spell_check_hint: &'static str,
    pub spelling_none: &'static str,
    pub spelling_learn: &'static str,
    pub p_when_view: &'static str,
    pub p_read_on_open: &'static str,
    pub p_leave_unread: &'static str,
    pub p_read_receipts: &'static str,
    pub p_show_read_receipts: &'static str,
    pub p_enter_to: &'static str,
    pub p_enter_send: &'static str,
    // Preferences → Keyboard shortcuts
    pub p_shortcuts: &'static str,
    pub sc_general: &'static str,
    pub sc_message_field: &'static str,
    pub sc_search: &'static str,
    pub sc_close: &'static str,
    pub sc_zoom_in: &'static str,
    pub sc_zoom_out: &'static str,
    pub sc_zoom_reset: &'static str,
    /// macOS only: Cmd+W hides the main window.
    pub sc_hide_window: &'static str,
    pub sc_quit: &'static str,
    pub sc_send: &'static str,
    pub sc_newline: &'static str,
    pub sc_edit_last: &'static str,
    pub sc_change_hint: &'static str,
    /// In place of the keys while new ones are being pressed.
    pub sc_press: &'static str,
    pub sc_press_title: &'static str,
    pub sc_change: &'static str,
    pub sc_reset: &'static str,
    pub sc_reset_all: &'static str,
    /// The keys are the system's or a text field's: copy, paste, undo, Enter.
    pub sc_system: &'static str,
    pub theme_names: [&'static str; 7],
    // Profile
    pub profile: &'static str,
    pub message_button: &'static str,
    pub contact_info: &'static str,
    pub email_address: &'static str,
    pub department: &'static str,
    pub organization: &'static str,
    pub nickname: &'static str,
    pub err_profile: &'static str,
    pub err_open_dm: &'static str,
    // Drafts and sent
    pub drafts_and_sent: &'static str,
    pub threads: &'static str,
    pub no_threads: &'static str,
    pub no_threads_hint: &'static str,
    pub drafts: &'static str,
    pub sent: &'static str,
    pub no_drafts: &'static str,
    pub no_drafts_hint: &'static str,
    pub no_sent: &'static str,
    pub delete_draft: &'static str,
    pub you_label: &'static str,
    pub pause_for: &'static str,
    pub pause_30m: &'static str,
    pub pause_1h: &'static str,
    pub pause_2h: &'static str,
    pub pause_tomorrow: &'static str,
    pub paused_until: &'static str,
    pub update_status: &'static str,
    pub set_away: &'static str,
    pub set_active: &'static str,
    pub resume_notifications: &'static str,
    pub away: &'static str,
    pub busy: &'static str,
    pub dnd: &'static str,
    pub offline_status: &'static str,
    pub status_placeholder: &'static str,
    pub status_pause_timer: &'static str,
    pub clear_after: &'static str,
    pub clear_never: &'static str,
    pub clear_30m: &'static str,
    pub clear_1h: &'static str,
    pub clear_4h: &'static str,
    pub clear_today: &'static str,
    /// Until the end of Friday; on Saturday and Sunday until the end of Sunday.
    pub clear_week: &'static str,
    /// A date and time of the user's, chosen under the list.
    pub clear_pick: &'static str,
    /// The same next to a suggestion that asks for a date.
    pub clear_pick_short: &'static str,
    pub clear_day: &'static str,
    pub clear_time: &'static str,
    pub clear_in_past: &'static str,
    /// A time the clock change skips.
    pub clear_no_such_time: &'static str,
    pub status_too_long: &'static str,
    /// When a status clears, as its text ends: "(until 15:30)", "(through Dec 23)".
    pub until_prefix: &'static str,
    pub through_prefix: &'static str,
    pub until_end_of_day: &'static str,
    pub clear_status: &'static str,
    pub err_status: &'static str,
    pub for_your_org: &'static str,
    pub status_recent: &'static str,
    pub recent_remove: &'static str,
    pub status_presets: [(&'static str, &'static str); 5],
    pub p_sound: &'static str,
    pub attach: &'static str,
    pub only_in_app_files: &'static str,
    pub no_files_here: &'static str,
    pub remove_file: &'static str,
    pub delivery_unknown: &'static str,
    pub files_not_kept: &'static str,
    pub send_silent: &'static str,
    pub voice_message: &'static str,
    pub who_read: &'static str,
    pub search_important: &'static str,
    pub search_mine: &'static str,
    pub search_any_sender: &'static str,
    pub search_from_title: &'static str,
    pub loading: &'static str,
    pub nobody_read: &'static str,
    pub err_who_read: &'static str,
    pub sticker: &'static str,
    pub stickers: &'static str,
    pub stickers_denied: &'static str,
    pub stickers_empty: &'static str,
    pub stickers_unavailable: &'static str,
    pub stickers_error: &'static str,
    pub stickers_partial: &'static str,
    pub stickers_options: &'static str,
    pub sticker_pack: &'static str,
    pub stickers_hide: &'static str,
    pub sticker_add: &'static str,
    pub sticker_remove: &'static str,
    pub sticker_save_error: &'static str,
    pub sticker_send: &'static str,
    pub voice_recognizing: &'static str,
    pub voice_more: &'static str,
    pub voice_play: &'static str,
    pub voice_pause: &'static str,
    pub err_voice: &'static str,
    pub send_with_sound: &'static str,
    pub send_important: &'static str,
    pub new_message: &'static str,
    pub new_message_to: &'static str,
    pub write_to_colleague: &'static str,
    pub edit_profile: &'static str,
    pub local_time: &'static str,
    pub add_channels: &'static str,
    pub create_channel: &'static str,
    pub channel_name: &'static str,
    pub channel_name_ph: &'static str,
    pub channel_desc: &'static str,
    pub channel_desc_ph: &'static str,
    pub next: &'static str,
    pub create: &'static str,
    pub add_people: &'static str,
    pub add_people_to: &'static str,
    pub find_members: &'static str,
    pub add_btn: &'static str,
    pub search_people_ph: &'static str,
    pub skip_for_now: &'static str,
    pub about_channel: &'static str,
    pub members_tab: &'static str,
    pub members_partial: &'static str,
    pub err_chat_details: &'static str,
    pub err_load_members: &'static str,
    pub err_search_messages: &'static str,
    pub err_search_mentions: &'static str,
    pub channel_description: &'static str,
    pub no_description: &'static str,
    pub save: &'static str,
    pub save_changes: &'static str,
    pub leave_channel: &'static str,
    pub leave_confirm: &'static str,
    pub admin: &'static str,
    pub remove_from_channel: &'static str,
    pub err_create_channel: &'static str,
    pub channel_incomplete: &'static str,
    pub err_members: &'static str,
    pub err_update_chat: &'static str,
    pub err_leave: &'static str,
    pub err_search: &'static str,
    pub only_admins_edit: &'static str,
    pub in_app_only_groups: &'static str,
    // Plugins
    pub p_plugins: &'static str,
    pub plugins_hint: &'static str,
    pub plugins_safe_mode: &'static str,
    pub install_plugin: &'static str,
    pub disable_all_plugins: &'static str,
    pub no_plugins: &'static str,
    pub catalog_title: &'static str,
    pub catalog_hint: &'static str,
    pub catalog_check: &'static str,
    pub catalog_checking: &'static str,
    pub catalog_empty: &'static str,
    pub catalog_expired: &'static str,
    pub catalog_install: &'static str,
    pub catalog_installed: &'static str,
    pub catalog_other: &'static str,
    pub catalog_official: &'static str,
    pub catalog_unfit: &'static str,
    pub plugin_reviewed: &'static str,
    pub badge_official: &'static str,
    pub badge_reviewed: &'static str,
    pub badge_unreviewed: &'static str,
    pub unreviewed_hint: &'static str,
    pub unreviewed_no_catalog: &'static str,
    pub only_in_app_plugins: &'static str,
    pub plugin_on: &'static str,
    pub remove_plugin: &'static str,
    pub plugin_can: &'static str,
    pub plugin_facts: &'static str,
    pub chats_public: &'static str,
    pub chats_private: &'static str,
    pub chats_direct: &'static str,
    pub chats_all: &'static str,
    pub access_rest: &'static str,
    pub access_reads: &'static str,
    pub access_writes: &'static str,
    pub access_ask: &'static str,
    pub access_send: &'static str,
    pub access_forever: &'static str,
    pub access_forever_short: &'static str,
    pub access_leave_out: &'static str,
    pub chats_given: &'static str,
    pub access_unasked: &'static str,
    pub access_terms_mixed: &'static str,
    pub access_sending_mixed: &'static str,
    pub access_all: &'static str,
    pub access_whole: &'static str,
    pub access_sending: &'static str,
    pub access_give: &'static str,
    pub access_on_all_hint: &'static str,
    pub access_picked_hint: &'static str,
    pub access_some_hint: &'static str,
    pub access_off_hint: &'static str,
    pub access_hint: &'static str,
    pub prefix_title: &'static str,
    pub prefix_hint: &'static str,
    pub prefix_label: &'static str,
    pub prefix_as: &'static str,
    pub prefix_sample: &'static str,
    pub prefix_empty: &'static str,
    pub tool_asks: &'static str,
    pub let_in_title: &'static str,
    pub let_in_agent: &'static str,
    pub let_in_plugin: &'static str,
    pub let_in_program: &'static str,
    pub let_in_unchecked: &'static str,
    pub let_in_namesake: &'static str,
    pub let_in_unknown: &'static str,
    pub let_in_model: &'static str,
    pub let_in_sends: &'static str,
    pub let_in_hint: &'static str,
    pub let_in_refuse: &'static str,
    pub chats_hinted: &'static str,
    pub hint_title: &'static str,
    pub hint_note: &'static str,
    pub hint_later: &'static str,
    pub hint_pick: &'static str,
    pub ask_title: &'static str,
    pub ask_why: &'static str,
    pub ask_hint: &'static str,
    pub ask_refuse: &'static str,
    pub ask_none: &'static str,
    pub outgoing_title: &'static str,
    pub outgoing_thread: &'static str,
    pub outgoing_text: &'static str,
    pub outgoing_hint: &'static str,
    pub outgoing_drop: &'static str,
    pub outgoing_take: &'static str,
    pub outgoing_send: &'static str,
    pub tool_sends: &'static str,
    pub tool_drafts: &'static str,
    pub outgoing_scroll: &'static str,
    pub plugin_unsigned: &'static str,
    pub plugins_unknown_commands: &'static str,
    pub plugins_changed_outside: &'static str,
    pub accept_plugins_list: &'static str,
    pub plugins_changed_commands: &'static str,
    pub plugin_commands: &'static str,
    pub plugin_actions: &'static str,
    pub plugin_chat_access: &'static str,
    pub plugin_no_grants: &'static str,
    pub revoke_access: &'static str,
    pub grant_find_chat: &'static str,
    pub grant_no_chats: &'static str,
    pub grant_for: &'static str,
    pub grant_allow: &'static str,
    pub plugin_log: &'static str,
    pub plugin_log_hint: &'static str,
    pub plugin_log_empty: &'static str,
    pub all_plugins: &'static str,
    pub offer_insert: &'static str,
    pub offer_hide: &'static str,
    pub plugin_running: &'static str,
    pub plugin_chat_note: &'static str,
    pub plugin_chat_empty: &'static str,
    pub err_plugin_chat: &'static str,
    pub plugin_chat_off: &'static str,
    pub plugin_chat_to_message: &'static str,
    pub plugin_chat_mute: &'static str,
    pub conv_new: &'static str,
    pub conv_close: &'static str,
    pub conv_stop: &'static str,
    pub conv_model_default: &'static str,
    pub conv_waiting: &'static str,
    pub conv_writing: &'static str,
    pub conv_stopped: &'static str,
    pub conv_lost: &'static str,
    pub conv_empty: &'static str,
    pub answer_stop: &'static str,
    pub runner_title: &'static str,
    pub runner_off: &'static str,
    pub runner_hint: &'static str,
    pub runner_start: &'static str,
    pub runner_autostart: &'static str,
    pub conv_keep: &'static str,
    pub agent_model: &'static str,
    pub agent_default: &'static str,
    /// After a saved profile or model the runner no longer has.
    pub agent_missing: &'static str,
    /// No runner has told its profiles and models yet.
    pub agent_lists_later: &'static str,
    pub runner_forget: &'static str,
    pub runner_let_in: &'static str,
    pub plugin_chat_unmute: &'static str,
    pub plugin_chats: &'static str,
    pub err_plugin_command: &'static str,
    pub err_plugin_action: &'static str,
    pub link_to_ip: &'static str,
    pub link_to_own_network: &'static str,
    pub plugins_not_known: &'static str,
    pub plugin_settings_hint: &'static str,
    pub plugin_settings_gone: &'static str,
    pub plugin_switches: &'static str,
    pub plugin_open_page: &'static str,
    pub tools_title: &'static str,
    pub tools_hint: &'static str,
    pub tools_all_on: &'static str,
    pub tool_more: &'static str,
    pub tool_params: &'static str,
    pub tool_required: &'static str,
    pub prompts_title: &'static str,
    pub prompts_hint: &'static str,
    pub prompt_text: &'static str,
    pub agents_connect: &'static str,
    pub agents_hint: &'static str,
    pub agents_command: &'static str,
    pub agents_now: &'static str,
    pub agents_none: &'static str,
    pub agents_not_here: &'static str,
    pub agents_disconnect: &'static str,
    pub agents_may_ask: &'static str,
    pub requests_title: &'static str,
    pub requests_hint: &'static str,
    pub command_copied: &'static str,
    // "Send later" and the scheduled messages.
    pub send_later: &'static str,
    pub custom_time: &'static str,
    pub schedule_no_files: &'static str,
    pub schedule_no_commands: &'static str,
    pub schedule_too_long: &'static str,
    pub schedule_unconfirmed: &'static str,
    pub schedule_uncertain: &'static str,
    pub scheduling_now: &'static str,
    pub schedule_checking: &'static str,
    pub changed_not_sent: &'static str,
    pub scheduled_text_kept: &'static str,
    pub schedule_changed: &'static str,
    pub earlier_scheduled: &'static str,
    pub earlier_sent: &'static str,
    pub schedule_maybe_sent: &'static str,
    pub schedule_other_account: &'static str,
    pub scheduled_busy: &'static str,
    pub pick_day: &'static str,
    pub scheduling_off: &'static str,
    pub scheduled_gone: &'static str,
    pub err_schedule: &'static str,
    pub err_reschedule: &'static str,
    pub err_scheduled_text: &'static str,
    pub err_send_now: &'static str,
    pub err_delete_scheduled: &'static str,
    pub scheduled_some_failed: &'static str,
    pub see_all: &'static str,
    pub scheduled_tab: &'static str,
    pub no_scheduled: &'static str,
    pub no_scheduled_hint: &'static str,
    pub scheduled_where: &'static str,
    pub scheduled_loading: &'static str,
    pub scheduled_load_failed: &'static str,
    pub edit_text: &'static str,
    pub text_fixed: &'static str,
    pub reschedule: &'static str,
    pub send_now: &'static str,
    pub not_sent_in_time: &'static str,
    pub with_attachments: &'static str,
    pub schedule_title: &'static str,
    pub reschedule_title: &'static str,
    pub schedule_btn: &'static str,
    pub time_label: &'static str,
    pub time_past: &'static str,
    pub time_too_far: &'static str,
    pub time_skipped: &'static str,
    pub time_format: &'static str,
    pub edit_scheduled_title: &'static str,
    pub delete_scheduled_title: &'static str,
    pub delete_scheduled_warning: &'static str,
}

/// Russian strings.
pub static RU: Tr = Tr {
    lang: Lang::Ru,
    app_name: "Мостик",
    unofficial_client: "Неофициальный клиент Яндекс Телемоста",
    close: "Закрыть",
    cancel: "Отмена",
    delete: "Удалить",
    more: "Ещё",
    drag_to_resize: "Потяните, чтобы изменить ширину",
    connecting: "Подключаемся к Телемосту…",
    finish_login: "Завершите вход в окне Яндекс ID…",
    session_store_unavailable: "Не удалось получить доступ к хранилищу паролей. Проверьте, что оно разблокировано.",
    session_delete_failed: "Не удалось удалить все данные сессии из хранилища паролей. Сессия могла остаться, но сам Мостик в неё не войдёт.",
    saved_session_corrupt: "Сохранённая сессия повреждена. Войдите снова.",
    saved_session_missing: "Сохранённая сессия удалена. Войдите снова.",
    signing_out: "Выходим из аккаунта…",
    offline: "Нет соединения с Телемостом. Переподключаемся…",
    you_short: "вы",
    someone: "Кто-то",
    user: "Пользователь",
    unknown_user: "Неизвестный пользователь",
    bot: "БОТ",
    notes: "Заметки",
    login_button: "Войти через Яндекс ID",
    login_try_again: "Попробовать снова",
    login_offline: "Нет соединения с Телемостом. Подключаемся…",
    login_try_now: "Попробовать сейчас",
    login_anew: "Войти заново",
    login_note_password: "Откроется страница Яндекс ID. Логин и пароль вы вводите только там, Мостик их не видит. После входа сессия хранится в системном хранилище паролей.",
    login_note_unofficial: "Мостик не создан и не одобрен ООО «Яндекс» и работает через недокументированный протокол веб-клиента.",
    back: "Назад",
    forward: "Вперёд",
    history: "История",
    about: "О программе",
    search_chats: "Чаты",
    search_messages: "Сообщения",
    nothing_found: "Ничего не найдено",
    find_conversation: "Найти беседу…",
    clear_find: "Очистить",
    no_conversations_found: "Таких бесед в списке нет",
    channels_not_joined: "Каналы, где вас нет",
    your_channels: "Ваши каналы",
    recommended: "Рекомендуемые",
    search_channels_ph: "Поиск каналов",
    join_btn: "Присоединиться",
    open_btn: "Открыть",
    joined: "Вы участник",
    err_join: "Не удалось присоединиться",
    link_not_joined: "Вас нет в этом чате. Присоединитесь, чтобы читать и писать в нём.",
    link_unavailable: "Чат по ссылке недоступен",
    link_message_missing: "Сообщение по ссылке не найдено среди загруженных",
    err_open_link: "Не удалось открыть ссылку",
    vis_public_hint: "его может найти и открыть любой в организации",
    vis_public: "Открытый",
    vis_private_hint: "только для приглашённых",
    vis_private: "Закрытый",
    visibility: "Видимость",
    act_empty: "Здесь появятся упоминания, ответы и реакции",
    act_reactions: "Реакции",
    act_threads: "Треды",
    act_mentions: "Упоминания",
    act_all: "Все",
    rail_activity: "События",
    organizations: "Организации",
    switch_org: "Переключить организацию",
    browse_channels: "Найти каналы",
    expand_all: "Развернуть все разделы",
    collapse_all: "Свернуть все разделы",
    expand_section: "Развернуть раздел",
    collapse_section: "Свернуть раздел",
    mark_all_read: "Отметить все прочитанными",
    view_in_chat: "Показать в чате",
    no_pins: "В этом чате ничего не закреплено",
    tab_pins: "Закреплённое",
    tab_files: "Файлы",
    files_search: "Найти файл по имени",
    files_all: "Все",
    files_images: "Картинки",
    files_documents: "Файлы",
    files_none: "В загруженных сообщениях файлов нет",
    files_older: "Загрузить более ранние сообщения",
    files_all_loaded: "Вся история чата загружена",
    forward_btn: "Переслать",
    forward_comment_ph: "Добавьте комментарий, если хотите",
    forward_to_ph: "Куда: канал или человек",
    err_forward: "Не удалось переслать",
    forwarded_notice: "Сообщение переслано",
    pinned_label: "Закреплено в чате",
    unpin_message: "Открепить",
    pin_message: "Закрепить в чате",
    forward_message: "Переслать сообщение",
    link_copied: "Ссылка скопирована",
    copy_link: "Копировать ссылку",
    mark_unread: "Пометить непрочитанным",
    read_mark: "(прочитано)",
    notify_label: "Уведомления",
    notify_all: "Все сообщения",
    notify_mentions: "Только упоминания",
    notify_nothing: "Ничего",
    unstar: "Убрать из избранного",
    star: "Добавить в избранное",
    mark_as_read: "Отметить прочитанным",
    err_pin: "Не удалось закрепить сообщение",
    notice_notify_all: "Чат уведомляет обо всех сообщениях",
    notice_notify_mentions: "Чат уведомляет только об упоминаниях",
    notice_notify_nothing: "Уведомления из чата отключены",
    err_settings: "Не удалось сохранить",
    err_call: "Не удалось начать звонок",
    call_opening: "Открываем созвон…",
    call_in_progress: "Созвон",
    call_leave: "Выйти",
    call_show_window: "Открыть окно созвона",
    call_busy: "Сначала выйдите из текущего созвона",
    call_no_chat: "У встречи по ссылке нет своего чата в Мостике",
    call_link_not_copied: "Скопировать ссылку не удалось: скопируйте её отсюда и отправьте тем, кого хотите позвать",
    call_invite_title: "Пригласить в созвон",
    call_invite_hint: "Каждому придёт личное сообщение со ссылкой на созвон.",
    call_invite_not_admin: "Добавлять людей в этот чат могут только его администраторы. Пригласите их в созвон личным сообщением.",
    call_invite_btn: "Пригласить",
    err_not_their_chat: "Телемост открыл не личный чат с этим человеком",
    err_invite_too_long: "Ссылка на созвон не помещается в одно сообщение: скопируйте её и отправьте сами",
    call_started: "Созвон начался",
    call_incoming: "Входящий звонок",
    call_missed: "Пропущенный звонок",
    call_declined: "Звонок отклонён",
    call_no_answer: "Нет ответа",
    call_direct: "Звонок",
    call_done: "Созвон",
    ring_calling: "звонит вам…",
    ring_decline: "Отклонить",
    ring_accept: "Принять",
    call_join: "Присоединиться",
    call_join_confirm: "Присоединиться к встрече?",
    call_live_hint: "Сейчас идёт созвон",
    in_meeting: "На встрече",
    no_history: "Здесь появятся недавно открытые чаты",
    recent_chats: "Недавние",
    searching: "Ищем…",
    search_people: "Люди",
    rail_home: "Главная",
    rail_dms: "Личные",
    profile_and_prefs: "Профиль и настройки",
    sec_starred: "Избранное",
    sec_channels: "Каналы",
    sec_dms: "Личные сообщения",
    sec_meetings: "Чаты встреч",
    members: "Участники",
    call: "Созвон",
    call_hint: "Созвон в Телемосте",
    tab_messages: "Сообщения",
    intro_notes_bold: "Это ваше личное пространство. ",
    intro_notes_text: "Набрасывайте черновики, ведите список дел, храните ссылки и файлы под рукой. Можно и поговорить с собой, но учтите: отвечать придётся тоже вам.",
    intro_channel: "Это самое начало канала.",
    today: "Сегодня",
    yesterday: "Вчера",
    today_in_text: "сегодня",
    yesterday_in_text: "вчера",
    tomorrow_in_text: "завтра",
    chat_left: "чат, которого больше нет в списке",
    jump_to: "Перейти к…",
    jump_last_week: "Неделю назад",
    jump_last_month: "Месяц назад",
    jump_beginning: "В самое начало",
    jump_to_date: "К определённой дате…",
    jump_date_title: "Перейти к дате",
    prev_month: "Предыдущий месяц",
    next_month: "Следующий месяц",
    months: [
        "Январь",
        "Февраль",
        "Март",
        "Апрель",
        "Май",
        "Июнь",
        "Июль",
        "Август",
        "Сентябрь",
        "Октябрь",
        "Ноябрь",
        "Декабрь",
    ],
    weekdays_short: ["Пн", "Вт", "Ср", "Чт", "Пт", "Сб", "Вс"],
    p_week_start: "Первый день недели",
    p_monday: "Понедельник",
    p_sunday: "Воскресенье",
    jump_to_recent: "К последним сообщениям",
    new_label: "Новые",
    more_unreads: "Ещё непрочитанные",
    edited: "(изменено)",
    important: "Важное",
    add_reaction: "Добавить реакцию",
    search_emoji: "Поиск эмодзи",
    search_reactions: "Поиск реакций",
    frequently_used: "Часто используемые",
    all_reactions: "Реакции Телемоста",
    no_emoji_found: "Ничего не найдено",
    pick_emoji: "Выберите эмодзи",
    emoji_btn: "Эмодзи",
    mention_all_hint: "Уведомить всех в этом чате",
    mention_channel_hint: "Название канала",
    emoji_groups: [
        "Смайлики и эмоции",
        "Люди и тело",
        "Животные и природа",
        "Еда и напитки",
        "Путешествия и места",
        "Занятия",
        "Предметы",
        "Символы",
        "Флаги",
    ],
    open_thread: "Открыть тред",
    reply_in_thread: "Ответить в треде",
    reaction: "Реакция",
    mark_important: "Отметить как важное",
    unmark_important: "Снять отметку «Важное»",
    download: "Скачать",
    play_video: "Воспроизвести видео",
    video_not_played: "Не удалось воспроизвести видео: возможно, оборвалась связь или формат не поддерживается.",
    video_back: "На 15 секунд назад",
    video_forward: "На 15 секунд вперёд",
    video_seek: "Перемотка",
    video_mute: "Выключить звук",
    video_unmute: "Включить звук",
    video_volume: "Громкость",
    video_speed: "Скорость",
    video_full: "На весь экран",
    video_full_exit: "Выйти из полного экрана",
    prev_image: "Предыдущая",
    next_image: "Следующая",
    zoom_in: "Увеличить",
    zoom_out: "Уменьшить",
    zoom_level: "Масштаб",
    rotate: "Повернуть",
    copy_text: "Скопировать текст",
    reply: "Ответить",
    quote_selection: "Цитировать выделенное",
    cancel_reply: "Отменить ответ",
    go_to_original: "Перейти к сообщению",
    reply_deleted: "Сообщение удалено",
    copy_name: "Копировать название",
    view_channel_details: "Открыть сведения о канале",
    channel_details: "Сведения о канале",
    copy_menu: "Копировать",
    copy_call_link: "Копировать ссылку на звонок",
    view_full_profile: "Открыть полный профиль",
    edit: "Изменить",
    delete_message: "Удалить сообщение",
    delete_message_warning: "Сообщение удалится у всех участников чата. Отменить это нельзя.",
    reply_placeholder: "Ответить…",
    read_only_chat: "В этом чате вы можете только читать",
    read_only_threads: "Отвечать в тредах этого чата вы не можете",
    note_placeholder: "Заметка для себя",
    fmt_bold: "Жирный",
    fmt_italic: "Курсив",
    fmt_underline: "Подчёркнутый",
    fmt_strike: "Зачёркнутый",
    fmt_link: "Ссылка",
    fmt_code: "Код",
    fmt_code_block: "Блок кода",
    link_add: "Добавить ссылку",
    link_edit: "Изменить ссылку",
    link_text: "Текст",
    link_address: "Ссылка",
    link_remove: "Убрать ссылку",
    send: "Отправить",
    thread: "Тред",
    active: "В сети",
    preferences: "Настройки",
    report_bug: "Сообщить об ошибке",
    bug_intro: "Отчёты об ошибках принимаются на GitHub. Расскажите в форме, что пошло не так.",
    bug_public: "Отчёт будет публичным. Не добавляйте переписку, имена коллег и другие личные данные.",
    bug_open: "Открыть GitHub",
    bug_no_browser: "Не удалось открыть браузер. Скопируйте ссылку и откройте её вручную.",
    bug_no_link: "Не удалось подготовить ссылку",
    copy_failed: "Не удалось скопировать",
    about_title: "О Мостике",
    update_failed: "Не удалось обновить Мостик",
    update_button: "Обновить",
    update_download: "Скачать",
    p_updates: "Обновления",
    custom_emoji: "Кастомные emoji",
    custom_emoji_hint: "Свои emoji видят все в организации, кто пользуется Мостиком: в тексте и в реакциях. В официальном Телемосте вместо них будет текст :имя:, а реакция окажется пустой.",
    add_emoji: "Добавить emoji",
    no_custom_emoji: "Пока нет ни одного emoji. Добавить его можно кнопкой выше или кнопкой «Добавить emoji» внизу окна выбора emoji. Первое добавленное создаст в организации служебный чат mostik-service: Мостик прячет его и хранит там emoji.",
    emoji_author: "Автор:",
    emoji_taken: "Имя уже занято более ранним emoji: удалите это",
    emoji_delete_hint: "Правый клик удаляет ваш emoji",
    add_emoji_title: "Добавить свой emoji",
    emoji_upload_step: "1. Загрузите картинку",
    emoji_name_step: "2. Придумайте имя",
    emoji_change_image: "Заменить картинку",
    emoji_name_ph: "имя",
    emoji_choose_image: "Выбрать картинку",
    emoji_image_too_large: "Картинка слишком большая.",
    emoji_org_unverified: "Не удалось подтвердить чат для эмодзи этой организации.",
    file_not_selected: "Выберите файл заново.",
    folders_changed: "Разделы уже изменились. Повторите правку.",
    folders_rejected: "Не удалось сохранить правку разделов. Изменение отменено.",
    folders_waiting: "Правка разделов ждёт сохранения.",
    emoji_image_hint: "Лучше всего подходят квадратные картинки с прозрачным фоном. Большую картинку Мостик уменьшит до 128 px; GIF должен быть не больше 128 КБ.",
    emoji_name_hint: "Латинские строчные буквы, цифры, «_» и «-». Это же имя набирают в сообщении, чтобы вставить emoji.",
    emoji_adding: "Добавляю…",
    emoji_offline: "Кастомные emoji работают только в приложении.",
    unknown_custom_emoji: "Удалённый emoji",
    p_auto_update: "Проверять обновления автоматически",
    p_auto_update_hint: "Мостик проверяет релизы на GitHub при запуске и раз в 4 часа и показывает кнопку «Обновить» в верхней панели. Если установлены плагины, он проверяет и каталог плагинов, а их обновления появляются в «Настройки» > «Плагины». Без вашего клика ничего не устанавливается.",
    update_unsupported: "Эта сборка не проверяет обновления.",
    up_to_date: "У вас последняя версия.",
    check_updates: "Проверить обновления",
    checking_updates: "Проверяем…",
    about_bold: "Мостик является неофициальным клиентом Яндекс Телемоста.",
    about_trademarks: "Приложение не создано, не поддерживается и не одобрено ООО «Яндекс». «Яндекс» и «Телемост» являются товарными знаками их правообладателя.",
    about_protocol: "Мостик работает с вашей учётной записью через тот же протокол, что и веб-клиент Телемоста. Пароль вы вводите только на странице Яндекс ID, приложение его не видит.",
    err_history: "Не удалось загрузить историю",
    err_older: "Не удалось загрузить старые сообщения",
    err_jump: "Не удалось перейти к дате",
    err_jump_message: "Не удалось перейти к сообщению",
    err_thread: "Не удалось загрузить тред",
    err_delete: "Не удалось удалить сообщение",
    err_reaction: "Не удалось изменить реакцию",
    err_important: "Не удалось отметить сообщение",
    err_download: "Не удалось скачать файл",
    err_downloads_busy: "Уже скачивается несколько файлов, дождитесь их",
    err_call_busy: "Уже идёт другой созвон: сначала выйдите из него",
    err_call_unknown: "Этот созвон уже закончился",
    err_call_not_member: "Вы не состоите в этом чате",
    err_call_in_channel: "В канале нельзя начать созвон",
    err_call_not_loaded: "Страница созвона не загрузилась",
    err_call_closed: "Окно созвона закрыто до начала созвона",
    err_not_sent: "Не отправлено",
    not_sent: "не отправлено",
    sending: "отправляется…",
    retry: "Повторить",
    remove: "Убрать",
    cancel_upload: "Отменить загрузку",
    upload_cancelled: "отменено",
    upload_offline: "нет соединения, повторите попытку",
    upload_stalled: "загрузка остановилась, проверьте соединение",
    disk_bad_destination: "не удалось подтвердить адрес загрузки на Яндекс Диск",
    disk_full: "на Яндекс Диске не хватает места, файлы больше 50 МБ отправляются через него",
    disk_file_too_large: "Яндекс Диск не принимает такие большие файлы, а файлы больше 50 МБ отправляются через него",
    answer_too_large: "Телемост вернул слишком большой ответ",
    bad_answer: "Телемост вернул неожиданный ответ",
    no_answer: "Телемост не ответил вовремя",
    network_failed: "Сбой сети",
    session_expired: "сессия закончилась, войдите снова",
    not_returned: "Телемост не вернул нужные данные",
    request_rejected: "Телемост отклонил запрос",
    file_too_large: "файл слишком большой для Телемоста",
    invalid_original: "не удалось прочитать исходное сообщение",
    file_reattach: "файл изменился. Прикрепите его заново",
    upload_busy: "Отправка уже идёт.",
    file_open_failed: "Не удалось открыть «{name}».",
    attachment_limit: "Слишком много вложений. Уберите лишние из черновиков или отправьте файлы несколькими сообщениями. В одном сообщении можно прикрепить до 10 файлов.",
    file_changed: "файл изменился во время загрузки",
    message_too_long: "сообщение слишком длинное",
    only_in_app_calls: "Созвоны работают только в приложении",
    file: "Файл",
    downloading: "Скачивается",
    show_in_folder: "Показать в папке",
    err_show_file: "Не удалось показать файл",
    // Sidebar filter and sorting
    manage_sidebar: "Управление боковой панелью",
    filter_and_sort: "Фильтр и сортировка",
    filter_by: "Фильтровать беседы:",
    f_active: "Только активные",
    f_unreads: "Непрочитанные",
    f_mentions: "Упоминания",
    f_all: "Все",
    sort_by: "Сортировать беседы:",
    s_az: "А–Я",
    s_recency: "По активности",
    s_custom: "Свой порядок",
    reset_order: "Сбросить свой порядок",
    hide_chat: "Скрыть из списка",
    unread_muted: "Есть непрочитанные, уведомления выключены",
    create_section: "Создать раздел",
    new_section_title: "Новый раздел",
    new_section_item: "Новый раздел…",
    rename_section: "Переименовать раздел",
    section_options: "Параметры раздела",
    manage_section: "Раздел",
    sidebar_settings: "Все разделы",
    filter: "Фильтр",
    sort: "Сортировка",
    delete_section: "Удалить раздел",
    move_channel: "Переместить канал",
    move_chat: "Переместить чат",
    move_to: "Переместить в…",
    section_name: "Название",
    section_name_ph: "Например, «Проекты»",
    section_emoji: "Выбрать эмодзи",
    remove_emoji: "Убрать эмодзи",
    hide_muted: "Скрыть беседы без звука",
    show_muted: "Показать беседы без звука",
    p_home: "Главная",
    p_active_hint: "Скрывает беседы без новых сообщений за последние 30 дней.",
    p_muted: "Беседы без звука",
    p_notifications: "Уведомления",
    p_appearance: "Оформление",
    p_messages_media: "Сообщения и медиа",
    p_language_region: "Язык и регион",
    p_mark_as_read: "Отметка о прочтении",
    p_advanced: "Дополнительно",
    p_accessibility: "Специальные возможности",
    p_zoom: "Масштаб",
    p_notify_about: "Уведомлять меня о…",
    p_notify_all: "Всех новых сообщениях",
    p_notify_direct: "Личных сообщениях и упоминаниях",
    p_notify_nothing: "Ни о чём",
    p_notify_preview: "Показывать текст сообщения в уведомлении",
    p_notify_explain: "Приходят, когда окно Мостика не в фокусе.",
    p_example_sent: "Не видно и не слышно? Видимо, в системе включён режим «Не беспокоить».",
    p_status_schedule: "Статус по расписанию",
    p_schedule_enable: "Автоматически менять статус по расписанию",
    p_schedule_start: "Включить в",
    p_schedule_end: "Вернуться в сеть в",
    p_schedule_days: "Дни",
    p_schedule_status: "Статус",
    p_schedule_emoji: "Эмодзи статуса",
    p_schedule_placeholder: "Например, Сплю",
    p_schedule_default: "Сплю",
    p_schedule_dnd: "Выключить уведомления (не беспокоить)",
    p_schedule_hint: "Статус включится в указанное время и сам снимется в день возврата; после пятницы — в понедельник. Работает, пока Мостик запущен. Ручная смена статуса остаётся до следующего запуска по расписанию или перезапуска Мостика; во время звонка статус не меняется.",
    p_schedule_no_days: "Выберите хотя бы один день.",
    p_tray: "Значок в трее",
    p_close_to_tray: "Сворачивать в трей при закрытии окна",
    tray_icon_names: ["Белый", "Как у приложения"],
    p_titlebar: "Заголовок окна",
    titlebar_restart: "Применится после перезапуска Мостика",
    titlebar_unsaved: "Не удалось сохранить выбор: после перезапуска будет последний сохранённый заголовок",
    titlebar_system: "Системный",
    titlebar_custom: "В приложении",
    window_minimize: "Свернуть",
    window_maximize: "Развернуть",
    window_restore: "Восстановить",
    p_color_mode: "Цветовой режим",
    p_mode_light: "Светлый",
    p_mode_dark: "Тёмный",
    p_mode_system: "Как в системе",
    p_themes: "Темы",
    themes_own: "Мостик",
    themes_classic: "Классические",
    p_look: "Вид сообщений",
    p_look_on: "Показывать сообщения в виде плагина",
    p_look_hint: "Сразу действует один вид. Если плагин выключить или удалить, вернётся обычный вид Мостика.",
    p_look_other: "Сейчас включён вид плагина «{plugin}». Этот заменит его.",
    p_look_failed: "Вид не получен, сообщения выглядят как обычно: {}",
    p_look_kept: "Пока прежний вид, новый не получен: {}",
    p_look_unable: "система не умеет его показывать, обновите WebKitGTK или WebView",
    p_backdrop: "Фон чатов",
    p_backdrop_on: "Показывать фон за сообщениями",
    p_backdrop_hint: "Сразу действует один фон. Он подходит к любому виду сообщений.",
    p_backdrop_other: "Сейчас включён фон плагина «{plugin}». Этот заменит его.",
    p_backdrop_failed: "Фона нет: {}",
    p_backdrop_kept: "Пока прежний фон, новый не получен: {}",
    look_offered: "Вид сообщений: включается в разделе плагина",
    backdrop_offered: "Фон чатов: включается в разделе плагина",
    p_inline_media: "Показывать картинки в ленте",
    p_inline_media_hint: "Если выключено, вместо картинки показывается ссылка с её названием.",
    p_sticker_suggestions: "Подсказывать стикеры по эмодзи",
    p_sticker_suggestions_hint: "Если в поле один эмодзи, над ним появляются подходящие стикеры из ваших наборов.",
    p_clock: "Время",
    p_clock24: "24-часовой формат",
    p_language: "Язык",
    p_language_hint: "Язык интерфейса Мостика. Переписка не переводится.",
    p_spelling: "Орфография",
    p_spell_check: "Проверять орфографию в сообщениях",
    p_spell_check_hint: "Слова с ошибками подчёркиваются, исправления и «Добавить в словарь» в меню по правому клику. Проверяются русский и английский.",
    spelling_none: "Нет вариантов",
    spelling_learn: "Добавить в словарь",
    p_when_view: "Когда я открываю чат",
    p_read_on_open: "Отмечать его прочитанным",
    p_leave_unread: "Оставлять непрочитанные сообщения непрочитанными",
    p_read_receipts: "Отметки о прочтении",
    p_show_read_receipts: "Показывать отметки о прочтении",
    p_enter_to: "При наборе сообщения Enter…",
    p_enter_send: "Отправляет сообщение",
    p_shortcuts: "Горячие клавиши",
    sc_general: "Общие",
    sc_message_field: "Поле сообщения",
    sc_search: "Поиск и переход к беседе",
    sc_close: "Закрыть меню или окно",
    sc_zoom_in: "Увеличить масштаб",
    sc_zoom_out: "Уменьшить масштаб",
    sc_zoom_reset: "Исходный масштаб",
    sc_hide_window: "Скрыть окно, Мостик остаётся в Dock",
    sc_quit: "Выйти из Мостика",
    sc_send: "Отправить сообщение",
    sc_newline: "Новая строка",
    sc_edit_last: "Изменить своё последнее сообщение (в пустом поле)",
    sc_change_hint: "Нажмите на сочетание, чтобы назначить другое",
    sc_press: "Нажмите клавиши…",
    sc_press_title: "Esc: отмена",
    sc_change: "Назначить другое сочетание",
    sc_reset: "Вернуть стандартное",
    sc_reset_all: "Вернуть все стандартные",
    sc_system: "Это сочетание занято системой",
    theme_names: ["Сумерки", "Мох", "Вечер", "Полночь", "Лес", "Океан", "Закат"],
    profile: "Профиль",
    message_button: "Сообщение",
    contact_info: "Контактная информация",
    email_address: "Электронная почта",
    department: "Отдел",
    organization: "Организация",
    nickname: "Логин",
    err_profile: "Не удалось загрузить профиль",
    err_open_dm: "Не удалось открыть личный чат",
    drafts_and_sent: "Черновики и отправленные",
    threads: "Треды",
    no_threads: "Пока нет тредов",
    no_threads_hint: "Здесь появятся треды, которые вы начали, в которых отвечали или где вас упомянули.",
    drafts: "Черновики",
    sent: "Отправленные",
    no_drafts: "Черновиков нет",
    no_drafts_hint: "Недописанное сообщение сохраняется само и появляется здесь.",
    no_sent: "Вы ещё ничего не отправили в загруженных чатах",
    delete_draft: "Удалить черновик",
    you_label: "Вы",
    pause_for: "Приостановить уведомления",
    pause_30m: "На 30 минут",
    pause_1h: "На 1 час",
    pause_2h: "На 2 часа",
    pause_tomorrow: "До завтра",
    paused_until: "Уведомления приостановлены до",
    update_status: "Обновить статус",
    set_away: "Отметить: нет на месте",
    set_active: "Отметить: в сети",
    resume_notifications: "Включить уведомления",
    away: "Нет на месте",
    busy: "Занят",
    dnd: "Не беспокоить",
    offline_status: "Не в сети",
    status_placeholder: "Какой у вас статус?",
    status_pause_timer: "Для статуса и паузы уведомлений действует один таймер. Сохранится время окончания паузы.",
    clear_after: "Очистить через",
    clear_never: "Не очищать",
    clear_30m: "30 минут",
    clear_1h: "1 час",
    clear_4h: "4 часа",
    clear_today: "Сегодня",
    clear_week: "На этой неделе",
    clear_pick: "Выбрать дату и время…",
    clear_pick_short: "Выбрать дату",
    clear_day: "Дата",
    clear_time: "Время",
    clear_in_past: "Это время уже прошло",
    clear_no_such_time: "Этого времени нет из-за перевода часов",
    status_too_long: "Статус длиннее 100 знаков",
    until_prefix: "до ",
    through_prefix: "по ",
    until_end_of_day: "до конца дня",
    clear_status: "Очистить статус",
    err_status: "Не удалось изменить статус",
    for_your_org: "Предложения",
    status_recent: "Недавние",
    recent_remove: "Убрать из недавних",
    status_presets: [
        ("🗓️", "На встрече"),
        ("🚌", "В дороге"),
        ("🤒", "Болею"),
        ("🌴", "В отпуске"),
        ("🏡", "Работаю из дома"),
    ],
    p_sound: "Звук уведомления",
    attach: "Прикрепить файл",
    only_in_app_files: "Отправка файлов работает только в приложении",
    no_files_here: "В этот чат нельзя отправлять файлы",
    remove_file: "Убрать файл",
    delivery_unknown: "Не удалось подтвердить отправку. Проверьте чат перед повторной попыткой.",
    files_not_kept: "Сохранился только текст: прикрепите файлы снова.",
    send_silent: "Отправить без звука",
    voice_message: "Голосовое сообщение",
    who_read: "Кто прочитал",
    search_important: "Важные",
    search_mine: "Мои",
    search_any_sender: "Искать от всех",
    search_from_title: "Искать сообщения этого человека",
    loading: "Загружаем…",
    nobody_read: "Пока никто не прочитал",
    err_who_read: "Не удалось узнать, кто прочитал",
    sticker: "Стикер",
    stickers: "Стикеры",
    stickers_denied: "В этот чат нельзя отправлять стикеры",
    stickers_empty: "Наборов пока нет. Нажмите на стикер в чате, чтобы добавить набор.",
    stickers_unavailable: "Нет доступных наборов стикеров",
    stickers_error: "Не удалось загрузить стикеры",
    stickers_partial: "Загрузились не все наборы",
    stickers_options: "Чтобы отправить стикер, отключите «Без звука» и «Важное».",
    sticker_pack: "Набор стикеров",
    stickers_hide: "Скрыть подсказки (Esc)",
    sticker_add: "Добавить набор",
    sticker_remove: "Убрать из моих наборов",
    sticker_save_error: "Не удалось обновить список наборов",
    sticker_send: "Отправить стикер",
    voice_recognizing: "Распознавание…",
    voice_more: "Ещё",
    voice_play: "Слушать",
    voice_pause: "Пауза",
    err_voice: "Не удалось воспроизвести голосовое сообщение",
    send_with_sound: "Отправить со звуком",
    send_important: "Отправить как важное",
    new_message: "Новое сообщение",
    new_message_to: "Кому:",
    write_to_colleague: "Написать коллеге",
    edit_profile: "Изменить",
    local_time: "местное время",
    add_channels: "Добавить каналы",
    create_channel: "Создать канал",
    channel_name: "Название",
    channel_name_ph: "например, план-релиза",
    channel_desc: "Описание (необязательно)",
    channel_desc_ph: "О чём этот канал?",
    next: "Далее",
    create: "Создать",
    add_people: "Добавить людей",
    add_people_to: "Добавить людей в",
    find_members: "Найти участников",
    add_btn: "Добавить",
    search_people_ph: "Введите имя или почту",
    skip_for_now: "Пропустить",
    about_channel: "О канале",
    members_tab: "Участники",
    members_partial: "Показана только часть участников.",
    err_chat_details: "Не удалось загрузить сведения о канале",
    err_load_members: "Не удалось загрузить участников",
    err_search_messages: "Ошибка поиска сообщений",
    err_search_mentions: "Не удалось загрузить упоминания",
    channel_description: "Описание",
    no_description: "Описания нет",
    save: "Сохранить",
    save_changes: "Сохранить изменения",
    leave_channel: "Покинуть канал",
    leave_confirm: "Вы перестанете получать сообщения из этого канала. Вернуться можно, только если вас снова пригласят.",
    admin: "Админ",
    remove_from_channel: "Удалить из канала",
    err_create_channel: "Не удалось создать канал",
    channel_incomplete: "Канал создан, но сохранилось не всё: проверьте описание и то, открытый ли он",
    err_members: "Не удалось изменить участников",
    err_update_chat: "Не удалось сохранить изменения",
    err_leave: "Не удалось покинуть канал",
    err_search: "Не удалось найти людей",
    only_admins_edit: "Менять название и участников могут только администраторы.",
    in_app_only_groups: "Управление каналами работает только в приложении",
    // Plugins
    p_plugins: "Плагины",
    plugins_hint: "Плагины работают в песочнице, без доступа к файлам, сети и вашему сеансу Телемоста.",
    plugins_safe_mode: "Мостик запущен в безопасном режиме, плагины выключены. Чтобы они работали, запустите Мостик без --safe-mode.",
    install_plugin: "Установить из файла…",
    disable_all_plugins: "Выключить все",
    no_plugins: "Плагины не установлены.",
    catalog_title: "Каталог плагинов",
    catalog_hint: "Плагины, проверенные разработчиками Мостика.",
    catalog_check: "Проверить",
    catalog_checking: "Проверяю…",
    catalog_empty: "В каталоге пока нет плагинов.",
    catalog_expired: "Каталог устарел, из него ничего не устанавливается. Нажмите «Проверить», чтобы загрузить новый.",
    catalog_install: "Установить",
    catalog_installed: "Установлен",
    catalog_other: "Установлен другой плагин с этим ID",
    catalog_official: "Плагин от разработчиков Мостика",
    catalog_unfit: "Не подходит этой версии Мостика",
    plugin_reviewed: "Есть в каталоге проверенных плагинов Мостика",
    badge_official: "От Мостика",
    badge_reviewed: "Проверен",
    badge_unreviewed: "Не проверен",
    unreviewed_hint: "Этого модуля нет в каталоге Мостика: разработчики его не проверяли.",
    unreviewed_no_catalog: "Каталог Мостика не загружен, сверить с ним плагин нельзя.",
    only_in_app_plugins: "Плагины работают только в приложении",
    plugin_on: "Включён",
    remove_plugin: "Удалить",
    plugin_can: "Плагин может:",
    plugin_facts: "Что может плагин",
    chats_public: "Публичные",
    chats_private: "Приватные",
    chats_direct: "Личные",
    chats_all: "Все",
    access_rest: "Остальные",
    access_reads: "Читать",
    access_writes: "Писать",
    access_ask: "С подтверждением",
    access_send: "Без вопроса",
    access_forever: "Навсегда",
    access_forever_short: "навсегда",
    access_leave_out: "Не давать",
    chats_given: "С доступом",
    access_unasked: "отправка без вопроса",
    access_terms_mixed: "Разный срок",
    access_sending_mixed: "По-разному",
    access_all: "Всем:",
    access_whole: "раздел целиком",
    access_sending: "Отправка",
    access_give: "Дать доступ",
    access_on_all_hint: "Разрешено во всех этих чатах. Нажмите, чтобы убрать.",
    access_picked_hint: "Выбрано, ещё не дано. Нажмите, чтобы отменить.",
    access_some_hint: "Не во всех этих чатах. Нажмите, чтобы выбрать все.",
    access_off_hint: "Нажмите, чтобы разрешить.",
    access_hint: "Выключается сразу, включение нужно подтвердить.",
    prefix_title: "Сообщения от вашего имени",
    prefix_hint: "Мостик ставит эти слова в начало каждого сообщения агента. Ни агент, ни плагин не могут их убрать.",
    prefix_label: "Начало сообщения",
    prefix_as: "Пример сообщения",
    prefix_sample: "Пример текста, который отправила модель",
    prefix_empty: "Без них собеседники не отличат сообщения агента от ваших.",
    tool_asks: "Просит у вас доступ к чатам: выбираете вы",
    let_in_title: "Разрешить агенту доступ?",
    let_in_agent: "Агент",
    let_in_plugin: "Плагин",
    let_in_program: "Программа",
    let_in_unchecked: "Имя агента и программу Мостик не проверяет.",
    let_in_namesake: "Агент с таким именем уже подключён. Убедитесь, что этот тоже ваш.",
    let_in_unknown: "неизвестна",
    let_in_model: "И чаты, которые вы разрешите, пока он подключён.",
    let_in_sends: "Мостик покажет каждое сообщение до отправки, кроме чатов «без вопроса». И чаты, которые вы разрешите, пока он подключён.",
    let_in_hint: "Тексты этих чатов получат агент и владелец его модели. В них могут быть чужие указания агенту.",
    let_in_refuse: "Не разрешать",
    chats_hinted: "Могут пригодиться",
    hint_title: "Агенту могут пригодиться ещё чаты",
    hint_note: "Агент об этом не знает.",
    hint_later: "Не сейчас",
    hint_pick: "Выбрать чаты…",
    ask_title: "Дать доступ к чатам?",
    ask_why: "Зачем, словами агента:",
    ask_hint: "Агент не видит этот список и узнает только о чатах, которые вы дадите.",
    ask_refuse: "Отказать",
    ask_none: "По словам агента ничего не нашлось: измените поиск или откажите.",
    outgoing_title: "Отправить от вашего имени?",
    outgoing_thread: "В тред под сообщением:",
    outgoing_text: "Текст сообщения",
    outgoing_hint: "Прочитайте весь текст: его составили агент и плагин. «Поправить» перенесёт его в поле ввода.",
    outgoing_drop: "Не отправлять",
    outgoing_take: "Поправить",
    outgoing_send: "Отправить",
    tool_sends: "Пишет от вашего имени туда, где вы разрешили",
    tool_drafts: "Предлагает черновик: отправляете его вы",
    outgoing_scroll: "Прокрутите текст до конца, чтобы отправить.",
    plugin_unsigned: "Не подписан: издатель не проверен",
    plugins_unknown_commands: "Список плагинов не прочитан, поэтому неясно, команда ли это. Чтобы отправить текст, который начинается с /, начните его с //",
    plugins_changed_outside: "Список плагинов изменён не Мостиком: удалён, очищен или заменён. Пока вы не примете его, плагины выключены, а текст вида /слово не отправляется.",
    accept_plugins_list: "Принять список…",
    plugins_changed_commands: "Список плагинов изменён не Мостиком и не принят, поэтому неясно, команда ли это. Примите его в «Настройки» > «Плагины» или начните текст с //",
    plugin_commands: "Команды",
    plugin_actions: "В меню сообщения",
    plugin_chat_access: "Доступ к чатам",
    plugin_no_grants: "Доступа к чатам нет.",
    revoke_access: "Закрыть весь доступ",
    grant_find_chat: "Найти чат",
    grant_no_chats: "Чаты не найдены",
    grant_for: "Срок",
    grant_allow: "Разрешить",
    plugin_log: "Журнал",
    plugin_log_hint: "Что делали плагины и в чём им отказано, без текстов сообщений.",
    plugin_log_empty: "Записей нет.",
    all_plugins: "Все плагины",
    offer_insert: "Вставить",
    offer_hide: "Скрыть",
    plugin_running: "Плагин работает…",
    plugin_chat_note: "Чат плагина в Мостике: в Телемост он не уходит, и видите его только вы.",
    plugin_chat_empty: "Здесь пока пусто",
    err_plugin_chat: "Чат плагина не загрузился",
    plugin_chat_off: "Плагин выключен: включите его в настройках.",
    plugin_chat_to_message: "к сообщению",
    plugin_chat_mute: "Не уведомлять о новых сообщениях",
    conv_new: "Новый разговор",
    conv_close: "Закрыть разговор",
    conv_stop: "Стоп",
    conv_model_default: "Модель по умолчанию",
    conv_waiting: "Ждёт очереди",
    conv_writing: "Пишет…",
    conv_stopped: "Остановлено",
    conv_lost: "Прервано",
    conv_empty: "Напишите, чтобы начать разговор",
    answer_stop: "Остановить",
    runner_title: "Исполнитель агентов",
    runner_off: "Не запущен.",
    runner_hint: "ИИ-агентов на вашем компьютере запускает программа mostik-agents. Когда она подключится впервые, Мостик спросит, впустить ли её.",
    runner_start: "Запустите в терминале:",
    runner_autostart: "Чтобы запускался сам при входе:",
    conv_keep: "Хранить разговоры",
    agent_model: "Модель",
    agent_default: "По умолчанию",
    agent_missing: "нет",
    agent_lists_later: "Профиль и модель можно выбрать, когда подключится исполнитель.",
    runner_forget: "Забыть",
    runner_let_in: "Впущены",
    plugin_chat_unmute: "Уведомлять о новых сообщениях",
    plugin_chats: "Чаты плагинов",
    err_plugin_command: "Команда не выполнена",
    err_plugin_action: "Действие плагина не выполнено",
    link_to_ip: "ссылка ведёт на IP-адрес, такие Мостик не открывает",
    link_to_own_network: "ссылка ведёт на этот компьютер или в его сеть, такие Мостик не открывает",
    plugins_not_known: "Плагины ещё не загрузились, текст не отправлен. Повторите через секунду или начните текст с //, чтобы отправить его как есть.",
    plugin_settings_hint: "Меняют работу плагина, но не дают ему новых прав.",
    plugin_settings_gone: "Плагин выключен или удалён: его настроек сейчас нет.",
    plugin_switches: "Настройки плагина",
    plugin_open_page: "Настройки",
    tools_title: "Инструменты для ИИ-агентов",
    tools_hint: "Выключенный инструмент агент не видит и вызвать не может",
    tools_all_on: "Включить все",
    tool_more: "Что видит агент",
    tool_params: "Параметры",
    tool_required: "обязательный",
    prompts_title: "Сценарии для ИИ-агентов",
    prompts_hint: "Готовые задания: выберите одно в агенте, и он получит его текст как вашу просьбу.",
    prompt_text: "Текст задания",
    agents_connect: "Как подключить агента",
    agents_hint: "Выполните команду для своего агента в терминале. Cursor и другим агентам с MCP нужен JSON: если файл уже есть, добавьте в mcpServers только запись mostik. При первом вызове Мостик спросит, пустить ли агента.",
    agents_command: "команда для терминала",
    agents_now: "Агенты с доступом",
    agents_none: "Ни одного.",
    agents_not_here: "На этой системе подключить агента пока нельзя.",
    agents_disconnect: "Закрыть доступ агентам",
    agents_may_ask: "Разрешить спрашивать",
    requests_title: "Запросы плагинов к Телемосту",
    requests_hint: "Общий лимит для плагинов и агентов, чтобы Телемост не принял их за робота. Ваши собственные действия не считаются.",
    command_copied: "Скопировано",
    send_later: "Отправить позже",
    custom_time: "Своё время…",
    schedule_no_files: "Файлы пока нельзя запланировать, их можно только отправить сразу",
    schedule_no_commands: "Команду плагина нельзя запланировать",
    schedule_too_long: "Текст слишком длинный, чтобы запланировать его одним сообщением",
    schedule_unconfirmed: "Доставка этого текста не подтверждена: проверьте чат и отправьте его снова или измените текст",
    schedule_uncertain: "Не удалось проверить, запланировано ли сообщение. Проверьте вкладку «Запланированные».",
    scheduling_now: "Сообщение планируется…",
    schedule_checking: "Проверяем, не запланировано ли уже это сообщение…",
    changed_not_sent: "Поле изменилось во время проверки, сообщение не отправлено. Отправьте его ещё раз.",
    scheduled_text_kept: "Телемост оставил прежний текст",
    schedule_changed: "Запланированное сообщение было изменено",
    earlier_scheduled: "Прежний вариант этого сообщения уже запланирован. Проверьте вкладку «Запланированные» и повторите.",
    earlier_sent: "Прежний вариант этого сообщения уже отправлен. Проверьте чат и повторите.",
    schedule_maybe_sent: "Сообщение могло уже уйти, проверьте чат",
    schedule_other_account: "Соединение уже другого аккаунта",
    scheduled_busy: "Предыдущее изменение этого сообщения ещё не завершилось",
    pick_day: "Выберите день",
    scheduling_off: "Отложенная отправка выключена в организации",
    scheduled_gone: "сообщения уже нет: его отправили или удалили",
    err_schedule: "Не удалось запланировать сообщение",
    err_reschedule: "Не удалось перенести сообщение",
    err_scheduled_text: "Не удалось изменить текст",
    err_send_now: "Не удалось отправить сообщение",
    err_delete_scheduled: "Не удалось удалить сообщение",
    scheduled_some_failed: "есть не отправленные вовремя",
    see_all: "Показать все",
    scheduled_tab: "Запланированные",
    no_scheduled: "Нет запланированных сообщений",
    no_scheduled_hint: "Чтобы запланировать сообщение, нажмите стрелку рядом с кнопкой «Отправить».",
    scheduled_where: "Сообщения, запланированные в других программах, Мостик ищет по чатам, пока не найдёт все, о которых говорит Телемост.",
    scheduled_loading: "Загрузка запланированных сообщений…",
    scheduled_load_failed: "Не удалось загрузить запланированные сообщения",
    edit_text: "Изменить текст",
    text_fixed: "Текст сообщения с вложениями меняется только в веб-клиенте",
    reschedule: "Перенести",
    send_now: "Отправить сейчас",
    not_sent_in_time: "Не отправлено вовремя",
    with_attachments: "с вложениями",
    schedule_title: "Запланировать сообщение",
    reschedule_title: "Перенести сообщение",
    schedule_btn: "Запланировать",
    time_label: "Время (24 часа)",
    time_past: "Это время уже прошло",
    time_too_far: "Можно не дальше чем на год вперёд",
    time_skipped: "В этот день часы переводятся вперёд, и такого времени нет",
    time_format: "Время в 24-часовом формате ЧЧ:ММ, например 09:30 или 18:45",
    edit_scheduled_title: "Изменить запланированное сообщение",
    delete_scheduled_title: "Удалить запланированное сообщение?",
    delete_scheduled_warning: "Оно не будет отправлено.",
};

/// English strings.
pub static EN: Tr = Tr {
    lang: Lang::En,
    app_name: "Mostik",
    unofficial_client: "Unofficial Yandex Telemost client",
    close: "Close",
    cancel: "Cancel",
    delete: "Delete",
    more: "More",
    drag_to_resize: "Drag to resize",
    connecting: "Connecting to Telemost…",
    finish_login: "Finish signing in in the Yandex ID window…",
    session_store_unavailable: "Could not access the password store. Check that it is unlocked.",
    session_delete_failed: "Could not remove all session data from the password store. The session may still be there, but Mostik will not open it by itself.",
    saved_session_corrupt: "The saved session is corrupt. Please sign in again.",
    saved_session_missing: "The saved session was removed. Please sign in again.",
    signing_out: "Signing out…",
    offline: "No connection to Telemost. Reconnecting…",
    you_short: "you",
    someone: "Someone",
    user: "User",
    unknown_user: "Unknown user",
    bot: "APP",
    notes: "Notes",
    login_button: "Sign in with Yandex ID",
    login_try_again: "Try again",
    login_offline: "No connection to Telemost. Connecting…",
    login_try_now: "Try now",
    login_anew: "Sign in again",
    login_note_password: "A Yandex ID page will open. You enter your login and password only there; Mostik never sees them. After you sign in, the session is kept in the system password store.",
    login_note_unofficial: "Mostik is not made or endorsed by Yandex LLC and uses the undocumented protocol of the web client.",
    back: "Back",
    forward: "Forward",
    history: "History",
    about: "About",
    search_chats: "Chats",
    search_messages: "Messages",
    nothing_found: "No results",
    find_conversation: "Find a conversation…",
    clear_find: "Clear",
    no_conversations_found: "No conversations match",
    channels_not_joined: "Channels you're not in",
    your_channels: "Your channels",
    recommended: "Recommended",
    search_channels_ph: "Search for channels",
    join_btn: "Join",
    open_btn: "View",
    joined: "Joined",
    err_join: "Couldn’t join the channel",
    link_not_joined: "You’re not in this chat. Join it to read and write there.",
    link_unavailable: "The chat of this link isn’t available",
    link_message_missing: "The message of this link isn’t among those loaded",
    err_open_link: "Couldn’t open the link",
    vis_public_hint: "anyone in your organization can find and join",
    vis_public: "Public",
    vis_private_hint: "only people who are invited",
    vis_private: "Private",
    visibility: "Visibility",
    act_empty: "Mentions, replies and reactions will show up here",
    act_reactions: "Reactions",
    act_threads: "Threads",
    act_mentions: "Mentions",
    act_all: "All",
    rail_activity: "Activity",
    organizations: "Organizations",
    switch_org: "Switch organization",
    browse_channels: "Browse channels",
    expand_all: "Expand all sections",
    collapse_all: "Collapse all sections",
    expand_section: "Expand section",
    collapse_section: "Collapse section",
    mark_all_read: "Mark all as read",
    view_in_chat: "View in conversation",
    no_pins: "Nothing is pinned in this conversation",
    tab_pins: "Pins",
    tab_files: "Files",
    files_search: "Search files by name",
    files_all: "All",
    files_images: "Images",
    files_documents: "Files",
    files_none: "No files in the loaded messages",
    files_older: "Load earlier messages",
    files_all_loaded: "The whole history is loaded",
    forward_btn: "Forward",
    forward_comment_ph: "Add a message, if you’d like",
    forward_to_ph: "Add to a channel or DM",
    err_forward: "Couldn’t forward the message",
    forwarded_notice: "Message forwarded",
    pinned_label: "Pinned to this conversation",
    unpin_message: "Un-pin from this conversation",
    pin_message: "Pin to this conversation",
    forward_message: "Forward message",
    link_copied: "Link copied",
    copy_link: "Copy link",
    mark_unread: "Mark unread",
    read_mark: "(read)",
    notify_label: "Notifications",
    notify_all: "All messages",
    notify_mentions: "Mentions only",
    notify_nothing: "Nothing",
    unstar: "Remove from Starred",
    star: "Star",
    mark_as_read: "Mark as read",
    err_pin: "Couldn’t pin the message",
    notice_notify_all: "This conversation notifies about all messages",
    notice_notify_mentions: "This conversation notifies about mentions only",
    notice_notify_nothing: "Notifications for this conversation are off",
    err_settings: "Couldn’t save the change",
    err_call: "Couldn’t start the call",
    call_opening: "Opening the call…",
    call_in_progress: "Call",
    call_leave: "Leave",
    call_show_window: "Open the call window",
    call_busy: "Leave the current call first",
    call_no_chat: "A meeting from a link has no chat of its own in Mostik",
    call_link_not_copied: "The link could not be copied: copy it from here and send it to the people you want to invite",
    call_invite_title: "Invite to the call",
    call_invite_hint: "Each of them gets a direct message with the call link.",
    call_invite_not_admin: "Only admins of this chat can add people to it. Invite them to the call with a direct message.",
    call_invite_btn: "Invite",
    err_not_their_chat: "Telemost opened a chat that is not the direct chat with this person",
    err_invite_too_long: "The call link does not fit in one message: copy it and send it yourself",
    call_started: "A call started",
    call_incoming: "Incoming call",
    call_missed: "Missed call",
    call_declined: "Call declined",
    call_no_answer: "No answer",
    call_direct: "Call",
    call_done: "Call",
    ring_calling: "is calling you…",
    ring_decline: "Decline",
    ring_accept: "Accept",
    call_join: "Join",
    call_join_confirm: "Join this meeting?",
    call_live_hint: "A call is going on",
    in_meeting: "In a meeting",
    no_history: "Recently viewed conversations will show up here",
    recent_chats: "Recent",
    searching: "Searching…",
    search_people: "People",
    rail_home: "Home",
    rail_dms: "DMs",
    profile_and_prefs: "Profile and preferences",
    sec_starred: "Starred",
    sec_channels: "Channels",
    sec_dms: "Direct messages",
    sec_meetings: "Meeting chats",
    members: "Members",
    call: "Call",
    call_hint: "Telemost call",
    tab_messages: "Messages",
    intro_notes_bold: "This is your space. ",
    intro_notes_text: "Draft messages, list your to-dos, or keep links and files handy. You can also talk to yourself here, but please bear in mind you'll have to supply both sides of the conversation.",
    intro_channel: "This is the very beginning of the channel.",
    today: "Today",
    yesterday: "Yesterday",
    today_in_text: "today",
    yesterday_in_text: "yesterday",
    tomorrow_in_text: "tomorrow",
    chat_left: "a chat no longer in the list",
    jump_to: "Jump to…",
    jump_last_week: "Last week",
    jump_last_month: "Last month",
    jump_beginning: "The very beginning",
    jump_to_date: "Jump to a specific date",
    jump_date_title: "Jump to a date",
    prev_month: "Previous month",
    next_month: "Next month",
    months: [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ],
    weekdays_short: ["Mo", "Tu", "We", "Th", "Fr", "Sa", "Su"],
    p_week_start: "First day of the week",
    p_monday: "Monday",
    p_sunday: "Sunday",
    jump_to_recent: "Jump to recent messages",
    new_label: "New",
    more_unreads: "More unreads",
    edited: "(edited)",
    important: "Important",
    add_reaction: "Add reaction",
    search_emoji: "Search all emoji",
    search_reactions: "Search reactions",
    frequently_used: "Frequently used",
    all_reactions: "Telemost reactions",
    no_emoji_found: "No emoji found",
    pick_emoji: "Pick an emoji",
    emoji_btn: "Emoji",
    mention_all_hint: "Notify everyone in this chat",
    mention_channel_hint: "Channel name",
    emoji_groups: [
        "Smileys & Emotion",
        "People & Body",
        "Animals & Nature",
        "Food & Drink",
        "Travel & Places",
        "Activities",
        "Objects",
        "Symbols",
        "Flags",
    ],
    open_thread: "View thread",
    reply_in_thread: "Reply in thread",
    reaction: "Reaction",
    mark_important: "Mark as important",
    unmark_important: "Remove “Important”",
    download: "Download",
    play_video: "Play video",
    video_not_played: "Couldn't play the video: the connection may have dropped, or its format isn't supported.",
    video_back: "Back 15 seconds",
    video_forward: "Forward 15 seconds",
    video_seek: "Seek",
    video_mute: "Mute",
    video_unmute: "Unmute",
    video_volume: "Volume",
    video_speed: "Speed",
    video_full: "Full screen",
    video_full_exit: "Exit full screen",
    prev_image: "Previous",
    next_image: "Next",
    zoom_in: "Zoom in",
    zoom_out: "Zoom out",
    zoom_level: "Zoom",
    rotate: "Rotate",
    copy_text: "Copy text",
    reply: "Reply",
    quote_selection: "Quote selection",
    cancel_reply: "Cancel reply",
    go_to_original: "Go to message",
    reply_deleted: "Message deleted",
    copy_name: "Copy name",
    view_channel_details: "View channel details",
    channel_details: "Channel details",
    copy_menu: "Copy",
    copy_call_link: "Copy call link",
    view_full_profile: "View full profile",
    edit: "Edit message",
    delete_message: "Delete message",
    delete_message_warning: "The message will be deleted for everyone in the chat. This can't be undone.",
    reply_placeholder: "Reply…",
    read_only_chat: "You can only read this chat",
    read_only_threads: "You can't reply in the threads of this chat",
    note_placeholder: "Jot something down",
    fmt_bold: "Bold",
    fmt_italic: "Italic",
    fmt_underline: "Underline",
    fmt_strike: "Strikethrough",
    fmt_link: "Link",
    fmt_code: "Code",
    fmt_code_block: "Code block",
    link_add: "Add link",
    link_edit: "Edit link",
    link_text: "Text",
    link_address: "Link",
    link_remove: "Remove link",
    send: "Send now",
    thread: "Thread",
    active: "Active",
    preferences: "Preferences",
    report_bug: "Report a bug",
    bug_intro: "Bug reports are filed on GitHub. Tell us in the form what went wrong.",
    bug_public: "The report will be public. Leave out messages, colleagues’ names and other personal data.",
    bug_open: "Open GitHub",
    bug_no_browser: "Could not open the browser. Copy the link and open it manually.",
    bug_no_link: "Could not prepare the link",
    copy_failed: "Could not copy",
    about_title: "About Mostik",
    update_failed: "Could not update Mostik",
    update_button: "Update",
    update_download: "Download",
    p_updates: "Updates",
    custom_emoji: "Custom emoji",
    custom_emoji_hint: "Everyone in the organization who uses Mostik sees these emoji, in texts and reactions. The official Telemost shows the text :name: instead and an empty reaction.",
    add_emoji: "Add emoji",
    no_custom_emoji: "No emoji yet. Add one with the button above or with “Add emoji” at the bottom of the emoji picker. The first one added creates the service chat mostik-service in the organization: Mostik hides it and keeps the emoji there.",
    emoji_author: "Added by",
    emoji_taken: "An earlier emoji has this name: delete this one",
    emoji_delete_hint: "Right-click to delete your emoji",
    add_emoji_title: "Add custom emoji",
    emoji_upload_step: "1. Upload an image",
    emoji_name_step: "2. Give it a name",
    emoji_change_image: "Choose another image",
    emoji_name_ph: "name",
    emoji_choose_image: "Choose image",
    emoji_image_too_large: "The image is too large.",
    emoji_org_unverified: "Could not verify the emoji chat for this organization.",
    file_not_selected: "Pick the file again.",
    folders_changed: "Sections changed elsewhere. Try your edit again.",
    folders_rejected: "Could not save your section edit. The change was reverted.",
    folders_waiting: "Your section edit is waiting to sync.",
    emoji_image_hint: "Square images with a transparent background work best. Mostik scales a large image down to 128 px; a GIF must be 128 KB or less.",
    emoji_name_hint: "Lowercase Latin letters, digits, “_” and “-”. This is also what you type to add the emoji to a message.",
    emoji_adding: "Adding…",
    emoji_offline: "Custom emoji work only in the app.",
    unknown_custom_emoji: "Deleted emoji",
    p_auto_update: "Check for updates automatically",
    p_auto_update_hint: "Mostik checks GitHub releases at startup and every 4 hours and shows an Update button in the top bar. With plugins installed, it also checks the plugin catalog, and plugin updates appear in Preferences > Plugins. Nothing is installed until you click.",
    update_unsupported: "This build does not check for updates.",
    up_to_date: "You are on the latest version.",
    check_updates: "Check for updates",
    checking_updates: "Checking…",
    about_bold: "Mostik is an unofficial Yandex Telemost client.",
    about_trademarks: "The app is not made, supported or endorsed by Yandex LLC. “Yandex” and “Telemost” are trademarks of their owner.",
    about_protocol: "Mostik works with your account through the same protocol as the Telemost web client. You enter your password only on the Yandex ID page; the app never sees it.",
    err_history: "Couldn't load history",
    err_older: "Couldn't load older messages",
    err_jump: "Couldn't jump to the date",
    err_jump_message: "Couldn't jump to the message",
    err_thread: "Couldn't load the thread",
    err_delete: "Couldn't delete the message",
    err_reaction: "Couldn't change the reaction",
    err_important: "Couldn't mark the message",
    err_download: "Couldn't download the file",
    err_downloads_busy: "Several files are downloading already, wait for them to finish",
    err_call_busy: "Another call is going on: leave it first",
    err_call_unknown: "This call has already ended",
    err_call_not_member: "You are not in this chat",
    err_call_in_channel: "Calls cannot be started in a channel",
    err_call_not_loaded: "The meeting page did not load",
    err_call_closed: "The call window was closed before the call opened",
    err_not_sent: "Not sent",
    not_sent: "not sent",
    sending: "sending…",
    retry: "Retry",
    remove: "Remove",
    cancel_upload: "Cancel upload",
    upload_cancelled: "cancelled",
    upload_offline: "no connection, try again",
    upload_stalled: "the upload stopped, check the connection",
    disk_bad_destination: "could not verify the Yandex Disk upload address",
    disk_full: "there is no room left on Yandex Disk, files over 50 MB are sent through it",
    disk_file_too_large: "Yandex Disk does not take files this large, and files over 50 MB are sent through it",
    answer_too_large: "Telemost returned too much data",
    bad_answer: "Telemost gave an unexpected answer",
    no_answer: "Telemost did not answer in time",
    network_failed: "The network failed",
    session_expired: "the session has expired, sign in again",
    not_returned: "Telemost did not return the data",
    request_rejected: "Telemost rejected the request",
    file_too_large: "the file is too large for Telemost",
    invalid_original: "could not read the original message",
    file_reattach: "the file changed. Attach it again",
    upload_busy: "This upload is already running.",
    file_open_failed: "Could not open “{name}”.",
    attachment_limit: "Too many attachments. Remove some from your drafts or send the files in separate messages. You can attach up to 10 files per message.",
    file_changed: "the file changed during upload",
    message_too_long: "the message is too long",
    only_in_app_calls: "Calls work only in the desktop app",
    file: "File",
    downloading: "Downloading",
    show_in_folder: "Show in folder",
    err_show_file: "Couldn't show the file",
    // Sidebar filter and sorting
    manage_sidebar: "Manage my sidebar",
    filter_and_sort: "Filter and sort",
    filter_by: "Filter conversations by:",
    f_active: "Active only",
    f_unreads: "Unreads",
    f_mentions: "Mentions",
    f_all: "All",
    sort_by: "Sort conversations by:",
    s_az: "A–Z",
    s_recency: "Recency",
    s_custom: "Custom",
    reset_order: "Reset custom order",
    hide_chat: "Hide from sidebar",
    unread_muted: "Unread messages, notifications are off",
    create_section: "Create section",
    new_section_title: "New section",
    new_section_item: "New section…",
    rename_section: "Rename section",
    section_options: "Section options",
    manage_section: "Manage section",
    sidebar_settings: "All sections",
    filter: "Filter",
    sort: "Sort",
    delete_section: "Delete section",
    move_channel: "Move channel",
    move_chat: "Move conversation",
    move_to: "Move to…",
    section_name: "Name",
    section_name_ph: "For example, “Projects”",
    section_emoji: "Choose an emoji",
    remove_emoji: "Remove emoji",
    hide_muted: "Hide muted conversations",
    show_muted: "Show muted conversations",
    p_home: "Home",
    p_active_hint: "Hides conversations with no new activity in the past 30 days.",
    p_muted: "Muted conversations",
    p_notifications: "Notifications",
    p_appearance: "Appearance",
    p_messages_media: "Messages & media",
    p_language_region: "Language & region",
    p_mark_as_read: "Mark as read",
    p_advanced: "Advanced",
    p_accessibility: "Accessibility",
    p_zoom: "Zoom",
    p_notify_about: "Notify me about…",
    p_notify_all: "All new messages",
    p_notify_direct: "Direct messages and mentions",
    p_notify_nothing: "Nothing",
    p_notify_preview: "Include a preview of the message in each notification",
    p_notify_explain: "Shown when Mostik isn't focused.",
    p_example_sent: "Can't see or hear it? Do Not Disturb is probably on in your system.",
    p_status_schedule: "Scheduled status",
    p_schedule_enable: "Change status on a schedule",
    p_schedule_start: "Turn on at",
    p_schedule_end: "Back online at",
    p_schedule_days: "Days",
    p_schedule_status: "Status",
    p_schedule_emoji: "Status emoji",
    p_schedule_placeholder: "For example, Sleeping",
    p_schedule_default: "Sleeping",
    p_schedule_dnd: "Turn off notifications (Do not disturb)",
    p_schedule_hint: "The status turns on at the start time and clears itself at the end time; after Friday it lasts until Monday. Works while Mostik is running. A manual status change stays until the next scheduled start or a restart of Mostik; during a call the status is left as it is.",
    p_schedule_no_days: "Choose at least one day.",
    p_tray: "Tray icon",
    p_close_to_tray: "Minimize to the tray when the window is closed",
    tray_icon_names: ["White", "App icon"],
    p_titlebar: "Window title bar",
    titlebar_restart: "Applies after Mostik restarts",
    titlebar_unsaved: "Couldn’t save the choice: after a restart, the last saved title bar comes back",
    titlebar_system: "System",
    titlebar_custom: "In-app",
    window_minimize: "Minimize",
    window_maximize: "Maximize",
    window_restore: "Restore",
    p_color_mode: "Color mode",
    p_mode_light: "Light",
    p_mode_dark: "Dark",
    p_mode_system: "Sync with OS",
    p_themes: "Themes",
    themes_own: "Mostik",
    themes_classic: "Classic",
    p_look: "Look of messages",
    p_look_on: "Show messages in the plugin's look",
    p_look_hint: "One look is on at a time. With the plugin off or removed, Mostik's standard one is back.",
    p_look_other: "The look of the plugin “{plugin}” is on now. This one takes its place.",
    p_look_failed: "There is no look, messages are as usual: {}",
    p_look_kept: "Still the look before, there is no new one: {}",
    p_look_unable: "this system cannot show it, update WebKitGTK or WebView",
    p_backdrop: "Chat backdrop",
    p_backdrop_on: "Show the backdrop behind the messages",
    p_backdrop_hint: "One backdrop is on at a time. It goes with any look of messages.",
    p_backdrop_other: "The backdrop of the plugin “{plugin}” is on now. This one takes its place.",
    p_backdrop_failed: "No backdrop: {}",
    p_backdrop_kept: "Still the backdrop before, there is no new one: {}",
    look_offered: "Look of messages: turned on in the plugin's section",
    backdrop_offered: "Chat backdrop: turned on in the plugin's section",
    p_inline_media: "Show images inline",
    p_inline_media_hint: "When off, an image is shown as a link with its name.",
    p_sticker_suggestions: "Suggest stickers for an emoji",
    p_sticker_suggestions_hint: "When a message field holds one emoji, matching stickers from your packs appear above it.",
    p_clock: "Clock",
    p_clock24: "Show times with 24-hour clock",
    p_language: "Language",
    p_language_hint: "The language of the Mostik interface. Messages are not translated.",
    p_spelling: "Spelling",
    p_spell_check: "Check spelling in messages",
    p_spell_check_hint: "Misspelled words are underlined, with corrections and “Add to dictionary” in the right-click menu. Russian and English are checked.",
    spelling_none: "No suggestions",
    spelling_learn: "Add to dictionary",
    p_when_view: "When I view a chat",
    p_read_on_open: "Mark it as read",
    p_leave_unread: "Leave unseen messages unread",
    p_read_receipts: "Read receipts",
    p_show_read_receipts: "Show read receipts",
    p_enter_to: "When writing a message, press Enter to…",
    p_enter_send: "Send the message",
    p_shortcuts: "Keyboard shortcuts",
    sc_general: "General",
    sc_message_field: "Message field",
    sc_search: "Search and jump to a conversation",
    sc_close: "Close a menu or dialog",
    sc_zoom_in: "Zoom in",
    sc_zoom_out: "Zoom out",
    sc_zoom_reset: "Actual size",
    sc_hide_window: "Hide the window, Mostik stays in the Dock",
    sc_quit: "Quit Mostik",
    sc_send: "Send the message",
    sc_newline: "New line",
    sc_edit_last: "Edit your last message (in an empty field)",
    sc_change_hint: "Click a shortcut to change it",
    sc_press: "Press keys…",
    sc_press_title: "Esc to cancel",
    sc_change: "Change the shortcut",
    sc_reset: "Restore default",
    sc_reset_all: "Restore all defaults",
    sc_system: "This shortcut belongs to the system",
    theme_names: ["Dusk", "Moss", "Twilight", "Midnight", "Forest", "Ocean", "Sunset"],
    profile: "Profile",
    message_button: "Message",
    contact_info: "Contact information",
    email_address: "Email address",
    department: "Department",
    organization: "Organization",
    nickname: "Username",
    err_profile: "Couldn't load the profile",
    err_open_dm: "Couldn't open the direct message",
    drafts_and_sent: "Drafts & sent",
    threads: "Threads",
    no_threads: "No threads yet",
    no_threads_hint: "Threads you started, replied in or were mentioned in show up here.",
    drafts: "Drafts",
    sent: "Sent",
    no_drafts: "No drafts",
    no_drafts_hint: "Unfinished messages are saved automatically and show up here.",
    no_sent: "You haven't sent anything in the loaded chats yet",
    delete_draft: "Delete draft",
    you_label: "You",
    pause_for: "Pause notifications",
    pause_30m: "For 30 minutes",
    pause_1h: "For 1 hour",
    pause_2h: "For 2 hours",
    pause_tomorrow: "Until tomorrow",
    paused_until: "Notifications paused until",
    update_status: "Update your status",
    set_away: "Set yourself as away",
    set_active: "Set yourself as active",
    resume_notifications: "Resume notifications",
    away: "Away",
    busy: "Busy",
    dnd: "Do not disturb",
    offline_status: "Away",
    status_placeholder: "What's your status?",
    status_pause_timer: "Your status and notification pause share a timer. The pause end time will stay the same.",
    clear_after: "Clear after",
    clear_never: "Don't clear",
    clear_30m: "30 minutes",
    clear_1h: "1 hour",
    clear_4h: "4 hours",
    clear_today: "Today",
    clear_week: "This week",
    clear_pick: "Choose date and time…",
    clear_pick_short: "Choose a date",
    clear_day: "Date",
    clear_time: "Time",
    clear_in_past: "This time has already passed",
    clear_no_such_time: "This time is skipped by the clock change",
    status_too_long: "The status is longer than 100 characters",
    until_prefix: "until ",
    through_prefix: "through ",
    until_end_of_day: "until end of day",
    clear_status: "Clear status",
    err_status: "Couldn't change the status",
    for_your_org: "For your organization",
    status_recent: "Recent",
    recent_remove: "Remove from recent",
    status_presets: [
        ("🗓️", "In a meeting"),
        ("🚌", "Commuting"),
        ("🤒", "Out sick"),
        ("🌴", "Vacationing"),
        ("🏡", "Working remotely"),
    ],
    p_sound: "Notification sound",
    attach: "Attach a file",
    only_in_app_files: "Sending files works only in the desktop app",
    no_files_here: "You can't send files to this chat",
    remove_file: "Remove file",
    delivery_unknown: "Delivery wasn’t confirmed. Check the conversation before retrying.",
    files_not_kept: "Only the text was kept: attach the files again.",
    send_silent: "Send without sound",
    voice_message: "Voice message",
    who_read: "Who read it",
    search_important: "Important",
    search_mine: "Mine",
    search_any_sender: "Search from anyone",
    search_from_title: "Search this person's messages",
    loading: "Loading…",
    nobody_read: "Nobody has read it yet",
    err_who_read: "Couldn't find out who read it",
    sticker: "Sticker",
    stickers: "Stickers",
    stickers_denied: "Stickers are unavailable in this chat",
    stickers_empty: "No packs yet. Click a sticker in a chat to add its pack.",
    stickers_unavailable: "No sticker packs available",
    stickers_error: "Couldn’t load stickers",
    stickers_partial: "Some packs couldn’t load",
    stickers_options: "Turn off silent and important delivery to send a sticker.",
    sticker_pack: "Sticker pack",
    stickers_hide: "Hide suggestions (Esc)",
    sticker_add: "Add pack",
    sticker_remove: "Remove from my packs",
    sticker_save_error: "Couldn’t update sticker packs",
    sticker_send: "Send sticker",
    voice_recognizing: "Transcribing…",
    voice_more: "More",
    voice_play: "Play",
    voice_pause: "Pause",
    err_voice: "Couldn't play the voice message",
    send_with_sound: "Send with sound",
    send_important: "Send as important",
    new_message: "New message",
    new_message_to: "To:",
    write_to_colleague: "Message a colleague",
    edit_profile: "Edit",
    local_time: "local time",
    add_channels: "Add channels",
    create_channel: "Create a channel",
    channel_name: "Name",
    channel_name_ph: "e.g. plan-budget",
    channel_desc: "Description (optional)",
    channel_desc_ph: "What is this channel about?",
    next: "Next",
    create: "Create",
    add_people: "Add people",
    add_people_to: "Add people to",
    find_members: "Find members",
    add_btn: "Add",
    search_people_ph: "Enter a name or email",
    skip_for_now: "Skip for now",
    about_channel: "About",
    members_tab: "Members",
    members_partial: "Only some members are shown.",
    err_chat_details: "Couldn't load channel details",
    err_load_members: "Couldn't load members",
    err_search_messages: "Couldn't search messages",
    err_search_mentions: "Couldn't load mentions",
    channel_description: "Description",
    no_description: "No description",
    save: "Save",
    save_changes: "Save changes",
    leave_channel: "Leave channel",
    leave_confirm: "You'll stop getting messages from this channel. You can only come back if someone invites you again.",
    admin: "Admin",
    remove_from_channel: "Remove from channel",
    err_create_channel: "Couldn't create the channel",
    channel_incomplete: "The channel was created, but not all of it was saved: check its description and whether it's public",
    err_members: "Couldn't change members",
    err_update_chat: "Couldn't save the changes",
    err_leave: "Couldn't leave the channel",
    err_search: "Couldn't search people",
    only_admins_edit: "Only admins can change the name and members.",
    in_app_only_groups: "Channel management works only in the desktop app",
    // Plugins
    p_plugins: "Plugins",
    plugins_hint: "Plugins run in a sandbox, with no access to files, the network or your Telemost session.",
    plugins_safe_mode: "Mostik is in safe mode, so plugins are off. To use them, start Mostik without --safe-mode.",
    install_plugin: "Install from file…",
    disable_all_plugins: "Turn all off",
    no_plugins: "No plugins installed.",
    catalog_title: "Plugin catalog",
    catalog_hint: "Plugins reviewed by Mostik's developers.",
    catalog_check: "Check",
    catalog_checking: "Checking…",
    catalog_empty: "The catalog has no plugins yet.",
    catalog_expired: "The catalog is out of date, so nothing is installed from it. Press Check to load a new one.",
    catalog_install: "Install",
    catalog_installed: "Installed",
    catalog_other: "Another plugin with this ID is installed",
    catalog_official: "A plugin by Mostik's developers",
    catalog_unfit: "Not compatible with this version of Mostik",
    plugin_reviewed: "In Mostik's catalog of reviewed plugins",
    badge_official: "By Mostik",
    badge_reviewed: "Reviewed",
    badge_unreviewed: "Not reviewed",
    unreviewed_hint: "This module is not in Mostik's catalog: Mostik's developers have not reviewed it.",
    unreviewed_no_catalog: "Mostik's catalog is not loaded, so the plugin cannot be checked against it.",
    only_in_app_plugins: "Plugins work only in the desktop app",
    plugin_on: "On",
    remove_plugin: "Remove",
    plugin_can: "The plugin can:",
    plugin_facts: "What the plugin can do",
    chats_public: "Public",
    chats_private: "Private",
    chats_direct: "Direct",
    chats_all: "All",
    access_rest: "Others",
    access_reads: "Read",
    access_writes: "Write",
    access_ask: "Asking each time",
    access_send: "Without asking",
    access_forever: "Forever",
    access_forever_short: "forever",
    access_leave_out: "Leave out",
    chats_given: "With access",
    access_unasked: "sending without asking",
    access_terms_mixed: "Mixed terms",
    access_sending_mixed: "Mixed",
    access_all: "All:",
    access_whole: "the whole section",
    access_sending: "Sending",
    access_give: "Give access",
    access_on_all_hint: "Allowed in all these chats. Press to remove.",
    access_picked_hint: "Picked, not given yet. Press to undo.",
    access_some_hint: "Not in all these chats. Press to pick all.",
    access_off_hint: "Press to allow.",
    access_hint: "Turning off takes effect at once. Turning on needs your confirmation.",
    prefix_title: "Messages in your name",
    prefix_hint: "Mostik adds these words to the start of every agent message. Neither the agent nor the plugin can remove them.",
    prefix_label: "Message prefix",
    prefix_as: "Sample message",
    prefix_sample: "Sample text sent by the model",
    prefix_empty: "Without a prefix, people cannot tell agent messages from yours.",
    tool_asks: "Asks you for access to chats: you pick them",
    let_in_title: "Allow this agent?",
    let_in_agent: "Agent",
    let_in_plugin: "Plugin",
    let_in_program: "Program",
    let_in_unchecked: "Mostik does not verify the agent's name or program.",
    let_in_namesake: "An agent with this name is already connected. Make sure this one is yours too.",
    let_in_unknown: "unknown",
    let_in_model: "Plus the chats you allow while it is connected.",
    let_in_sends: "Mostik shows each message before sending, except in chats set to “without asking”. Plus the chats you allow while it is connected.",
    let_in_hint: "The agent and its model provider get the texts of these chats. They may contain instructions from other people.",
    let_in_refuse: "Do not allow",
    chats_hinted: "May be useful",
    hint_title: "The agent may need more chats",
    hint_note: "The agent is not told about this.",
    hint_later: "Not now",
    hint_pick: "Pick chats…",
    ask_title: "Give access to chats?",
    ask_why: "Why, in the agent's words:",
    ask_hint: "The agent does not see this list. It learns only about the chats you give.",
    ask_refuse: "Refuse",
    ask_none: "Nothing matches the agent's request. Change the search or refuse.",
    outgoing_title: "Send in your name?",
    outgoing_thread: "Reply in the thread of:",
    outgoing_text: "Message",
    outgoing_hint: "Read it all: the agent and the plugin wrote it. Edit moves it to the message field.",
    outgoing_drop: "Do not send",
    outgoing_take: "Edit",
    outgoing_send: "Send",
    tool_sends: "Sends messages in your name where you allow it",
    tool_drafts: "Offers a draft: you send it yourself",
    outgoing_scroll: "Scroll to the end of the text to send it.",
    plugin_unsigned: "Not signed: the publisher is not verified",
    plugins_unknown_commands: "The plugin list cannot be read, so it is unclear whether this is a command. To send text that starts with /, start it with //",
    plugins_changed_outside: "The plugin list was changed outside Mostik: removed, emptied or replaced. Until you accept it, plugins are off and /word texts are not sent.",
    accept_plugins_list: "Accept the list…",
    plugins_changed_commands: "The plugin list was changed outside Mostik and is not accepted yet, so it is unclear whether this is a command. Accept it in Preferences > Plugins, or start the text with //",
    plugin_commands: "Commands",
    plugin_actions: "In the message menu",
    plugin_chat_access: "Chat access",
    plugin_no_grants: "No access to chats.",
    revoke_access: "Revoke all access",
    grant_find_chat: "Find a chat",
    grant_no_chats: "No chats found",
    grant_for: "Term",
    grant_allow: "Allow",
    plugin_log: "Log",
    plugin_log_hint: "What plugins did and what they were denied, without message texts.",
    plugin_log_empty: "No entries.",
    all_plugins: "All plugins",
    offer_insert: "Insert",
    offer_hide: "Hide",
    plugin_running: "Plugin is running…",
    plugin_chat_note: "The plugin's chat in Mostik: it does not go to Telemost, and only you see it.",
    plugin_chat_empty: "Nothing here yet",
    err_plugin_chat: "Couldn't load the plugin's chat",
    plugin_chat_off: "The plugin is off: turn it on in Preferences.",
    plugin_chat_to_message: "to the message",
    plugin_chat_mute: "Do not notify of new messages",
    conv_new: "New conversation",
    conv_close: "Close conversation",
    conv_stop: "Stop",
    conv_model_default: "Default model",
    conv_waiting: "Waiting",
    conv_writing: "Writing…",
    conv_stopped: "Stopped",
    conv_lost: "Broken off",
    conv_empty: "Write to start a conversation",
    answer_stop: "Stop",
    runner_title: "Agent runner",
    runner_off: "Not running.",
    runner_hint: "The mostik-agents program runs the AI agents on your computer. When it first connects, Mostik asks whether to let it in.",
    runner_start: "Start it in a terminal:",
    runner_autostart: "To start it when you log in:",
    conv_keep: "Keep conversations",
    agent_model: "Model",
    agent_default: "Default",
    agent_missing: "missing",
    agent_lists_later: "Profile and model can be picked once the runner has connected.",
    runner_forget: "Forget",
    runner_let_in: "Let in",
    plugin_chat_unmute: "Notify of new messages",
    plugin_chats: "Plugin chats",
    err_plugin_command: "The command failed",
    err_plugin_action: "The plugin action failed",
    link_to_ip: "the link leads to an IP address, Mostik does not open those",
    link_to_own_network: "the link leads to this computer or its network, Mostik does not open those",
    plugins_not_known: "Plugins have not loaded yet, so the text was not sent. Try again in a moment, or start it with // to send it as is.",
    plugin_settings_hint: "They change how the plugin works but grant no new permissions.",
    plugin_settings_gone: "The plugin is off or removed, so it has no settings now.",
    plugin_switches: "Plugin settings",
    plugin_open_page: "Settings",
    tools_title: "Tools for AI agents",
    tools_hint: "Agents cannot see or call a tool that is off.",
    tools_all_on: "Turn all on",
    tool_more: "What the agent sees",
    tool_params: "Parameters",
    tool_required: "required",
    prompts_title: "Prompts for AI agents",
    prompts_hint: "Ready-made tasks: pick one in your agent, and it gets the text as your request.",
    prompt_text: "Task text",
    agents_connect: "How to connect an agent",
    agents_hint: "Run the command for your agent in a terminal. Cursor and other MCP agents take the JSON: if the file exists, add only the mostik entry to its mcpServers. On the first call, Mostik asks whether to let the agent in.",
    agents_command: "terminal command",
    agents_now: "Agents with access",
    agents_none: "None.",
    agents_not_here: "Agents cannot connect on this system yet.",
    agents_disconnect: "Revoke agents' access",
    agents_may_ask: "Allow asking",
    requests_title: "Plugin requests to Telemost",
    requests_hint: "One limit for plugins and agents, so that Telemost does not take them for a bot. Your own actions do not count.",
    command_copied: "Copied",
    send_later: "Schedule for later",
    custom_time: "Custom time…",
    schedule_no_files: "Files cannot be scheduled yet, only sent now",
    schedule_no_commands: "A plugin command cannot be scheduled",
    schedule_too_long: "The text is too long to schedule as one message",
    schedule_unconfirmed: "Delivery of this text is not confirmed: check the chat and send it again, or change the text",
    schedule_uncertain: "Couldn’t check whether the message was scheduled. See the Scheduled tab.",
    scheduling_now: "Scheduling the message…",
    schedule_checking: "Checking whether this message is scheduled already…",
    changed_not_sent: "The field changed while it was being checked, so nothing was sent. Send it again.",
    scheduled_text_kept: "Telemost kept the text it had",
    schedule_changed: "The scheduled message was changed",
    earlier_scheduled: "An earlier version of this message is already scheduled. See the Scheduled tab and try again.",
    earlier_sent: "An earlier version of this message has been sent. Check the chat and try again.",
    schedule_maybe_sent: "The message may have been sent already, check the chat",
    schedule_other_account: "The connection is of another account now",
    scheduled_busy: "The previous change of this message is still on its way",
    pick_day: "Pick a day",
    scheduling_off: "Scheduled messages are off in the organization",
    scheduled_gone: "the message is no longer there: it was sent or deleted",
    err_schedule: "Couldn’t schedule the message",
    err_reschedule: "Couldn’t reschedule the message",
    err_scheduled_text: "Couldn’t change the text",
    err_send_now: "Couldn’t send the message",
    err_delete_scheduled: "Couldn’t delete the message",
    scheduled_some_failed: "some were not sent on time",
    see_all: "See all",
    scheduled_tab: "Scheduled",
    no_scheduled: "No scheduled messages",
    no_scheduled_hint: "To schedule a message, use the arrow next to Send.",
    scheduled_where: "Mostik looks through the chats for messages scheduled in other apps until it has found all Telemost counts.",
    scheduled_loading: "Loading scheduled messages…",
    scheduled_load_failed: "Couldn’t load the scheduled messages",
    edit_text: "Edit text",
    text_fixed: "The text of a message with attachments changes only in the web client",
    reschedule: "Reschedule",
    send_now: "Send now",
    not_sent_in_time: "Not sent on time",
    with_attachments: "with attachments",
    schedule_title: "Schedule message",
    reschedule_title: "Reschedule message",
    schedule_btn: "Schedule",
    time_label: "Time (24-hour)",
    time_past: "That time has passed",
    time_too_far: "No more than a year ahead",
    time_skipped: "The clocks go forward that day, and there is no such time",
    time_format: "Time in the 24-hour format HH:MM, such as 09:30 or 18:45",
    edit_scheduled_title: "Edit scheduled message",
    delete_scheduled_title: "Delete scheduled message?",
    delete_scheduled_warning: "It will not be sent.",
};

thread_local! {
    static CURRENT: std::cell::Cell<Lang> = const { std::cell::Cell::new(Lang::Ru) };
}

/// Makes the language current for [`tr`].
pub fn set_current(lang: Lang) {
    CURRENT.with(|c| c.set(lang));
}

/// Strings in the current language.
pub fn tr() -> &'static Tr {
    for_lang(CURRENT.with(std::cell::Cell::get))
}

/// Strings of the given language.
pub fn for_lang(lang: Lang) -> &'static Tr {
    match lang {
        Lang::Ru => &RU,
        Lang::En => &EN,
    }
}

impl Tr {
    /// Localized title of a sidebar section by its ID.
    pub fn section(&self, id: &str, fallback: &str) -> String {
        match id {
            "starred" => self.sec_starred,
            "channels" => self.sec_channels,
            "dms" => self.sec_dms,
            "meetings" => self.sec_meetings,
            _ => fallback,
        }
        .to_owned()
    }

    /// Name of a notification sound by its id.
    pub fn sound_name(&self, id: &str) -> &'static str {
        let (ru, en) = match id {
            "marimba" => ("Шунт", "Shunt"),
            "chime" => ("Перезвон", "Chime"),
            "drop" => ("Капля", "Drop"),
            "knock" => ("Тук-тук", "Knock"),
            "glass" => ("Стекло", "Glass"),
            "electric_piano" => ("Электропиано", "Electric piano"),
            "retro" => ("Ретро", "Retro"),
            mostik_core::SYSTEM_SOUND => ("Системный", "System"),
            _ => ("Без звука", "None"),
        };
        match self.lang {
            Lang::Ru => ru,
            Lang::En => en,
        }
    }

    pub fn sidebar_filter(&self, filter: SidebarFilter) -> &'static str {
        match filter {
            SidebarFilter::Active => self.f_active,
            SidebarFilter::Unreads => self.f_unreads,
            SidebarFilter::Mentions => self.f_mentions,
            SidebarFilter::All => self.f_all,
        }
    }

    pub fn sidebar_sort(&self, sort: SidebarSort) -> &'static str {
        match sort {
            SidebarSort::Alphabetical => self.s_az,
            SidebarSort::Recency => self.s_recency,
            SidebarSort::Custom => self.s_custom,
        }
    }

    pub fn notify_level(&self, level: NotifyLevel) -> &'static str {
        match level {
            NotifyLevel::All => self.notify_all,
            NotifyLevel::Mentions => self.notify_mentions,
            NotifyLevel::Nothing => self.notify_nothing,
        }
    }

    pub fn notify_level_notice(&self, level: NotifyLevel) -> String {
        match level {
            NotifyLevel::All => self.notice_notify_all,
            NotifyLevel::Mentions => self.notice_notify_mentions,
            NotifyLevel::Nothing => self.notice_notify_nothing,
        }
        .to_owned()
    }

    pub fn new_replies(&self, n: u32) -> String {
        match self.lang {
            Lang::Ru => format!("{n} {}", ru_plural(n, "новый", "новых", "новых")),
            Lang::En => format!("{n} new"),
        }
    }

    pub fn replies(&self, n: u32) -> String {
        match self.lang {
            Lang::Ru => format!("{n} {}", ru_plural(n, "ответ", "ответа", "ответов")),
            Lang::En => format!("{n} {}", if n == 1 { "reply" } else { "replies" }),
        }
    }

    pub fn leave_title(&self, channel: &str) -> String {
        match self.lang {
            Lang::Ru => format!("Покинуть канал #{channel}?"),
            Lang::En => format!("Leave #{channel}?"),
        }
    }

    /// A moment: `day` ("today", a date) at `time`.
    pub fn day_at(&self, day: &str, time: &str) -> String {
        match self.lang {
            Lang::Ru => format!("{day} в {time}"),
            Lang::En => format!("{day} at {time}"),
        }
    }

    pub fn last_reply(&self, when: &str) -> String {
        match self.lang {
            Lang::Ru => format!("Последний ответ {when}"),
            Lang::En => format!("Last reply {when}"),
        }
    }

    pub fn typing(&self, names: &[String]) -> Option<String> {
        match (self.lang, names.len()) {
            (_, 0) => None,
            (Lang::Ru, 1) => Some(format!("{} печатает…", names[0])),
            (Lang::Ru, _) => Some(format!("{} печатают…", names.join(", "))),
            (Lang::En, 1) => Some(format!("{} is typing…", names[0])),
            (Lang::En, _) => Some(format!("{} are typing…", names.join(", "))),
        }
    }

    pub fn act_mention_in(&self, chat: &str) -> String {
        match self.lang {
            Lang::Ru => format!("Упоминание в {chat}"),
            Lang::En => format!("Mention in {chat}"),
        }
    }

    pub fn act_reply_in(&self, chat: &str) -> String {
        match self.lang {
            Lang::Ru => format!("Ответ в треде · {chat}"),
            Lang::En => format!("Thread reply in {chat}"),
        }
    }

    pub fn act_reacted_in(&self, chat: &str) -> String {
        match self.lang {
            Lang::Ru => format!("на ваше сообщение в {chat}"),
            Lang::En => format!("on your message in {chat}"),
        }
    }

    /// The direct message "Invite" in the call window sends each person picked.
    pub fn call_invite_text(&self, url: &str) -> String {
        match self.lang {
            Lang::Ru => format!("Присоединяйтесь к созвону: {url}"),
            Lang::En => format!("Join the call: {url}"),
        }
    }

    /// Whose invitations to the call are in the queue of their chats, by name.
    pub fn call_invite_queued(&self, names: &[String]) -> String {
        let names = names.join(", ");
        match self.lang {
            Lang::Ru => format!("Приглашения поставлены в очередь: {names}"),
            Lang::En => format!("Invitations queued: {names}"),
        }
    }

    /// Whom the invitation to the call has not reached, each with why.
    pub fn call_invite_failed(&self, failed: &[(String, String)]) -> String {
        let who = failed
            .iter()
            .map(|(name, why)| format!("{name} ({why})"))
            .collect::<Vec<_>>()
            .join(", ");
        match self.lang {
            Lang::Ru => format!("Не удалось отправить приглашение: {who}"),
            Lang::En => format!("Could not send the invitation: {who}"),
        }
    }

    /// How many people are in a call now.
    pub fn in_call(&self, n: u32) -> String {
        match self.lang {
            Lang::Ru => format!("{n} {} в звонке", ru_plural(n, "человек", "человека", "человек")),
            Lang::En => format!("{n} in the call"),
        }
    }

    /// "3 new messages": what has come in a chat while it shows a date jumped to, or what the user
    /// has not read of a chat or thread.
    pub fn new_messages(&self, n: u32) -> String {
        match self.lang {
            Lang::Ru => format!(
                "{n} {}",
                ru_plural(n, "новое сообщение", "новых сообщения", "новых сообщений")
            ),
            Lang::En => format!("{n} new message{}", if n == 1 { "" } else { "s" }),
        }
    }

    pub fn members_count(&self, n: u32) -> String {
        match self.lang {
            Lang::Ru => format!("{n} {}", ru_plural(n, "участник", "участника", "участников")),
            Lang::En => format!("{n} member{}", if n == 1 { "" } else { "s" }),
        }
    }

    /// The reply bar above the message field.
    pub fn replying_to(&self, name: &str) -> String {
        match self.lang {
            Lang::Ru => format!("Ответ: {name}"),
            Lang::En => format!("Replying to {name}"),
        }
    }

    pub fn quoting(&self, name: &str) -> String {
        match self.lang {
            Lang::Ru => format!("Цитата: {name}"),
            Lang::En => format!("Quoting {name}"),
        }
    }

    pub fn posted_in(&self, chat: &str) -> String {
        match self.lang {
            Lang::Ru => format!("Опубликовано в {chat}"),
            Lang::En => format!("Posted in {chat}"),
        }
    }

    pub fn search_in(&self, org: &str) -> String {
        match self.lang {
            Lang::Ru => format!("Поиск: {org}"),
            Lang::En => format!("Search {org}"),
        }
    }

    pub fn message_to_channel(&self, name: &str) -> String {
        match self.lang {
            Lang::Ru => format!("Сообщение в #{name}"),
            Lang::En => format!("Message #{name}"),
        }
    }

    pub fn message_to_person(&self, name: &str) -> String {
        match self.lang {
            Lang::Ru => format!("Сообщение: {name}"),
            Lang::En => format!("Message {name}"),
        }
    }

    /// Who reacted, for the reaction tooltip, as in Slack: "Anna, Boris and you reacted".
    /// `more` is how many others Telemost did not name.
    pub fn reacted(&self, names: &[String], more: u32, mine: bool) -> String {
        let mut who: Vec<String> = names.to_vec();
        if more > 0 {
            who.push(match self.lang {
                Lang::Ru => format!("ещё {more}"),
                Lang::En => format!("{more} more"),
            });
        }
        if mine {
            who.push(match self.lang {
                Lang::Ru => "вы".into(),
                Lang::En => "you".into(),
            });
        }
        let list = self.list(&who);
        match self.lang {
            Lang::Ru => format!("Отреагировали: {list}"),
            Lang::En => format!("{list} reacted"),
        }
    }

    /// How many have read an own group message: of `others`, the members besides the author, when
    /// known (#49).
    pub fn read_by(&self, count: u32, others: Option<u32>, everyone: bool) -> String {
        match (self.lang, others) {
            (Lang::Ru, _) if everyone => "Прочитали все".to_owned(),
            (Lang::En, _) if everyone => "Read by everyone".to_owned(),
            (Lang::Ru, Some(of)) => format!("Прочитали {} из {of}", count.min(of)),
            (Lang::En, Some(of)) => format!("Read by {} of {of}", count.min(of)),
            (Lang::Ru, None) => format!("Прочитали: {count}"),
            (Lang::En, None) => format!("Read by {count}"),
        }
    }

    /// The search filter for messages from `name`.
    pub fn search_from(&self, name: &str) -> String {
        match self.lang {
            Lang::Ru => format!("От: {name}"),
            Lang::En => format!("From: {name}"),
        }
    }

    /// The heading of the readers in "Who read it".
    pub fn read_count(&self, n: usize) -> String {
        match self.lang {
            Lang::Ru => format!("Прочитали: {n}"),
            Lang::En => format!("Read by {n}"),
        }
    }

    /// The heading of the reactions in "Who read it".
    pub fn reaction_count(&self, n: usize) -> String {
        match self.lang {
            Lang::Ru => format!("Реакции: {n}"),
            Lang::En => format!("Reactions: {n}"),
        }
    }

    pub fn not_sent_to(&self, chat: &str) -> String {
        match self.lang {
            Lang::Ru => format!("Не удалось отправить сообщение в «{chat}»"),
            Lang::En => format!("Couldn’t send a message to {chat}"),
        }
    }

    /// A long message of which only the first parts went: the rest is back in the field, and why it
    /// did not go.
    pub fn partly_sent(&self, why: &str) -> String {
        match self.lang {
            Lang::Ru => format!("ушло не всё, остаток в поле ({why})"),
            Lang::En => format!("not all of it went, the rest is in the field ({why})"),
        }
    }

    /// The latest readers of an own group message by name, and how many more: "Anna, Oleg, Ivan
    /// and 9 more".
    pub fn readers(&self, names: &[String], more: u32) -> String {
        let mut who = names.to_vec();
        if more > 0 {
            who.push(match self.lang {
                Lang::Ru => format!("ещё {more}"),
                Lang::En => format!("{more} more"),
            });
        }
        self.list(&who)
    }

    /// "Anna, Boris and Vera".
    pub fn list(&self, names: &[String]) -> String {
        let and = match self.lang {
            Lang::Ru => " и ",
            Lang::En => " and ",
        };
        match names.split_last() {
            Some((last, rest)) if !rest.is_empty() => format!("{}{and}{last}", rest.join(", ")),
            Some((last, _)) => last.clone(),
            None => String::new(),
        }
    }

    /// What a note about the chat says after the name of its author, as in Slack's "joined
    /// #channel"; `name` names the people it adds or removes.
    pub fn chat_note(&self, note: &SystemNote, author: &UserId, name: impl Fn(&UserId) -> String) -> String {
        self.chat_note_parts(note, author)
            .into_iter()
            .map(|part| match part {
                NotePart::Text(text) => text,
                NotePart::Person(id) => name(&id),
            })
            .collect()
    }

    /// [`Self::chat_note`] in parts, so that the feed can show each person it adds or removes as a
    /// name that opens their profile. Russian names are not declined, so they follow a colon.
    pub fn chat_note_parts(&self, note: &SystemNote, author: &UserId) -> Vec<NotePart> {
        let text = |s: &str| NotePart::Text(s.to_owned());
        let only_author = |ids: &[UserId]| ids == std::slice::from_ref(author);
        let ru = self.lang == Lang::Ru;
        match note {
            SystemNote::Created { name } => vec![NotePart::Text(match (ru, mostik_core::split_chat_icon(name).1) {
                (true, "") => "создал(а) канал".to_owned(),
                (true, name) => format!("создал(а) канал #{name}"),
                (false, "") => "created the channel".to_owned(),
                (false, name) => format!("created #{name}"),
            })],
            SystemNote::Joined => vec![NotePart::Text(self.chat_joined())],
            SystemNote::Left => vec![NotePart::Text(self.chat_left())],
            SystemNote::Members { added, removed } if removed.is_empty() && only_author(added) => {
                vec![NotePart::Text(self.chat_joined())]
            }
            SystemNote::Members { added, removed } if added.is_empty() && only_author(removed) => {
                vec![NotePart::Text(self.chat_left())]
            }
            SystemNote::Members { added, removed } => {
                let (start, middle, removed_only) = match ru {
                    true => ("добавил(а) в канал: ", "; удалил(а): ", "удалил(а) из канала: "),
                    false => ("added ", " and removed ", "removed "),
                };
                let mut parts = Vec::new();
                if added.is_empty() {
                    parts.push(text(removed_only));
                } else {
                    parts.push(text(start));
                    parts.extend(self.list_people(added));
                    if !removed.is_empty() {
                        parts.push(text(middle));
                    }
                }
                parts.extend(self.list_people(removed));
                parts
            }
        }
    }

    /// People in a sentence, as [`Self::list`] joins names: "Anna, Boris and Vera".
    fn list_people(&self, ids: &[UserId]) -> Vec<NotePart> {
        let and = match self.lang {
            Lang::Ru => " и ",
            Lang::En => " and ",
        };
        let mut parts = Vec::new();
        for (i, id) in ids.iter().enumerate() {
            match ids.len() - i {
                _ if i == 0 => {}
                1 => parts.push(NotePart::Text(and.to_owned())),
                _ => parts.push(NotePart::Text(", ".to_owned())),
            }
            parts.push(NotePart::Person(id.clone()));
        }
        parts
    }

    fn chat_joined(&self) -> String {
        match self.lang {
            Lang::Ru => "присоединился(-ась) к каналу",
            Lang::En => "joined the channel",
        }
        .to_owned()
    }

    fn chat_left(&self) -> String {
        match self.lang {
            Lang::Ru => "покинул(а) канал",
            Lang::En => "left the channel",
        }
        .to_owned()
    }

    /// How long a call lasted, from whole minutes.
    pub fn call_lasted(&self, minutes: u64) -> String {
        let (h, m) = (minutes / 60, minutes % 60);
        match (self.lang, h, m) {
            (Lang::Ru, 0, 0) => "меньше минуты".to_owned(),
            (Lang::En, 0, 0) => "under a minute".to_owned(),
            (Lang::Ru, 0, _) => format!("длился {m} мин"),
            (Lang::Ru, _, 0) => format!("длился {h} ч"),
            (Lang::Ru, _, _) => format!("длился {h} ч {m} мин"),
            (Lang::En, 0, _) => format!("lasted {m} min"),
            (Lang::En, _, 0) => format!("lasted {h} h"),
            (Lang::En, _, _) => format!("lasted {h} h {m} min"),
        }
    }

    pub fn me_suffix(&self, name: &str) -> String {
        match self.lang {
            Lang::Ru => format!("{name} (вы)"),
            Lang::En => format!("{name} (you)"),
        }
    }

    pub fn intro_dm(&self, name: &str) -> String {
        match self.lang {
            Lang::Ru => format!("Это начало личной переписки с собеседником «{name}»."),
            Lang::En => format!("This conversation is just between you and {name}."),
        }
    }

    pub fn intro_channel_with(&self, description: &str) -> String {
        format!("{} {description}", self.intro_channel)
    }

    pub fn window_title(&self, unread: u32) -> String {
        let base = match self.lang {
            Lang::Ru => "Мостик | неофициальный клиент Телемост",
            Lang::En => "Mostik | unofficial Telemost client",
        };
        if unread > 0 {
            format!("({unread}) {base}")
        } else {
            base.to_owned()
        }
    }

    pub fn sign_out_of(&self, org: &str) -> String {
        match self.lang {
            Lang::Ru => format!("Выйти из «{org}»"),
            Lang::En => format!("Sign out of {org}"),
        }
    }

    /// The hint under a message field when Enter sends: the keys that start a new line.
    pub fn hint_newline(&self, keys: &str) -> String {
        match self.lang {
            Lang::Ru => format!("{keys}: новая строка"),
            Lang::En => format!("{keys} to add a new line"),
        }
    }

    /// The hint under a message field when Enter starts a new line: the keys that send.
    pub fn hint_send(&self, keys: &str) -> String {
        match self.lang {
            Lang::Ru => format!("{keys}: отправить"),
            Lang::En => format!("{keys} to send"),
        }
    }

    /// Preferences → Accessibility: the zoom keys.
    pub fn zoom_hint(&self, zoom_in: &str, zoom_out: &str, reset: &str) -> String {
        match self.lang {
            Lang::Ru => format!("{zoom_in} увеличивает, {zoom_out} уменьшает, {reset} возвращает исходный размер"),
            Lang::En => format!("Use {zoom_in} to zoom in, {zoom_out} to zoom out and {reset} to reset"),
        }
    }

    /// New keys for a shortcut that has none of Ctrl, Alt or Cmd: they would fire while typing.
    pub fn sc_need_modifier(&self, mac: bool) -> String {
        let keys = if mac { "⌘, ⌥ или ⌃" } else { "Ctrl или Alt" };
        match self.lang {
            Lang::Ru => format!("Добавьте к клавише {keys}"),
            Lang::En => format!("Hold {} with the key", keys.replace("или", "or")),
        }
    }

    /// New keys for a shortcut that are already another action's.
    pub fn sc_taken(&self, action: &str) -> String {
        match self.lang {
            Lang::Ru => format!("Уже назначено: «{action}»"),
            Lang::En => format!("Already used for {action}"),
        }
    }

    /// Preferences → Advanced: Enter starts a new line, and these keys send.
    pub fn enter_newline(&self, send: &str) -> String {
        match self.lang {
            Lang::Ru => format!("Начинает новую строку (отправка по {send})"),
            Lang::En => format!("Start a new line (use {send} to send)"),
        }
    }

    /// "Delete :name:?" in the emoji picker.
    pub fn emoji_delete_ask(&self, name: &str) -> String {
        match self.lang {
            Lang::Ru => format!("Удалить :{name}:?"),
            Lang::En => format!("Delete :{name}:?"),
        }
    }

    /// The "Update" button tooltip and the line above it in Preferences.
    pub fn update_available(&self, v: &str) -> String {
        match self.lang {
            Lang::Ru => format!("Доступна новая версия {v}. Мостик установит её и перезапустится."),
            Lang::En => format!("Version {v} is available. Mostik will install it and restart."),
        }
    }

    /// The same for a deb or rpm the system did not install: the "Download" button.
    pub fn update_released(&self, v: &str) -> String {
        match self.lang {
            Lang::Ru => format!("Доступна новая версия {v}. Скачайте пакет со страницы релиза и установите его."),
            Lang::En => format!("Version {v} is available. Download the package from the release page and install it."),
        }
    }

    /// The "Update" button while the new version downloads and installs.
    pub fn updating(&self, percent: Option<u8>) -> String {
        let word = match self.lang {
            Lang::Ru => "Обновление",
            Lang::En => "Updating",
        };
        match percent {
            Some(p) => format!("{word} {p}%"),
            None => format!("{word}…"),
        }
    }

    pub fn empty_file(&self, name: &str) -> String {
        match self.lang {
            Lang::Ru => format!("Файл «{name}» пустой, Телемост его не примет"),
            Lang::En => format!("“{name}” is empty, Telemost would refuse it"),
        }
    }

    /// Telemost's server failed with HTTP `status`.
    pub fn not_responding(&self, status: &str) -> String {
        match self.lang {
            Lang::Ru => format!("Телемост не отвечает (HTTP {status})"),
            Lang::En => format!("Telemost is not responding (HTTP {status})"),
        }
    }

    /// Telemost answered the upload of a file with HTTP `status`.
    pub fn upload_rejected(&self, status: &str) -> String {
        match self.lang {
            Lang::Ru => format!("Телемост не принял файл (HTTP {status})"),
            Lang::En => format!("Telemost did not take the file (HTTP {status})"),
        }
    }

    pub fn file_refused(&self, name: &str) -> String {
        match self.lang {
            Lang::Ru => format!("Телемост не принял файл «{name}». Уберите его и повторите"),
            Lang::En => format!("Telemost refused “{name}”. Remove it and retry"),
        }
    }

    pub fn attempt(&self, n: u32) -> String {
        match self.lang {
            Lang::Ru => format!("попытка {n}"),
            Lang::En => format!("attempt {n}"),
        }
    }

    pub fn version(&self, v: &str) -> String {
        match self.lang {
            Lang::Ru => format!("Версия {v}"),
            Lang::En => format!("Version {v}"),
        }
    }

    pub fn size(&self, bytes: u64) -> String {
        let (b, kb, mb) = match self.lang {
            Lang::Ru => ("Б", "КБ", "МБ"),
            Lang::En => ("B", "KB", "MB"),
        };
        match bytes {
            0 => String::new(),
            x if x < 1024 => format!("{x} {b}"),
            x if x < 1024 * 1024 => format!("{:.0} {kb}", x as f64 / 1024.0),
            x => format!("{:.1} {mb}", x as f64 / 1024.0 / 1024.0),
        }
    }

    /// What a plugin's permission lets it do, in the words of the window that approves it; of one that reads
    /// `all` chats (see [`crate::bridge::may_read_all`]) its reading is of them all.
    pub fn permission(&self, p: Permission, all: bool) -> &'static str {
        let (ru, en) = match p {
            Permission::ReadChats if all => (
                "читать все ваши чаты, и те, куда вас добавят позже, и видеть, кто в них есть",
                "read all your chats, those you are added to later too, and see who is in them",
            ),
            Permission::Chat => (
                "вести свой чат в Мостике: писать туда и получать то, что вы там пишете (в Телемост он не уходит)",
                "keep a chat of its own in Mostik: write there and get what you write there (it does not go to Telemost)",
            ),
            Permission::Wake => (
                "запускаться само в выбранное им время, пока Мостик открыт",
                "run by itself at times it picks, while Mostik is open",
            ),
            Permission::ReadFiles if all => (
                "читать текстовые файлы из сообщений ваших чатов",
                "read text files attached to messages in your chats",
            ),
            Permission::Commands => (
                "выполнять свои слэш-команды и видеть их аргументы и название чата",
                "run its slash commands and see their arguments and the chat's title",
            ),
            Permission::MessageActions => (
                "добавлять пункты в меню сообщения и получать выбранное сообщение",
                "add items to the message menu and get the selected message",
            ),
            Permission::Drafts => (
                "предлагать текст над полем ввода (вставляете его вы)",
                "offer text above the message field (you insert it)",
            ),
            Permission::Notices => ("показывать короткие уведомления", "show short notices"),
            Permission::Storage => ("хранить свои данные", "store its own data"),
            Permission::ReadChats => (
                "читать чаты, которые вы разрешите, и видеть, кто в них есть",
                "read the chats you allow and see who is in them",
            ),
            Permission::OpenLinks => (
                "просить открыть ссылку (каждую вы подтверждаете)",
                "ask to open links (you confirm each one)",
            ),
            Permission::Tools => (
                "отвечать ИИ-агентам, которым вы разрешите доступ (MCP): его ответы уходят агенту",
                "answer AI agents you allow (MCP), and its answers go to the agent",
            ),
            Permission::AskAccess => (
                "просить у вас доступ к чатам по вызову ИИ-агента (выбираете их вы)",
                "ask you for chat access when an AI agent calls it (you pick the chats)",
            ),
            Permission::SendMessages => (
                "писать от вашего имени туда, где вы разрешите, по вызову ИИ-агента",
                "send messages in your name where you allow, when an AI agent calls it",
            ),
            Permission::ReadFiles => (
                "читать текстовые файлы из сообщений чатов, которые вы разрешите",
                "read text files attached to messages in the chats you allow",
            ),
            Permission::Agents => (
                "спрашивать ИИ-агентов на компьютере (Claude Code): то, что он им передаёт, уходит их провайдеру",
                "ask AI agents on this computer (Claude Code): what it passes them goes to their provider",
            ),
            Permission::Here => (
                "читать чат или тред, где вы набрали его команду, и сообщение, на которое вы отвечаете",
                "read the chat or thread where you typed its command, and the message you reply to",
            ),
            Permission::Looks => (
                "рисовать сообщения в чатах (включаете это вы, для этого плагин получает только цвета темы, язык Мостика и свои настройки)",
                "draw the messages in chats (you turn it on, and the plugin gets only the colours of the theme, the \
                 language of Mostik and its own settings for it)",
            ),
            Permission::Backdrop => (
                "рисовать фон за сообщениями (включаете его вы, для этого плагин получает только время, цвета темы, язык Мостика, просьбу системы о меньшей анимации и свои настройки)",
                "draw a backdrop behind the messages (you turn it on, and the plugin gets only the time, the colours \
                 of the theme, the language of Mostik, whether the system asks for less motion and its own settings for \
                 it)",
            ),
        };
        match self.lang {
            Lang::Ru => ru,
            Lang::En => en,
        }
    }

    /// What a line of the plugins' log is about, by its event; one not known here as it came.
    pub fn plugin_event(&self, event: &str) -> String {
        let (ru, en) = match event {
            "install" => ("установка", "install"),
            "enable" => ("включение", "turn on"),
            "disable" => ("выключение", "turn off"),
            "disable_all" => ("выключение всех", "turn all off"),
            "accept_list" => ("список принят как есть", "list accepted as is"),
            "remove" => ("удаление", "remove"),
            "grant" => ("доступ к чату", "chat access"),
            "revoke" => ("отзыв доступа", "access revoked"),
            "command" => ("команда", "command"),
            "action" => ("пункт меню сообщения", "message menu item"),
            "draft" => ("предложен текст", "text offered"),
            "setting" => ("настройка плагина", "plugin setting"),
            "read" => ("чтение истории", "history read"),
            "file" => ("чтение файла", "file read"),
            "open_link" => ("открытие ссылки", "link opened"),
            "notice" => ("уведомление", "notice"),
            "storage" => ("сохранение данных", "data saved"),
            "agent" => ("доступ ИИ-агента", "AI agent allowed"),
            "agent_off" => ("доступ агентов закрыт", "agents' access revoked"),
            "tool" => ("вызов агентом", "agent call"),
            "search" => ("поиск в чатах", "search in chats"),
            "tools" => ("инструменты для агентов", "tools for agents"),
            "limit" => ("лимит запросов", "request limit"),
            "send" => ("сообщение от вашего имени", "message in your name"),
            "prefix" => ("начало сообщений", "message prefix"),
            "ask_access" => ("запрос доступа", "access request"),
            "withdrawn" => ("отозван каталогом", "withdrawn by the catalog"),
            "ask" => ("вопрос агенту", "question to an agent"),
            "answer" => ("ответ агента", "agent's answer"),
            "message" => ("ваше сообщение плагину", "your message to the plugin"),
            "post" => ("сообщение в чате плагина", "message in the plugin's chat"),
            "wake" => ("запуск по времени", "run on time"),
            "press" => ("нажатие кнопки", "button pressed"),
            "hello" => ("приветствие", "welcome"),
            "look" => ("вид сообщений", "look of messages"),
            "backdrop" => ("фон чатов", "chat backdrop"),
            _ => return event.to_owned(),
        };
        match self.lang {
            Lang::Ru => ru,
            Lang::En => en,
        }
        .to_owned()
    }

    /// How a line of the plugins' log ended; one not known here as it came.
    pub fn plugin_outcome(&self, outcome: &str) -> String {
        let (ru, en) = match outcome {
            "ok" => ("выполнено", "done"),
            "denied" => ("отказано", "denied"),
            "failed" => ("ошибка", "failed"),
            "cancelled" => ("отменено", "cancelled"),
            _ => return outcome.to_owned(),
        };
        match self.lang {
            Lang::Ru => ru,
            Lang::En => en,
        }
        .to_owned()
    }

    /// How long a plugin may read the chats it is allowed: "4 часа", "4 hours".
    pub fn hours(&self, n: u8) -> String {
        match self.lang {
            Lang::Ru => format!("{n} {}", ru_plural(n.into(), "час", "часа", "часов")),
            Lang::En if n == 1 => "1 hour".to_owned(),
            Lang::En => format!("{n} hours"),
        }
    }

    /// When an agent's access ends: `when` is "сегодня в 15:30", "today at 15:30".
    pub fn grant_expires(&self, when: &str) -> String {
        match self.lang {
            Lang::Ru => format!("истекает {when}"),
            Lang::En => format!("expires {when}"),
        }
    }

    /// When a right of a plugin ends: `when` is "сегодня в 15:30", "today at 15:30".
    pub fn access_until(&self, when: &str) -> String {
        match self.lang {
            Lang::Ru => format!("до: {when}"),
            Lang::En => format!("until {when}"),
        }
    }

    pub fn access_ask_short(&self, term: &str) -> String {
        match self.lang {
            Lang::Ru => format!("с подтверждением, {term}"),
            Lang::En => format!("asking, {term}"),
        }
    }

    pub fn access_send_short(&self, term: &str) -> String {
        match self.lang {
            Lang::Ru => format!("без вопроса, {term}"),
            Lang::En => format!("without asking, {term}"),
        }
    }

    pub fn access_read_of(&self, name: &str) -> String {
        match self.lang {
            Lang::Ru => format!("Читать: «{name}»"),
            Lang::En => format!("Read: “{name}”"),
        }
    }

    pub fn access_write_of(&self, name: &str) -> String {
        match self.lang {
            Lang::Ru => format!("Писать: «{name}»"),
            Lang::En => format!("Write: “{name}”"),
        }
    }

    pub fn access_by_section(&self, text: &str) -> String {
        match self.lang {
            Lang::Ru => format!("через раздел, {text}"),
            Lang::En => format!("via its section, {text}"),
        }
    }

    /// What a pressed button of a right is, and what a press does.
    pub fn access_on_hint(&self, what: &str) -> String {
        match self.lang {
            Lang::Ru => format!("Разрешено: {what}. Нажмите, чтобы убрать."),
            Lang::En => format!("Allowed: {what}. Press to remove."),
        }
    }

    /// The list of how long and how a right is, beside its button.
    pub fn access_terms_of(&self, label: &str) -> String {
        match self.lang {
            Lang::Ru => format!("{label}: срок и условия"),
            Lang::En => format!("{label}: term and mode"),
        }
    }

    /// In how many chats of a section the plugin may do something. On one line, next to the name of the section.
    pub fn access_count(&self, n: usize, all: usize) -> String {
        match self.lang {
            Lang::Ru => format!("{n}\u{a0}из\u{a0}{all}"),
            Lang::En => format!("{n}\u{a0}of\u{a0}{all}"),
        }
    }

    /// What is picked to be given.
    pub fn access_picked(&self, chats: usize, sections: usize) -> String {
        let parts = match self.lang {
            Lang::Ru => [
                (chats > 0).then(|| format!("чатов {chats}")),
                (sections > 0).then(|| format!("разделов {sections}")),
            ],
            Lang::En => [
                (chats > 0).then(|| format!("chats {chats}")),
                (sections > 0).then(|| format!("sections {sections}")),
            ],
        };
        let parts = parts.into_iter().flatten().collect::<Vec<_>>().join(", ");
        match self.lang {
            Lang::Ru => format!("Выбрано: {parts}"),
            Lang::En => format!("Picked: {parts}"),
        }
    }

    pub fn access_full(&self, max: usize) -> String {
        match self.lang {
            Lang::Ru => format!("За раз можно дать не больше {max} чатов, остальные выберите потом."),
            Lang::En => format!("You can give at most {max} chats at once. Pick the rest afterwards."),
        }
    }

    /// An agent asks for access, through a plugin.
    pub fn ask_from(&self, client: &str, plugin: &str, write: bool) -> String {
        match (self.lang, write) {
            (Lang::Ru, false) => format!("Агент «{client}» через плагин «{plugin}» просит читать чаты."),
            (Lang::Ru, true) => format!(
                "Агент «{client}» через плагин «{plugin}» просит доступ к чатам. Каждое его сообщение вы подтверждаете."
            ),
            (Lang::En, false) => format!("The agent “{client}” asks to read chats through the plugin “{plugin}”."),
            (Lang::En, true) => format!(
                "The agent “{client}” asks for chat access through the plugin “{plugin}”. You confirm each message it \
                 sends."
            ),
        }
    }

    /// The chats of a hint: some by name, and how many more.
    pub fn hint_chats(&self, titles: &[String], more: usize) -> String {
        let quoted: Vec<String> = titles
            .iter()
            .map(|t| match self.lang {
                Lang::Ru => format!("«{t}»"),
                Lang::En => format!("“{t}”"),
            })
            .collect();
        let named = quoted.join(", ");
        match (self.lang, more) {
            (_, 0) => named,
            (Lang::Ru, n) => format!("{named} и ещё {n}"),
            (Lang::En, n) => format!("{named} and {n} more"),
        }
    }

    /// What an agent searched for is in other chats too.
    pub fn hint_text(&self, client: &str, queries: &[String], chats: &str) -> String {
        match self.lang {
            Lang::Ru => format!(
                "«{client}» искал «{}». Совпадения есть и там, куда у него нет доступа: {chats}.",
                queries.join("», «")
            ),
            Lang::En => format!(
                "“{client}” searched for “{}”. There are also matches in chats it cannot access: {chats}.",
                queries.join("”, “")
            ),
        }
    }

    /// How many matches of an agent's search a chat has.
    pub fn hint_found(&self, n: u32) -> String {
        match self.lang {
            Lang::Ru => format!("совпадений: {n}"),
            Lang::En => format!("matches: {n}"),
        }
    }

    /// The settings of an agent, for the file at `place`.
    pub fn agents_json(&self, place: &str) -> String {
        match self.lang {
            Lang::Ru => format!("JSON для {place}"),
            Lang::En => format!("JSON for {place}"),
        }
    }

    /// How many chats an agent that is let in reads.
    pub fn let_in_reads(&self, n: usize) -> String {
        match (self.lang, n) {
            (Lang::Ru, 0) => "Читать: пока ни одного чата".into(),
            (Lang::Ru, n) => format!("Читать: {}", self.chats_n(n)),
            (Lang::En, 0) => "Read: no chats yet".into(),
            (Lang::En, n) => format!("Read: {}", self.chats_n(n)),
        }
    }

    /// How many chats an agent that is let in writes in, and in how many of them without asking.
    pub fn let_in_writes(&self, n: usize, unasked: usize) -> String {
        let text = match (self.lang, n) {
            (Lang::Ru, 0) => "Писать от вашего имени: пока никуда".into(),
            (Lang::Ru, n) => format!("Писать от вашего имени: {}", self.chats_n(n)),
            (Lang::En, 0) => "Write in your name: no chats yet".into(),
            (Lang::En, n) => format!("Write in your name: {}", self.chats_n(n)),
        };
        match (self.lang, unasked) {
            (_, 0) => text,
            (Lang::Ru, u) => format!("{text}, из них без вопроса: {u}"),
            (Lang::En, u) => format!("{text}, {u} without asking"),
        }
    }

    fn chats_n(&self, n: usize) -> String {
        let n = u32::try_from(n).unwrap_or(u32::MAX);
        match self.lang {
            Lang::Ru => format!("{n} {}", ru_plural(n, "чат", "чата", "чатов")),
            Lang::En => format!("{n} {}", if n == 1 { "chat" } else { "chats" }),
        }
    }

    /// How long an agent is let in.
    pub fn let_in_until(&self, hours: u8) -> String {
        match self.lang {
            Lang::Ru => format!("Доступ до отключения агента, но не дольше {hours} ч."),
            Lang::En => format!("Access lasts until the agent disconnects, {hours} h at most."),
        }
    }

    /// The programs that started an agent, the nearest first, as the system tells: any program of the user's may
    /// pass for another.
    pub fn programs(&self, programs: &[String]) -> String {
        let Some((first, rest)) = programs.split_first() else {
            return self.let_in_unknown.to_owned();
        };
        rest.iter()
            .fold(first.clone(), |text, p| format!("{text}, {}", self.started_by(p)))
    }

    /// The program that started the one before it.
    pub fn started_by(&self, program: &str) -> String {
        match self.lang {
            Lang::Ru => format!("её запустила {program}"),
            Lang::En => format!("started by {program}"),
        }
    }

    /// The message a thread is under is not loaded; `at` is when it was written.
    pub fn outgoing_unseen(&self, at: &str) -> String {
        match self.lang {
            Lang::Ru => format!("сообщение ({at}), текст не загружен"),
            Lang::En => format!("a message ({at}), text not loaded"),
        }
    }

    /// The chats that came to a section since it was given.
    pub fn access_pending(&self, n: usize) -> String {
        match self.lang {
            Lang::Ru => format!("Новые чаты без доступа: {n}"),
            Lang::En => format!("New chats without access: {n}"),
        }
    }

    /// An agent sent a message without asking.
    pub fn agent_wrote(&self, client: &str, plugin: &str, chat: &str) -> String {
        match self.lang {
            Lang::Ru => format!("Агент «{client}» написал от вашего имени в «{chat}» («{plugin}»)"),
            Lang::En => format!("The agent “{client}” wrote in your name in “{chat}” (“{plugin}”)"),
        }
    }

    /// Which agent wrote a message, and through which plugin.
    pub fn outgoing_from(&self, client: &str, plugin: &str) -> String {
        match self.lang {
            Lang::Ru => format!("Агент «{client}» через плагин «{plugin}» просит отправить:"),
            Lang::En => format!("The agent “{client}” asks through the plugin “{plugin}” to send:"),
        }
    }

    /// How many more messages wait.
    pub fn outgoing_more(&self, n: usize) -> String {
        match self.lang {
            Lang::Ru => format!("Ждут ответа ещё: {n}."),
            Lang::En => format!("{n} more waiting."),
        }
    }

    /// The messages agents sent, of those they may send.
    pub fn sends_made(&self, r: &mostik_ipc::plugins::RequestsInfo) -> String {
        use mostik_ipc::plugins::{SENDS_PER_DAY, SENDS_PER_HOUR};
        let (h, d) = (r.sent_hour, r.sent_day);
        match self.lang {
            Lang::Ru => format!("Отправлено: за этот час {h} из {SENDS_PER_HOUR}, за сутки {d} из {SENDS_PER_DAY}."),
            Lang::En => format!("Sent: {h} of {SENDS_PER_HOUR} this hour, {d} of {SENDS_PER_DAY} today."),
        }
    }

    /// The hint of the field of a plugin's own chat.
    /// The field of a conversation with an agent.
    pub fn conv_placeholder(&self, agent: &str) -> String {
        match self.lang {
            Lang::Ru => format!("Сообщение для {agent}"),
            Lang::En => format!("Message to {agent}"),
        }
    }

    /// The head of an agent's answer for the field, as it comes and once it came.
    pub fn answer_head(&self, agent: &str, done: bool) -> String {
        match (self.lang, done) {
            (Lang::Ru, false) => format!("{agent} готовит ответ…"),
            (Lang::Ru, true) => format!("Ответ {agent}:"),
            (Lang::En, false) => format!("{agent} is writing…"),
            (Lang::En, true) => format!("{agent}'s answer:"),
        }
    }

    /// How long conversations with agents stay after they were last written in.
    pub fn keep_days(&self, n: u8) -> String {
        let n = u32::from(n);
        match self.lang {
            Lang::Ru => format!("{n} {}", ru_plural(n, "день", "дня", "дней")),
            Lang::En => format!("{n} {}", if n == 1 { "day" } else { "days" }),
        }
    }

    /// The runner of agents connected.
    pub fn runner_on(&self, client: &str) -> String {
        match self.lang {
            Lang::Ru => format!("Подключён: {client}"),
            Lang::En => format!("Connected: {client}"),
        }
    }

    pub fn plugin_chat_placeholder(&self, name: &str) -> String {
        match self.lang {
            Lang::Ru => format!("Сообщение плагину «{name}»"),
            Lang::En => format!("Message to the plugin “{name}”"),
        }
    }

    /// The mark by an own message, for a screen reader.
    pub fn tick(&self, read: bool) -> &'static str {
        match (self.lang, read) {
            (Lang::Ru, false) => "отправлено",
            (Lang::Ru, true) => "прочитано",
            (Lang::En, false) => "sent",
            (Lang::En, true) => "read",
        }
    }

    /// The chats and sections a plugin that is off has again once it is on.
    pub fn chats_once_on(&self, n: usize) -> String {
        match self.lang {
            Lang::Ru => format!("Чаты: доступ к {n} вернётся при включении"),
            Lang::En => format!("Chats: access to {n} returns when turned on"),
        }
    }

    /// The chats a plugin reads and writes in, for its card, and whether some wait for the user's word.
    pub fn chats_summary(&self, read: usize, write: usize, pending: bool) -> String {
        let mut text = match (self.lang, read, write) {
            (Lang::Ru, 0, 0) => "Чаты: нет доступа".to_owned(),
            (Lang::En, 0, 0) => "Chats: no access".to_owned(),
            (Lang::Ru, n, 0) => format!("Чаты: читает {n}"),
            (Lang::En, n, 0) => format!("Chats: reads {n}"),
            (Lang::Ru, 0, n) => format!("Чаты: пишет в {n}"),
            (Lang::En, 0, n) => format!("Chats: writes in {n}"),
            (Lang::Ru, r, w) => format!("Чаты: читает {r}, пишет в {w}"),
            (Lang::En, r, w) => format!("Chats: reads {r}, writes in {w}"),
        };
        if pending {
            text += match self.lang {
                Lang::Ru => " · в разделах новые чаты, решите в настройках",
                Lang::En => " · new chats in sections, decide in settings",
            };
        }
        text
    }

    /// The requests plugins made to Telemost, of those they may make.
    pub fn plugin_requests(&self, r: &mostik_ipc::plugins::RequestsInfo) -> String {
        let (h, ph, d, pd) = (r.hour, r.limit.per_hour(), r.day, r.limit.per_day());
        match self.lang {
            Lang::Ru => format!("Использовано: {h} из {ph} за час, {d} из {pd} за сутки."),
            Lang::En => format!("Used: {h} of {ph} this hour, {d} of {pd} today."),
        }
    }

    /// A limit of requests of plugins, to choose.
    pub fn requests_limit(&self, limit: mostik_ipc::plugins::RequestsLimit) -> String {
        use mostik_ipc::plugins::RequestsLimit as Limit;
        let (h, d) = (limit.per_hour(), limit.per_day());
        let (ru, en) = match limit {
            Limit::Careful => ("Осторожный", "Careful"),
            Limit::Normal => ("Обычный", "Normal"),
            Limit::High => ("Высокий", "High"),
        };
        match self.lang {
            Lang::Ru => format!("{ru}: {h} в час, {d} в сутки"),
            Lang::En => format!("{en}: {h} an hour, {d} a day"),
        }
    }

    /// How many of a plugin's tools are on.
    pub fn tools_count(&self, on: usize, total: usize) -> String {
        match self.lang {
            Lang::Ru => format!("Включено: {on} из {total}"),
            Lang::En => format!("On: {on} of {total}"),
        }
    }

    /// A plugin's tools and agents, for its card.
    pub fn agents_summary(&self, on: usize, total: usize, agents: usize) -> String {
        // Prompts only: no tools to count.
        if total == 0 {
            return match self.lang {
                Lang::Ru => format!("Агенты: {agents}"),
                Lang::En => format!("Agents: {agents}"),
            };
        }
        match self.lang {
            Lang::Ru => format!("Инструменты: {on} из {total} · Агенты: {agents}"),
            Lang::En => format!("Tools: {on} of {total} · Agents: {agents}"),
        }
    }

    /// A tool that is there only while the plugin's switch `title` is on.
    pub fn tool_waits(&self, title: &str) -> String {
        match self.lang {
            Lang::Ru => format!("Появится, когда вы включите переключатель плагина «{title}»."),
            Lang::En => format!("Appears when you turn on the plugin switch “{title}”."),
        }
    }

    /// What started an agent's connection, the nearest first.
    pub fn agents_program(&self, programs: &[String]) -> String {
        match self.lang {
            Lang::Ru => format!("Программа: {}", self.programs(programs)),
            Lang::En => format!("Program: {}", self.programs(programs)),
        }
    }

    /// Agents may not ask for access until `when`.
    pub fn agents_refused(&self, when: &str) -> String {
        match self.lang {
            Lang::Ru => {
                format!("Вы отказали агенту: Мостик спросит снова {when} или позже.")
            }
            Lang::En => {
                format!("You refused an agent. Mostik may ask again {when} or later.")
            }
        }
    }

    /// Why agents cannot reach Mostik.
    pub fn agents_problem(&self, why: &str) -> String {
        match self.lang {
            Lang::Ru => format!("ИИ-агенты не могут подключиться к Мостику: {why}"),
            Lang::En => format!("AI agents cannot connect to Mostik: {why}"),
        }
    }

    /// More than `most` characters after a plugin's command.
    pub fn command_too_long(&self, most: &str) -> String {
        match self.lang {
            Lang::Ru => format!("после команды больше {most} знаков"),
            Lang::En => format!("more than {most} characters after the command"),
        }
    }

    /// Plugins and agents may make no request to Telemost for `seconds`.
    pub fn plugin_requests_over(&self, seconds: u64) -> String {
        let (n, minutes) = if seconds < 120 {
            (seconds, false)
        } else {
            (seconds.div_ceil(60), true)
        };
        match (self.lang, minutes) {
            (Lang::Ru, false) => format!("плагины исчерпали лимит запросов к Телемосту, подождите {n} с"),
            (Lang::Ru, true) => format!("плагины исчерпали лимит запросов к Телемосту, подождите {n} мин"),
            (Lang::En, false) => format!("plugins reached the limit of requests to Telemost, wait {n} s"),
            (Lang::En, true) => format!("plugins reached the limit of requests to Telemost, wait {n} min"),
        }
    }

    /// Plugins make no requests until `when`.
    pub fn plugin_requests_closed(&self, when: &str) -> String {
        match self.lang {
            Lang::Ru => format!("Телемост отказывал, поэтому плагины не обращаются к нему. Снова можно: {when}."),
            Lang::En => format!("Telemost refused requests, so plugins pause them. Allowed again: {when}."),
        }
    }

    /// A slash command of a plugin that is off: the text stays in the field.
    pub fn plugin_is_off(&self, plugin: &str, command: &str) -> String {
        match self.lang {
            Lang::Ru => format!(
                "Плагин {plugin} выключен, команда /{command} не выполнена. Чтобы отправить текст как есть, начните его с //"
            ),
            Lang::En => {
                format!("Plugin {plugin} is off, so /{command} did not run. To send the text as is, start it with //")
            }
        }
    }

    /// A slash command a switch of its plugin's section turned off: the text stays in the field.
    pub fn plugin_command_off(&self, plugin: &str, command: &str) -> String {
        match self.lang {
            Lang::Ru => format!(
                "Команда /{command} выключена в настройках плагина {plugin}. Чтобы отправить текст как есть, начните его с //"
            ),
            Lang::En => format!(
                "/{command} is off in the settings of plugin {plugin}. To send the text as is, start it with //"
            ),
        }
    }

    /// A plugin by its name.
    pub fn plugin_named(&self, name: &str) -> String {
        match self.lang {
            Lang::Ru => format!("Плагин «{name}»"),
            Lang::En => format!("Plugin “{name}”"),
        }
    }

    /// Above a text a plugin offers for the message field: always named as a plugin, so its name
    /// cannot pass for the app's.
    pub fn plugin_offers(&self, plugin: &str) -> String {
        match self.lang {
            Lang::Ru => format!("Плагин «{plugin}» предлагает текст:"),
            Lang::En => format!("Plugin “{plugin}” suggests:"),
        }
    }

    /// The publisher of a signed plugin: its key's ID.
    pub fn plugin_signed(&self, key: &str) -> String {
        match self.lang {
            Lang::Ru => format!("Подписан ключом издателя, отпечаток {key}"),
            Lang::En => format!("Signed with the publisher's key, fingerprint {key}"),
        }
    }

    /// When the catalog of plugins was last read in this run (as `time::relative` puts it), and whether one is
    /// loaded; nothing for one loaded and not read yet, beside its "Check".
    pub fn catalog_state(&self, loaded: bool, checked: Option<&str>) -> String {
        match (self.lang, loaded, checked) {
            (Lang::Ru, true, Some(c)) => format!("Проверен {c}."),
            (Lang::En, true, Some(c)) => format!("Checked {c}."),
            (_, true, None) => String::new(),
            (Lang::Ru, false, Some(c)) => format!("Не загружен, проверен {c}."),
            (Lang::En, false, Some(c)) => format!("Not loaded; checked {c}."),
            (Lang::Ru, false, None) => "Ещё не загружен.".into(),
            (Lang::En, false, None) => "Not loaded yet.".into(),
        }
    }

    /// The button that updates a plugin from the catalog.
    /// Beside a catalog plugin's version when another version of it is installed.
    pub fn catalog_installed_version(&self, version: &str) -> String {
        match self.lang {
            Lang::Ru => format!("Установлена {}", plugin_version(version)),
            Lang::En => format!("{} installed", plugin_version(version)),
        }
    }

    pub fn catalog_update(&self, version: &str) -> String {
        match self.lang {
            Lang::Ru => format!("Обновить до {}", plugin_version(version)),
            Lang::En => format!("Update to {}", plugin_version(version)),
        }
    }

    /// The permissions the newer version of an installed plugin asks for beyond those it has.
    pub fn update_adds(&self, version: &str, permissions: &str) -> String {
        match self.lang {
            Lang::Ru => format!("{} просит новые права: {permissions}.", plugin_version(version)),
            Lang::En => format!("{} asks for new permissions: {permissions}.", plugin_version(version)),
        }
    }

    /// A plugin of the catalog this Mostik is too old for.
    pub fn catalog_needs(&self, version: &str) -> String {
        match self.lang {
            Lang::Ru => format!("Нужен Мостик {version} или новее"),
            Lang::En => format!("Needs Mostik {version} or newer"),
        }
    }

    /// The list of plugins did not read.
    pub fn plugins_unread(&self, why: &str) -> String {
        match self.lang {
            Lang::Ru => format!("Список плагинов не прочитан, плагины не загружены: {why}"),
            Lang::En => format!("The plugin list cannot be read, so no plugins are loaded: {why}"),
        }
    }

    /// How long a text a plugin offers is: characters and lines.
    pub fn offer_size(&self, chars: usize, lines: usize) -> String {
        let (n, l) = (chars as u32, lines as u32);
        match self.lang {
            Lang::Ru => format!(
                "{n} {}, {l} {}",
                ru_plural(n, "символ", "символа", "символов"),
                ru_plural(l, "строка", "строки", "строк")
            ),
            Lang::En => format!(
                "{n} character{}, {l} line{}",
                if n == 1 { "" } else { "s" },
                if l == 1 { "" } else { "s" }
            ),
        }
    }

    /// A plugin's notice: always named as a plugin's, never as the app's own.
    pub fn plugin_notice(&self, plugin: &str, text: &str) -> String {
        match self.lang {
            Lang::Ru => format!("Плагин «{plugin}»: {text}"),
            Lang::En => format!("Plugin “{plugin}”: {text}"),
        }
    }
}

/// A plugin's version as it is shown: `v1.2.0`. One its author already began with a "v" stays as it is, and none
/// stays none.
pub fn plugin_version(version: &str) -> String {
    match version.is_empty() || version.starts_with(['v', 'V']) {
        true => version.to_owned(),
        false => format!("v{version}"),
    }
}

impl Tr {
    pub fn send_tomorrow(&self, time: &str) -> String {
        match self.lang {
            Lang::Ru => format!("Завтра в {time}"),
            Lang::En => format!("Tomorrow at {time}"),
        }
    }

    pub fn send_monday(&self, time: &str) -> String {
        match self.lang {
            Lang::Ru => format!("В понедельник в {time}"),
            Lang::En => format!("Monday at {time}"),
        }
    }

    pub fn will_be_sent(&self, when: &str) -> String {
        match self.lang {
            Lang::Ru => format!("Будет отправлено {when}"),
            Lang::En => format!("Will be sent {when}"),
        }
    }

    /// The chat has as many scheduled messages as Telemost allows; `limit` when it named it.
    pub fn scheduled_chat_full(&self, limit: Option<&str>) -> String {
        let text = match self.lang {
            Lang::Ru => "Достигнут лимит запланированных сообщений в чате",
            Lang::En => "The chat has reached the limit of scheduled messages",
        };
        limit.map_or_else(|| text.to_owned(), |n| format!("{text} ({n})"))
    }

    /// All the user's chats together have as many scheduled messages as Telemost allows.
    pub fn scheduled_user_full(&self, limit: Option<&str>) -> String {
        let text = match self.lang {
            Lang::Ru => "Достигнут лимит запланированных сообщений во всех чатах",
            Lang::En => "You have reached the limit of scheduled messages in all chats",
        };
        limit.map_or_else(|| text.to_owned(), |n| format!("{text} ({n})"))
    }

    pub fn scheduled_count(&self, n: u32) -> String {
        match self.lang {
            Lang::Ru => format!(
                "{n} {}",
                ru_plural(
                    n,
                    "запланированное сообщение",
                    "запланированных сообщения",
                    "запланированных сообщений"
                )
            ),
            Lang::En => format!("{n} scheduled {}", if n == 1 { "message" } else { "messages" }),
        }
    }
}

#[cfg(test)]
mod scheduled_tests {
    use super::*;

    #[test]
    fn scheduled_counts_agree_with_the_number() {
        assert_eq!(RU.scheduled_count(1), "1 запланированное сообщение");
        assert_eq!(RU.scheduled_count(3), "3 запланированных сообщения");
        assert_eq!(RU.scheduled_count(11), "11 запланированных сообщений");
        assert_eq!(EN.scheduled_count(1), "1 scheduled message");
        assert_eq!(EN.scheduled_count(2), "2 scheduled messages");
        assert_eq!(RU.will_be_sent("завтра в 09:00"), "Будет отправлено завтра в 09:00");
        assert_eq!(
            RU.scheduled_chat_full(Some("20")),
            "Достигнут лимит запланированных сообщений в чате (20)"
        );
        assert_eq!(
            RU.scheduled_chat_full(None),
            "Достигнут лимит запланированных сообщений в чате"
        );
        assert_eq!(
            EN.scheduled_user_full(None),
            "You have reached the limit of scheduled messages in all chats"
        );
    }
}

/// The Russian word form for `n`: `one` for 1, 21, 101…, `few` for 2–4, 22–24…, `many` for the
/// rest, 11–14 included.
fn ru_plural(n: u32, one: &'static str, few: &'static str, many: &'static str) -> &'static str {
    let (m10, m100) = (n % 10, n % 100);
    if m10 == 1 && m100 != 11 {
        one
    } else if (2..=4).contains(&m10) && !(12..=14).contains(&m100) {
        few
    } else {
        many
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn send_failure_names_the_destination_in_both_languages() {
        assert_eq!(RU.not_sent_to("Проект"), "Не удалось отправить сообщение в «Проект»");
        assert_eq!(EN.not_sent_to("Project"), "Couldn’t send a message to Project");
    }

    #[test]
    fn plurals() {
        assert_eq!(RU.replies(1), "1 ответ");
        assert_eq!(RU.replies(3), "3 ответа");
        assert_eq!(RU.replies(11), "11 ответов");
        assert_eq!(RU.replies(21), "21 ответ");
        assert_eq!(EN.replies(1), "1 reply");
        assert_eq!(EN.replies(2), "2 replies");
        assert_eq!(RU.in_call(1), "1 человек в звонке");
        assert_eq!(RU.in_call(3), "3 человека в звонке");
        assert_eq!(RU.in_call(5), "5 человек в звонке");
        assert_eq!(EN.in_call(2), "2 in the call");
        assert_eq!(RU.new_messages(1), "1 новое сообщение");
        assert_eq!(RU.new_messages(3), "3 новых сообщения");
        assert_eq!(RU.new_messages(11), "11 новых сообщений");
        assert_eq!(EN.new_messages(1), "1 new message");
        assert_eq!(EN.new_messages(5), "5 new messages");
        let members = [1, 2, 5, 11, 12, 21, 22, 112].map(|n| RU.members_count(n));
        assert_eq!(
            members,
            [
                "1 участник",
                "2 участника",
                "5 участников",
                "11 участников",
                "12 участников",
                "21 участник",
                "22 участника",
                "112 участников"
            ]
        );
        assert_eq!(EN.members_count(1), "1 member");
        assert_eq!(EN.members_count(21), "21 members");
    }

    /// The bare link stays a link of its own in the message, opened as a meeting by Mostik and Telemost.
    #[test]
    fn call_invitation() {
        let url = "https://telemost.yandex.ru/j/123";
        assert_eq!(
            RU.call_invite_text(url),
            "Присоединяйтесь к созвону: https://telemost.yandex.ru/j/123"
        );
        assert_eq!(
            EN.call_invite_text(url),
            "Join the call: https://telemost.yandex.ru/j/123"
        );
        let names = ["Иван".to_owned(), "Мария".to_owned()];
        assert_eq!(
            RU.call_invite_queued(&names),
            "Приглашения поставлены в очередь: Иван, Мария"
        );
        assert_eq!(EN.call_invite_queued(&names[..1]), "Invitations queued: Иван");
        let failed = [
            ("Иван".to_owned(), "нет связи".to_owned()),
            ("Мария".to_owned(), "x".to_owned()),
        ];
        assert_eq!(
            RU.call_invite_failed(&failed),
            "Не удалось отправить приглашение: Иван (нет связи), Мария (x)"
        );
    }

    #[test]
    fn group_reads() {
        assert_eq!(RU.read_by(12, Some(199), false), "Прочитали 12 из 199");
        assert_eq!(EN.read_by(12, Some(199), false), "Read by 12 of 199");
        assert_eq!(RU.read_by(5, Some(5), true), "Прочитали все");
        assert_eq!(EN.read_by(3, None, false), "Read by 3");
        // A count above a stale member count.
        assert_eq!(EN.read_by(7, Some(5), false), "Read by 5 of 5");
        let names = ["Anna".to_owned(), "Oleg".to_owned(), "Ivan".to_owned()];
        assert_eq!(EN.readers(&names, 9), "Anna, Oleg, Ivan and 9 more");
        assert_eq!(RU.readers(&names, 9), "Anna, Oleg, Ivan и ещё 9");
        assert_eq!(EN.readers(&names[..1], 0), "Anna");
    }

    #[test]
    fn chat_notes() {
        let id = |s: &str| UserId(s.into());
        let name = |u: &UserId| format!("<{}>", u.0);
        let members = |added: &[&str], removed: &[&str]| SystemNote::Members {
            added: added.iter().map(|a| id(a)).collect(),
            removed: removed.iter().map(|r| id(r)).collect(),
        };
        let me = id("a");
        assert_eq!(
            EN.chat_note(&members(&["b", "c", "d"], &[]), &me, name),
            "added <b>, <c> and <d>"
        );
        assert_eq!(
            RU.chat_note(&members(&["b"], &["c"]), &me, name),
            "добавил(а) в канал: <b>; удалил(а): <c>"
        );
        // Adding or removing oneself is joining or leaving.
        assert_eq!(EN.chat_note(&members(&["a"], &[]), &me, name), "joined the channel");
        assert_eq!(RU.chat_note(&members(&[], &["a"]), &me, name), "покинул(а) канал");
        let created = SystemNote::Created {
            name: "⚠️|Test".into()
        };
        assert_eq!(EN.chat_note(&created, &me, name), "created #Test");
        assert_eq!(
            EN.chat_note(&members(&[], &["b", "c"]), &me, name),
            "removed <b> and <c>"
        );
    }

    /// Each person a note adds or removes is a part of their own, for the feed to make a name to
    /// click.
    #[test]
    fn chat_note_people_are_parts() {
        use super::NotePart::{Person, Text};
        let id = |s: &str| UserId(s.into());
        let note = SystemNote::Members {
            added: vec![id("b"), id("c")],
            removed: vec![id("d")],
        };
        assert_eq!(
            RU.chat_note_parts(&note, &id("a")),
            [
                Text("добавил(а) в канал: ".into()),
                Person(id("b")),
                Text(" и ".into()),
                Person(id("c")),
                Text("; удалил(а): ".into()),
                Person(id("d")),
            ]
        );
        let joined = SystemNote::Members {
            added: vec![id("a")],
            removed: vec![],
        };
        assert_eq!(
            EN.chat_note_parts(&joined, &id("a")),
            [Text("joined the channel".into())]
        );
    }

    #[test]
    fn moments() {
        assert_eq!(RU.day_at(RU.today_in_text, "10:41"), "сегодня в 10:41");
        assert_eq!(EN.day_at(EN.yesterday_in_text, "9:05 AM"), "yesterday at 9:05 AM");
    }

    #[test]
    fn call_durations() {
        assert_eq!(RU.call_lasted(0), "меньше минуты");
        assert_eq!(EN.call_lasted(0), "under a minute");
        assert_eq!(RU.call_lasted(42), "длился 42 мин");
        assert_eq!(RU.call_lasted(60), "длился 1 ч");
        assert_eq!(EN.call_lasted(120), "lasted 2 h");
        assert_eq!(RU.call_lasted(61), "длился 1 ч 1 мин");
        assert_eq!(EN.call_lasted(95), "lasted 1 h 35 min");
    }

    #[test]
    fn sizes_and_titles() {
        assert_eq!(EN.size(2048), "2 KB");
        assert_eq!(RU.size(5 * 1024 * 1024), "5.0 МБ");
        assert_eq!(EN.window_title(2), "(2) Mostik | unofficial Telemost client");
        assert_eq!(RU.window_title(0), "Мостик | неофициальный клиент Телемост");
        assert_eq!(RU.section("dms", "x"), "Личные сообщения");
    }

    #[test]
    fn plugin_texts() {
        assert_eq!([1, 4, 8].map(|n| RU.hours(n)), ["1 час", "4 часа", "8 часов"]);
        assert_eq!([1, 4].map(|n| EN.hours(n)), ["1 hour", "4 hours"]);
        assert_eq!(RU.plugin_event("grant"), "доступ к чату");
        assert_eq!(EN.plugin_event("withdrawn"), "withdrawn by the catalog");
        assert_eq!(
            RU.catalog_state(true, Some("сегодня в 12:00")),
            "Проверен сегодня в 12:00."
        );
        assert_eq!(EN.catalog_update("1.2.0"), "Update to v1.2.0");
        assert_eq!(
            ["0.2.0", "v1.0", "V2", "", "beta", "v-next"].map(plugin_version),
            ["v0.2.0", "v1.0", "V2", "", "vbeta", "v-next"]
        );
        assert_eq!(RU.update_adds("1.2.0", "a, b"), "v1.2.0 просит новые права: a, b.");
        // A new event of the backend shows as it came.
        assert_eq!(EN.plugin_event("something_new"), "something_new");
        assert_eq!(EN.plugin_outcome("denied"), "denied");
        assert_eq!(RU.plugin_offers("Echo"), "Плагин «Echo» предлагает текст:");
        assert_eq!(EN.plugin_notice("Echo", "done"), "Plugin “Echo”: done");
        assert_eq!(RU.offer_size(21, 3), "21 символ, 3 строки");
        assert_eq!(EN.offer_size(1, 1), "1 character, 1 line");
        assert_eq!(
            EN.plugin_is_off("Echo", "echo"),
            "Plugin Echo is off, so /echo did not run. To send the text as is, start it with //"
        );
        let chain = ["~/.local/bin/x".to_owned(), "/usr/bin/kitty".to_owned()];
        assert_eq!(RU.programs(&chain), "~/.local/bin/x, её запустила /usr/bin/kitty");
        assert_eq!(EN.agents_program(&chain[..1]), "Program: ~/.local/bin/x");
        assert_eq!(EN.programs(&[]), "unknown");
        // No dashes or arrows in the texts of the plugins (the interface writes with colons and commas).
        for t in [&RU, &EN] {
            let mut all = vec![
                t.p_plugins,
                t.plugins_hint,
                t.plugins_safe_mode,
                t.plugin_unsigned,
                t.plugins_unknown_commands,
                t.plugins_changed_outside,
                t.accept_plugins_list,
                t.plugins_changed_commands,
                t.plugin_no_grants,
                t.plugin_facts,
                t.chats_public,
                t.chats_private,
                t.chats_direct,
                t.chats_all,
                t.access_rest,
                t.access_reads,
                t.access_writes,
                t.access_ask,
                t.access_send,
                t.access_forever,
                t.access_forever_short,
                t.access_leave_out,
                t.chats_given,
                t.access_unasked,
                t.access_terms_mixed,
                t.access_sending_mixed,
                t.access_all,
                t.access_whole,
                t.access_sending,
                t.access_give,
                t.access_on_all_hint,
                t.access_picked_hint,
                t.access_some_hint,
                t.access_off_hint,
                t.access_hint,
                t.prefix_title,
                t.prefix_hint,
                t.prefix_label,
                t.prefix_as,
                t.prefix_sample,
                t.prefix_empty,
                t.tool_asks,
                t.let_in_title,
                t.let_in_agent,
                t.let_in_plugin,
                t.let_in_program,
                t.let_in_unchecked,
                t.let_in_namesake,
                t.let_in_unknown,
                t.let_in_model,
                t.let_in_sends,
                t.let_in_hint,
                t.let_in_refuse,
                t.chats_hinted,
                t.hint_title,
                t.hint_note,
                t.hint_later,
                t.hint_pick,
                t.ask_title,
                t.ask_why,
                t.ask_hint,
                t.ask_refuse,
                t.ask_none,
                t.outgoing_title,
                t.outgoing_thread,
                t.outgoing_text,
                t.outgoing_hint,
                t.outgoing_drop,
                t.outgoing_take,
                t.outgoing_send,
                t.tool_sends,
                t.tool_drafts,
                t.outgoing_scroll,
                t.plugin_log_hint,
                t.plugins_not_known,
                t.plugin_settings_hint,
                t.plugin_chat_note,
                t.plugin_chat_empty,
                t.err_plugin_chat,
                t.plugin_chat_off,
                t.plugin_chat_to_message,
                t.plugin_chat_mute,
                t.plugin_chat_unmute,
                t.plugin_settings_gone,
                t.agents_connect,
                t.agents_hint,
                t.agents_command,
                t.agents_none,
                t.agents_not_here,
                t.agents_disconnect,
                t.agents_may_ask,
                t.tools_title,
                t.tools_hint,
                t.prompts_title,
                t.prompts_hint,
                t.requests_title,
                t.requests_hint,
                t.catalog_title,
                t.catalog_hint,
                t.catalog_check,
                t.catalog_checking,
                t.catalog_empty,
                t.catalog_expired,
                t.catalog_install,
                t.catalog_installed,
                t.catalog_other,
                t.catalog_official,
                t.catalog_unfit,
                t.plugin_reviewed,
                t.badge_official,
                t.badge_reviewed,
                t.badge_unreviewed,
                t.unreviewed_hint,
                t.unreviewed_no_catalog,
            ];
            all.extend(Permission::ALL.map(|p| t.permission(p, false)));
            all.extend(Permission::ALL.map(|p| t.permission(p, true)));
            assert!(
                all.iter().all(|s| !s.contains(['\u{2013}', '\u{2014}', '→', '←'])),
                "{all:?}"
            );
        }
    }
}
