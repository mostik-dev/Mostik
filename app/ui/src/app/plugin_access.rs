//! "Chat access" on a plugin's page: the chats it has rights in, by the sections of the sidebar, what it
//! may do in each and until when, the picker that gives more, and what goes before its messages. The page
//! decides nothing: the backend asks the user in windows of the system before anything is given.

use std::collections::{BTreeMap, BTreeSet};

use leptos::ev;
use leptos::prelude::*;
use mostik_core::*;

use crate::bridge::{self, ChatGrant, ChatRight, Permission, PluginInfo, SectionGrant, SectionRef};
use crate::folders;
use crate::i18n::tr;
use crate::icons::{I, Icon};
use crate::time;

use super::avatar::{Mark, kind_icon};
use super::org::{current_org, in_current_org};
use super::plugins::act;
use super::sidebar::section_icon;
use super::state::{Ctx, Phase, ctx};

/// The most chats one window may give, and the hours it may be for (the backend's limits).
const MAX_GRANT_CHATS: usize = 50;
const HOURS: [u8; 3] = [1, 4, 8];
/// The longest of what may go before messages (the backend's limit).
const MAX_PREFIX: usize = 32;

/// Whether what was given until then still holds: one past its time is gone (the backend no longer
/// counts it), shown or not.
pub(super) fn there(until_ms: Option<u64>, now: f64) -> bool {
    until_ms.is_none_or(|until| until as f64 > now)
}

/// What the rows of the list are of.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Of {
    Section(SectionRef),
    Chat(ChatId),
}

/// A right as a row shows it, and whether it comes by the chat's section.
#[derive(Clone, PartialEq, Eq)]
struct Cell {
    right: ChatRight,
    until_ms: Option<u64>,
    by_section: bool,
}

#[derive(Clone, PartialEq)]
struct Row {
    of: Of,
    title: String,
    mark: Option<Mark>,
    read: Option<Cell>,
    write: Option<Cell>,
    /// Of a section: how many chats came to it that the user did not decide about, and how many have
    /// its rights.
    pending: usize,
    chats: usize,
}

/// A section of the sidebar, with the rows in it.
#[derive(Clone, PartialEq)]
struct Group {
    id: String,
    title: String,
    emoji: Option<String>,
    /// The section itself, when the plugin has rights in it as such.
    own: Option<Row>,
    rows: Vec<Row>,
}

/// A section of the sidebar as the picker and the list show it.
#[derive(Clone, PartialEq)]
struct Place {
    id: String,
    title: String,
    emoji: Option<String>,
    /// One the user made: a plugin may have rights in it as such.
    section: Option<SectionRef>,
    chats: Vec<(ChatId, String, Mark)>,
}

/// The sections of the sidebar of the current organization with all their chats, and the chats that are
/// in none of them.
fn places(c: Ctx) -> Vec<Place> {
    // Not the chats of a session that has ended (Preferences open over the sign-in screen).
    if c.phase.get() != Phase::Ready {
        return vec![];
    }
    let org = current_org(c).map_or_else(|| "0".to_owned(), |o| o.id.to_string());
    let custom = c.folders.get();
    c.snap.with(|s| {
        let org = org_of_folders(s, &custom, &org);
        let mut seen = BTreeSet::new();
        let mut chat = |id: &ChatId| {
            let ch = s.chat(id).filter(|_| seen.insert(id.clone()))?;
            // A group's title is its members' to set: without bidi controls or stacks of marks that
            // would cover the other lines.
            let title = bridge::cleaned(&display(s, ch), false, 80);
            Some((id.clone(), title, Mark::of(ch)))
        };
        let mut out: Vec<Place> = c.sections.with(|list| {
            list.iter()
                .map(|sec| {
                    let of = custom.iter().find(|f| f.id == sec.id);
                    Place {
                        id: sec.id.clone(),
                        title: tr().section(&sec.id, &sec.title),
                        emoji: of.and_then(|f| f.emoji.clone()),
                        section: of.map(|f| SectionRef {
                            org: org.clone(),
                            folder: folders::telemost_id(&f.id).to_owned(),
                        }),
                        chats: sec
                            .chats
                            .iter()
                            .filter(|id| s.chat(id).is_some_and(|ch| in_current_org(c, ch)))
                            .filter_map(&mut chat)
                            .collect(),
                    }
                })
                .collect()
        });
        let rest: Vec<_> = s.chats.iter().filter_map(|ch| chat(&ch.id)).collect();
        if !rest.is_empty() {
            out.push(Place {
                id: "rest".into(),
                title: tr().access_rest.into(),
                emoji: None,
                section: None,
                chats: rest,
            });
        }
        out
    })
}

