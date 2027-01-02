//! Right-click and drop-down menus, as in Slack: a person, a section, the organization, the
//! sidebar settings and a sidebar chat, with their submenus.

use std::collections::HashSet;

use leptos::ev;
use leptos::html;
use leptos::prelude::*;
use mostik_core::*;

use crate::i18n::tr;
use crate::icons::{I, Icon};
use crate::settings::{Settings, SidebarFilter, SidebarSort};
use crate::{folders, hidden, ops, storage};

use super::avatar::{avatar_url, display_title};
use super::dates::day_menu_items;
use super::message::message_menu_items;
use super::org::{ORG_KEY, current_org, in_current_org, org_avatar, org_name};
use super::sidebar::section_icon;
use super::state::{Ctx, CtxMenu, CtxTarget, DetailsTab, FolderEdit, NewChannel, close_menus, ctx};

/// How far menus stay from the edges of the window.
const MENU_MARGIN: f64 = 4.0;

/// Width and height of the window.
fn window_size() -> (f64, f64) {
    let win = window();
    let px = |v: Result<wasm_bindgen::JsValue, _>| v.ok().and_then(|v| v.as_f64()).unwrap_or(f64::MAX);
    (px(win.inner_width()), px(win.inner_height()))
}

/// Where a submenu of size `size` opens for the row of its menu that spans `row` (left, right, top): beside the
/// menu, to the left of it with no room to the right, with its first item, `lead` below its top edge, level with the
/// row; low in the window it moves up to stay inside, as a list hanging below the bottom edge could not be picked from.
fn submenu_place(row: (f64, f64, f64), size: (f64, f64), lead: f64, window: (f64, f64)) -> (f64, f64) {
    let (left, right, top) = row;
    let x = if right + size.0 > window.0 - MENU_MARGIN {
        (left - size.0).max(MENU_MARGIN)
    } else {
        right
    };
    let y = (top - lead).min(window.1 - MENU_MARGIN - size.1).max(MENU_MARGIN);
    (x, y)
}

/// A `node_ref` for the items of a submenu, which puts them in their place ([`submenu_place`]). In the window, not in
/// the menu: a menu taller than the window scrolls, and what is inside it would be cut off at its edge.
fn fitted_submenu() -> NodeRef<html::Div> {
    let node = NodeRef::<html::Div>::new();
    Effect::new(move |_| {
        let Some(el) = node.get() else { return };
        let Some(row) = el.parent_element().map(|p| p.get_bounding_client_rect()) else {
            return;
        };
        let rect = el.get_bounding_client_rect();
        let lead = el
            .first_element_child()
            .map_or(0.0, |item| item.get_bounding_client_rect().top() - rect.top());
        let (x, y) = submenu_place(
            (row.left(), row.right(), row.top()),
            (rect.width(), rect.height()),
            lead,
            window_size(),
        );
        let style = web_sys::HtmlElement::style(&el);
        let _ = style.set_property("left", &format!("{x}px"));
        let _ = style.set_property("top", &format!("{y}px"));
    });
    node
}

/// A menu taller than the window has been scrolled: a submenu open beside a row of it has lost its place, and closes.
#[derive(Clone, Copy)]
struct MenuScrolled(Trigger);

/// For the `on:scroll` of a menu whose items have submenus.
pub(super) fn closes_submenus() -> impl Fn(ev::Event) + Copy {
    let scrolled = Trigger::new();
    provide_context(MenuScrolled(scrolled));
    move |_| scrolled.notify()
}

