//! The main window: `App` sets up the shared state and its effects and shows the login screen, the
//! splash or the workspace with the dialogs over it. The parts of the window are in the submodules.

mod agent_ask;
mod asked;
mod avatar;
mod backdrop;
mod composer;
mod dates;
mod dialogs;
mod downloads;
pub(crate) mod drafts;
mod feed;
mod field;
mod file_kind;
mod files;
mod fit_name;
mod hint_card;
mod hover;
mod info_sign;
mod look;
mod menus;
mod message;
mod org;
mod outgoing;
mod painted;
mod plugin_access;
mod plugin_chat;
mod plugin_drafts;
mod plugin_page;
mod plugin_picks;
mod plugins;
mod preferences;
mod profile;
mod rail;
mod scheduled;
mod screen_hold;
mod sidebar;
mod sight;
mod state;
mod text;
mod timers;
mod titlebar;
mod topbar;
mod typing;
mod unread;
mod video;
mod video_bar;
pub(crate) mod viewer;
mod views;
mod voice;

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use leptos::ev;
use leptos::prelude::*;
use leptos::task::spawn_local;
use mostik_core::*;

use crate::i18n::tr;
use crate::settings::Settings;
use crate::{bridge, folders, hidden, ops, order, storage};

// Paths the rest of the UI uses as `crate::app::…`.
pub(crate) use avatar::{Avatar, display_title};
pub(crate) use downloads::progress as download_progress;
#[cfg(test)]
pub(crate) use feed::just_sent;
pub(crate) use field::{place_caret, selection, wrap_selection};
pub(crate) use org::current_org;
pub use org::org_key;
pub use state::{BootRetry, CallInvite, ChatTab, Ctx, Detached, DetailsTab, ListPlace, Pane, Phase, ViewMode};
pub(crate) use typing::note_typer;
pub(crate) use voice::ended as voice_ended;

use avatar::HoverTip;
use composer::Composer;
use dialogs::{
    AboutDialog, AudienceDialog, BrowseChannelsDialog, BugReportDialog, CallInviteDialog, ChannelDetailsDialog,
    CreateChannelDialog, DeleteDialog, FolderDialog, ForwardDialog, JoinLinkDialog, LeaveDialog, NewMessageDialog,
};
use feed::{ChannelHeader, MessageList, PinsView};
use files::FilesView;
use menus::ContextMenu;
pub(crate) use menus::{close_spelling_menu, open_spelling_menu};
use org::ORG_KEY;
use plugin_chat::PluginChatView;
pub(crate) use plugin_chat::open_plugin_chat;
use preferences::{AddEmojiDialog, PrefTab, PreferencesDialog, UpdateActions};
use profile::{ProfilePane, StatusDialog};
use rail::Rail;
use sidebar::{Sidebar, chat_drag_to, chat_drop, section_drag_to, section_drop};
use state::{
    DraftsTab, Drag, MAIN_MIN, RAIL_W, SIDEBAR_RANGE, THREAD_MIN, apply_settings, close_menus, ctx, empty_snapshot,
    follow_system, pane_layout, set_locale, store_width, stored_width,
};
use titlebar::{TitleBarStrip, is_custom};
use topbar::TopBar;
pub(crate) use views::on_resize;
use views::{DraftsView, ThreadPane, ThreadsView};

#[cfg(feature = "demo")]
use state::show_demo;