/// The organization the folders `custom` are of, as Telemost keys it.
fn org_of_folders(s: &Snapshot, custom: &folders::Folders, org: &str) -> String {
    let has = |f: &&ChatFolder| custom.iter().any(|c| folders::telemost_id(&c.id) == f.id);
    s.folders
        .iter()
        .find(has)
        .map_or_else(|| org.to_owned(), |f| f.org.clone())
}

fn display(s: &Snapshot, ch: &Chat) -> String {
    super::avatar::display_title(s, ch)
}

/// The rights of `grants` in chat `id`: reading and writing, those of the chat itself before those of its
/// section.
fn cells(grants: &[ChatGrant], id: &ChatId) -> (Option<Cell>, Option<Cell>) {
    let cell = |writes: bool| {
        grants
            .iter()
            .filter(|g| &g.chat_id == id && g.right.writes() == writes)
            .min_by_key(|g| (g.section.is_some(), g.right == ChatRight::Send))
            .map(|g| Cell {
                right: g.right,
                until_ms: g.until_ms,
                by_section: g.section.is_some(),
            })
    };
    (cell(false), cell(true))
}

fn section_cells(sections: &[SectionGrant], of: &SectionRef) -> (Option<Cell>, Option<Cell>) {
    let cell = |writes: bool| {
        let s = sections
            .iter()
            .find(|s| &s.section == of && s.right.writes() == writes)?;
        Some(Cell {
            right: s.right,
            until_ms: s.until_ms,
            by_section: false,
        })
    };
    (cell(false), cell(true))
}

/// The chats and sections `info` has rights in now, by the sections of the sidebar.
fn groups(c: Ctx, info: &PluginInfo, now: f64) -> Vec<Group> {
    let grants: Vec<ChatGrant> = info.grants.iter().filter(|g| there(g.until_ms, now)).cloned().collect();
    let sections: Vec<SectionGrant> = info
        .sections
        .iter()
        .filter(|s| there(s.until_ms, now))
        .cloned()
        .collect();
    let mut left: BTreeSet<ChatId> = grants.iter().map(|g| g.chat_id.clone()).collect();
    let mut sections_left: BTreeSet<SectionRef> = sections.iter().map(|s| s.section.clone()).collect();
    let row = |id: &ChatId, title: String, mark: Option<Mark>| {
        let (read, write) = cells(&grants, id);
        Row {
            of: Of::Chat(id.clone()),
            title,
            mark,
            read,
            write,
            pending: 0,
            chats: 0,
        }
    };
    let own = |of: &SectionRef, title: String| {
        let (read, write) = section_cells(&sections, of);
        let pending: BTreeSet<&ChatId> = sections
            .iter()
            .filter(|s| &s.section == of)
            .flat_map(|s| &s.pending)
            .collect();
        let chats: BTreeSet<&ChatId> = grants
            .iter()
            .filter(|g| g.section.as_ref() == Some(of))
            .map(|g| &g.chat_id)
            .collect();
        Row {
            of: Of::Section(of.clone()),
            title,
            mark: None,
            read,
            write,
            pending: pending.len(),
            chats: chats.len(),
        }
    };
    let mut out: Vec<Group> = places(c)
        .into_iter()
        .map(|p| {
            let rows: Vec<Row> = p
                .chats
                .into_iter()
                .filter(|(id, ..)| left.remove(id))
                .map(|(id, title, mark)| row(&id, title, Some(mark)))
                .collect();
            let of = p.section.filter(|s| sections_left.remove(s));
            Group {
                own: of.map(|s| own(&s, p.title.clone())),
                id: p.id,
                title: p.title,
                emoji: p.emoji,
                rows,
            }
        })
        .collect();
    // Of another organization, or not in the list the page has.
    for s in &sections {
        if sections_left.remove(&s.section) {
            out.push(Group {
                id: format!("{}/{}", s.section.org, s.section.folder),
                title: s.title.clone(),
                emoji: None,
                own: Some(own(&s.section, s.title.clone())),
                rows: vec![],
            });
        }
    }
    let titles: BTreeMap<&ChatId, &str> = grants.iter().map(|g| (&g.chat_id, g.title.as_str())).collect();
    let rows: Vec<Row> = left
        .iter()
        .map(|id| row(id, titles.get(id).copied().unwrap_or_default().to_owned(), None))
        .collect();
    if !rows.is_empty() {
        out.push(Group {
            id: "unknown".into(),
            title: tr().access_rest.into(),
            emoji: None,
            own: None,
            rows,
        });
    }
    out.retain(|g| g.own.is_some() || !g.rows.is_empty());
    out
}