/// Right-click menu. Opens at the cursor and never leaves the window; taller than the window, it scrolls.
#[component]
pub(super) fn ContextMenu(menu: CtxMenu) -> impl IntoView {
    let c = ctx();
    let node = NodeRef::<html::Div>::new();
    let pos = RwSignal::new((menu.x, menu.y));
    // The "⋮" menu of a channel header hangs from the right edge of its button, as in Slack, and
    // the menu of a day pill from the middle of the pill.
    let end = matches!(menu.target, CtxTarget::ChatHeader(_));
    let center = matches!(menu.target, CtxTarget::DayJump(_));
    // "Send later" opens above the arrow at the bottom of the window, its right edge at the arrow's.
    let above = matches!(menu.target, CtxTarget::SendLater(_));
    Effect::new(move |_| {
        let Some(el) = node.get() else { return };
        let (w, h) = (el.offset_width() as f64, el.offset_height() as f64);
        let (vw, vh) = window_size();
        let x = if center {
            (menu.x - w / 2.0).min(vw - w - MENU_MARGIN).max(MENU_MARGIN)
        } else if end || above || menu.x + w > vw - MENU_MARGIN {
            (menu.x - w).max(MENU_MARGIN)
        } else {
            menu.x
        };
        let y = if above {
            (menu.y - h).max(MENU_MARGIN)
        } else {
            menu.y.min(vh - h - MENU_MARGIN).max(MENU_MARGIN)
        };
        pos.set((x, y));
    });
    let scrolled = closes_submenus();
    let items = match menu.target {
        CtxTarget::Message {
            msg,
            mine,
            quote,
            in_thread,
        } => message_menu_items(c, *msg, mine, quote, in_thread).into_any(),
        CtxTarget::Chat(id) => chat_menu_items(c, id).into_any(),
        CtxTarget::ChatHeader(id) => header_menu_items(c, id).into_any(),
        CtxTarget::SidebarPrefs => sidebar_menu_items(c).into_any(),
        CtxTarget::User(id) => user_menu_items(c, id).into_any(),
        CtxTarget::Section(id) => section_menu_items(c, id).into_any(),
        CtxTarget::Workspace => workspace_menu_items(c).into_any(),
        CtxTarget::AddChannels => view! {
            <button on:click=move |_| { close_menus(c); c.creating_channel.set(Some(NewChannel::default())); }>{tr().create_channel}</button>
            <button on:click=move |_| { close_menus(c); c.browsing.set(true); }>{tr().browse_channels}</button>
        }
        .into_any(),
        CtxTarget::Organizations => {
            view! { <div class="menu-label">{tr().organizations}</div>{organization_menu_items(c)} }.into_any()
        }
        CtxTarget::DayJump(day) => day_menu_items(c, day).into_any(),
        CtxTarget::SendLater(chat) => super::scheduled::send_later_items(c, chat).into_any(),
        CtxTarget::Spelling {
            field,
            word,
            was,
            at,
            fixes,
        } => spelling_menu_items(c, field, word, was, at, fixes).into_any(),
    };
    view! {
        <div class="popover menu ctx-menu" class:header-menu=end class:day-menu=center node_ref=node
            style:left=move || format!("{}px", pos.get().0) style:top=move || format!("{}px", pos.get().1)
            on:contextmenu=|e| e.prevent_default() on:scroll=scrolled>
            {items}
        </div>
    }
}

/// Opens the menu of misspelled `word` of `field` at point `(x, y)`, for text offsets `at` of its
/// text `was` (#99).
pub(crate) fn open_spelling_menu(
    c: Ctx,
    (x, y): (f64, f64),
    field: crate::compose::Field,
    word: String,
    was: String,
    at: (u32, u32),
    fixes: Vec<String>,
) {
    c.ctx_menu.set(Some(CtxMenu {
        x,
        y,
        target: CtxTarget::Spelling {
            field,
            word,
            was,
            at,
            fixes,
        },
    }));
}

/// Closes the menu of a misspelled word, if it is open; returns whether it was.
pub(crate) fn close_spelling_menu(c: Ctx) -> bool {
    let open = c.ctx_menu.with_untracked(|m| {
        matches!(
            m,
            Some(CtxMenu {
                target: CtxTarget::Spelling { .. },
                ..
            })
        )
    });
    if open {
        close_menus(c);
    }
    open
}

/// The menu of a misspelled word, as a browser's: its corrections, then "Add to dictionary".
fn spelling_menu_items(
    c: Ctx,
    field: crate::compose::Field,
    word: String,
    was: String,
    at: (u32, u32),
    fixes: Vec<String>,
) -> impl IntoView {
    let none = fixes.is_empty();
    let fixes = fixes
        .into_iter()
        .map(|fix| {
            let (was, shown) = (was.clone(), fix.clone());
            view! {
                <button class="spelling-fix" on:click=move |_| { close_menus(c); field.replace_word(&was, at, &fix); }>{shown}</button>
            }
        })
        .collect_view();
    view! {
        {none.then(|| view! { <div class="menu-label">{tr().spelling_none}</div> })}
        {fixes}
        <div class="menu-sep"></div>
        <button on:click=move |_| { close_menus(c); crate::spelling::learn(word.clone()); }>{tr().spelling_learn}</button>
    }
}

