//! The sidebar: "Find a conversation", the call bar, the sections with their chats, and dragging
//! chats between them.

use std::time::Duration;

use leptos::ev;
use leptos::html;
use leptos::prelude::*;
use mostik_core::*;

use crate::i18n::tr;
use crate::icons::{I, Icon};
use crate::settings::{SidebarFilter, SidebarSort};
use crate::{bridge, folders, hidden, ops, order};

use super::avatar::{Avatar, Mark, chat_face, chat_person, display_title, kind_icon, status_view};
use super::fit_name::FitName;
use super::menus::open_menu_below;
use super::org::{in_current_org, org_name};
use super::state::{
    ChatDrag, Ctx, CtxMenu, CtxTarget, DropAt, NewChannel, SectionDrag, SectionDrop, ViewMode, ctx,
};
use super::typing::typers;
use super::unread::MoreUnreads;
use super::views::{ActivityList, DmList};

/// How many followed threads have new replies, whatever the notifications of their chats.
fn unread_threads(list: &[FollowedThread]) -> usize {
    list.iter().filter(|t| t.counts_as_unread()).count()
}

#[component]
pub(super) fn Sidebar() -> impl IntoView {
    let c = ctx();
    let elsewhere = find_elsewhere(c);
    let thread_count = Memo::new(move |_| c.threads.with(|list| unread_threads(list)));
    let (list, body) = (NodeRef::<html::Div>::new(), NodeRef::<html::Div>::new());
    let moved = Trigger::new();
    view! {
        <aside class="sidebar" style:width=move || format!("{:.0}px", c.sidebar_w.get())>
            <div class="sb-header">
                <button class="ws-name" class:active=move || c.ctx_menu.with(|m| m.as_ref().is_some_and(|m| matches!(m.target, CtxTarget::Workspace)))
                    on:mousedown=|e| e.stop_propagation()
                    on:click=move |e| {
                        if c.ctx_menu.with_untracked(|m| m.as_ref().is_some_and(|m| matches!(m.target, CtxTarget::Workspace))) {
                            return c.ctx_menu.set(None);
                        }
                        open_menu_below(c, &e, CtxTarget::Workspace);
                    }>
                    <span>{move || org_name(c)}</span>
                    <Icon icon=I::ChevronDown size=14/>
                </button>
                <div class="sb-header-actions">
                    <button class="icon-btn sb-compose" title=tr().manage_sidebar
                        class:active=move || c.ctx_menu.with(|m| m.as_ref().is_some_and(|m| matches!(m.target, CtxTarget::SidebarPrefs)))
                        // No own mousedown-outside handling needed: a second click closes the menu itself.
                        on:mousedown=|e| e.stop_propagation()
                        on:click=move |e| {
                            if c.ctx_menu.with_untracked(|m| m.as_ref().is_some_and(|m| matches!(m.target, CtxTarget::SidebarPrefs))) {
                                return c.ctx_menu.set(None);
                            }
                            let Some(el) = e.current_target().and_then(|t| wasm_bindgen::JsCast::dyn_into::<web_sys::Element>(t).ok()) else { return };
                            let r = el.get_bounding_client_rect();
                            c.ctx_menu.set(Some(CtxMenu { x: r.left(), y: r.bottom() + 4.0, target: CtxTarget::SidebarPrefs }));
                        }>
                        <Icon icon=I::Gear/>
                    </button>
                    <button class="icon-btn sb-compose" title=tr().new_message on:click=move |_| c.new_message.set(true)>
                        <Icon icon=I::Compose/>
                    </button>
                </div>
            </div>
            <Show when=move || c.view.get() == ViewMode::Dms>
                <DmList/>
            </Show>
            <Show when=move || c.view.get() == ViewMode::Activity>
                <ActivityList/>
            </Show>
            <SidebarFind/>
            <div class="sb-list" class:hidden=move || matches!(c.view.get(), ViewMode::Dms | ViewMode::Activity)>
            <div class="sb-scroll" node_ref=list on:scroll=move |_| moved.notify()>
                <div node_ref=body>
                <div class="sb-quick" hidden=move || searching(c)>
                    {move || {
                        // Bold with the number of threads that have new replies, as in Slack.
                        let unread = thread_count.get();
                        let mut cls = String::from("sb-row");
                        if c.view.get() == ViewMode::Threads {
                            cls.push_str(" selected");
                        }
                        if unread > 0 {
                            cls.push_str(" unread");
                        }
                        view! {
                            <button class=cls on:click=move |_| ops::show_page(c, ViewMode::Threads)>
                                <span class="sb-icon"><Icon icon=I::Threads size=15/></span>
                                <span class="sb-name">{tr().threads}</span>
                                {(unread > 0).then(|| view! { <span class="badge">{unread}</span> })}
                            </button>
                        }
                    }}
                    <button class=move || if c.view.get() == ViewMode::Drafts { "sb-row selected" } else { "sb-row" }
                        on:click=move |_| ops::show_page(c, ViewMode::Drafts)>
                        <span class="sb-icon"><Icon icon=I::Send size=15/></span>
                        <span class="sb-name">{tr().drafts_and_sent}</span>
                        {move || {
                            let n = super::drafts::listed(&c.snap.read(), &c.drafts.read(), &c.outbox.read());
                            (n > 0).then(|| view! { <span class="sb-draft-count"><Icon icon=I::Compose size=13/>{n}</span> })
                        }}
                    </button>
                    <PluginChats/>
                </div>
                <For
                    each=move || c.sections.get()
                    // Not by the chats: a section reads them itself, so a new message reordering
                    // them does not build the whole section again.
                    key=|sec| (sec.id.clone(), sec.title.clone())
                    children=move |sec: Section| view! { <SidebarSection section=sec/> }
                />
                <Show when=move || searching(c) && !any_found(c) && elsewhere.with(|(ch, p)| ch.is_empty() && p.is_empty())>
                    <div class="sb-find-empty">{tr().no_conversations_found}</div>
                </Show>
                <FoundElsewhere found=elsewhere/>
                </div>
            </div>
            <Show when=move || !searching(c)>
                <MoreUnreads list=list body=body moved=moved/>
            </Show>
            </div>
            <CallBar/>
        </aside>
    }
}

/// Enter can open an existing chat or start a direct chat with a person. Joining a channel
/// takes an explicit activation of the Join button.
fn search_enter_target<T>(rows: impl IntoIterator<Item = (T, bool, bool)>) -> Option<T> {
    rows.into_iter()
        .find_map(|(row, own_chat, person)| (own_chat || person).then_some(row))
}