/// The state of the app as a page starts with it: `live` with the backend, or the demo; the window is
/// `win_w` wide and the clock at `now`.
pub(crate) fn new_ctx(live: bool, win_w: f64, now: f64) -> Ctx {
    let snap = RwSignal::new(empty_snapshot());
    let org = RwSignal::new(storage::get(ORG_KEY).and_then(|v| v.parse().ok()));
    let folder_edits = RwSignal::new(ops::FolderEdits::default());
    let folder_list = Memo::new(move |_| {
        let chosen = org.get();
        snap.with(|s| {
            let key = org_key(s, chosen);
            let mut list = s
                .folders
                .iter()
                .filter(|f| f.org == key)
                .map(folders::from_telemost)
                .collect::<folders::Folders>();
            folder_edits.with(|edits| edits.apply(&key, &mut list));
            list
        })
    });
    let settings = RwSignal::new(Settings::load());
    // What lies over the current chat on the right, and the layout of the right pane, for what is
    // drawn and what is read alike.
    let panes = RwSignal::new(Vec::new());
    let thread = Memo::new(move |_| panes.with(|p| Pane::thread(p)));
    let profile = Memo::new(move |_| panes.with(|p| Pane::profile(p)));
    let sidebar_w = RwSignal::new(stored_width("mostik.sidebar_w", 270.0));
    let thread_w = RwSignal::new(stored_width("mostik.thread_w", 400.0));
    let win_w = RwSignal::new(win_w);
    let view = RwSignal::new(ViewMode::Home);
    let panes_under = RwSignal::new(0);
    let pane = pane_layout(panes, panes_under, view, [win_w, sidebar_w, thread_w]);
    let call_activity = RwSignal::new(Default::default());
    let current = RwSignal::new(ChatId(String::new()));
    // One pass over the snapshot for all the thread lines of the feed.
    let reply_index = Memo::new(move |_| current.with(|id| snap.with(|s| ops::reply_index(s, id))));
    Ctx {
        snap,
        current,
        panes,
        panes_under,
        thread,
        collapsed: RwSignal::new(crate::opened::load_collapsed()),
        sb_query: RwSignal::new(String::new()),
        about: RwSignal::new(false),
        bug_report: RwSignal::new(false),
        call_invite: RwSignal::new(None),
        confirm_meeting: RwSignal::new(None),
        join_link: RwSignal::new(None),
        update: RwSignal::new(bridge::UpdateStatus::None),
        live,
        phase: RwSignal::new(Phase::Loading(tr().connecting)),
        online: RwSignal::new(true),
        typing: typing::Typing::new(),
        last_typing: RwSignal::new(0.0),
        exhausted: RwSignal::new(HashSet::new()),
        loading_older: RwSignal::new(Default::default()),
        thread_pages: RwSignal::new(Default::default()),
        found_faces: RwSignal::new(Default::default()),
        reply_index,
        thread_place: RwSignal::new(None),
        fresh: RwSignal::new(Default::default()),
        new_fading: RwSignal::new(Default::default()),
        detached: RwSignal::new(None),
        loading_newer: RwSignal::new(false),
        jumping: RwSignal::new(None),
        place: RwSignal::new(None),
        date_picker: RwSignal::new(None),
        editing: RwSignal::new(None),
        editing_in_thread: RwSignal::new(false),
        saving_edits: RwSignal::new(HashMap::new()),
        confirm_delete: RwSignal::new(None),
        confirm_leave: RwSignal::new(None),
        picker: RwSignal::new(None),
        picker_at: RwSignal::new((0.0, 0.0)),
        ctx_menu: RwSignal::new(None),
        error: RwSignal::new(None),
        notice: RwSignal::new(None),
        downloads: RwSignal::new(Vec::new()),
        fields: RwSignal::new(0),
        lightbox: RwSignal::new(None),
        me_menu: RwSignal::new(false),
        org,
        nav_back: RwSignal::new(vec![]),
        nav_forward: RwSignal::new(vec![]),
        recent: RwSignal::new(vec![]),
        highlight: RwSignal::new(None),
        kept_unread: RwSignal::new(Default::default()),
        forwarding: RwSignal::new(None),
        sent_aside: RwSignal::new(None),
        chat_tab: RwSignal::new(ChatTab::Messages),
        win_w,
        screen_held: RwSignal::new(false),
        pane_w: pane.width,
        pane_full: pane.full,
        pane_under: pane.under,
        browsing: RwSignal::new(false),
        settings,
        window_frame: RwSignal::new(None),
        frame_unsaved: RwSignal::new(false),
        status_dialog: RwSignal::new(false),
        pending_files: RwSignal::new(std::collections::HashMap::new()),
        sending: RwSignal::new(HashSet::new()),
        running_commands: RwSignal::new(HashSet::new()),
        outbox: RwSignal::new(drafts::load_outbox()),
        new_message: RwSignal::new(false),
        creating_channel: RwSignal::new(None),
        details: Memo::new(move |_| panes.with(|p| Pane::details(p))),
        view,
        drafts: RwSignal::new(drafts::load()),
        profile,
        profiles: RwSignal::new(std::collections::HashMap::new()),
        heartbeats: RwSignal::new(Default::default()),
        pref_tab: RwSignal::new(PrefTab::Notifications),
        hinted: RwSignal::new(None),
        sidebar_w,
        thread_w,
        dragging: RwSignal::new(None),
        chat_order: RwSignal::new(order::load()),
        chat_drag: RwSignal::new(None),
        section_drag: RwSignal::new(None),
        prefs: RwSignal::new(false),
        search: RwSignal::new(String::new()),
        now: RwSignal::new(now),
        call: RwSignal::new(None),
        ring: RwSignal::new(None),
        active_calls: Memo::new(move |_| {
            if !live {
                snap.with(Snapshot::active_calls)
            } else {
                call_activity.with(ops::call_activity::active_calls)
            }
        }),
        call_activity,
        threads: RwSignal::new(vec![]),
        deleted: RwSignal::new(Default::default()),
        older_changed: RwSignal::new(None),
        line_awaited: Trigger::new(),
        history_moved: Trigger::new(),
        hidden: RwSignal::new(hidden::load()),
        kept: RwSignal::new(hidden::load_kept()),
        folders: folder_list,
        folder_edits,
        sections: Memo::new(move |_| snap.with(|s| folder_list.with(|f| folders::arrange(&s.sections, f)))),
        org_now: Memo::new(move |_| {
            let chosen = org.get();
            snap.with(|s| {
                s.organizations
                    .iter()
                    .find(|o| Some(o.id) == chosen)
                    .or(s.organizations.first())
                    .cloned()
            })
        }),
        folder_edit: RwSignal::new(None),
        custom: RwSignal::new(vec![]),
        adding_emoji: RwSignal::new(false),
        sticker_catalog: RwSignal::new(Default::default()),
        sticker_preview: RwSignal::new(None),
        audience: RwSignal::new(None),
        voice: RwSignal::new(None),
        voice_clock: RwSignal::new(0.0),
        plugins: RwSignal::new(Default::default()),
        look: RwSignal::default(),
        backdrop: RwSignal::default(),
        theme: RwSignal::default(),
        calm: RwSignal::new(false),
        inline_media: Memo::new(move |_| settings.with(|s| s.inline_media)),
        plugin_chat: RwSignal::new(None),
        plugin_chat_news: RwSignal::new(0),
        plugin_stream: RwSignal::new(Vec::new()),
        plugin_drafts: RwSignal::new(Default::default()),
        plugins_known: RwSignal::new(!live),
        offers: RwSignal::new(vec![]),
        scheduled: RwSignal::new(Default::default()),
        schedule_pick: RwSignal::new(None),
        scheduled_edit: RwSignal::new(None),
        scheduled_delete: RwSignal::new(None),
        drafts_tab: RwSignal::new(DraftsTab::Drafts),
    }
}

