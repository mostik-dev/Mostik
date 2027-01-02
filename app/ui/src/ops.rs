//! UI operations. In live mode they go through the Tauri backend, in demo mode they stay local.

pub(crate) mod call_activity;
mod calls;
mod chats;
mod dates;
mod deleted_unread;
mod events;
mod links;
mod messages;
mod nav;
mod people;
pub(crate) mod recording;
pub use recording::Recording;
mod plugins;
pub(crate) mod scheduled;
mod session;
mod sidebar;
mod snapshot;
pub(crate) mod stickers;
mod thread_check;
mod thread_faces;
mod thread_pages;
mod threads;
mod unread;

use leptos::prelude::*;
use mostik_core::*;

use crate::app::Ctx;

pub use calls::{call_request, call_user, focus_call, invite_to_call, leave_call, start_call};
pub use chats::{
    Front, drop_resume, front, front_changed, history_loaded, history_start, in_feed, in_view, jump_pending,
    jump_placed, jump_thread, jump_to_message, last_jump, leave_chat, load_older, mark_chat_read, navigate, open_chat,
    pinned_message, read_end, recount_soon, resume_feed, saw_first_new, stop_older, take_renewed, track_front,
    uncovered,
};
pub use dates::{jump_to_date, jump_to_recent, load_newer, stretch_of};
pub use links::{JoinOffer, join, join_offered, joining_link, message_link, open_release, open_url};
pub use messages::{
    Aside, EditBase, KeptUnread, Outgoing, Picks, ReplyTarget, attach_files, attach_picked, can_edit_failed,
    cancel_file, delete, detach_file, drop_upload, edit, edit_failed, edit_text, forget_outgoing, forward,
    has_attachments, mark_unread, names_another, on_their_way, picked_error, pin_message, remove_failed_file,
    retry_upload, send, send_sticker, send_voice, sent_aside, start_reply, toggle_important, toggle_reaction, typing,
    upload_progress,
};
pub use nav::{
    Found, Search, Spot, close_details, close_profile, close_thread, feed_at_end, feed_spot, keep_feed_spot,
    keep_members, keep_search, keep_short_of_end, keep_thread_spot, members_view, on_leaving, open_details,
    page_over_panes, show_page, take_search, thread_spot, unmeasured, visible_thread,
};
pub use people::{
    OWN_STATUS_EVERY, Opened, PRESENCE_EVERY, STATUS_MAX_CHARS, StatusChange, ask_shown, check_own_status,
    expire_presence, message_user, open_profile, opened, refresh_me, refresh_presence, sent_status, set_status,
    set_status_then, show_members, watch_people_shown, watch_person,
};
#[cfg(test)]
pub(crate) use people::{StatusQueue, confirm, prepare, restart, same_kind, send_now, send_now_with};
pub use plugins::{
    Offer, OfferAnswer, Piece, Slash, drop_offer, is_command, load_plugins, run_action, set_plugins, slash,
    slash_escapes, take_outgoing, with_offer,
};
pub use session::{bootstrap, connect_now, install_update, login, sign_out, subscribe};
pub(crate) use sidebar::FolderEdits;
pub use sidebar::{
    add_joined_channel, change_folders, hide_chat, is_starred, keep_in_sidebar, migrate_folders, set_notify_level,
    toggle_star,
};
pub use snapshot::add_channel;
pub(crate) use snapshot::document_visible;
pub use thread_check::{check_thread, settle_thread};
pub use thread_faces::{FoundFaces, Reply, faces, line_shown, reply_index, want_faces};
pub use thread_pages::{End, ThreadPages, reply_total};
// Only the demo (`app::show_demo`) loads the followed threads from outside.
#[cfg(feature = "demo")]
pub use threads::load_threads;
pub use threads::{Thread, follows_thread, load_replies, open_followed_thread, open_thread, saw_first_new_reply};
pub use unread::{
    Fade, First, Mark, Part, chat_part, dismiss_new, first_new, jump_to_new, new_fading, new_mark, see_new, watch_new,
};

/// The state of a page without the backend, for the tests of what changes it.
#[cfg(test)]
pub(crate) fn test_ctx() -> Ctx {
    // The signals live as long as the test.
    let owner = Owner::new();
    owner.set();
    std::mem::forget(owner);
    crate::app::new_ctx(false, 1280.0, 0.0)
}

/// Shows an error in the error bar and the console.
pub fn report(c: Ctx, e: String) {
    leptos::logging::warn!("{e}");
    c.error.set(Some(e));
}

/// Shows "`what`: `e`" in the error bar and the console: the action `what` failed with `e`.
pub fn failed(c: Ctx, what: &str, e: impl std::fmt::Display) {
    report(c, format!("{what}: {}", in_own_words(&e.to_string())));
}

/// Stored in place of a missing acknowledgement, translated when displayed.
const DELIVERY_UNKNOWN: &str = "delivery unconfirmed";

/// Why a text kept between runs did not go with its files: those are not kept.
const FILES_NOT_KEPT: &str = "files not kept";