/// "Find a conversation", as in Slack: filters the sidebar sections by conversation name.
/// The down arrow focuses the first result and Escape clears the field.
#[component]
fn SidebarFind() -> impl IntoView {
    const ROWS: &str = ".sb-scroll .sb-row[data-chat], .sb-scroll .found-elsewhere .sb-row";
    let c = ctx();
    let field = NodeRef::<html::Input>::new();
    let as_row = |node| wasm_bindgen::JsCast::dyn_into::<web_sys::HtmlElement>(node).ok();
    let keydown = move |e: ev::KeyboardEvent| match e.key().as_str() {
        "Enter" => {
            e.prevent_default();
            let Ok(rows) = document().query_selector_all(ROWS) else {
                return;
            };
            let targets = (0..rows.length())
                .filter_map(|i| rows.item(i).and_then(as_row))
                .map(|row| {
                    let (own_chat, person) = (row.has_attribute("data-chat"), row.has_attribute("data-person"));
                    (row, own_chat, person)
                });
            if let Some(row) = search_enter_target(targets) {
                row.click();
            }
        }
        "ArrowDown" => {
            e.prevent_default();
            if let Some(row) = document()
                .query_selector(ROWS)
                .ok()
                .flatten()
                .map(Into::into)
                .and_then(as_row)
            {
                let _ = row.focus();
            }
        }
        "Escape" => {
            // The field's own Escape: it must not close whatever else is open.
            e.stop_propagation();
            if c.sb_query.with_untracked(String::is_empty) {
                if let Some(el) = field.get_untracked() {
                    let _ = el.blur();
                }
            } else {
                c.sb_query.set(String::new());
            }
        }
        _ => {}
    };
    view! {
        <div class="sb-find" class:hidden=move || matches!(c.view.get(), ViewMode::Dms | ViewMode::Activity)>
            <label class="sb-find-field">
                <Icon icon=I::FindList size=15/>
                <input node_ref=field type="text" placeholder=tr().find_conversation spellcheck="false" autocomplete="off"
                    prop:value=move || c.sb_query.get()
                    on:input=move |e| c.sb_query.set(event_target_value(&e))
                    on:keydown=keydown/>
                <Show when=move || searching(c)>
                    <button class="sb-find-clear" title=tr().clear_find on:click=move |_| {
                        c.sb_query.set(String::new());
                        if let Some(el) = field.get_untracked() {
                            let _ = el.focus();
                        }
                    }>
                        <Icon icon=I::X size=10/>
                    </button>
                </Show>
            </label>
        </div>
    }
}

/// The shortest "Find a conversation" text the directory is searched for.
const DIRECTORY_QUERY_MIN: usize = 2;

/// How many channels and how many people "Find a conversation" shows from the directory.
const DIRECTORY_HITS: usize = 8;

/// What "Find a conversation" finds in the organization beyond the sidebar, as Slack's quick
/// switcher does: public channels the user is not in and people without a direct chat yet. The
/// directory is asked a moment after the typing stops; what the list has meanwhile is left out.
fn find_elsewhere(c: Ctx) -> Memo<(Vec<Chat>, Vec<User>)> {
    // What was found, for which text and organization.
    let found: RwSignal<Option<(String, Option<u64>, mostik_ipc::DirectoryHits)>> = RwSignal::new(None);
    let seq = StoredValue::new(0u32);
    Effect::new(move |_| {
        let query = c.sb_query.with(|q| q.trim().to_owned());
        let org = c.org_now.with(|o| o.as_ref().map(|o| o.id));
        let n = seq.get_value() + 1;
        seq.set_value(n);
        if !c.live || query.chars().count() < DIRECTORY_QUERY_MIN {
            return;
        }
        set_timeout(
            move || {
                if seq.try_get_value() != Some(n) {
                    return;
                }
                leptos::task::spawn_local(async move {
                    let hits = bridge::search_directory(&query, org).await;
                    if seq.try_get_value() != Some(n) {
                        return;
                    }
                    match hits {
                        Ok(hits) => {
                            found.try_set(Some((query, org, hits)));
                        }
                        Err(e) => leptos::logging::warn!("directory search: {e}"),
                    }
                });
            },
            Duration::from_millis(300),
        );
    });
    Memo::new(move |_| {
        let query = c.sb_query.with(|q| q.trim().to_owned());
        let org = c.org_now.with(|o| o.as_ref().map(|o| o.id));
        found.with(|f| {
            let Some((_, _, hits)) = f.as_ref().filter(|(q, o, _)| *q == query && *o == org) else {
                return (vec![], vec![]);
            };
            c.snap.with(|s| {
                let chats = hits
                    .chats
                    .iter()
                    .filter(|ch| s.chat(&ch.id).is_none())
                    .take(DIRECTORY_HITS)
                    .cloned()
                    .collect();
                let people = hits
                    .people
                    .iter()
                    .filter(|u| u.id != s.me && !u.is_robot)
                    .filter(|u| {
                        !s.chats
                            .iter()
                            .any(|ch| matches!(&ch.kind, ChatKind::Direct { peer } if peer == &u.id))
                    })
                    .take(DIRECTORY_HITS)
                    .cloned()
                    .collect();
                (chats, people)
            })
        })
    })
}

/// The sections of [`find_elsewhere`]: "Channels you're not in", a click joins one, and
/// "People", a click opens a direct chat.
#[component]
fn FoundElsewhere(found: Memo<(Vec<Chat>, Vec<User>)>) -> impl IntoView {
    let c = ctx();
    let joining: RwSignal<Option<ChatId>> = RwSignal::new(None);
    let join = move |id: ChatId| {
        if joining.get_untracked().is_some() {
            return;
        }
        joining.set(Some(id.clone()));
        leptos::task::spawn_local(async move {
            match bridge::join_chat(&id.0).await {
                Ok(chat) => {
                    let id = ops::add_joined_channel(c.snap, c.kept, chat);
                    c.sb_query.set(String::new());
                    ops::open_chat(c, id);
                }
                Err(e) => ops::failed(c, tr().err_join, e),
            }
            joining.try_set(None);
        });
    };
    let head = |icon: I, title: &'static str| {
        view! {
            <div class="sb-section-head">
                <div class="sb-section-title with-icon">
                    <span class="sb-section-slot"><span class="sb-section-icon"><Icon icon=icon size=15/></span></span>
                    <FitName name=title.to_owned()/>
                </div>
            </div>
        }
    };
    view! {
        <Show when=move || searching(c) && found.with(|(ch, _)| !ch.is_empty())>
            <div class="sb-section found-elsewhere">
                {head(I::HashSquare, tr().channels_not_joined)}
                {move || found.get().0.into_iter().map(|ch| {
                    let id = ch.id.clone();
                    let busy = {
                        let id = id.clone();
                        move || joining.with(|j| j.as_ref() == Some(&id))
                    };
                    let hint = tr().members_count(ch.member_count);
                    view! {
                        <button class="sb-row" disabled=busy.clone() title=hint.clone()
                            on:click=move |_| join(id.clone())>
                            <span class="sb-icon">{kind_icon(&Mark::of(&ch), 15)}</span>
                            <FitName class="sb-name" name=split_chat_icon(&ch.name).1.to_owned() tooltip_hint=hint.clone()/>
                            <span class="sb-join">{tr().join_btn}</span>
                        </button>
                    }
                }).collect_view()}
            </div>
        </Show>
        <Show when=move || searching(c) && found.with(|(_, p)| !p.is_empty())>
            <div class="sb-section found-elsewhere">
                {head(I::Users, tr().search_people)}
                {move || found.get().1.into_iter().map(|u| {
                    let id = u.id.clone();
                    let title = u.title.clone().unwrap_or_default();
                    let name = u.display_name.clone();
                    view! {
                        <button class="sb-row" data-person="" title=title.clone() on:click=move |_| {
                            c.sb_query.set(String::new());
                            ops::message_user(c, id.clone());
                        }>
                            <span class="sb-icon face"><Avatar user=u size=20/></span>
                            <FitName class="sb-name" name=name tooltip_hint=title.clone()/>
                        </button>
                    }
                }).collect_view()}
            </div>
        </Show>
    }
}