#[component]
pub fn App() -> impl IntoView {
    let live = bridge::available();
    let c = new_ctx(live, window_width(), js_sys::Date::now());
    provide_context(c);
    apply_settings(&c.settings.get_untracked());
    follow_system(c);
    painted::paint_as_it_changes(c);
    look::ask_as_it_changes(c);
    backdrop::ask_as_it_changes(c);
    if live {
        spawn_local(async move {
            if let Ok(frame) = bridge::window_frame().await {
                c.window_frame.set(Some(frame));
            }
        });
    }
    Effect::new(move |_| titlebar::mark_document(c));
    // The reactions picker of a pane replaced by another (a thread by a profile) is gone with it; its
    // state must not come back with the pane nor take the next Esc.
    Effect::new(move |was: Option<Vec<Pane>>| {
        let now = c.panes.get();
        if was.is_some_and(|was| was != now) {
            c.picker.set(None);
        }
        now
    });
    // Preferences: save, apply the language, time format and theme, and pass them to the backend.
    Effect::new(move |_| {
        let st = c.settings.get();
        st.save();
        apply_settings(&st);
        if c.live {
            spawn_local(async move {
                let saved = bridge::set_preferences(&st).await;
                c.frame_unsaved
                    .set(matches!(&saved, Err(e) if e == mostik_ipc::cmd::FRAME_NOT_SAVED));
                let _ = bridge::set_auto_update(st.auto_update).await;
            });
        }
    });
    let visible = timers::visibility(c);
    timers::visual_interval(
        move || visible.get(),
        Duration::from_secs(1),
        move || {
            let now = js_sys::Date::now();
            if c.live {
                ops::expire_presence(c, now as u64);
            }
            c.now.set(now);
        },
    );
    typing::watch(c.typing, visible);
    voice::watch(c, visible);
    // Clear the displayed pause when it ends. The backend checks the deadline independently
    // when delivering notifications, including while the window is hidden.
    Effect::new(move |_| {
        c.now.track();
        ops::check_own_status(c);
    });
    // The clock stands while the window is hidden; colleagues still see the own status.
    set_interval(move || ops::check_own_status(c), ops::OWN_STATUS_EVERY);
    // Colleagues' presence: those in view are polled, and changes come as pushes meanwhile. Leaving is
    // not pushed: a person whose last `Heartbeat` is too old turns gray locally.
    set_interval(
        move || {
            if c.phase.get_untracked() == Phase::Ready {
                ops::refresh_presence(c)
            }
        },
        ops::PRESENCE_EVERY,
    );
    // Ask immediately on opening a profile and keep it current even if a push is missed.
    timers::visual_interval(
        move || c.live && visible.get() && c.phase.get() == Phase::Ready && c.profile.with(Option::is_some),
        ops::PROFILE_EVERY,
        move || ops::ask_shown(c),
    );
    // Back from the tray: those shown whose turn passed meanwhile are asked about at once.
    timers::on_visibility(move |shown| {
        if shown {
            ops::ask_shown(c);
        }
    });
    ops::watch_new(c);
    set_interval(
        move || ops::call_activity::check_calls(c),
        ops::call_activity::CHECK_INTERVAL,
    );
    Effect::new(move |_| c.drafts.with(drafts::save));
    // "Send later" schedules the field of the chat it was opened in: another chat closes it.
    Effect::new(move |_| {
        let current = c.current.get();
        scheduled::left_for(c, &current);
    });
    // Upload progress alone should not write to local storage.
    let texts = Memo::new(move |_| c.outbox.with(|o| ops::Outgoing::saved_texts(o)));
    Effect::new(move |_| texts.with(|list| drafts::save_outbox(list)));
    Effect::new(move |_| c.chat_order.with(order::save));
    Effect::new(move |_| c.hidden.with(hidden::save));
    Effect::new(move |_| c.kept.with(hidden::save_kept));
    // What is open goes on at the next start: the chat and its thread, the sections collapsed.
    Effect::new(move |_| c.collapsed.with(crate::opened::save_collapsed));
    Effect::new(move |_| {
        let (chat, thread) = (c.current.get(), c.thread.get());
        if !chat.0.is_empty() && !crate::opened::restoring() {
            crate::opened::save_open(&crate::opened::Open { chat, thread });
        }
    });
    // An edit opened in the thread pane ends when the pane closes, shows another thread or a
    // profile over it: its editor is gone, and an invisible edit would keep Esc from cancelling a
    // reply. Its text stays in the drafts, as when another editor opens.
    Effect::new(move |_| {
        let thread = c.profile.with(Option::is_none).then(|| c.thread.get()).flatten();
        let chat = c.current.get();
        if !c.editing_in_thread.get_untracked() {
            return;
        }
        let shown = c.editing.with_untracked(|e| {
            e.as_ref()
                .is_none_or(|m| thread.is_some_and(|t| m.chat_id == chat && (m.ts == t || m.thread_parent == Some(t))))
        });
        if !shown {
            c.editing.set(None);
        }
    });
    // Sections an earlier Mostik kept in this browser move into Telemost folders, once.
    let migrated = StoredValue::new(false);
    Effect::new(move |_| {
        if !c.live || c.phase.get() != Phase::Ready || migrated.get_value() {
            return;
        }
        migrated.set_value(true);
        let local = folders::local();
        if !local.is_empty() {
            ops::migrate_folders(c, local);
        }
    });
    // A hidden chat that got something new is an ordinary chat again.
    Effect::new(move |_| {
        if c.hidden.with(|h| h.is_empty()) {
            return;
        }
        let back: Vec<ChatId> = c.snap.with(|s| {
            c.hidden.with_untracked(|h| {
                h.iter()
                    .filter(|(id, at)| s.chat(id).is_some_and(|ch| hidden::came_back(ch, **at)))
                    .map(|(id, _)| id.clone())
                    .collect()
            })
        });
        if !back.is_empty() {
            c.hidden.update(|h| h.retain(|id, _| !back.contains(id)));
        }
    });

    // Unread count in the window title, as in Slack. Counted in a `Memo`: the title goes to the
    // backend only when it changes, not on every change of the snapshot.
    let title = Memo::new(move |_| {
        let unread = c
            .snap
            .with(|s| s.chats.iter().filter(|ch| ch.shows_unread()).count() as u32);
        c.settings.with(|s| s.lang);
        tr().window_title(unread)
    });
    Effect::new(move |_| {
        let title = title.get();
        document().set_title(&title);
        if bridge::available() {
            spawn_local(async move {
                let _ = bridge::set_window_title(&title).await;
            });
        }
    });

    // The unread mark on the tray icon, as in Slack: the backend hears of it only when it changes.
    let badge = Memo::new(move |_| c.snap.with(Snapshot::unread_badge));
    Effect::new(move |_| {
        let (badge, count) = badge.get();
        if bridge::available() {
            spawn_local(async move {
                let _ = bridge::set_unread_badge(badge, count).await;
            });
        }
    });

    // Jump to a message: scroll to it (once rendered) and remove the highlight after a few seconds.
    // It is looked for where the jump shows it (the thread pane or the feed) and only while that is
    // on screen; neither scrolling nor the end of the highlight outlives the jump.
    Effect::new(move |_| {
        let Some((_, ts)) = c.highlight.get() else { return };
        let (jump, in_thread) = ops::last_jump();
        fn scroll_to(c: Ctx, jump: u64, list: &'static str, ts: Timestamp, tries: u32) {
            if ops::last_jump().0 != jump {
                return;
            }
            if c.highlight.with_untracked(Option::is_none) {
                return ops::jump_placed(c);
            }
            let shown = document()
                .query_selector(list)
                .ok()
                .flatten()
                .filter(|list| list.client_height() > 0)
                .and_then(|list| {
                    let row = list.query_selector(&format!(".msg[data-ts=\"{ts}\"]")).ok().flatten()?;
                    Some((list, row))
                });
            match shown {
                Some((list, el)) => {
                    // One taller than the view shows from its start, below the day pill: its middle would
                    // say neither whose it is nor what it begins with.
                    let tall = el.client_height() > list.client_height();
                    let opts = web_sys::ScrollIntoViewOptions::new();
                    opts.set_block(match tall {
                        true => web_sys::ScrollLogicalPosition::Start,
                        false => web_sys::ScrollLogicalPosition::Center,
                    });
                    el.scroll_into_view_with_scroll_into_view_options(&opts);
                    if tall {
                        list.set_scroll_top(list.scroll_top() - 48);
                    }
                    // The list takes its new place from the scroll event, which comes before that.
                    request_animation_frame(move || {
                        if ops::last_jump().0 == jump {
                            ops::jump_placed(c);
                        }
                    });
                }
                None if tries < 25 => set_timeout(
                    move || scroll_to(c, jump, list, ts, tries + 1),
                    Duration::from_millis(200),
                ),
                None => ops::jump_placed(c),
            }
        }
        let list = if in_thread {
            ".thread-pane .tp-scroll"
        } else {
            ".chat-feed"
        };
        request_animation_frame(move || scroll_to(c, jump, list, ts, 0));
        set_timeout(
            move || {
                if ops::last_jump().0 == jump && c.highlight.with_untracked(Option::is_some) {
                    c.highlight.set(None)
                }
            },
            Duration::from_secs(4),
        );
    });

    // Errors are shown as a toast for 6 seconds, notices for 5, each counted from when it came: the
    // timer of an earlier toast is cleared, or it would take a new one away early.
    let toast_timer = move |toast: RwSignal<Option<String>>, shown: Duration| {
        Effect::new(move |earlier: Option<Option<TimeoutHandle>>| {
            if let Some(Some(timer)) = earlier {
                timer.clear();
            }
            toast
                .with(Option::is_some)
                .then(|| set_timeout_with_handle(move || toast.set(None), shown).ok())
                .flatten()
        });
    };
    toast_timer(c.error, Duration::from_secs(6));
    toast_timer(c.notice, Duration::from_secs(5));

    // Dragging the sidebar and thread borders.
    let drag_to = move |x: f64| {
        let Some(drag) = c.dragging.get_untracked() else { return };
        // The width the views have: the window's, or the one they keep a moment after full screen.
        let total = c.win_w.get_untracked();
        match drag {
            Drag::Sidebar => c.sidebar_w.set((x - RAIL_W).clamp(SIDEBAR_RANGE.0, SIDEBAR_RANGE.1)),
            Drag::Thread => {
                let max = (total - RAIL_W - c.sidebar_w.get_untracked() - MAIN_MIN).max(THREAD_MIN);
                c.thread_w.set((total - x - 6.0).clamp(THREAD_MIN, max));
            }
        }
    };
    let drag_end = move || {
        if let Some(drag) = c.dragging.get_untracked() {
            c.dragging.set(None);
            match drag {
                Drag::Sidebar => store_width("mostik.sidebar_w", c.sidebar_w.get_untracked()),
                Drag::Thread => store_width("mostik.thread_w", c.thread_w.get_untracked()),
            }
        }
    };
    // The row under the pointer is lit (see `hover`).
    hover::follow_pointer();
    // Listen to both pointer and mouse events: some environments send only one kind.
    scoped_window_listener(ev::pointermove, move |e| {
        drag_to(e.client_x() as f64);
        chat_drag_to(c, &e);
        section_drag_to(c, &e);
    });
    scoped_window_listener(ev::mousemove, move |e| {
        drag_to(e.client_x() as f64);
        chat_drag_to(c, &e);
        section_drag_to(c, &e);
    });
    scoped_window_listener(ev::pointerup, move |_| {
        drag_end();
        chat_drop(c);
        section_drop(c);
    });
    scoped_window_listener(ev::mouseup, move |_| {
        drag_end();
        chat_drop(c);
        section_drop(c);
    });

    // Ctrl+= / Ctrl+- / Ctrl+0 zoom, Ctrl+, opens Preferences, as in Slack; Cmd on macOS. Or the
    // keys the user gave them (see [`crate::keys`]).
    scoped_window_listener(ev::keydown, move |e| {
        use crate::keys::{Action, pressed};
        if pressed(&e, Action::Preferences) {
            e.prevent_default();
            close_menus(c);
            c.me_menu.set(false);
            // The image viewer lies over the dialogs: they would not be seen under it.
            c.lightbox.set(None);
            c.prefs.set(true);
            return;
        }
        let next = if pressed(&e, Action::ZoomIn) {
            Some(true)
        } else if pressed(&e, Action::ZoomOut) {
            Some(false)
        } else if pressed(&e, Action::ZoomReset) {
            None
        } else {
            return;
        };
        e.prevent_default();
        c.settings
            .update(|s| s.zoom = next.map_or(100, |up| crate::settings::zoom_step(s.zoom, up)));
    });

    // Esc, as in Slack: first closes an open menu or image viewer, otherwise the topmost dialog.
    scoped_window_listener(ev::keydown, move |e| {
        if e.key() != "Escape" {
            return;
        }
        // A ringing call is answered with its buttons; Esc must not close a dialog under it.
        if c.ring.with_untracked(Option::is_some) {
            e.prevent_default();
            return;
        }
        // What an agent asks is answered with its buttons, and Esc is not for what is under it.
        if crate::modal::holds_focus() {
            e.prevent_default();
            return;
        }
        let popup = c.ctx_menu.with_untracked(Option::is_some)
            || c.picker.get_untracked().is_some()
            || c.lightbox.with_untracked(Option::is_some)
            || c.me_menu.get_untracked();
        if popup {
            c.ctx_menu.set(None);
            c.picker.set(None);
            c.lightbox.set(None);
            c.me_menu.set(false);
            return;
        }
        // Inviting to a call is over everything else, a nested dialog too: it comes from the call
        // window. This handler is the first of the window's, and the dialogs under it do not hear Esc.
        if c.call_invite.with_untracked(Option::is_some) {
            e.stop_immediate_propagation();
            c.call_invite.set(None);
            return;
        }
        // An emoji picker, a nested dialog or the search results close themselves, leaving the
        // dialog or pane under them open.
        // Not ones kept hidden, as a dialog opened from channel details under a profile opened from them.
        if crate::modal::visible(".emoji-picker, .modal-backdrop.nested, .search-results") {
            return;
        }
        if c.sticker_preview.with_untracked(Option::is_some) {
            c.sticker_preview.set(None);
        } else if c.adding_emoji.get_untracked() {
            c.adding_emoji.set(false);
        } else if scheduled::close_dialog(c) {
        } else if c.confirm_meeting.with_untracked(Option::is_some) {
            c.confirm_meeting.set(None);
        } else if c.join_link.with_untracked(Option::is_some) {
            // While joining, the dialog waits for the answer.
            if !ops::joining_link() {
                c.join_link.set(None);
            }
        } else if c.confirm_delete.with_untracked(Option::is_some) {
            c.confirm_delete.set(None);
        } else if c.confirm_leave.with_untracked(Option::is_some) {
            c.confirm_leave.set(None);
        } else if c.audience.with_untracked(Option::is_some) {
            c.audience.set(None);
        } else if c.folder_edit.with_untracked(Option::is_some) {
            c.folder_edit.set(None);
        } else if c.browsing.get_untracked() {
            c.browsing.set(false);
        } else if c.forwarding.with_untracked(Option::is_some) {
            c.forwarding.set(None);
        } else if c.status_dialog.get_untracked() {
            c.status_dialog.set(false);
        } else if c.new_message.get_untracked() {
            c.new_message.set(false);
        } else if c.creating_channel.get_untracked().is_some() {
            c.creating_channel.set(None);
        } else if c.panes.with_untracked(|p| matches!(p.last(), Some(Pane::Details(_)))) {
            ops::close_details(c);
        } else if c.prefs.get_untracked() {
            c.prefs.set(false);
        } else if c.about.get_untracked() {
            c.about.set(false);
        } else if c.bug_report.get_untracked() {
            c.bug_report.set(false);
        } else if c.date_picker.with_untracked(Option::is_some) {
            c.date_picker.set(None);
        } else if !c.pane_under.get_untracked()
            && c.panes.with_untracked(|p| matches!(p.last(), Some(Pane::Profile(_))))
        {
            // Back to the thread or the details under the profile, as with its "×".
            ops::close_profile(c);
        } else if c.editing.with_untracked(Option::is_some) {
            return;
        } else if drafts::cancel_reply(c) {
        } else if !c.pane_under.get_untracked() && c.panes.with_untracked(|p| matches!(p.as_slice(), [Pane::Thread(_)]))
        {
            // Nothing else to close: the thread, as with its "×". What was typed stays in the drafts.
            ops::close_thread(c);
        } else {
            return;
        }
        e.prevent_default();
    });

    // The right-click menu closes on a click outside it, on scroll and when the window loses focus.
    let inside = |e: &web_sys::Event, sel: &str| {
        e.target()
            .and_then(|t| wasm_bindgen::JsCast::dyn_into::<web_sys::Element>(t).ok())
            .and_then(|el| el.closest(sel).ok().flatten())
            .is_some()
    };
    let close_menu = move |e: &web_sys::Event| {
        if !inside(e, ".ctx-menu") {
            c.ctx_menu.set(None);
        }
    };
    // In the bubble phase, so that a menu's own button, which stops the press, toggles it.
    scoped_window_listener(ev::mousedown, move |e| close_menu(&e));
    scoped_window_listener_capture(ev::mousedown, move |e| {
        // A press on the drag area of the in-app title bar never bubbles: Tauri's drag script stops it.
        if titlebar::drag_press(&e) {
            close_menu(&e);
        }
        // The avatar menu on any press outside it, also one whose button stops it; its own button toggles it.
        if c.me_menu.get_untracked() && !inside(&e, ".me-menu, .rail-me") {
            c.me_menu.set(false);
        }
    });
    scoped_window_listener(ev::wheel, move |e| {
        // Itself it scrolls, when it is taller than the window.
        if c.ctx_menu.with_untracked(Option::is_some) && !inside(&e, ".ctx-menu") {
            c.ctx_menu.set(None);
        }
    });
    scoped_window_listener(ev::blur, move |_| c.ctx_menu.set(None));
    // The open chat is read once its messages are on screen, and its thread once that shows; back
    // from a page of the Home view, the chat is visited anew.
    Effect::new(move |was: Option<ops::Front>| {
        ops::track_front(c);
        let now = ops::front(c);
        ops::front_changed(c, was.as_ref(), &now);
        now
    });
    scoped_window_listener(ev::focus, move |_| {
        ops::refresh_me(c);
        ops::read_end(c);
        ops::recount_soon(c);
    });
    scoped_window_listener(ev::resize, move |_| {
        c.ctx_menu.set(None);
        c.me_menu.set(false);
    });
    screen_hold::follow_window_size(c);
    crate::spelling::set_names(move || {
        let mut names = c.snap.with_untracked(|s| s.mention_names());
        // Also those picked from the directory, not known otherwise.
        c.drafts
            .with_untracked(|d| names.people.extend(d.values().flat_map(|d| d.picked.keys().cloned())));
        names
    });

    if live {
        ops::subscribe(c);
        ops::bootstrap(c, true);
    } else {
        #[cfg(feature = "demo")]
        show_demo(c);
    }
    // Only these two settings rebuild the whole view; the others are read where they apply.
    let lang_clock = Memo::new(move |_| c.settings.with(|s| (s.lang, s.clock24)));
    let lang = Memo::new(move |_| c.settings.with(|s| s.lang));
    // The screen of a start with no connection follows its reason itself: an update check on it goes on.
    let phase = Memo::new_with_compare(
        move |_| c.phase.get(),
        |was, now| !matches!((was, now), (Some(Phase::Offline { .. }), Some(Phase::Offline { .. }))),
    );
    view! {
        {move || {
            // Language and time format before building the view: effects run only after rendering.
            let (lang, clock24) = lang_clock.get();
            set_locale(lang, clock24);
            match phase.get() {
            Phase::Ready => view! { <Workspace/> }.into_any(),
            Phase::Loading(text) => view! { <Splash text=text/> }.into_any(),
            Phase::Login { reason, retry } => view! { <LoginScreen reason=reason can_retry=retry.is_some()/> }.into_any(),
            Phase::Offline { .. } => view! { <OfflineScreen/> }.into_any(),
            }
        }}
        <HoverTip/>
        <Show when=move || c.about.get()>
            <AboutDialog/>
        </Show>
        {move || c.bug_report.get().then(|| view! { <BugReportDialog/> })}
        {move || c.date_picker.get().map(|day| view! { <dates::DatePickerDialog initial=day/> })}
        {move || c.creating_channel.get().map(|to| view! { <CreateChannelDialog to=to/> })}
        {move || c.new_message.get().then(|| view! { <NewMessageDialog/> })}
        {move || c.forwarding.get().map(|m| view! { <ForwardDialog msg=m/> })}
        {move || c.audience.get().map(|m| view! { <AudienceDialog msg=m/> })}
        {move || c.browsing.get().then(|| view! { <BrowseChannelsDialog/> })}
        {move || c.status_dialog.get().then(|| view! { <StatusDialog/> })}
        // The current chat's details: hidden, not closed, while a profile opened from them is over them.
        {
            let open = Memo::new(move |_| c.details.with(Option::is_some));
            let covered = move || c.panes.with(|p| !matches!(p.last(), Some(Pane::Details(_))));
            move || {
                c.current.track();
                open.get().then(|| {
                    crate::modal::hide_overlays_while(Signal::derive(covered));
                    view! { <div hidden=covered><ChannelDetailsDialog/></div> }
                })
            }
        }
        // Over the details: "Invite" comes from the call window, whatever the main one shows.
        {move || c.call_invite.get().map(|to| view! { <CallInviteDialog to=to/> })}
        {move || {
            // Recreate the dialog when the language changes, and only then: another preference keeps
            // the focus on its control. The selected section is kept in `pref_tab`.
            crate::i18n::set_current(lang.get());
            c.prefs.get().then(|| view! { <PreferencesDialog/> })
        }}
        <Show when=move || c.confirm_delete.get().is_some()>
            <DeleteDialog/>
        </Show>
        {move || c.confirm_leave.get().map(|id| view! { <LeaveDialog id=id/> })}
        {move || c.schedule_pick.get().map(|pick| view! { <scheduled::ScheduleDialog pick=pick/> })}
        {move || c.scheduled_edit.get().map(|msg| view! { <scheduled::ScheduledTextDialog msg=msg/> })}
        {move || c.scheduled_delete.get().map(|msg| view! { <scheduled::DeleteScheduledDialog msg=msg/> })}
        {move || c.folder_edit.get().map(|edit| view! { <FolderDialog edit=edit/> })}
        {move || c.sticker_preview.get().map(|id| view! { <crate::stickers::PackDialog id/> })}
        {move || c.adding_emoji.get().then(|| view! { <AddEmojiDialog/> })}
        {move || c.confirm_meeting.get().map(|url| view! { <text::ConfirmMeetingDialog url=url/> })}
        {move || {
            let ready = c.phase.with(|p| *p == Phase::Ready);
            c.join_link.get().filter(|_| ready).map(|offer| view! { <JoinLinkDialog offer=offer/> })
        }}
        // What an agent wants of the user: what waits is under what is over it.
        {
            let asks = Memo::new(move |_| plugin_access::asked_first(c));
            // A dialog of its own for each, made anew: nothing of one (what was in sight, what is pressed) is
            // another's.
            view! {
                <For each=move || asks.get() key=|ask| ask.number let:ask>
                    <plugin_access::AskDialog ask=ask/>
                </For>
            }
        }
        {
            let question = Memo::new(move |_| agent_ask::number(c));
            view! {
                <For each=move || question.get() key=|number| *number let:number>
                    <agent_ask::AgentDialog number=number/>
                </For>
            }
        }
        {
            let waits = Memo::new(move |_| outgoing::first(c));
            view! {
                <For each=move || waits.get() key=|m| m.number let:m>
                    <outgoing::OutgoingDialog message=m/>
                </For>
            }
        }
        <Show when=move || c.ring.with(Option::is_some)>
            <crate::ring::RingDialog ring=c.ring/>
        </Show>
        // Toasts stack at the bottom instead of covering each other.
        <div class="toasts">
            {move || c.error.get().map(|e| view! {
                <div class="toast" on:click=move |_| c.error.set(None)>{e}</div>
            })}
            {move || c.notice.get().map(|e| view! {
                <div class="toast ok" on:click=move |_| c.notice.set(None)>{e}</div>
            })}
        </div>
        <Show when=move || c.lightbox.with(Option::is_some)>
            <viewer::Viewer/>
        </Show>
        <downloads::DownloadCards/>
        <hint_card::HintCard/>
    }
}