/// Person menu, like the one on an author's name in Slack: profile, direct message, copy name.
fn user_menu_items(c: Ctx, id: UserId) -> impl IntoView {
    let name = c
        .snap
        .with_untracked(|s| s.user(&id).map(|u| u.display_name.clone()))
        .unwrap_or_default();
    let me = c.snap.with_untracked(|s| s.me == id);
    let (p_id, m_id) = (id.clone(), id);
    view! {
        <button on:click=move |_| { close_menus(c); ops::open_profile(c, p_id.clone()); }>{tr().view_full_profile}</button>
        {(!me).then(|| view! {
            <button on:click=move |_| { close_menus(c); ops::message_user(c, m_id.clone()); }>{tr().message_button}</button>
        })}
        <button on:click=move |_| { close_menus(c); let _ = window().navigator().clipboard().write_text(&name); }>{tr().copy_name}</button>
    }
}

/// The unread chats "Mark all as read" of a section reads: those of the current organization and not
/// hidden: the user does not know the section has the others. Those the sidebar filter leaves out are
/// read too.
fn section_unread(c: Ctx, id: &str) -> Vec<ChatId> {
    c.sections.with(|list| {
        let Some(sec) = list.iter().find(|sec| sec.id == id) else {
            return vec![];
        };
        c.snap.with(|s| {
            sec.chats
                .iter()
                .filter_map(|id| s.chat(id))
                .filter(|ch| ch.unread > 0 && in_current_org(c, ch) && !c.hidden.with(|h| hidden::hides(h, ch)))
                .map(|ch| ch.id.clone())
                .collect()
        })
    })
}

/// Section menu, as in Slack: the "⋮" of a section header or a right click on it. What the
/// section makes (channels, messages), managing it, the sidebar filter and sorting, deleting it.
fn section_menu_items(c: Ctx, id: String) -> impl IntoView {
    let unread = untrack(|| section_unread(c, &id));
    let title = c
        .sections
        .with_untracked(|list| list.iter().find(|sec| sec.id == id).map(|sec| sec.title.clone()))
        .unwrap_or_default();
    let all: Vec<String> = c
        .sections
        .with_untracked(|list| list.iter().map(|sec| sec.id.clone()).collect());
    let collapsed = c.collapsed.with_untracked(|set| set.contains(&id));
    let toggle_id = id.clone();
    let custom = c.settings.with_untracked(|s| s.sidebar_sort == SidebarSort::Custom)
        && c.chat_order.with_untracked(|o| o.contains_key(&id));
    let folder = folders::is_folder(&id);
    // What the section makes: channels in "Channels" and one's own sections, messages in "Direct messages".
    let make = match id.as_str() {
        "channels" => Some(view! {
            <button class="menu-icon-item" on:click=move |_| { close_menus(c); c.creating_channel.set(Some(NewChannel::default())); }>
                <Icon icon=I::Hash size=16/><span>{tr().create_channel}</span>
            </button>
            <button class="menu-icon-item" on:click=move |_| { close_menus(c); c.browsing.set(true); }>
                <Icon icon=I::Search size=16/><span>{tr().browse_channels}</span>
            </button>
        }
        .into_any()),
        "dms" => Some(view! {
            <button class="menu-icon-item" on:click=move |_| { close_menus(c); c.new_message.set(true); }>
                <Icon icon=I::Compose size=16/><span>{tr().new_message}</span>
            </button>
        }
        .into_any()),
        _ if folder => {
            let to = id.clone();
            Some(view! {
                <button class="menu-icon-item" on:click=move |_| {
                    close_menus(c);
                    c.creating_channel.set(Some(NewChannel { folder: Some(to.clone()) }));
                }>
                    <Icon icon=I::Hash size=16/><span>{tr().create_channel}</span>
                </button>
            }
            .into_any())
        }
        _ => None,
    };
    // An own section can be renamed and deleted: its chats go back to their sections.
    let rename = folder.then(|| {
        let rename_id = id.clone();
        view! {
            <button on:click=move |_| { close_menus(c); c.folder_edit.set(Some(FolderEdit::Rename(rename_id.clone()))); }>{tr().rename_section}</button>
        }
    });
    let delete = folder.then(|| {
        let delete_id = id.clone();
        view! {
            <div class="menu-sep"></div>
            <button class="danger" on:click=move |_| {
                close_menus(c);
                let id = delete_id.clone();
                ops::change_folders(c, move |f| { f.retain(|f| f.id != id); true });
                c.collapsed.update(|set| { set.remove(&delete_id); });
            }>{tr().delete_section}</button>
        }
    });
    let reset = custom.then(|| {
        let id = id.clone();
        view! {
            <button on:click=move |_| { close_menus(c); c.chat_order.update(|o| { o.remove(&id); }); }>{tr().reset_order}</button>
        }
    });
    view! {
        <div class="menu-label">{tr().section(&id, &title)}</div>
        {make}
        <button disabled=unread.is_empty() on:click=move |_| {
            close_menus(c);
            for ch in unread.clone() {
                ops::mark_chat_read(c, ch);
            }
        }>{tr().mark_all_read}</button>
        <div class="menu-sep"></div>
        <div class="menu-label">{tr().manage_section}</div>
        {rename}
        <button on:click=move |_| { close_menus(c); c.folder_edit.set(Some(FolderEdit::New(None))); }>{tr().create_section}</button>
        <button on:click=move |_| {
            close_menus(c);
            c.collapsed.update(|set| if !set.remove(&toggle_id) { set.insert(toggle_id.clone()); });
        }>{if collapsed { tr().expand_section } else { tr().collapse_section }}</button>
        <button on:click=move |_| { close_menus(c); c.collapsed.set(all.iter().cloned().collect()); }>{tr().collapse_all}</button>
        <button on:click=move |_| { close_menus(c); c.collapsed.set(HashSet::new()); }>{tr().expand_all}</button>
        {reset}
        <div class="menu-sep"></div>
        // Filter and sorting are common to all sections in Mostik, so the label says so.
        <div class="menu-label">{tr().sidebar_settings}</div>
        {filter_submenu(c)}
        {sort_submenu(c)}
        {delete}
    }
}

