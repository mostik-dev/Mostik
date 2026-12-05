//! The main window: `App` sets up the shared state and its effects and shows the login screen, the
//! splash or the workspace with the dialogs over it. The parts of the window are in the submodules.

mod agent_ask;
mod avatar;
mod composer;
mod dates;
mod dialogs;
mod downloads;
pub(crate) mod drafts;
mod feed;
mod field;
mod file_kind;
mod files;
mod hint_card;
mod info_sign;
mod menus;
mod message;
mod org;
mod outgoing;
mod plugin_access;
mod plugin_chat;
mod plugin_page;
mod plugin_picks;
mod plugins;
mod preferences;
mod profile;
mod rail;
mod sidebar;
mod state;
mod text;
mod topbar;
mod viewer;
mod views;
mod voice;

use std::collections::HashSet;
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
pub(crate) use field::{place_caret, selection, wrap_selection};
pub(crate) use org::current_org;
pub use org::org_key;
pub use state::{ChatTab, Ctx, Detached, DetailsTab, ListPlace, Phase, ViewMode};
pub(crate) use voice::ended as voice_ended;

use avatar::HoverTip;
use composer::Composer;
use dialogs::{
    AboutDialog, AudienceDialog, BrowseChannelsDialog, BugReportDialog, CallLinkDialog, ChannelDetailsDialog,
    CreateChannelDialog, DeleteDialog, FolderDialog, ForwardDialog, LeaveDialog, NewMessageDialog,
};
use feed::{ChannelHeader, MessageList, PinsView};
use files::FilesView;
use menus::ContextMenu;
use org::ORG_KEY;
use plugin_chat::PluginChatView;
pub(crate) use plugin_chat::open_plugin_chat;
use preferences::{AddEmojiDialog, PrefTab, PreferencesDialog, UpdateActions};
use profile::{ProfilePane, StatusDialog};
use rail::Rail;
use sidebar::{Sidebar, chat_drag_to, chat_drop};
use state::{
    Drag, MAIN_MIN, RAIL_W, SIDEBAR_RANGE, THREAD_MIN, apply_settings, close_menus, ctx, empty_snapshot, set_locale,
    store_width, stored_width,
};
use topbar::TopBar;
use views::{DraftsView, ThreadPane, ThreadsView};

#[cfg(feature = "demo")]
use state::show_demo;