#[component]
fn Splash(text: &'static str) -> impl IntoView {
    let c = ctx();
    view! {
        <div class="window center">
            <Show when=move || is_custom(c)>
                <TitleBarStrip/>
            </Show>
            <div class="splash">
                <div class="spinner"></div>
                <p>{text}</p>
            </div>
        </div>
    }
}

#[component]
fn LoginScreen(reason: Option<String>, can_retry: bool) -> impl IntoView {
    let c = ctx();
    let start = move |_| {
        if !matches!(c.phase.get_untracked(), Phase::Login { .. }) {
            return;
        }
        ops::login(c);
    };
    view! {
        <div class="window center">
            <Show when=move || is_custom(c)>
                <TitleBarStrip/>
            </Show>
            <div class="login-card">
                <img class="login-logo" src="app-icon.png" alt=""/>
                <h1>{tr().app_name}</h1>
                <p class="login-sub">{tr().unofficial_client}</p>
                {reason.map(|r| view! { <p class="login-error">{r}</p> })}
                {can_retry.then(|| view! {
                    <button class="btn login-retry" on:click=move |_| ops::bootstrap(c, false)>{tr().login_try_again}</button>
                })}
                <button class="login-btn" on:click=start>{tr().login_button}</button>
                <p class="login-note">
                    {tr().login_note_password}
                </p>
                <p class="login-note">
                    {tr().login_note_unofficial}
                </p>
                <LoginUpdate/>
            </div>
        </div>
    }
}