/// "Find a conversation" has text.
fn searching(c: Ctx) -> bool {
    c.sb_query.with(|q| !q.trim().is_empty())
}

/// Whether the conversation's sidebar name has the "Find a conversation" text, in any case.
fn found(s: &Snapshot, ch: &Chat, query: &str) -> bool {
    let query = query.trim().to_lowercase();
    let notes = (ch.kind == ChatKind::Notes)
        .then(|| s.user(&s.me).map(|u| u.display_name.to_lowercase()))
        .flatten();
    // A direct chat is found by the person's name and by the chat's own name from Telemost too.
    chat_title(s, ch).to_lowercase().contains(&query)
        || ch.name.to_lowercase().contains(&query)
        || notes.is_some_and(|n| n.contains(&query))
}

/// Whether "Find a conversation" finds anything in the sidebar sections, hidden chats included.
fn any_found(c: Ctx) -> bool {
    c.sb_query.with(|q| {
        c.sections.with(|list| {
            c.snap.with(|s| {
                list.iter()
                    .flat_map(|sec| sec.chats.iter())
                    .filter_map(|id| s.chat(id))
                    .any(|ch| in_current_org(c, ch) && found(s, ch, q))
            })
        })
    })
}

/// The icon of a sidebar section, as in Slack: a star for "Starred", a hash for "Channels", speech
/// bubbles for "Direct messages", people for "Meeting chats"; none for a folder.
pub(super) fn section_icon(id: &str) -> Option<I> {
    match id {
        "starred" => Some(I::Star),
        "channels" => Some(I::HashSquare),
        "dms" => Some(I::Messages),
        "meetings" => Some(I::Users),
        _ => None,
    }
}

/// The current call at the bottom of the sidebar, like the Slack huddle bar: where it is and "Leave".
/// A click on where it is brings the call window back, as in Slack; its chat opens from there.
#[component]
fn CallBar() -> impl IntoView {
    let c = ctx();
    move || {
        c.call.get().map(|call| {
            view! {
                <div class="call-bar">
                    <button class="call-where" title=tr().call_show_window on:click=move |_| ops::focus_call(c)>
                        <span class="call-live"><Icon icon=I::Headphones size=14/></span>
                        <span class="call-text">
                            <span class="call-kind">{tr().call_in_progress}</span>
                            <span class="call-label">{call.label.clone()}</span>
                        </span>
                    </button>
                    <button class="call-btn leave" title=tr().call_leave on:click=move |_| ops::leave_call(c)>
                        <Icon icon=I::PhoneOff size=16/>
                        <span>{tr().call_leave}</span>
                    </button>
                </div>
            }
        })
    }
}