/// A radio item of a submenu: a tick at the current value.
fn radio_item(
    c: Ctx,
    label: &'static str,
    on: impl Fn(&Settings) -> bool + Copy + Send + Sync + 'static,
    set: impl Fn(&mut Settings) + Copy + Send + Sync + 'static,
) -> impl IntoView {
    view! {
        <button class="menu-radio" on:click=move |_| { close_menus(c); c.settings.update(set); }>
            <span class="menu-tick">{move || c.settings.with(on).then(|| view! { <Icon icon=I::Check size=14/> })}</span>
            <span>{label}</span>
        </button>
    }
}

/// "Filter conversations by" as menu items.
fn filter_items(c: Ctx) -> AnyView {
    SidebarFilter::ALL
        .into_iter()
        .map(|f| {
            radio_item(
                c,
                tr().sidebar_filter(f),
                move |s| s.sidebar_filter == f,
                move |s| s.sidebar_filter = f,
            )
        })
        .collect_view()
        .into_any()
}

/// "Sort conversations by" as menu items.
fn sort_items(c: Ctx) -> AnyView {
    SidebarSort::ALL
        .into_iter()
        .map(|o| {
            radio_item(
                c,
                tr().sidebar_sort(o),
                move |s| s.sidebar_sort == o,
                move |s| s.sidebar_sort = o,
            )
        })
        .collect_view()
        .into_any()
}

fn filter_submenu(c: Ctx) -> impl IntoView {
    let now = Signal::derive(move || tr().sidebar_filter(c.settings.with(|s| s.sidebar_filter)));
    submenu(tr().filter, Some(now), move || filter_items(c))
}

fn sort_submenu(c: Ctx) -> impl IntoView {
    let now = Signal::derive(move || tr().sidebar_sort(c.settings.with(|s| s.sidebar_sort)));
    submenu(tr().sort, Some(now), move || sort_items(c))
}

/// Opens a menu at the bottom left corner of the clicked element.
pub(super) fn open_menu_below(c: Ctx, e: &ev::MouseEvent, target: CtxTarget) {
    let Some(el) = e
        .current_target()
        .and_then(|t| wasm_bindgen::JsCast::dyn_into::<web_sys::Element>(t).ok())
    else {
        return;
    };
    let r = el.get_bounding_client_rect();
    c.ctx_menu.set(Some(CtxMenu {
        x: r.left(),
        y: r.bottom() + 4.0,
        target,
    }));
}

/// Opens a menu under the middle of the clicked element.
pub(super) fn open_menu_below_center(c: Ctx, e: &ev::MouseEvent, target: CtxTarget) {
    let Some(el) = e
        .current_target()
        .and_then(|t| wasm_bindgen::JsCast::dyn_into::<web_sys::Element>(t).ok())
    else {
        return;
    };
    let r = el.get_bounding_client_rect();
    c.ctx_menu.set(Some(CtxMenu {
        x: (r.left() + r.right()) / 2.0,
        y: r.bottom() + 4.0,
        target,
    }));
}