/// The start has not connected, though there is a session: the backend goes on connecting, and the chats
/// open by themselves (#182).
#[component]
fn OfflineScreen() -> impl IntoView {
    let c = ctx();
    let reason = move || {
        c.phase.with(|p| match p {
            Phase::Offline { reason } => reason.clone(),
            _ => String::new(),
        })
    };
    // Till the attempt fails, which tells the reason again.
    let trying = RwSignal::new(false);
    Effect::new(move |_| {
        c.phase.track();
        trying.set(false);
    });
    view! {
        <div class="window center">
            <Show when=move || is_custom(c)>
                <TitleBarStrip/>
            </Show>
            <div class="login-card">
                <img class="login-logo" src="app-icon.png" alt=""/>
                <h1>{tr().app_name}</h1>
                <p class="login-sub" role="status">{tr().login_offline}</p>
                <p class="login-error">{reason}</p>
                <button class="login-btn login-retry" on:click=move |_| {
                    trying.set(true);
                    ops::connect_now(c);
                }>{move || if trying.get() { tr().connecting } else { tr().login_try_now }}</button>
                <button class="btn" on:click=move |_| {
                    if matches!(c.phase.get_untracked(), Phase::Offline { .. }) {
                        ops::login(c);
                    }
                }>{tr().login_anew}</button>
                <LoginUpdate/>
            </div>
        </div>
    }
}