#[component]
fn SidebarSection(section: Section) -> impl IntoView {
    let c = ctx();
    let collapsed = {
        let id = section.id.clone();
        Signal::derive(move || c.collapsed.with(|s| s.contains(&id)))
    };
    let toggle = {
        let id = section.id.clone();
        move |_| {
            // The click that ends a drag.
            if c.section_drag.with_untracked(|d| d.as_ref().is_some_and(|d| d.active)) {
                return;
            }
            c.collapsed.update(|s| {
                if !s.remove(&id) {
                    s.insert(id.clone());
                }
            })
        }
    };
    let section_id = section.id.clone();
    let folder = folders::is_folder(&section_id);
    // Drag state of this section: being dragged, or the drop place before or after it.
    let dragged = {
        let id = section.id.clone();
        Memo::new(move |_| {
            c.section_drag.with(|d| {
                d.as_ref()
                    .is_some_and(|d| d.active && !d.dropped && d.section == id)
            })
        })
    };
    let drop_before = {
        let id = section.id.clone();
        Memo::new(move |_| {
            c.section_drag.with(|d| {
                d.as_ref().is_some_and(|d| {
                    d.active
                        && !d.dropped
                        && d.target
                            .as_ref()
                            .is_some_and(|t| t.section == id && !t.after)
                })
            })
        })
    };
    let drop_after = {
        let id = section.id.clone();
        Memo::new(move |_| {
            c.section_drag.with(|d| {
                d.as_ref().is_some_and(|d| {
                    d.active
                        && !d.dropped
                        && d.target
                            .as_ref()
                            .is_some_and(|t| t.section == id && t.after)
                })
            })
        })
    };
    let hold = {
        let id = section.id.clone();
        move |e: ev::MouseEvent| {
            if e.button() != 0 || !folders::is_folder(&id) {
                return;
            }
            // No text selection: the section is dragged by hand.
            e.prevent_default();
            c.section_drag.set(Some(SectionDrag {
                section: id.clone(),
                from: (e.client_x() as f64, e.client_y() as f64),
                active: false,
                target: None,
                dropped: false,
            }));
        }
    };
    // Section conversations after the sidebar filter and sorting.
    let chats = {
        let id = section.id.clone();
        Memo::new(move |_| {
            c.sections
                .with(|all| all.iter().find(|s| s.id == id).map(|s| s.chats.clone()))
                .unwrap_or_default()
        })
    };
    let visible = {
        let section_id = section.id.clone();
        Memo::new(move |_| {
            let (filter, hide_muted) = c.settings.with(|s| (s.sidebar_filter, s.hide_muted));
            let query = c.sb_query.with(|q| q.trim().to_owned());
            let current = chat_in_pane(c);
            let now = ops::now_mcs();
            c.snap.with(|s| {
                chats
                    .with(|chats| section_order(c, s, &section_id, chats))
                    .iter()
                    .filter_map(|id| s.chat(id))
                    .filter(|ch| {
                        // "Find a conversation" looks through all of them, the filter aside.
                        if !query.is_empty() {
                            return found(s, ch, &query);
                        }
                        // The filter never hides starred chats and the chat with yourself: they are always on top.
                        section_id == "starred"
                            || current.as_ref() == Some(&ch.id)
                            || shown_in_sidebar(
                                ch,
                                filter,
                                hide_muted,
                                now,
                                c.drafts.with(|d| super::drafts::chat_has_text(d, &ch.id)),
                                c.kept.with(|k| k.contains(&ch.id)),
                            )
                    })
                    .filter(|ch| in_current_org(c, ch))
                    // "Find a conversation" finds hidden chats too: opening one brings it back.
                    .filter(|ch| !query.is_empty() || !c.hidden.with(|h| hidden::hides(h, ch)))
                    .map(|ch| ch.id.clone())
                    .collect::<Vec<_>>()
            })
        })
    };
    let always = section_id == "channels" || section_id == "dms" || folder;
    // An empty section, or one whose chats are elsewhere in the list, takes a dragged chat whole.
    let drop_into = {
        let id = section_id.clone();
        Memo::new(move |_| {
            c.chat_drag.with(|d| {
                d.as_ref().is_some_and(|d| {
                    d.active && !d.dropped && d.target.as_ref().is_some_and(|t| t.section == id && t.anchor.is_none())
                })
            })
        })
    };
    let empty = Memo::new(move |_| visible.with(Vec::is_empty));
    // The rows shown. A collapsed section still shows chats with unread messages, the open chat
    // included only when it has them. Found conversations show in collapsed sections too.
    let rows = Memo::new(move |_| {
        let folded = collapsed.get() && !searching(c);
        let ids = visible.get();
        if !folded {
            return ids;
        }
        c.snap.with(|s| {
            ids.into_iter()
                .filter(|id| s.chat(id).is_some_and(|ch| ch.shows_unread()))
                .collect()
        })
    });
    // The section icon, as in Slack; a folder has its emoji instead, or nothing.
    let icon = section_icon(&section_id);
    let emoji = {
        let id = section_id.clone();
        Memo::new(move |_| {
            c.folders
                .with(|f| f.iter().find(|f| f.id == id).and_then(|f| f.emoji.clone()))
        })
    };
    let has_icon = Memo::new(move |_| icon.is_some() || emoji.with(Option::is_some));
    // The "+" on hover, as in Slack: a channel in "Channels" and in one's own sections (it goes
    // into that section), a message in "Direct messages".
    let add = match section_id.as_str() {
        "channels" => Some(SectionAdd::Channel(None)),
        "dms" => Some(SectionAdd::Message),
        id if folders::is_folder(id) => Some(SectionAdd::Channel(Some(id.to_owned()))),
        _ => None,
    };
    // Looked at as a whole: the section is not built again with every letter of the search.
    let shown = Memo::new(move |_| (always && !searching(c)) || !empty.get());
    move || {
        shown.get().then(|| {
        let section_id = section_id.clone();
        view! {
            <div class="sb-section" class:drop-into=move || drop_into.get()
                class:dragging=move || dragged.get() class:drop-before=move || drop_before.get()
                class:drop-after=move || drop_after.get() data-section=section_id.clone()>
                <div class="sb-section-head" class:menu-open={
                    let id = section_id.clone();
                    move || c.ctx_menu.with(|m| matches!(m, Some(CtxMenu { target: CtxTarget::Section(s), .. }) if *s == id))
                }>
                // As in Slack, no caret until hovered: then it shows in place of the section icon
                // (or left of an icon-less title) and turns down over an expanded section.
                <button class="sb-section-title" class:with-icon=move || has_icon.get()
                    aria-expanded=move || if collapsed.get() { "false" } else { "true" }
                    on:mousedown=hold.clone() on:click=toggle.clone() on:contextmenu={
                    let id = section.id.clone();
                    move |e: ev::MouseEvent| {
                        e.prevent_default();
                        c.ctx_menu.set(Some(CtxMenu { x: e.client_x() as f64, y: e.client_y() as f64, target: CtxTarget::Section(id.clone()) }));
                    }
                }>
                    <span class="sb-section-slot">
                        {icon.map(|i| view! { <span class="sb-section-icon"><Icon icon=i size=15/></span> })}
                        {move || emoji.get().map(|e| view! { <span class="sb-section-icon emoji">{e}</span> })}
                        <span class="caret" class:collapsed=move || collapsed.get()>
                            <Icon icon=I::ChevronDown size=12/>
                        </span>
                    </span>
                    <FitName name=tr().section(&section.id, &section.title)/>
                </button>
                // "+" and "⋮" on hover, as in Slack: they work even when the section is collapsed.
                <div class="sb-section-tools">
                    {add.clone().map(|add| {
                        let title = match add { SectionAdd::Message => tr().new_message, SectionAdd::Channel(_) => tr().create_channel };
                        view! {
                            <button class="sb-section-tool" title=title on:click=move |_| match &add {
                                SectionAdd::Message => c.new_message.set(true),
                                SectionAdd::Channel(folder) => c.creating_channel.set(Some(NewChannel { folder: folder.clone() })),
                            }>
                                <Icon icon=I::Plus size=14/>
                            </button>
                        }
                    })}
                    <button class="sb-section-tool" title=tr().section_options on:mousedown=|e| e.stop_propagation() on:click={
                        let id = section.id.clone();
                        move |e| open_menu_below(c, &e, CtxTarget::Section(id.clone()))
                    }>
                        <Icon icon=I::Kebab size=14/>
                    </button>
                </div>
                </div>
                // Keyed: a chat moving up keeps its row, so a reordered section does not build all its
                // rows again (and blink every avatar in it).
                {let section_id = section_id.clone(); view! {
                    <For
                        each=move || rows.get()
                        key=|id| id.clone()
                        children=move |id| view! { <ChatRow id=id section=section_id.clone()/> }
                    />
                }}
                {(section_id == "dms").then(|| view! {
                    <Show when=move || !collapsed.get() && !searching(c)>
                        <button class="sb-row sb-add" on:click=move |_| c.new_message.set(true)>
                            <span class="sb-icon add"><Icon icon=I::Plus size=14/></span>
                            <span class="sb-name">{tr().write_to_colleague}</span>
                        </button>
                    </Show>
                })}
                {(section_id == "channels").then(|| view! {
                    <Show when=move || !collapsed.get() && !searching(c)>
                        <button class="sb-row sb-add" on:mousedown=|e| e.stop_propagation() on:click=move |e| open_menu_below(c, &e, CtxTarget::AddChannels)>
                            <span class="sb-icon add"><Icon icon=I::Plus size=14/></span>
                            <span class="sb-name">{tr().add_channels}</span>
                        </button>
                    </Show>
                })}
            </div>
        }
    })
    }
}

/// What the "+" of a section header starts.
#[derive(Clone)]
enum SectionAdd {
    /// A channel; from one's own section it goes into that section.
    Channel(Option<String>),
    /// A direct message.
    Message,
}