/// Opens a menu under the clicked element, its right edge at the element's right edge.
pub(super) fn open_menu_below_end(c: Ctx, e: &ev::MouseEvent, target: CtxTarget) {
    let Some(el) = e
        .current_target()
        .and_then(|t| wasm_bindgen::JsCast::dyn_into::<web_sys::Element>(t).ok())
    else {
        return;
    };
    let r = el.get_bounding_client_rect();
    c.ctx_menu.set(Some(CtxMenu {
        x: r.right(),
        y: r.bottom() + 4.0,
        target,
    }));
}

/// Organization menu, like the workspace menu in Slack: name, preferences, sign out.
fn workspace_menu_items(c: Ctx) -> impl IntoView {
    let name = org_name(c);
    let face = org_avatar(c);
    let many = c.snap.with_untracked(|s| s.organizations.len() > 1);
    view! {
        <div class="menu-head">
            <span class="ws-tile small">
                {name.chars().next().unwrap_or('?').to_string()}
                {face.map(|id| view! { <img class="ws-img" src=avatar_url(&id, 72) alt=""/> })}
            </span>
            <b>{name.clone()}</b>
        </div>
        <div class="menu-sep"></div>
        <button on:click=move |_| { close_menus(c); c.prefs.set(true); }>{tr().preferences}</button>
        <button on:click=move |_| { close_menus(c); c.creating_channel.set(Some(NewChannel::default())); }>{tr().create_channel}</button>
        <button on:click=move |_| { close_menus(c); c.browsing.set(true); }>{tr().browse_channels}</button>
        {many.then(|| view! {
            <div class="menu-sep"></div>
            <div class="menu-label">{tr().switch_org}</div>
            {organization_menu_items(c)}
        })}
        {c.live.then(|| view! {
            <div class="menu-sep"></div>
            <button on:click=move |_| {
                close_menus(c);
                ops::sign_out(c);
            }>{tr().sign_out_of(&name)}</button>
        })}
    }
}

/// List of organizations with a check mark at the current one; picking one switches the sidebar.
fn organization_menu_items(c: Ctx) -> impl IntoView {
    let current = current_org(c).map(|o| o.id);
    let list = c.snap.with_untracked(|s| s.organizations.clone());
    if list.is_empty() {
        let name = org_name(c);
        return view! { <button class="menu-radio" disabled=true><span class="menu-tick">"✓"</span>{name}</button> }
            .into_any();
    }
    list.into_iter()
        .map(|o| {
            let checked = Some(o.id) == current;
            let id = o.id;
            view! {
                <button class="menu-radio" on:click=move |_| {
                    close_menus(c);
                    c.org.set(Some(id));
                    storage::set(ORG_KEY, &id.to_string());
                }>
                    <span class="menu-tick">{if checked { "✓" } else { "" }}</span>{o.name}
                </button>
            }
        })
        .collect_view()
        .into_any()
}

fn sidebar_menu_items(c: Ctx) -> impl IntoView {
    let pick = move |f: fn(&mut Settings)| {
        close_menus(c);
        c.settings.update(f);
    };
    let filter_and_sort = move || {
        view! {
            <div class="menu-label">{tr().filter_by}</div>
            {filter_items(c)}
            <div class="menu-sep"></div>
            <div class="menu-label">{tr().sort_by}</div>
            {sort_items(c)}
        }
        .into_any()
    };
    view! {
        {submenu(tr().filter_and_sort, None, filter_and_sort)}
        <div class="menu-sep"></div>
        {move || if c.settings.with(|s| s.hide_muted) {
            view! { <button on:click=move |_| pick(|s| s.hide_muted = false)>{tr().show_muted}</button> }.into_any()
        } else {
            view! { <button on:click=move |_| pick(|s| s.hide_muted = true)>{tr().hide_muted}</button> }.into_any()
        }}
        <button on:click=move |_| { close_menus(c); c.folder_edit.set(Some(FolderEdit::New(None))); }>{tr().create_section}</button>
    }
}