/// What a cell's list of choices gives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Choice {
    Nothing,
    Give(ChatRight, Option<u8>),
}

/// The value of a choice in a list: `none`, `read:4`, `ask:forever`.
fn choice(value: &str) -> Option<Choice> {
    if value == "none" {
        return Some(Choice::Nothing);
    }
    let (right, term) = value.split_once(':')?;
    let right = match right {
        "read" => ChatRight::Read,
        "ask" => ChatRight::Ask,
        "send" => ChatRight::Send,
        _ => return None,
    };
    match term {
        "forever" => Some(Choice::Give(right, None)),
        h => Some(Choice::Give(right, Some(h.parse().ok().filter(|h| HOURS.contains(h))?))),
    }
}

fn value(right: ChatRight, hours: Option<u8>) -> String {
    let right = match right {
        ChatRight::Read => "read",
        ChatRight::Ask => "ask",
        ChatRight::Send => "send",
    };
    hours.map_or_else(|| format!("{right}:forever"), |h| format!("{right}:{h}"))
}

/// What a cell's right is, in words.
fn cell_text(cell: &Cell) -> String {
    let term = match cell.until_ms {
        Some(until) => tr().access_until(&time::ahead(until.saturating_mul(1000))),
        None => tr().access_forever_short.to_owned(),
    };
    match cell.right {
        ChatRight::Read => term,
        ChatRight::Ask => tr().access_ask_short(&term),
        ChatRight::Send => tr().access_send_short(&term),
    }
}

/// What the parts of the list work with.
#[derive(Clone, Copy)]
struct Access {
    c: Ctx,
    id: StoredValue<String>,
    info: Memo<Option<PluginInfo>>,
    busy: RwSignal<bool>,
    error: RwSignal<Option<String>>,
}

impl Access {
    fn give(self, of: Of, right: ChatRight, hours: Option<u8>) {
        let id = self.id.get_value();
        let (chats, sections) = match of {
            Of::Chat(chat) => (vec![chat], vec![]),
            Of::Section(section) => (vec![], vec![section]),
        };
        act(
            self.c,
            self.busy,
            self.error,
            async move { bridge::grant_plugin_chats(&id, chats, sections, vec![right], hours).await },
            |_| {},
        );
    }

    /// Takes away `of`, or everything: reading or writing alone where `writes` says.
    fn revoke(self, of: Option<Of>, writes: Option<bool>) {
        let id = self.id.get_value();
        let (chats, sections) = match of {
            Some(Of::Chat(chat)) => (vec![chat], vec![]),
            Some(Of::Section(section)) => (vec![], vec![section]),
            None => (vec![], vec![]),
        };
        act(
            self.c,
            self.busy,
            self.error,
            async move { bridge::revoke_plugin_chats(&id, chats, sections, writes).await },
            |_| {},
        );
    }

    fn may(self, p: Permission) -> bool {
        self.info
            .with(|i| i.as_ref().is_some_and(|i| i.permissions.contains(&p)))
    }
}