/// Section chats in sidebar order, before the filter. Starred chats keep the Telemost order
/// unless the user dragged them; chats new to a custom order go on top (in "Starred", at the bottom).
fn section_order(c: Ctx, s: &Snapshot, section_id: &str, chats: &[ChatId]) -> Vec<ChatId> {
    let starred = section_id == "starred";
    // A folder keeps its own order in place of the custom one.
    if folders::is_folder(section_id) {
        let mut list = chats.to_vec();
        match c.settings.with(|st| st.sidebar_sort) {
            SidebarSort::Alphabetical => {
                list.sort_by_cached_key(|id| s.chat(id).map(|ch| chat_title(s, ch).to_lowercase()))
            }
            SidebarSort::Recency => list.sort_by_key(|id| std::cmp::Reverse(s.chat(id).map_or(0, |ch| ch.last_ts))),
            SidebarSort::Custom => {}
        }
        return list;
    }
    match c.settings.with(|st| st.sidebar_sort) {
        SidebarSort::Alphabetical if !starred => {
            let mut list = chats.to_vec();
            list.sort_by_cached_key(|id| {
                s.chat(id)
                    .map(|ch| (ch.kind != ChatKind::Notes, chat_title(s, ch).to_lowercase()))
            });
            list
        }
        SidebarSort::Custom => c
            .chat_order
            .with(|o| order::apply(o.get(section_id).map_or(&[], Vec::as_slice), chats, starred)),
        _ => chats.to_vec(),
    }
}

/// Whether a chat dragged out of its section may be dropped into section `to`: its own section
/// (a new place there), a folder, or from a folder back to the Telemost section of its kind.
/// "Starred" is Telemost's own and neither takes nor gives chats.
fn accepts(c: Ctx, d: &ChatDrag, to: &str) -> bool {
    if to == d.section {
        return true;
    }
    if d.section == "starred" || to == "starred" {
        return false;
    }
    folders::is_folder(to)
        || (folders::is_folder(&d.section)
            && c.snap.with_untracked(|s| s.chat(&d.chat).map(Chat::home_section)) == Some(to))
}

/// Where a dragged chat would land: the section under the pointer and, among its rows, next to
/// the row under the pointer, before or after it. Back to its Telemost section it goes whole:
/// the place there is up to that section's order.
fn drop_target(c: Ctx, d: &ChatDrag, y: f64) -> Option<DropAt> {
    let as_element = |n: web_sys::Node| wasm_bindgen::JsCast::dyn_into::<web_sys::Element>(n).ok();
    let sections = document()
        .query_selector_all(".sb-scroll .sb-section[data-section]")
        .ok()?;
    let el = (0..sections.length())
        .filter_map(|i| sections.item(i).and_then(as_element))
        .find(|el| {
            let r = el.get_bounding_client_rect();
            y >= r.top() && y < r.bottom()
        })?;
    let section = el.get_attribute("data-section")?;
    if !accepts(c, d, &section) {
        return None;
    }
    if section != d.section && !folders::is_folder(&section) {
        return Some(DropAt { section, anchor: None });
    }
    let rows = el.query_selector_all(".sb-row[data-chat]").ok()?;
    let mut anchor = None;
    for el in (0..rows.length()).filter_map(|i| rows.item(i).and_then(as_element)) {
        let Some(id) = el.get_attribute("data-chat").map(ChatId) else {
            continue;
        };
        let r = el.get_bounding_client_rect();
        if y < r.top() + r.height() / 2.0 {
            anchor = Some((id, false));
            break;
        }
        anchor = Some((id, true));
    }
    Some(DropAt { section, anchor })
}

/// Pointer move with a sidebar chat held: starts the drag after a few pixels, then tracks the drop place
/// and scrolls the sidebar near its edges.
pub(super) fn chat_drag_to(c: Ctx, e: &ev::MouseEvent) {
    let Some(d) = c.chat_drag.get_untracked() else { return };
    if d.dropped {
        return;
    }
    // The button was released outside the window.
    if e.buttons() & 1 == 0 {
        return c.chat_drag.set(None);
    }
    let (x, y) = (e.client_x() as f64, e.client_y() as f64);
    if !d.active && (x - d.from.0).hypot(y - d.from.1) < 5.0 {
        return;
    }
    scroll_sidebar(y);
    let target = drop_target(c, &d, y);
    if !d.active || d.target != target {
        c.chat_drag.set(Some(ChatDrag {
            active: true,
            target,
            ..d
        }));
    }
}

/// Scrolls the sidebar when the pointer is close to its top or bottom edge during a drag.
fn scroll_sidebar(y: f64) {
    if let Some(el) = document().query_selector(".sb-scroll").ok().flatten() {
        let r = el.get_bounding_client_rect();
        if y < r.top() + 24.0 {
            el.set_scroll_top(el.scroll_top() - 12);
        } else if y > r.bottom() - 24.0 {
            el.set_scroll_top(el.scroll_top() + 12);
        }
    }
}

/// Where a dragged section would land: before or after the folder section under the pointer's half
/// of the list. Over its own section it stays put.
fn section_drop_target(d: &SectionDrag, y: f64) -> Option<SectionDrop> {
    let as_element = |n: web_sys::Node| wasm_bindgen::JsCast::dyn_into::<web_sys::Element>(n).ok();
    let sections = document()
        .query_selector_all(".sb-scroll .sb-section[data-section]")
        .ok()?;
    let mut anchor = None;
    for i in 0..sections.length() {
        let Some(el) = sections.item(i).and_then(as_element) else {
            continue;
        };
        let Some(id) = el.get_attribute("data-section") else {
            continue;
        };
        if !folders::is_folder(&id) {
            continue;
        }
        let r = el.get_bounding_client_rect();
        if id == d.section {
            if y >= r.top() && y < r.bottom() {
                return None;
            }
            continue;
        }
        if y < r.top() + r.height() / 2.0 {
            return Some(SectionDrop { section: id, after: false });
        }
        anchor = Some(SectionDrop { section: id, after: true });
    }
    anchor
}

/// Pointer move with a sidebar section held: starts the drag after a few pixels, then tracks the
/// drop place and scrolls the sidebar near its edges.
pub(super) fn section_drag_to(c: Ctx, e: &ev::MouseEvent) {
    let Some(d) = c.section_drag.get_untracked() else { return };
    if d.dropped {
        return;
    }
    // The button was released outside the window.
    if e.buttons() & 1 == 0 {
        return c.section_drag.set(None);
    }
    let (x, y) = (e.client_x() as f64, e.client_y() as f64);
    if !d.active && (x - d.from.0).hypot(y - d.from.1) < 5.0 {
        return;
    }
    scroll_sidebar(y);
    let target = section_drop_target(&d, y);
    if !d.active || d.target != target {
        c.section_drag.set(Some(SectionDrag {
            active: true,
            target,
            ..d
        }));
    }
}

/// Button released: puts the dragged section in its new place.
pub(super) fn section_drop(c: Ctx) {
    let Some(d) = c.section_drag.get_untracked() else { return };
    if !d.active {
        return c.section_drag.set(None);
    }
    if d.dropped {
        return;
    }
    c.section_drag.set(Some(SectionDrag {
        dropped: true,
        target: None,
        ..d.clone()
    }));
    set_timeout(move || c.section_drag.set(None), Duration::ZERO);
    let Some(target) = d.target else { return };
    ops::change_folders(c, move |list| {
        folders::move_folder(list, &d.section, &target.section, target.after)
    });
}