#[component]
pub fn App() -> impl IntoView {
    let live = bridge::available();
    let snap = RwSignal::new(empty_snapshot());
    let org = RwSignal::new(storage::get(ORG_KEY).and_then(|v| v.parse().ok()));
    let folder_list = Memo::new(move |_| {
        let chosen = org.get();
        snap.with(|s| {
            let key = org_key(s, chosen);
            s.folders
                .iter()
                .filter(|f| f.org == key)
                .map(folders::from_telemost)
                .collect::<folders::Folders>()
        })
    });
    let settings = RwSignal::new(Settings::load());
    let c = Ctx {
        snap,
        current: RwSignal::new(ChatId(String::new())),
        thread: RwSignal::new(None),
        collapsed: RwSignal::new(crate::opened::load_collapsed()),
        sb_query: RwSignal::new(String::new()),
        about: RwSignal::new(false),
        bug_report: RwSignal::new(false),
        call_link: RwSignal::new(None),
        update: RwSignal::new(bridge::UpdateStatus::None),
        live,
        phase: RwSignal::new(Phase::Loading(tr().connecting)),
        online: RwSignal::new(true),
        typing: RwSignal::new(vec![]),
        last_typing: RwSignal::new(0.0),
        exhausted: RwSignal::new(HashSet::new()),
        loading_older: RwSignal::new(Default::default()),
        detached: RwSignal::new(None),
        loading_newer: RwSignal::new(false),
        jumping: RwSignal::new(None),
        place: RwSignal::new(None),
        date_picker: RwSignal::new(None),
        editing: RwSignal::new(None),
        editing_in_thread: RwSignal::new(false),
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
        hold_unread: RwSignal::new(None),
        forwarding: RwSignal::new(None),
        chat_tab: RwSignal::new(ChatTab::Messages),
        browsing: RwSignal::new(false),
        settings,
        status_dialog: RwSignal::new(false),
        pending_files: RwSignal::new(std::collections::HashMap::new()),
        outbox: RwSignal::new(vec![]),
        new_message: RwSignal::new(false),
        creating_channel: RwSignal::new(None),
        details: RwSignal::new(None),
        view: RwSignal::new(ViewMode::Home),
        drafts: RwSignal::new(drafts::load()),
        profile: RwSignal::new(None),
        profiles: RwSignal::new(std::collections::HashMap::new()),
        pref_tab: RwSignal::new(PrefTab::Notifications),
        hinted: RwSignal::new(None),
        sidebar_w: RwSignal::new(stored_width("mostik.sidebar_w", 270.0)),
        thread_w: RwSignal::new(stored_width("mostik.thread_w", 400.0)),
        dragging: RwSignal::new(None),
        chat_order: RwSignal::new(order::load()),
        chat_drag: RwSignal::new(None),
        prefs: RwSignal::new(false),
        search: RwSignal::new(String::new()),
        now: RwSignal::new(js_sys::Date::now()),
        call: RwSignal::new(None),
        ring: RwSignal::new(None),
        active_calls: Memo::new(move |_| snap.with(Snapshot::active_calls)),
        meetings: RwSignal::new(Default::default()),
        threads: RwSignal::new(vec![]),
        picked: RwSignal::new(Default::default()),
        deleted: RwSignal::new(Default::default()),
        older_changed: RwSignal::new(None),
        hidden: RwSignal::new(hidden::load()),
        kept: RwSignal::new(hidden::load_kept()),
        folders: folder_list,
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
        audience: RwSignal::new(None),
        voice: RwSignal::new(None),
        voice_clock: RwSignal::new(0.0),
        plugins: RwSignal::new(Default::default()),
        plugin_chat: RwSignal::new(None),
        plugin_chat_news: RwSignal::new(0),
        plugin_stream: RwSignal::new(Vec::new()),
        plugins_known: RwSignal::new(!live),
        offers: RwSignal::new(vec![]),
    };
    provide_context(c);
    apply_settings(&c.settings.get_untracked());
    // Preferences: save, apply the language, time format and theme, and pass them to the backend.
    Effect::new(move |_| {
        let st = c.settings.get();
        st.save();
        apply_settings(&st);
        if c.live {
            spawn_local(async move {
                let _ = bridge::set_preferences(&st).await;
                let _ = bridge::set_auto_update(st.auto_update).await;
            });
        }
    });
    set_interval(move || c.now.set(js_sys::Date::now()), Duration::from_secs(1));
    set_interval(move || voice::tick(c), Duration::from_millis(100));
    // A notification pause ends by itself: Telemost says nothing then.
    Effect::new(move |_| {
        let now = (c.now.get() * 1000.0) as Timestamp;
        if c.snap.with_untracked(|s| s.paused.is_some_and(|p| !p.active_at(now))) {
            c.snap.update(|s| {
                s.paused = None;
                let me = s.me.clone();
                if let Some(u) = s.users.iter_mut().find(|u| u.id == me)
                    && u.availability == Availability::DoNotDisturb
                {
                    u.availability = Availability::Default;
                }
            });
        }
    });
    // Colleagues' presence: the subscription lives 10 minutes and is renewed a minute before it
    // ends; meanwhile changes come as pushes. Leaving is not pushed: a person whose last
    // `Heartbeat` is too old turns gray locally.
    set_interval(
        move || {
            if c.phase.get_untracked() == Phase::Ready {
                ops::refresh_presence(c)
            }
        },
        Duration::from_secs(9 * 60),
    );
    set_interval(move || ops::expire_presence(c), Duration::from_secs(60));
    Effect::new(move |_| c.drafts.with(drafts::save));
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
    // An edit opened in the thread pane ends when the pane closes or shows another thread: its
    // editor is gone, and an invisible edit would keep Esc from cancelling a reply. Its text stays
    // in the drafts, as when another editor opens.
    Effect::new(move |_| {
        let (thread, chat) = (c.thread.get(), c.current.get());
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
        let local = folders::take_local();
        if !local.is_empty() {
            ops::change_folders(c, move |list| {
                for f in local {
                    match list.iter_mut().find(|x| x.name == f.name) {
                        Some(x) => {
                            for id in f.chats {
                                if !x.chats.contains(&id) {
                                    x.chats.push(id);
                                }
                            }
                        }
                        None => list.push(folders::Folder {
                            id: folders::new_id(list, ops::random_u64()),
                            ..f
                        }),
                    }
                }
            });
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
        let unread: u32 = c
            .snap
            .with(|s| s.chats.iter().filter(|ch| !ch.muted).map(|ch| ch.unread.min(1)).sum());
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
    Effect::new(move |_| {
        let Some((_, ts)) = c.highlight.get() else { return };
        fn scroll_to(ts: Timestamp, tries: u32) {
            let found = document()
                .query_selector_all(&format!(".msg[data-ts=\"{ts}\"]"))
                .ok()
                .and_then(|list| list.item(list.length().saturating_sub(1)))
                .and_then(|n| wasm_bindgen::JsCast::dyn_into::<web_sys::Element>(n).ok());
            match found {
                Some(el) => {
                    let opts = web_sys::ScrollIntoViewOptions::new();
                    opts.set_block(web_sys::ScrollLogicalPosition::Center);
                    el.scroll_into_view_with_scroll_into_view_options(&opts);
                }
                None if tries < 25 => set_timeout(move || scroll_to(ts, tries + 1), Duration::from_millis(200)),
                None => {}
            }
        }
        request_animation_frame(move || scroll_to(ts, 0));
        set_timeout(
            move || {
                if c.highlight.get_untracked().is_some_and(|(_, t)| t == ts) {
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
        let total = window().inner_width().ok().and_then(|v| v.as_f64()).unwrap_or(1280.0);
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
    // Listen to both pointer and mouse events: some environments send only one kind.
    scoped_window_listener(ev::pointermove, move |e| {
        drag_to(e.client_x() as f64);
        chat_drag_to(c, &e);
    });
    scoped_window_listener(ev::mousemove, move |e| {
        drag_to(e.client_x() as f64);
        chat_drag_to(c, &e);
    });
    scoped_window_listener(ev::pointerup, move |_| {
        drag_end();
        chat_drop(c);
    });
    scoped_window_listener(ev::mouseup, move |_| {
        drag_end();
        chat_drop(c);
    });

    // Ctrl+= / Ctrl+- / Ctrl+0 zoom, Ctrl+, opens Preferences, as in Slack; Cmd on macOS. Or the
    // keys the user gave them (see [`crate::keys`]).
    scoped_window_listener(ev::keydown, move |e| {
        use crate::keys::{Action, pressed};
        if pressed(&e, Action::Preferences) {
            e.prevent_default();
            close_menus(c);
            c.me_menu.set(false);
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
        // An emoji picker or a nested dialog closes itself, leaving the dialog under it open.
        if document()
            .query_selector(".emoji-picker, .modal-backdrop.nested")
            .ok()
            .flatten()
            .is_some()
        {
            return;
        }
        if c.adding_emoji.get_untracked() {
            c.adding_emoji.set(false);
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
        } else if c.details.get_untracked().is_some() {
            c.details.set(None);
        } else if c.prefs.get_untracked() {
            c.prefs.set(false);
        } else if c.about.get_untracked() {
            c.about.set(false);
        } else if c.bug_report.get_untracked() {
            c.bug_report.set(false);
        } else if c.call_link.with_untracked(Option::is_some) {
            c.call_link.set(None);
        } else if c.date_picker.with_untracked(Option::is_some) {
            c.date_picker.set(None);
        } else if c.editing.with_untracked(Option::is_none) && drafts::cancel_reply(c) {
        } else {
            return;
        }
        e.prevent_default();
    });

    // The right-click menu closes on a click outside it, on scroll and when the window loses focus.
    scoped_window_listener(ev::mousedown, move |e| {
        let inside = |sel: &str| {
            e.target()
                .and_then(|t| wasm_bindgen::JsCast::dyn_into::<web_sys::Element>(t).ok())
                .and_then(|el| el.closest(sel).ok().flatten())
                .is_some()
        };
        if !inside(".ctx-menu") {
            c.ctx_menu.set(None);
        }
        // The avatar menu too; its own button toggles it.
        if c.me_menu.get_untracked() && !inside(".me-menu, .rail-me") {
            c.me_menu.set(false);
        }
    });
    scoped_window_listener(ev::wheel, move |e| {
        // Its part of plugins scrolls.
        let target = e
            .target()
            .and_then(|t| wasm_bindgen::JsCast::dyn_into::<web_sys::Element>(t).ok());
        if target.is_none_or(|t| t.closest(".plugin-items").ok().flatten().is_none()) {
            c.ctx_menu.set(None);
        }
    });
    scoped_window_listener(ev::blur, move |_| c.ctx_menu.set(None));
    scoped_window_listener(ev::focus, move |_| {
        ops::refresh_me(c);
        ops::read_in_sight(c);
        ops::recount_soon(c);
    });
    scoped_window_listener(ev::resize, move |_| c.ctx_menu.set(None));

    if live {
        ops::subscribe(c);
        spawn_local(async move { ops::apply_boot(c, bridge::bootstrap().await) });
    } else {
        #[cfg(feature = "demo")]
        show_demo(c);
    }
    // Only these two settings rebuild the whole view; the others are read where they apply.
    let lang_clock = Memo::new(move |_| c.settings.with(|s| (s.lang, s.clock24)));
    let lang = Memo::new(move |_| c.settings.with(|s| s.lang));
    view! {
        {move || {
            // Language and time format before building the view: effects run only after rendering.
            let (lang, clock24) = lang_clock.get();
            set_locale(lang, clock24);
            let phase = c.phase.get();
            match phase {
            Phase::Ready => view! { <Workspace/> }.into_any(),
            Phase::Loading(text) => view! { <Splash text=text/> }.into_any(),
            Phase::Login { reason } => view! { <LoginScreen reason=reason/> }.into_any(),
            }
        }}
        <HoverTip/>
        <Show when=move || c.about.get()>
            <AboutDialog/>
        </Show>
        {move || c.bug_report.get().then(|| view! { <BugReportDialog/> })}
        {move || c.call_link.get().map(|(url, why)| view! { <CallLinkDialog url=url why=why/> })}
        {move || c.date_picker.get().map(|day| view! { <dates::DatePickerDialog initial=day/> })}
        {move || c.creating_channel.get().map(|to| view! { <CreateChannelDialog to=to/> })}
        {move || c.new_message.get().then(|| view! { <NewMessageDialog/> })}
        {move || c.forwarding.get().map(|m| view! { <ForwardDialog msg=m/> })}
        {move || c.audience.get().map(|m| view! { <AudienceDialog msg=m/> })}
        {move || c.browsing.get().then(|| view! { <BrowseChannelsDialog/> })}
        {move || c.status_dialog.get().then(|| view! { <StatusDialog/> })}
        {move || c.details.get().map(|tab| view! { <ChannelDetailsDialog initial=tab/> })}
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
        {move || c.folder_edit.get().map(|edit| view! { <FolderDialog edit=edit/> })}
        {move || c.adding_emoji.get().then(|| view! { <AddEmojiDialog/> })}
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
    view! {
        <div class="window center">
            <div class="splash">
                <div class="spinner"></div>
                <p>{text}</p>
            </div>
        </div>
    }
}

#[component]
fn LoginScreen(reason: Option<String>) -> impl IntoView {
    let c = ctx();
    let start = move |_| {
        c.phase.set(Phase::Loading(tr().finish_login));
        spawn_local(async move { ops::apply_boot(c, bridge::login().await) });
    };
    view! {
        <div class="window center">
            <div class="login-card">
                <img class="login-logo" src="app-icon.png" alt=""/>
                <h1>{tr().app_name}</h1>
                <p class="login-sub">{tr().unofficial_client}</p>
                {reason.map(|r| view! { <p class="login-error">{r}</p> })}
                <button class="login-btn" on:click=start>{tr().login_button}</button>
                <p class="login-note">
                    {tr().login_note_password}
                </p>
                <p class="login-note">
                    {tr().login_note_unofficial}
                </p>
                // Sign-in may break after a change on the Telemost side, while the fix is already
                // out: the update does not need a session (#47).
                <div class="login-update">
                    <p>{tr().version(env!("CARGO_PKG_VERSION"))}</p>
                    <UpdateActions login=true/>
                </div>
            </div>
        </div>
    }
}

#[component]
fn Workspace() -> impl IntoView {
    let c = ctx();
    let inner_width = || window().inner_width().ok().and_then(|v| v.as_f64()).unwrap_or(1280.0);
    let win_w = RwSignal::new(inner_width());
    scoped_window_listener(ev::resize, move |_| win_w.set(inner_width()));
    // The right pane gives way to the messages down to MAIN_MIN, then down to THREAD_MIN itself;
    // when even that does not fit (a narrow window), it takes the whole column in place of the chat.
    let pane_w = Memo::new(move |_| {
        // The card's margin and the two resizers.
        let room = win_w.get() - RAIL_W - c.sidebar_w.get() - 12.0;
        let wanted = c.thread_w.get();
        if room - wanted >= MAIN_MIN {
            Some(wanted)
        } else if room - MAIN_MIN >= THREAD_MIN {
            Some(room - MAIN_MIN)
        } else {
            None
        }
    });
    let pane_open = move || c.thread.get().is_some() || c.profile.get().is_some();
    view! {
        <div class=move || {
            if c.dragging.get().is_some() {
                "window dragging"
            } else if c.chat_drag.with(|d| d.as_ref().is_some_and(|d| d.active && !d.dropped)) {
                "window chat-dragging"
            } else {
                "window"
            }
        }>
            <TopBar/>
            <div class="body">
                <Rail/>
                <div class=move || if pane_open() && pane_w.get().is_none() { "card pane-full" } else { "card" }
                    style=move || pane_w.get().map(|w| format!("--pane-w:{w:.0}px")).unwrap_or_default()>
                    <Sidebar/>
                    <div class="resizer" title=tr().drag_to_resize
                        on:mousedown=move |e| { e.prevent_default(); c.dragging.set(Some(Drag::Sidebar)); }></div>
                    <main class="main">
                        <Show when=move || !c.online.get()>
                            <div class="offline-banner">{tr().offline}</div>
                        </Show>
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
                                    ChatTab::Messages => view! { <MessageList/><Composer/> }.into_any(),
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
            {move || c.ctx_menu.get().map(|menu| view! { <ContextMenu menu=menu/> })}
        </div>
    }
}

/// A window event listener that lives as long as the component that adds it.
pub(crate) fn scoped_window_listener<E: ev::EventDescriptor + 'static>(event: E, cb: impl Fn(E::EventType) + 'static)
where
    E::EventType: wasm_bindgen::JsCast,
{
    let handle = leptos::__reexports::send_wrapper::SendWrapper::new(window_event_listener(event, cb));
    on_cleanup(move || handle.take().remove());
}