/// A right of a row as a list to choose from: what it is now, nothing, or anew for a while or forever.
fn cell_view(a: Access, of: Of, name: &str, cell: Option<Cell>, writes: bool) -> impl IntoView + use<> {
    let label = if writes {
        tr().access_write_of(name)
    } else {
        tr().access_read_of(name)
    };
    let on_change = move |e: ev::Event| {
        let select = event_target::<web_sys::HtmlSelectElement>(&e);
        let chosen = choice(&select.value());
        // It shows what is, and what is chosen once it is given.
        select.set_value("now");
        match chosen {
            Some(Choice::Nothing) => a.revoke(Some(of.clone()), Some(writes)),
            Some(Choice::Give(right, hours)) => a.give(of.clone(), right, hours),
            None => {}
        }
    };
    let terms = |right: ChatRight| {
        let hours = HOURS.map(|h| view! { <option value=value(right, Some(h))>{tr().hours(h)}</option> });
        view! {
            {hours.into_iter().collect_view()}
            <option value=value(right, None)>{tr().access_forever}</option>
        }
    };
    let now = match &cell {
        Some(cell) if cell.by_section => tr().access_by_section.to_owned(),
        Some(cell) => cell_text(cell),
        None => tr().access_none.to_owned(),
    };
    let full = format!("{label}: {now}");
    let unasked = cell.as_ref().is_some_and(|c| c.right == ChatRight::Send);
    let choices = if writes {
        view! {
            <optgroup label=tr().access_ask>{terms(ChatRight::Ask)}</optgroup>
            <optgroup label=tr().access_send>{terms(ChatRight::Send)}</optgroup>
        }
        .into_any()
    } else {
        terms(ChatRight::Read).into_any()
    };
    view! {
        <select class="access-cell" class:given=cell.is_some() class:unasked=unasked aria-label=label.clone() title=full
            disabled=move || a.busy.get() on:change=on_change>
            <option value="now" selected>{now}</option>
            {cell.is_some().then(|| view! { <option value="none">{tr().access_take}</option> })}
            {choices}
        </select>
    }
}

fn row_view(a: Access, row: Row, nested: bool) -> impl IntoView {
    let (reads, writes) = (a.may(Permission::ReadChats), a.may(Permission::SendMessages));
    let icon = row.mark.as_ref().map(|m| kind_icon(m, 14));
    let label = tr().revoke_one(&row.title);
    let of = row.of.clone();
    let count = match &row.of {
        Of::Section(_) => Some(tr().access_section_chats(row.chats)),
        Of::Chat(_) => None,
    };
    let section = count.is_some();
    let (read_of, write_of) = (row.of.clone(), row.of.clone());
    view! {
        <div class="access-row" class:nested=nested class:section=section>
            <span class="access-name">
                {icon.map(|i| view! { <span class="access-icon">{i}</span> })}
                <span class="access-title">{row.title.clone()}</span>
                {count.map(|n| view! { <small>{n}</small> })}
            </span>
            {reads.then(|| cell_view(a, read_of, &row.title, row.read, false))}
            {writes.then(|| cell_view(a, write_of, &row.title, row.write, true))}
            <button class="icon-btn plugin-revoke" title=label.clone() aria-label=label disabled=move || a.busy.get()
                on:click=move |_| a.revoke(Some(of.clone()), None)>
                <Icon icon=I::X size=14/>
            </button>
        </div>
    }
}

/// The chats that came to a section from another device, for the user to decide about.
fn pending_view(a: Access, section: SectionRef, n: usize) -> impl IntoView {
    let answer = move |allow: bool| {
        let section = section.clone();
        move |_| {
            let (id, section) = (a.id.get_value(), section.clone());
            act(
                a.c,
                a.busy,
                a.error,
                async move { bridge::answer_plugin_section(&id, section, allow).await },
                |_| {},
            );
        }
    };
    view! {
        <div class="access-pending">
            <span>{tr().access_pending(n)}</span>
            <button class="btn small" disabled=move || a.busy.get() on:click=answer(true)>{tr().grant_allow}</button>
            <button class="btn small" disabled=move || a.busy.get() on:click=answer(false)>{tr().access_leave_out}</button>
        </div>
    }
}

fn group_view(a: Access, group: Group) -> impl IntoView {
    let icon = match (&group.emoji, section_icon(&group.id)) {
        (Some(e), _) => view! { <span class="access-icon">{e.clone()}</span> }.into_any(),
        (None, Some(icon)) => view! { <span class="access-icon"><Icon icon=icon size=14/></span> }.into_any(),
        (None, None) => ().into_any(),
    };
    let head = match group.own {
        Some(own) => {
            let pending = match (&own.of, own.pending) {
                (Of::Section(section), n @ 1..) => Some(pending_view(a, section.clone(), n)),
                _ => None,
            };
            view! {
                <div class="access-group-own">{icon}{row_view(a, own, false)}</div>
                {pending}
            }
            .into_any()
        }
        None => view! { <div class="access-group">{icon}<span>{group.title}</span></div> }.into_any(),
    };
    view! {
        {head}
        {group.rows.into_iter().map(|r| row_view(a, r, true)).collect_view()}
    }
}