/// Button released: puts the dragged chat in its new place and switches the sidebar to the custom order.
pub(super) fn chat_drop(c: Ctx) {
    let Some(d) = c.chat_drag.get_untracked() else { return };
    if !d.active {
        return c.chat_drag.set(None);
    }
    if d.dropped {
        return;
    }
    c.chat_drag.set(Some(ChatDrag {
        dropped: true,
        target: None,
        ..d.clone()
    }));
    set_timeout(move || c.chat_drag.set(None), Duration::ZERO);
    let Some(DropAt { section: to, anchor }) = d.target else {
        return;
    };
    // Into a folder, or out of one back home.
    if to != d.section {
        let into = folders::is_folder(&to).then_some(to);
        ops::change_folders(c, move |f| {
            let anchor = anchor.as_ref().map(|(id, after)| (id, *after));
            folders::move_chat(f, &d.chat, into.as_deref(), anchor)
        });
        return;
    }
    let Some((anchor, after)) = anchor else { return };
    let current = untrack(|| {
        c.sections.with(|list| {
            list.iter()
                .find(|sec| sec.id == d.section)
                .map(|sec| c.snap.with(|s| section_order(c, s, &sec.id, &sec.chats)))
        })
    });
    let Some(current) = current else { return };
    let moved = order::move_chat(current.clone(), &d.chat, &anchor, after);
    if moved == current {
        return;
    }
    // The switch to the custom order applies to every section: the others keep the order they
    // are shown in now (say, A–Z), not a custom order saved long ago nor the Telemost one.
    let switching = c.settings.with_untracked(|s| s.sidebar_sort != SidebarSort::Custom);
    let shown: Vec<(String, Vec<ChatId>, bool)> = if switching {
        untrack(|| {
            c.sections.with(|list| {
                c.snap.with(|s| {
                    list.iter()
                        .filter(|sec| sec.id != d.section)
                        .map(|sec| {
                            let order = section_order(c, s, &sec.id, &sec.chats);
                            // Without a saved order the custom one is the Telemost order, `sec.chats`.
                            let telemost = order == sec.chats;
                            (sec.id.clone(), order, telemost)
                        })
                        .collect()
                })
            })
        })
    } else {
        Vec::new()
    };
    // A folder's order is its own list; the Telemost sections keep theirs in `chat_order`.
    let (in_folders, in_sections): (Vec<_>, Vec<_>) = std::iter::once((d.section.clone(), moved, false))
        .chain(shown)
        .partition(|(id, _, _)| folders::is_folder(id));
    if !in_folders.is_empty() {
        ops::change_folders(c, move |f| {
            if in_folders
                .iter()
                .any(|(id, _, _)| !f.iter().any(|folder| folder.id == *id))
            {
                return false;
            }
            for (id, order, _) in &in_folders {
                folders::reorder(f, id, order);
            }
            true
        });
    }
    c.chat_order.update(|o| {
        for (id, order, telemost) in in_sections {
            if telemost && id != d.section {
                o.remove(&id);
            } else {
                o.insert(id, order);
            }
        }
    });
    if switching {
        c.settings.update(|s| s.sidebar_sort = SidebarSort::Custom);
    }
}

/// The chat shown in the main pane, highlighted in the sidebar. `current` keeps the last opened
/// chat while "Threads" or "Drafts & sent" is shown in its place: then no chat is open.
fn chat_in_pane(c: Ctx) -> Option<ChatId> {
    (!c.view.get().is_home_page()).then(|| c.current.get())
}

/// A chat opened from "Find a conversation" stays in the sidebar ([`ops::keep_in_sidebar`]) when
/// the filter would hide it now and keeping it brings it back: "Active" or "Hide muted" hides it.
fn keep_found(c: Ctx, id: &ChatId) {
    let (filter, hide_muted) = c.settings.with_untracked(|s| (s.sidebar_filter, s.hide_muted));
    let has_draft = c.drafts.with_untracked(|d| super::drafts::chat_has_text(d, id));
    let now = ops::now_mcs();
    let keep = c.snap.with_untracked(|s| {
        s.chat(id)
            .is_some_and(|ch| keeps_found(ch, filter, hide_muted, now, has_draft))
    });
    if keep {
        ops::keep_in_sidebar(c.kept, id.clone());
    }
}

/// Whether keeping a found chat changes what the sidebar shows: the filter hides it, and lets a
/// kept one pass. Judged as it is once read, as opening it makes it: unread messages or a mention
/// that show it now go then.
fn keeps_found(ch: &Chat, filter: SidebarFilter, hide_muted: bool, now: Timestamp, has_draft: bool) -> bool {
    let read = Chat {
        unread: 0,
        other_mentions: Default::default(),
        personal_mentions: Default::default(),
        ..ch.clone()
    };
    !shown_in_sidebar(&read, filter, hide_muted, now, has_draft, false)
        && shown_in_sidebar(&read, filter, hide_muted, now, has_draft, true)
}

/// A conversation without new messages for longer than this is inactive ("Active only" in Slack).
const INACTIVE_AFTER_MCS: Timestamp = 30 * 24 * 3600 * 1_000_000;

/// Whether to show a conversation in the sidebar with the selected filter. Counted mentions are always
/// visible. Active includes chats with drafts or no known last message time, so an empty joined
/// channel stays visible after a restart.
/// A kept conversation passes "Active" and "Hide muted". "Unreads" and "Mentions" still show
/// what needs reading.
fn shown_in_sidebar(
    ch: &Chat,
    filter: SidebarFilter,
    hide_muted: bool,
    now: Timestamp,
    has_draft: bool,
    kept: bool,
) -> bool {
    if ch.counted_mentions() > 0 || ch.kind == ChatKind::Notes {
        return true;
    }
    if hide_muted && ch.muted && !kept {
        return false;
    }
    let unread = ch.shows_unread();
    match filter {
        SidebarFilter::All => true,
        SidebarFilter::Active => {
            kept || unread || has_draft || ch.last_ts == 0 || now.saturating_sub(ch.last_ts) <= INACTIVE_AFTER_MCS
        }
        SidebarFilter::Unreads => unread,
        SidebarFilter::Mentions => false,
    }
}