/// A failure the backend names with a known phrase (see `mostik_ipc::cmd`), in the words of the
/// interface; any other as it came.
pub fn in_own_words(why: &str) -> String {
    if matches!(why, mostik_ipc::cmd::RECONNECTING | mostik_ipc::cmd::CONNECTION_CLOSED) {
        return crate::i18n::tr().offline.to_owned();
    }
    if why == DELIVERY_UNKNOWN {
        return crate::i18n::tr().delivery_unknown.to_owned();
    }
    if why == FILES_NOT_KEPT {
        return crate::i18n::tr().files_not_kept.to_owned();
    }
    if let Some((prefix, reply)) = why.rsplit_once(mostik_ipc::cmd::BAD_RESPONSE) {
        if let Some(method) = reply.strip_suffix(": answer too large") {
            return format!("{prefix}{} ({method})", crate::i18n::tr().answer_too_large);
        }
        // "file: HTTP 404 Not Found": the status says the most; without one, what was asked for.
        let (method, said) = reply.split_once(": ").unwrap_or((reply, ""));
        let status = said.strip_prefix("HTTP ").and_then(|s| s.get(..3));
        let of = match status {
            Some(status) => format!(" (HTTP {status})"),
            None if method.contains(' ') => String::new(),
            None => format!(" ({method})"),
        };
        return format!("{prefix}{}{of}", crate::i18n::tr().bad_answer);
    }
    if let Some(file) = why.strip_suffix(mostik_ipc::cmd::SESSION_EXPIRED) {
        return format!("{file}{}", crate::i18n::tr().session_expired);
    }
    if let Some(most) = why.strip_prefix(mostik_ipc::cmd::COMMAND_TOO_LONG) {
        return crate::i18n::tr().command_too_long(most);
    }
    // After the plugin's name, or what Mostik was doing.
    if let Some((before, seconds, after)) = mostik_ipc::cmd::split_requests_over(why) {
        return format!("{before}{}{after}", crate::i18n::tr().plugin_requests_over(seconds));
    }
    if let Some((before, link)) = why.split_once("bad link: ") {
        match link {
            mostik_ipc::plugins::LINK_TO_IP => return format!("{before}{}", crate::i18n::tr().link_to_ip),
            mostik_ipc::plugins::LINK_TO_OWN_NETWORK => {
                return format!("{before}{}", crate::i18n::tr().link_to_own_network);
            }
            _ => {}
        }
    }
    if why.starts_with(mostik_ipc::cmd::NO_ANSWER) {
        return crate::i18n::tr().no_answer.to_owned();
    }
    if why.starts_with(mostik_ipc::cmd::NETWORK) || why == mostik_ipc::cmd::DOWNLOAD_STALLED {
        return crate::i18n::tr().network_failed.to_owned();
    }
    if why.starts_with(mostik_ipc::cmd::NOT_RETURNED) {
        return crate::i18n::tr().not_returned.to_owned();
    }
    // Telemost's own words after it stay.
    if let Some(details) = why.strip_prefix(mostik_ipc::cmd::REQUEST_REJECTED) {
        return format!("{}{details}", crate::i18n::tr().request_rejected);
    }
    // "<method>: Telemost is not responding (HTTP 500)": the method says nothing to the user.
    if let Some((_, status)) = why.split_once(mostik_ipc::cmd::NOT_RESPONDING)
        && let Some(status) = status.strip_suffix(')')
    {
        return crate::i18n::tr().not_responding(status);
    }
    if why == mostik_ipc::cmd::INVALID_ORIGINAL {
        return crate::i18n::tr().invalid_original.to_owned();
    }
    if why == mostik_ipc::cmd::MESSAGE_TOO_LONG {
        return crate::i18n::tr().message_too_long.to_owned();
    }
    if why == mostik_ipc::cmd::DOWNLOAD_SAVE_FAILED {
        return crate::i18n::tr().err_download.to_owned();
    }
    if why == mostik_ipc::cmd::DOWNLOADS_BUSY {
        return crate::i18n::tr().err_downloads_busy.to_owned();
    }
    match why {
        mostik_ipc::cmd::EMOJI_IMAGE_TOO_LARGE => return crate::i18n::tr().emoji_image_too_large.to_owned(),
        mostik_ipc::cmd::EMOJI_ORG_UNVERIFIED => return crate::i18n::tr().emoji_org_unverified.to_owned(),
        mostik_ipc::cmd::FILE_NOT_SELECTED => return crate::i18n::tr().file_not_selected.to_owned(),
        mostik_ipc::cmd::UPLOAD_BUSY => return crate::i18n::tr().upload_busy.to_owned(),
        mostik_ipc::cmd::FILE_REATTACH => return crate::i18n::tr().file_reattach.to_owned(),
        mostik_ipc::cmd::TOO_MANY_ATTACHMENTS => return crate::i18n::tr().attachment_limit.to_owned(),
        mostik_ipc::cmd::FILE_CHANGED => return crate::i18n::tr().file_changed.to_owned(),
        _ => {}
    }
    if why == mostik_ipc::cmd::CALL_BUSY {
        return crate::i18n::tr().err_call_busy.to_owned();
    }
    if why == mostik_ipc::cmd::CALL_UNKNOWN {
        return crate::i18n::tr().err_call_unknown.to_owned();
    }
    if why == mostik_ipc::cmd::CALL_NOT_MEMBER {
        return crate::i18n::tr().err_call_not_member.to_owned();
    }
    if why == mostik_ipc::cmd::CALL_IN_CHANNEL {
        return crate::i18n::tr().err_call_in_channel.to_owned();
    }
    if why == mostik_ipc::cmd::CALL_NOT_LOADED {
        return crate::i18n::tr().err_call_not_loaded.to_owned();
    }
    if why == mostik_ipc::cmd::CALL_CLOSED {
        return crate::i18n::tr().err_call_closed.to_owned();
    }
    why.to_owned()
}