/// Sidebar row menu, as in Slack: channel details or the peer's profile, copying,
/// "Mark as read", starring, notifications and leaving the channel.
fn chat_menu_items(c: Ctx, id: ChatId) -> impl IntoView {
    let Some((kind, title, me, unread, notify)) = c.snap.with_untracked(|s| {
        s.chat(&id).map(|ch| {
            (
                ch.kind.clone(),
                display_title(s, ch),
                s.me.clone(),
                ch.unread > 0,
                ch.notify_level(),
            )
        })
    }) else {
        return ().into_any();
    };
    let starred = ops::is_starred(c, &id);
    let (leave_id, star_id, mute_id, read_id, open_id, hide_id) =
        (id.clone(), id.clone(), id.clone(), id.clone(), id.clone(), id.clone());
    let notes = kind == ChatKind::Notes;
    let channel = matches!(kind, ChatKind::Group { .. } | ChatKind::Broadcast);
    let move_label = if channel { tr().move_channel } else { tr().move_chat };
    let move_to = (!notes).then(|| move_to_section_items(c, id.clone(), move_label));
    let copy = move |_| {
        close_menus(c);
        let _ = window().navigator().clipboard().write_text(&title);
    };
    let link_id = id.clone();
    let head = match kind.clone() {
        ChatKind::Group { .. } | ChatKind::Broadcast => view! {
            <button on:click=move |_| {
                close_menus(c);
                ops::open_chat(c, open_id.clone());
                ops::open_details(c, DetailsTab::About);
            }>{tr().view_channel_details}</button>
        }
        .into_any(),
        ChatKind::Direct { peer } => view! {
            <button on:click=move |_| { close_menus(c); ops::open_profile(c, peer.clone()); }>{tr().view_full_profile}</button>
        }
        .into_any(),
        ChatKind::Notes => view! {
            <button on:click=move |_| { close_menus(c); ops::open_profile(c, me.clone()); }>{tr().view_full_profile}</button>
        }
        .into_any(),
    };
    view! {
        {head}
        <button on:click=copy>{tr().copy_name}</button>
        <button on:click=move |_| copy_link(c, &link_id)>{tr().copy_link}</button>
        <div class="menu-sep"></div>
        {unread.then(|| view! {
            <button on:click=move |_| { close_menus(c); ops::mark_chat_read(c, read_id.clone()); }>{tr().mark_as_read}</button>
        })}
        <button on:click=move |_| { close_menus(c); ops::toggle_star(c, star_id.clone()); }>
            {if starred { tr().unstar } else { tr().star }}
        </button>
        {move_to}
        {(!notes).then(|| view! {
            <button on:click=move |_| { close_menus(c); ops::hide_chat(c, hide_id.clone()); }>{tr().hide_chat}</button>
        })}
        <div class="menu-sep"></div>
        <div class="menu-label">{tr().notify_label}</div>
        {[NotifyLevel::All, NotifyLevel::Mentions, NotifyLevel::Nothing].map(|level| {
            let id = mute_id.clone();
            view! {
                <button class="menu-radio" on:click=move |_| { close_menus(c); ops::set_notify_level(c, id.clone(), level); }>
                    <span class="menu-tick">{(level == notify).then(|| view! { <Icon icon=I::Check size=14/> })}</span>
                    <span>{tr().notify_level(level)}</span>
                </button>
            }
        }).collect_view()}
        {channel.then(|| view! {
            <div class="menu-sep"></div>
            <button class="danger" on:click=move |_| {
                close_menus(c);
                c.confirm_leave.set(Some(leave_id.clone()));
            }>{tr().leave_channel}</button>
        })}
    }
    .into_any()
}

/// "Copy link" of a chat menu: the link of chat `id` by its ID, which the web client and Mostik
/// open for its members ([`mostik_core::links::chat_link`]).
fn copy_link(c: Ctx, id: &ChatId) {
    close_menus(c);
    copy_link_text(c, &mostik_core::links::chat_link(id));
}

/// Copies link `link`, saying it is done once it is.
pub(super) fn copy_link_text(c: Ctx, link: &str) {
    let write = window().navigator().clipboard().write_text(link);
    leptos::task::spawn_local(async move {
        if wasm_bindgen_futures::JsFuture::from(write).await.is_ok() {
            c.notice.set(Some(tr().link_copied.into()));
        }
    });
}