#[component]
fn ChatRow(id: ChatId, section: String) -> impl IntoView {
    let c = ctx();
    let data = {
        let id = id.clone();
        // Only what the row shows: a new message, the person's presence or anyone else's change
        // would build it again, and the person's avatar would blink. The row shows the unread
        // count, so it keeps the whole number.
        Memo::new(move |_| {
            c.snap.with(|s| {
                s.chat(&id).map(|ch| {
                    (
                        Chat {
                            unread: ch.unread,
                            ..super::avatar::steady_chat(ch)
                        },
                        display_title(s, ch),
                        chat_face(s, ch).as_ref().map(super::avatar::face),
                    )
                })
            })
        })
    };
    let live = {
        let id = id.clone();
        Memo::new(move |_| c.active_calls.with(|a| a.contains_key(&id)))
    };
    // A call in a direct chat shows once: the person's "In meeting" is that very call.
    let face_status = {
        let id = id.clone();
        Memo::new(move |_| {
            let live = live.get();
            c.snap.with(|s| {
                let user = chat_person(s, s.chat(&id)?)?;
                let in_this_call = live && user.status.as_ref().is_some_and(|st| st.in_meeting);
                if in_this_call { None } else { user.status.clone() }
            })
        })
    };
    let has_draft = {
        let id = id.clone();
        Memo::new(move |_| c.drafts.with(|d| super::drafts::chat_has_text(d, &id)))
    };
    let selected = {
        let id = id.clone();
        Memo::new(move |_| chat_in_pane(c).as_ref() == Some(&id))
    };
    let ctx_open = {
        let id = id.clone();
        Memo::new(move |_| c.ctx_menu.with(|m| m.as_ref().is_some_and(|m| m.is_chat(&id))))
    };
    let on_ctx = {
        let id = id.clone();
        move |e: ev::MouseEvent| {
            e.prevent_default();
            c.ctx_menu.set(Some(CtxMenu {
                x: e.client_x() as f64,
                y: e.client_y() as f64,
                target: CtxTarget::Chat(id.clone()),
            }));
        }
    };
    // Drag state of this row: being dragged, or the drop place before or after it.
    let drag_cls = {
        let id = id.clone();
        Memo::new(move |_| {
            c.chat_drag.with(|d| match d {
                Some(d) if d.active && !d.dropped => {
                    if d.chat == id {
                        " dragging"
                    } else {
                        match d.target.as_ref().and_then(|t| t.anchor.as_ref()) {
                            Some((t, false)) if t == &id => " drop-before",
                            Some((t, true)) if t == &id => " drop-after",
                            _ => "",
                        }
                    }
                }
                _ => "",
            })
        })
    };
    let hold = {
        let id = id.clone();
        move |e: ev::MouseEvent| {
            if e.button() != 0 {
                return;
            }
            // No text selection or native image drag: the row is dragged by hand.
            e.prevent_default();
            c.chat_drag.set(Some(ChatDrag {
                section: section.clone(),
                chat: id.clone(),
                from: (e.client_x() as f64, e.client_y() as f64),
                active: false,
                target: None,
                dropped: false,
            }));
        }
    };
    let data_chat = id.0.clone();
    // Someone is typing in the chat: three dots on the right, the names in the tooltip.
    let typing = {
        let id = id.clone();
        let (shown, snap) = (c.typing.shown, c.snap);
        Memo::new(move |_| tr().typing(&typers(shown, snap, &id)))
    };
    let typing_mark = move || {
        typing.get().map(|hint| {
            view! { <span class="sb-typing" title=hint><i></i><i></i><i></i></span> }
        })
    };
    let select = move |_| {
        // The click that ends a drag.
        if c.chat_drag.with_untracked(|d| d.as_ref().is_some_and(|d| d.active)) {
            return;
        }
        if c.view.get_untracked().is_home_page() {
            c.view.set(ViewMode::Home);
        }
        if c.sb_query.with_untracked(|q| !q.trim().is_empty()) {
            keep_found(c, &id);
        }
        ops::open_chat(c, id.clone());
    };
    move || {
        data.get().map(|(ch, title, face)| {
            let mut cls = String::from("sb-row");
            if selected.get() {
                cls.push_str(" selected");
            }
            if ch.shows_unread() {
                cls.push_str(" unread");
            }
            if ch.muted {
                cls.push_str(" muted");
            }
            if ctx_open.get() {
                cls.push_str(" ctx");
            }
            cls.push_str(drag_cls.get());
            let icon = match face {
                Some(u) => {
                    view! { <span class="sb-icon face"><Avatar user=u size=20 presence=true/></span> }.into_any()
                }
                None => view! { <span class="sb-icon">{kind_icon(&Mark::of(&ch), 15)}</span> }.into_any(),
            };
            let you =
                matches!(ch.kind, ChatKind::Notes).then(|| view! { <span class="sb-you">{tr().you_short}</span> });
            let live = live.get();
            let face_status = face_status.get().as_ref().map(status_view);
            let count = ch.unread_count();
            let mark = unread_mark(&ch);
            let live_call = live.then(|| {
                view! { <span class="sb-call" title=tr().call_live_hint><Icon icon=I::Headphones size=13/></span> }
            });
            let has_draft = !selected.get() && has_draft.get();
            let pencil = (has_draft && count.is_none())
                .then(|| view! { <span class="sb-pencil"><Icon icon=I::Compose size=13/></span> });
            // "×" on hover hides the chat, as closing a conversation in Slack. Not a nested button:
            // the row is one already.
            let close = (ch.kind != ChatKind::Notes).then(|| {
                let id = ch.id.clone();
                view! {
                    <span class="sb-close" role="button" title=tr().hide_chat
                        on:mousedown=|e| e.stop_propagation()
                        on:click=move |e| {
                            e.stop_propagation();
                            ops::hide_chat(c, id.clone());
                        }>
                        <Icon icon=I::X size=12/>
                    </span>
                }
            });
            view! {
                <button class=cls data-chat=data_chat.clone() on:mousedown=hold.clone() on:click=select.clone() on:contextmenu=on_ctx.clone()>
                    {icon}
                    <span class="sb-label">
                        <FitName class="sb-name" name=title/>
                        {you}
                        {face_status}
                    </span>
                    {typing_mark}
                    {live_call}
                    {pencil}
                    {mark}
                    {close}
                </button>
            }
        })
    }
}

/// The unread mark at the right of a chat's row, in the sidebar and in "Direct messages": the
/// count, red for what is for the user, or the grey dot of unread messages that get no count (a
/// muted chat, one that notifies about nothing).
pub(super) fn unread_mark(ch: &Chat) -> impl IntoView + use<> {
    let badge = ch
        .unread_count()
        .map(|(n, quiet)| view! { <span class="badge" class:quiet=quiet>{n}</span> });
    let dot = ch
        .unread_muted()
        .then(|| view! { <span class="sb-dot" title=tr().unread_muted></span> });
    (badge, dot)
}