/// The chats and sections a plugin has rights in, by the sections of the sidebar, each right with a list
/// to change it; "Add chats and sections…" with its picker; and what goes before its messages.
#[component]
pub(super) fn PluginAccess(
    id: String,
    info: Memo<Option<PluginInfo>>,
    busy: RwSignal<bool>,
    error: RwSignal<Option<String>>,
) -> impl IntoView {
    let c = ctx();
    let a = Access {
        c,
        id: StoredValue::new(id),
        info,
        busy,
        error,
    };
    let picking = RwSignal::new(false);
    let shown = Memo::new(move |_| {
        // Every grant is gone once the session ends.
        if c.phase.get() != Phase::Ready {
            return vec![];
        }
        let now = c.now.get();
        info.with(|p| p.as_ref().map(|p| groups(c, p, now)).unwrap_or_default())
    });
    let list = move || {
        let all = shown.get();
        if all.is_empty() {
            return view! { <p class="pref-hint flush">{tr().plugin_no_grants}</p> }.into_any();
        }
        let (reads, writes) = (a.may(Permission::ReadChats), a.may(Permission::SendMessages));
        view! {
            <div class="access-list" class:both=reads && writes>
                <div class="access-head">
                    <span></span>
                    {reads.then(|| view! { <span>{tr().access_reads}</span> })}
                    {writes.then(|| view! { <span>{tr().access_writes}</span> })}
                    <span></span>
                </div>
                {all.into_iter().map(|g| group_view(a, g)).collect_view()}
            </div>
        }
        .into_any()
    };
    let writes = Memo::new(move |_| a.may(Permission::SendMessages));
    view! {
        <h3 class="pref-h">{tr().plugin_chat_access}</h3>
        {move || writes.get().then(|| view! { <p class="pref-hint flush">{tr().access_hint}</p> })}
        {list}
        <div class="pref-actions">
            <button class="btn small" disabled=move || busy.get() on:click=move |_| picking.update(|v| *v = !*v)>
                {tr().grant_chats}
            </button>
            {move || (!shown.with(Vec::is_empty)).then(|| view! {
                <button class="btn small" disabled=move || busy.get() on:click=move |_| a.revoke(None, None)>{tr().revoke_access}</button>
            })}
        </div>
        <Show when=move || picking.get()>
            <Picker a=a open=picking/>
        </Show>
        {move || writes.get().then(|| view! { <Prefix a=a/> })}
    }
}

/// Which chats the picker shows.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    All,
    Public,
    Private,
    Direct,
}

impl Kind {
    const ALL: [Kind; 4] = [Kind::All, Kind::Public, Kind::Private, Kind::Direct];

    /// A channel, of which it is not known who may read it, is not a public one.
    fn has(self, kind: &ChatKind) -> bool {
        match self {
            Kind::All => true,
            Kind::Public => matches!(kind, ChatKind::Group { public: true }),
            Kind::Private => matches!(kind, ChatKind::Group { public: false } | ChatKind::Broadcast),
            Kind::Direct => matches!(kind, ChatKind::Direct { .. } | ChatKind::Notes),
        }
    }

    fn title(self) -> &'static str {
        match self {
            Kind::All => tr().chats_all,
            Kind::Public => tr().chats_public,
            Kind::Private => tr().chats_private,
            Kind::Direct => tr().chats_direct,
        }
    }
}