/// Now, in the microseconds of message times.
pub fn now_mcs() -> Timestamp {
    (js_sys::Date::now() * 1000.0) as Timestamp
}

/// A random number, for new ids.
pub fn random_u64() -> u64 {
    let half = || (js_sys::Math::random() * 4_294_967_296.0) as u64;
    (half() << 32) | half()
}

#[cfg(test)]
mod tests {
    use super::chats::{older_page_before, page_start};
    use super::*;
    use crate::bridge;
    use mostik_core::apply::add_new;

    #[test]
    fn oversized_answers_keep_the_method_and_optional_file_name() {
        let reason = crate::i18n::tr().answer_too_large;
        for prefix in ["", "report.pdf: "] {
            assert_eq!(
                in_own_words(&format!("{prefix}bad server response: get_buckets: answer too large")),
                format!("{prefix}{reason} (get_buckets)")
            );
            assert_eq!(
                in_own_words(&format!("{prefix}{}", mostik_ipc::cmd::SESSION_EXPIRED)),
                format!("{prefix}{}", crate::i18n::tr().session_expired)
            );
        }
    }

    #[test]
    fn a_strange_answer_is_told_by_its_status() {
        let reason = crate::i18n::tr().bad_answer;
        for (why, told) in [
            (
                "bad server response: file: HTTP 404 Not Found",
                format!("{reason} (HTTP 404)"),
            ),
            (
                "bad server response: get_users_data: HTTP 200 OK, not JSON",
                format!("{reason} (HTTP 200)"),
            ),
            (
                "bad server response: file: another range came",
                format!("{reason} (file)"),
            ),
            (
                "bad server response: redirect without a usable Location",
                reason.to_owned(),
            ),
            (
                "a: b.pdf: bad server response: add_files: no file 7",
                format!("a: b.pdf: {reason} (add_files)"),
            ),
        ] {
            assert_eq!(in_own_words(why), told);
        }
    }

    #[test]
    fn refusals_of_plugins_are_in_the_words_of_the_interface() {
        use mostik_ipc::{cmd, plugins};
        let tr = crate::i18n::tr();
        assert_eq!(
            in_own_words(&format!("{}2000", cmd::COMMAND_TOO_LONG)),
            tr.command_too_long("2000")
        );
        assert_eq!(
            in_own_words(&format!("plugin X: bad link: {}", plugins::LINK_TO_IP)),
            format!("plugin X: {}", tr.link_to_ip)
        );
        assert_eq!(
            in_own_words(&format!("bad link: {}", plugins::LINK_TO_OWN_NETWORK)),
            tr.link_to_own_network
        );
        assert_eq!(
            in_own_words(&format!("Not sent: {}.", cmd::plugin_requests_over(69))),
            format!("Not sent: {}.", tr.plugin_requests_over(69))
        );
        // Any other as it came.
        assert_eq!(
            in_own_words("bad link: a link without a host"),
            "bad link: a link without a host"
        );
    }

    #[test]
    fn failures_of_telemost_are_in_the_words_of_the_interface() {
        use mostik_ipc::cmd;
        let tr = crate::i18n::tr();
        assert_eq!(in_own_words(cmd::CONNECTION_CLOSED), tr.offline);
        assert_eq!(in_own_words("no response to push within 20 s"), tr.no_answer);
        assert_eq!(in_own_words("Telemost did not return the history"), tr.not_returned);
        assert_eq!(in_own_words("network: error decoding response body"), tr.network_failed);
        assert_eq!(in_own_words(cmd::DOWNLOAD_STALLED), tr.network_failed);
        assert_eq!(in_own_words(cmd::REQUEST_REJECTED), tr.request_rejected);
        assert_eq!(
            in_own_words("Telemost rejected the request: no rights"),
            format!("{}: no rights", tr.request_rejected)
        );
        assert_eq!(
            in_own_words("get_chats_info: Telemost is not responding (HTTP 500)"),
            tr.not_responding("500")
        );
        // The socket refused while connecting, as the sign-in screen gets it.
        assert_eq!(
            in_own_words("WebSocket: Telemost is not responding (HTTP 503)"),
            tr.not_responding("503")
        );
        assert_eq!(in_own_words("something else"), "something else");
    }

    fn page(messages: Vec<Message>, oldest: Option<Timestamp>) -> bridge::HistoryPage {
        bridge::HistoryPage {
            newest: messages.iter().map(|m| m.ts).max(),
            messages,
            users: vec![],
            more: true,
            oldest,
            peer_seen: 0,
            replies: None,
            deleted: vec![],
            sent: vec![],
        }
    }

    /// The demo data with only the given messages in chat `general`.
    fn snapshot(messages: Vec<Message>) -> Snapshot {
        let mut s = mostik_core::mock::demo(1_794_300_000_000_000);
        s.messages = messages;
        for ch in &mut s.chats {
            (ch.unread, ch.other_mentions, ch.personal_mentions) = (0, Default::default(), Default::default());
        }
        s
    }