/// Signing in or connecting may break after a change on the Telemost side, while the fix is already out: the
/// update does not need a session (#47).
#[component]
fn LoginUpdate() -> impl IntoView {
    view! {
        <div class="login-update">
            <p>{tr().version(env!("CARGO_PKG_VERSION"))}</p>
            <UpdateActions login=true/>
        </div>
    }
}

#[component]
fn Workspace() -> impl IntoView {
    let c = ctx();
    let pane_open = move || (c.thread.get().is_some() || c.profile.get().is_some()) && !c.pane_under.get();
    // Here, not with the field of the chat: a thread takes files where the chat has no field.
    crate::compose::attach_dropped(c);
    view! {
        <div class=move || {
            if c.dragging.get().is_some() {
                "window dragging"
            } else if c.chat_drag.with(|d| d.as_ref().is_some_and(|d| d.active && !d.dropped)) {
                "window chat-dragging"
            } else if c.section_drag.with(|d| d.as_ref().is_some_and(|d| d.active && !d.dropped)) {
                "window section-dragging"
            } else {
                "window"
            }
        }>
            <TopBar/>
            <div class="body">
                <Rail/>
                <div class=move || if c.pane_full.get() { "card pane-full" } else { "card" }
                    style=("--pane-w", move || c.pane_w.get().map(|w| format!("{w:.0}px")))>
                    <Sidebar/>
                    <div class="resizer" title=tr().drag_to_resize
                        on:mousedown=move |e| { e.prevent_default(); c.dragging.set(Some(Drag::Sidebar)); }></div>
                    <div class="workspace-content">
                        <Show when=move || !c.online.get()>
                            <div class="offline-banner" role="status">{tr().offline}</div>
                        </Show>
                        <div class="workspace-panes">
                            <main class="main">
                                {move || if c.view.get() == ViewMode::Drafts {
                                    view! { <DraftsView/> }.into_any()
                                } else if c.view.get() == ViewMode::Threads {
                                    view! { <ThreadsView/> }.into_any()
                                } else if c.view.get() == ViewMode::PluginChat {
                                    view! { <PluginChatView/> }.into_any()
                                } else {
                                    view! {
                                        <ChannelHeader/>
                                        {move || match c.chat_tab.get() {
                                            ChatTab::Pins => view! { <PinsView/> }.into_any(),
                                            ChatTab::Files => view! { <FilesView/> }.into_any(),
                                            // The backdrop goes behind the field too, which is over it.
                                            ChatTab::Messages => view! {
                                                <div class="chat-body"><backdrop::Behind/><MessageList/><Composer/></div>
                                            }.into_any(),
                                        }}
                                    }.into_any()
                                }}
                            </main>
                            <Show when=pane_open>
                                <div class="resizer pane-resizer" title=tr().drag_to_resize
                                    on:mousedown=move |e| { e.prevent_default(); c.dragging.set(Some(Drag::Thread)); }></div>
                                {move || if c.profile.get().is_some() {
                                    view! { <ProfilePane/> }.into_any()
                                } else {
                                    view! { <ThreadPane/> }.into_any()
                                }}
                            </Show>
                        </div>
                    </div>
                </div>
            </div>
            {move || c.ctx_menu.get().map(|menu| view! { <ContextMenu menu=menu/> })}
        </div>
    }
}