/// Picks chats by the sections of the sidebar, a section whole, or one the user made as such, with what
/// the plugin may do there and for how long; "Allow" asks the backend, which asks the user. It closes once
/// the plugin has them.
#[component]
fn Picker(a: Access, open: RwSignal<bool>) -> impl IntoView {
    let c = a.c;
    let query = RwSignal::new(String::new());
    let kind = RwSignal::new(Kind::All);
    let chats: RwSignal<Vec<ChatId>> = RwSignal::new(vec![]);
    let sections: RwSignal<Vec<SectionRef>> = RwSignal::new(vec![]);
    let reads = RwSignal::new(a.may(Permission::ReadChats));
    let writes: RwSignal<Option<ChatRight>> = RwSignal::new(None);
    // None: forever.
    let hours: RwSignal<Option<u8>> = RwSignal::new(Some(HOURS[0]));
    let all = Memo::new(move |_| {
        let q = query.with(|q| q.trim().to_lowercase());
        let kind = kind.get();
        let mut list = places(c);
        for p in &mut list {
            p.chats
                .retain(|(_, title, mark)| kind.has(&mark.kind) && (q.is_empty() || title.to_lowercase().contains(&q)));
        }
        list.retain(|p| !p.chats.is_empty() || (p.section.is_some() && q.is_empty() && kind == Kind::All));
        list
    });
    let full = move || chats.with(|v| v.len() >= MAX_GRANT_CHATS);
    let rights = move || -> Vec<ChatRight> {
        let read = reads.get().then_some(ChatRight::Read);
        read.into_iter().chain(writes.get()).collect()
    };
    let nothing =
        move || (chats.with(Vec::is_empty) && sections.with(Vec::is_empty)) || (!reads.get() && writes.get().is_none());
    let allow = move |_| {
        if nothing() {
            return;
        }
        let (id, h) = (a.id.get_value(), hours.get_untracked());
        let (picked, picked_sections) = (chats.get_untracked(), sections.get_untracked());
        let wanted = untrack(rights);
        let before = a.info.get_untracked();
        let given = (picked.clone(), picked_sections.clone(), wanted.clone());
        let plugin = id.clone();
        act(
            c,
            a.busy,
            a.error,
            async move { bridge::grant_plugin_chats(&id, picked, picked_sections, wanted, h).await },
            move |state| {
                let now = state.plugins.iter().find(|p| p.id == plugin);
                let changed =
                    now.map(|p| (&p.grants, &p.sections)) != before.as_ref().map(|p| (&p.grants, &p.sections));
                // What it had forever already it has still.
                let has = now.is_some_and(|p| has_all(p, &given));
                if changed || (h.is_none() && has) {
                    open.try_set(false);
                }
            },
        );
    };
    let chat_row = move |section: Option<SectionRef>, (chat, title, mark): (ChatId, String, Mark)| {
        let by_section = move || section.as_ref().is_some_and(|s| sections.with(|v| v.contains(s)));
        let picked = {
            let chat = chat.clone();
            move || chats.with(|v| v.contains(&chat))
        };
        let (on, off) = {
            let (by, picked, by_too, picked_too) =
                (by_section.clone(), picked.clone(), by_section.clone(), picked.clone());
            (move || by() || picked(), move || by_too() || (!picked_too() && full()))
        };
        let has = {
            let chat = chat.clone();
            move || {
                let now = c.now.get();
                a.info.with(|p| {
                    let grants: Vec<ChatGrant> = p
                        .as_ref()?
                        .grants
                        .iter()
                        .filter(|g| there(g.until_ms, now))
                        .cloned()
                        .collect();
                    let (read, write) = cells(&grants, &chat);
                    let parts = [
                        read.map(|_| tr().access_reads.to_lowercase()),
                        write.map(|_| tr().access_writes.to_lowercase()),
                    ];
                    let text = parts.into_iter().flatten().collect::<Vec<_>>().join(", ");
                    (!text.is_empty()).then_some(text)
                })
            }
        };
        let toggle = move |e: ev::Event| {
            let checked = event_target_checked(&e);
            chats.update(|v| {
                v.retain(|x| x != &chat);
                if checked && v.len() < MAX_GRANT_CHATS {
                    v.push(chat.clone());
                }
            });
        };
        view! {
            <label class="pref-check">
                <input type="checkbox" prop:checked=on disabled=off on:change=toggle/>
                <span class="access-icon">{kind_icon(&mark, 14)}</span>
                <span>{title}{move || has().map(|t| view! { <small class="plugin-until">{t}</small> })}</span>
            </label>
        }
    };
    let place = move |p: Place| {
        let here: Vec<ChatId> = p.chats.iter().map(|(id, ..)| id.clone()).collect();
        let total = here.len();
        let of = p.section.clone();
        let whole = {
            let of = of.clone();
            move || of.as_ref().is_some_and(|s| sections.with(|v| v.contains(s)))
        };
        let count = {
            let here = here.clone();
            move || chats.with(|v| here.iter().filter(|id| v.contains(id)).count())
        };
        let all_on = {
            let (whole, count) = (whole.clone(), count.clone());
            move || whole() || (total > 0 && count() == total)
        };
        let some_on = {
            let (count, all_on) = (count.clone(), all_on.clone());
            move || count() > 0 && !all_on()
        };
        // A section the user made is taken as such; of another the chats in it now, as far as one window
        // may give.
        let toggle = {
            let all_on = all_on.clone();
            move |e: ev::Event| {
                let on = event_target_checked(&e);
                let mut room_left = true;
                if let Some(of) = &of {
                    sections.update(|v| {
                        v.retain(|s| s != of);
                        if on {
                            v.push(of.clone());
                        }
                    });
                    chats.update(|v| v.retain(|id| !here.contains(id)));
                } else {
                    chats.update(|v| {
                        let missing: Vec<ChatId> = here.iter().filter(|id| !v.contains(id)).cloned().collect();
                        let room = MAX_GRANT_CHATS.saturating_sub(v.len());
                        room_left = room > 0;
                        if on && room_left {
                            v.extend(missing.into_iter().take(room));
                        } else {
                            v.retain(|id| !here.contains(id));
                        }
                    });
                }
                // What it shows follows what is picked: not all of a long section may be.
                event_target::<web_sys::HtmlInputElement>(&e).set_checked(untrack(&all_on));
            }
        };
        let icon = match (&p.emoji, section_icon(&p.id)) {
            (Some(e), _) => view! { <span class="access-icon">{e.clone()}</span> }.into_any(),
            (None, Some(icon)) => view! { <span class="access-icon"><Icon icon=icon size=14/></span> }.into_any(),
            (None, None) => ().into_any(),
        };
        let own = p.section.is_some();
        let section = p.section.clone();
        view! {
            <label class="pref-check plugin-part">
                <input type="checkbox" prop:checked=all_on prop:indeterminate=some_on on:change=toggle/>
                {icon}
                <span>
                    {format!("{} · {total}", p.title)}
                    {own.then(|| view! { <small class="plugin-until">{tr().access_with_new}</small> })}
                </span>
            </label>
            <div class="plugin-part-chats">
                {p.chats.into_iter().map(|chat| chat_row(section.clone(), chat)).collect_view()}
            </div>
        }
    };
    let may_read = a.may(Permission::ReadChats);
    let may_write = a.may(Permission::SendMessages);
    view! {
        <div class="plugin-picker">
            <input class="text-input" placeholder=tr().grant_find_chat prop:value=move || query.get()
                on:input=move |e| query.set(event_target_value(&e))/>
            <div class="access-kinds" role="group">
                {Kind::ALL.into_iter().map(|k| view! {
                    <button class="btn small" aria-pressed=move || (kind.get() == k).to_string() on:click=move |_| kind.set(k)>
                        {k.title()}
                    </button>
                }).collect_view()}
            </div>
            <div class="plugin-chats">
                {move || all.get().into_iter().map(place).collect_view()}
                {move || all.with(Vec::is_empty).then(|| view! { <p class="pref-hint flush">{tr().grant_no_chats}</p> })}
            </div>
            <div class="plugin-picker-foot">
                <span class="access-count">{move || tr().grant_selected(chats.with(Vec::len), MAX_GRANT_CHATS, sections.with(Vec::len))}</span>
                {may_read.then(|| view! {
                    <label class="pref-check">
                        <input type="checkbox" prop:checked=move || reads.get() on:change=move |e| reads.set(event_target_checked(&e))/>
                        <span>{tr().access_reads}</span>
                    </label>
                })}
                {may_write.then(|| view! {
                    <label class="access-choice">
                        <span>{tr().access_writes_colon}</span>
                        <select class="pref-select" on:change=move |e| writes.set(match event_target_value(&e).as_str() {
                            "ask" => Some(ChatRight::Ask),
                            "send" => Some(ChatRight::Send),
                            _ => None,
                        })>
                            <option value="none" selected=move || writes.get().is_none()>{tr().access_none}</option>
                            <option value="ask" selected=move || writes.get() == Some(ChatRight::Ask)>{tr().access_ask}</option>
                            <option value="send" selected=move || writes.get() == Some(ChatRight::Send)>{tr().access_send}</option>
                        </select>
                    </label>
                })}
                <label class="access-choice">
                    <span>{tr().grant_for}</span>
                    <select class="pref-select" on:change=move |e| {
                        hours.set(event_target_value(&e).parse::<u8>().ok().filter(|h| HOURS.contains(h)));
                    }>
                        {HOURS.into_iter().map(|h| view! {
                            <option value=h.to_string() selected=move || hours.get() == Some(h)>{tr().hours(h)}</option>
                        }).collect_view()}
                        <option value="forever" selected=move || hours.get().is_none()>{tr().access_forever}</option>
                    </select>
                </label>
            </div>
            {move || hours.get().is_none().then(|| view! { <p class="pref-hint flush">{tr().grant_lasting_hint}</p> })}
            {move || (writes.get() == Some(ChatRight::Send)).then(|| view! { <p class="pref-hint flush">{tr().access_send_hint}</p> })}
            <div class="pref-actions">
                <button class="btn small" on:click=move |_| open.set(false)>{tr().cancel}</button>
                <button class="btn primary small" disabled=move || a.busy.get() || nothing() on:click=allow>
                    {tr().grant_allow}
                </button>
            </div>
        </div>
    }
}