/// The own chats of the plugins that are on, as rows of their own under "Drafts & sent": Mostik's, not
/// chats of Telemost, with the plugins' names and pictures.
#[component]
fn PluginChats() -> impl IntoView {
    let c = ctx();
    let chats = Memo::new(move |_| {
        c.plugins.with(|s| {
            // None in safe mode: no plugin is loaded, so none has a chat to show.
            s.plugins
                .iter()
                .filter(|p| p.enabled && !s.safe_mode)
                .filter_map(|p| {
                    p.chat
                        .as_ref()
                        .map(|ch| (p.id.clone(), p.name.clone(), super::plugins::icon_of(p), ch.unread))
                })
                .collect::<Vec<_>>()
        })
    });
    view! {
        <For
            each=move || chats.get()
            key=|row| row.clone()
            children=move |(id, name, icon, unread)| {
                let open = id.clone();
                let has_unread = unread > 0;
                let selected = move || c.view.get() == ViewMode::PluginChat && c.plugin_chat.with(|p| p.as_deref() == Some(id.as_str()));
                view! {
                    <button class="sb-row" class:selected=selected class:unread=has_unread title=tr().plugin_chats
                        on:click=move |_| super::open_plugin_chat(c, open.clone())>
                        <span class="sb-icon">{super::plugins::plugin_icon(icon.as_ref(), 15)}</span>
                        <FitName class="sb-name" name=name tooltip_hint=tr().plugin_chats.to_owned()/>
                        {has_unread.then(|| view! { <span class="badge">{unread}</span> })}
                    </button>
                }
            }
        />
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enter_opens_the_first_chat_or_person_and_skips_unjoined_channels() {
        let chat = ("chat", true, false);
        let person = ("person", false, true);
        let unjoined = ("unjoined channel", false, false);
        assert_eq!(search_enter_target([chat, unjoined, person]), Some("chat"));
        assert_eq!(search_enter_target([unjoined, person]), Some("person"));
        assert_eq!(search_enter_target([unjoined]), None);
    }

    #[test]
    fn joining_keeps_a_channel_that_is_inactive_after_restart() {
        Owner::new().with(|| {
            let snap = RwSignal::new(super::super::state::empty_snapshot());
            let kept = RwSignal::new(hidden::Kept::new());
            let channel = Chat::new(ChatId("joined".into()), ChatKind::Group { public: true });
            let id = ops::add_joined_channel(snap, kept, channel);
            let mut channel = snap.with_untracked(|s| s.chat(&id).unwrap().clone());
            assert_eq!(channel.last_ts, 0);
            assert!(kept.with_untracked(|k| k.contains(&id)));

            // After restart the chat list supplies the channel's actual last message time.
            channel.last_ts = 1;
            let now = INACTIVE_AFTER_MCS + 2;
            let active = |kept| shown_in_sidebar(&channel, SidebarFilter::Active, false, now, false, kept);
            assert!(!active(false));
            assert!(active(kept.with_untracked(|k| k.contains(&id))));
        });
    }

    #[test]
    fn an_empty_joined_channel_is_visible_without_session_state() {
        let channel = Chat::new(ChatId("joined".into()), ChatKind::Group { public: true });
        let now = 100 * INACTIVE_AFTER_MCS;
        assert_eq!(channel.last_ts, 0);
        for filter in [SidebarFilter::All, SidebarFilter::Active] {
            assert!(shown_in_sidebar(&channel, filter, true, now, false, false));
            assert!(!keeps_found(&channel, filter, true, now, false));
        }
        for filter in [SidebarFilter::Unreads, SidebarFilter::Mentions] {
            assert!(!shown_in_sidebar(&channel, filter, false, now, false, false));
        }
    }

    #[test]
    fn muted_chats_need_a_mention_to_pass_unread_filters() {
        let mut ch = Chat {
            unread: 4,
            other_mentions: [1, 2].into(),
            ..Chat::new(ChatId("c".into()), ChatKind::Broadcast)
        };
        for filter in [SidebarFilter::Unreads, SidebarFilter::Mentions] {
            let shown = |ch: &Chat| shown_in_sidebar(ch, filter, true, 0, false, false);
            ch.set_notify_level(NotifyLevel::Mentions);
            ch.other_mentions.clear();
            assert!(!shown(&ch));
            ch.other_mentions = [1, 2].into();
            assert!(shown(&ch));
            ch.set_notify_level(NotifyLevel::Nothing);
            assert!(!shown(&ch));
            ch.set_notify_level(NotifyLevel::All);
            assert!(shown(&ch));
        }
    }

    #[test]
    fn threads_total_has_threads_of_muted_chats_and_skips_read_ones() {
        let mut s = mostik_core::mock::demo(1_794_300_000_000_000);
        let thread = |id: &str, unread| FollowedThread {
            level: NotifyLevel::All,
            personal_mentions: Default::default(),
            parent: Message {
                chat_id: ChatId(id.into()),
                thread: None,
                ..s.messages[0].clone()
            },
            unread,
            last_ts: 1,
            last_seq: 3,
            seen_seq: Some(0),
            seen_ts: 0,
        };
        let list = [thread("general", 3), thread("random", 1), thread("dev", 0)];
        let mut list = list;
        let badge = s.unread_badge();
        for level in [NotifyLevel::All, NotifyLevel::Mentions, NotifyLevel::Nothing] {
            for ch in &mut s.chats {
                ch.set_notify_level(level);
            }
            assert_eq!(unread_threads(&list), 2, "{level:?}");
        }
        // The app icon goes by the chats alone.
        assert_ne!(s.unread_badge(), badge);
        assert_eq!(s.unread_badge(), (UnreadBadge::None, 0));
        list[0].level = NotifyLevel::Mentions;
        assert_eq!(unread_threads(&list), 1);
    }

    #[test]
    fn a_found_chat_passes_only_active_and_hide_muted() {
        let now = 100 * INACTIVE_AFTER_MCS;
        let old = || Chat {
            last_ts: 1,
            ..Chat::new(ChatId("c".into()), ChatKind::Group { public: true })
        };
        let muted = || Chat { muted: true, ..old() };
        let shown = |ch: &Chat, filter, hide_muted, kept| shown_in_sidebar(ch, filter, hide_muted, now, false, kept);
        // "Active" and "Hide muted" hide an inactive or muted chat, unless it was kept.
        assert!(!shown(&old(), SidebarFilter::Active, false, false));
        assert!(shown(&old(), SidebarFilter::Active, false, true));
        assert!(!shown(&muted(), SidebarFilter::All, true, false));
        assert!(shown(&muted(), SidebarFilter::All, true, true));
        // "Unreads" and "Mentions" show what needs reading, kept or not.
        for filter in [SidebarFilter::Unreads, SidebarFilter::Mentions] {
            assert!(!shown(&old(), filter, false, true));
            assert!(!shown(&muted(), filter, true, true));
        }
        // A found chat is kept only when keeping shows it.
        let keeps = |ch: &Chat, filter, hide_muted| keeps_found(ch, filter, hide_muted, now, false);
        assert!(keeps(&old(), SidebarFilter::Active, false));
        assert!(keeps(&muted(), SidebarFilter::All, true));
        // A mention or unread messages show it now, but opening it reads them.
        assert!(keeps(
            &Chat {
                other_mentions: [1].into(),
                ..muted()
            },
            SidebarFilter::All,
            true
        ));
        assert!(keeps(&Chat { unread: 3, ..old() }, SidebarFilter::Active, false));
        assert!(!keeps(&old(), SidebarFilter::All, false));
        let fresh = Chat { last_ts: now, ..old() };
        assert!(!keeps(&fresh, SidebarFilter::Active, false));
        assert!(!keeps(&old(), SidebarFilter::Unreads, false));
        assert!(!keeps(&old(), SidebarFilter::Mentions, false));
    }
}