    fn message(ts: Timestamp, text: &str) -> Message {
        Message {
            chat_id: ChatId("general".into()),
            ts,
            author: UserId("anna".into()),
            text: text.into(),
            thread_parent: None,
            edited: false,
            important: false,
            reactions: vec![],
            thread: None,
            seq_no: 0,
            attachments: vec![],
            forwarded: vec![],
            call: None,
            system: None,
            media: None,
            personal_mention: false,
            reads: None,
        }
    }

    fn counters(s: &Snapshot) -> (u32, u32) {
        let ch = s.chat(&ChatId("general".into())).unwrap();
        (ch.unread, ch.mentions())
    }

    #[test]
    fn a_page_of_deleted_records_moves_the_history_start() {
        // 30 deleted messages: no message, but the oldest record is further back.
        assert_eq!(page_start(Some(1000), &page(vec![], Some(400))), Some(400));
        assert_eq!(page_start(None, &page(vec![message(700, "a")], Some(400))), Some(400));
        // A backend without `oldest`: the oldest message.
        assert_eq!(page_start(Some(1000), &page(vec![message(700, "a")], None)), Some(700));
        // Nothing older than asked for: the history goes no further.
        assert_eq!(page_start(Some(1000), &page(vec![], None)), None);
        assert_eq!(page_start(Some(1000), &page(vec![], Some(1000))), None);
    }

    #[test]
    fn older_pages_start_where_the_loaded_history_starts() {
        let id = ChatId("general".into());
        let s = snapshot(vec![message(700, "a"), message(900, "b")]);
        // After a run of deleted messages the start is before the oldest message shown.
        assert_eq!(older_page_before(&s, &id, Some(400)), Some(400));
        assert_eq!(older_page_before(&s, &id, None), Some(700));
        assert_eq!(older_page_before(&s, &ChatId("dev".into()), None), None);
    }

    #[test]
    fn an_edit_of_an_old_message_is_no_news() {
        let edited = |ts, text| Message {
            edited: true,
            ..message(ts, text)
        };
        let mut s = snapshot(vec![message(700, "a"), message(900, "b")]);
        // Older than the loaded part: not shown, not counted.
        assert!(!add_new(&mut s, &edited(500, "@all fixed"), false, None));
        assert!(!add_new(&mut s, &edited(650, "@all fixed"), false, Some(680)));
        assert_eq!(s.messages.len(), 2);
        assert_eq!(counters(&s), (0, 0));
        // Within the loaded part but not loaded (a gap): shown, still not counted.
        assert!(add_new(&mut s, &edited(800, "@all fixed"), false, None));
        assert_eq!(counters(&s), (0, 0));
        // A new message counts, a mention too.
        assert!(add_new(&mut s, &message(1000, "@all news"), false, None));
        assert_eq!(counters(&s), (1, 1));
        // Not in a chat the user is looking at.
        assert!(add_new(&mut s, &message(1100, "@all more"), true, None));
        assert_eq!(counters(&s), (1, 1));
    }

    #[test]
    fn a_partial_page_keeps_older_group_mentions_until_an_exact_recount() {
        let id = ChatId("general".into());
        let mut s = snapshot(vec![]);
        s.chats.retain(|ch| ch.id == id);
        s.chats[0].set_notify_level(NotifyLevel::All);
        s.read_chat(&id);
        let numbered = |seq_no, text| Message {
            seq_no,
            ..message(seq_no * 100, text)
        };
        s.messages = (1..=60)
            .map(|seq| numbered(seq, if seq == 1 { "@all" } else { "news" }))
            .collect();
        s.chats[0].last_seq = 60;
        snapshot::recount_chat(&mut s, &id, &[]);
        assert_eq!(counters(&s), (60, 1));
        s.messages.retain(|m| m.seq_no > 10);
        snapshot::recount_chat(&mut s, &id, &[]);
        assert_eq!(counters(&s), (60, 1));
        assert_eq!(s.unread_badge(), (UnreadBadge::Mention, 1));
        // The missing page reveals that the original mention was edited away.
        s.messages.extend((1..=10).map(|seq| numbered(seq, "news")));
        snapshot::recount_chat(&mut s, &id, &[]);
        assert_eq!(counters(&s), (60, 0));
    }

    #[test]
    fn a_recount_after_my_own_message_drops_the_earlier_personal_mention() {
        let id = ChatId("general".into());
        let mut s = snapshot(vec![]);
        s.chats.retain(|ch| ch.id == id);
        s.chats[0].set_notify_level(NotifyLevel::Mentions);
        s.read_chat(&id);
        let mention = Message {
            seq_no: 1,
            personal_mention: true,
            ..message(100, "@Ivan Petrov")
        };
        let mine = Message {
            seq_no: 2,
            author: s.me.clone(),
            ..message(200, "forwarded")
        };
        assert!(add_new(&mut s, &mention, false, None));
        assert_eq!(s.unread_badge(), (UnreadBadge::Mention, 1));
        assert!(add_new(&mut s, &mine, false, None));
        // A later gap still leaves enough information to remove the known read mention.
        let mut partial = s.clone();
        partial.chats[0].last_seq = 3;
        snapshot::recount_chat(&mut partial, &id, &[]);
        assert_eq!(counters(&partial), (1, 0));
        assert!(partial.chats[0].personal_mentions.is_empty());
        snapshot::recount_chat(&mut s, &id, &[]);
        assert_eq!(counters(&s), (0, 0));
        assert_eq!(s.unread_badge(), (UnreadBadge::None, 0));
    }