/// Whether plugin `p` has forever all that was `given`: chats, sections and rights.
fn has_all(p: &PluginInfo, given: &(Vec<ChatId>, Vec<SectionRef>, Vec<ChatRight>)) -> bool {
    let (chats, sections, rights) = given;
    rights.iter().all(|right| {
        chats.iter().all(|chat| {
            p.grants
                .iter()
                .any(|g| &g.chat_id == chat && g.right == *right && g.section.is_none() && g.until_ms.is_none())
        }) && sections.iter().all(|section| {
            p.sections
                .iter()
                .any(|s| &s.section == section && s.right == *right && s.until_ms.is_none())
        })
    })
}

/// What goes before each message the plugin sends, and how many it sent.
#[component]
fn Prefix(a: Access) -> impl IntoView {
    let saved = Memo::new(move |_| {
        a.info
            .with(|p| p.as_ref().map(|p| p.prefix.clone()).unwrap_or_default())
    });
    let typed = RwSignal::new(saved.get_untracked());
    Effect::new(move |_| typed.set(saved.get()));
    let changed = move || typed.with(|t| t.trim() != saved.with(String::clone));
    let save = move || {
        if !changed() {
            return;
        }
        let (id, prefix) = (a.id.get_value(), typed.get_untracked().trim().to_owned());
        act(
            a.c,
            a.busy,
            a.error,
            async move { bridge::set_plugin_prefix(&id, &prefix).await },
            |_| {},
        );
    };
    let sample = move || {
        let prefix = typed.get();
        format!("{} {}", prefix.trim(), tr().prefix_sample).trim().to_owned()
    };
    let sent = move || a.c.plugins.with(|s| tr().sends_made(&s.requests));
    view! {
        <h3 class="pref-h">{tr().prefix_title}</h3>
        <p class="pref-hint flush">{tr().prefix_hint}</p>
        <div class="access-prefix">
            <input class="text-input" aria-label=tr().prefix_label maxlength=MAX_PREFIX.to_string() spellcheck="false"
                prop:value=move || typed.get() on:input=move |e| typed.set(event_target_value(&e))
                on:keydown=move |e: ev::KeyboardEvent| if e.key() == "Enter" { save() }/>
            <button class="btn small" disabled=move || a.busy.get() || !changed() on:click=move |_| save()>{tr().save}</button>
        </div>
        <p class="pref-hint flush">{tr().prefix_as}" "<span class="access-sample">{sample}</span></p>
        {move || typed.with(|t| t.trim().is_empty()).then(|| view! { <p class="pref-hint flush">{tr().prefix_empty}</p> })}
        <p class="pref-hint flush">{sent}</p>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grant(chat: &str, right: ChatRight, section: bool) -> ChatGrant {
        ChatGrant {
            chat_id: ChatId(chat.into()),
            title: chat.into(),
            until_ms: None,
            right,
            section: section.then(|| SectionRef {
                org: "1".into(),
                folder: "f".into(),
            }),
        }
    }

    #[test]
    fn choices_read_back() {
        for right in [ChatRight::Read, ChatRight::Ask, ChatRight::Send] {
            for hours in [None, Some(1), Some(4), Some(8)] {
                assert_eq!(choice(&value(right, hours)), Some(Choice::Give(right, hours)));
            }
        }
        assert_eq!(choice("none"), Some(Choice::Nothing));
        for bad in ["now", "", "read", "read:2", "write:1", "ask:x"] {
            assert_eq!(choice(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_chat_s_own_right_shows_before_its_section_s() {
        let id = ChatId("a".into());
        let grants = [
            grant("a", ChatRight::Send, true),
            grant("a", ChatRight::Ask, true),
            grant("a", ChatRight::Read, true),
        ];
        let (read, write) = cells(&grants, &id);
        assert!(read.is_some_and(|c| c.by_section));
        assert_eq!(write.map(|c| c.right), Some(ChatRight::Ask));
        let grants = [grant("a", ChatRight::Ask, true), grant("a", ChatRight::Send, false)];
        let (read, write) = cells(&grants, &id);
        assert!(read.is_none());
        assert!(write.is_some_and(|c| c.right == ChatRight::Send && !c.by_section));
    }
}