/// The "⋮" menu of a channel header, after Slack's: the channel details, copying, moving the
/// channel to another section and leaving it. Slack's summaries, templates, workflows and split
/// view Mostik does not have.
fn header_menu_items(c: Ctx, id: ChatId) -> impl IntoView {
    let Some(title) = c.snap.with_untracked(|s| s.chat(&id).map(|ch| display_title(s, ch))) else {
        return ().into_any();
    };
    // While a call goes on in the channel, its link, like "Copy huddle link" in Slack.
    let call_link = c.active_calls.with_untracked(|a| a.get(&id).cloned());
    let link_id = id.clone();
    let details = move || {
        let tab = move |tab, label| {
            view! { <button on:click=move |_| { close_menus(c); ops::open_details(c, tab); }>{label}</button> }
        };
        view! { {tab(DetailsTab::About, tr().view_channel_details)}{tab(DetailsTab::Members, tr().members)} }.into_any()
    };
    let copy = move || {
        let item = move |label: &'static str, text: String| {
            view! {
                <button on:click=move |_| {
                    close_menus(c);
                    let _ = window().navigator().clipboard().write_text(&text);
                }>{label}</button>
            }
        };
        view! {
            {item(tr().copy_name, title.clone())}
            <button on:click={
                let id = link_id.clone();
                move |_| copy_link(c, &id)
            }>{tr().copy_link}</button>
            {call_link.clone().map(|link| item(tr().copy_call_link, link))}
        }
        .into_any()
    };
    let leave_id = id.clone();
    view! {
        {submenu(tr().channel_details, None, details)}
        {submenu(tr().copy_menu, None, copy)}
        {move_to_section_items(c, id, tr().move_channel)}
        <div class="menu-sep"></div>
        <button class="danger" on:click=move |_| {
            close_menus(c);
            c.confirm_leave.set(Some(leave_id.clone()));
        }>{tr().leave_channel}</button>
    }
    .into_any()
}

/// A submenu row: the name, the current value on the right if it has one, and its items on hover. By the keys it opens
/// on Enter and closes as the focus leaves it.
pub(super) fn submenu(
    label: &'static str,
    value: Option<Signal<&'static str>>,
    items: impl Fn() -> AnyView + Clone + Send + Sync + 'static,
) -> impl IntoView {
    let open = RwSignal::new(false);
    let node = NodeRef::<html::Div>::new();
    if let Some(MenuScrolled(scrolled)) = use_context() {
        Effect::new(move |_| {
            scrolled.track();
            open.set(false);
        });
    }
    let leave = move |e: ev::FocusEvent| {
        // None is a click on what takes no focus, in the submenu itself too.
        let to = e
            .related_target()
            .and_then(|t| wasm_bindgen::JsCast::dyn_into::<web_sys::Node>(t).ok());
        if let (Some(to), Some(el)) = (to, node.get_untracked())
            && !el.contains(Some(&to))
        {
            open.set(false);
        }
    };
    view! {
        <div class="me-sub" node_ref=node on:mouseenter=move |_| open.set(true) on:mouseleave=move |_| open.set(false) on:focusout=leave>
            <button class="me-sub-btn" on:click=move |_| open.set(true)>
                <span>{label}</span>
                <span class="menu-value">{value}<Icon icon=I::ChevronRight size=14/></span>
            </button>
            <Show when=move || open.get()>
                <div class="me-submenu" node_ref=fitted_submenu()>{items.clone()}</div>
            </Show>
        </div>
    }
}

/// Where "Move channel" puts a chat.
#[derive(Clone, PartialEq)]
enum MoveTo {
    Starred,
    /// A folder, or the chat's own Telemost section with `None`.
    Section(Option<String>),
}