    #[test]
    fn edits_outside_the_loaded_page_count_only_known_mentions() {
        let id = ChatId("general".into());
        let mut s = snapshot(vec![message(900, "last")]);
        s.chats.retain(|ch| ch.id == id);
        s.chats[0].seen_seq = Some(7);
        s.chats[0].unread = 2;
        let edit = |s: &mut Snapshot, text, personal_mention| {
            let m = Message {
                seq_no: 8,
                edited: true,
                personal_mention,
                ..message(800, text)
            };
            snapshot::edit_mention(s, None, &m);
            assert!(!add_new(s, &m, false, None));
        };
        for text in ["@all one", "@all two", "@all three"] {
            edit(&mut s, text, false);
        }
        assert_eq!(counters(&s), (2, 0));
        edit(&mut s, "@Ivan Petrov", true);
        edit(&mut s, "@Ivan Petrov again", true);
        assert_eq!(counters(&s), (2, 1));
        assert_eq!(s.chats[0].personal_mentions, [800].into());
        // One counted counts once, whatever it becomes.
        edit(&mut s, "@all", false);
        assert_eq!(counters(&s), (2, 1));
        assert!(s.chats[0].personal_mentions.is_empty());
        edit(&mut s, "@all again", false);
        assert_eq!(counters(&s), (2, 1));
        edit(&mut s, "@all and @Ivan Petrov", true);
        assert_eq!(counters(&s), (2, 1));
        edit(&mut s, "removed", false);
        assert_eq!(counters(&s), (2, 0));
    }

    #[test]
    fn muted_feed_counts_mentions_across_pushes_and_recounts() {
        let id = ChatId("general".into());
        let mut s = snapshot(vec![]);
        s.chats.retain(|ch| ch.id == id);
        s.chats[0].set_notify_level(NotifyLevel::Mentions);
        s.read_chat(&id);
        let numbered = |seq_no, text| Message {
            seq_no,
            ..message(seq_no * 100, text)
        };
        let personal = Message {
            personal_mention: true,
            ..numbered(3, "@all **@Ivan Petrov**")
        };
        for m in [numbered(1, "@all"), numbered(2, "@general"), personal.clone()] {
            assert!(add_new(&mut s, &m, false, None));
        }
        let reply = Message {
            thread_parent: Some(100),
            personal_mention: true,
            ..numbered(4, "@Ivan Petrov")
        };
        assert!(add_new(&mut s, &reply, false, None));
        assert_eq!(counters(&s), (3, 2));
        assert_eq!(s.unread_badge(), (UnreadBadge::Mention, 2));
        s.chats[0].personal_mentions.clear();
        snapshot::recount_chat(&mut s, &id, &[]);
        assert_eq!(s.chats[0].counted_mentions(), 2);
        // Startup or reconnect with a gap in history: the loaded message supplies the mention here.
        s.chats[0].last_seq = 5;
        s.chats[0].unread = 5;
        s.chats[0].personal_mentions.clear();
        snapshot::recount_loaded(&mut s);
        assert_eq!(s.unread_badge(), (UnreadBadge::Mention, 2));
        s.messages.retain(|m| m.ts != personal.ts);
        snapshot::deleted_unseen(&mut s, &personal);
        assert_eq!(counters(&s), (4, 1));
        // `@all` alone.
        assert_eq!(s.unread_badge(), (UnreadBadge::Mention, 1));
        s.chats[0].set_notify_level(NotifyLevel::All);
        assert_eq!(s.unread_badge(), (UnreadBadge::Mention, 1));
    }

    #[test]
    fn editing_an_unread_mention_changes_only_its_attention_counts() {
        let id = ChatId("general".into());
        let mut s = snapshot(vec![]);
        s.chats.retain(|ch| ch.id == id);
        s.chats[0].set_notify_level(NotifyLevel::Mentions);
        s.read_chat(&id);
        let typed = Message {
            seq_no: 1,
            ..message(100, "@Ivan Petrov")
        };
        assert!(add_new(&mut s, &typed, false, None));
        assert_eq!(s.unread_badge(), (UnreadBadge::Mention, 1));
        let edit = |s: &mut Snapshot, text, personal_mention| {
            let m = Message {
                edited: true,
                personal_mention,
                ..message(100, text)
            };
            snapshot::edit_mention(s, Some(0), &m);
            s.messages[0].text = m.text;
            s.messages[0].personal_mention = personal_mention;
        };
        edit(&mut s, "@Ivan Petrov", true);
        edit(&mut s, "@Ivan Petrov", true);
        assert_eq!(s.unread_badge(), (UnreadBadge::Mention, 1));
        assert_eq!(counters(&s), (1, 1));
        edit(&mut s, "removed", false);
        assert_eq!(counters(&s), (1, 0));
        assert!(s.chats[0].unread_muted());
        edit(&mut s, "@all", false);
        assert_eq!(counters(&s), (1, 1));
        assert_eq!(s.chats[0].counted_mentions(), 1);
        edit(&mut s, "@all and @Ivan Petrov", true);
        assert_eq!(s.chats[0].counted_mentions(), 1);
        s.read_chat(&id);
        edit(&mut s, "@Ivan Petrov", true);
        assert_eq!(counters(&s), (0, 0));
        assert_eq!(s.chats[0].counted_mentions(), 0);
    }