/// Has `look` run once nothing is over the messages of the open chat, or over its thread (`thread`), any
/// more (see `ops::uncovered`).
fn on_uncovered(c: Ctx, thread: bool, look: impl Fn() + 'static) {
    Effect::new(move |was: Option<bool>| {
        let now = ops::uncovered(c, thread);
        if now && was == Some(false) {
            look();
        }
        now
    });
}

/// The width of the window, in pixels.
fn window_width() -> f64 {
    window().inner_width().ok().and_then(|v| v.as_f64()).unwrap_or(1280.0)
}

/// A window event listener that lives as long as the component that adds it.
pub(crate) fn scoped_window_listener<E: ev::EventDescriptor + 'static>(event: E, cb: impl Fn(E::EventType) + 'static)
where
    E::EventType: wasm_bindgen::JsCast,
{
    let handle = leptos::__reexports::send_wrapper::SendWrapper::new(window_event_listener(event, cb));
    on_cleanup(move || handle.take().remove());
}

/// A window event listener in the capture phase: it sees presses before the drag region stops them.
pub(crate) fn scoped_window_listener_capture<E: ev::EventDescriptor + 'static>(
    event: E,
    cb: impl Fn(E::EventType) + 'static,
) where
    E::EventType: wasm_bindgen::JsCast,
{
    #[cfg(target_arch = "wasm32")]
    {
        use wasm_bindgen::JsCast as _;
        let name = event.name().to_string();
        let closure = wasm_bindgen::closure::Closure::<dyn FnMut(web_sys::Event)>::new(move |event: web_sys::Event| {
            cb(event.unchecked_into::<E::EventType>());
        });
        let _ = window().add_event_listener_with_callback_and_bool(&name, closure.as_ref().unchecked_ref(), true);
        let handle = leptos::__reexports::send_wrapper::SendWrapper::new((closure, name));
        on_cleanup(move || {
            let (closure, name) = handle.take();
            let _ =
                window().remove_event_listener_with_callback_and_bool(&name, closure.as_ref().unchecked_ref(), true);
        });
    }
    #[cfg(not(target_arch = "wasm32"))]
    let _ = (event, cb);
}