/// "Move channel" submenu of a chat, as in Slack: under "Move to…" the sidebar sections in their
/// order with their icons, except the one the chat is in, then a new section. "Starred" stars the
/// chat, another section takes a starred chat out of "Starred".
fn move_to_section_items(c: Ctx, id: ChatId, label: &'static str) -> impl IntoView {
    let home = c
        .snap
        .with_untracked(|s| s.chat(&id).map(Chat::home_section))
        .unwrap_or("channels");
    let starred = ops::is_starred(c, &id);
    let (list, filed) = c.folders.with_untracked(|f| {
        (
            f.iter()
                .map(|f| {
                    (
                        MoveTo::Section(Some(f.id.clone())),
                        None,
                        f.emoji.clone(),
                        f.name.clone(),
                    )
                })
                .collect::<Vec<_>>(),
            folders::folder_of(f, &id).map(|f| f.id.clone()),
        )
    });
    let current = if starred {
        MoveTo::Starred
    } else {
        MoveTo::Section(filed)
    };
    // In the sidebar's order: "Starred", the folders, the chat's own Telemost section.
    let telemost = |to, section: &str| (to, section_icon(section), None, tr().section(section, ""));
    let targets: Vec<(MoveTo, Option<I>, Option<String>, String)> =
        std::iter::once(telemost(MoveTo::Starred, "starred"))
            .chain(list)
            .chain(std::iter::once(telemost(MoveTo::Section(None), home)))
            .filter(|(to, ..)| *to != current)
            .collect();
    let item = {
        let id = id.clone();
        move |to: MoveTo, icon: Option<I>, emoji: Option<String>, name: String| {
            let id = id.clone();
            view! {
                <button class="menu-icon-item" on:click=move |_| {
                    close_menus(c);
                    match &to {
                        MoveTo::Starred => ops::toggle_star(c, id.clone()),
                        MoveTo::Section(to) => {
                            if starred {
                                ops::toggle_star(c, id.clone());
                            }
                            let (id, to) = (id.clone(), to.clone());
                            ops::change_folders(c, move |f| folders::move_chat(f, &id, to.as_deref(), None));
                        }
                    }
                }>
                    <span class="menu-section-icon">
                        {icon.map(|i| view! { <Icon icon=i size=16/> })}
                        {emoji}
                    </span>
                    <span>{name}</span>
                </button>
            }
        }
    };
    let items = move || {
        targets
            .iter()
            .map(|(to, icon, emoji, name)| item(to.clone(), *icon, emoji.clone(), name.clone()))
            .collect_view()
    };
    submenu(label, None, move || {
        let id = id.clone();
        view! {
            <div class="menu-label">{tr().move_to}</div>
            {items()}
            <div class="menu-sep"></div>
            <button class="menu-icon-item" on:click=move |_| {
                close_menus(c);
                c.folder_edit.set(Some(FolderEdit::New(Some(id.clone()))));
            }>
                <span class="menu-section-icon"><Icon icon=I::Plus size=16/></span>
                <span>{tr().new_section_item}</span>
            </button>
        }
        .into_any()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A submenu opens beside its menu, level with its row, and stays inside the window: to the left with no room to
    /// the right, higher when it would hang below the bottom edge, from the top edge when it is as tall as the window.
    #[test]
    fn a_submenu_stays_inside_the_window() {
        let place = |row, size| submenu_place(row, size, 9.0, (1000.0, 600.0));
        assert_eq!(place((100.0, 320.0, 200.0), (200.0, 150.0)), (320.0, 191.0));
        assert_eq!(place((700.0, 920.0, 200.0), (200.0, 150.0)), (500.0, 191.0));
        assert_eq!(place((100.0, 320.0, 500.0), (200.0, 150.0)), (320.0, 446.0));
        assert_eq!(place((100.0, 320.0, 500.0), (200.0, 592.0)), (320.0, 4.0));
        assert_eq!(place((100.0, 320.0, 2.0), (200.0, 150.0)), (320.0, 4.0));
        // No room on either side: from the left edge.
        assert_eq!(place((100.0, 900.0, 200.0), (200.0, 150.0)), (4.0, 191.0));
    }

    #[test]
    fn mark_all_read_leaves_what_the_section_does_not_show() {
        let c = crate::ops::test_ctx();
        let mut s = mock::demo(1_794_300_000_000_000);
        let here = s.organizations[0].id;
        s.organizations.push(Organization {
            id: here + 1,
            name: "Other".into(),
            avatar: None,
        });
        let template = s.chats[0].clone();
        s.chats = [
            ("shown", here, 2),
            ("hidden", here, 3),
            ("other", here + 1, 4),
            ("read", here, 0),
        ]
        .map(|(id, org, unread)| Chat {
            id: ChatId(id.into()),
            organizations: vec![org],
            unread,
            other_mentions: Default::default(),
            personal_mentions: Default::default(),
            ..template.clone()
        })
        .to_vec();
        s.sections = vec![Section {
            id: "channels".into(),
            title: "Channels".into(),
            chats: s.chats.iter().map(|ch| ch.id.clone()).collect(),
        }];
        c.snap.set(s);
        let last = template.last_ts;
        c.hidden.update(|h| {
            h.insert(ChatId("hidden".into()), last);
        });
        assert_eq!(untrack(|| section_unread(c, "channels")), [ChatId("shown".into())]);
    }
}