    #[test]
    fn refused_mark_unread_restores_personal_mentions_and_counts_new_ones() {
        let first = Message {
            seq_no: 1,
            personal_mention: true,
            ..message(100, "@Ivan Petrov")
        };
        let second = Message {
            seq_no: 2,
            ..message(200, "@all")
        };
        let mut s = snapshot(vec![first.clone(), second.clone()]);
        let id = &first.chat_id;
        s.chats.retain(|ch| &ch.id == id);
        s.chats[0].set_notify_level(NotifyLevel::Mentions);
        (s.chats[0].last_seq, s.chats[0].seen_seq) = (2, Some(2));
        let mut kept = KeptUnread::new();
        messages::mark_unread_in(&mut s, &mut kept, &first, 1);
        assert_eq!(s.chats[0].counted_mentions(), 2);
        messages::mark_unread_in(&mut s, &mut kept, &second, 2);
        assert_eq!(s.chats[0].counted_mentions(), 1);
        let new = Message {
            seq_no: 3,
            personal_mention: true,
            ..message(300, "@Ivan Petrov")
        };
        assert!(add_new(&mut s, &new, false, None));
        let mut before = (s.clone(), kept.clone());
        assert!(messages::unread_refused(&mut s, &mut kept, id, 2, &[]));
        assert_eq!(counters(&s), (3, 3));
        assert_eq!(s.chats[0].counted_mentions(), 3);
        // The `@all` edited out meanwhile does not come back.
        before.0.messages[1].text = "never mind".into();
        assert!(messages::unread_refused(&mut before.0, &mut before.1, id, 2, &[]));
        assert_eq!(counters(&before.0), (3, 2));
    }

    /// In an open chat or thread scrolled up, what comes is unread until the user is at its end.
    #[test]
    fn what_comes_below_the_view_is_unread_until_its_end_is_reached() {
        let c = test_ctx();
        let general = ChatId("general".into());
        let mut s = mostik_core::mock::demo(0);
        let sample = s.messages.iter().find(|m| m.author != s.me).cloned().unwrap();
        s.messages.clear();
        let ch = s.chats.iter_mut().find(|ch| ch.id == general).unwrap();
        (ch.unread, ch.last_seq, ch.seen_seq, ch.seen_ts) = (0, 5, Some(5), 500);
        let parent = Message {
            chat_id: general.clone(),
            ts: 500,
            seq_no: 5,
            thread_parent: None,
            thread: None,
            ..sample
        };
        c.threads.set(vec![FollowedThread {
            level: NotifyLevel::All,
            personal_mentions: Default::default(),
            parent: parent.clone(),
            unread: 0,
            last_ts: 500,
            last_seq: 0,
            seen_seq: Some(0),
            seen_ts: 0,
        }]);
        s.messages.push(parent.clone());
        c.snap.set(s);
        c.current.set(general.clone());
        c.panes.set(vec![crate::app::Pane::Thread(500)]);
        let come = |ts, seq_no, thread_parent| {
            let m = Message {
                ts,
                seq_no,
                thread_parent,
                ..parent.clone()
            };
            snapshot::upsert(c, m, None);
        };
        let unread = || {
            let chat = c.snap.with_untracked(|s| s.chat(&general).unwrap().unread);
            (chat, c.threads.with_untracked(|t| t[0].unread))
        };
        come(600, 6, None);
        come(610, 1, Some(500));
        assert_eq!(unread(), (0, 0));
        // Read as they came, in a chat and a thread in view at their bottom: no line "New" for them.
        let marked = |thread| untrack(|| new_mark(c, &(general.clone(), thread))).is_some();
        assert!(!marked(None) && !marked(Some(500)));
        keep_feed_spot(&general, Some((500, 0.0)));
        keep_thread_spot(&general, 500, Spot::At(500, 0.0));
        come(700, 7, None);
        come(710, 2, Some(500));
        read_end(c);
        assert_eq!(unread(), (1, 1));
        keep_feed_spot(&general, None);
        read_end(c);
        assert_eq!(unread(), (0, 1));
        keep_thread_spot(&general, 500, Spot::Bottom);
        read_end(c);
        assert_eq!(unread(), (0, 0));
        // Where they started stays marked.
        let new = |thread| untrack(|| new_mark(c, &(general.clone(), thread))).map(|m| (m.seq, m.count, m.read));
        assert_eq!((new(None), new(Some(500))), (Some((6, 1, true)), Some((1, 1, true))));
        // Under the image viewer the user sees neither (#180): what comes waits for it to close.
        let shown = front(c);
        c.lightbox.set(Some(crate::app::viewer::Gallery::new(vec![], 0)));
        let under = front(c);
        front_changed(c, Some(&shown), &under);
        come(800, 8, None);
        come(810, 3, Some(500));
        read_end(c);
        assert_eq!(unread(), (1, 1));
        assert!(!in_view(c, &general, None) && !in_view(c, &general, Some(500)));
        c.lightbox.set(None);
        front_changed(c, Some(&under), &front(c));
        assert_eq!(unread(), (0, 0));
    }

    /// Back in a chat left further up, what is below the place left stays unread, in the feed and in its
    /// thread, till the user gets there; a chat opened at its bottom is read at once.
    #[test]
    fn coming_back_to_a_place_left_up_a_chat_reads_nothing_below_it() {
        let c = test_ctx();
        let general = ChatId("general".into());
        let mut s = mostik_core::mock::demo(0);
        let sample = s.messages.iter().find(|m| m.author != s.me).cloned().unwrap();
        s.messages.clear();
        let ch = s.chats.iter_mut().find(|ch| ch.id == general).unwrap();
        (ch.unread, ch.last_seq, ch.seen_seq, ch.seen_ts) = (2, 7, Some(5), 500);
        let parent = Message {
            chat_id: general.clone(),
            ts: 500,
            seq_no: 5,
            thread_parent: None,
            thread: None,
            ..sample
        };
        c.threads.set(vec![FollowedThread {
            level: NotifyLevel::All,
            personal_mentions: Default::default(),
            parent: parent.clone(),
            unread: 1,
            last_ts: 510,
            last_seq: 1,
            seen_seq: Some(0),
            seen_ts: 0,
        }]);
        s.messages.extend([
            parent.clone(),
            Message {
                ts: 600,
                seq_no: 6,
                ..parent.clone()
            },
            Message {
                ts: 700,
                seq_no: 7,
                ..parent.clone()
            },
        ]);
        c.snap.set(s);
        c.current.set(general.clone());
        c.panes.set(vec![crate::app::Pane::Thread(500)]);
        let unread = || {
            let chat = c.snap.with_untracked(|s| s.chat(&general).unwrap().unread);
            (chat, c.threads.with_untracked(|t| t[0].unread))
        };
        let away = Front {
            chat: ChatId("random".into()),
            covered: false,
            feed: true,
            thread: None,
        };
        keep_feed_spot(&general, Some((500, 0.0)));
        keep_thread_spot(&general, 500, Spot::At(500, 0.0));
        front_changed(c, Some(&away), &front(c));
        assert_eq!(unread(), (2, 1));
        // At the bottom of each.
        keep_feed_spot(&general, None);
        keep_thread_spot(&general, 500, Spot::Bottom);
        front_changed(c, Some(&away), &front(c));
        assert_eq!(unread(), (0, 0));
    }

    #[test]
    fn a_new_message_deleted_after_it_came_is_unread_no_more() {
        let general = ChatId("general".into());
        let numbered = |ts, seq_no, text| Message {
            seq_no,
            ..message(ts, text)
        };
        let mut s = snapshot(vec![numbered(700, 7, "read")]);
        // Read up to the loaded message.
        s.read_chat(&general);
        assert_eq!(s.chat(&general).and_then(|ch| ch.seen_seq), Some(7));
        assert!(add_new(&mut s, &numbered(1000, 8, "@all news"), false, None));
        assert!(add_new(&mut s, &numbered(1100, 9, "more"), false, None));
        assert_eq!(counters(&s), (2, 1));
        // What `snapshot::remove` asks before taking a message out of the counts.
        let unread = counters(&s).0;
        let ch = |s: &Snapshot| s.chat(&general).cloned().unwrap();
        let seen = ch(&s).seen_seq;
        assert!(s.among_unread(&general, None, 1000, unread, seen, &[]));
        assert!(s.among_unread(&general, None, 1100, unread, seen, &[]));
        assert!(!s.among_unread(&general, None, 700, unread, seen, &[]));
        assert_eq!(ch(&s).last_seq, 9);
        // One that comes while the chat is in view is not counted and is no unread one to delete,
        // and the two before it stay unread ones.
        assert!(add_new(&mut s, &numbered(1200, 10, "seen"), true, None));
        let (seen, uncounted) = (ch(&s).seen_seq, ch(&s).uncounted);
        assert_eq!((counters(&s), seen, uncounted.as_slice()), ((2, 1), Some(7), &[10][..]));
        assert!(!s.among_unread(&general, None, 1200, unread, seen, &uncounted));
        assert!(s.among_unread(&general, None, 1000, unread, seen, &uncounted));
        // Read to the end: nothing is held apart any more.
        s.read_chat(&general);
        assert_eq!((ch(&s).seen_seq, ch(&s).uncounted.len()), (Some(10), 0));
    }

    /// Deleting through `snapshot::remove`: an unread message leaves the counts once and its number
    /// is kept for recounts; a reply's thread forgets what was found there.
    #[test]
    fn removing_a_message_keeps_what_the_session_needs() {
        let c = test_ctx();
        let general = ChatId("general".into());
        let numbered = |ts, seq_no, text| Message {
            seq_no,
            ..message(ts, text)
        };
        let mut s = snapshot(vec![numbered(700, 7, "read")]);
        s.read_chat(&general);
        assert!(add_new(&mut s, &numbered(1000, 8, "@all news"), false, None));
        assert!(add_new(&mut s, &numbered(1100, 9, "more"), false, None));
        c.snap.set(s);
        let counts = || c.snap.with_untracked(counters);
        assert_eq!(counts(), (2, 1));
        snapshot::remove(c, &general, 1000, None);
        assert_eq!(counts(), (1, 0));
        assert_eq!(snapshot::deleted_of(&general), [8]);
        // The same deletion again, as the push of the user's own: counted once.
        snapshot::remove(c, &general, 1000, None);
        assert_eq!(counts(), (1, 0));
        assert_eq!(snapshot::deleted_of(&general), [8]);
        // One a page's record told of before its push leaves the count once.
        c.snap.update(|s| {
            assert!(snapshot::note_deleted_records(s, &general, &[(9, 1100)]));
            snapshot::recount_chat(s, &general, &[8, 9]);
            s.messages.push(numbered(1150, 10, "new"));
            if let Some(ch) = s.chats.iter_mut().find(|ch| ch.id == general) {
                (ch.unread, ch.last_seq) = (1, 10);
            }
        });
        snapshot::remove(c, &general, 1100, None);
        assert_eq!(counts(), (1, 0));
        snapshot::remove(c, &general, 1150, None);
        assert_eq!(counts(), (0, 0));
        // A reply: its thread is checked afresh, and it is no deleted feed message.
        let thread = (general.clone(), 700);
        thread_check::set_found(thread.clone(), 1200, 1);
        let reply = Message {
            thread_parent: Some(700),
            ..numbered(1200, 1, "reply")
        };
        c.snap.update(|s| s.messages.push(reply));
        snapshot::remove(c, &general, 1200, Some(700));
        assert!(!thread_check::is_found(&thread));
        assert_eq!(snapshot::deleted_of(&general), [8, 9, 10]);
        assert_eq!(counts(), (0, 0));
    }

    /// A read marker that came before its message: the message is not unread when it comes.
    #[test]
    fn a_message_read_before_it_came_is_not_unread() {
        let general = ChatId("general".into());
        let numbered = |ts, seq_no| Message {
            seq_no,
            ..message(ts, "news")
        };
        let mut s = snapshot(vec![numbered(1100, 11)]);
        s.read_chat(&general);
        // Read on another device up to 12, which is not here yet.
        assert!(s.read_chat_to(&general, 12, 1200, &[]));
        assert!(add_new(&mut s, &numbered(1200, 12), false, None));
        assert_eq!(counters(&s), (0, 0));
        assert!(add_new(&mut s, &numbered(1300, 13), false, None));
        assert_eq!(counters(&s), (1, 0));
    }

    /// A message found deleted by a page (deleted while offline) leaves the count once, though the
    /// older unread ones are not loaded and the count cannot be made afresh.
    #[test]
    fn a_message_found_deleted_leaves_the_count_once() {
        let general = ChatId("general".into());
        let numbered = |ts, seq_no, text| Message {
            seq_no,
            ..message(ts, text)
        };
        let gone = numbered(2500, 25, "@all gone");
        let mut s = snapshot(vec![numbered(2400, 24, "a"), numbered(2600, 26, "b")]);
        if let Some(ch) = s.chats.iter_mut().find(|ch| ch.id == general) {
            (ch.unread, ch.last_seq, ch.seen_seq) = (16, 26, Some(10));
            ch.other_mentions = [2500].into();
        }
        snapshot::deleted_unseen(&mut s, &gone);
        assert_eq!(counters(&s), (15, 0));
        snapshot::deleted_unseen(&mut s, &gone);
        assert_eq!(counters(&s), (15, 0));
        // A read one, or the user's own, never counted.
        snapshot::deleted_unseen(&mut s, &numbered(900, 9, "old"));
        let mine = Message {
            author: s.me.clone(),
            ..numbered(2700, 27, "mine")
        };
        snapshot::deleted_unseen(&mut s, &mine);
        assert_eq!(counters(&s), (15, 0));
    }

    /// Unread messages deleted while Mostik was offline: the records of a page tell them, and the chat with
    /// nothing else to read is unread no more.
    #[test]
    fn records_of_deleted_messages_leave_the_count() {
        let general = ChatId("general".into());
        let mut s = snapshot(vec![Message {
            seq_no: 7,
            ..message(700, "read")
        }]);
        if let Some(ch) = s.chats.iter_mut().find(|ch| ch.id == general) {
            (ch.unread, ch.last_seq, ch.seen_seq) = (2, 9, Some(7));
        }
        let recount = |s: &mut Snapshot| snapshot::recount_chat(s, &general, &snapshot::deleted_of(&general));
        recount(&mut s);
        assert_eq!(counters(&s), (2, 0));
        // One read long ago is no news.
        assert!(!snapshot::note_deleted_records(&mut s, &general, &[(3, 300)]));
        assert!(snapshot::note_deleted_records(&mut s, &general, &[(3, 300), (9, 900)]));
        recount(&mut s);
        assert_eq!(counters(&s), (1, 0));
        assert!(snapshot::note_deleted_records(&mut s, &general, &[(8, 800), (9, 900)]));
        recount(&mut s);
        assert_eq!(counters(&s), (0, 0));
        assert!(!snapshot::note_deleted_records(&mut s, &general, &[(8, 800), (9, 900)]));
    }

    #[test]
    fn an_edit_of_a_thread_reply_adds_no_reply() {
        let mut parent = message(700, "question");
        parent.thread = Some(ThreadSummary {
            reply_count: 3,
            last_reply_ts: 760,
            participants: vec![],
        });
        let reply = |ts, edited| Message {
            thread_parent: Some(700),
            edited,
            ..message(ts, "answer")
        };
        let mut s = snapshot(vec![parent, reply(750, false)]);
        let count = |s: &Snapshot| s.messages[0].thread.as_ref().map(|t| t.reply_count);
        assert!(!add_new(&mut s, &reply(720, true), false, None));
        assert!(add_new(&mut s, &reply(755, true), false, None));
        assert_eq!(count(&s), Some(3));
        assert!(add_new(&mut s, &reply(780, false), false, None));
        assert_eq!(count(&s), Some(4));
        assert_eq!(counters(&s), (0, 0));
    }
}
